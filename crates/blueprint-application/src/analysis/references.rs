//! Resolves analyzer offsets and named type references to nodes in a document.
use super::ReferenceLocation;
use crate::{
    document::Document,
    graph::{Graph, Kind, Node, NodeId, Signal},
};
use std::path::PathBuf;

pub struct GraphReference {
    pub path: PathBuf,
    pub function: usize,
    pub node: NodeId,
    pub file: String,
    pub function_name: String,
    pub label: String,
    pub access: Access,
    pub section: String,
    pub site: Option<Site>,
    pub connections: Vec<Connection>,
    pub rust_type: String,
}

#[derive(Clone)]
pub struct TypeIdentity {
    pub name: String,
    pub scope: Vec<String>,
}

fn type_field_references(
    document: &Document,
    path: &std::path::Path,
    active_graph: Option<(usize, &Graph)>,
    root: Option<&std::path::Path>,
    identity: &TypeIdentity,
) -> Vec<GraphReference> {
    use crate::project::custom_types::TypeKind;
    let Some(definition) =
        document.functions.types.iter().find(|definition| {
            definition.name == identity.name && definition.scope == identity.scope
        })
    else {
        return Vec::new();
    };
    if definition.kind() != TypeKind::Structure {
        return Vec::new();
    }
    let relative = root
        .and_then(|root| path.strip_prefix(root).ok())
        .unwrap_or(path);
    let mut results = Vec::new();
    for (index, function) in document.functions.items.iter().enumerate() {
        if !function.has_body() {
            continue;
        }
        let owned_graph;
        let graph = if let Some((active_index, graph)) = active_graph
            && active_index == index
        {
            graph
        } else {
            let Ok(graph) = document.select_graph(index) else {
                continue;
            };
            owned_graph = graph;
            &owned_graph
        };
        let owner = function.owner.as_ref().and_then(|name| {
            document
                .functions
                .types
                .iter()
                .find(|ty| ty.name.rsplit("::").next() == name.rsplit("::").next())
        });
        let mut snapshot = None;
        for (&node_id, node) in &graph.nodes {
            let stored_type = if node.struct_type.is_empty() {
                node.syntax
                    .as_ref()
                    .filter(|syntax| {
                        syntax.title.starts_with("Get Field · ")
                            || syntax.title.starts_with("Set Field · ")
                    })
                    .and_then(|_| {
                        let target_slot = node.kind.inputs().len();
                        graph
                            .links
                            .iter()
                            .find(|link| link.to.node == node_id && link.to.slot == target_slot)
                            .and_then(|link| {
                                let source = graph.nodes.get(&link.from.node)?;
                                crate::graph::OutputType::from_node(source, link.from.slot)
                                    .map(|output| output.label.to_owned())
                            })
                    })
            } else {
                Some(node.struct_type.clone())
            };
            let Some(stored_type) = stored_type else {
                continue;
            };
            let matches = crate::project::type_resolution::structure_definition(
                &stored_type,
                owner,
                &document.functions.types,
            )
            .is_some_and(|(resolved, _)| {
                resolved.name == identity.name && resolved.scope == identity.scope
            });
            if !matches {
                continue;
            }
            let site = snapshot
                .get_or_insert_with(|| document.live_snapshot(index, graph).ok())
                .as_ref()
                .and_then(|(text, spans)| {
                    spans
                        .entries()
                        .filter(|(_, id)| *id == node_id)
                        .min_by_key(|(r, _)| r.len())
                        .and_then(|(r, _)| Site::at(text, r.start))
                });
            results.push(describe(
                path,
                relative,
                index,
                &function.name,
                graph,
                node_id,
                site,
            ));
        }
    }
    results
}

