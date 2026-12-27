//! Manual BP00 measurements. Keep import, static geometry and GPUI draw separate.
use super::{Editor, node_size, wire_geometry};
use crate::{graph::Graph, project::reverse::Functions};
use anyhow::{Context as _, Result};
use std::{fs, hint::black_box, path::Path, time::Instant};

fn benchmark_sizes() -> Result<Vec<usize>> {
    const SIZES: [usize; 4] = [100, 500, 1000, 5000];
    let Some(size) = std::env::var_os("RUST_BLUEPRINT_PERF_NODES") else {
        return Ok(SIZES.to_vec());
    };
    let size = size.to_string_lossy().parse::<usize>()?;
    anyhow::ensure!(
        SIZES.contains(&size),
        "RUST_BLUEPRINT_PERF_NODES must be 100, 500, 1000, or 5000"
    );
    Ok(vec![size])
}

fn chain(count: usize) -> Result<Graph> {
    let source = format!("fn example() {{ {} }}", "step();\n".repeat(count - 1));
    let functions = Functions::parse(&source)?;
    let graph = functions
        .items
        .first()
        .context("missing example")?
        .graph(&source)?;
    anyhow::ensure!(
        graph.nodes.len() == count,
        "expected {count}, got {}",
        graph.nodes.len()
    );
    Ok(graph)
}

fn measure(label: &str, count: usize, mut sample: impl FnMut() -> Result<()>) -> Result<()> {
    sample()?;
    let mut values = Vec::new();
    for _ in 0..21 {
        let start = Instant::now();
        sample()?;
        values.push(start.elapsed().as_secs_f64() * 1000.);
    }
    values.sort_by(f64::total_cmp);
    println!(
        "{label} n={count} median={:.3}ms p95={:.3}ms max={:.3}ms",
        values[10], values[19], values[20]
    );
    Ok(())
}

