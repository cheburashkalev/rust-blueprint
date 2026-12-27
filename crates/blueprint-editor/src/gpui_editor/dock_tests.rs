use super::*;
use crate::gpui_editor::{document::Document, input, shortcuts};
use anyhow::{Context as _, Result};
use gpui::{AnyWindowHandle, Keystroke, WindowOptions};
use std::{fs, time::Duration};

#[test]
#[ignore = "uses two native Windows GPUI windows"]
fn detached_console_isolates_canvas_commands_and_forwards_save() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    fs::write(&path, "fn value() -> i32 { 123 }")?;
    let result = Rc::new(Cell::new(None));
    let finished = result.clone();
    gpui_platform::application().run(move |cx| {
        input::init(cx);
        shortcuts::bind(cx);
        let handle = cx.open_window(
            WindowOptions {
                show: false,
                focus: false,
                ..Default::default()
            },
            |w, cx| {
                cx.new(|cx| {
                    let mut e = Editor::new(w, cx);
                    e.welcome = false;
                    e.settings = Default::default();
                    e
                })
            },
        );
        cx.spawn(async move |cx| {
            let check: Result<()> = async {
                let main = handle.await?;
                cx.update(|cx| {
                    main.update(cx, |e, _, cx| -> Result<()> {
                        e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?, Some(0))?;
                        let id = e.session.fixture_graph_mut().add(crate::graph::Kind::Integer, [200., 80.])?;
                        e.selected = Some(id);
                        e.changed();
                        e.detach_pane(Pane::Console, cx);
                        e.detach_pane(Pane::Console, cx);
                        Ok(())
                    })
                })??;
                for _ in 0..200 {
                    cx.background_executor()
                        .timer(Duration::from_millis(10))
                        .await;
                    let pane = cx.update(|cx| -> Result<_> {
                        Ok(main.read(cx)?.floating.get(&Pane::Console).copied())
                    })?;
                    let Some(pane) = pane else { continue };
                    return cx.update(|cx| -> Result<()> {
                        let graph = main.read(cx)?.session.graph().clone();
                        let detached = AnyWindowHandle::from(pane);
                        for key in ["ctrl-d", "delete", "ctrl-z", "home", "f", "ctrl-s"] {
                            let key = Keystroke::parse(key)?;
                            detached.update(cx, |_, w, cx| {
                                w.draw(cx).clear(cx);
                                w.dispatch_keystroke(key, cx);
                            })?;
                        }
                        let editor = main.read(cx)?;
                        assert_eq!(editor.session.graph(), &graph);
                        assert_eq!(editor.floating.len(), 1);
                        assert!(editor.opening_panes.is_empty());
                        assert_eq!(editor.status, "Saved");
                        assert_eq!(Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?.select_graph(0)?, graph);
                        let home = AnyWindowHandle::from(main);
                        let duplicate = Keystroke::parse("ctrl-d")?;
                        home.update(cx, |_, w, cx| {
                            w.draw(cx).clear(cx);
                            w.dispatch_keystroke(duplicate, cx);
                        })?;
                        assert_eq!(main.read(cx)?.session.graph().nodes.len(), graph.nodes.len() + 1);
                        Ok(())
                    });
                }
                anyhow::bail!("Console did not detach")
            }
            .await;
            finished.set(Some(check));
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    result
        .take()
        .context("GPUI stopped before checking both windows")?
}
