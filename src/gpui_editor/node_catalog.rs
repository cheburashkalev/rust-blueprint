use super::{Editor, canvas::Symbol, document::Document};
use crate::{
    graph::{Graph, HttpAction, HttpMethod, Kind, NODE_TEMPLATES, Node, ResponseFormat},
    project::reverse::MemberKind,
};
use anyhow::{Context as _, Result};
use std::collections::BTreeSet;

const HTTP_ACTIONS: [HttpAction; 6] = [
    HttpAction::CreateServer,
    HttpAction::AddRoute(HttpMethod::Get),
    HttpAction::Serve,
    HttpAction::ReadJson,
    HttpAction::MakeJson,
    HttpAction::Respond(ResponseFormat::Json),
];
#[cfg(test)]
#[path = "catalog_matrix.rs"]
mod matrix;

pub(super) struct NodeAction {
    pub category: String,
    pub title: String,
    pub tag: &'static str,
    pub node: Node,
}

impl NodeAction {
    fn new(category: &str, title: &str, tag: &'static str, node: Node) -> Self {
        Self {
            category: category.into(),
            title: title.into(),
            tag,
            node,
        }
    }
}

fn blueprint_symbols(
    graph: &Graph,
    document: Option<&Document>,
    index: usize,
) -> Result<Vec<NodeAction>> {
    let mut actions = Vec::new();
    let mut locals = BTreeSet::new();
    for node in graph.nodes.values() {
        let Some(symbol) = node.local_binding.as_ref().and_then(Symbol::local) else {
            continue;
        };
        let Symbol::Value { name, mutable, ty } = &symbol else {
            continue;
        };
        if !locals.insert((name.clone(), *mutable, ty.clone())) {
            continue;
        }
        for set in [false, true].into_iter().filter(|set| !*set || *mutable) {
            let verb = if set { "Set" } else { "Get" };
            actions.push(NodeAction::new(
                "My Blueprint::Local variables",
                &format!("{verb} {name}"),
                if set { "set" } else { "get" },
                symbol.template(set)?,
            ));
        }
    }
    let Some((doc, caller)) = document.and_then(|d| Some((d, d.functions.items.get(index)?)))
    else {
        return Ok(actions);
    };
    for member in &doc.functions.members {
        let Some(symbol) = Symbol::member(member, caller, &doc.source) else {
            continue;
        };
        let (group, tag) = match member.kind {
            MemberKind::Constant => ("My Blueprint::Constants", "const"),
            MemberKind::Static => ("My Blueprint::Statics", "static"),
            MemberKind::Macro => ("My Blueprint::Macros", "macro"),
        };
        actions.push(NodeAction::new(
            group,
            &member.name,
            tag,
            symbol.template(false)?,
        ));
    }
    for definition in doc
        .functions
        .types
        .iter()
        .filter(|d| d.scope == caller.module_path())
    {
        let (category, tag) = match definition.kind() {
            crate::project::custom_types::TypeKind::Structure => ("Structures", "struct"),
            crate::project::custom_types::TypeKind::Enum => ("Enums", "enum"),
            crate::project::custom_types::TypeKind::Alias => continue,
        };
        for syntax in definition.constructors() {
            let title = syntax.title.clone();
            let node = Symbol::Constructor(syntax).template(false)?;
            actions.push(NodeAction::new(
                &format!("My Blueprint::{category}"),
                &title,
                tag,
                node,
            ));
        }
    }
    Ok(actions)
}

