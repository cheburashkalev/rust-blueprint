use super::*;

#[test]
fn overview_press_clamps_pointer_and_defers_click_until_release() {
    let map = gpui::Bounds::new(point(px(13.), px(26.)), gpui::size(px(220.), px(82.)));
    let projection = OverviewProjection {
        world: [-200., 0.],
        offset: [10., 10.],
        scale: 0.25,
    };
    let down = point(px(47.), px(60.));
    let drag = OverviewPress {
        map,
        projection,
        origin: Point::default(),
        down,
        viewport: [810., 540.],
        zoom: 1.,
        pan: [0.; 2],
        grab_offset: Some([12., -8.]),
        moved: false,
    };
    let click = down + point(px(2.), px(1.));
    let mut press = drag;
    assert_eq!(press.target(click, false), None);
    assert_eq!(
        press.target(click, true),
        Some(projection.unmap([36., 35.]))
    );
    let mut press = drag;
    assert_eq!(
        press.target(down + point(px(8.), px(5.)), false),
        Some(projection.unmap([54., 31.]))
    );
    assert_eq!(
        press.target(down, false),
        Some(projection.unmap([46., 26.]))
    );
    assert_eq!(
        press.target(point(px(-160.), px(190.)), true),
        Some(projection.unmap([12., 74.]))
    );
}

#[cfg(windows)]
pub(super) use native::record;

#[cfg(windows)]
mod native {
    use super::*;
    use crate::gpui_editor::{Settings, input, run_window_test, shortcuts};
    use anyhow::{Context as _, Result, ensure};
    use gpui::{
        AnyWindowHandle, Bounds, Keystroke, Modifiers, MouseDownEvent, MouseMoveEvent,
        MouseUpEvent, PlatformInput, WindowOptions,
    };

    #[derive(Clone, Copy)]
    struct Overview {
        bounds: Bounds<Pixels>,
        lo: [f32; 2],
        hi: [f32; 2],
        projection: OverviewProjection,
    }

    thread_local! {
        static DRAWN: Cell<Option<Overview>> = const { Cell::new(None) };
    }

    pub(in super::super) fn record(
        bounds: Bounds<Pixels>,
        lo: [f32; 2],
        hi: [f32; 2],
        projection: OverviewProjection,
    ) {
        DRAWN.set(Some(Overview {
            bounds,
            lo,
            hi,
            projection,
        }));
    }

