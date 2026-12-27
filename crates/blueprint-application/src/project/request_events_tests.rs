use anyhow::{Context as _, Result};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use super::{
    ProjectKind, create_cargo_project,
    request_events::{
        ApplicationState, RequestEventListener, RequestState, new_request_dispatcher,
    },
    rust_modules::ModuleTree,
    write_project,
};
use crate::graph::{EntryInput, Graph, Kind, Link, Node, NodeId, Pin};
use crate::rust_nodes::RustFunction;

fn handle_request<'request>(
    request: &'request str,
    application: &ApplicationState<AtomicUsize>,
) -> Vec<String> {
    let state = RequestState::new(request);
    let output = Arc::new(Mutex::new(Vec::new()));
    let events = new_request_dispatcher::<_, String>(state);

    let request_name = state.get();
    let first_output = Arc::clone(&output);
    let first: RequestEventListener<'request, String> = Arc::new(move |event| {
        first_output
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(format!("{request_name}:first:{event}"));
    });
    events.bind(first);

    let request_name = state.get();
    let second_output = Arc::clone(&output);
    events.bind(Arc::new(move |event| {
        second_output
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(format!("{request_name}:second:{event}"));
    }));

    assert_eq!(events.call(request.to_owned()), 2);
    application.get().fetch_add(1, Ordering::Relaxed);
    output
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

#[test]
fn concurrent_http_request_scopes_keep_events_local_and_share_only_application_state() {
    let application = ApplicationState::new(AtomicUsize::new(0));

    std::thread::scope(|scope| {
        let first_application = application.clone();
        let first = scope.spawn(move || handle_request("/first", &first_application));
        let second_application = application.clone();
        let second = scope.spawn(move || handle_request("/second", &second_application));

        assert_eq!(
            first.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
            ["/first:first:/first", "/first:second:/first"]
        );
        assert_eq!(
            second.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
            ["/second:first:/second", "/second:second:/second"]
        );
    });

    assert_eq!(application.get().load(Ordering::Relaxed), 2);
}

#[test]
fn application_state_clones_the_shared_handle_without_requiring_clone_on_state_data() {
    let shared = Arc::new(AtomicUsize::new(7));
    let application = ApplicationState::from_shared(Arc::clone(&shared));
    let clone = application.clone();

    assert!(Arc::ptr_eq(&application.shared(), &shared));
    clone.get().fetch_add(1, Ordering::Relaxed);
    assert_eq!(application.get().load(Ordering::Relaxed), 8);
}

#[test]
fn request_dispatcher_removes_listeners_and_drops_borrowing_callbacks_with_the_scope() {
    let request = String::from("/temporary");
    let request_state = RequestState::new(&request);
    let request_ref = request.as_str();
    let events = new_request_dispatcher::<_, String>(request_state);
    let order = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::new(());
    let weak = Arc::downgrade(&captured);

    let first_order = Arc::clone(&order);
    let first_capture = Arc::clone(&captured);
    let first = events.bind(Arc::new(move |event| {
        assert_eq!(request_ref, "/temporary");
        assert_eq!(event, "/temporary");
        drop(Arc::clone(&first_capture));
        first_order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push("first");
    }));
    let removed_order = Arc::clone(&order);
    let removed = events.bind(Arc::new(move |_| {
        removed_order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push("removed");
    }));

    assert!(events.unbind(removed));
    assert!(!events.unbind(removed));
    assert_eq!(events.call(request.to_owned()), 1);
    assert_eq!(*order.lock().unwrap_or_else(std::sync::PoisonError::into_inner), ["first"]);
    assert!(weak.upgrade().is_some());
    drop(captured);
    assert!(events.unbind(first));
    assert!(weak.upgrade().is_none());

    let scope_capture = Arc::new(());
    let scope_weak = Arc::downgrade(&scope_capture);
    {
        let request = String::from("/dropped");
        let state = RequestState::new(&request);
        let scoped_events = new_request_dispatcher::<_, ()>(state);
        let listener_capture = Arc::clone(&scope_capture);
        scoped_events.bind(Arc::new(move |_| drop(Arc::clone(&listener_capture))));
        drop(scope_capture);
        assert!(scope_weak.upgrade().is_some());
    }
    assert!(scope_weak.upgrade().is_none());
}

#[test]
fn generated_request_helpers_are_indexed_as_app_and_request_operations() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let manifest = create_cargo_project(
        directory.path(),
        "request-event-fixture",
        ProjectKind::HttpApi,
    )?;
    let root = manifest.parent().context("project root")?;
    let source = root.join("src/main.rs").canonicalize()?;
    let tree = ModuleTree::read(&source, root);
    let calls = tree
        .calls_from(&source, &[])
        .context("request event calls")?;

    for name in [
        "new_application_state",
        "new_request_state",
        "new_request_dispatcher",
    ] {
        assert!(
            calls
                .iter()
                .any(|function| function.path.ends_with(&format!("::{name}"))),
            "Missing request event call node `{name}`"
        );
    }
    assert!(root.join("src/request_events.rs").is_file());
    let root_source = std::fs::read_to_string(root.join("src/main.rs"))?;
    assert!(root_source.contains("pub use request_events::"));
    Ok(())
}

