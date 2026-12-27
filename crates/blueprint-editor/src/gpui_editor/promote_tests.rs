use super::*;

fn p(node: NodeId, slot: usize) -> Pin {
    Pin { node, slot }
}

#[test]
fn bp072_promote_both_sides_and_restore_routes() -> Result<()> {
    let mut graph = Graph::demo();
    let out = p(NodeId(3), 0);
    let input = p(NodeId(4), 1);
    let link = Link {
        from: out,
        to: input,
    };
    let points = vec![[530., 320.], [510., 295.]];
    graph.set_route(link, points.clone())?;
    let plan = Plan::build(&graph, out, true)?;
    assert_eq!((&*plan.name, &*plan.ty), ("sum", "i64"));
    assert_eq!(plan.seats, vec![p(NodeId(0), 0)]);
    let (changed, id) = plan.apply(node_size,&graph, plan.seats[0], "sum", "i64", false)?;
    assert!(changed.links.contains(&Link {
        from: out,
        to: p(id, 1)
    }));
    let read = changed
        .links
        .iter()
        .find(|l| l.to == input)
        .context("getter")?;
    assert_eq!(changed.route_points(*read), points);
    let generated = crate::compiler::generate(&changed)?;
    assert!(generated.contains("let sum: i64"), "{generated}");
    assert!(generated.matches("sum").count() >= 2, "{generated}");
    let plan = Plan::build(&graph, input, false)?;
    assert_eq!(plan.source, Some(out));
    let (changed, _) = plan.apply(node_size,&graph, plan.seats[0], "total", "i64", true)?;
    assert!(crate::compiler::generate(&changed)?.contains("let mut total: i64"));
    assert!(
        plan.apply(node_size,&graph, plan.seats[0], "return", "i64", false)
            .is_err()
    );
    assert!(
        plan.apply(node_size,&graph, plan.seats[0], "count", "bool", false)
            .is_err()
    );
    assert!(plan.apply(node_size,&graph, out, "count", "i64", false).is_err());
    assert!(graph.links.contains(&link));
    assert_eq!(graph.route_points(link), points);
    Ok(())
}

