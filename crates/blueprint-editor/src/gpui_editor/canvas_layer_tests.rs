//! Draw-order regression: observe the actual hidden window's paint callbacks.
use super::*;
use crate::gpui_editor::{Settings, input, run_window_test, shortcuts};
use crate::graph::{CommentFrame, Graph};
use anyhow::{Result, ensure};
use gpui::{AnyWindowHandle, WindowOptions};
use std::cell::RefCell;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Paint {
    Grid,
    Comment(usize, bool),
    Wire(bool),
    Card(NodeId),
}

thread_local! {
    static RECORDING: RefCell<Option<Vec<Paint>>> = const { RefCell::new(None) };
}

pub(super) fn record(layer: Paint) {
    RECORDING.with_borrow_mut(|recording| {
        if let Some(recording) = recording {
            recording.push(layer);
        }
    });
}

// This absolute 1px canvas paints nothing and has no hitbox. Its paint callback
// runs after the frame/card's actual background, not just during element assembly.
pub(in crate::gpui_editor::canvas) fn mark(layer: Paint) -> impl IntoElement {
    canvas(|_, _, _| (), move |_, (), _, _| record(layer))
        .absolute()
        .size(px(1.))
}

#[test]
#[ignore = "native GPUI paint in a non-shown, non-activating Windows window"]
fn wires_paint_over_nested_comment_frames_and_under_cards() -> Result<()> {
    let mut graph = Graph::empty();
    let start = NodeId(0);
    graph.nodes.get_mut(&start).unwrap().position = [26., 106.];
    let literal = graph.add(Kind::Integer, [26., 240.])?;
    let print = graph.add(Kind::Print, [662., 174.])?;
    for (source, input) in [(start, 0), (literal, 1)] {
        graph.connect(Link {
            from: Pin {
                node: source,
                slot: 0,
            },
            to: Pin {
                node: print,
                slot: input,
            },
        })?;
    }
    graph.frames = vec![
        CommentFrame {
            key: 1,
            title: "Outer".into(),
            note: String::new(),
            color: 0x365c81,
            position: [280., 62.],
            size: [581., 414.],
            move_contents: true,
        },
        CommentFrame {
            key: 2,
            title: "Nested".into(),
            note: String::new(),
            color: 0x347266,
            position: [420., 92.],
            size: [420., 337.],
            move_contents: true,
        },
    ];
    let wires = wire_geometry(&graph, None).wires;
    assert_eq!(wires.len(), 2);
    for wire in &wires {
        let [from, _, _, to] = wire.curve.0;
        for frame in &graph.frames {
            assert!(
                !frame.contains(from, [0., 0.]),
                "source {from:?} must be outside frame {:?} {:?}",
                frame.position,
                frame.size
            );
            assert!(
                frame.contains(to, [0., 0.]),
                "source {from:?} into {to:?} must enter frame {:?} {:?}",
                frame.position,
                frame.size
            );
        }
    }

    run_window_test(
        |app| {
            input::init(app);
            shortcuts::bind(app);
            let opened = app.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                |w, app| {
                    app.new(|cx| {
                        let mut e = Editor::new(w, cx);
                        e.settings = Settings::default();
                        e.welcome = false;
                        e
                    })
                },
            );
            app.spawn(async move |app| {
                let handle = opened.await?;
                for _ in 0..80 {
                    if app.update(|app| {
                        handle.update(app, |_, w, _| w.viewport_size().width > px(1400.))
                    })? {
                        return Ok(handle);
                    }
                    app.background_executor()
                        .timer(std::time::Duration::from_millis(25))
                        .await;
                }
                anyhow::bail!("hidden fixture did not get a usable viewport")
            })
        },
        move |app, handle| {
            let window = AnyWindowHandle::from(handle);
            handle.update(app, |e, _, cx| {
                e.set_graph(graph.clone());
                e.pan = [15., 15.];
                cx.notify();
            })?;
            for zoom in [1., 0.65] {
                for selected in [None, Some(0), Some(1)] {
                    handle.update(app, |e, _, cx| {
                        e.zoom = zoom;
                        e.clear_comments();
                        if let Some(index) = selected {
                            e.select_frame(index);
                        }
                        cx.notify();
                    })?;
                    RECORDING.set(Some(Vec::new()));
                    let drawn = window.update(app, |_, w, app| w.draw(app).clear(app));
                    let paints = RECORDING.take().unwrap();
                    drawn?;
                    ensure!(paints.first() == Some(&Paint::Grid), "{paints:?}");
                    ensure!(
                        paints.get(1..3)
                            == Some(&[
                                Paint::Comment(0, selected == Some(0)),
                                Paint::Comment(1, selected == Some(1)),
                            ]),
                        "both comment backgrounds must paint before the wires: {paints:?}"
                    );
                    let paths = paints.get(3..5).unwrap_or_default();
                    ensure!(
                        paths.contains(&Paint::Wire(true)) && paths.contains(&Paint::Wire(false)),
                        "both actual Exec and data paths must paint above both frames: {paints:?}"
                    );
                    ensure!(
                        paints.get(5..).is_some_and(|cards| {
                            cards.len() == 3
                                && [start, literal, print]
                                    .iter()
                                    .all(|&id| cards.contains(&Paint::Card(id)))
                        }),
                        "cards must paint last: {paints:?}"
                    );
                }
            }
            println!(
                "Real GPUI order: grid, outer/nested comment, Exec/data wires, cards (100% and 65%, unselected/outer/nested)"
            );
            Ok(())
        },
    )
}
