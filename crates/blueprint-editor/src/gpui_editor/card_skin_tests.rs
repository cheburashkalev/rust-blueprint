use super::*;
use crate::graph::{Graph, RustAction};
use crate::rust_nodes::{Parameter, RustFunction};
use anyhow::{Context as _, Result};

fn function(path: &str, args: &[(&str, &str)]) -> Node {
    Node::call(RustFunction {
        path: path.into(),
        parameters: args.iter().map(|&(name, value)| Parameter {
            name: name.into(), rust_type: "i64".into(), value: value.into(),
        }).collect(),
        returns: "i64".into(),
        method: false,
        docs: Default::default(),
    })
}

#[test]
fn node_card_skin_follows_effective_exec_pins_without_changing_anchors() -> Result<()> {
    use style::CardFlow::{DataOnly, Exec};
    let mut graph = Graph::empty();
    let call = graph.place(function("i64::max", &[("x", "5"), ("y", "3")]), [-36., 123.])?;
    let exec = &graph.nodes[&call];
    let exec_face = style::face_colors(exec);
    assert_eq!(style::card_flow(exec), Exec);
    assert_eq!(style::pin_at(exec, pin_offset(exec, 0, false)), Some((false, 0)));
    assert_eq!(style::pin_at(exec, pin_offset(exec, 0, true)), Some((true, 0)));
    graph.switch_call_mode(call)?;
    let pure = &graph.nodes[&call];
    let pure_face = style::face_colors(pure);
    assert_eq!(style::card_flow(pure), DataOnly);
    assert!(pure_face.top != exec_face.top && pure_face.body != exec_face.body);
    assert!(pure_face.top & 255 < (pure_face.top >> 16) & 255); // muted olive
    assert!(exec_face.top & 255 > (exec_face.top >> 16) & 255); // muted blue
    assert_eq!(pure.position, [-36., 123.]);
    assert_eq!(style::pin_at(pure, pin_offset(pure, 1, false)), Some((false, 1)));
    assert_eq!(style::pin_at(pure, pin_offset(pure, 0, true)), Some((true, 0)));
    graph.switch_call_mode(call)?;
    assert_eq!(style::face_colors(&graph.nodes[&call]), exec_face);

    let mut exit = Node::new(Kind::RustAction(RustAction::Break(true)));
    exit.break_terminal = true;
    assert_eq!(exit.pin_count(true), 0);
    assert_eq!(style::card_flow(&exit), Exec);
    assert_eq!(style::card_flow(&Node::new(Kind::Start)), Exec);
    assert_eq!(style::card_flow(&Node::new(Kind::Branch)), Exec);
    assert_eq!(style::card_flow(&Node::new(Kind::Add)), DataOnly);
    assert_eq!(style::card_flow(&Node::new(Kind::Integer)), DataOnly);
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "native paint and dispatch in a non-shown, non-activating GPUI window"]
fn node_card_skins_native_render_selection_inputs_and_wires() -> Result<()> {
    use super::super::{input, run_window_test, shortcuts};
    use gpui::{AnyWindowHandle, Keystroke, Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, WindowOptions};

    let temp = tempfile::tempdir()?;
    let path = temp.path().join("cards.blueprint");
    let mut graph = Graph::empty();
    let start = NodeId(0);
    graph.nodes.get_mut(&start).context("Start")?.position = [19., 54.];
    let pure = graph.place(function("i64::max", &[("x", "5"), ("y", "3")]), [246., 42.])?;
    graph.switch_call_mode(pure)?;
    let exec = graph.place(function("i64::abs", &[("value", "1")]), [544., 69.])?;
    let print = graph.add(Kind::Print, [544., 303.])?;
    let _operator = graph.add(Kind::Add, [246., 303.])?;
    for (from, out, to, input) in [(start, 0, exec, 0), (exec, 0, print, 0), (pure, 0, exec, 1), (exec, 1, print, 1)] {
        graph.connect(Link { from: Pin { node: from, slot: out }, to: Pin { node: to, slot: input } })?;
    }
    let data = Link { from: Pin { node: pure, slot: 0 }, to: Pin { node: exec, slot: 1 } };

    run_window_test(
        |cx| {
            input::init(cx);
            shortcuts::bind(cx);
            let opened = cx.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                        point(px(0.), px(0.)), gpui::size(px(1440.), px(900.)),
                    ))),
                    ..Default::default()
                },
                |w, cx| cx.new(|cx| {
                    let mut editor = Editor::new(w, cx);
                    editor.welcome = false;
                    editor.settings = Default::default();
                    editor
                }),
            );
            cx.spawn(async move |cx| {
                let handle = opened.await?;
                if std::env::var_os("REROUTE_HIDDEN_LAYOUT").is_some() {
                    for _ in 0..50 {
                        if cx.update(|app| handle.update(app, |_, w, _| w.viewport_size().width > px(600.)))? {
                            break;
                        }
                        cx.background_executor().timer(std::time::Duration::from_millis(25)).await;
                    }
                }
                Ok(handle)
            })
        },
        move |cx, handle| {
            let window = AnyWindowHandle::from(handle);
            let render = |cx: &mut gpui::App| window.update(cx, |_, w, cx| w.draw(cx).clear(cx));
            let click = |cx: &mut gpui::App, at| -> Result<()> {
                window.update(cx, |_, w, cx| {
                    let button = MouseButton::Left;
                    let modifiers = Modifiers::default();
                    w.dispatch_event(PlatformInput::MouseDown(MouseDownEvent {
                        button, position: at, modifiers, click_count: 1, first_mouse: false,
                    }), cx);
                    w.dispatch_event(PlatformInput::MouseUp(MouseUpEvent {
                        button, position: at, modifiers, click_count: 1,
                    }), cx);
                })?;
                Ok(())
            };
            let key = |cx: &mut gpui::App, shortcut| -> Result<()> {
                let key = Keystroke::parse(shortcut)?;
                render(cx)?;
                window.update(cx, |_, w, cx| w.dispatch_keystroke(key, cx))?;
                Ok(())
            };
            let position = |cx: &mut gpui::App, [x, y]: [f32; 2]| -> Result<_> {
                render(cx)?;
                Ok(handle.update(cx, |e, _, _| e.canvas_state.origin.get()
                    + point(px(x * e.zoom + e.pan[0]), px(y * e.zoom + e.pan[1])))?)
            };

            handle.update(cx, |e, _, cx| {
                e.set_graph(graph.clone());
                e.session.standalone = Some(path.clone());
                cx.notify();
            })?;
            let source = handle.update(cx, |e, _, _| e.session.live_source())??;
            for (zoom, pan) in [(1., [42., 23.]), (0.65, [69., 59.])] {
                handle.update(cx, |e, _, cx| { e.zoom = zoom; e.pan = pan; cx.notify(); })?;
                let [x, y] = graph.nodes[&exec].position;
                let at = position(cx, [x + 48., y + 14.])?;
                let extent = handle.update(cx, |e, _, _| e.canvas_state.extent.get())?;
                anyhow::ensure!(extent[0] > 700. && extent[1] > 390., "hidden canvas has no test viewport: {extent:?}");
                click(cx, at)?;
                handle.update(cx, |e, _, _| -> Result<()> {
                    anyhow::ensure!(e.selected == Some(exec), "Exec title did not receive its click");
                    let [a, b] = [
                        pin_offset(&graph.nodes[&pure], 0, true),
                        pin_offset(&graph.nodes[&exec], 1, false),
                    ];
                    let midpoint = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
                    anyhow::ensure!(e.wire_hit(None, midpoint) == Some((data, 0)), "changed data-wire hit geometry");
                    Ok(())
                })??;
                let to = pin_offset(&graph.nodes[&exec], 1, false);
                let at = position(cx, to)?;
                window.update(cx, |_, w, cx| {
                    w.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent {
                        position: at, pressed_button: None, modifiers: Modifiers::default(),
                    }), cx);
                })?;
                handle.update(cx, |e, _, _| -> Result<()> {
                    anyhow::ensure!(e.canvas_state.hovered_pin == Some((false, data.to)), "wired Exec data input hover missed");
                    Ok(())
                })??;
                let [x, y] = pin_offset(&graph.nodes[&pure], 0, false);
                let at = position(cx, [x + 55., y])?;
                click(cx, at)?;
                handle.update(cx, |e, _, _| -> Result<()> {
                    anyhow::ensure!(e.canvas_state.literal.is_some(), "disconnected pure typed field did not receive click");
                    Ok(())
                })??;
                key(cx, "escape")?;
                handle.update(cx, |e, _, _| -> Result<()> {
                    anyhow::ensure!(e.session.graph == graph && e.session.live_source()? == source, "painting or selection changed the graph");
                    Ok(())
                })??;
            }
            key(cx, "ctrl-s")?;
            handle.update(cx, |e, _, _| -> Result<()> {
                let reopened = crate::project::open_using(e.services.documents, &path, &e.session.plugins)?;
                anyhow::ensure!(reopened == graph, "save/reopen changed graph or positions");
                anyhow::ensure!(e.session.live_source()? == source, "paint changed emitted Rust");
                Ok(())
            })??;
            Ok(())
        },
    )
}
