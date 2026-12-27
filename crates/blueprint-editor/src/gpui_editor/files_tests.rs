use super::*;
use crate::gpui_editor::{CargoProject,Document,symbols};
use anyhow::{Context, Result};
use std::fs;

#[cfg(windows)]
#[test]
#[ignore = "uses the native Windows GPUI renderer"]
fn explorer_history_reopens_the_active_file_and_restores_camera() -> Result<()> {
    use crate::gpui_editor::{Editor, run_window_test};
    use gpui::{AppContext, WindowOptions};
    let dir = tempfile::tempdir()?;
    let manifest = crate::project::create_cargo_project(
        dir.path(),
        "file_history",
        crate::project::ProjectKind::Binary,
    )?;
    let project = CargoProject::open(&manifest)?;
    let main = manifest
        .parent()
        .context("Missing root")?
        .join("src/main.rs")
        .canonicalize()?;
    let mut parent = Document::open_with(&blueprint_infrastructure::storage::Disk, &main)?;
    let mut child = symbols::create_module(&blueprint_infrastructure::storage::Disk, &mut parent, &main.with_file_name("child.rs"), None)?;
    child.save_source_with(&blueprint_infrastructure::storage::Disk, "pub fn total() -> i32 { 123 }\n")?;
    let child_path = child.path.clone();
    let renamed = main.with_file_name("changed.rs");
    let graph = child.select_graph(0)?;
    child.save_view_with(&blueprint_infrastructure::storage::Disk, 0, &graph, ([23., 47.], 0.7, None))?;
    let layout = fs::read(sidecar(&child_path))?;
    run_window_test(
        move |cx| {
            cx.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                |w, cx| {
                    cx.new(|cx| {
                        let mut editor = Editor::new(w, cx);
                        editor.welcome = false;
                        editor.session.project = Some(project);
                        editor
                    })
                },
            )
        },
        move |cx, handle| {
            handle.update(cx, |e, _, _| -> Result<()> {
                e.install_document(child, Some(0))?;
                let transaction = rename(&blueprint_infrastructure::storage::Disk, 
                    e.session.project.as_ref().context("project")?,
                    &child_path,
                    "changed.rs",
                    |_| true,
                )?
                .context("rename")?;
                e.finish_explorer_change(transaction, renamed.clone(), Some(0))?;
                let transaction =
                    delete(&blueprint_infrastructure::storage::Disk, e.session.project.as_ref().context("project")?, &renamed, |_| true)?
                        .context("remove")?;
                e.finish_explorer_change(transaction, main.clone(), None)?;
                assert_eq!(e.session.history().undo_len(), 2);
                for (redo, path) in [
                    (false, &renamed),
                    (false, &child_path),
                    (true, &renamed),
                    (true, &main),
                ] {
                    e.history(redo);
                    assert_eq!(
                        e.session.document.as_ref().context("active document")?.path,
                        *path,
                        "{}",
                        e.status
                    );
                    assert!(e.session.tabs.iter().all(|p| p.exists()));
                    if path != &main {
                        assert_eq!(e.session.graph(), &graph);
                        assert_eq!((e.pan, e.zoom), ([23., 47.], 0.7));
                        assert_eq!(fs::read(sidecar(path))?, layout);
                    }
                }
                assert!(!renamed.exists());
                assert!(!child_path.exists());
                Ok(())
            })?
        },
    )
}

