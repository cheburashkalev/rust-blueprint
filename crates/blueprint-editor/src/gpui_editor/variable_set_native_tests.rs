use super::*;
use crate::gpui_editor::{Document, Settings, checks, input, run_window_test, shortcuts};
use crate::gpui_editor::canvas::{node_size, pin_offset, style, wire_geometry};
use crate::graph::{NodeId, Signal};
use gpui::{AnyWindowHandle, WindowOptions};
use std::{path::PathBuf, time::{Duration, Instant}};

fn native_set_cargo(e: &mut Editor, cx: &mut Context<Editor>, output: &str) -> Result<()> {
    for check in [true, false] {
        e.execute(check,cx);
        ensure!(e.session.job.is_some(),"Cargo did not start: {}",e.status);
        let deadline=Instant::now()+Duration::from_secs(90);
        while e.session.job.is_some() {
            e.poll_jobs(cx);
            ensure!(Instant::now()<deadline,"Cargo timed out");
            std::thread::sleep(Duration::from_millis(9));
        }
        if check {
            assert_eq!(e.session.checks.cargo,checks::Phase::Passed);
        } else {
            assert!(e.console.contains(output) && e.console.contains("exit code: 0"),"{}",e.console);
        }
    }
    Ok(())
}

#[test]
#[ignore = "hidden Windows GPUI proof of Set operations on BLUEPRINT_VARIABLE_SET_PROJECT"]
fn native_compact_variable_set_wires_inline_fields_and_save_roundtrip() -> Result<()> {
    let root=PathBuf::from(std::env::var_os("BLUEPRINT_VARIABLE_SET_PROJECT").context("scratch root")?).canonicalize()?;
    let manifest=root.join("Cargo.toml");
    let source=root.join("src").join("main.rs");
    let original=std::fs::read(&source)?;
    let text="plain \"quoted\" \\ value";
    run_window_test(
        |cx| {
            input::init(cx);
            shortcuts::bind(cx);
            cx.open_window(WindowOptions {
                show: false,
                focus: false,
                window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                    point(px(0.), px(0.)), gpui::size(px(1280.), px(800.)),
                ))),
                ..Default::default()
            }, |w,cx| {
                cx.new(|cx| {
                    let mut e=Editor::new(w,cx);
                    e.settings=Settings::default();
                    e.welcome=false;
                    e
                })
            })
        },
        move |cx,handle| {
            let window=AnyWindowHandle::from(handle);
            let (index, caption, count, reassignment): (usize,NodeId,NodeId,NodeId) = handle.update(cx, |e, _, cx| -> Result<_> {
                let project=crate::project::CargoProject::open_blueprint(&manifest)?;
                e.session.target=project.preferred_target(&manifest);
                e.session.project=Some(project);
                let doc=Document::open_with(&blueprint_infrastructure::storage::Disk, &source)?;
                let index=doc.functions.items.iter().position(|f|f.name=="main").context("main")?;
                e.install_document(doc,Some(index))?;
                let find=|kind,name|e.session.graph().nodes.iter().find(|(_,node)|node.kind==kind
                    && style::variable_set_name(node)==Some(name)).map(|(&id,_)|id).context("variable card missing");
                let caption=find(Kind::RustLet,"caption")?;
                let count=find(Kind::RustLet,"count")?;
                let reassignment=find(Kind::VariableSet,"count")?;
                for id in [caption,count,reassignment] {
                    let node=&e.session.graph().nodes[&id];
                    let data=Pin{node:id,slot:1};
                    assert!(e.session.graph().links.iter().any(|link|link.to==data));
                    assert!(!style::inline_field_visible(1.,false,true,false));
                    assert_eq!(node.pin_count(true),1);
                    assert_eq!(node.pin(0,true).context("Exec output")?.1,Signal::Flow);
                    for (output,slot) in [(false,0),(true,0),(false,1)] {
                        assert_eq!(style::pin_at(node,pin_offset(node,slot,output)),Some((output,slot)));
                    }
                }
                e.zoom=0.65;
                let at=e.session.graph().nodes[&reassignment].position;
                e.selected=Some(reassignment);
                e.canvas_state.selection.clear();
                e.begin_drag(Some(reassignment),point(px(140.),px(100.)));
                e.update_drag(point(px(166.),px(113.)),true);
                e.finish_canvas_drag();
                let end=e.session.graph().nodes[&reassignment].position;
                assert!((end[0]-at[0]-40.).abs()<0.01 && (end[1]-at[1]-20.).abs()<0.01);
                e.arrange_canvas(crate::gpui_editor::layout::ArrangeMode::Connected);
                let position=e.session.graph().nodes[&reassignment].position;
                e.save()?;
                e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &source)?,Some(index))?;
                assert_eq!(std::fs::read(&source)?,original);
                assert_eq!(e.session.graph().nodes[&reassignment].position,position);
                native_set_cargo(e,cx,"start:2:before")?;
                Ok((index,caption,count,reassignment))
            })??;
            window.update(cx, |_,w,cx| w.draw(cx).clear(cx))?;

            handle.update(cx, |e,w,cx| -> Result<()> {
                e.zoom=1.;
                for (id,value) in [(caption,text),(count,"42")] {
                    let pin=Pin{node:id,slot:1};
                    let wired=e.session.graph().links.iter().find(|link|link.to==pin).copied().context("initial wire")?;
                    e.open_literal(pin,w,cx);
                    assert!(e.canvas_state.literal.is_none(), "connected value must not expose an inline editor");
                    e.disconnect_wire(wired);
                    assert!(style::inline_field_visible(e.zoom,false,false,false));
                    e.open_literal(pin,w,cx);
                    let edit=e.canvas_state.literal.as_ref().context("typed field")?;
                    assert_eq!(edit.pin,pin);
                    assert!(edit.inline(cx));
                    assert_eq!(edit.kind.is_text(),id==caption);
                    edit.input.update(cx, |input,cx| input.set_value(value,cx));
                    e.apply_literal(true,cx);
                    let encoded=e.session.graph().nodes[&id].default_at(1).context("typed default")?;
                    let kind=e.literal_kind(pin).context("type after editing")?;
                    assert_eq!(kind.stored_text(encoded).as_deref(),Some(value));
                }
                assert!(e.session.graph().links.iter().any(|link|link.to==(Pin{node:reassignment,slot:1})));
                e.save()?;
                e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &source)?,Some(index))?;
                assert_eq!(style::variable_set_name(&e.session.graph().nodes[&caption]),Some("caption"));
                let string=e.session.graph().nodes[&caption].default_at(1).context("saved string")?;
                assert_eq!(string_literal_value(string,true).as_deref(),Some(text));
                assert_eq!(e.session.graph().nodes[&count].default_at(1),Some("42"));
                native_set_cargo(e,cx,&format!("start:42:{text}"))?;
                Ok(())
            })??;
            for zoom in [1., 0.65] {
                let data = Pin { node: reassignment, slot: 1 };
                for (selected, hover) in [
                    (false, None),
                    (false, Some((false, Pin { node: reassignment, slot: 0 }))),
                    (true, Some((true, Pin { node: reassignment, slot: 0 }))),
                    (true, Some((false, data))),
                ] {
                    handle.update(cx, |e, _, cx| {
                        e.zoom = zoom;
                        let node = &e.session.graph().nodes[&reassignment];
                        e.pan = [70. - node.position[0] * zoom, 50. - node.position[1] * zoom];
                        e.canvas_state.selection.clear();
                        e.selected = selected.then_some(reassignment);
                        e.canvas_state.hovered_pin = hover;
                        // A hidden HWND can report a zero-sized canvas. Use a test viewport for culling.
                        e.canvas_state.extent.set([900., 550.]);
                        let radius = style::card_radius(node);
                        let [width, height] = node_size(node);
                        for (output, slot) in [(false, 0), (true, 0), (false, 1)] {
                            let at = pin_offset(node, slot, output);
                            assert_eq!(style::pin_at(node, at), Some((output, slot)));
                            let local = [at[0] - node.position[0], at[1] - node.position[1]];
                            for margin in [local[0], width-local[0], local[1], height-local[1]] {
                                assert!(margin >= radius, "socket too close to the rounded corner");
                            }
                        }
                        let at = pin_offset(node, 1, false);
                        assert_eq!(style::pin_at(node, [at[0] + 40., at[1]]), None);
                        assert!(wire_geometry(e.session.graph(), hover).wires.iter().any(|wire| wire.curve.0[3] == at));
                        cx.notify();
                    })?;
                    window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                }
            }
            Ok(())
        },
    )
}
