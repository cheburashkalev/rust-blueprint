//! Native workbench coverage. Run only with the hidden, PID-scoped layout launcher.
use super::{
    dock::{Pane, Zone},
    *,
};
use blueprint_application::ports::SettingsStore;
use gpui::{
    AnyWindowHandle, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, PlatformInput,
};
use std::{fs, sync::Mutex, time::Duration};

#[derive(Default)]
pub(super) struct TestSettings(Mutex<Vec<u8>>);

impl SettingsStore for TestSettings {
    fn load(&self) -> Result<Vec<u8>> {
        Ok(self.0.lock().expect("test settings lock").clone())
    }

    fn legacy_recent(&self) -> Option<Vec<PathBuf>> {
        None
    }

    fn save(&self, bytes: &[u8]) -> Result<()> {
        *self.0.lock().expect("test settings lock") = bytes.to_vec();
        Ok(())
    }
}

fn draw(cx: &mut App, handle: AnyWindowHandle) -> Result<()> {
    handle.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
    Ok(())
}

pub(super) fn click_after_draw(cx: &mut App, handle: AnyWindowHandle, x: f32, y: f32) -> Result<()> {
    let position = gpui::point(px(x), px(y));
    let button = MouseButton::Left;
    let modifiers = Modifiers::default();
    handle.update(cx, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers,
                click_count: 1,
            }),
            cx,
        );
    })?;
    Ok(())
}

fn click(cx: &mut App, handle: AnyWindowHandle, x: f32, y: f32) -> Result<()> {
    draw(cx, handle)?;
    click_after_draw(cx, handle, x, y)
}

pub(super) fn key(cx: &mut App, handle: AnyWindowHandle, key: &'static str) -> Result<()> {
    draw(cx, handle)?;
    let keystroke = Keystroke::parse(key)?;
    handle.update(cx, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
    })?;
    Ok(())
}

