use super::{Editor, document::Document};
use crate::{
    graph::{Graph, HttpAction, Kind},
    project::{CargoProject, rust_modules::ModuleTree},
};
use std::{collections::BTreeSet, path::PathBuf};

const CLI: &str = "CLI commands";
const HTTP: &str = "HTTP routes";
const QUEUE: &str = "Queue handlers";
const USER_EVENTS: &str = "User events";

#[derive(Clone)]
pub(super) struct Entry {
    pub group: &'static str,
    pub title: String,
    pub detail: String,
    pub destination: Option<(PathBuf, usize)>,
}

impl Editor {
    pub(super) fn refresh_event_graph(&mut self) {
        let entries = self.session.project.as_ref().map_or_else(Vec::new, |project| {
            let current = self.session
                .document
                .as_ref()
                .map(|document| (document, self.session.function, &self.session.graph));
            build(project, current)
        });
        self.sidebar.event_entries = entries;
    }
}

fn build(project: &CargoProject, current: Option<(&Document, usize, &Graph)>) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();
    for package in &project.packages {
        for target in &package.targets {
            let tree = ModuleTree::read(&target.src_path, &project.workspace_root);

            if target.run_flag().is_some() {
                let path = target
                    .src_path
                    .canonicalize()
                    .unwrap_or_else(|_| target.src_path.clone());
                let document = current
                    .filter(|(document, _, _)| document.path == path)
                    .map(|(document, _, _)| document);
                let opened;
                let document = match document {
                    Some(document) => Some(document),
                    None => match Document::for_search(&path) {
                        Ok(document) => {
                            opened = document;
                            Some(&opened)
                        }
                        Err(_) => None,
                    },
                };
                let main = document.and_then(|document| {
                    document.functions.items.iter().position(|function| {
                        function.name == "main"
                            && function.owner.is_none()
                            && function.module_path().is_empty()
                    })
                });
                push(
                    &mut entries,
                    &mut seen,
                    Entry {
                        group: CLI,
                        title: target.name.clone(),
                        detail: format!(
                            "{} · {}",
                            if target.kind.iter().any(|kind| kind == "example") {
                                "example"
                            } else {
                                "bin"
                            },
                            package.name
                        ),
                        destination: main.map(|index| (path, index)),
                    },
                );
            }

            for (path, _) in tree.files() {
                let path = path.to_path_buf();
                let document = current
                    .filter(|(document, _, _)| document.path == path)
                    .map(|(document, _, _)| document);
                let opened;
                let document = match document {
                    Some(document) => Some(document),
                    None => match Document::for_search(&path) {
                        Ok(document) => {
                            opened = document;
                            Some(&opened)
                        }
                        Err(_) => None,
                    },
                };
                let Some(document) = document else { continue };

                for (index, function) in document.functions.items.iter().enumerate() {
                    if !function.has_body() {
                        continue;
                    }

                    if function.owner.is_some() {
                        continue;
                    }

                    let current_graph = current.filter(|(active, current_index, _)| {
                        active.path == path && *current_index == index
                    });
                    let saved_graph;
                    let graph = match current_graph {
                        Some((_, _, graph)) => graph,
                        None => match document.select_graph(index) {
                            Ok(graph) => {
                                saved_graph = graph;
                                &saved_graph
                            }
                            Err(_) => continue,
                        },
                    };
                    for node in graph.nodes.values() {
                        let method = match node.kind {
                            Kind::HttpAction(HttpAction::AddRoute(method))
                            | Kind::HttpRoute(method) => method,
                            _ => continue,
                        };
                        let route = node.value.trim();
                        let handler = node.http_handler.trim();
                        let destination = (!handler.is_empty())
                            .then(|| resolve_handler(&tree, handler, current))
                            .flatten();
                        let detail = if handler.is_empty() {
                            "Request scope · handler not assigned".to_owned()
                        } else {
                            format!("Request scope · {handler} · {}", function.name)
                        };
                        push(
                            &mut entries,
                            &mut seen,
                            Entry {
                                group: HTTP,
                                title: format!("{} {}", method.label(), route),
                                detail,
                                destination,
                            },
                        );
                    }

                    if let Some(event) = &graph.user_event {
                        let parameters = graph
                            .nodes
                            .values()
                            .find(|node| node.kind == Kind::Start)
                            .map(|start| {
                                start
                                    .entry_inputs
                                    .iter()
                                    .map(|input| format!("{}: {}", input.name, input.rust_type))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            })
                            .filter(|parameters| !parameters.is_empty())
                            .unwrap_or_else(|| "no parameters".into());
                        push(
                            &mut entries,
                            &mut seen,
                            Entry {
                                group: USER_EVENTS,
                                title: function.name.clone(),
                                detail: format!(
                                    "({parameters}) · {} · limit {}",
                                    event.reentry.label(),
                                    event.dispatch_limit
                                ),
                                destination: Some((path.clone(), index)),
                            },
                        );
                    }

                    let Some(source) = document.source.get(function.item_range.clone()) else {
                        continue;
                    };
                    let Ok(item) = syn::parse_str::<syn::ItemFn>(source) else {
                        continue;
                    };
                    for attr in item.attrs.iter().filter(|attr| is_queue_handler(attr)) {
                        let queue_name = queue_name(attr);
                        let detail = queue_name.map_or_else(
                            || format!("{} · {}", package.name, function.name),
                            |name| format!("Queue: {name} · {}", function.name),
                        );
                        push(
                            &mut entries,
                            &mut seen,
                            Entry {
                                group: QUEUE,
                                title: function.name.clone(),
                                detail,
                                destination: Some((path.clone(), index)),
                            },
                        );
                    }
                }
            }
        }
    }
    entries.sort_by(|left, right| {
        left.group
            .cmp(right.group)
            .then_with(|| left.title.cmp(&right.title))
            .then_with(|| left.detail.cmp(&right.detail))
    });
    entries
}