    fn close(actual: [f32; 2], want: [f32; 2]) -> Result<()> {
        ensure!(
            actual
                .into_iter()
                .zip(want)
                .all(|(a, b)| (a - b).abs() < 0.08),
            "camera {actual:?}, expected {want:?}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "native GPUI pointer dispatch in a hidden, non-activating Windows window"]
    fn native_overview_click_drag_capture_zoom_focus_and_panel_layout() -> Result<()> {
        let mut graph = crate::graph::Graph::empty();
        graph.nodes.get_mut(&NodeId(0)).context("Start")?.position = [-1600., -600.];
        let chosen = graph.add(Kind::Integer, [-75., -43.])?;
        graph.add(Kind::Print, [1660., 655.])?;
        let mut small = crate::graph::Graph::empty();
        small.nodes.get_mut(&NodeId(0)).context("Start")?.position = [-140., 2.];
        let mut empty = small.clone();
        empty.nodes.clear();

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
                    anyhow::bail!("no viewport in hidden test window")
                })
            },
            move |app, handle| {
                let w = AnyWindowHandle::from(handle);
                let draw = |app: &mut gpui::App| -> Result<Option<Overview>> {
                    DRAWN.set(None);
                    w.update(app, |_, window, app| window.draw(app).clear(app))?;
                    Ok(DRAWN.take())
                };
                let map = |app: &mut gpui::App| -> Result<Overview> {
                    draw(app)?.context("graph overview was not painted")
                };
                let center = |app: &mut gpui::App| {
                    handle.update(app, |e, _, _| {
                        let [width, height] = e.canvas_state.extent.get();
                        [
                            (width * 0.5 - e.pan[0]) / e.zoom,
                            (height * 0.5 - e.pan[1]) / e.zoom,
                        ]
                    })
                };
                let frame = |app: &mut gpui::App, zoom, world: [f32; 2]| -> Result<()> {
                    draw(app)?;
                    draw(app)?;
                    handle.update(app, |e, _, cx| {
                        e.zoom = zoom;
                        let [width, height] = e.canvas_state.extent.get();
                        e.pan = [
                            width * 0.5 - world[0] * zoom,
                            height * 0.5 - world[1] * zoom,
                        ];
                        cx.notify();
                    })?;
                    Ok(())
                };
                let motion = |app: &mut gpui::App, position, pressed: bool| -> Result<()> {
                    w.update(app, |_, window, app| {
                        window.dispatch_event(
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position,
                                modifiers: Modifiers::default(),
                                pressed_button: pressed.then_some(MouseButton::Left),
                            }),
                            app,
                        );
                    })?;
                    Ok(())
                };
                let button = |app: &mut gpui::App, position, press| -> Result<()> {
                    w.update(app, |_, window, app| {
                        let button = MouseButton::Left;
                        let modifiers = Modifiers::default();
                        let event = if press {
                            PlatformInput::MouseDown(MouseDownEvent {
                                button,
                                position,
                                modifiers,
                                click_count: 1,
                                first_mouse: false,
                            })
                        } else {
                            PlatformInput::MouseUp(MouseUpEvent {
                                button,
                                position,
                                modifiers,
                                click_count: 1,
                            })
                        };
                        window.dispatch_event(event, app);
                    })?;
                    Ok(())
                };
                let esc = |app: &mut gpui::App| -> Result<()> {
                    draw(app)?;
                    let esc = Keystroke::parse("escape")?;
                    w.update(app, |_, window, app| window.dispatch_keystroke(esc, app))?;
                    Ok(())
                };
                let place = |map: Overview, x, y| map.bounds.origin + point(px(x), px(y));
                let clean = |app: &mut gpui::App| -> Result<()> {
                    handle.update(app, |e, _, _| -> Result<()> {
                        let s = &e.canvas_state;
                        ensure!(
                            s.overview_press.is_none() && s.drag.is_none() && s.marquee.is_none()
                        );
                        ensure!(
                            s.right_press.is_none()
                                && s.comments.drag.is_none()
                                && s.point_drag.is_none()
                        );
                        ensure!(
                            e.selected == Some(chosen) && e.session.graph() == &graph,
                            "the minimap mutated the graph or selection"
                        );
                        Ok(())
                    })?
                };
                handle.update(app, |e, _, cx| {
                    e.set_graph(graph.clone());
                    e.selected = Some(chosen);
                    cx.notify();
                })?;
                for zoom in [1.15, 0.65] {
                    frame(app, zoom, [0., 0.])?;
                    let initial = map(app)?;
                    let baseline = center(app)?;
                    let off_center = [
                        (initial.lo[0] + initial.hi[0]) * 0.5 + 8.,
                        (initial.lo[1] + initial.hi[1]) * 0.5 - 4.,
                    ];
                    let press = place(initial, off_center[0], off_center[1]);
                    motion(app, press, false)?;
                    button(app, press, true)?;
                    ensure!(
                        handle
                            .read(app)?
                            .canvas_state
                            .overview_press
                            .context("did not grab the map")?
                            .grab_offset
                            .is_some()
                    );
                    close(center(app)?, baseline)?;
                    motion(app, press + point(px(1.), px(1.)), true)?;
                    close(center(app)?, baseline)?;
                    let scale = initial.projection.scale;
                    let drag_to = press + point(px(17.), px(-8.));
                    motion(app, drag_to, true)?;
                    close(
                        center(app)?,
                        [baseline[0] + 17. / scale, baseline[1] - 8. / scale],
                    )?;
                    let moved = map(app)?;
                    ensure!(
                        (moved.lo[0] - initial.lo[0] - 17.).abs() < 0.05,
                        "visible viewport rectangle did not move"
                    );
                    let outside = place(initial, 500., -300.);
                    motion(app, outside, true)?;
                    let [clamped_x, clamped_y] = overview_pointer(initial.bounds, outside);
                    let clamped = [
                        baseline[0] + (clamped_x - off_center[0]) / scale,
                        baseline[1] + (clamped_y - off_center[1]) / scale,
                    ];
                    close(center(app)?, clamped)?;
                    let outside_window = place(initial, 1100., -1400.);
                    button(app, outside_window, false)?;
                    clean(app)?;
                    motion(app, drag_to, true)?;
                    close(center(app)?, clamped)?;
                    ensure!(handle.read(app)?.zoom == zoom);

                    // A solitary click inside the camera rectangle still centers there.
                    frame(app, zoom, [0., 0.])?;
                    let initial = map(app)?;
                    let click = place(initial, off_center[0], off_center[1]);
                    button(app, click, true)?;
                    button(app, click, false)?;
                    close(center(app)?, initial.projection.unmap(off_center))?;
                    clean(app)?;
                }

                frame(app, 1., [0., 0.])?;
                let overview = map(app)?;
                let before_esc = center(app)?;
                let outside_box = place(overview, 15., 10.);
                button(app, outside_box, true)?;
                ensure!(
                    handle
                        .read(app)?
                        .canvas_state
                        .overview_press
                        .context("empty minimap area was not clickable")?
                        .grab_offset
                        .is_none()
                );
                motion(app, place(overview, 38., 20.), true)?;
                close(center(app)?, overview.projection.unmap([38., 20.]))?;
                esc(app)?;
                close(center(app)?, before_esc)?;
                button(app, outside_box, false)?;
                clean(app)?;

                // Lose native canvas focus without showing or activating a window.
                let overview = map(app)?;
                let center_point = place(
                    overview,
                    (overview.lo[0] + overview.hi[0]) / 2.,
                    (overview.lo[1] + overview.hi[1]) / 2.,
                );
                button(app, center_point, true)?;
                motion(app, center_point + point(px(12.), px(5.)), true)?;
                let before_blur = center(app)?;
                let other = app.focus_handle();
                w.update(app, |_, window, app| window.focus(&other, app))?;
                draw(app)?;
                motion(app, center_point + point(px(32.), px(15.)), true)?;
                clean(app)?;
                close(center(app)?, before_blur)?;

                // Test the new map placement with the right dock collapsed.
                handle.update(app, |e, _, cx| {
                    e.settings.right = false;
                    cx.notify();
                })?;
                let collapsed = map(app)?;
                ensure!(collapsed.bounds.origin.x > overview.bounds.origin.x);
                let click = place(collapsed, 28., 37.);
                button(app, click, true)?;
                button(app, click, false)?;
                close(center(app)?, collapsed.projection.unmap([28., 37.]))?;
                clean(app)?;
                let nav_zoom = handle.update(app, |e, _, _| {
                    let [width, height] = e.canvas_state.extent.get();
                    (
                        e.zoom,
                        e.canvas_state.origin.get() + point(px(width - 39.), px(height - 32.)),
                    )
                })?;
                motion(app, nav_zoom.1, false)?;
                button(app, nav_zoom.1, true)?;
                button(app, nav_zoom.1, false)?;
                ensure!(
                    handle.read(app)?.zoom > nav_zoom.0,
                    "zoom button no longer receives clicks"
                );

                handle.update(app, |e, _, cx| {
                    e.set_graph(small.clone());
                    cx.notify();
                })?;
                draw(app)?;
                let tiny = map(app)?;
                let tiny_start = center(app)?;
                let click = place(tiny, 110., 41.);
                button(app, click, true)?;
                motion(app, click + point(px(15.), px(9.)), true)?;
                button(app, click + point(px(15.), px(9.)), false)?;
                let tiny_end = center(app)?;
                ensure!(tiny_end.iter().all(|p| p.is_finite()) && tiny_end != tiny_start);
                ensure!(handle.read(app)?.session.graph() == &small);
                handle.update(app, |e, _, cx| {
                    e.set_graph(empty.clone());
                    cx.notify();
                })?;
                draw(app)?;
                ensure!(
                    draw(app)?.is_none(),
                    "empty graph displayed a draggable overview"
                );
                ensure!(handle.read(app)?.canvas_state.overview_press.is_none());
                println!(
                    "Overview: click, grab threshold, projection at 115%/65%, out-of-window clamp and release, Esc, blur, dock, zoom, tiny/empty, stable graph"
                );
                Ok(())
            },
        )
    }
}
