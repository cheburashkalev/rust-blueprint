use super::*;
use crate::project::{CargoProject, ProjectKind, create_cargo_project};
use std::{fs, path::Path};

#[test]
fn bp115_parameter_mapping_uses_port_identity() -> Result<()> {
    let original = FunctionSettings {
        inputs: vec!["left: i64".into(), "right: i64".into()],
        output: "i64".into(),
        documentation: String::new(),
        tokio_main: false,
    };
    let renamed = FunctionSettings {
        inputs: vec!["amount: i64".into(), "right: i64".into()],
        ..original.clone()
    };
    assert!(call_site_mapping(&original, &renamed, vec![Some(0), Some(1)])?.is_none());

    let reordered = FunctionSettings {
        inputs: vec!["right: i64".into(), "left: i64".into()],
        ..original.clone()
    };
    let mapping = call_site_mapping(&original, &reordered, vec![Some(1), Some(0)])?
        .context("reordered inputs need a call-site mapping")?;
    assert_eq!(mapping.order, vec![Some(1), Some(0)]);

    let destructured = FunctionSettings {
        inputs: vec!["(left, right): (i64, i64)".into(), "tail: i64".into()],
        ..original.clone()
    };
    let reordered_destructured = FunctionSettings {
        inputs: vec!["tail: i64".into(), "(left, right): (i64, i64)".into()],
        ..destructured.clone()
    };
    let mapping = call_site_mapping(
        &destructured,
        &reordered_destructured,
        vec![Some(2), Some(0), Some(1)],
    )?
    .context("reordered destructured inputs need call-site review")?;
    assert!(
        mapping
            .incompatible
            .as_deref()
            .is_some_and(|reason| reason.contains("Destructuring"))
    );
    Ok(())
}

#[test]
fn bp115_added_and_removed_parameters_are_reported_as_manual_review() -> Result<()> {
    let original = FunctionSettings {
        inputs: vec!["left: i64".into(), "right: i64".into()],
        output: "i64".into(),
        documentation: String::new(),
        tokio_main: false,
    };
    let added = FunctionSettings {
        inputs: vec!["left: i64".into(), "right: i64".into(), "extra: i64".into()],
        ..original.clone()
    };
    let change = call_site_mapping(&original, &added, vec![Some(0), Some(1), None])?
        .context("adding an input with existing calls requires review")?;
    assert!(
        change
            .incompatible
            .as_deref()
            .is_some_and(|reason| reason.contains("New input"))
    );

    let removed = FunctionSettings {
        inputs: vec!["right: i64".into()],
        ..original.clone()
    };
    let change = call_site_mapping(&original, &removed, vec![Some(1)])?
        .context("removing an input with existing calls requires review")?;
    assert!(
        change
            .incompatible
            .as_deref()
            .is_some_and(|reason| reason.contains("Removing an argument"))
    );
    Ok(())
}

#[test]
fn bp115_unsupported_recursive_edit_reports_its_location() -> Result<()> {
    let before = "fn run(left: i64, right: i64) { let _ = run(left, right); }";
    let after = "fn run(right: i64, left: i64) { let _ = run(right, left); }";
    let start = before.find("left, right").context("recursive call")?;
    let error = apply_call_edits(
        Path::new("main.rs"),
        before,
        after,
        vec![(start..start + "left".len(), "right".into())],
    )
    .err().ok_or_else(|| anyhow::anyhow!("Expected the edit to fail"))?
    .to_string();
    assert!(error.contains("main.rs:1:"), "{error}");
    assert!(error.contains("Recursive call"), "{error}");
    Ok(())
}

