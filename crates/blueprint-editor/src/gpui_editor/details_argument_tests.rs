use crate::graph::NodeId;
use super::*;
use crate::gpui_editor::{Document, Settings, input, shortcuts};
use gpui::{
    AnyWindowHandle, App, AsyncApp, Bounds, EntityInputHandler, Focusable, Keystroke, Task, WindowHandle,
    Render, Window, WindowBounds, WindowOptions, size,
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

struct DetailsHost(Entity<Editor>);

impl Render for DetailsHost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let details = self.0.update(cx, |editor, cx| editor.details(cx).into_any_element());
        div().w(px(380.)).h(px(680.)).child(details)
    }
}

fn run_details_window_test(
    open: impl FnOnce(&mut App) -> Task<Result<WindowHandle<DetailsHost>>> + 'static,
    check: impl FnOnce(&mut AsyncApp, WindowHandle<DetailsHost>) -> Result<()> + 'static,
) -> Result<()> {
    use std::{cell::Cell, rc::Rc};
    let result = Rc::new(Cell::new(None));
    let output = result.clone();
    gpui_platform::application().run(move |cx| {
        let window = open(cx);
        cx.spawn(async move |cx| {
            // Separate top-level updates let queued widget events reach
            // their subscribers between actions and assertions.
            output.set(Some(window.await.and_then(|handle| check(cx, handle))));
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    result.take().context("GPUI closed before the test ran")?
}

fn settle(e: &mut Editor, cx: &mut Context<Editor>) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(85);
    for _ in 0..3 {
        e.refresh_pin_analysis(cx);
        while e.pin_analysis_busy() {
            e.poll_pin_analysis();
            ensure!(Instant::now() < deadline, "pin analysis timed out");
            std::thread::sleep(Duration::from_millis(12));
        }
    }
    Ok(())
}

fn field(e: &Editor, pin: Pin) -> Result<Entity<TextInput>> {
    Ok(e.panel
        .arguments
        .get(&pin)
        .context("no inline Details field")?
        .input
        .clone())
}

fn draft_text(
    e: &mut Editor,
    pin: Pin,
    value: &str,
    w: &mut Window,
    cx: &mut Context<Editor>,
) -> Result<()> {
    field(e, pin)?.update(cx, |input, cx| {
        input.focus_and_select_all(w, cx);
        input.replace_text_in_range(None, value, w, cx);
    });
    Ok(())
}

#[test]
#[ignore = "uses native hidden Windows GPUI and built-in Run on BLUEPRINT_ARGUMENT_SNAKE"]
fn native_details_replace_has_direct_fields_with_safe_commit_and_run() -> Result<()> {
    let path = PathBuf::from(std::env::var_os("BLUEPRINT_ARGUMENT_SNAKE").context("scratch path")?)
        .canonicalize()?;
    let manifest = path
        .parent()
        .and_then(|dir| dir.parent())
        .context("scratch project")?
        .join("Cargo.toml");
    let text = "🦀 path\\quote\"\n";
    let expected = format!("{text:?}");
    run_details_window_test(
        |cx| {
            input::init(cx);
            shortcuts::bind(cx);
            let bounds = Bounds::centered(None, size(px(1360.), px(890.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                |w, cx| {
                    let editor = cx.new(|cx| {
                        let mut e = Editor::new(w, cx);
                        e.settings = Settings::default();
                        e.settings.right_width = 380.;
                        e.welcome = false;
                        e
                    });
                    cx.new(|_| DetailsHost(editor))
                },
            )
        },
        move |cx, handle| {
            let window = AnyWindowHandle::from(handle);
            let (from, to, original_from, original_to) =
                handle.update(cx, |host, _, cx| host.0.update(cx, |e, cx| -> Result<_> {
                    let project = crate::project::CargoProject::open_blueprint(&manifest)?;
                    e.session.target = project.preferred_target(&manifest);
                    e.session.project = Some(project);
                    e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?, Some(0))?;
                    let (&id, node) = e.session.graph()
                        .nodes
                        .iter()
                        .find(|(_, node)| {
                            node.function
                                .as_ref()
                                .is_some_and(|f| f.path == "str::replace")
                        })
                        .context("saved replace")?;
                    let first = node.kind.inputs().len();
                    let from = Pin {
                        node: id,
                        slot: first + 1,
                    };
                    let to = Pin {
                        node: id,
                        slot: first + 2,
                    };
                    let original_from = node
                        .default_at(from.slot)
                        .context("saved pattern")?
                        .to_owned();
                    let original_to = node
                        .default_at(to.slot)
                        .context("saved replacement")?
                        .to_owned();
                    e.zoom = 1.;
                    e.pan = [125. - node.position[0], 115. - node.position[1]];
                    e.selected = Some(id);
                    assert_eq!(e.argument_type(from), "P");
                    let _ = e.argument_control(from, cx);
                    let _ = e.argument_control(to, cx);
                    assert!(field(e, from).is_err()); // no raw control during cold inference
                    assert_eq!(field(e, to)?.read(cx).value(), "\n");
                    settle(e, cx)?;
                    assert_eq!(e.argument_type(from), "&str");
                    assert_eq!(
                        e.graph_pin_types().label(
                            Pin {
                                node: NodeId(111),
                                slot: 1
                            },
                            true
                        ),
                        Some("Option<i64>")
                    );
                    Ok((from, to, original_from, original_to))
                }))??;

            // Use real Details layout inside a fixed-width test host. A
            // hidden Windows window has no reliable desktop pointer hit-test.
            let focus = |cx: &mut AsyncApp, pin| -> Result<f32> {
                window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                let (bounds, input) = handle.update(cx, |host, _, cx| host.0.update(cx, |e, _| -> Result<_> {
                    let draft = e.panel.arguments.get(&pin).context("field not rendered")?;
                    Ok((
                        draft.bounds.get().context("no native field bounds")?,
                        draft.input.clone(),
                    ))
                }))??;
                window.update(cx, |_, w, cx| {
                    input.update(cx, |input, cx| input.focus_and_select_all(w, cx));
                    assert!(input.read(cx).focus_handle(cx).is_focused(w));
                })?;
                Ok(f32::from(bounds.size.width))
            };
            let key = |cx: &mut AsyncApp, name: &'static str| -> Result<()> {
                let key = Keystroke::parse(name)?;
                window.update(cx, |_, w, cx| {
                    w.draw(cx).clear(cx);
                    ensure!(w.dispatch_keystroke(key, cx), "Details did not handle {name}");
                    Ok::<_, anyhow::Error>(())
                })??;
                Ok(())
            };
            let width = focus(cx, from)?;
            assert!(width >= 180., "Details text field was only {width}px wide");
            handle.update(cx, |host, w, cx| host.0.update(cx, |e, cx| draft_text(e, from, "x", w, cx)))??;
            handle.update(cx, |host, _, cx| host.0.update(cx, |e, cx| -> Result<()> {
                assert_eq!(field(e, from)?.read(cx).value(), "x");
                assert_eq!(
                    e.session.graph().nodes[&from.node].default_at(from.slot),
                    Some(original_from.as_str())
                );
                Ok(())
            }))??;
            key(cx, "enter")?;
            handle.update(cx, |host, _, cx| host.0.update(cx, |e, cx| -> Result<()> {
                assert_eq!(
                    e.session.graph().nodes[&from.node].default_at(from.slot),
                    Some(r#""x""#), "status={}, draft={:?}", e.status, field(e, from)?.read(cx).value()
                );
                e.history(false);
                settle(e, cx)?;
                assert_eq!(
                    e.session.graph().nodes[&from.node].default_at(from.slot),
                    Some(original_from.as_str())
                );
                Ok(())
            }))??;

            // Escape cancels just this row; Enter can intentionally commit an
            // empty string, the small unset action removes the default instead.
            focus(cx, to)?;
            handle.update(cx, |host, w, cx| host.0.update(cx, |e, cx| draft_text(e, to, "discard this", w, cx)))??;
            key(cx, "escape")?;
            handle.update(cx, |host, _, cx| host.0.update(cx, |e, cx| -> Result<()> {
                assert_eq!(field(e, to)?.read(cx).value(), "\n");
                assert_eq!(
                    e.session.graph().nodes[&to.node].default_at(to.slot),
                    Some(original_to.as_str())
                );
                Ok(())
            }))??;
            handle.update(cx, |host, w, cx| host.0.update(cx, |e, cx| draft_text(e, to, "", w, cx)))??;
            key(cx, "enter")?;
            handle.update(cx, |host, _, cx| host.0.update(cx, |e, cx| -> Result<()> {
                assert_eq!(e.session.graph().nodes[&to.node].default_at(to.slot), Some(r#""""#));
                e.clear_argument(to, cx)?;
                assert_eq!(e.session.graph().nodes[&to.node].default_at(to.slot), None);
                e.history(false);
                assert_eq!(e.session.graph().nodes[&to.node].default_at(to.slot), Some(r#""""#));
                e.history(false);
                settle(e, cx)?;
                assert_eq!(
                    e.session.graph().nodes[&to.node].default_at(to.slot),
                    Some(original_to.as_str())
                );
                Ok(())
            }))??;

            focus(cx, to)?;
            handle.update(cx, |host, w, cx| host.0.update(cx, |e, cx| draft_text(e, to, text, w, cx)))??;
            key(cx, "ctrl-s")?;
            handle.update(cx, |host, _, cx| host.0.update(cx, |e, cx| -> Result<()> {
                let doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
                assert_eq!(
                    doc.select_graph(0)?.nodes[&to.node].default_at(to.slot),
                    Some(expected.as_str())
                );
                e.install_document(doc, Some(0))?;
                e.selected = Some(to.node);
                settle(e, cx)?;
                e.execute(false, cx);
                ensure!(e.session.job.is_some(), "Run did not start: {}", e.status);
                let deadline = Instant::now() + Duration::from_secs(95);
                while e.session.job.is_some() {
                    e.poll_jobs(cx);
                    ensure!(Instant::now() < deadline, "Run timed out: {}", e.status);
                    std::thread::sleep(Duration::from_millis(12));
                }
                assert!(e.console.contains("🦀 path\\quote\""), "{}", e.console);
                assert!(
                    e.console.contains("100") && e.console.contains("exit code: 0"),
                    "{}",
                    e.console
                );
                Ok(())
            }))??;
            Ok(())
        },
    )
}
