use anyhow::{Context as _, Result};
use std::sync::{Arc, Mutex, MutexGuard, atomic::AtomicBool};

use super::{
    ProjectKind, create_cargo_project,
    event_dispatcher::{EventDispatcher, EventListener},
    rust_modules::ModuleTree,
    write_project,
};
use crate::graph::{EntryInput, Graph, Kind, Link, Node, NodeId, Pin};
use crate::rust_nodes::RustFunction;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[test]
fn typed_dispatch_preserves_order_and_duplicate_registrations_have_distinct_ids() {
    let ordered = EventDispatcher::<u32>::new();
    let order = Arc::new(Mutex::new(Vec::new()));
    let first_order = Arc::clone(&order);
    ordered.bind(Arc::new(move |value| {
        lock(&first_order).push(("first", *value))
    }));
    let second_order = Arc::clone(&order);
    ordered.bind(Arc::new(move |value| {
        lock(&second_order).push(("second", *value))
    }));
    assert_eq!(ordered.call(5), 2);
    assert_eq!(*lock(&order), [("first", 5), ("second", 5)]);

    let dispatcher = EventDispatcher::<u32>::new();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let capture = Arc::clone(&seen);
    let listener: EventListener<u32> = Arc::new(move |value| {
        lock(&capture).push(*value);
    });
    let first = dispatcher.bind(Arc::clone(&listener));
    let second = dispatcher.bind(listener);
    assert_ne!(first, second);

    assert_eq!(dispatcher.call(7), 2);
    assert_eq!(*lock(&seen), [7, 7]);
    assert!(dispatcher.unbind(first));
    assert!(!dispatcher.unbind(first));
    lock(&seen).clear();
    assert_eq!(dispatcher.call(9), 1);
    assert_eq!(*lock(&seen), [9]);
    assert!(!EventDispatcher::<String>::new().unbind(second));
}

#[test]
fn nested_calls_run_immediately_before_the_outer_dispatch_continues() {
    let dispatcher = EventDispatcher::<u8>::new();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let nested = Arc::new(AtomicBool::new(false));

    let first_dispatcher = dispatcher.clone();
    let first_seen = Arc::clone(&seen);
    let first_nested = Arc::clone(&nested);
    dispatcher.bind(Arc::new(move |value| {
        lock(&first_seen).push(("first", *value));
        if *value == 1 && !first_nested.swap(true, std::sync::atomic::Ordering::Relaxed) {
            first_dispatcher.call(2);
        }
    }));
    let second_seen = Arc::clone(&seen);
    dispatcher.bind(Arc::new(move |value| {
        lock(&second_seen).push(("second", *value));
    }));

    assert_eq!(dispatcher.call(1), 2);
    assert_eq!(
        *lock(&seen),
        [("first", 1), ("first", 2), ("second", 2), ("second", 1)]
    );
}

#[test]
fn changes_during_dispatch_affect_only_not_yet_started_callbacks() {
    let dispatcher = EventDispatcher::<()>::new();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let second_id = Arc::new(Mutex::new(None));
    let changed = Arc::new(AtomicBool::new(false));

    let first_dispatcher = dispatcher.clone();
    let first_seen = Arc::clone(&seen);
    let first_second_id = Arc::clone(&second_id);
    let first_changed = Arc::clone(&changed);
    dispatcher.bind(Arc::new(move |_| {
        lock(&first_seen).push("first");
        if !first_changed.swap(true, std::sync::atomic::Ordering::Relaxed) {
            let second = lock(&first_second_id)
                .as_ref()
                .copied()
                .context("second listener should be registered")
                .unwrap_or_else(|error| panic!("{error}"));
            assert!(first_dispatcher.unbind(second));
            let late_seen = Arc::clone(&first_seen);
            first_dispatcher.bind(Arc::new(move |_| lock(&late_seen).push("late")));
        }
    }));

    let second_seen = Arc::clone(&seen);
    *lock(&second_id) = Some(dispatcher.bind(Arc::new(move |_| {
        lock(&second_seen).push("second");
    })));
    let third_seen = Arc::clone(&seen);
    dispatcher.bind(Arc::new(move |_| lock(&third_seen).push("third")));

    assert_eq!(dispatcher.call(()), 2);
    assert_eq!(*lock(&seen), ["first", "third"]);
    lock(&seen).clear();
    assert_eq!(dispatcher.call(()), 3);
    assert_eq!(*lock(&seen), ["first", "third", "late"]);
}

