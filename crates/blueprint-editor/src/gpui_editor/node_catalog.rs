use super::{Editor, canvas::Symbol, document::Document};
use crate::{
    graph::{Graph, HttpAction, HttpMethod, Kind, NODE_TEMPLATES, Node, ResponseFormat},
    project::reverse::MemberKind,
    rust_nodes::{Documentation, Parameter, RustFunction},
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

fn request_runtime_methods() -> Vec<RustFunction> {
    type Definition<'a> = (&'a str, &'a str, Option<(&'a str, &'a str)>, &'a str);
    let definitions: [Definition<'_>; 6] = [
        ("ApplicationState", "get", None, "&T"),
        ("ApplicationState", "shared", None, "std::sync::Arc<T>"),
        ("RequestState", "get", None, "&'request Request"),
        (
            "RequestEventDispatcher",
            "bind",
            Some(("callback", "RequestEventListener<'request, T>")),
            "RequestSubscriptionId",
        ),
        (
            "RequestEventDispatcher",
            "unbind",
            Some(("id", "RequestSubscriptionId")),
            "bool",
        ),
        (
            "RequestEventDispatcher",
            "call",
            Some(("payload", "T")),
            "usize",
        ),
    ];
    definitions
        .into_iter()
        .map(|(owner, name, parameter, returns)| {
            let mut parameters = vec![Parameter {
                name: "self".into(),
                rust_type: "&self".into(),
                value: String::new(),
            }];
            let arguments = parameter.map_or_else(String::new, |(name, rust_type)| {
                parameters.push(Parameter {
                    name: name.into(),
                    rust_type: rust_type.into(),
                    value: String::new(),
                });
                format!(", {name}: {rust_type}")
            });
            RustFunction {
                path: format!("crate::request_events::{owner}::{name}"),
                parameters,
                returns: returns.into(),
                method: true,
                docs: Documentation {
                    signature: format!("fn {name}(&self{arguments}) -> {returns}"),
                    ..Documentation::default()
                },
            }
        })
        .collect()
}

fn blueprint_call_location(module: &str, name: &str, group: &str) -> (String, String) {
    if module == "request_events" {
        let (category, title) = match name {
            "new_application_state" => {
                ("Project::State::Application", "New Application State")
            }
            "new_request_state" => ("Project::State::Request", "Wrap Request Data"),
            "new_request_dispatcher" => {
                ("Project::Events::Request", "New Request Event Scope")
            }
            _ => ("Project::Functions", name),
        };
        (category.to_owned(), title.to_owned())
    } else if module == "request_events::ApplicationState" {
        let title = match name {
            "get" => "Get Application State",
            "shared" => "Clone Application State",
            _ => name,
        };
        (
            "Project::State::Application".to_owned(),
            title.to_owned(),
        )
    } else if module == "request_events::RequestState" {
        let title = match name {
            "get" => "Read Request Data",
            _ => name,
        };
        ("Project::State::Request".to_owned(), title.to_owned())
    } else if module == "request_events::RequestEventDispatcher" {
        let title = match name {
            "bind" => "Bind Request Listener",
            "unbind" => "Unbind Request Listener",
            "call" => "Call Request Event",
            _ => name,
        };
        ("Project::Events::Request".to_owned(), title.to_owned())
    } else if module == "event_dispatcher" {
        (
            "Project::Events".to_owned(),
            match name {
                "new_dispatcher" => "New Event Dispatcher".to_owned(),
                "bind" => "Bind".to_owned(),
                "unbind" => "Unbind".to_owned(),
                "call" => "Call".to_owned(),
                _ => name.to_owned(),
            },
        )
    } else if module == "channels" {
        (
            "Project::Channels".to_owned(),
            match name {
                "bounded_channel" => "Create Bounded Channel".to_owned(),
                "try_send" => "Try Send".to_owned(),
                "try_receive" => "Try Receive".to_owned(),
                "close_channel" => "Close Channel".to_owned(),
                "disconnect_receiver" => "Disconnect Receiver".to_owned(),
                "capacity" => "Capacity".to_owned(),
                _ => name.to_owned(),
            },
        )
    } else if module == "timers" {
        let category = if matches!(
            name,
            "test_scheduler" | "new_test_clock" | "advance_test_clock"
        ) {
            "Project::Timers::Testing"
        } else {
            "Project::Timers"
        };
        (
            category.to_owned(),
            match name {
                "system_scheduler" => "Create Timer Scheduler".to_owned(),
                "test_scheduler" => "Create Test Scheduler".to_owned(),
                "new_test_clock" => "Create Test Clock".to_owned(),
                "advance_test_clock" => "Advance Test Clock".to_owned(),
                "delay" => "Delay".to_owned(),
                "set_timer" => "Set Timer".to_owned(),
                "set_repeating_timer" => "Set Repeating Timer".to_owned(),
                "cancel_timer" => "Cancel Timer".to_owned(),
                _ => name.to_owned(),
            },
        )
    } else if module == "tasks" {
        (
            "Project::Tasks".to_owned(),
            match name {
                "new_task_manager" => "Create Task Manager".to_owned(),
                "spawn_async_task" => "Spawn Async Task".to_owned(),
                "cancel_task" => "Cancel Task".to_owned(),
                "timeout_task" => "Await with Timeout".to_owned(),
                "shutdown_tasks" => "Stop Tasks".to_owned(),
                "spawn_service_task" => "Spawn Service Task".to_owned(),
                "cancel_service_task" => "Cancel Service Task".to_owned(),
                "shutdown_service_tasks" => "Stop Service Tasks".to_owned(),
                _ => name.to_owned(),
            },
        )
    } else if matches!(module, "" | "self") {
        (group.to_owned(), name.to_owned())
    } else {
        (format!("{group}::{module}"), name.to_owned())
    }
}

