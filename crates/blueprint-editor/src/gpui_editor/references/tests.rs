use super::*;
use std::fs;

#[cfg(windows)]
#[test]
#[ignore = "Windows GPUI, rust-analyzer and a copy of the saved RustSnake project"]
fn references_saved_vector_graph() -> Result<()> {
    use crate::gpui_editor::graphite_tests::{TestSettings, click_after_draw};
    use gpui::{AnyWindowHandle, point};
    let original = PathBuf::from(std::env::var("RB_TEST_SNAKE")?);
    let dir = tempfile::tempdir()?;
    let manifest = dir.path().join("Cargo.toml");
    fs::create_dir_all(dir.path().join("src/.rust-blueprint"))?;
    for file in [
        "Cargo.toml",
        "Cargo.lock",
        "src/main.rs",
        "src/.rust-blueprint/main.rs.json",
    ] {
        if original.join(file).exists() {
            fs::copy(original.join(file), dir.path().join(file))?;
        }
    }
    let width = std::env::var("RB_REF_WIDTH")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2560.);
    run_window_test(
        move |cx| {
            input::init(cx);
            shortcuts::bind(cx);
            picker::init(cx);
            cx.open_window(
                WindowOptions {
                    show: true,
                    focus: false,
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(width), px(946.)),
                    ))),
                    ..Default::default()
                },
                move |w, cx| {
                    cx.new(|cx| {
                        let mut services = blueprint_infrastructure::services();
                        services.settings = Box::leak(Box::<TestSettings>::default());
                        services.load_plugins = Default::default;
                        Editor::with_services(w, cx, services)
                    })
                },
            )
        },
        move |cx, h| {
            let wait = |e: &mut Editor| -> Result<()> {
                let deadline = std::time::Instant::now() + Duration::from_secs(50);
                while e.session.analyzer.busy() {
                    ensure!(std::time::Instant::now() < deadline, "Analyzer timeout");
                    e.poll_analyzer();
                    std::thread::sleep(Duration::from_millis(10));
                }
                ensure!(
                    e.references.results.len() == 6,
                    "{} references: {}",
                    e.references.results.len(),
                    e.status
                );
                Ok(())
            };
            h.update(cx, |e, _, cx| -> Result<()> {
                let workspace = e.session.open_workspace(e.services, &manifest)?;
                e.show_workspace_without_auto_index(workspace, cx)?;
                e.settings.bottom_height = 392.;
                e.find_context_references(&ContextTarget::Local(NodeId(80)), cx)?;
                wait(e)?;
                let s = &e.references;
                let rows = s.order();
                for (&i, (node, line, access)) in rows.iter().zip([
                    (122, 86, Access::Mutation),
                    (121, 90, Access::Read),
                    (83, 97, Access::Mutation),
                    (123, 101, Access::Mutation),
                    (124, 102, Access::Read),
                    (125, 107, Access::Mutation),
                ]) {
                    let r = &s.results[i];
                    ensure!(
                        r.node.0 == node
                            && r.site.as_ref().is_some_and(|x| x.line == line)
                            && r.access == access,
                        "{:?} {} {} {:?} {:?}",
                        r.node,
                        location(r),
                        expression(r),
                        r.access,
                        consumer(r)
                    );
                }
                let r = &s.results[rows[3]];
                ensure!(
                    r.section == "10 · Кадр"
                        && r.rust_type == "Vec<i64>"
                        && consumer(r) == ("Vec · Push", "Vector"),
                    "{} {} {:?}",
                    r.section,
                    r.rust_type,
                    consumer(r)
                );
                let c = &r.connections[0];
                ensure!(
                    c.target.0 == 101
                        && c.inputs.len() == 2
                        && c.inputs[0].selected
                        && c.inputs[1].from == Some(NodeId(127))
                );
                Ok(())
            })??;
            let win = AnyWindowHandle::from(h);
            let draw = |cx: &mut App| win.update(cx, |_, w, cx| w.draw(cx).clear(cx));
            for _ in 0..3 {
                draw(cx)?;
            }
            let state = &h.read(cx)?.references;
            let width = state.size.get().0;
            let list = state.scroll.bounds();
            let y = f32::from(list.origin.y);
            let dense = f32::from(list.size.width) < 1240.;
            click_after_draw(cx, win, 65., y + if dense { 141. } else { 169. })?;
            draw(cx)?;
            let e = h.read(cx)?;
            ensure!(
                e.selected == Some(NodeId(123)),
                "Wrong selection {:?} at {y} width {width} {}",
                e.selected,
                e.status
            );
            ensure!(
                e.reference_badge()
                    .is_some_and(|(_, name, _)| name == "Reference 4 / 6")
            );
            if width >= SPLIT {
                click_after_draw(cx, win, 65., y - 15.)?;
                draw(cx)?;
                let e = h.read(cx)?;
                ensure!(
                    e.references.descending && e.reference_badge().unwrap().1 == "Reference 3 / 6"
                );
            } else {
                ensure!(e.references.stack.offset().y < px(-100.));
            }
            h.update(cx, |e, _, cx| -> Result<()> {
                e.references.access = Some(Access::Read);
                ensure!(e.references.order().len() == 2);
                e.references.search = "borrow".into();
                e.step_reference(false)?;
                ensure!(
                    e.selected
                        == Some(if width >= SPLIT {
                            NodeId(124)
                        } else {
                            NodeId(121)
                        })
                );
                e.references.search.clear();
                e.references.access = None;
                let index = e.references.selected.unwrap();
                e.reference_source(index)?;
                ensure!(e.source_cursor_line.is_some_and(|l| l == 89 || l == 101));
                e.show_tab(Tab::References);
                e.reference_origin(false, cx)?;
                ensure!(e.selected == Some(NodeId(80)));
                e.reference_origin(true, cx)?;
                wait(e)?;
                Ok(())
            })??;
            draw(cx)?;
            drop(dir);
            Ok(())
        },
    )
}