fn compile_run(path: &Path) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let exe = dir.path().join("signature-calls.exe");
    let output = std::process::Command::new("rustc")
        .arg("--edition=2024")
        .arg(path)
        .arg("-o")
        .arg(&exe)
        .output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    ensure!(
        std::process::Command::new(exe).output()?.status.success(),
        "runtime assertions failed"
    );
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "uses the native Windows GPUI renderer and rust-analyzer"]
fn bp115_reorder_parameters_updates_callers_in_one_transaction() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let manifest = create_cargo_project(dir.path(), "signature-calls", ProjectKind::Binary)?;
    let main = manifest
        .parent()
        .context("root")?
        .join("src/main.rs")
        .canonicalize()?;
    let caller = main.with_file_name("caller.rs");
    let closed_caller = main.with_file_name("closed_caller.rs");
    let main_layout = main
        .parent()
        .context("source directory")?
        .join(".rust-blueprint/main.rs.json");
    let original_layout = fs::read_to_string(&main_layout).ok();
    let original = "mod caller;\nmod closed_caller;\npub fn difference(left: i64, right: i64) -> i64 { left - right }\nfn main() { assert_eq!(difference(10, 3), 7); assert_eq!(caller::invoke(), 7); assert_eq!(closed_caller::invoke(), 7); }\n";
    let caller_original = "pub fn invoke() -> i64 { super::difference(10, 3) }\n";
    let closed_caller_original = "pub fn invoke() -> i64 { super::difference(10, 3) }\n";
    fs::write(&main, original)?;
    fs::write(&caller, caller_original)?;
    fs::write(&closed_caller, closed_caller_original)?;
    let mut caller_document = Document::open_with(&blueprint_infrastructure::storage::Disk, &caller)?;
    let caller_graph = caller_document.select_graph(0)?;
    caller_document.save_graph_with(&blueprint_infrastructure::storage::Disk, 0, &caller_graph)?;
    let caller_layout = caller
        .parent()
        .context("source directory")?
        .join(".rust-blueprint/caller.rs.json");
    let caller_layout_before = fs::read_to_string(&caller_layout)?;

    let project = CargoProject::open(&manifest)?;
    let target = project.preferred_target(&manifest).context("target")?;
    super::super::run_window_test(
        move |cx| {
            cx.open_window(
                gpui::WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                move |w, cx| {
                    cx.new(|cx| {
                        let mut e = Editor::new(w, cx);
                        e.welcome = false;
                        e.session.project = Some(project);
                        e.session.target = Some(target);
                        e
                    })
                },
            )
        },
        move |cx, handle| {
            handle.update(cx, |e, _w, cx| -> Result<()> {
                e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &caller)?, Some(0))?;
                e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &main)?, Some(0))?;
                assert!(e.session.tabs.contains(&caller), "caller stays open in a tab");
                assert!(
                    !e.session.tabs.contains(&closed_caller),
                    "closed caller is not opened as a tab"
                );
                e.signature(cx);
                e.panel
                    .signature
                    .as_mut()
                    .context("signature")?
                    .inputs
                    .swap(0, 1);
                e.save_signature(cx)?;
                let updated = fs::read_to_string(&main)?;
                assert!(updated.contains("right: i64, left: i64"), "{updated}");
                assert!(updated.contains("difference(3, 10)"), "{updated}");
                let caller_updated = fs::read_to_string(&caller)?;
                assert!(
                    caller_updated.contains("difference(3, 10)"),
                    "{caller_updated}"
                );
                let closed_caller_updated = fs::read_to_string(&closed_caller)?;
                assert!(
                    closed_caller_updated.contains("difference(3, 10)"),
                    "{closed_caller_updated}"
                );
                let caller_layout_after = fs::read_to_string(&caller_layout)?;
                compile_run(&main)?;
                e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &caller)?, Some(0))?;
                assert_eq!(
                    e.session.document.as_ref().context("open caller tab")?.source,
                    caller_updated
                );
                e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &main)?, Some(0))?;
                e.history(false);
                assert_eq!(fs::read_to_string(&main)?, original);
                assert_eq!(fs::read_to_string(&caller)?, caller_original);
                assert_eq!(fs::read_to_string(&closed_caller)?, closed_caller_original);
                assert_eq!(fs::read_to_string(&caller_layout)?, caller_layout_before);
                assert_eq!(fs::read_to_string(&main_layout).ok(), original_layout);
                e.history(true);
                assert_eq!(fs::read_to_string(&main)?, updated);
                assert_eq!(fs::read_to_string(&caller)?, caller_updated);
                assert_eq!(fs::read_to_string(&closed_caller)?, closed_caller_updated);
                assert_eq!(fs::read_to_string(&caller_layout)?, caller_layout_after);
                assert!(main_layout.exists(), "redo restores the layout");
                Ok(())
            })??;
            Ok(())
        },
    )
}

