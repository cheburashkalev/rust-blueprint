use super::*;

#[test]
fn location_sort_filters_and_collapsed_files_share_a_view() {
    let issues = || {
        [("lib.rs", 4), ("main.rs", 10), ("main.rs", 2)]
            .into_iter()
            .enumerate()
            .map(|(i, (path, line))| Issue {
                target: Target::Cargo(i),
                severity: if i == 0 {
                    Severity::Error
                } else {
                    Severity::Warning
                },
                message: "Unused variable".into(),
                code: "unused_variables".into(),
                file: path.into(),
                position: Some((line, 9)),
                node: None,
                label: "SET new_var".into(),
                origin: "rustc",
            })
            .collect()
    };
    let mut state = Panel::default();
    let order = |state: &Panel| {
        state
            .filtered(issues())
            .into_iter()
            .filter(|r| state.visible(r))
            .map(|r| r.target)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        order(&state),
        [Target::Cargo(0), Target::Cargo(2), Target::Cargo(1)]
    );
    state.descending = true;
    state.collapsed.insert("main.rs".into());
    assert_eq!(order(&state), [Target::Cargo(0)]);
    state.flat = true;
    state.severity = Some(Severity::Warning);
    assert_eq!(order(&state), [Target::Cargo(1), Target::Cargo(2)]);
    state.file = Some("main.rs".into());
    state.origin = Some("rustc");
    for query in [
        "unused v",
        "unused_variables",
        "set new_var",
        "main.rs:2",
        "rustc",
    ] {
        state.query = query.into();
        assert!(order(&state).contains(&Target::Cargo(2)));
    }
    assert_eq!(state.filtered(issues()).len(), 2);
    state.origin = Some("Graph");
    assert!(order(&state).is_empty());
}

#[cfg(windows)]
#[test]
#[ignore = "Windows GPUI with actual Cargo warnings"]
fn problems_graph_comparison_and_sorted_selection() -> Result<()> {
    use crate::gpui_editor::graphite_tests::{TestSettings, click_after_draw, key};
    use gpui::{AnyWindowHandle, point};
    let dir = tempfile::tempdir()?;
    let manifest =
        project::create_cargo_project(dir.path(), "node_fixes", project::ProjectKind::Blank)?;
    let main = manifest.parent().unwrap().join("src/main.rs");
    let src = "fn main() {\n    let new_var_1 = true;\n    let new_var = false;\n}\n";
    fs::write(&main, src)?;
    let width = std::env::var("RB_PROBLEMS_WIDTH")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1920.);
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
            let drain = |e: &mut Editor, cx: &mut Context<Editor>| -> Result<()> {
                let deadline = std::time::Instant::now() + Duration::from_secs(40);
                while e.session.job.is_some() {
                    ensure!(std::time::Instant::now() < deadline, "Cargo timeout");
                    e.poll_jobs(cx);
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(())
            };
            h.update(cx, |ed, _, cx| -> Result<()> {
                let workspace = ed.session.open_workspace(ed.services, &manifest)?;
                ed.show_workspace_without_auto_index(workspace, cx)?;
                ed.settings.bottom_height = 352.;
                ed.execute(true, cx);
                drain(ed, cx)?;
                ed.show_tab(Tab::Problems);
                ensure!(
                    ed.session.problems.len() == 2,
                    "Expected two diagnostics: {}",
                    ed.console
                );
                ensure!(
                    ed.session.diagnostic_nodes.iter().flatten().count() == 2,
                    "missing mappings"
                );
                Ok(())
            })??;
            let win = AnyWindowHandle::from(h);
            let draw = |cx: &mut App| win.update(cx, |_, w, cx| w.draw(cx).clear(cx));
            for _ in 0..3 {
                draw(cx)?;
            }
            let (width, height) = h.read(cx)?.problem_panel.size.get();
            let top = win.update(cx, |_, w, _| f32::from(w.viewport_size().height))?
                - theme::FOOTER_HEIGHT
                - height;
            let table = if width >= 1150. {
                width - (width * 0.397).clamp(510., 1050.)
            } else {
                width
            };
            let dense = table < 1030.;
            let bounds = h.read(cx)?.problem_panel.scroll.bounds();
            let list_y = f32::from(bounds.origin.y);
            let location_x =
                f32::from(bounds.size.width) - if dense { 316. } else { (table - 42.) * 0.42 };
            if width >= 1150. {
                click_after_draw(cx, win, location_x + 45., list_y - 15.)?;
                draw(cx)?;
                ensure!(
                    h.read(cx)?.problem_panel.sort == Column::Location
                        && h.read(cx)?.problem_panel.descending,
                    "location header at {location_x} in panel {width}x{height}, y={top}"
                );
                click_after_draw(cx, win, 220., list_y + if dense { 44. } else { 63. })?;
                draw(cx)?;
                let ed = h.read(cx)?;
                ensure!(
                    ed.problem.index == Some(1),
                    "wrong row after sorting: {:?} {}",
                    ed.problem.index,
                    ed.status
                );
                key(cx, win, "ctrl-f8")?;
            } else {
                h.update(cx, |ed, _, _| ed.next_problem())??;
            }
            draw(cx)?;
            let ed = h.read(cx)?;
            ensure!(
                ed.problem.index == Some(0),
                "selection {:?}",
                ed.problem.index
            );
            let fix = ed.problem.preview.as_ref().context("compiler suggestion")?;
            ensure!(fix.applicable && fix.after.contains("_new_var_1"));
            let change = ed
                .problem
                .comparison
                .as_ref()
                .context("no node comparison")?;
            change.assert_rename("new_var_1", "_new_var_1", "true", "Start", "SET new_var");
            ensure!(change.summary().contains("_new_var_1"), "{change:?}");
            ensure!(ed.problem_badge().is_some(), "no selected node badge");
            ensure!(fs::read_to_string(&main)? == src);
            if width >= 1150. {
                click_after_draw(cx, win, width - 110., top + 313.)?;
                ensure!(
                    h.read(cx)?.session.job.is_some(),
                    "Apply action, {}",
                    h.read(cx)?.status
                );
            } else {
                ensure!(
                    ed.problem_panel.stack.offset().y < px(-100.),
                    "Preview is below the fold"
                );
                click_after_draw(cx, win, width - 110., top + 313.)?;
                ensure!(h.read(cx)?.session.job.is_some(), "Compact Apply action");
            }
            h.update(cx, |ed, _, cx| -> Result<()> {
                drain(ed, cx)?;
                ensure!(ed.session.problems.len() == 1, "recheck: {}", ed.console);
                ensure!(fs::read_to_string(&main)? == src.replace("new_var_1", "_new_var_1"));
                ed.history(false);
                ensure!(fs::read_to_string(&main)? == src);
                Ok(())
            })??;
            drop(dir);
            Ok(())
        },
    )
}
