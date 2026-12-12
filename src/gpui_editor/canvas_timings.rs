//! Manual BP00 measurements. Keep import, static geometry and GPUI draw separate.
use super::{Editor, node_size, wire_geometry};
use crate::{graph::Graph, project::reverse::Functions};
use anyhow::{Context as _, Result};
use std::{hint::black_box, time::Instant};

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
        "{label} n={count} median={:.3}ms p95={:.3}ms",
        values[10], values[19]
    );
    Ok(())
}

#[test]
#[ignore = "manual CPU measurement"]
fn large_graph_timings() -> Result<()> {
    for count in [100, 500, 1000] {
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

    fn run(cx: &mut App, handle: gpui::WindowHandle<Editor>) -> Result<()> {
        let window = AnyWindowHandle::from(handle);
        for count in [100, 500, 1000] {
            let graph = chain(count)?;
            handle.update(cx, |editor, _, _| editor.set_graph(graph))?;
            measure("GPUI draw", count, || {
                handle.update(cx, |editor, _, cx| {
                    editor.pan[0] -= 5.;
                    cx.notify();
                })?;
                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                Ok(())
            })?;
        }
        Ok(())
    }

    super::super::run_window_test(
        |cx| {
            cx.open_window(
                WindowOptions {
                    show: false,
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
        run,
    )
}