#[test]
fn generated_programs_receive_the_typed_dispatcher_module() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let code = r#"
use crate::event_dispatcher::{EventDispatcher, EventListener};
use std::sync::{Arc, Mutex};

#[derive(Debug)]
struct Update { revision: u64 }

fn main() {
    let dispatcher = EventDispatcher::<Update>::new();
    let seen = Arc::new(Mutex::new(0));
    let capture = Arc::clone(&seen);
    let listener: EventListener<Update> = Arc::new(move |event: &Update| {
        *capture.lock().unwrap() = event.revision;
    });
    let id = dispatcher.bind(listener);
    assert_eq!(dispatcher.call(Update { revision: 42 }), 1);
    assert_eq!(*seen.lock().unwrap(), 42);
    assert!(dispatcher.unbind(id));
}
"#;
    write_project(code, directory.path(), &Default::default())?;

    let main = directory.path().join("src/main.rs");
    let main_source = std::fs::read_to_string(&main)?;
    assert!(main_source.contains("pub mod event_dispatcher;"));
    let runtime = std::fs::read_to_string(directory.path().join("src/event_dispatcher.rs"))?;
    assert!(runtime.contains("pub fn bind("));
    assert!(runtime.contains("pub fn unbind("));
    assert!(runtime.contains("pub fn call("));

    let executable = directory.path().join(if cfg!(windows) {
        "dispatcher.exe"
    } else {
        "dispatcher"
    });
    let compilation = std::process::Command::new("rustc")
        .args(["--edition=2024"])
        .arg(&main)
        .arg("-o")
        .arg(&executable)
        .output()?;
    assert!(
        compilation.status.success(),
        "Generated dispatcher program did not compile:\n{}",
        String::from_utf8_lossy(&compilation.stderr)
    );
    let execution = std::process::Command::new(executable).output()?;
    assert!(
        execution.status.success(),
        "Generated dispatcher program failed:\n{}",
        String::from_utf8_lossy(&execution.stderr)
    );
    Ok(())
}

