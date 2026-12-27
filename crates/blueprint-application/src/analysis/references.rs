//! Resolves analyzer offsets and named type references to nodes in a document.
use super::ReferenceLocation;
use crate::{
    document::Document,
    graph::{Graph, NodeId},
};
use std::path::PathBuf;

pub struct GraphReference {
    pub path: PathBuf,
    pub function: usize,
    pub node: NodeId,
    pub label: String,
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
            if active_path.as_ref() == Some(&path) {
                if let Some(document) = &self.document {
                    for location in locations {
                        if let Some(result) = graph_reference(
                            document,
                            &path,
                            &location,
                            Some((self.function, &self.graph)),
                            root.as_deref(),
                        ) {
                            results.push(result);
                        }
                    }
                }
            } else if let Ok(document) = Document::for_search_with(documents, &path) {
                for location in locations {
                    if let Some(result) =
                        graph_reference(&document, &path, &location, None, root.as_deref())
                    {
                        results.push(result);
                    }
                }
            }
        }
        if let Some(identity) = identity {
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
                        results.extend(type_field_references(
                            document,
                            &canonical,
                            Some((self.function, &self.graph)),
                            root.as_deref(),
                            identity,
                        ));
                    }
                } else if let Ok(document) = Document::for_search_with(documents, &canonical) {
                    results.extend(type_field_references(
                        &document,
                        &canonical,
                        None,
                        root.as_deref(),
                        identity,
                    ));
                }
            }
        }
        results.sort_by(|left, right| left.label.cmp(&right.label));
        results.dedup_by(|left, right| {
            left.path == right.path && left.function == right.function && left.node == right.node
        });
        Ok(results)
    }
}
