use super::Disk;
use anyhow::{Context, Result};
use blueprint_application::project::cargo_dependencies::{
    CargoLibraryBuild, DependencyEdit, DependencyKind, ManifestStore, manage_dependencies,
};
use blueprint_domain::dependencies::Dependency;
use std::{
    fs,
    path::{Path, PathBuf},
};
use toml_edit::DocumentMut;

fn manage(manifest: &Path, edit: Option<&DependencyEdit>) -> Result<CargoLibraryBuild> {
    manage_dependencies(
        manifest.to_owned(),
        edit.cloned(),
        crate::project::command_output,
        &Disk,
        crate::standard::workspace_docs,
        (),
    )?
    .recv()?
}

fn change(manifest: PathBuf, key: &str, dependency: Option<Dependency>) -> DependencyEdit {
    DependencyEdit {
        manifest,
        kind: DependencyKind::Normal,
        target: None,
        key: key.into(),
        package: "semver".into(),
        dependency,
    }
}

#[test]
fn removal_cleans_optional_feature_references_and_cargo_can_resolve() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname='dependency-removal'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nhelper={path='helper',optional=true}\n[features]\ndefault=['dep:helper','helper/extra','helper?/extra']\n",
    )?;
    fs::create_dir(dir.path().join("src"))?;
    fs::write(dir.path().join("src/main.rs"), "fn main() {}")?;
    let manifest = dir.path().join("Cargo.toml");
    let edit = change(manifest.clone(), "helper", None);
    let build = manage(&manifest, Some(&edit))?;
    assert!(build.project.packages[0].dependencies.is_empty());
    assert!(build.index.is_empty());
    assert!(build.issues.is_empty());
    let saved = fs::read_to_string(&manifest)?.parse::<DocumentMut>()?;
    assert!(
        saved["features"]["default"]
            .as_array()
            .context("Missing defaults")?
            .is_empty()
    );
    Ok(())
}

#[test]
fn inherited_registry_edit_is_local_to_member_and_keeps_optional_flag() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::create_dir_all(dir.path().join("member/src"))?;
    let root =
        "[workspace]\nmembers=['member']\nresolver='3'\n[workspace.dependencies]\nsemver='1'\n";
    fs::write(dir.path().join("Cargo.toml"), root)?;
    let manifest = dir.path().join("member/Cargo.toml");
    let source = "[package]\nname='member'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nsemver={workspace=true,optional=true}\n";
    fs::write(dir.path().join("member/src/lib.rs"), "")?;
    let edit = change(
        manifest.clone(),
        "semver",
        Some(Dependency {
            version: "=1.0.28".into(),
            features: vec!["serde".into()],
            default_features: false,
        }),
    );
    fs::write(&manifest, source)?;
    let project = manage(&manifest, Some(&edit))?.project;
    let dependency = &project.packages[0].dependencies[0];
    assert_eq!(dependency.req, "=1.0.28");
    assert_eq!(dependency.features, ["serde"]);
    assert!(!dependency.uses_default_features);
    assert!(dependency.optional);
    assert_eq!(fs::read_to_string(dir.path().join("Cargo.toml"))?, root);
    Ok(())
}

#[test]
fn indexing_existing_project_uses_the_declared_crate_alias() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::create_dir_all(dir.path().join("src"))?;
    fs::create_dir_all(dir.path().join("helper/src"))?;
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname='indexing-project'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nrenamed={package='helper',path='helper',default-features=false,features=['extra']}\n",
    )?;
    fs::write(
        dir.path().join("src/main.rs"),
        "fn main() { println!(\"{}\", renamed::answer()); }",
    )?;
    fs::write(
        dir.path().join("helper/Cargo.toml"),
        "[package]\nname='helper'\nversion='0.1.0'\nedition='2024'\n[features]\ndefault=['hidden']\nhidden=[]\nextra=[]\n",
    )?;
    fs::write(
        dir.path().join("helper/src/lib.rs"),
        "/// Return the answer.\npub fn answer() -> i64 { 42 }\n#[cfg(feature=\"extra\")]\npub fn selected_feature() {}\n#[cfg(feature=\"hidden\")]\npub fn disabled_feature() {}\n",
    )?;
    let build = manage(&dir.path().join("Cargo.toml"), None)?;
    assert!(build.issues.is_empty(), "{:?}", build.issues);
    let library = build
        .index
        .get("renamed")
        .context("Missing renamed library")?;
    assert!(
        library
            .functions
            .iter()
            .any(|function| function.path == "renamed::answer")
    );
    assert!(
        library
            .functions
            .iter()
            .any(|function| function.path == "renamed::selected_feature")
    );
    assert!(
        !library
            .functions
            .iter()
            .any(|function| function.path == "renamed::disabled_feature")
    );
    Ok(())
}