#[test]
fn dispatcher_operations_are_indexed_and_run_as_typed_graph_calls() -> Result<()> {
    let project = tempfile::tempdir()?;
    let manifest = create_cargo_project(project.path(), "event-node-fixture", ProjectKind::Binary)?;
    let root = manifest.parent().context("project root")?;
    let main = root.join("src/main.rs");
    std::fs::write(
        &main,
        r#"
pub mod event_dispatcher;
pub use event_dispatcher::{EventDispatcher, EventListener, SubscriptionId};
struct Notice { revision: u64 }
fn entry(_: &EventDispatcher<Notice>, _: EventListener<Notice>, _: Notice) {}
fn main() {}
"#,
    )?;
    let main = main.canonicalize()?;
    let tree = ModuleTree::read(&main, root);
    let calls = tree
        .calls_from(&main, &[])
        .context("dispatcher call nodes")?;
    let operation = |name: &str| -> Result<RustFunction> {
        calls
            .iter()
            .find(|function| function.path.ends_with(&format!("::{name}")))
            .cloned()
            .with_context(|| format!("Missing event dispatcher function `{name}`"))
    };
    let create = operation("new_dispatcher")?;
    let bind = operation("bind")?;
    let call = operation("call")?;
    let unbind = operation("unbind")?;
    for function in [&create, &bind, &call, &unbind] {
        assert!(
            function.docs.signature.contains("< T"),
            "{}",
            function.docs.signature
        );
    }

    let mut graph = Graph::empty();
    graph.set_entry_inputs(vec![
        EntryInput {
            name: "dispatcher".into(),
            rust_type: "&EventDispatcher<Notice>".into(),
        },
        EntryInput {
            name: "listener".into(),
            rust_type: "EventListener<Notice>".into(),
        },
        EntryInput {
            name: "payload".into(),
            rust_type: "Notice".into(),
        },
    ]);
    let sequence = graph.add(Kind::Sequence(4), [120., 80.])?;
    let bind_node = graph.place(Node::call(bind), [330., 80.])?;
    let call_node = graph.place(Node::call(call.clone()), [540., 80.])?;
    let unbind_node = graph.place(Node::call(unbind), [750., 80.])?;
    let after_unbind = graph.place(Node::call(call), [960., 80.])?;
    graph
        .nodes
        .get_mut(&after_unbind)
        .context("call node")?
        .set_default(2, Some("Notice { revision: 43 }".into()))?;

    let link = |from_node, from_slot, to_node, to_slot| Link {
        from: Pin {
            node: from_node,
            slot: from_slot,
        },
        to: Pin {
            node: to_node,
            slot: to_slot,
        },
    };
    graph.connect(link(NodeId(0), 0, sequence, 0))?;
    for (index, node) in [bind_node, call_node, unbind_node, after_unbind]
        .into_iter()
        .enumerate()
    {
        graph.connect(link(sequence, index, node, 0))?;
        graph.connect(link(NodeId(0), 1, node, 1))?;
    }
    graph.connect(link(NodeId(0), 2, bind_node, 2))?;
    graph.connect(link(NodeId(0), 3, call_node, 2))?;
    graph.connect(link(bind_node, 1, unbind_node, 2))?;

    let body = crate::compiler::generate_body(&graph)?;
    let code = format!(
        r#"
use std::sync::Arc;
use crate::event_dispatcher::{{EventDispatcher, EventListener}};
use std::sync::Mutex;
struct Notice {{ revision: u64 }}
static SEEN: Mutex<Vec<u64>> = Mutex::new(Vec::new());
fn on_notice(notice: &Notice) {{ SEEN.lock().unwrap().push(notice.revision); }}
fn graph_entry(dispatcher: &EventDispatcher<Notice>, listener: EventListener<Notice>, payload: Notice) {{
{body}
}}
fn main() {{
    let dispatcher = EventDispatcher::<Notice>::new();
    graph_entry(&dispatcher, Arc::new(on_notice), Notice {{ revision: 42 }});
    println!("{{:?}}", *SEEN.lock().unwrap());
}}
"#
    );
    let generated = tempfile::tempdir()?;
    write_project(&code, generated.path(), &Default::default())?;
    let main = generated.path().join("src/main.rs");
    let executable = generated.path().join(if cfg!(windows) {
        "event-nodes.exe"
    } else {
        "event-nodes"
    });
    let compilation = std::process::Command::new("rustc")
        .args(["--edition=2024"])
        .arg(&main)
        .arg("-o")
        .arg(&executable)
        .output()?;
    assert!(
        compilation.status.success(),
        "Generated event nodes did not compile:\n{}\n{body}",
        String::from_utf8_lossy(&compilation.stderr)
    );
    let execution = std::process::Command::new(executable).output()?;
    assert!(execution.status.success());
    assert_eq!(String::from_utf8_lossy(&execution.stdout).trim(), "[42]");
    Ok(())
}

#[test]
fn new_rust_projects_install_the_event_dispatcher_module() -> Result<()> {
    let directory = tempfile::tempdir()?;
    for (name, kind, root_file) in [
        ("event-dispatcher-bin", ProjectKind::Binary, "main.rs"),
        ("event-dispatcher-lib", ProjectKind::Library, "lib.rs"),
        ("event-dispatcher-http", ProjectKind::HttpApi, "main.rs"),
    ] {
        let manifest = create_cargo_project(directory.path(), name, kind)?;
        let root = manifest.parent().context("project root")?;
        let source = std::fs::read_to_string(root.join("src").join(root_file))?;
        assert!(source.contains("pub mod event_dispatcher;"));
        assert!(source.contains(
            "pub use event_dispatcher::{EventDispatcher, EventListener, SubscriptionId};"
        ));
        assert!(root.join("src/event_dispatcher.rs").is_file());
    }
    Ok(())
}
