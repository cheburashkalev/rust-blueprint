use anyhow::{Context as _, Result};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use super::{
    ProjectKind, create_cargo_project,
    rust_modules::ModuleTree,
    timers::{
        TimerError, advance_test_clock, delay, new_test_clock, set_repeating_timer, set_timer,
        system_scheduler, test_scheduler,
    },
    write_project,
};
use crate::{
    graph::{EntryInput, Graph, Link, Node, NodeId, Pin},
    rust_nodes::RustFunction,
};

#[test]
fn fake_clock_runs_delay_on_worker_without_waiting_for_real_time() -> Result<()> {
    let clock = new_test_clock();
    let scheduler = test_scheduler(clock.clone())?;
    let (sender, receiver) = mpsc::channel();
    let caller = thread::current().id();
    let fired = sender.clone();
    delay(
        &scheduler,
        Duration::from_secs(5),
        Arc::new(move || {
            let _ = fired.send(thread::current().id());
        }),
    )?;

    advance_test_clock(&clock, Duration::from_secs(4))?;
    let barrier = sender.clone();
    delay(
        &scheduler,
        Duration::ZERO,
        Arc::new(move || {
            let _ = barrier.send(thread::current().id());
        }),
    )?;
    let barrier_thread = receiver.recv_timeout(Duration::from_secs(1))?;
    assert_ne!(barrier_thread, caller);
    assert!(
        receiver.try_recv().is_err(),
        "delay fired before its deadline"
    );

    advance_test_clock(&clock, Duration::from_secs(1))?;
    let callback_thread = receiver.recv_timeout(Duration::from_secs(1))?;
    assert_ne!(callback_thread, caller);
    Ok(())
}

#[test]
fn immediate_fake_clock_advances_never_lose_worker_wakeups() -> Result<()> {
    let clock = new_test_clock();
    let scheduler = test_scheduler(clock.clone())?;
    let (sender, receiver) = mpsc::channel();
    for expected in 0..32 {
        let sender = sender.clone();
        delay(
            &scheduler,
            Duration::from_secs(1),
            Arc::new(move || {
                let _ = sender.send(expected);
            }),
        )?;
        advance_test_clock(&clock, Duration::from_secs(1))?;
        assert_eq!(receiver.recv_timeout(Duration::from_secs(1))?, expected);
    }
    Ok(())
}

#[test]
fn cancellation_removes_pending_work_and_stops_repeating_timers() -> Result<()> {
    let clock = new_test_clock();
    let scheduler = test_scheduler(clock.clone())?;
    let cancelled_calls = Arc::new(AtomicUsize::new(0));
    let capture = Arc::clone(&cancelled_calls);
    let cancelled = set_timer(
        &scheduler,
        Duration::from_secs(2),
        Arc::new(move || {
            capture.fetch_add(1, Ordering::SeqCst);
        }),
    )?;
    assert!(super::timers::cancel_timer(&scheduler, cancelled));
    assert!(!super::timers::cancel_timer(&scheduler, cancelled));

    let ticks = Arc::new(AtomicUsize::new(0));
    let (sender, receiver) = mpsc::channel();
    let tick_count = Arc::clone(&ticks);
    let timer = set_repeating_timer(
        &scheduler,
        Duration::from_secs(2),
        Arc::new(move || {
            let tick = tick_count.fetch_add(1, Ordering::SeqCst) + 1;
            let _ = sender.send(tick);
        }),
    )?;
    assert_eq!(
        set_repeating_timer(&scheduler, Duration::ZERO, Arc::new(|| {})),
        Err(TimerError::ZeroRepeatInterval)
    );

    advance_test_clock(&clock, Duration::from_secs(2))?;
    assert_eq!(receiver.recv_timeout(Duration::from_secs(1))?, 1);
    assert!(super::timers::cancel_timer(&scheduler, timer));
    assert!(!super::timers::cancel_timer(&scheduler, timer));

    advance_test_clock(&clock, Duration::from_secs(10))?;
    let (barrier_sender, barrier_receiver) = mpsc::channel();
    delay(
        &scheduler,
        Duration::ZERO,
        Arc::new(move || {
            let _ = barrier_sender.send(());
        }),
    )?;
    barrier_receiver.recv_timeout(Duration::from_secs(1))?;
    assert_eq!(ticks.load(Ordering::SeqCst), 1);
    assert_eq!(cancelled_calls.load(Ordering::SeqCst), 0);
    assert!(receiver.try_recv().is_err());
    Ok(())
}