impl crate::session::EditorSession {
    /// Resolve results against the live graph when it is open and a read-only
    /// snapshot otherwise. Searching never recovers or writes a project file.
    pub fn collect_graph_references(
        &self,
        documents: &dyn crate::ports::DocumentStore,
        locations: Vec<ReferenceLocation>,
        identity: Option<&TypeIdentity>,
    ) -> anyhow::Result<Vec<GraphReference>> {
        let root = self
            .project
            .as_ref()
            .map(|project| documents.canonicalize(&project.workspace_root))
            .transpose()?;
        let active_path = self
            .document
            .as_ref()
            .map(|document| documents.canonicalize(&document.path))
            .transpose()?;
        let mut grouped = std::collections::BTreeMap::<PathBuf, Vec<ReferenceLocation>>::new();
        for location in locations {
            if root
                .as_ref()
                .is_some_and(|root| !location.path.starts_with(root))
            {
                continue;
            }
            grouped
                .entry(location.path.clone())
                .or_default()
                .push(location);
        }

        let mut results = Vec::new();
        for (path, locations) in grouped {
            let opened;
            let active = active_path.as_ref() == Some(&path);
            let document = if active {
                let Some(doc) = self.document.as_ref() else {
                    continue;
                };
                doc
            } else {
                let Ok(doc) = Document::for_search_with(documents, &path) else {
                    continue;
                };
                opened = doc;
                &opened
            };
            let relative = root
                .as_ref()
                .and_then(|r| path.strip_prefix(r).ok())
                .unwrap_or(&path);
            // Parse and project each function once even when it has hundreds of uses.
            let mut by_function = std::collections::BTreeMap::<usize, Vec<usize>>::new();
            let live_functions = (active && self.graph_needs_save())
                .then(|| {
                    self.live_source()
                        .ok()
                        .and_then(|src| crate::project::reverse::Functions::parse(&src).ok())
                })
                .flatten();
            let functions = live_functions.as_ref().unwrap_or(&document.functions);
            for loc in locations {
                if let Some((i, _)) = functions
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.has_body() && f.item_range.contains(&loc.offset))
                    .min_by_key(|(_, f)| f.item_range.len())
                {
                    by_function.entry(i).or_default().push(loc.offset);
                }
            }
            for (i, offsets) in by_function {
                let owned;
                let graph = if active && i == self.function {
                    &self.graph
                } else {
                    let Ok(g) = document.select_graph(i) else {
                        continue;
                    };
                    owned = g;
                    &owned
                };
                let Ok((source, spans)) = document.live_snapshot(i, graph) else {
                    continue;
                };
                let Some(saved) = document
                    .functions
                    .items
                    .get(i)
                    .filter(|f| f.name == functions.items[i].name)
                else {
                    continue;
                };
                let shift =
                    saved.item_range.start as isize - functions.items[i].item_range.start as isize;
                for offset in offsets {
                    let Some(offset) = offset.checked_add_signed(shift) else {
                        continue;
                    };
                    let Some(id) = spans
                        .node_at(offset)
                        .filter(|id| graph.nodes.contains_key(id))
                    else {
                        continue;
                    };
                    results.push(describe(
                        &path,
                        relative,
                        i,
                        &functions.items[i].name,
                        graph,
                        id,
                        Site::at(&source, offset),
                    ));
                }
            }
        }
        if let Some(identity) = identity {
            // Supplemental type hits have no analyzer token; prefer exact occurrences.
            let mut supplementary = Vec::new();
            let mut paths = self.files.clone();
            if let Some(path) = self.document.as_ref().map(|document| document.path.clone()) {
                paths.push(path);
            }
            paths.sort();
            paths.dedup();
            for path in paths
                .into_iter()
                .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
            {
                let canonical = documents.canonicalize(&path).unwrap_or(path);
                if root
                    .as_ref()
                    .is_some_and(|root| !canonical.starts_with(root))
                {
                    continue;
                }
                let active = active_path.as_ref() == Some(&canonical);
                if active {
                    if let Some(document) = &self.document {
                        supplementary.extend(type_field_references(
                            document,
                            &canonical,
                            Some((self.function, &self.graph)),
                            root.as_deref(),
                            identity,
                        ));
                    }
                } else if let Ok(document) = Document::for_search_with(documents, &canonical) {
                    supplementary.extend(type_field_references(
                        &document,
                        &canonical,
                        None,
                        root.as_deref(),
                        identity,
                    ));
                }
            }
            let mapped: std::collections::BTreeSet<_> = results
                .iter()
                .map(|r| (r.path.clone(), r.function, r.node))
                .collect();
            results.extend(
                supplementary
                    .into_iter()
                    .filter(|r| !mapped.contains(&(r.path.clone(), r.function, r.node))),
            );
        }
        results.sort_by(|a, b| {
            (
                &a.path,
                a.function,
                a.node,
                a.site.as_ref().map(|s| s.range.start),
            )
                .cmp(&(
                    &b.path,
                    b.function,
                    b.node,
                    b.site.as_ref().map(|s| s.range.start),
                ))
        });
        results.dedup_by(|a, b| {
            a.path == b.path
                && a.function == b.function
                && a.node == b.node
                && a.site.as_ref().map(|s| s.range.start) == b.site.as_ref().map(|s| s.range.start)
        });
        Ok(results)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Ord, PartialOrd)]