#[cfg(test)]
#[path = "catalog_matrix.rs"]
mod matrix;

pub(super) struct NodeAction {
    pub category: String,
    pub title: String,
    pub tag: &'static str,
    pub node: Node,
    pub visual_macro: Option<super::visual_macros::Definition>,
}

impl NodeAction {
    fn new(category: &str, title: &str, tag: &'static str, node: Node) -> Self {
        Self {
            category: category.into(),
            title: title.into(),
            tag,
            node,
            visual_macro: None,
        }
    }

    pub(super) fn visual_macro(definition: super::visual_macros::Definition) -> Self {
        Self {
            category: "Project::Visual Macros".into(),
            title: definition.name.clone(),
            tag: "macro",
            node: Node::new(Kind::Print),
            visual_macro: Some(definition),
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
                "Project::Local variables",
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
            MemberKind::Constant => ("Project::Constants", "const"),
            MemberKind::Static => ("Project::Statics", "static"),
            MemberKind::Macro => ("Project::Macros", "macro"),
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
                &format!("Project::{category}"),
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
        let mut nodes = blueprint_symbols(self.session.graph(), self.session.document.as_ref(), self.session.function)?;
        nodes.extend(super::visual_macros::actions(self)?);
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
        nodes.push(NodeAction::new(
            "Collections",
            "Slice · Contains",
            "method",
            Node::call(crate::rust_nodes::standard::slice_contains()),
        ));
        for plugin in self.session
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
        let bounded = self.bound_calls();
        let project = self.session.calls.iter().map(|f| ("Project::Functions", f))
            .chain(bounded.iter().map(|f|("Project::Trait bounds",f)));
        let imported = self.session.graph()
            .modules
            .iter()
            .flat_map(|m| &m.functions)
            .map(|f| ("Imported modules", f));
        let libraries = self.libs.indexed_calls().map(|f| ("Libraries", f));
        let standard = self.session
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
            let module = module.strip_prefix("crate::").unwrap_or(module);
            let (category, title) = blueprint_call_location(module, name, group);
            let node = Node::call(f.clone());
            nodes.push(NodeAction::new(
                &category,
                &title,
                if f.method { "method" } else { "fn" },
                node,
            ));
        }
        if self.session.calls.iter().any(|function| {
            function
                .path
                .ends_with("request_events::new_request_dispatcher")
        }) {
            for function in request_runtime_methods() {
                let (module, name) = function
                    .path
                    .rsplit_once("::")
                    .unwrap_or(("", &function.path));
                let (category, title) =
                    blueprint_call_location(module, name, "Project::Functions");
                nodes.push(NodeAction::new(
                    &category,
                    &title,
                    "method",
                    Node::call(function),
                ));
            }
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
    fn typed_channel_functions_appear_in_my_blueprint_channels() {
        for (function, title) in [
            ("bounded_channel", "Create Bounded Channel"),
            ("try_send", "Try Send"),
            ("try_receive", "Try Receive"),
            ("close_channel", "Close Channel"),
            ("disconnect_receiver", "Disconnect Receiver"),
            ("capacity", "Capacity"),
        ] {
            assert_eq!(
                blueprint_call_location("channels", function, "Project::Functions"),
                ("Project::Channels".to_owned(), title.to_owned())
            );
        }
    }

    #[test]
    fn timer_functions_appear_in_timer_and_testing_groups() {
        for (function, category, title) in [
            (
                "system_scheduler",
                "Project::Timers",
                "Create Timer Scheduler",
            ),
            ("delay", "Project::Timers", "Delay"),
            ("set_timer", "Project::Timers", "Set Timer"),
            (
                "set_repeating_timer",
                "Project::Timers",
                "Set Repeating Timer",
            ),
            ("cancel_timer", "Project::Timers", "Cancel Timer"),
            (
                "new_test_clock",
                "Project::Timers::Testing",
                "Create Test Clock",
            ),
            (
                "test_scheduler",
                "Project::Timers::Testing",
                "Create Test Scheduler",
            ),
            (
                "advance_test_clock",
                "Project::Timers::Testing",
                "Advance Test Clock",
            ),
        ] {
            assert_eq!(
                blueprint_call_location("timers", function, "Project::Functions"),
                (category.to_owned(), title.to_owned())
            );
        }
    }

    #[test]
    fn background_task_functions_appear_in_my_blueprint_tasks() {
        for (function, title) in [
            ("new_task_manager", "Create Task Manager"),
            ("spawn_async_task", "Spawn Async Task"),
            ("cancel_task", "Cancel Task"),
            ("timeout_task", "Await with Timeout"),
            ("shutdown_tasks", "Stop Tasks"),
            ("spawn_service_task", "Spawn Service Task"),
            ("cancel_service_task", "Cancel Service Task"),
            ("shutdown_service_tasks", "Stop Service Tasks"),
        ] {
            assert_eq!(
                blueprint_call_location("tasks", function, "Project::Functions"),
                ("Project::Tasks".to_owned(), title.to_owned())
            );
        }
    }

    #[test]
    fn request_state_and_event_operations_have_explicit_catalog_scopes() {
        for (module, function, category, title) in [
            (
                "request_events",
                "new_application_state",
                "Project::State::Application",
                "New Application State",
            ),
            (
                "request_events",
                "new_request_state",
                "Project::State::Request",
                "Wrap Request Data",
            ),
            (
                "request_events",
                "new_request_dispatcher",
                "Project::Events::Request",
                "New Request Event Scope",
            ),
        ] {
            assert_eq!(
                blueprint_call_location(module, function, "Project::Functions"),
                (category.to_owned(), title.to_owned())
            );
        }
        for function in request_runtime_methods() {
            assert!(function.method, "{}", function.path);
            let Some((module, name)) = function.path.rsplit_once("::") else { panic!("Missing module in {}", function.path) };
            let module = module.strip_prefix("crate::").unwrap_or(module);
            let expected_category = if module.ends_with("::ApplicationState") {
                "Project::State::Application"
            } else if module.ends_with("::RequestState") {
                "Project::State::Request"
            } else {
                "Project::Events::Request"
            };
            let expected_title = match (expected_category, name) {
                ("Project::State::Application", "get") => "Get Application State",
                ("Project::State::Application", "shared") => "Clone Application State",
                ("Project::State::Request", "get") => "Read Request Data",
                (_, "bind") => "Bind Request Listener",
                (_, "unbind") => "Unbind Request Listener",
                (_, "call") => "Call Request Event",
                _ => name,
            };
            let (category, title) =
                blueprint_call_location(module, name, "Project::Functions");
            assert_eq!(
                (category.as_str(), title.as_str()),
                (expected_category, expected_title)
            );
        }
    }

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
        let mut doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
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
        assert_eq!(make.struct_type, "Reply");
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
        doc.save_graph_with(&blueprint_infrastructure::storage::Disk, 0, &graph)?;
        assert_eq!(Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?.select_graph(0)?, graph);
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
            let doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &src.join(file))?;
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