#[cfg(windows)]
#[test]
#[ignore = "uses the native Windows GPUI renderer and rust-analyzer"]
fn bp115_reorder_method_parameters_preserves_receiver_and_call() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let manifest = create_cargo_project(dir.path(), "signature-method-calls", ProjectKind::Binary)?;
    let main = manifest
        .parent()
        .context("root")?
        .join("src/main.rs")
        .canonicalize()?;
    let source = "struct Calculator;\nimpl Calculator {\n    fn difference(&self, left: i64, right: i64) -> i64 { left - right }\n}\nfn main() { let calculator = Calculator; assert_eq!(calculator.difference(10, 3), 7); }\n";
    fs::write(&main, source)?;

    let project = CargoProject::open(&manifest)?;
    let target = project.preferred_target(&manifest).context("target")?;
    super::super::run_window_test(
        move |cx| {
            cx.open_window(
                gpui::WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                move |w, cx| {
                    cx.new(|cx| {
                        let mut editor = Editor::new(w, cx);
                        editor.welcome = false;
                        editor.session.project = Some(project);
                        editor.session.target = Some(target);
                        editor
                    })
                },
            )
        },
        move |cx, handle| {
            handle.update(cx, |editor, _, cx| -> Result<()> {
                let document = Document::open_with(&blueprint_infrastructure::storage::Disk, &main)?;
                let method = document
                    .functions
                    .items
                    .iter()
                    .position(|function| function.name.ends_with("::difference"))
                    .context("method difference")?;
                editor.install_document(document, Some(method))?;
                editor.signature(cx);
                editor
                    .panel
                    .signature
                    .as_mut()
                    .context("signature")?
                    .inputs
                    .swap(1, 2);
                editor.save_signature(cx)?;

                let updated = fs::read_to_string(&main)?;
                assert!(
                    updated.contains("difference(&self, right: i64, left: i64)"),
                    "{updated}"
                );
                assert!(
                    updated.contains("calculator.difference(3, 10)"),
                    "{updated}"
                );
                compile_run(&main)?;
                Ok(())
            })??;
            Ok(())
        },
    )
}

#[cfg(windows)]
#[test]
#[ignore = "uses the native Windows GPUI renderer and rust-analyzer"]
fn bp115_incompatible_caller_blocks_save() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let manifest =
        create_cargo_project(dir.path(), "signature-calls-conflict", ProjectKind::Binary)?;
    let main = manifest
        .parent()
        .context("root")?
        .join("src/main.rs")
        .canonicalize()?;
    let source = "fn add(left: i64, right: i64) -> i64 { left + right }\nfn main() { let first = add(1, 2); let second = add(3, 4); assert!(first == 3 && second == 7); }\n";
    fs::write(&main, source)?;

    let project = CargoProject::open(&manifest)?;
    let target = project.preferred_target(&manifest).context("target")?;
    super::super::run_window_test(
        move |cx| {
            cx.open_window(
                gpui::WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                move |w, cx| {
                    cx.new(|cx| {
                        let mut e = Editor::new(w, cx);
                        e.welcome = false;
                        e.session.project = Some(project);
                        e.session.target = Some(target);
                        e
                    })
                },
            )
        },
        move |cx, handle| {
            handle.update(cx, |e, _w, cx| -> Result<()> {
                e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &main)?, Some(0))?;
                e.signature(cx);
                e.panel
                    .signature
                    .as_mut()
                    .context("signature")?
                    .inputs
                    .push(Parameter::new("extra: i64", cx));
                let err = e.save_signature(cx).err().ok_or_else(|| anyhow::anyhow!("Expected the edit to fail"))?.to_string();
                assert!(err.contains("Cannot update"), "{err}");
                assert!(err.contains("signature inspector"), "{err}");
                let conflicts = &e
                    .panel
                    .signature
                    .as_ref()
                    .context("signature")?
                    .call_site_conflicts;
                assert_eq!(conflicts.len(), 2, "{conflicts:?}");
                assert!(conflicts.iter().all(|site| site.contains("main.rs:2:")));
                assert_eq!(fs::read_to_string(&main)?, source);
                Ok(())
            })??;
            Ok(())
        },
    )
}