#[test]
fn graphite_saved_layout_keeps_explicit_legacy_panel_preferences() -> Result<()> {
    let defaults = Settings::default();
    assert!(defaults.left && defaults.right);
    assert!(!defaults.bottom);
    let old: SettingsFile = serde_json::from_str(
        r#"{"left_width":325.0,"right_width":360.0,"bottom_height":247.0,"bottom":true,"left":false}"#,
    )?;
    assert!(!old.ui.left);
    assert!(old.ui.right && old.ui.bottom);
    assert_eq!(
        (old.ui.left_width, old.ui.right_width, old.ui.bottom_height),
        (325., 360., 247.)
    );
    assert!(
        !serde_json::from_str::<SettingsFile>(r#"{"right":false}"#)?
            .ui
            .bottom
    );
    Ok(())
}

#[test]
#[ignore = "native hidden GPUI; requires the PID-scoped Windows layout launcher"]
fn graphite_native_workbench_drawer_docks_canvas_and_save() -> Result<()> {
    use anyhow::{Context as _, ensure};
    // Requiring the launcher prevents a hidden HWND's uninitialised Windows viewport
    // from silently turning the actual pointer assertions into a state-only test.
    let width: f32 = std::env::var("RUST_BLUEPRINT_GRAPHITE_TEST_WIDTH")?.parse()?;
    let height: f32 = std::env::var("RUST_BLUEPRINT_GRAPHITE_TEST_HEIGHT")?.parse()?;
    ensure!(
        matches!(
            (width as u32, height as u32),
            (2560, 1032) | (1280, 800) | (900, 600)
        ),
        "use the reference, compact, or minimum viewport"
    );
    let temp = tempfile::tempdir()?;
    let manifest = temp.path().join("Cargo.toml");
    fs::create_dir(temp.path().join("src"))?;
    let source = temp.path().join("src/main.rs");
    fs::write(
        &manifest,
        "[package]\nname = \"graphite-test\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[package.metadata.rust-blueprint]\nformat = 1\n\n[workspace]\n",
    )?;
    fs::write(
        &source,
        "fn main() {\n    let number: i64 = 8;\n    println!(\"{}\", number);\n}\n",
    )?;

    let settings: &'static TestSettings = Box::leak(Box::default());
    let mut services = blueprint_infrastructure::services();
    services.settings = settings;
    services.load_plugins = Default::default;

    let open_manifest = manifest.clone();
    run_window_test(
        move |cx| {
            input::init(cx);
            shortcuts::bind(cx);
            picker::init(cx);
            let opened = cx.open_window(
                WindowOptions {
                    titlebar: Some(gpui::TitlebarOptions {
                        title: Some("Rust Blueprint Graphite hidden test".into()),
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    show: false,
                    focus: false,
                    // This real native window stays hidden for the entire test.
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        gpui::point(px(0.), px(0.)),
                        size(px(width), px(height)),
                    ))),
                    ..Default::default()
                },
                move |window, cx| {
                    cx.new(|cx| {
                        let mut e = Editor::with_services(window, cx, services);
                        e.set_graph(Graph::empty());
                        e
                    })
                },
            );
            cx.spawn(async move |cx| {
                let handle = opened.await?;
                for _ in 0..120 {
                    let right_viewport = cx.update(|app| {
                        handle.update(app, |_, window, _| {
                            let viewport = window.viewport_size();
                            (f32::from(viewport.width) - width).abs() <= 2.
                                && (f32::from(viewport.height) - height).abs() <= 2.
                        })
                    })?;
                    if right_viewport {
                        cx.update(|app| {
                            handle.update(app, |e, _, cx| {
                                ensure!(
                                    !e.session.graph_needs_save(),
                                    "fixture must never open an unsaved dialog"
                                );
                                e.open_path(&open_manifest, cx)
                            })
                        })??;
                        return Ok(handle);
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(25))
                        .await;
                }
                anyhow::bail!("hidden native viewport never reached {width}×{height}");
            })
        },
        move |cx, handle| {
            let window = AnyWindowHandle::from(handle);
            draw(cx, window)?;
            let editor = handle.read(cx)?;
            assert!(editor.session.project.is_some());
            assert!(
                !editor.settings.bottom,
                "fresh project opens with the drawer closed"
            );
            assert!(editor.settings.left && editor.settings.right);
            let initial_bounds = editor.bounds;
            assert!(initial_bounds[0] > width * 0.39);
            assert!(initial_bounds[1] > height * 0.60);
            let baseline = editor.session.graph().clone();

            // Removing rail buttons must remove their hit targets rather than
            // just hiding their glyphs. The two retained rail items still work.
            let initial_tab = editor.tab;
            let initial_focus = window.update(cx, |_, w, cx| w.focused(cx))?;
            for y in [216., 260., height - 73.] {
                click(cx, window, 26., y)?;
                let editor = handle.read(cx)?;
                assert!(editor.tab == initial_tab, "blank rail should not switch tabs");
                assert!(!editor.settings.bottom && !editor.view_menu);
                assert!(window.update(cx, |_, w, cx| w.focused(cx))? == initial_focus);
            }
            click(cx, window, 26., 172.)?;
            assert!(handle.read(cx)?.find.visible(), "rail Search still opens Find");
            key(cx, window, "escape")?;
            assert!(!handle.read(cx)?.find.visible());

            // Chrome positions here are viewport-relative. The pointer goes through real GPUI
            // hit tests, rather than calling dispatch(Command) or mutating settings directly.
            let bottom = height - 21.;
            click(cx, window, 85., bottom)?;
            assert!(handle.read(cx)?.settings.bottom);
            assert!(
                SettingsFile::load(services).ui.bottom,
                "explicit open persisted"
            );
            draw(cx, window)?;
            assert!(handle.read(cx)?.bounds[1] < initial_bounds[1] - 75.);

            // Mouse selection tabs are focusable; click the drawer toggle, then raise Enter
            // against that actual focus handle to verify keyboard activation on key release.
            click(cx, window, 85., bottom)?;
            assert!(!handle.read(cx)?.settings.bottom);
            key(cx, window, "enter")?;
            assert!(
                handle.read(cx)?.settings.bottom,
                "drawer remained keyboard-operable"
            );
            click(cx, window, 85., bottom)?;
            assert!(
                !SettingsFile::load(services).ui.bottom,
                "explicit close persisted"
            );

            key(cx, window, "ctrl-j")?;
            assert!(handle.read(cx)?.settings.bottom, "Ctrl+J opens drawer");
            key(cx, window, "ctrl-j")?;
            assert!(!handle.read(cx)?.settings.bottom, "Ctrl+J closes drawer");

            click(cx, window, 26., 128.)?;
            assert!(
                !handle.read(cx)?.settings.left,
                "rail collapses actual left dock"
            );
            draw(cx, window)?;
            assert!(handle.read(cx)?.bounds[0] > initial_bounds[0] + 40.);
            click(cx, window, 26., 128.)?;
            assert!(
                handle.read(cx)?.settings.left,
                "rail restores actual left dock"
            );
            assert!(
                SettingsFile::load(services).ui.left,
                "explicit rail reopen persisted"
            );
            click(cx, window, width - 29., 67.)?;
            assert!(
                !handle.read(cx)?.settings.right,
                "toolbar collapses actual Details dock"
            );
            click(cx, window, width - 29., 67.)?;
            assert!(
                handle.read(cx)?.settings.right,
                "toolbar restores actual Details dock"
            );

            // Use the actual viewport transform, not assumed canvas origin; the responsive
            // shell can move its dock and graph command bars without weakening this check.
            let node_id = handle.update(cx, |e, _, cx| -> Result<_> {
                let (&id, node) = e
                    .session
                    .graph()
                    .nodes
                    .iter()
                    .find(|(_, n)| n.kind == crate::graph::Kind::Start)
                    .context("start card in the scratch Rust graph")?;
                e.zoom = 1.;
                e.pan = [135. - node.position[0], 155. - node.position[1]];
                e.selected = None;
                cx.notify();
                Ok(id)
            })??;
            draw(cx, window)?;
            let editor = handle.read(cx)?;
            let at = editor.canvas_center()
                + gpui::point(
                    px(156. - editor.bounds[0] * 0.5),
                    px(169. - editor.bounds[1] * 0.5),
                );
            click_after_draw(cx, window, f32::from(at.x), f32::from(at.y))?;
            assert_eq!(
                handle.read(cx)?.selected,
                Some(node_id),
                "live graph hit-test selects card"
            );
            assert_eq!(
                handle.read(cx)?.settings.dock.zone(Pane::Details),
                Zone::Right
            );

            // Keep the fixture's actual graph; the save click should persist the selected
            // navigation view without manufacturing or deleting links.
            click(cx, window, if width < 1240. { 69. } else { 123. }, 67.)?;
            let editor = handle.read(cx)?;
            assert_eq!(editor.status, "Saved", "toolbar runs the actual Save");
            assert_eq!(editor.session.graph(), &baseline);
            assert_eq!(fs::read_to_string(&source)?, editor.session.live_source()?);
            let reopened = document::Document::open_with(services.documents, &source)?;
            assert_eq!(
                reopened.select_graph(editor.session.function)?,
                baseline,
                "the no-op visual interactions preserved graph and wiring on disk"
            );
            if (width - 1280.).abs() < 2. {
                // Tiny dependency-free fixture and offline Cargo only. Check uses
                // CREATE_NO_WINDOW; Run uses a ConPTY, not a visible console.
                let poll = |app: &mut App| -> Result<()> {
                    handle.update(app, |e, _, cx| -> Result<()> {
                        ensure!(
                            e.session.job.is_some(),
                            "toolbar did not start a job: {}",
                            e.status
                        );
                        let deadline = std::time::Instant::now() + Duration::from_secs(12);
                        while e.session.job.is_some() {
                            e.poll_jobs(cx);
                            ensure!(
                                std::time::Instant::now() < deadline,
                                "job timed out: {}",
                                e.status
                            );
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Ok(())
                    })?
                };
                let signature = |editor: &Editor| {
                    (
                        editor
                            .session
                            .project
                            .as_ref()
                            .map(|p| p.workspace_root.clone()),
                        editor.session.document.as_ref().map(|d| d.identity.clone()),
                        editor.session.checks.accepts_results(),
                    )
                };
                let check = |app: &mut App| -> Result<_> {
                    let before = signature(handle.read(app)?);
                    click(app, window, 304., 67.)?;
                    let editor = handle.read(app)?;
                    ensure!(
                        editor.session.checks.cargo == checks::Phase::Checking,
                        "Check click did not start Check: status={:?} cargo={:?} console={:?}",
                        editor.status,
                        editor.session.checks.cargo,
                        editor.console
                    );
                    poll(app)?;
                    let editor = handle.read(app)?;
                    let outcome = (
                        editor.session.checks.cargo,
                        editor.status.clone(),
                        editor.console.clone(),
                    );
                    eprintln!(
                        "Check result: {:?}; workspace/identity/accepts {:?} -> {:?}",
                        outcome,
                        before,
                        signature(editor)
                    );
                    Ok(outcome)
                };
                let cold_check = check(cx)?;
                let check_state = if cold_check.0 == checks::Phase::Stale {
                    ensure!(
                        cold_check.2.contains(project::CHECK_PASSED),
                        "Cold Check did not actually compile: {cold_check:?}"
                    );
                    assert_eq!(
                        fs::read_to_string(&source)?,
                        handle.read(cx)?.session.live_source()?
                    );
                    // The legacy background library build may replace metadata
                    // while a cold Check is running. Also verify a stable Check.
                    handle.update(cx, |e, _, cx| -> Result<()> {
                        let deadline = std::time::Instant::now() + Duration::from_secs(5);
                        while e.libs.busy() {
                            e.poll_jobs(cx);
                            ensure!(
                                std::time::Instant::now() < deadline,
                                "library index never settled"
                            );
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Ok(())
                    })??;
                    check(cx)?
                } else {
                    cold_check
                };
                click(cx, window, 380., 67.)?;
                let editor = handle.read(cx)?;
                ensure!(
                    editor.status.starts_with("Running Cargo"),
                    "Run click did not start Run: status={:?} cargo={:?} console={:?}",
                    editor.status,
                    editor.session.checks.cargo,
                    editor.console
                );
                poll(cx)?;
                let editor = handle.read(cx)?;
                assert!(
                    editor.console.contains("exit code: 0"),
                    "{}",
                    editor.console
                );
                assert!(
                    editor.console.lines().any(|line| line.trim() == "8"),
                    "{}",
                    editor.console
                );
                ensure!(
                    check_state.0 == checks::Phase::Passed,
                    "Check did not pass: {check_state:?}"
                );
                println!("built-in Check and Run via Graphite toolbar; Run output 8, exit code 0");
            }

            println!(
                "graphite native workbench: {width}x{height}, canvas={}x{}, drawer/docks/keyboard/selection/save verified",
                initial_bounds[0], initial_bounds[1]
            );
            Ok(())
        },
    )
}
