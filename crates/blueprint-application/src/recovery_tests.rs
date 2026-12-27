use super::*;

// Build both sides with the real serializer so the tests also cover graph
// validation, source ranges, active views and non-default canvas coordinates.
fn make_pair(path: &Path) -> Result<PendingSave> {
    fs::write(path, "fn value() -> i64 { 10 }\n")?;
    let mut doc = Document::open(path)?;
    let mut graph = doc.select_graph(0)?;
    doc.save_graph(0, &graph)?;
    let layout = sidecar_path(path);
    let source_before = doc.source.clone();
    let layout_before = Some(fs::read_to_string(&layout)?);
    let literal = graph
        .nodes
        .values_mut()
        .find(|n| n.value == "10")
        .context("literal")?;
    literal.value = "42".into();
    literal.position = [411., 183.];
    doc.save_view(0, &graph, ([11., 22.], 0.75, None))?;
    assert!(!pending_path(path).exists());
    assert!(doc.source.contains("42"));
    Ok(PendingSave {
        version: 1,
        source_before,
        source_after: doc.source,
        layout_before,
        layout_after: fs::read_to_string(layout)?,
    })
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let source = entry.path();
        let destination = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&source, &destination)?;
        } else {
            fs::copy(source, destination)?;
        }
    }
    Ok(())
}

#[test]
fn recovery_bp183_project_sidecars_open_after_relocation_to_unicode_path() -> Result<()> {
    let source_parent = tempfile::tempdir()?;
    let source_directory = source_parent.path().join("первый каталог");
    fs::create_dir(&source_directory)?;
    let manifest = crate::project::create_cargo_project(
        &source_directory,
        "portable_library",
        crate::project::ProjectKind::Library,
    )?;
    let source_root = manifest.parent().context("Source project root")?;

    let destination_parent = tempfile::tempdir()?;
    let destination = destination_parent.path().join("перенесённая копия");
    copy_tree(source_root, &destination)?;
    let moved_manifest = destination.join("Cargo.toml");
    let project = crate::project::CargoProject::open(&moved_manifest)?;
    assert_eq!(project.packages.len(), 1);

    let source = destination.join("src/lib.rs");
    let document = Document::open(&source)?;
    let graph = document.select_graph(0)?;
    assert!(
        graph
            .notes
            .values()
            .any(|note| note.contains("имя функции"))
    );

    let output = std::process::Command::new("cargo")
        .args(["check", "--offline", "--manifest-path"])
        .arg(moved_manifest)
        .current_dir(destination)
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "Cargo check failed after project relocation:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn interrupted_save_reopens_a_consistent_pair_at_each_boundary() -> Result<()> {
    for phase in 0..=2 {
        for first_save in [false, true] {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("пример.rs");
            let layout = sidecar_path(&path);
            let pending = pending_path(&path);
            let mut pair = make_pair(&path)?;
            if first_save {
                pair.layout_before = None;
            }
            if phase == 0 {
                fs::write(&path, &pair.source_before)?;
            }
            if phase < 2 {
                if let Some(before) = &pair.layout_before {
                    fs::write(&layout, before)?;
                } else {
                    fs::remove_file(&layout)?;
                }
            }
            let expected_source = fs::read(&path)?;
            let lock = pair.publish(&pending)?;
            let mut concurrent = Document::open(&path)?;
            assert!(concurrent.read_only_reason().is_some());
            assert!(concurrent.save_source("fn wrong() {}").is_err());
            assert!(pending.exists());
            drop(lock);
            for _ in 0..2 {
                let doc = Document::open(&path)?;
                assert_eq!(doc.read_only_reason(), None);
                assert_eq!(fs::read(&path)?, expected_source);
                assert!(!pending.exists());
                if phase == 0 {
                    assert_eq!(
                        read_optional(&layout)?.as_deref(),
                        pair.layout_before.as_deref().map(str::as_bytes)
                    );
                } else {
                    assert_eq!(fs::read_to_string(&layout)?, pair.layout_after);
                    assert_eq!(doc.select_camera(0), Some(([11., 22.], 0.75, None)));
                    assert!(
                        doc.select_graph(0)?
                            .nodes
                            .values()
                            .any(|node| node.position == [411., 183.] && node.value == "42")
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn recovery_preserves_external_changes_and_damaged_journals() -> Result<()> {
    for case in ["source", "layout", "truncated", "bad graph", "future"] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("lib.rs");
        let layout = sidecar_path(&path);
        let pending = pending_path(&path);
        let mut pair = make_pair(&path)?;
        match case {
            "source" => fs::write(&path, "fn other() {}\n")?,
            "layout" => fs::write(&layout, "external data")?,
            "bad graph" => {
                fs::write(&layout, pair.layout_before.as_ref().context("before")?)?;
                pair.layout_after = "{}".into();
            }
            "future" => {
                let newer = r#"{"version":999,"views":[]}"#;
                fs::write(&layout, newer)?;
                pair.layout_before = Some(newer.into());
            }
            _ => {}
        }
        drop(pair.publish(&pending)?);
        if case == "truncated" {
            fs::write(&pending, "{")?;
        }
        let snapshot =
            || -> Result<_> { Ok((fs::read(&path)?, fs::read(&layout)?, fs::read(&pending)?)) };
        let before = snapshot()?;
        let mut doc = Document::open(&path)?;
        assert!(doc.read_only_reason().is_some(), "{case}");
        assert!(doc.save_graph(0, &doc.select_graph(0)?).is_err());
        assert_eq!(snapshot()?, before, "{case}");
    }
    Ok(())
}

#[test]
fn newer_format_is_readable_from_rust_and_all_document_writes_are_rejected() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    let layout = sidecar_path(&path);
    let pair = make_pair(&path)?;
    let unknown = r#"{"version":999,"views":{"future":"schema"}}"#;
    fs::write(&layout, unknown)?;
    let mut doc = Document::open(&path)?;
    assert!(
        doc.read_only_reason()
            .is_some_and(|reason| reason.contains("999"))
    );
    let graph = doc.select_graph(0)?;
    assert!(graph.nodes.values().any(|n| n.value == "42"));
    assert!(doc.save_source(&pair.source_before).is_err());
    struct UnexpectedWrite;
    impl crate::ports::DocumentStore for UnexpectedWrite {
        fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> { fs::read(path) }
        fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> { fs::canonicalize(path) }
        fn is_file(&self, path: &Path) -> bool { path.is_file() }
        fn save_document(&self, _: crate::ports::SaveDocument<'_>) -> Result<()> { panic!("read-only save") }
        fn recover_document(&self, _: &Path, _: crate::ports::ValidateRecovery) -> Result<()> { panic!("read-only recovery") }
        fn check(&self, _: &FileEdit, _: bool) -> Result<()> { panic!("read-only transaction") }
        fn write(&self, _: &FileEdit, _: bool) -> Result<()> { panic!("read-only write") }
    }
    assert!(doc.save_type_parameters(&UnexpectedWrite, &pair.source_before).is_err());
    assert!(doc.save_graph(0, &graph).is_err());
    assert!(doc.sidecar_edit(&pair.source_before).is_err());
    assert_eq!(fs::read_to_string(&path)?, pair.source_after);
    assert_eq!(fs::read_to_string(&layout)?, unknown);
    Ok(())
}