pub enum Access {
    Read,
    Mutation,
    Call,
    Use,
}
impl Access {
    pub fn label(self) -> &'static str {
        match self {
            Self::Read => "Read",
            Self::Mutation => "Mutation",
            Self::Call => "Call",
            Self::Use => "Use",
        }
    }
}
#[derive(Clone)]
pub struct Site {
    pub line: usize,
    pub column: usize,
    pub range: std::ops::Range<usize>,
    pub expression: String,
    /// UTF-8 range within the trimmed line, including when the token occurs twice.
    pub highlight: std::ops::Range<usize>,
    token: String,
}
impl Site {
    fn at(text: &str, offset: usize) -> Option<Self> {
        let prefix = text.get(..offset)?;
        let start = prefix.rfind('\n').map_or(0, |i| i + 1);
        let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
        let token: String = text[offset..end]
            .chars()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '#'))
            .collect();
        let word_start = text[start..offset].trim_start().len();
        Some(Self {
            highlight: word_start..word_start + token.len(),
            line: prefix.bytes().filter(|&b| b == b'\n').count() + 1,
            column: prefix[start..].chars().count() + 1,
            range: offset..offset + token.len(),
            expression: text[start..end].trim().to_owned(),
            token,
        })
    }
    pub fn matches(&self, source: &str) -> bool {
        Self::at(source, self.range.start).is_some_and(|s| {
            s.line == self.line
                && s.column == self.column
                && s.expression == self.expression
                && s.token == self.token
        })
    }
}
pub struct Input {
    pub from: Option<NodeId>,
    pub label: String,
    pub pin: String,
    pub ty: String,
    pub selected: bool,
}
pub struct Connection {
    pub target: NodeId,
    pub label: String,
    pub pin: String,
    pub inputs: Vec<Input>,
    pub flow: bool,
}
fn mutates(n: &Node, slot: usize) -> bool {
    if n.pin_declared_type(slot, false).is_some_and(|ty| {
        ty.trim_start()
            .strip_prefix('&')
            .is_some_and(|r| r.trim_start().starts_with("mut "))
    }) {
        return true;
    }
    if slot != n.kind.inputs().len() {
        return n.kind == Kind::SetMembers && slot == 1;
    }
    let name = n.name();
    matches!(
        name,
        "Vec · Push" | "HashMap · Insert" | "HashSet · Insert" | "Borrow Mut"
    ) || name.starts_with("Set Field · ")
        || name.starts_with("Borrow Mut Field · ")
}
fn describe(
    path: &std::path::Path,
    relative: &std::path::Path,
    function: usize,
    name: &str,
    g: &Graph,
    id: NodeId,
    site: Option<Site>,
) -> GraphReference {
    let node = &g.nodes[&id];
    // Classify only the receiving pin. A push mutates its vector, not its item.
    let mut access = match node.kind {
        Kind::VariableSet | Kind::RustAssign(..) | Kind::SetMembers => Access::Mutation,
        Kind::RustCall | Kind::RustCallExec | Kind::RustInvoke => Access::Call,
        _ if node.name().starts_with("Get · ") || node.name().starts_with("Get Field · ") => {
            Access::Read
        }
        _ => Access::Use,
    };
    let mut connections = vec![];
    let mut ty = node
        .syntax
        .as_ref()
        .and_then(|s| s.rust_type.clone())
        .unwrap_or_default();
    for l in g.links.iter().filter(|l| l.from.node == id) {
        let Some(target) = g.nodes.get(&l.to.node) else {
            continue;
        };
        let Some((pin, signal)) = target.pin(l.to.slot, false) else {
            continue;
        };
        if signal == Signal::Flow {
            continue;
        }
        if mutates(target, l.to.slot) && access != Access::Call {
            access = Access::Mutation;
        }
        let mut inputs = vec![];
        let mut flow = false;
        for slot in 0..target.pin_count(false) {
            let Some((key, signal)) = target.pin(slot, false) else {
                continue;
            };
            if signal == Signal::Flow {
                flow = true;
                continue;
            }
            let source = g
                .links
                .iter()
                .find(|w| w.to.node == l.to.node && w.to.slot == slot)
                .and_then(|w| Some((w.from, g.nodes.get(&w.from.node)?)));
            let selected = slot == l.to.slot;
            let typename = source
                .and_then(|(p, n)| n.pin_declared_type(p.slot, true))
                .or_else(|| target.pin_declared_type(slot, false))
                .unwrap_or_default();
            if selected && ty.is_empty() {
                ty = typename.to_owned();
            }
            inputs.push(Input {
                pin: key.to_owned(),
                selected,
                from: source.map(|(p, _)| p.node),
                label: source
                    .map(|(_, n)| n.display_name().into_owned())
                    .unwrap_or_else(|| target.default_at(slot).unwrap_or("Unconnected").into()),
                ty: typename.to_owned(),
            });
        }
        let label = target
            .function
            .as_ref()
            .filter(|f| f.method)
            .and_then(|f| f.path.rsplit_once("::"))
            .and_then(|(owner, m)| {
                let mut chars = m.chars();
                Some(format!(
                    "{} · {}{}",
                    owner.rsplit("::").next()?,
                    chars.next()?.to_uppercase(),
                    chars.as_str()
                ))
            })
            .unwrap_or_else(|| target.display_name().into_owned());
        connections.push(Connection {
            target: l.to.node,
            label,
            pin: pin.into(),
            inputs,
            flow,
        });
    }
    let section = g
        .frames
        .iter()
        .filter(|f| f.contains(node.position, [0., 0.]))
        .min_by(|a, b| (a.size[0] * a.size[1]).total_cmp(&(b.size[0] * b.size[1])))
        .map(|f| f.title.clone())
        .unwrap_or_default();
    GraphReference {
        path: path.to_owned(),
        file: relative.to_string_lossy().replace('\\', "/"),
        function,
        function_name: name.into(),
        node: id,
        label: node.display_name().into_owned(),
        section,
        access,
        site,
        connections,
        rust_type: ty,
    }
}