#[test]
fn request_event_dispatcher_methods_compile_and_run_in_a_visual_graph() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let manifest = create_cargo_project(
        directory.path(),
        "request-event-graph",
        ProjectKind::HttpApi,
    )?;
    let root = manifest.parent().context("project root")?;
    let source = root.join("src/main.rs").canonicalize()?;
    let tree = ModuleTree::read(&source, root);
    let calls = tree
        .calls_from(&source, &[])
        .context("request event calls")?;
    let function = |name: &str| -> Result<_> {
        calls
            .iter()
            .find(|function| function.path.ends_with(&format!("::{name}")))
            .cloned()
            .with_context(|| format!("Missing request event call `{name}`"))
    };
    let method = |name: &str, parameter: &str, argument: &str, output: &str| -> Result<_> {
        let signature = syn::parse_str::<syn::Signature>(&format!(
            "fn {name}(&self, {parameter}: {argument}) -> {output}"
        ))?;
        RustFunction::from_signature(
            format!("crate::request_events::RequestEventDispatcher::{name}"),
            &signature,
        )
        .context("request event method signature")
    };

    let mut graph = Graph::empty();
    graph.set_entry_inputs(vec![
        EntryInput {
            name: "request".into(),
            rust_type: "&str".into(),
        },
        EntryInput {
            name: "first_listener".into(),
            rust_type: "RequestEventListener<'_, String>".into(),
        },
        EntryInput {
            name: "second_listener".into(),
            rust_type: "RequestEventListener<'_, String>".into(),
        },
        EntryInput {
            name: "first_payload".into(),
            rust_type: "String".into(),
        },
        EntryInput {
            name: "second_payload".into(),
            rust_type: "String".into(),
        },
    ]);

    let request_state = graph.place(Node::call(function("new_request_state")?), [0.0, 0.0])?;
    let dispatcher = graph.place(Node::call(function("new_request_dispatcher")?), [0.0, 0.0])?;
    let bind_first = graph.place(
        Node::call(method(
            "bind",
            "callback",
            "crate::request_events::RequestEventListener<'request, T>",
            "crate::request_events::RequestSubscriptionId",
        )?),
        [0.0, 0.0],
    )?;
    let bind_second = graph.place(
        Node::call(method(
            "bind",
            "callback",
            "crate::request_events::RequestEventListener<'request, T>",
            "crate::request_events::RequestSubscriptionId",
        )?),
        [0.0, 0.0],
    )?;
    let call_first = graph.place(
        Node::call(method("call", "payload", "T", "usize")?),
        [0.0, 0.0],
    )?;
    let unbind_second = graph.place(
        Node::call(method(
            "unbind",
            "id",
            "crate::request_events::RequestSubscriptionId",
            "bool",
        )?),
        [0.0, 0.0],
    )?;
    let call_second = graph.place(
        Node::call(method("call", "payload", "T", "usize")?),
        [0.0, 0.0],
    )?;
    let unbind_first = graph.place(
        Node::call(method(
            "unbind",
            "id",
            "crate::request_events::RequestSubscriptionId",
            "bool",
        )?),
        [0.0, 0.0],
    )?;
    let sequence = graph.add(Kind::Sequence(8), [0.0, 0.0])?;
    let connect = |from_node, from_slot, to_node, to_slot| Link {
        from: Pin {
            node: from_node,
            slot: from_slot,
        },
        to: Pin {
            node: to_node,
            slot: to_slot,
        },
    };
    graph.connect(connect(NodeId(0), 1, request_state, 1))?;
    graph.connect(connect(request_state, 1, dispatcher, 1))?;
    graph.connect(connect(NodeId(0), 0, sequence, 0))?;
    let steps = [
        bind_first,
        bind_second,
        call_first,
        unbind_second,
        call_second,
        unbind_first,
    ];
    graph.connect(connect(sequence, 0, request_state, 0))?;
    graph.connect(connect(sequence, 1, dispatcher, 0))?;
    graph.connect(connect(request_state, 1, dispatcher, 1))?;
    for (index, node) in steps.into_iter().enumerate() {
        graph.connect(connect(sequence, index + 2, node, 0))?;
        graph.connect(connect(dispatcher, 1, node, 1))?;
    }
    graph.connect(connect(NodeId(0), 2, bind_first, 2))?;
    graph.connect(connect(NodeId(0), 3, bind_second, 2))?;
    graph.connect(connect(NodeId(0), 4, call_first, 2))?;
    graph.connect(connect(NodeId(0), 5, call_second, 2))?;
    graph.connect(connect(bind_second, 1, unbind_second, 2))?;
    graph.connect(connect(bind_first, 1, unbind_first, 2))?;

    let body = crate::compiler::generate_body(&graph)?;
    let code = format!(
        r#"
use crate::request_events::RequestEventListener;
use std::sync::{{Arc, Mutex}};
fn handler(request: &str, first_listener: RequestEventListener<'_, String>, second_listener: RequestEventListener<'_, String>, first_payload: String, second_payload: String) {{
{body}
}}
fn main() {{
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let first_seen = Arc::clone(&seen);
    let first: RequestEventListener<'static, String> = Arc::new(move |event| first_seen.lock().unwrap().push(format!("first:{{event}}")));
    let second_seen = Arc::clone(&seen);
    let second: RequestEventListener<'static, String> = Arc::new(move |event| second_seen.lock().unwrap().push(format!("second:{{event}}")));
    handler("/events", first, second, "one".into(), "two".into());
    assert_eq!(*seen.lock().unwrap(), ["first:one", "second:one", "first:two"]);
}}
"#
    );
    let generated = tempfile::tempdir()?;
    write_project(&code, generated.path(), &Default::default())?;
    let main = generated.path().join("src/main.rs");
    let executable = generated.path().join(if cfg!(windows) {
        "request-event-graph.exe"
    } else {
        "request-event-graph"
    });
    let compilation = std::process::Command::new("rustc")
        .args(["--edition=2024"])
        .arg(&main)
        .arg("-o")
        .arg(&executable)
        .output()?;
    assert!(
        compilation.status.success(),
        "Generated request graph did not compile:\n{}\n{body}",
        String::from_utf8_lossy(&compilation.stderr)
    );
    let execution = std::process::Command::new(executable).output()?;
    assert!(
        execution.status.success(),
        "Generated request graph failed:\n{}",
        String::from_utf8_lossy(&execution.stderr)
    );
    Ok(())
}