impl Editor {
    pub(super) fn node_catalog(&self) -> Result<Vec<NodeAction>> {
        let mut nodes = blueprint_symbols(&self.graph, self.document.as_ref(), self.function)?;
        for action in HTTP_ACTIONS {
            let kind = Kind::HttpAction(action);
            nodes.push(NodeAction::new(
                "HTTP API",
                kind.name(),
                "HTTP",
                Node::new(kind),
            ));
        }
        for (group, kinds) in Kind::PALETTE {
            let (group, tag) = match group {
                "EXECUTION" => ("Flow Control", "flow"),
                "LITERALS" => ("Literals", "value"),
                "OPERATORS" => ("Operators", "op"),
                "OPTION & RESULT" => ("Option & Result", "enum"),
                "RUST" => ("Rust", "node"),
                json => (json, "JSON"),
            };
            for &kind in kinds {
                if !self.settings.advanced_rust_nodes
                    && matches!(kind, Kind::RustBlock | Kind::RustStatement | Kind::RustExpr)
                {
                    continue;
                }
                let tag = if kind == Kind::Println { "macro" } else { tag };
                nodes.push(NodeAction::new(
                    group,
                    kind.name(),
                    tag,
                    Node::palette(kind),
                ));
            }
        }
        for template in NODE_TEMPLATES
            .as_ref()
            .context("Invalid built-in node templates")?
        {
            if template.group == "Nightly Rust" && !self.settings.advanced_rust_nodes {
                continue;
            }
            nodes.push(NodeAction::new(
                template.group,
                template.label,
                if template.group == "Macros" {
                    "macro"
                } else {
                    "node"
                },
                template.node.clone(),
            ));
        }
        for plugin in self
            .plugins
            .enabled()
            .filter(|p| p.description.group != "HTTP API")
        {
            for definition in &plugin.description.nodes {
                let mut node = Node::new(definition.kind);
                node.value.clone_from(&definition.default_value);
                nodes.push(NodeAction::new(
                    &plugin.description.group,
                    definition.kind.name(),
                    "node",
                    node,
                ));
            }
        }
        let mut seen = BTreeSet::new();
        let project = self.calls.iter().map(|f| ("My Blueprint::Functions", f));
        let imported = self
            .graph
            .modules
            .iter()
            .flat_map(|m| &m.functions)
            .map(|f| ("Imported modules", f));
        let libraries = self.libs.indexed_calls().map(|f| ("Libraries", f));
        let standard = self
            .standard
            .iter()
            .filter(|_| self.settings.advanced_rust_nodes)
            .flat_map(|s| &s.functions)
            .map(|f| ("Standard library", f));
        for (group, f) in project.chain(imported).chain(libraries).chain(standard) {
            if !seen.insert((
                &f.path,
                f.parameters
                    .iter()
                    .map(|p| &p.rust_type)
                    .collect::<Vec<_>>(),
                &f.returns,
            )) {
                continue;
            }
            let (module, name) = f.path.rsplit_once("::").unwrap_or(("", &f.path));
            let category = if matches!(module, "" | "self") {
                group.to_owned()
            } else {
                format!("{group}::{module}")
            };
            let node = Node::call(f.clone());
            nodes.push(NodeAction::new(
                &category,
                name,
                if f.method { "method" } else { "fn" },
                node,
            ));
        }
        Ok(nodes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Link, NodeId, OutputType, Pin};
    use std::{fs, process::Command};

    #[test]
    fn project_actions_construct_typed_values_and_survive_reopen() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("main.rs");
        fs::write(
            &path,
            r#"
struct Reply { ok: bool, count: i64 }
enum Status { Ready, Failed(i64) }
const COUNT: i64 = 7;
macro_rules! show { ($arg:expr) => { println!("{}", $arg) } }
fn main() { let mut ready: bool = true; let retries: i64 = COUNT; }
fn other() {}
"#,
        )?;
        let mut doc = Document::open(&path)?;
        let mut graph = doc.select_graph(0)?;
        let actions = blueprint_symbols(&graph, Some(&doc), 0)?;
        let find = |name| {
            actions
                .iter()
                .find(|a| a.title == name)
                .map(|a| &a.node)
                .with_context(|| format!("Missing action {name}"))
        };
        assert_eq!(find("Set ready")?.kind, Kind::VariableSet);
        assert!(find("Set retries").is_err());
        assert_eq!(find("show")?.kind, Kind::RustInvoke);
        assert_eq!(find("Make Status::Failed")?.pin_count(false), 1);
        assert!(
            blueprint_symbols(&doc.select_graph(1)?, Some(&doc), 1)?
                .iter()
                .all(|a| a.title != "Get ready")
        );
        let make = find("Make Reply")?;
        let count = find("COUNT")?;
        assert_eq!(
            OutputType::from_node(count, 0)
                .context("Missing constant output")?
                .input_on(make),
            Some((1, "count"))
        );
        let constructor = graph.place(make.clone(), [650., 100.])?;
        let value = graph.place(count.clone(), [320., 160.])?;
        let ready = graph.place(find("Get ready")?.clone(), [320., 80.])?;
        let connect = |graph: &mut Graph, from, to, slot| {
            graph.connect(Link {
                from: Pin {
                    node: from,
                    slot: 0,
                },
                to: Pin { node: to, slot },
            })
        };
        assert!(connect(&mut graph, value, constructor, 0).is_err());
        connect(&mut graph, value, constructor, 1)?;
        connect(&mut graph, ready, constructor, 0)?;
        let end = graph
            .nodes
            .iter()
            .find(|(id, n)| {
                n.kind == Kind::RustLet
                    && !graph.links.iter().any(|l| {
                        l.from
                            == Pin {
                                node: **id,
                                slot: 0,
                            }
                    })
            })
            .map(|(id, _)| *id)
            .unwrap_or(NodeId(0));
        let evaluate = graph.add(
            Kind::RustAction(crate::graph::RustAction::Evaluate(true)),
            [900., 20.],
        )?;
        connect(&mut graph, end, evaluate, 0)?;
        connect(&mut graph, constructor, evaluate, 1)?;
        doc.save_graph(0, &graph)?;
        assert_eq!(Document::open(&path)?.select_graph(0)?, graph);
        let output = Command::new("rustc")
            .arg("--edition=2024")
            .arg(&path)
            .arg("--out-dir")
            .arg(dir.path())
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }

    #[test]
    fn console_and_library_start_with_saved_graphs() -> Result<()> {
        use crate::project::{ProjectKind, create_cargo_project};
        let dir = tempfile::tempdir()?;
        for (kind, name, file, end) in [
            (ProjectKind::Binary, "console", "main.rs", Kind::Print),
            (
                ProjectKind::Library,
                "library",
                "lib.rs",
                Kind::RustAction(crate::graph::RustAction::FunctionReturn {
                    implicit_tail: false,
                }),
            ),
        ] {
            let manifest = create_cargo_project(dir.path(), name, kind)?;
            let src = manifest
                .parent()
                .context("Missing project directory")?
                .join("src");
            let doc = Document::open(&src.join(file))?;
            assert!(
                src.join(".rust-blueprint")
                    .join(format!("{file}.json"))
                    .is_file()
            );
            let graph = doc.select_graph(0)?;
            assert!(graph.nodes.values().any(|n| n.kind == end));
            assert!(
                graph
                    .nodes
                    .values()
                    .any(|n| n.kind == Kind::Text && n.value == "Hello, Rust!")
            );
            let output = Command::new("rustc")
                .arg(src.join(file))
                .arg("--crate-type")
                .arg(if kind == ProjectKind::Library {
                    "lib"
                } else {
                    "bin"
                })
                .arg("--out-dir")
                .arg(dir.path())
                .output()?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Ok(())
    }
}