#[test]
#[ignore = "manual CPU measurement"]
fn large_graph_timings() -> Result<()> {
    for count in benchmark_sizes()? {
        let graph = chain(count)?;
        measure("import", count, || {
            black_box(chain(count)?);
            Ok(())
        })?;
        measure("geometry", count, || {
            black_box(wire_geometry(&graph, None));
            for node in graph.nodes.values() {
                black_box(node_size(node));
            }
            Ok(())
        })?;
        let source: String = (0..count)
            .map(|i| format!("pub fn step_{i}() {{}}\n"))
            .collect();
        measure("module index", count, || {
            black_box(crate::rust_nodes::import("steps".into(), &source, 0)?);
            Ok(())
        })?;
    }
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "manual native GPUI measurement on Windows"]
fn large_graph_window_timings() -> Result<()> {
    use gpui::{
        AnyWindowHandle, App, Bounds, WindowBounds, WindowOptions, point, prelude::*, px, size,
    };

    // Hidden-window measurements use a modeled canvas size. Set
    // RUST_BLUEPRINT_PERF_VISIBLE=1 to draw in a shown native window and read
    // the canvas extent from its actual GPUI layout.
    const BENCHMARK_CANVAS: [f32; 2] = [744., 396.];

    fn run(
        cx: &mut App,
        handle: gpui::WindowHandle<Editor>,
        source_path: &Path,
        visible_window: bool,
    ) -> Result<()> {
        let window = AnyWindowHandle::from(handle);
        let canvas = if visible_window {
            window.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
            let extent = handle.update(cx, |editor, _, _| editor.canvas_state.extent.get())?;
            anyhow::ensure!(
                extent[0] > 1. && extent[1] > 1.,
                "shown native window produced invalid canvas extent {extent:?}"
            );
            println!(
                "shown native GPUI canvas extent={:.0}x{:.0}",
                extent[0], extent[1]
            );
            extent
        } else {
            BENCHMARK_CANVAS
        };
        for count in benchmark_sizes()? {
            let graph = chain(count)?;
            handle.update(cx, |editor, _, _| {
                editor.bounds = canvas;
                editor.set_graph(graph);
                editor.bounds = canvas;
                editor.canvas_state.extent.set(canvas);
            })?;
            measure("GPUI draw", count, || {
                handle.update(cx, |editor, _, cx| {
                    editor.pan[0] -= 5.;
                    editor.canvas_state.extent.set(canvas);
                    cx.notify();
                })?;
                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                Ok(())
            })?;

            let (viewport, visible) = handle.update(cx, |editor, _, _| {
                editor.pan = [0., 0.];
                editor.zoom = 1.;
                editor.canvas_state.extent.set(canvas);
                let viewport = editor.canvas_state.extent.get();
                let visible = editor.session.graph()
                    .nodes
                    .values()
                    .filter(|node| {
                        super::node_intersects_viewport(
                            node.position,
                            node_size(node),
                            editor.pan,
                            editor.zoom,
                            viewport,
                        )
                    })
                    .count();
                (viewport, visible)
            })?;
            anyhow::ensure!(
                visible < count,
                "viewport culling did not exclude any nodes for {count} nodes"
            );
            println!(
                "synthetic zoomed viewport n={count} visible={visible}/{count} extent={:.0}x{:.0}",
                viewport[0], viewport[1]
            );
            measure("GPUI zoom=1 draw", count, || {
                handle.update(cx, |editor, _, _| {
                    editor.canvas_state.extent.set(canvas);
                })?;
                window.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
                Ok(())
            })?;

            if count == 5000 {
                let max = handle.update(cx, |editor, _, _| -> Result<f64> {
                    editor.pan = [0., 0.];
                    editor.zoom = 1.;
                    editor.canvas_state.extent.set(canvas);
                    let before = editor.session.graph().clone();
                    let selection: std::collections::BTreeSet<_> =
                        editor.session.graph().nodes.keys().copied().collect();
                    let first = *selection.first().context("empty 5000-node graph")?;
                    let mut samples = Vec::with_capacity(3);
                    for iteration in 0..3 {
                        let start = Instant::now();
                        editor.canvas_state.selection = selection.clone();
                        editor.selected = Some(first);
                        editor.begin_drag(Some(first), point(px(100.), px(100.)));
                        editor.update_drag(point(px(110. + iteration as f32), px(110.)), false);
                        editor.finish_canvas_drag();
                        let after_position = editor.session.graph().nodes[&first].position;
                        anyhow::ensure!(
                            after_position != before.nodes[&first].position,
                            "drag did not move the selected node"
                        );
                        anyhow::ensure!(editor.session.history().can_undo(), "drag was not undoable");
                        editor.history(false);
                        let elapsed = start.elapsed().as_secs_f64() * 1000.;
                        anyhow::ensure!(editor.session.graph() == &before, "undo did not restore the graph");
                        anyhow::ensure!(editor.session.history().can_redo(), "drag was not redoable");
                        editor.history(true);
                        anyhow::ensure!(
                            editor.session.graph().nodes[&first].position == after_position,
                            "redo did not restore the moved position"
                        );
                        editor.history(false);
                        anyhow::ensure!(editor.session.graph() == &before, "undo did not restore the graph");
                        samples.push(elapsed);
                    }
                    Ok(samples.into_iter().fold(0., f64::max))
                })??;
                println!("5000-node group drag + undo max={max:.3}ms (3 samples)");
            }

            let body = "step();\n".repeat(count);
            fs::write(
                source_path,
                format!("fn alpha() {{\n{body}}}\nfn beta() {{\n{body}}}\nfn step() {{}}\n"),
            )?;
            let document = crate::gpui_editor::document::Document::open_with(&blueprint_infrastructure::storage::Disk, source_path)?;
            handle.update(cx, |editor, _, _| {
                editor.bounds = canvas;
                editor.install_document(document, Some(0))?;
                editor.bounds = canvas;
                editor.canvas_state.extent.set(canvas);
                Ok::<_, anyhow::Error>(())
            })??;
            window.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
            let mut function = 1;
            measure("function switch + draw", count, || {
                let document = crate::gpui_editor::document::Document::open_with(&blueprint_infrastructure::storage::Disk, source_path)?;
                handle.update(cx, |editor, _, _| {
                    editor.bounds = canvas;
                    editor.install_document(document, Some(function))?;
                    editor.bounds = canvas;
                    editor.canvas_state.extent.set(canvas);
                    Ok::<_, anyhow::Error>(())
                })??;
                function = 1 - function;
                window.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
                Ok(())
            })?;
        }
        Ok(())
    }

    let directory = tempfile::tempdir()?;
    let source_path = directory.path().join("switch.rs");
    let visible_window = std::env::var_os("RUST_BLUEPRINT_PERF_VISIBLE").is_some();
    super::super::run_window_test(
        move |cx| {
            cx.open_window(
                WindowOptions {
                    show: visible_window,
                    focus: false,
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(1280.), px(720.)),
                    ))),
                    ..Default::default()
                },
                |w, cx| {
                    cx.new(|cx| {
                        let mut editor = Editor::new(w, cx);
                        editor.welcome = false;
                        editor.settings = Default::default();
                        editor
                    })
                },
            )
        },
        move |cx, handle| run(cx, handle, &source_path, visible_window),
    )
}