#[test]
fn bp072_shared_branch_and_unreachable_consumer() -> Result<()> {
    let mut graph = Graph::empty();
    let start = p(NodeId(0), 0);
    let branch = graph.add(Kind::Branch, [300., 0.])?;
    let a = graph.add(Kind::Print, [600., 0.])?;
    let b = graph.add(Kind::Print, [600., 200.])?;
    let value = graph.add(Kind::Integer, [40., 200.])?;
    let out = p(value, 0);
    graph
        .nodes
        .get_mut(&branch)
        .context("branch")?
        .set_default(1, Some("true".into()))?;
    graph.connect(Link {
        from: start,
        to: p(branch, 0),
    })?;
    graph.connect(Link {
        from: p(branch, 0),
        to: p(a, 0),
    })?;
    graph.connect(Link {
        from: out,
        to: p(a, 1),
    })?;
    assert_eq!(Plan::build(&graph, out, true)?.seats, vec![p(branch, 0)]);
    graph.connect(Link {
        from: out,
        to: p(b, 1),
    })?;
    assert!(Plan::build(&graph, out, true).is_err());
    graph.connect(Link {
        from: p(branch, 1),
        to: p(b, 0),
    })?;
    let plan = Plan::build(&graph, out, true)?;
    assert_eq!(plan.seats, vec![start]);
    let (shared, _) = plan.apply(node_size,&graph, start, "shared", "i64", false)?;
    let source = crate::compiler::generate(&shared)?;
    assert_eq!(source.matches("let shared").count(), 1, "{source}");
    let one = Plan::build(&graph, p(b, 1), false)?;
    let (single, _) = one.apply(node_size,&graph, p(branch, 1), "one", "i64", false)?;
    assert!(single.links.contains(&Link {
        from: out,
        to: p(a, 1)
    }));
    assert!(Plan::build(&graph, start, true).is_err());
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "uses the native Windows GPUI renderer"]
fn bp072_promote_native_undo_and_run() -> Result<()> {
    use crate::gpui_editor::{Document, Settings, input, run_window_test, shortcuts};
    use gpui::{AnyWindowHandle, Keystroke, WindowOptions};
    run_window_test(
        |cx| {
            input::init(cx);
            shortcuts::bind(cx);
            cx.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                |w, cx| {
                    cx.new(|cx| {
                        let mut e = Editor::new(w, cx);
                        e.settings = Settings::default();
                        e.welcome = false;
                        e
                    })
                },
            )
        },
        |cx, handle| {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("main.rs");
            std::fs::write(
                &path,
                "fn main() {}\nfn calculate(limit: u8) -> i64 { i64::from(limit) + 5 }\nfn report(total:i64){ println!(\"{total}\"); }\n",
            )?;
            let start = p(NodeId(0), 0);
            let (call, original) = handle.update(cx, |e, w, cx| -> Result<_> {
                let document = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
                let mut graph = document.select_graph(0)?;
                e.session.function = 0;
                e.session.document = Some(document);
                e.refresh_calls();
                let function = |name: &str| {
                    e.session.calls
                        .iter()
                        .find(|f| f.path.ends_with(name))
                        .cloned()
                        .context("test function")
                };
                let call = graph.place(Node::call(function("calculate")?), [280., 50.])?;
                let report = graph.place(Node::call(function("report")?), [560., 50.])?;
                graph
                    .nodes
                    .get_mut(&call)
                    .context("call")?
                    .set_default(1, Some("37".into()))?;
                graph.connect(Link {
                    from: start,
                    to: p(call, 0),
                })?;
                graph.connect(Link {
                    from: p(call, 0),
                    to: p(report, 0),
                })?;
                graph.connect(Link {
                    from: p(call, 1),
                    to: p(report, 1),
                })?;
                e.set_graph(graph.clone());
                e.open_pin_menu(p(call, 1), true, w.mouse_position());
                e.preview_promotion(p(call, 1), true, w, cx)?;
                let preview = e
                    .canvas_state
                    .wire_menu
                    .as_ref()
                    .and_then(|m| m.preview.as_ref())
                    .context("preview")?;
                assert_eq!(preview.plan.seats, vec![p(call, 0)]);
                assert_eq!(preview.plan.ty, "i64");
                Ok((call, graph))
            })??;
            let window = AnyWindowHandle::from(handle);
            let escape = Keystroke::parse("escape")?;
            window.update(cx, |_, w, cx| {
                w.draw(cx).clear(cx);
                w.dispatch_keystroke(escape, cx);
            })?;
            handle.update(cx, |e, w, cx| -> Result<()> {
                assert!(e.canvas_state.wire_menu.is_none());
                assert_eq!(e.session.graph(), &original);
                e.open_pin_menu(p(call, 1), false, w.mouse_position());
                e.preview_promotion(p(call, 1), false, w, cx)?;
                e.commit_promotion(start, w, cx)?;
                let input_graph = e.session.graph().clone();
                e.history(false);
                assert_eq!(e.session.graph(), &original);
                assert_eq!(e.session.graph().nodes[&call].default_at(1), Some("37"));
                e.history(true);
                assert_eq!(e.session.graph(), &input_graph);
                e.open_pin_menu(p(call, 1), true, w.mouse_position());
                e.preview_promotion(p(call, 1), true, w, cx)?;
                e.commit_promotion(p(call, 0), w, cx)?;
                let final_graph = e.session.graph().clone();
                e.history(false);
                assert_eq!(e.session.graph(), &input_graph);
                e.history(true);
                assert_eq!(e.session.graph(), &final_graph);
                let graph = e.session.graph().clone();
                e.session.document
                    .as_mut()
                    .context("document")?
                    .save_graph_with(&blueprint_infrastructure::storage::Disk, 0, &graph)?;
                let saved = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?.select_graph(0)?;
                assert_eq!(saved.links, e.session.graph().links);
                Ok(())
            })??;
            let code = std::fs::read_to_string(&path)?;
            ensure!(
                code.contains("let limit: u8") && code.contains("let calculate_result: i64"),
                "{code}"
            );
            let bin = dir.path().join("demo.exe");
            let result = std::process::Command::new("rustc")
                .args(["--edition", "2024"])
                .arg(&path)
                .arg("-o")
                .arg(&bin)
                .output()?;
            ensure!(
                result.status.success(),
                "{code}\n{}",
                String::from_utf8_lossy(&result.stderr)
            );
            let run = std::process::Command::new(bin).output()?;
            ensure!(
                run.status.success() && String::from_utf8_lossy(&run.stdout).trim() == "42",
                "{code}"
            );
            Ok(())
        },
    )
}

#[test]
fn bp072_follows_local_declarations_and_avoids_name_collisions() -> Result<()> {
    let graph = Graph::demo();
    let plan = Plan::build(&graph, p(NodeId(3), 0), true)?;
    let (changed, id) = plan.apply(node_size,&graph, plan.seats[0], "value", "i64", false)?;
    let next = Plan::build(&changed, p(NodeId(4), 1), false)?;
    assert_eq!(next.seats, vec![p(id, 0)]);
    assert_eq!(next.name, "value_1");
    assert!(
        next.apply(node_size,&changed, next.seats[0], "value", "i64", false)
            .is_err()
    );
    let (result, _) = next.apply(node_size,&changed, next.seats[0], &next.name, &next.ty, false)?;
    let source = crate::compiler::generate(&result)?;
    assert!(
        source.find("let value:").context("first declaration")?
            < source.find("let value_1:").context("second declaration")?
    );
    Ok(())
}
