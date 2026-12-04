use super::*;
use crate::{
    canvas::{Canvas, PinHints},
    project::reverse::Functions,
};
use std::{collections::BTreeSet, hint::black_box, time::Instant};

fn median_ms(mut measure: impl FnMut() -> Result<()>) -> Result<f64> {
    measure()?;
    let mut samples = Vec::new();
    for _ in 0..21 {
        let start = Instant::now();
        measure()?;
        samples.push(start.elapsed());
    }
    samples.sort_unstable();
    Ok(samples[samples.len() / 2].as_secs_f64() * 1000.0)
}

#[test]
#[ignore = "manual release-mode timing baseline"]
fn large_graph_timings() -> Result<()> {
    let plugins = crate::plugins::Plugins::default();
    for size in [100, 500, 1000] {
        let source = format!(
            "fn step() {{}} fn main() {{ {} }}",
            "step();\n".repeat(size - 1)
        );
        let open = || -> Result<_> {
            let functions = Functions::parse(&source)?;
            let (mut graph, _) = functions.items[1].graph_with_spans(&source)?;
            let canvas = Canvas::arrange_imported(&mut graph);
            Ok((graph, canvas))
        };
        let opening = median_ms(|| {
            black_box(open()?);
            Ok(())
        })?;
        let (mut graph, mut canvas) = open()?;
        assert_eq!(graph.nodes.len(), size);
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let mut pan = |events| -> Result<()> {
            let mut status = Ok(());
            canvas.observe_graph(&graph);
            let frame = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        status = canvas
                            .show(
                                ui,
                                &mut graph,
                                PinHints::default(),
                                "main",
                                &Default::default(),
                                &Default::default(),
                            )
                            .1;
                    });
                },
            );
            canvas.observe_graph(&graph);
            black_box(ctx.tessellate(frame.shapes, frame.pixels_per_point));
            status
        };
        let mut pointer = egui::pos2(640.0, 360.0);
        pan(vec![egui::Event::PointerMoved(pointer)])?;
        pan(vec![egui::Event::PointerButton {
            pos: pointer,
            button: egui::PointerButton::Middle,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }])?;
        let panning = median_ms(|| {
            pointer.x -= 10.0;
            pan(vec![egui::Event::PointerMoved(pointer)])
        })?;
        let mut pins = BTreeSet::new();
        let mut menu = NodeMenu {
            anchor: NodeMenuRequest {
                node: None,
                from: None,
                screen: egui::Pos2::ZERO,
                position: [0.0; 2],
            },
            query: "step".into(),
            focus: false,
            pending: None,
        };
        let searching = median_ms(|| {
            let frame = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        black_box(menu.content(
                            ui,
                            None,
                            (std::iter::empty(), &plugins, None),
                            &graph,
                            &[],
                            &mut pins,
                        ));
                    });
                },
            );
            black_box(ctx.tessellate(frame.shapes, frame.pixels_per_point));
            Ok(())
        })?;
        println!(
            "{size} nodes | import + layout {opening:.3} ms | pan {panning:.3} ms | search {searching:.3} ms"
        );
    }
    Ok(())
}
