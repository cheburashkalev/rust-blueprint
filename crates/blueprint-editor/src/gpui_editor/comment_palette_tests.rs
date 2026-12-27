use super::*;

#[test]
fn frame_palette_preserves_hue_selection_and_legibility() {
    fn luminance(color: gpui::Rgba) -> f32 {
        fn linear(x: f32) -> f32 {
            if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        }
        linear(color.r) * 0.2126 + linear(color.g) * 0.7152 + linear(color.b) * 0.0722
    }
    let contrast = |light, dark| (luminance(light) + 0.05) / (luminance(dark) + 0.05);
    for (i, hue) in COLORS.into_iter().enumerate() {
        let normal = frame_paint(hue, false, 1.);
        let selected = frame_paint(hue, true, 1.);
        let muted = frame_paint(hue, true, crate::gpui_editor::canvas::WireFocus::DIM);
        assert_eq!(normal.header, selected.header);
        assert_eq!(normal.fill, selected.fill);
        assert_ne!(normal.outline, selected.outline);
        assert_eq!(selected.fill.a, muted.fill.a);
        assert!(luminance(selected.outline) > luminance(normal.outline));
        assert!(luminance(muted.header) < luminance(selected.header));
        assert!(luminance(muted.outline) < luminance(selected.outline));
        assert!(contrast(normal.title, normal.header) > 4.5);
        assert!(contrast(normal.note, normal.header) > 4.5);
        for other in &COLORS[..i] {
            let other = frame_paint(*other, true, 1.);
            assert_ne!(selected.header, other.header);
            assert_ne!(selected.fill, other.fill);
            assert_ne!(selected.outline, other.outline);
        }
    }
}

#[cfg(windows)]
pub(super) use native::{Target, observe};

#[cfg(windows)]
mod native {
    use super::*;
    use crate::gpui_editor::{input, run_window_test};
    use anyhow::{Context as _, Result, ensure};
    use gpui::{
        AnyWindowHandle, Bounds, Keystroke, Modifiers, MouseDownEvent, MouseMoveEvent,
        MouseUpEvent, PlatformInput, WindowOptions,
    };
    use std::cell::RefCell;

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(in super::super) enum Target {
        Frame(usize, bool, FramePaint),
        Swatch(usize),
        Apply,
        Cancel,
    }

    thread_local! {
        static PAINTED: RefCell<Option<Vec<(Target, Bounds<Pixels>)>>> = const { RefCell::new(None) };
    }

