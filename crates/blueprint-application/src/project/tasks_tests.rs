#![allow(clippy::unwrap_used, clippy::expect_used)]

use anyhow::{Context as _, Result};
use std::{
    future::Future,
    sync::mpsc,
    task::{Context, Poll, Wake, Waker},
    thread,
    time::Duration,
};

use super::{
    ProjectKind, create_cargo_project,
    rust_modules::ModuleTree,
    tasks::{
        ShutdownReport, TaskManager, TaskOutcome, TaskSpawnError, cancel_service_task, cancel_task,
        new_task_manager, shutdown_service_tasks, shutdown_tasks, spawn_async_task,
        spawn_service_task, timeout_task,
    },
    timers::{advance_test_clock, delay, new_test_clock, system_scheduler, test_scheduler},
    write_project,
};
use crate::{
    graph::{EntryInput, Graph, Kind, Link, MatchArm, Node, NodeId, Pin},
    rust_nodes::RustFunction,
};

struct ThreadWake(thread::Thread);
impl Wake for ThreadWake {
    fn wake(self: std::sync::Arc<Self>) {
        self.0.unpark();
    }
    fn wake_by_ref(self: &std::sync::Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let thread = thread::current();
    let waker = Waker::from(std::sync::Arc::new(ThreadWake(thread.clone())));
    let mut context = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => return output,
            Poll::Pending => thread::park(),
        }
    }
}

#[test]
fn async_tasks_return_typed_success_and_error_outcomes() {
    let manager = new_task_manager();
    let success = spawn_async_task(&manager, |_| async { Ok::<u32, String>(42) }).unwrap();
    assert_eq!(block_on(success), TaskOutcome::Success(42));

    let failure = spawn_async_task(&manager, |_| async {
        Err::<u32, _>("request rejected".to_owned())
    })
    .unwrap();
    assert_eq!(
        block_on(failure),
        TaskOutcome::Error("request rejected".into())
    );
    assert_eq!(
        shutdown_tasks(&manager, Duration::from_secs(1)).remaining,
        0
    );
}

#[test]
fn task_cancellation_wakes_and_drops_a_pending_future() {
    let manager = TaskManager::new();
    let task = spawn_async_task(&manager, |token| async move {
        let _keep_token = token;
        std::future::pending::<Result<u8, String>>().await
    })
    .unwrap();
    assert!(cancel_task(&task));
    assert!(!cancel_task(&task));
    assert_eq!(block_on(task), TaskOutcome::Cancelled);
    assert_eq!(manager.shutdown(Duration::from_secs(1)).remaining, 0);
}

#[test]
fn detached_service_tasks_remain_cancelable_until_service_shutdown() -> Result<()> {
    let id = spawn_service_task(|token| async move {
        let _token = token;
        std::future::pending::<Result<(), String>>().await
    })?;
    assert!(cancel_service_task(id));
    let report = shutdown_service_tasks(Duration::from_secs(1));
    assert_eq!(report.remaining, 0);
    assert!(!report.timed_out);
    Ok(())
}

#[test]
fn timeout_resolves_a_branch_and_requests_task_cancellation() -> Result<()> {
    let clock = new_test_clock();
    let timer = test_scheduler(clock.clone())?;
    let manager = TaskManager::new();
    let task = spawn_async_task(&manager, |token| async move {
        let _keep_token = token;
        std::future::pending::<Result<u8, String>>().await
    })?;
    let outcome = timeout_task(task, &timer, Duration::from_secs(5))?;

    advance_test_clock(&clock, Duration::from_secs(5))?;
    let (sender, receiver) = mpsc::channel();
    delay(
        &timer,
        Duration::ZERO,
        std::sync::Arc::new(move || {
            let _ = sender.send(());
        }),
    )?;
    receiver.recv_timeout(Duration::from_secs(1))?;
    assert_eq!(block_on(outcome), TaskOutcome::TimedOut);
    assert_eq!(manager.shutdown(Duration::from_secs(1)).remaining, 0);
    Ok(())
}

#[test]
fn shutdown_stops_admission_and_respects_its_wait_deadline() -> Result<()> {
    let manager = TaskManager::new();
    let (entered_sender, entered_receiver) = mpsc::channel();
    let (release_sender, release_receiver) = mpsc::channel();
    let task = spawn_async_task(&manager, move |_| async move {
        let _ = entered_sender.send(());
        let _ = release_receiver.recv();
        Ok::<(), String>(())
    })?;
    entered_receiver.recv_timeout(Duration::from_secs(1))?;

    let report = manager.shutdown(Duration::ZERO);
    assert_eq!(
        report,
        ShutdownReport {
            completed: 0,
            remaining: 1,
            timed_out: true,
        }
    );
    assert!(matches!(
        spawn_async_task(&manager, |_| async { Ok::<(), String>(()) }),
        Err(TaskSpawnError::ManagerStopped)
    ));

    release_sender.send(())?;
    assert_eq!(manager.shutdown(Duration::from_secs(1)).remaining, 0);
    assert_eq!(block_on(task), TaskOutcome::Cancelled);
    Ok(())
}

