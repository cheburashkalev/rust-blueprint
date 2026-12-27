use super::*;

#[path = "function_boundary_tests.rs"]
mod function_boundary;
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

fn poll_node() -> Node {
    Node::call(RustFunction {
        path: "crossterm::event::poll".into(),
        parameters: vec![Parameter {
            name: "timeout".into(),
            rust_type: "::std::time::Duration".into(),
            value: "::std::time::Duration::from_millis(300)".into(),
        }],
        returns: "::std::io::Result<bool>".into(),
        method: false,
        docs: Default::default(),
    })
}

fn is_down_node() -> Node {
    Node::call(RustFunction {
        path: "crossterm::event::KeyCode::is_down".into(),
        parameters: vec![Parameter {
            name: "self".into(),
            rust_type: "&crossterm::event::KeyCode".into(),
            value: String::new(),
        }],
        returns: "bool".into(),
        method: true,
        docs: Default::default(),
    })
}

#[cfg(windows)]
thread_local! {
    static SWITCH_CALL_CONTROL: Cell<Option<gpui::Bounds<Pixels>>> = const { Cell::new(None) };
}

#[cfg(windows)]
pub(super) fn observe_switch_call_control() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |bounds, (), _, _| SWITCH_CALL_CONTROL.set(Some(bounds)),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[test]
fn function_color_follows_effective_exec_pins() -> Result<()> {
    use style::CardFlow::{DataOnly, Exec};
    let mut graph = Graph::empty();
    let call = graph.place(function("i64::max", &[("x", "5"), ("y", "3")]), [-36., 123.])?;
    let exec = &graph.nodes[&call];
    let exec_face = style::face_colors(exec);
    assert!(style::shows_function_marker(exec));
    assert_eq!(style::card_flow(exec), Exec);
    assert_eq!(style::pin_at(exec, pin_offset(exec, 0, false)), Some((false, 0)));
    assert_eq!(style::pin_at(exec, pin_offset(exec, 0, true)), Some((true, 0)));
    graph.switch_call_mode(call)?;
    let pure = &graph.nodes[&call];
    let pure_face = style::face_colors(pure);
    assert_eq!(style::card_flow(pure), DataOnly);
    assert!(style::shows_function_marker(pure));
    assert_eq!(style::face_colors(&poll_node()), exec_face);
    assert_eq!(exec_face.top, 0x2d5277);
    assert_eq!(pure_face.top, 0x305c40);
    assert_eq!(pure_face.body, style::BODY);
    assert_eq!(pure_face.body, exec_face.body);
    let ordinary = Node::new(Kind::Print);
    assert!(!style::shows_function_marker(&ordinary));
    assert_eq!(style::face_colors(&ordinary).top, 0x3e4855);
    let operator = Node::new(Kind::Add);
    assert!(!style::shows_function_marker(&operator));
    assert_eq!(style::face_colors(&operator).top, 0x353f36);
    assert_eq!(pure.position, [-36., 123.]);
    assert_eq!(style::pin_at(pure, pin_offset(pure, 1, false)), Some((false, 1)));
    assert_eq!(style::pin_at(pure, pin_offset(pure, 0, true)), Some((true, 0)));
    graph.switch_call_mode(call)?;
    assert_eq!(style::face_colors(&graph.nodes[&call]), exec_face);
    let method = graph.place(is_down_node(), [50., 200.])?;
    graph.switch_call_mode(method)?;
    assert_eq!(style::face_colors(&graph.nodes[&method]), pure_face);
    assert_eq!(style::card_flow(&graph.nodes[&method]), DataOnly);
    assert!(style::shows_function_marker(&graph.nodes[&method]));
    assert_eq!(graph.nodes[&method].call_switch_label(), Some("Run on Exec"));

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
    let poll = graph.place(poll_node(), [19., 303.])?;
    let is_down = graph.place(is_down_node(), [544., 495.])?;
    graph.switch_call_mode(is_down)?;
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
            let mouse_click = |cx: &mut gpui::App, at, button| -> Result<()> {
                window.update(cx, |_, w, cx| {
                    let modifiers = Modifiers::default();
                    w.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent {
                        position: at, pressed_button: None, modifiers,
                    }), cx);
                    w.dispatch_event(PlatformInput::MouseDown(MouseDownEvent {
                        button, position: at, modifiers, click_count: 1, first_mouse: false,
                    }), cx);
                    w.dispatch_event(PlatformInput::MouseUp(MouseUpEvent {
                        button, position: at, modifiers, click_count: 1,
                    }), cx);
                })?;
                Ok(())
            };
            let click = |cx: &mut gpui::App, at| mouse_click(cx, at, MouseButton::Left);
            let key = |cx: &mut gpui::App, shortcut| -> Result<()> {
                let key = Keystroke::parse(shortcut)?;
                render(cx)?;
                window.update(cx, |_, w, cx| w.dispatch_keystroke(key, cx))?;
                Ok(())
            };
            let position = |cx: &mut gpui::App, [x, y]: [f32; 2]| -> Result<_> {
                render(cx)?;
                handle.update(cx, |e, _, _| e.canvas_state.origin.get()
                    + point(px(x * e.zoom + e.pan[0]), px(y * e.zoom + e.pan[1])))
            };

            handle.update(cx, |e, _, cx| {
                e.set_graph(graph.clone());
                e.session.standalone = Some(path.clone());
                cx.notify();
            })?;
            let source = handle.update(cx, |e, _, _| e.session.live_source())??;
            for (zoom, pan) in [(1., [42., 23.]), (0.65, [69., 59.])] {
                handle.update(cx, |e, _, cx| { e.zoom = zoom; e.pan = pan; cx.notify(); })?;
                let [poll_x, poll_y] = graph.nodes[&poll].position;
                let poll_title = position(cx, [poll_x + 40., poll_y + 14.])?;
                click(cx, poll_title)?;
                anyhow::ensure!(handle.read(cx)?.selected == Some(poll), "ƒ poll was not selected");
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
                    anyhow::ensure!(e.session.graph() == &graph && e.session.live_source()? == source, "painting or selection changed the graph");
                    Ok(())
                })??;
            }
            handle.update(cx, |e, _, cx| { e.zoom = 1.; e.pan = [42., 23.]; cx.notify(); })?;
            let method_title = {
                let [x, y] = graph.nodes[&is_down].position;
                [x + 40., y + 14.]
            };
            for (expected_mode, expected_top) in [
                (Kind::RustCallExec, 0x2d5277),
                (Kind::RustFunctionResult, 0x305c40),
            ] {
                let title = position(cx, method_title)?;
                mouse_click(cx, title, MouseButton::Right)?;
                SWITCH_CALL_CONTROL.set(None);
                render(cx)?;
                let control = SWITCH_CALL_CONTROL.take().context("visible context-menu call mode action")?;
                click(cx, control.center())?;
                render(cx)?;
                handle.update(cx, |e, _, _| -> Result<()> {
                    let node = &e.session.graph().nodes[&is_down];
                    anyhow::ensure!(node.kind == expected_mode && style::face_colors(node).top == expected_top);
                    anyhow::ensure!(node.function == graph.nodes[&is_down].function && node.position == graph.nodes[&is_down].position);
                    Ok(())
                })??;
            }
            anyhow::ensure!(handle.read(cx)?.session.graph() == &graph, "round-trip mode switch changed the fixture");
            println!("Native is_down context menu: Each use → Run on Exec → Each use; same node and function");

            render(cx)?;
            let previous_selection = handle.update(cx, |e, _, _| e.selected)?;
            let map_click = handle.update(cx, |e, _, _| {
                let [width, height] = e.canvas_state.extent.get();
                anyhow::ensure!(width >= 640. && height >= 420., "overview fixture viewport too small");
                let inner = [
                    super::OVERVIEW_W - 2. * super::OVERVIEW_PAD,
                    super::OVERVIEW_H - super::OVERVIEW_TITLE - super::OVERVIEW_PAD,
                ];
                let nodes: Vec<_> = graph.nodes.iter()
                    .map(|(&id, node)| (id, node.position, node_size(node))).collect();
                let map = super::OverviewProjection::new(&nodes, inner).context("graph overview")?;
                let [x, y] = map.map(graph.nodes[&exec].position);
                Ok::<_, anyhow::Error>(e.canvas_state.origin.get() + point(
                    px(width - super::OVERVIEW_RIGHT - super::OVERVIEW_W + super::OVERVIEW_PAD + x),
                    px(height - super::OVERVIEW_BOTTOM - super::OVERVIEW_H + super::OVERVIEW_TITLE + y),
                ))
            })??;
            click(cx, map_click)?;
            handle.update(cx, |e, _, _| -> Result<()> {
                let [width, height] = e.canvas_state.extent.get();
                let center = e.canvas_position(e.canvas_state.origin.get() + point(px(width * 0.5), px(height * 0.5)));
                let want = graph.nodes[&exec].position;
                anyhow::ensure!((center[0] - want[0]).abs() < 8. && (center[1] - want[1]).abs() < 8.,
                    "overview click centered at {center:?}, expected {want:?}");
                anyhow::ensure!(e.session.graph() == &graph && e.selected == previous_selection,
                    "overview navigation unexpectedly edited or cleared selection");
                Ok(())
            })??;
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