fn push(entries: &mut Vec<Entry>, seen: &mut BTreeSet<String>, entry: Entry) {
    let destination = entry
        .destination
        .as_ref()
        .map(|(path, index)| format!("{}:{index}", path.display()))
        .unwrap_or_default();
    let identity = format!(
        "{}\0{}\0{}\0{}",
        entry.group, entry.title, entry.detail, destination
    );
    if seen.insert(identity) {
        entries.push(entry);
    }
}

fn resolve_handler(
    tree: &ModuleTree,
    path: &str,
    current: Option<(&Document, usize, &Graph)>,
) -> Option<(PathBuf, usize)> {
    let normalized = path
        .trim_start_matches("crate::")
        .trim_start_matches("self::");
    let file = tree.function_file(normalized)?;
    let active = current.filter(|(document, _, _)| document.path == file);
    let opened;
    let document = match active {
        Some((document, _, _)) => document,
        None => {
            opened = Document::for_search(file).ok()?;
            &opened
        }
    };
    let exact: Vec<_> = document
        .functions
        .items
        .iter()
        .enumerate()
        .filter(|(_, function)| function.name == normalized)
        .map(|(index, _)| index)
        .collect();
    let index = match exact.as_slice() {
        [index] => *index,
        [] => {
            let short = normalized.rsplit("::").next()?;
            let matches: Vec<_> = document
                .functions
                .items
                .iter()
                .enumerate()
                .filter(|(_, function)| function.name == short && function.owner.is_none())
                .map(|(index, _)| index)
                .collect();
            let [index] = matches.as_slice() else {
                return None;
            };
            *index
        }
        _ => return None,
    };
    Some((file.to_path_buf(), index))
}

fn is_queue_handler(attr: &syn::Attribute) -> bool {
    let segments: Vec<_> = attr
        .path()
        .segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect();
    let Some(last) = segments.last().map(String::as_str) else {
        return false;
    };
    matches!(last, "queue_handler" | "queue_consumer" | "consumer")
        || (segments.iter().any(|segment| segment == "queue")
            && matches!(last, "handler" | "consumer"))
}

fn queue_name(attr: &syn::Attribute) -> Option<String> {
    use syn::parse::Parser as _;
    let syn::Meta::List(list) = &attr.meta else {
        return None;
    };
    if let Ok(name) = syn::parse2::<syn::LitStr>(list.tokens.clone()) {
        return Some(name.value());
    }
    let parser = syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated;
    parser
        .parse2(list.tokens.clone())
        .ok()?
        .into_iter()
        .find_map(|meta| {
            let syn::Meta::NameValue(value) = meta else {
                return None;
            };
            if !["queue", "topic", "channel"]
                .iter()
                .any(|key| value.path.is_ident(key))
            {
                return None;
            }
            let syn::Expr::Lit(literal) = value.value else {
                return None;
            };
            let syn::Lit::Str(name) = literal.lit else {
                return None;
            };
            Some(name.value())
        })
}