    pub(in super::super) fn observe(target: Target) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |bounds, (), _, _| {
                PAINTED.with_borrow_mut(|paints| {
                    if let Some(paints) = paints {
                        paints.push((target, bounds));
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    #[test]
    #[ignore = "native GPUI annotation interactions in a hidden, non-activating Windows window"]
    fn native_comment_palette_swatches_preview_apply_cancel_undo_and_reopen() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("palette.blueprint");
        let mut graph = Graph::empty();
        let start = NodeId(0);
        graph.nodes.get_mut(&start).context("Start")?.position = [8., 207.];
        let end = graph.add(Kind::Print, [743., 232.])?;
        let wire = Link {
            from: Pin {
                node: start,
                slot: 0,
            },
            to: Pin { node: end, slot: 0 },
        };
        let bend = [508., 259.];
        graph.connect(wire)?;
        graph.set_route(wire, vec![bend])?;
        for (i, color) in COLORS.into_iter().enumerate() {
            graph.frames.push(CommentFrame {
                key: (i + 1) as _,
                title: ["Ocean", "Jade", "Amber", "Violet", "Rose", "Slate"][i].into(),
                note: "Readable note".into(),
                position: [44. + (i % 3) as f32 * 288., 78. + (i / 3) as f32 * 311.],
                size: [252., 208.],
                color,
                move_contents: true,
            });
        }

        run_window_test(
            |app| {
                input::init(app);
                shortcuts::bind(app);
                let initialized = app.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |w, app| {
                        app.new(|cx| {
                            let mut e = Editor::new(w, cx);
                            e.settings = Default::default();
                            e.welcome = false;
                            e
                        })
                    },
                );
                app.spawn(async move |app| {
                    let handle = initialized.await?;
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
                    anyhow::bail!("hidden window was not laid out");
                })
            },
            move |app, handle| {
                let window = AnyWindowHandle::from(handle);
                let draw = |app: &mut gpui::App| -> Result<Vec<(Target, Bounds<Pixels>)>> {
                    PAINTED.set(Some(Vec::new()));
                    let drawn = window.update(app, |_, w, app| w.draw(app).clear(app));
                    let painted = PAINTED.take().context("paint trace session")?;
                    drawn?;
                    Ok(painted)
                };
                let at = |app: &mut gpui::App, [x, y]: [f32; 2]| {
                    handle.update(app, |e, _, _| {
                        e.canvas_state.origin.get()
                            + point(px(x * e.zoom + e.pan[0]), px(y * e.zoom + e.pan[1]))
                    })
                };
                let frame = |app: &mut gpui::App, i| -> Result<(bool, FramePaint)> {
                    draw(app)?
                        .into_iter()
                        .find_map(|(target, _)| match target {
                            Target::Frame(j, active, paint) if i == j => Some((active, paint)),
                            _ => None,
                        })
                        .context("frame was not painted")
                };
                let mouse = |app: &mut gpui::App, position, clicks| -> Result<()> {
                    window.update(app, |_, w, app| {
                        let m = Modifiers::default();
                        let button = MouseButton::Left;
                        w.dispatch_event(
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position,
                                modifiers: m,
                                pressed_button: None,
                            }),
                            app,
                        );
                        if clicks > 0 {
                            w.dispatch_event(
                                PlatformInput::MouseDown(MouseDownEvent {
                                    button,
                                    position,
                                    modifiers: m,
                                    click_count: clicks,
                                    first_mouse: false,
                                }),
                                app,
                            );
                            w.dispatch_event(
                                PlatformInput::MouseUp(MouseUpEvent {
                                    button,
                                    position,
                                    modifiers: m,
                                    click_count: clicks,
                                }),
                                app,
                            );
                        }
                    })?;
                    Ok(())
                };
                let control = |app: &mut gpui::App, target| -> Result<()> {
                    let bounds = draw(app)?
                        .into_iter()
                        .find_map(|(t, b)| if t == target { Some(b) } else { None })
                        .with_context(|| format!("control was not painted: {target:?}"))?;
                    mouse(app, bounds.center(), 1)
                };
                let open = |app: &mut gpui::App| -> Result<()> {
                    draw(app)?;
                    let title = at(app, [115., 92.])?;
                    mouse(app, title, 2)
                };
                let key = |app: &mut gpui::App, key: &'static str| -> Result<()> {
                    draw(app)?;
                    let key = Keystroke::parse(key)?;
                    window.update(app, |_, w, app| w.dispatch_keystroke(key, app))?;
                    Ok(())
                };
                let same = |app: &mut gpui::App, colors: [u32; 6]| -> Result<()> {
                    handle.update(app, |e, _, _| -> Result<()> {
                        let current = e.session.graph();
                        ensure!(current.frames.iter().map(|f| f.color).eq(colors));
                        ensure!(
                            current.nodes == graph.nodes
                                && current.links == graph.links
                                && current.routes == graph.routes
                        );
                        Ok(())
                    })?
                };
                handle.update(app, |e, _, cx| {
                    e.set_graph(graph.clone());
                    e.session.standalone = Some(path.clone());
                    e.zoom = 1.;
                    e.pan = [15., 12.];
                    cx.notify();
                })?;
                draw(app)?;
                for (i, hue) in COLORS.into_iter().enumerate() {
                    assert_eq!(frame(app, i)?, (false, frame_paint(hue, false, 1.)));
                }
                open(app)?;
                for (i, hue) in COLORS.into_iter().enumerate() {
                    control(app, Target::Swatch(i))?;
                    assert_eq!(frame(app, 0)?, (true, frame_paint(hue, true, 1.)));
                    same(app, COLORS)?;
                    assert!(!handle.read(app)?.session.history().can_undo());
                }
                control(app, Target::Cancel)?;
                assert_eq!(frame(app, 0)?, (true, frame_paint(COLORS[0], true, 1.)));
                open(app)?;
                control(app, Target::Swatch(2))?;
                key(app, "escape")?;
                assert_eq!(frame(app, 0)?, (true, frame_paint(COLORS[0], true, 1.)));
                assert!(handle.read(app)?.canvas_state.comments.edit.is_none());

                open(app)?;
                control(app, Target::Swatch(4))?;
                control(app, Target::Apply)?;
                let mut saved = COLORS;
                saved[0] = COLORS[4];
                same(app, saved)?;
                assert_eq!(handle.read(app)?.session.history().undo_len(), 1);
                assert_eq!(frame(app, 0)?, (true, frame_paint(saved[0], true, 1.)));
                key(app, "ctrl-z")?;
                same(app, COLORS)?;
                key(app, "ctrl-y")?;
                same(app, saved)?;
                key(app, "ctrl-s")?;
                handle.update(app, |e, _, cx| -> Result<()> {
                    let loaded = crate::project::open_using(
                        e.services.documents,
                        &path,
                        &e.session.plugins,
                    )?;
                    ensure!(&loaded == e.session.graph(), "saved tint did not reopen");
                    e.set_graph(loaded);
                    e.zoom = 1.;
                    e.pan = [15., 12.];
                    cx.notify();
                    Ok(())
                })??;
                same(app, saved)?;
                for zoom in [1., 0.65] {
                    handle.update(app, |e, _, cx| {
                        e.zoom = zoom;
                        e.select_frame(0);
                        cx.notify();
                    })?;
                    draw(app)?;
                    let bend_pos = at(app, bend)?;
                    mouse(app, bend_pos, 0)?;
                    assert_eq!(handle.read(app)?.canvas_state.hovered_wire, Some(wire));
                    let dim = crate::gpui_editor::canvas::WireFocus::DIM;
                    assert_eq!(frame(app, 0)?, (true, frame_paint(saved[0], true, dim)));
                    assert_eq!(frame(app, 1)?, (false, frame_paint(saved[1], false, dim)));
                    let blank = at(app, [315., 32.])?;
                    mouse(app, blank, 0)?;
                    assert_eq!(frame(app, 0)?, (true, frame_paint(saved[0], true, 1.)));
                }
                println!(
                    "Six swatches and preview via real clicks; Cancel/Esc, Apply, one Undo/Redo, Save/reopen, same links and wire hover at 100%/65%"
                );
                Ok(())
            },
        )
    }
}