#[test]
fn manifest_write_refuses_to_overwrite_external_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let manifest = dir.path().join("Cargo.toml");
    fs::write(&manifest, "external changes")?;
    assert!(
        Disk.replace(&manifest, "old contents", "new contents")
            .is_err()
    );
    assert_eq!(fs::read_to_string(&manifest)?, "external changes");
    Ok(())
}

#[test]
fn selected_registry_dependency_is_added_updated_and_removed_on_disk() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::create_dir(dir.path().join("src"))?;
    fs::write(dir.path().join("src/main.rs"), "fn main() {}")?;
    let manifest = dir.path().join("Cargo.toml");
    fs::write(
        &manifest,
        "[package]\nname='registry-management'\nversion='0.1.0'\nedition='2024'\n",
    )?;
    let mut edit = change(
        manifest.clone(),
        "versions",
        Some(Dependency {
            version: "=1.0.28".into(),
            features: vec![],
            default_features: true,
        }),
    );
    let added = manage(&manifest, Some(&edit))?;
    let dependency = &added.project.packages[0].dependencies[0];
    assert_eq!(dependency.rename.as_deref(), Some("versions"));
    assert_eq!(dependency.req, "=1.0.28");
    assert!(added.issues.is_empty(), "{:?}", added.issues);
    assert!(added.index.contains_key("versions"));
    edit.dependency = Some(Dependency {
        version: "=1.0.28".into(),
        features: vec!["std".into()],
        default_features: false,
    });
    let updated = manage(&manifest, Some(&edit))?;
    let dependency = &updated.project.packages[0].dependencies[0];
    assert_eq!(dependency.features, ["std"]);
    assert!(!dependency.uses_default_features);
    let valid_manifest = fs::read_to_string(&manifest)?;
    edit.dependency = Some(Dependency {
        version: "=1.0.28".into(),
        features: vec!["does-not-exist".into()],
        default_features: false,
    });
    assert!(manage(&manifest, Some(&edit)).is_err());
    assert_eq!(fs::read_to_string(&manifest)?, valid_manifest);
    edit.dependency = None;
    let removed = manage(&manifest, Some(&edit))?;
    assert!(removed.project.packages[0].dependencies.is_empty());
    assert!(removed.index.is_empty());
    Ok(())
}

#[test]
fn opens_existing_marked_workspace_via_manifest_adapter() -> Result<()> {
    use blueprint_application::project::CargoProject;
    let dir = tempfile::tempdir()?;
    let workspace = dir.path().join("Cargo.toml");
    fs::write(
        &workspace,
        "[workspace]\nmembers = ['member']\nresolver = '3'\n[workspace.metadata.rust-blueprint]\nformat = 1\n",
    )?;
    let member = dir.path().join("member");
    fs::create_dir_all(member.join("src"))?;
    let manifest = member.join("Cargo.toml");
    fs::write(
        &manifest,
        "[package]\nname = 'marker-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    )?;
    fs::write(member.join("src").join("main.rs"), "fn main() {}\n")?;

    assert!(CargoProject::is_blueprint_manifest_with(&workspace, &Disk));
    assert!(!CargoProject::is_blueprint_manifest_with(&manifest, &Disk));
    let project = CargoProject::open_blueprint_using(&manifest, crate::project::command_output, &Disk)?;
    assert_eq!(project.packages[0].name, "marker-fixture");
    let check = project.check_command().output()?;
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );

    let unmarked = "[workspace]\nmembers = ['member']\nresolver = '3'\n";
    fs::write(&workspace, unmarked)?;
    assert!(CargoProject::open_blueprint_using(&manifest, crate::project::command_output, &Disk).is_err());
    assert_eq!(fs::read_to_string(workspace)?, unmarked);
    Ok(())
}
