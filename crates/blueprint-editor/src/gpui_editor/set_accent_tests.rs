//! Render the real SET card and observe the background of its header.
use super::*;
use crate::gpui_editor::{
    Settings, input, pin_display::PinViews, pin_palette, run_window_test, shortcuts,
};
use crate::graph::{Graph, LocalBinding, RustSyntax};
use anyhow::{Result, ensure};
use gpui::{AnyWindowHandle, WindowOptions};
use std::{cell::RefCell, collections::BTreeMap};

thread_local! {
    static HEADERS: RefCell<Option<Vec<(NodeId, gpui::Background)>>> = const { RefCell::new(None) };
}

pub(super) fn observe(id: NodeId, background: gpui::Background) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, (), _, _| {
            HEADERS.with_borrow_mut(|samples| {
                if let Some(samples) = samples {
                    samples.push((id, background));
                }
            })
        },
    )
    .absolute()
    .size(px(1.))
}

fn declaration(name: String, ty: &str, at: [f32; 2]) -> Node {
    let mut node = Node::new(Kind::RustLet);
    node.position = at;
    node.local_binding = Some(LocalBinding::Named {
        name,
        rust_type: ty.into(),
        mutable: true,
        by_ref: false,
    });
    node
}

fn assignment(name: String, ty: Option<&str>, at: [f32; 2]) -> Node {
    let mut node = Node::new(Kind::VariableSet);
    node.position = at;
    node.syntax = Some(RustSyntax {
        title: format!("Set · {name}"),
        inputs: vec!["Value".into()],
        input_types: Vec::new(),
        fragments: vec![format!("{name} = "), ";".into()],
        variadic: None,
        rust_type: ty.map(str::to_owned),
    });
    node
}

#[test]
fn set_header_uses_a_muted_palette_and_neutral_fallback() {
    use blueprint_application::pin_types::INTEGER_PRIMITIVES;
    let color = |ty| pin_palette::tone(ty, Default::default());
    let colors = [
        "bool",
        "i32",
        "f64",
        "::std::string::String",
        "char",
        "&str",
    ]
    .map(|ty| variable_set_header(color(ty)));
    for (i, a) in colors.iter().enumerate() {
        assert!(!colors[..i].contains(a));
        assert_ne!(*a, variable_set_header(None));
    }
    for ty in INTEGER_PRIMITIVES {
        assert_eq!(
            variable_set_header(color(ty)),
            variable_set_header(color("i32")),
            "{ty}"
        );
    }
    for ty in ["my::String", "Option<bool>", "T", "_"] {
        assert_eq!(
            variable_set_header(color(ty)),
            gpui::solid_background(rgb(theme::HOVER))
        );
    }
}