#[test]
fn timer_order_is_stable_and_running_repeat_can_cancel_itself() -> Result<()> {
    let clock = new_test_clock();
    let scheduler = test_scheduler(clock.clone())?;
    let (sender, receiver) = mpsc::channel();
    for label in ["first", "second"] {
        let sender = sender.clone();
        set_timer(
            &scheduler,
            Duration::from_secs(1),
            Arc::new(move || {
                let _ = sender.send(label);
            }),
        )?;
    }
    advance_test_clock(&clock, Duration::from_secs(1))?;
    assert_eq!(receiver.recv_timeout(Duration::from_secs(1))?, "first");
    assert_eq!(receiver.recv_timeout(Duration::from_secs(1))?, "second");

    let slot = Arc::new(Mutex::new(None));
    let control = scheduler.control();
    let callback_slot = Arc::clone(&slot);
    let callback_control = control.clone();
    let (cancelled_sender, cancelled_receiver) = mpsc::channel();
    let timer = set_repeating_timer(
        &scheduler,
        Duration::from_secs(1),
        Arc::new(move || {
            if let Some(id) = *callback_slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                && callback_control.cancel(id)
            {
                let _ = cancelled_sender.send(());
            }
        }),
    )?;
    *slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(timer);
    advance_test_clock(&clock, Duration::from_secs(1))?;
    cancelled_receiver.recv_timeout(Duration::from_secs(1))?;
    assert!(!super::timers::cancel_timer(&scheduler, timer));
    Ok(())
}

#[test]
fn timer_deadline_overflow_is_reported_without_panicking() -> Result<()> {
    let clock = new_test_clock();
    clock.advance(Duration::MAX)?;
    let scheduler = test_scheduler(clock)?;
    assert_eq!(
        set_timer(&scheduler, Duration::from_secs(1), Arc::new(|| {})),
        Err(TimerError::DeadlineOverflow)
    );
    Ok(())
}