#[test]
fn request_state_can_be_read_by_a_generated_program_but_cannot_be_saved_as_application_state()
-> Result<()> {
    let directory = tempfile::tempdir()?;
    let code = r#"
use crate::request_events::{
    new_request_dispatcher, ApplicationState, RequestEventListener, RequestState,
};
use std::sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering}};

fn handle<'request>(request: &'request str, application: &ApplicationState<AtomicUsize>) -> Vec<String> {
    let request_state = RequestState::new(request);
    let output = Arc::new(Mutex::new(Vec::new()));
    let events = new_request_dispatcher::<_, String>(request_state);
    let request_data = request_state.get();
    let capture = Arc::clone(&output);
    let listener: RequestEventListener<'request, String> = Arc::new(move |event| {
        capture.lock().unwrap().push(format!("{request_data}:{event}"));
    });
    let subscription = events.bind(listener);
    assert_eq!(events.call(request.to_owned()), 1);
    assert!(events.unbind(subscription));
    application.get().fetch_add(1, Ordering::Relaxed);
    output.lock().unwrap().clone()
}

fn main() {
    let application = ApplicationState::new(AtomicUsize::new(0));
    assert_eq!(handle("/health", &application), ["/health:/health"]);
    assert_eq!(application.get().load(Ordering::Relaxed), 1);
}
"#;
    write_project(code, directory.path(), &Default::default())?;

    let main = directory.path().join("src/main.rs");
    let executable = directory.path().join(if cfg!(windows) {
        "request-events.exe"
    } else {
        "request-events"
    });
    let compilation = std::process::Command::new("rustc")
        .args(["--edition=2024"])
        .arg(&main)
        .arg("-o")
        .arg(&executable)
        .output()?;
    assert!(
        compilation.status.success(),
        "Generated request event program did not compile:\n{}",
        String::from_utf8_lossy(&compilation.stderr)
    );
    let execution = std::process::Command::new(executable).output()?;
    assert!(
        execution.status.success(),
        "Generated request event program failed:\n{}",
        String::from_utf8_lossy(&execution.stderr)
    );

    let invalid = directory.path().join("src/invalid.rs");
    std::fs::write(
        &invalid,
        r#"
mod request_events;
use request_events::{new_request_dispatcher, ApplicationState, RequestEventDispatcher, RequestState};
fn leak<'request>(request: &'request String) -> RequestEventDispatcher<'static, ()> {
    let request_state = RequestState::new(request);
    let _application_state = ApplicationState::new(request_state.get());
    new_request_dispatcher::<_, ()>(request_state)
}
fn main() {
    let request = String::from("/health");
    let _ = leak(&request);
}
"#,
    )?;
    let invalid_compilation = std::process::Command::new("rustc")
        .args(["--edition=2024"])
        .arg(&invalid)
        .arg("-o")
        .arg(directory.path().join("invalid"))
        .output()?;
    assert!(
        !invalid_compilation.status.success(),
        "Request data unexpectedly compiled into long-lived application state"
    );
    let diagnostic = String::from_utf8_lossy(&invalid_compilation.stderr);
    assert!(
        diagnostic.contains("'static") || diagnostic.contains("lifetime"),
        "Expected a lifetime diagnostic, got:\n{diagnostic}"
    );
    Ok(())
}
