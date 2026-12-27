use anyhow::{Context, Result};
use blueprint_application::{Document, files::*, history, project::CargoProject, symbols};
use std::fs;

#[test]
fn directory_history_guards_nested_files_and_rewrites_moved_sources() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let from = dir.path().join("from");
    let to = dir.path().join("to");
    fs::create_dir_all(from.join("assets"))?;
    fs::write(from.join("assets/icon"), [0u8, 255])?;
    fs::write(from.join("mod.rs"), "fn before() {}")?;
    let mut history = history::History::new();
    history.record(
        review_commit(
            &crate::storage::Disk,
            vec![(
                from.join("mod.rs"),
                "fn before() {}".into(),
                "fn after() {}".into(),
            )],
            vec![(from.clone(), to.clone())],
            |_| true,
            "Rename directory",
        )?
        .context("rename")?,
    );
    fs::write(to.join("assets/new"), b"new")?;
    assert!(history.apply(&crate::storage::Disk, false).is_err());
    assert_eq!(fs::read_to_string(to.join("mod.rs"))?, "fn after() {}");
    fs::remove_file(to.join("assets/new"))?;
    history.apply(&crate::storage::Disk, false)?;
    assert_eq!(fs::read_to_string(from.join("mod.rs"))?, "fn before() {}");
    history.apply(&crate::storage::Disk, true)?;
    assert_eq!(fs::read(to.join("assets/icon"))?, [0u8, 255]);
    assert_eq!(fs::read_to_string(to.join("mod.rs"))?, "fn after() {}");
    Ok(())
}

#[test]
fn renaming_and_removing_modules_preserves_rust_names_and_target_root() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let manifest = crate::project::create_cargo_project(
        dir.path(),
        "file_ops",
        crate::project::ProjectKind::Binary,
    )?;
    let project = CargoProject::open(&manifest)?;
    let main = manifest
        .parent()
        .context("Missing root")?
        .join("src/main.rs");
    let mut document = Document::open(&main)?;
    let child = symbols::create_module(&mut document, &main.with_file_name("child.rs"), None)?;
    let original = fs::read(&main)?;
    assert!(
        rename(
            &crate::storage::Disk,
            &project,
            &child.path,
            "moved.rs",
            |preview| {
                assert!(
                    preview.contains("main.rs")
                        && preview.contains("moved.rs")
                        && preview.contains("child.rs")
                );
                false
            }
        )?
        .is_none()
    );
    assert_eq!(fs::read(&main)?, original);
    assert!(child.path.exists() && !child.path.with_file_name("moved.rs").exists());
    let transaction = rename(
        &crate::storage::Disk,
        &project,
        &child.path,
        "moved.rs",
        |_| true,
    )?
    .context("rename cancelled")?;
    let renamed = child.path.with_file_name("moved.rs");
    let mut history = history::History::new();
    history.record(transaction);
    let owner = fs::read_to_string(&main)?;
    assert!(owner.contains("mod child;"));
    assert!(owner.contains("moved.rs"));
    assert!(renamed.exists());
    assert!(
        delete(&crate::storage::Disk, &project, &renamed, |preview| {
            assert!(preview.contains("main.rs") && preview.contains("trash"));
            false
        })?
        .is_none()
    );
    assert_eq!(fs::read_to_string(&main)?, owner);
    assert!(renamed.exists());
    history.record(
        delete(&crate::storage::Disk, &project, &renamed, |_| true)?.context("delete cancelled")?,
    );
    assert!(!renamed.exists());
    assert!(!fs::read_to_string(&main)?.contains("mod child;"));
    fs::write(&renamed, "external")?;
    assert!(history.apply(&crate::storage::Disk, false).is_err());
    assert_eq!(history.undo_len(), 2);
    assert_eq!(fs::read_to_string(&renamed)?, "external");
    fs::remove_file(&renamed)?;
    history.apply(&crate::storage::Disk, false)?;
    assert_eq!(fs::read_to_string(&main)?, owner);
    let moved_bytes = fs::read(&renamed)?;
    fs::write(&renamed, "fn external() {}")?;
    assert!(history.apply(&crate::storage::Disk, false).is_err());
    assert_eq!(fs::read_to_string(&main)?, owner);
    fs::write(&renamed, &moved_bytes)?;
    history.apply(&crate::storage::Disk, false)?;
    assert_eq!(fs::read(&main)?, original);
    assert_eq!(fs::read(&child.path)?, moved_bytes);
    history.apply(&crate::storage::Disk, true)?;
    assert_eq!(fs::read_to_string(&main)?, owner);
    history.apply(&crate::storage::Disk, true)?;
    assert!(!renamed.exists());
    assert!(!fs::read_to_string(&main)?.contains("mod child;"));
    assert!(delete(&crate::storage::Disk, &project, &main, |_| true).is_err());
    Ok(())
}

#[test]
fn folder_creation_connects_mod_rs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let main = dir.path().join("main.rs");
    fs::write(&main, "fn main() {}")?;
    let mut document = Document::open(&main)?;
    let directory = document
        .path
        .parent()
        .context("Missing source directory")?
        .to_owned();
    let module = create_folder_at(&mut document, &directory, "nested")?;
    assert_eq!(
        module.path,
        dir.path().join("nested/mod.rs").canonicalize()?
    );
    assert!(fs::read_to_string(main)?.contains("mod nested;"));
    Ok(())
}