#[test]
fn cancelling_drops_callback_captures_outside_the_scheduler_lock() -> Result<()> {
    struct ReenterOnDrop {
        control: super::timers::TimerControl,
        id: Arc<Mutex<Option<super::timers::TimerId>>>,
        dropped: Arc<std::sync::atomic::AtomicBool>,
    }
    impl Drop for ReenterOnDrop {
        fn drop(&mut self) {
            if let Some(id) = *self
                .id
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
            {
                assert!(!self.control.cancel(id));
            }
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    let scheduler = test_scheduler(new_test_clock())?;
    let id_slot = Arc::new(Mutex::new(None));
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let capture = ReenterOnDrop {
        control: scheduler.control(),
        id: Arc::clone(&id_slot),
        dropped: Arc::clone(&dropped),
    };
    let id = set_timer(
        &scheduler,
        Duration::from_secs(10),
        Arc::new(move || {
            let _ = &capture;
        }),
    )?;
    *id_slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(id);
    assert!(super::timers::cancel_timer(&scheduler, id));
    assert!(dropped.load(Ordering::SeqCst));
    Ok(())
}

#[test]
fn system_scheduler_starts_and_stops_without_blocking_its_owner() -> Result<()> {
    let scheduler = system_scheduler()?;
    let callback = Arc::new(|| {});
    set_timer(&scheduler, Duration::from_secs(3600), callback)?;
    drop(scheduler);
    Ok(())
}

#[test]
fn indexed_delay_node_runs_from_a_generated_graph() -> Result<()> {
    let project = tempfile::tempdir()?;
    let manifest = create_cargo_project(project.path(), "timer-node-fixture", ProjectKind::Binary)?;
    let root = manifest.parent().context("project root")?;
    let main = root.join("src/main.rs");
    std::fs::write(&main, "pub mod timers;\nfn main() {}\n")?;
    let main = main.canonicalize()?;
    let tree = ModuleTree::read(&main, root);
    let calls = tree.calls_from(&main, &[]).context("timer nodes")?;
    let delay_function = calls
        .iter()
        .find(|function| function.path.ends_with("::delay"))
        .cloned()
        .context("Missing delay node")?;
    let operation = |name: &str| -> Result<RustFunction> {
        calls
            .iter()
            .find(|function| function.path.ends_with(&format!("::{name}")))
            .cloned()
            .with_context(|| format!("Missing timer function `{name}`"))
    };
    for name in [
        "system_scheduler",
        "test_scheduler",
        "new_test_clock",
        "advance_test_clock",
        "set_timer",
        "set_repeating_timer",
        "cancel_timer",
    ] {
        operation(name)?;
    }

    let mut graph = Graph::empty();
    graph.set_entry_inputs(vec![
        EntryInput {
            name: "scheduler".into(),
            rust_type: "&TimerScheduler".into(),
        },
        EntryInput {
            name: "duration".into(),
            rust_type: "Duration".into(),
        },
        EntryInput {
            name: "callback".into(),
            rust_type: "TimerCallback".into(),
        },
    ]);
    let delay_node = graph.place(Node::call(delay_function), [300., 100.])?;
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
    graph.connect(link(NodeId(0), 0, delay_node, 0))?;
    graph.connect(link(NodeId(0), 1, delay_node, 1))?;
    graph.connect(link(NodeId(0), 2, delay_node, 2))?;
    graph.connect(link(NodeId(0), 3, delay_node, 3))?;
    let body = crate::compiler::generate_body(&graph)?;

    let program = format!(
        r#"
use std::sync::Arc;
use std::time::Duration;
use crate::timers::{{advance_test_clock, new_test_clock, test_scheduler, TimerCallback, TimerScheduler}};
pub mod timers;
fn schedule(scheduler: &TimerScheduler, duration: Duration, callback: TimerCallback) {{
{body}
}}
fn main() {{
    let clock = new_test_clock();
    let scheduler = test_scheduler(clock.clone()).unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    schedule(&scheduler, Duration::from_secs(8), Arc::new(move || {{ let _ = sender.send("done"); }}));
    advance_test_clock(&clock, Duration::from_secs(8)).unwrap();
    assert_eq!(receiver.recv_timeout(Duration::from_secs(1)).unwrap(), "done");
}}
"#
    );
    let generated = tempfile::tempdir()?;
    write_project(&program, generated.path(), &Default::default())?;
    let main = generated.path().join("src/main.rs");
    let executable = generated
        .path()
        .join(format!("timer-node{}", std::env::consts::EXE_SUFFIX));
    let compilation = std::process::Command::new("rustc")
        .args(["--edition=2024", "-Awarnings"])
        .arg(&main)
        .arg("-o")
        .arg(&executable)
        .output()?;
    assert!(
        compilation.status.success(),
        "Generated timer graph failed to compile:\n{}\n{body}",
        String::from_utf8_lossy(&compilation.stderr)
    );
    let execution = std::process::Command::new(executable).output()?;
    assert!(
        execution.status.success(),
        "Generated timer graph failed:\n{}",
        String::from_utf8_lossy(&execution.stderr)
    );
    Ok(())
}

#[test]
fn new_rust_projects_install_the_timer_runtime() -> Result<()> {
    let directory = tempfile::tempdir()?;
    for (name, kind, root_file) in [
        ("timers-bin", ProjectKind::Binary, "main.rs"),
        ("timers-lib", ProjectKind::Library, "lib.rs"),
        ("timers-http", ProjectKind::HttpApi, "main.rs"),
    ] {
        let manifest = create_cargo_project(directory.path(), name, kind)?;
        let root = manifest.parent().context("project root")?;
        let source = std::fs::read_to_string(root.join("src").join(root_file))?;
        assert!(source.contains("pub mod timers;"));
        assert!(source.contains("pub use timers::{"));
        assert!(root.join("src/timers.rs").is_file());
    }
    Ok(())
}
