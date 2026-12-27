use anyhow::{Context as _, Result, ensure};
use blueprint_compiler::{generate_body, generate_body_mapped};
use blueprint_domain::{
    graph::{EntryInput, EventReentryPolicy, Graph, Kind, Link, Node, NodeId, Pin, UserEvent},
    rust_nodes::{Documentation, RustFunction},
};
use std::process::{Command, Output};

fn run_event(
    policy: EventReentryPolicy,
    limit: u16,
    start: u32,
    return_after_enqueue: bool,
) -> Result<Output> {
    let mut graph = Graph::empty();
    graph.set_entry_inputs(vec![EntryInput {
        name: "value".into(),
        rust_type: "u32".into(),
    }]);
    graph.user_event = Some(UserEvent {
        reentry: policy,
        dispatch_limit: limit,
    });
    let body = graph.add(Kind::RustBlock, [200., 100.])?;
    graph.nodes.get_mut(&body).context("event body")?.value = if return_after_enqueue {
        "if value > 0 { event(value - 1); return; }\nseen(value);".into()
    } else {
        "if value > 0 { event(value - 1); }\nseen(value);".into()
    };
    graph.connect(Link {
        from: Pin {
            node: NodeId(0),
            slot: 0,
        },
        to: Pin {
            node: body,
            slot: 0,
        },
    })?;

    let generated = generate_body(&graph)?;
    let source = format!(
        r#"
use std::cell::RefCell;
thread_local! {{ static SEEN: RefCell<Vec<u32>> = const {{ RefCell::new(Vec::new()) }}; }}
fn seen(value: u32) {{ SEEN.with(|seen| seen.borrow_mut().push(value)); }}
fn event(value: u32) {{
{generated}
}}
fn main() {{
    event({start});
    println!("{{:?}}", SEEN.with(|seen| seen.borrow().clone()));
}}
"#
    );
    let dir = tempfile::tempdir()?;
    let source_path = dir.path().join("event.rs");
    let output_path = dir
        .path()
        .join(if cfg!(windows) { "event.exe" } else { "event" });
    std::fs::write(&source_path, source)?;
    let compilation = Command::new("rustc")
        .args(["--edition=2024"])
        .arg(&source_path)
        .arg("-o")
        .arg(&output_path)
        .output()?;
    ensure!(
        compilation.status.success(),
        "Generated user event did not compile:\n{}",
        String::from_utf8_lossy(&compilation.stderr)
    );
    Command::new(output_path)
        .output()
        .context("run event fixture")
}

#[test]
fn user_event_queues_reentrant_calls_and_enforces_policy_and_limit() -> Result<()> {
    let queued = run_event(EventReentryPolicy::Queue, 16, 2, false)?;
    ensure!(queued.status.success());
    assert_eq!(String::from_utf8_lossy(&queued.stdout).trim(), "[2, 1, 0]");

    let ignored = run_event(EventReentryPolicy::Ignore, 16, 2, false)?;
    ensure!(ignored.status.success());
    assert_eq!(String::from_utf8_lossy(&ignored.stdout).trim(), "[2]");

    let returned = run_event(EventReentryPolicy::Queue, 16, 2, true)?;
    ensure!(returned.status.success());
    assert_eq!(String::from_utf8_lossy(&returned.stdout).trim(), "[0]");

    let rejected = run_event(EventReentryPolicy::Error, 16, 2, false)?;
    assert!(!rejected.status.success());
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("User event was called while already dispatching")
    );

    let limited = run_event(EventReentryPolicy::Queue, 2, 2, false)?;
    assert!(!limited.status.success());
    assert!(
        String::from_utf8_lossy(&limited.stderr)
            .contains("User event exceeded its synchronous dispatch limit")
    );
    Ok(())
}

#[test]
fn user_event_call_nodes_follow_sequence_order() -> Result<()> {
    let mut graph = Graph::empty();
    graph.user_event = Some(UserEvent::default());
    let sequence = graph.add(Kind::Sequence(2), [160., 100.])?;
    graph.connect(Link {
        from: Pin {
            node: NodeId(0),
            slot: 0,
        },
        to: Pin {
            node: sequence,
            slot: 0,
        },
    })?;
    let mut calls = Vec::new();
    for (index, name) in ["record_first", "record_second"].into_iter().enumerate() {
        let call = graph.place(
            Node::call(RustFunction {
                path: name.into(),
                parameters: vec![],
                returns: "()".into(),
                method: false,
                docs: Documentation::default(),
            }),
            [360., 100. + index as f32 * 100.],
        )?;
        graph.connect(Link {
            from: Pin {
                node: sequence,
                slot: index,
            },
            to: Pin {
                node: call,
                slot: 0,
            },
        })?;
        calls.push(call);
    }
    let saved = serde_json::to_vec(&graph)?;
    let restored: Graph = serde_json::from_slice(&saved)?;
    assert_eq!(restored, graph);

    let generated = generate_body(&graph)?;
    let source = format!(
        r#"
static SEEN: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());
fn record_first() {{ SEEN.lock().unwrap().push(1); }}
fn record_second() {{ SEEN.lock().unwrap().push(2); }}
fn event() {{
{generated}
}}
fn main() {{
    event();
    println!("{{:?}}", *SEEN.lock().unwrap());
}}
"#
    );
    let dir = tempfile::tempdir()?;
    let source_path = dir.path().join("ordered_event.rs");
    let output_path = dir.path().join(if cfg!(windows) {
        "ordered_event.exe"
    } else {
        "ordered_event"
    });
    std::fs::write(&source_path, source)?;
    let compilation = Command::new("rustc")
        .args(["--edition=2024"])
        .arg(&source_path)
        .arg("-o")
        .arg(&output_path)
        .output()?;
    ensure!(
        compilation.status.success(),
        "Generated ordered event did not compile:\n{}",
        String::from_utf8_lossy(&compilation.stderr)
    );
    let execution = Command::new(output_path).output()?;
    ensure!(execution.status.success());
    assert_eq!(String::from_utf8_lossy(&execution.stdout).trim(), "[1, 2]");

    let mapped = generate_body_mapped(&graph)?;
    assert!(mapped.nodes.entries().any(|(range, node)| {
        node == calls[0] && mapped.code[range.clone()].contains("record_first")
    }));
    Ok(())
}
