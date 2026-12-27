//! Exercise live versus recorded execution in the real canvas paint callback.
use super::*;
use crate::gpui_editor::{Settings, input, picker, run_window_test, shortcuts};
use crate::graph::Graph;
use crate::project::{
    DebugCommand, DebugSnapshot, RunEvent, RunJob,
    tracing::{TraceEvent, TraceEventKind, TraceFunction, TraceMap},
};
use anyhow::{Context as _, Result, ensure};
use gpui::{AnyWindowHandle, WindowOptions};
use std::{
    cell::RefCell,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

type PaintedWire = (Link, bool, u32);
thread_local! {
    static PAINTED: RefCell<Option<Vec<PaintedWire>>> = const { RefCell::new(None) };
    static DOTS: RefCell<Option<Vec<[f32; 2]>>> = const { RefCell::new(None) };
}

pub(super) fn record(wire: &WireSegment) {
    if let Some((link, _)) = wire.origin {
        PAINTED.with_borrow_mut(|paint| {
            if let Some(out) = paint {
                out.push((link, wire.flow != FlowSegment::Idle, wire.stroke.tint));
            }
        });
    }
}

pub(super) fn record_dot(at: [f32; 2]) {
    DOTS.with_borrow_mut(|dots| {
        if let Some(out) = dots {
            out.push(at);
        }
    });
}

fn hidden_window(app: &mut gpui::App) -> gpui::Task<Result<gpui::WindowHandle<Editor>>> {
    input::init(app);
    picker::init(app);
    shortcuts::bind(app);
    let opening = app.open_window(
        WindowOptions {
            show: false,
            focus: false,
            ..Default::default()
        },
        |w, app| {
            app.new(|cx| {
                let mut e = Editor::new(w, cx);
                e.welcome = false;
                e.settings = Settings::default();
                e
            })
        },
    );
    app.spawn(async move |app| {
        let handle = opening.await?;
        for _ in 0..120 {
            if app
                .update(|app| handle.update(app, |_, w, _| w.viewport_size().width > px(1300.)))?
            {
                return Ok(handle);
            }
            app.background_executor()
                .timer(Duration::from_millis(25))
                .await;
        }
        anyhow::bail!("fixture HWND never acquired a hidden viewport")
    })
}

fn painted(app: &mut gpui::App, w: AnyWindowHandle) -> Result<Vec<PaintedWire>> {
    PAINTED.set(Some(Vec::new()));
    let draw = w.update(app, |_, w, app| w.draw(app).clear(app));
    let painted = PAINTED.take().context("paint instrumentation")?;
    draw?;
    Ok(painted)
}

fn painted_dots(app: &mut gpui::App, w: AnyWindowHandle) -> Result<Vec<[f32; 2]>> {
    DOTS.set(Some(Vec::new()));
    let draw = painted(app, w);
    let dots = DOTS.take().context("painted dots")?;
    draw?;
    Ok(dots)
}

fn prove_paused_animation(app: &mut gpui::App, w: AnyWindowHandle) -> Result<()> {
    let first = painted_dots(app, w)?;
    std::thread::sleep(Duration::from_millis(47));
    let second = painted_dots(app, w)?;
    ensure!(
        !first.is_empty() && !second.is_empty() && first != second,
        "paused-flow dots did not travel between two frames with no processed events: {first:?} -> {second:?}"
    );
    println!(
        "Paused with no new events: a dot moved from {:?} to {:?}",
        first[0], second[0]
    );
    Ok(())
}

#[test]
#[ignore = "real hidden GPUI paint with synthetic debugger lifecycle"]
fn debug_execution_flow_paints_while_paused_and_clears_at_each_terminal_path() -> Result<()> {
    let mut graph = Graph::empty();
    let start = NodeId(0);
    graph.nodes.get_mut(&start).context("Start")?.position = [48., 117.];
    let print = graph.add(Kind::Print, [592., 240.])?;
    let link = Link {
        from: Pin {
            node: start,
            slot: 0,
        },
        to: Pin {
            node: print,
            slot: 0,
        },
    };
    graph.connect(link)?;
    graph.set_route(link, vec![[478., 297.]])?;
    run_window_test(hidden_window, move |app, handle| {
        let w = AnyWindowHandle::from(handle);
        handle.update(app, |e, _, cx| {
            e.set_graph(graph.clone());
            e.zoom = 1.;
            e.pan = [15., 10.];
            cx.notify();
        })?;
        let baseline = painted(app, w)?;
        ensure!(
            baseline
                .iter()
                .filter(|(l, wave, _)| *l == link && !wave)
                .count()
                == 2
        );
        for mode in [
            "exit",
            "stop",
            "adapter failure",
            "disconnect",
            "explicit playback",
            "trace report",
        ] {
            let debug = mode != "trace report";
            let mut map = TraceMap::new();
            map.functions.push(TraceFunction {
                id: "standalone::main".into(),
                name: "main".into(),
                source_path: "fixture.rs".into(),
                source_range: 0..8,
                nodes: vec![],
            });
            let build = map.build_id;
            let (events, events_rx) = mpsc::channel();
            let (trace, trace_rx) = mpsc::channel();
            let (tx, _commands) = mpsc::channel();
            let (stop, stops) = mpsc::channel();
            let job = RunJob {
                events: events_rx,
                trace_events: trace_rx,
                trace_map: Some(map),
                debug_controls: debug.then_some(tx),
                debug_progress: Default::default(),
                input: None,
                stop: Some(stop),
                worker: None,
            };
            handle.update(app, |e, _, cx| {
                e.session.attach_execution(job, false);
                e.selected_debug_stop_sequence = None;
                e.explicit_debug_overlay_stop = None;
                e.trace_selection_sequence = None;
                cx.notify();
            })?;
            for (sequence, node) in [(1, start), (2, print)] {
                trace.send(TraceEvent {
                    build_id: build,
                    sequence,
                    function_id: "standalone::main".into(),
                    node_id: Some(node),
                    call_id: 1,
                    task_id: 1,
                    debug_object_id: None,
                    debug_object_name: None,
                    debug_object_key: None,
                    debug_object_snapshot: None,
                    kind: TraceEventKind::NodeEnter,
                })?;
            }
            let snapshot = DebugSnapshot {
                trace_sequence: Some(2),
                stop_sequence: 1,
                reason: "breakpoint".into(),
                thread_id: 1,
                threads: vec![],
                frames: vec![],
                selected_frame_id: 1,
                locals: vec![],
                watches: vec![],
                runtime_call_id: Some(1),
                runtime_task_id: Some(1),
                executed_node: Some(("standalone::main".into(), print)),
                debuggee_process_id: None,
            };
            if debug {
                events.send(RunEvent::DebugSnapshot(Some(snapshot.clone())))?;
            }
            let poll = |app: &mut gpui::App| -> Result<()> {
                handle.update(app, |e, _, cx| {
                    if e.poll_jobs(cx) {
                        cx.notify();
                    }
                })?;
                Ok(())
            };
            poll(app)?;
            let visible = painted(app, w)?;
            ensure!(
                visible
                    .iter()
                    .filter(|(l, wave, _)| *l == link && *wave)
                    .count()
                    == 2,
                "{mode}: missing dotted preview at the active stop"
            );
            if mode == "exit" {
                assert!(handle.read(app)?.trace_animating());
                prove_paused_animation(app, w)?;
            }
            if mode == "stop" {
                handle.update(app, |e, _, cx| -> Result<()> {
                    e.session.stop_execution()?;
                    cx.notify();
                    Ok(())
                })??;
                stops.try_recv()?;
                events.send(RunEvent::DebugSnapshot(Some(snapshot)))?;
                poll(app)?;
                assert!(handle.read(app)?.session.debug_snapshot.is_none());
                assert_eq!(painted(app, w)?, baseline);
            }
            if mode == "disconnect" {
                drop(events);
            } else {
                events.send(RunEvent::Finished(if mode == "adapter failure" {
                    Err(anyhow::anyhow!("test adapter disconnected"))
                } else {
                    Ok("Finished simulation".into())
                }))?;
            }
            poll(app)?;
            let after = painted(app, w)?;
            assert_eq!(handle.read(app)?.session.trace_events.len(), 2);
            assert_eq!(
                handle.read(app)?.session.debug_stop_history.len(),
                usize::from(debug)
            );
            assert_eq!(handle.read(app)?.session.graph(), &graph);
            if debug {
                assert_eq!(after, baseline, "{mode}: live execution path persisted");
                assert!(
                    painted_dots(app, w)?.is_empty(),
                    "{mode}: leftover pulse dots"
                );
            } else {
                ensure!(
                    after.iter().any(|(l, wave, _)| *l == link && *wave),
                    "Trace report was cleared"
                );
            }
            if mode == "explicit playback" {
                handle.update(app, |e, _, cx| {
                    e.explicit_debug_overlay_stop = Some(1);
                    cx.notify();
                })?;
                ensure!(
                    painted(app, w)?
                        .iter()
                        .any(|(l, wave, _)| *l == link && *wave),
                    "recorded stop can no longer replay"
                );
                handle.update(app, |e, _, cx| {
                    e.explicit_debug_overlay_stop = None;
                    e.trace_selection_sequence = Some(2);
                    cx.notify();
                })?;
                ensure!(
                    painted(app, w)?
                        .iter()
                        .any(|(l, wave, _)| *l == link && *wave),
                    "recorded trace event can no longer replay"
                );
            }
        }
        println!(
            "Native canvas: routed flow at pause, natural/Stop/error/disconnect cleanup, late events ignored, recorded playback preserved"
        );
        Ok(())
    })
}

#[test]
#[ignore = "requires local CodeLLDB, an isolated Windows desktop and a hidden launcher"]
fn real_debug_entry_clears_flow_after_genuine_end_and_stop() -> Result<()> {
    ensure!(
        std::env::var_os("RUST_BLUEPRINT_TEST_ISOLATED_DESKTOP").is_some(),
        "requires launch on an isolated non-input desktop"
    );
    let adapter =
        PathBuf::from(std::env::var_os("RUST_BLUEPRINT_TEST_DAP_ADAPTER").context("CodeLLDB")?);
    ensure!(adapter.is_file(), "CodeLLDB unavailable");
    let temp = tempfile::tempdir()?;
    let manifest = temp.path().join("Cargo.toml");
    std::fs::create_dir(temp.path().join("src"))?;
    std::fs::write(
        &manifest,
        "[package]\nname = \"debug-overlay-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[package.metadata.rust-blueprint]\nformat = 1\n\n[workspace]\n",
    )?;
    std::fs::write(
        temp.path().join("src/main.rs"),
        "fn main() {\n    let first = 13_i64;\n    let second = first + 4;\n    let _last = std::hint::black_box(second);\n}\n",
    )?;
    run_window_test(hidden_window, move |app, handle| {
        let w = AnyWindowHandle::from(handle);
        handle.update(app, |e, _, cx| -> Result<()> {
            e.open_path(&manifest, cx)?;
            e.session.execution_preferences.dap_adapter = Some(adapter);
            let graph = e.session.graph();
            let is_exec = |pin: Pin| {
                graph
                    .nodes
                    .get(&pin.node)
                    .and_then(|n| n.pin(pin.slot, true))
                    .is_some_and(|(_, signal)| signal == Signal::Flow)
            };
            let last = graph
                .links
                .iter()
                .filter(|l| is_exec(l.from))
                .map(|l| l.to.node)
                .find(|id| {
                    !graph
                        .links
                        .iter()
                        .any(|l| l.from.node == *id && is_exec(l.from))
                })
                .context("last executable node")?;
            e.toggle_graph_breakpoint(last)?;
            cx.notify();
            Ok(())
        })??;
        // Allow only the scratch document's initial catalog and analyzer work to
        // settle before issuing Debug, as the editor would after opening a file.
        let settled = Instant::now() + Duration::from_secs(6);
        while Instant::now() < settled {
            let busy = handle.update(app, |e, _, cx| {
                e.poll_jobs(cx);
                e.standard_loader.is_some() || e.session.analyzer.busy()
            })?;
            if !busy {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        for stop in [true, false] {
            handle.update(app, |e, _, cx| {
                e.execute_debug(cx);
                cx.notify();
            })?;
            ensure!(
                handle.read(app)?.session.job.is_some(),
                "Debug failed to launch: {}",
                handle.read(app)?.status
            );
            let deadline = Instant::now() + Duration::from_secs(45);
            let poll = |app: &mut gpui::App| -> Result<()> {
                ensure!(
                    Instant::now() < deadline,
                    "DAP timeout: {}",
                    handle.read(app)?.console
                );
                handle.update(app, |e, _, cx| {
                    if e.poll_jobs(cx) {
                        cx.notify();
                    }
                })?;
                std::thread::sleep(Duration::from_millis(15));
                Ok(())
            };
            while handle.read(app)?.session.debug_snapshot.is_none() {
                poll(app)?;
                ensure!(
                    handle.read(app)?.session.job.is_some(),
                    "DAP exited before breakpoint: {}",
                    handle.read(app)?.console
                );
            }
            ensure!(
                !crate::gpui_editor::trace_view::wire_highlights(handle.read(app)?)
                    .current
                    .is_empty(),
                "actual pause has no incoming wire"
            );
            assert!(handle.read(app)?.trace_animating());
            painted(app, w)?;
            painted(app, w)?;
            handle.update(app, |e, _, cx| -> Result<()> {
                let highlights = crate::gpui_editor::trace_view::wire_highlights(e);
                let graph = e.session.graph();
                let visible_nodes = highlights
                    .current
                    .iter()
                    .flat_map(|(from, to)| [from.node, to.node])
                    .filter_map(|id| graph.nodes.get(&id))
                    .map(|node| (node.position, node_size(node)));
                let viewport = e.canvas_state.extent.get();
                (e.pan, e.zoom) = crate::gpui_editor::layout::fit_boxes(visible_nodes, viewport)
                    .context("frame the paused wire with the debugger drawer opened")?;
                cx.notify();
                Ok(())
            })??;
            prove_paused_animation(app, w)?;
            handle.update(app, |e, _, cx| {
                if stop {
                    e.stop_debug_session();
                } else {
                    e.send_debug_command(DebugCommand::Continue);
                }
                cx.notify();
            })?;
            while handle.read(app)?.session.job.is_some() {
                poll(app)?;
            }
            let e = handle.read(app)?;
            ensure!(!e.session.debug_stop_history.is_empty() && !e.session.trace_events.is_empty());
            let outcome = if stop { "Stopped" } else { "Debugged process exited" };
            ensure!(e.status == outcome, "expected {outcome}, got {:?}: {}", e.status, e.console);
            ensure!(!e.session.execution_preferences.breakpoints.all().is_empty());
            assert!(e.session.debug_snapshot.is_none());
            assert!(!e.trace_animating());
            let highlights = crate::gpui_editor::trace_view::wire_highlights(e);
            assert!(highlights.current.is_empty() && highlights.executed.is_empty());
            ensure!(!painted(app, w)?.iter().any(|(_, wave, _)| *wave));
            println!(
                "Real CodeLLDB {}: live wire cleared; breakpoint and history retained",
                if stop {
                    "Stop"
                } else {
                    "natural exit after Continue"
                }
            );
        }
        Ok(())
    })
}
