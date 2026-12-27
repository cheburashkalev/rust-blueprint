use super::{Document, Editor, Tab, analyzer::ReferenceLocation};
use crate::graph::{Graph, NodeId};
use anyhow::Context as _;
use std::path::PathBuf;

pub(super) struct GraphReference {
    pub path: PathBuf,
    pub function: usize,
    pub node: NodeId,
    pub label: String,
}

#[derive(Clone)]
pub(super) struct TypeIdentity {
    pub name: String,
    pub scope: Vec<String>,
}

impl Editor {
    pub(super) fn collect_graph_references(
        &mut self,
        locations: Vec<ReferenceLocation>,
    ) -> anyhow::Result<()> {
        let root = self.session
            .project
            .as_ref()
            .map(|project| project.workspace_root.canonicalize())
            .transpose()?;
        let active_path = self.session
            .document
            .as_ref()
            .map(|document| document.path.canonicalize())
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
            if active_path.as_ref() == Some(&path) {
                if let Some(document) = &self.session.document {
                    for location in locations {
                        if let Some(result) = graph_reference(
                            document,
                            &path,
                            &location,
                            Some((self.session.function, &self.session.graph)),
                            root.as_deref(),
                        ) {
                            results.push(result);
                        }
                    }
                }
            } else if let Ok(document) = Document::open(&path) {
                for location in locations {
                    if let Some(result) =
                        graph_reference(&document, &path, &location, None, root.as_deref())
                    {
                        results.push(result);
                    }
                }
            }
        }
        if let Some(identity) = self.reference_type.clone() {
            let mut paths = self.session.files.clone();
            if let Some(path) = self.session.document.as_ref().map(|document| document.path.clone()) {
                paths.push(path);
            }
            paths.sort();
            paths.dedup();
            for path in paths
                .into_iter()
                .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
            {
                let canonical = path.canonicalize().unwrap_or(path.clone());
                if root
                    .as_ref()
                    .is_some_and(|root| !canonical.starts_with(root))
                {
                    continue;
                }
                let active = active_path.as_ref() == Some(&canonical);
                if active {
                    if let Some(document) = &self.session.document {
                        results.extend(type_field_references(
                            document,
                            &canonical,
                            Some((self.session.function, &self.session.graph)),
                            root.as_deref(),
                            &identity,
                        ));
                    }
                } else if let Ok(document) = Document::open(&canonical) {
                    results.extend(type_field_references(
                        &document,
                        &canonical,
                        None,
                        root.as_deref(),
                        &identity,
                    ));
                }
            }
        }
        results.sort_by(|left, right| left.label.cmp(&right.label));
        results.dedup_by(|left, right| {
            left.path == right.path && left.function == right.function && left.node == right.node
        });
        self.graph_references = results;
        self.show_tab(Tab::References);
        Ok(())
    }

    pub(super) fn open_graph_reference(&mut self, index: usize) -> anyhow::Result<()> {
        let reference = self
            .graph_references
            .get(index)
            .context("Reference result no longer exists")?;
        let path = reference.path.clone();
        let function = reference.function;
        let node = reference.node;
        let same_document = self.session
            .document
            .as_ref()
            .is_some_and(|document| document.path.canonicalize().ok().as_ref() == Some(&path));
        if !same_document || self.session.function != function {
            self.open_source(&path, Some(function))?;
        }
        anyhow::ensure!(
            self.session.document.as_ref().is_some_and(|document| {
                document.path.canonicalize().ok().as_ref() == Some(&path)
            }) && self.session.function == function,
            "Could not open the graph containing this reference"
        );
        anyhow::ensure!(
            self.session.graph.nodes.contains_key(&node),
            "The referenced node is no longer in this graph"
        );
        self.selected = Some(node);
        self.canvas_state.selection.clear();
        let position = self.session.graph.nodes[&node].position;
        self.pan = [
            self.bounds[0] * 0.5 - position[0] * self.zoom,
            self.bounds[1] * 0.5 - position[1] * self.zoom,
        ];
        self.reveal_pane(crate::gpui_editor::dock::Pane::Blueprint);
        Ok(())
    }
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
            results.push(GraphReference {
                path: path.to_owned(),
                function: index,
                node: node_id,
                label: format!(
                    "{}  ›  {}  ›  {}",
                    relative.display(),
                    function.name,
                    node.display_name()
                ),
            });
        }
    }
    results
}

fn graph_reference(
    document: &Document,
    path: &std::path::Path,
    location: &ReferenceLocation,
    active_graph: Option<(usize, &Graph)>,
    root: Option<&std::path::Path>,
) -> Option<GraphReference> {
    let function = document
        .functions
        .items
        .iter()
        .enumerate()
        .filter(|(_, function)| function.item_range.contains(&location.offset))
        .min_by_key(|(_, function)| function.item_range.len())?;
    let (index, definition) = function;
    if !definition.has_body() {
        return None;
    }
    let owned_graph;
    let graph = if let Some((active_index, graph)) = active_graph
        && active_index == index
    {
        graph
    } else {
        owned_graph = document.select_graph(index).ok()?;
        &owned_graph
    };
    let node = document
        .source_spans(index, graph)
        .ok()?
        .node_at(location.offset)?;
    let node_data = graph.nodes.get(&node)?;
    let relative = root
        .and_then(|root| path.strip_prefix(root).ok())
        .unwrap_or(path);
    Some(GraphReference {
        path: path.to_owned(),
        function: index,
        node,
        label: format!(
            "{}  ›  {}  ›  {}",
            relative.display(),
            definition.name,
            node_data.display_name()
        ),
    })
}