#[test]
#[ignore = "real SET paint and mouse events in a hidden Windows GPUI fixture"]
fn set_header_matches_actual_pin_types_on_wired_unwired_and_selected_cards() -> Result<()> {
    use pin_palette::{BOOLEAN, CHAR, FLOAT, INTEGER, STR, STRING};
    let mut graph = Graph::empty();
    graph.nodes.get_mut(&NodeId(0)).unwrap().position = [20., -620.];
    let types = [
        ("bool", Some(BOOLEAN)),
        ("i32", Some(INTEGER)),
        ("i64", Some(INTEGER)),
        ("u8", Some(INTEGER)),
        ("usize", Some(INTEGER)),
        ("::std::string::String", Some(STRING)),
        ("char", Some(CHAR)),
        ("&'static str", Some(STR)),
        ("f64", Some(FLOAT)),
        ("::std::vec::Vec<i64>", Some(INTEGER)),
        ("app::String", None),
        ("_", None),
    ];
    let mut cases = Vec::new();
    let position = |index: usize| {
        [
            24. + (index % 4) as f32 * 232.,
            30. + (index / 4) as f32 * 94.,
        ]
    };
    for (i, (ty, family)) in types.into_iter().enumerate() {
        let name = format!("variable_{i}");
        let decl = graph.place(
            declaration(name.clone(), ty, position(i * 2)),
            position(i * 2),
        )?;
        let set = graph.place(
            assignment(name, Some(ty), position(i * 2 + 1)),
            position(i * 2 + 1),
        )?;
        cases.extend([(decl, family), (set, family)]);
    }
    let literal = graph.add(Kind::Boolean, position(24))?;
    let inferred = graph.place(
        assignment("inferred".into(), None, position(25)),
        position(25),
    )?;
    let input = Pin {
        node: inferred,
        slot: 1,
    };
    let wire = Link {
        from: Pin {
            node: literal,
            slot: 0,
        },
        to: input,
    };
    graph.connect(wire)?;
    cases.push((inferred, Some(BOOLEAN)));
    let mut field = assignment("field".into(), Some("bool"), position(26));
    field.struct_type = "Record".into();
    let field = graph.place(field, position(26))?;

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
                anyhow::bail!("hidden fixture did not get expected viewport")
            })
        },
        move |app, handle| {
            let window = AnyWindowHandle::from(handle);
            handle.update(app, |e, _, cx| {
                e.set_graph(graph.clone());
                e.pan = [5., 10.];
                cx.notify();
            })?;
            let draw = |app: &mut gpui::App| -> Result<BTreeMap<NodeId, gpui::Background>> {
                HEADERS.set(Some(Vec::new()));
                let rendered = window.update(app, |_, w, app| w.draw(app).clear(app));
                let received = HEADERS.take().unwrap();
                rendered?;
                Ok(received.into_iter().collect())
            };
            for zoom in [1., 0.65] {
                handle.update(app, |e, _, cx| {
                    e.zoom = zoom;
                    e.selected = None;
                    cx.notify();
                })?;
                let unselected = draw(app)?;
                ensure!(
                    !unselected.contains_key(&field),
                    "field Set used variable-only skin"
                );
                handle.update(app, |e, _, _| -> Result<()> {
                    let types = e.graph_pin_types();
                    let views = PinViews::new(e, &types);
                    for &(id, family) in &cases {
                        let view = views.get(Pin { node: id, slot: 1 }, false).unwrap();
                        assert_eq!(
                            view.tone.map(|tone| tone.rgb),
                            family,
                            "SET {id:?} {}",
                            view.type_text()
                        );
                        assert_eq!(
                            unselected.get(&id),
                            Some(&variable_set_header(view.tone)),
                            "{id:?}"
                        );
                    }
                    Ok(())
                })??;
                // Click the actual bool SET title, then repeat for the wired inferred SET.
                for id in [cases[1].0, inferred] {
                    use gpui::{Modifiers, MouseDownEvent, MouseUpEvent, PlatformInput};
                    let at = handle.update(app, |e, _, _| {
                        let [x, y] = e.session.graph().nodes[&id].position;
                        e.canvas_state.origin.get()
                            + point(
                                px(e.pan[0] + (x + 100.) * zoom),
                                px(e.pan[1] + (y + 12.) * zoom),
                            )
                    })?;
                    window.update(app, |_, w, app| {
                        w.dispatch_event(
                            PlatformInput::MouseDown(MouseDownEvent {
                                button: MouseButton::Left,
                                position: at,
                                modifiers: Modifiers::default(),
                                click_count: 1,
                                first_mouse: false,
                            }),
                            app,
                        );
                        w.dispatch_event(
                            PlatformInput::MouseUp(MouseUpEvent {
                                button: MouseButton::Left,
                                position: at,
                                modifiers: Modifiers::default(),
                                click_count: 1,
                            }),
                            app,
                        );
                    })?;
                    assert_eq!(handle.read(app)?.selected, Some(id));
                    assert_eq!(
                        draw(app)?,
                        unselected,
                        "selection changed SET header colors"
                    );
                }
            }
            handle.update(app, |e, _, cx| {
                e.disconnect_wire(wire);
                e.selected = Some(inferred);
                cx.notify();
            })?;
            assert!(!handle.read(app)?.session.graph().links.contains(&wire));
            assert_eq!(draw(app)?.get(&inferred), Some(&variable_set_header(None)));
            handle.update(app, |e, _, cx| {
                e.history(false);
                cx.notify();
            })?;
            assert!(handle.read(app)?.session.graph().links.contains(&wire));
            assert_eq!(
                draw(app)?.get(&inferred),
                Some(&variable_set_header(pin_palette::tone(
                    "bool",
                    Default::default()
                ),))
            );
            println!(
                "SET: 24 typed/unknown declarations and assignments; wired inference, disconnect and actual selection at 100%/65%"
            );
            Ok(())
        },
    )
}