#[test]
fn borrowed_captures_fail_the_background_send_static_contract() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let code = r#"
pub mod timers;
pub mod tasks;
use crate::tasks::{new_task_manager, spawn_async_task};
fn borrowed_capture(value: &str) {
    let manager = new_task_manager();
    let saved = value;
    let _task = spawn_async_task(&manager, move |_| async move {
        Ok::<&str, String>(saved)
    });
}
fn main() {}
"#;
    write_project(code, directory.path(), &Default::default())?;
    let main = directory.path().join("src/main.rs");
    let compilation = std::process::Command::new("rustc")
        .args(["--edition=2024", "-Awarnings"])
        .arg(&main)
        .arg("-o")
        .arg(directory.path().join("capture-check"))
        .output()?;
    let stderr = String::from_utf8_lossy(&compilation.stderr);
    assert!(
        !compilation.status.success(),
        "borrowed capture unexpectedly compiled"
    );
    assert!(
        stderr.contains("'static") || stderr.contains("lifetime may not live long enough"),
        "expected a Send + 'static capture diagnostic, got:\n{stderr}"
    );
    Ok(())
}

#[test]
fn task_outcomes_are_matchable_in_the_visual_graph() -> Result<()> {
    let mut graph = Graph::empty();
    graph.set_entry_inputs(vec![EntryInput {
        name: "outcome".into(),
        rust_type: "crate::tasks::TaskOutcome<u32>".into(),
    }]);
    let mut match_node = Node::palette(Kind::RustMatch(false));
    match_node.match_arms = [
        "crate::tasks::TaskOutcome::Success(value)",
        "crate::tasks::TaskOutcome::Error(error)",
        "crate::tasks::TaskOutcome::TimedOut",
        "crate::tasks::TaskOutcome::Cancelled",
    ]
    .map(|pattern| MatchArm {
        pattern: pattern.into(),
        block: true,
    })
    .into();
    let match_id = graph.place(match_node, [250., 100.])?;
    let mut arms = Vec::new();
    for (index, output) in ["success", "error", "timeout", "cancelled"]
        .into_iter()
        .enumerate()
    {
        let mut statement = Node::new(Kind::RustStatement);
        statement.value = format!("println!(\"{output}\");");
        arms.push(graph.place(statement, [540., 100. + index as f32 * 90.])?);
    }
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
    graph.connect(link(NodeId(0), 0, match_id, 0))?;
    graph.connect(link(NodeId(0), 1, match_id, 1))?;
    for (index, arm) in arms.into_iter().enumerate() {
        graph.connect(link(match_id, index + 1, arm, 0))?;
    }
    let body = crate::compiler::generate_body(&graph)?;

    let project = tempfile::tempdir()?;
    let manifest = create_cargo_project(project.path(), "task-outcome-graph", ProjectKind::Binary)?;
    let root = manifest.parent().context("project root")?;
    let main = root.join("src/main.rs");
    let generated = format!(
        r#"
pub mod tasks;
pub mod timers;
use crate::tasks::TaskOutcome;
fn branch(outcome: TaskOutcome<u32>) {{
{body}
}}
fn main() {{
    branch(TaskOutcome::Success(1));
    branch(TaskOutcome::Error(String::from("no")));
    branch(TaskOutcome::TimedOut);
    branch(TaskOutcome::Cancelled);
}}
"#
    );
    std::fs::write(&main, generated)?;
    let executable = root.join(format!("task-outcomes{}", std::env::consts::EXE_SUFFIX));
    let compilation = std::process::Command::new("rustc")
        .args(["--edition=2024", "-Awarnings"])
        .arg(&main)
        .arg("-o")
        .arg(&executable)
        .output()?;
    assert!(
        compilation.status.success(),
        "Task outcome graph did not compile:\n{}\n{body}",
        String::from_utf8_lossy(&compilation.stderr)
    );
    let execution = std::process::Command::new(executable).output()?;
    assert!(execution.status.success());
    assert_eq!(
        String::from_utf8_lossy(&execution.stdout)
            .lines()
            .collect::<Vec<_>>(),
        ["success", "error", "timeout", "cancelled"]
    );
    Ok(())
}

#[test]
fn task_operations_are_indexed_as_blueprint_calls() -> Result<()> {
    let project = tempfile::tempdir()?;
    let manifest = create_cargo_project(project.path(), "task-node-fixture", ProjectKind::Binary)?;
    let root = manifest.parent().context("project root")?;
    let main = root.join("src/main.rs");
    std::fs::write(&main, "pub mod tasks;\npub mod timers;\nfn main() {}\n")?;
    let main = main.canonicalize()?;
    let tree = ModuleTree::read(&main, root);
    let calls = tree.calls_from(&main, &[]).context("task call nodes")?;
    for name in [
        "new_task_manager",
        "spawn_async_task",
        "cancel_task",
        "timeout_task",
        "shutdown_tasks",
        "spawn_service_task",
        "cancel_service_task",
        "shutdown_service_tasks",
    ] {
        let function: RustFunction = calls
            .iter()
            .find(|function| function.path.ends_with(&format!("::{name}")))
            .cloned()
            .with_context(|| format!("Missing task function `{name}`"))?;
        assert!(!function.parameters.is_empty() || name == "new_task_manager");
    }
    Ok(())
}

#[test]
fn task_manager_shutdown_and_timer_runtime_are_available_without_tokio() -> Result<()> {
    let scheduler = system_scheduler()?;
    let clock = new_test_clock();
    let _test_scheduler = test_scheduler(clock.clone())?;
    advance_test_clock(&clock, Duration::ZERO)?;
    let manager = new_task_manager();
    assert_eq!(shutdown_tasks(&manager, Duration::ZERO).remaining, 0);
    drop(scheduler);
    Ok(())
}