#[test]
fn filtered_locations_and_source_offsets() -> Result<()> {
    use blueprint_application::session::EditorSession;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("demo.rs");
    let text = "fn demo() {\r\n    let value = 2;\r\n    let _a = value + value;\r\n    let _b = 3;\r\n\r\n\r\n\r\n\r\n\r\n    let _c = value;\r\n}\r\n";
    fs::write(&path, text)?;
    let path = path.canonicalize()?;
    let disk = &blueprint_infrastructure::storage::Disk;
    let doc = Document::open_with(disk, &path)?;
    let mut session =
        EditorSession::new(doc.select_graph(0)?, Default::default(), Default::default());
    session.document = Some(doc);
    let locations = text
        .match_indices("value")
        .skip(1)
        .map(|(offset, _)| ReferenceLocation {
            path: path.clone(),
            offset,
        })
        .collect();
    let results = session.collect_graph_references(disk, locations, None)?;
    let mut panel = Panel {
        results,
        ..Panel::default()
    };
    let rows = panel.order();
    assert_eq!(rows.len(), 3);
    let sites: Vec<_> = rows
        .iter()
        .map(|&i| panel.results[i].site.as_ref().unwrap())
        .collect();
    assert_eq!(sites.iter().map(|s| s.line).collect::<Vec<_>>(), [3, 3, 10]);
    assert!(sites[0].highlight.start < sites[1].highlight.start);
    for s in sites {
        assert_eq!(&s.expression[s.highlight.clone()], "value");
        assert!(s.matches(text));
        assert!(!s.matches(&text.replace("value", "other")));
    }
    panel.descending = true;
    assert_eq!(panel.order()[0], rows[2]);
    panel.collapsed.insert(panel.results[0].file.clone());
    assert!(panel.positions(&rows).is_empty());
    panel.flat = true;
    panel.search = "demo.rs:10".into();
    assert_eq!(panel.order(), [rows[2]]);
    panel.function = Some("elsewhere".into());
    assert!(panel.order().is_empty());
    Ok(())
}
