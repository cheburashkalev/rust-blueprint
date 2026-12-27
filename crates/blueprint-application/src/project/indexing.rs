use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::mpsc::{self, Receiver},
    thread,
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use super::{cargo_command, write_project};
use crate::{
    dependencies::{CargoSetup, Lockfile},
    rust_nodes::standard::StandardLibrary,
};

pub type LibraryIndex = BTreeMap<String, StandardLibrary>;

pub struct LibraryBuild {
    pub setup: CargoSetup,
    pub index: LibraryIndex,
    pub documentation_errors: Vec<String>,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    resolve: Resolution,
}

#[derive(Deserialize)]
struct Resolution {
    root: Option<String>,
    nodes: Vec<ResolvedPackage>,
}

#[derive(Deserialize)]
struct ResolvedPackage {
    id: String,
    dependencies: Vec<String>,
    #[serde(default)]
    deps: Vec<DependencyEdge>,
}

#[derive(Deserialize)]
struct DependencyEdge {
    name: String,
    pkg: String,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    version: String,
    targets: Vec<Target>,
    manifest_path: PathBuf,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
}

pub fn index_dependencies(
    execute: crate::ports::CommandOutput,
    setup: CargoSetup,
    context: impl super::WakeUi,
) -> Result<Receiver<Result<LibraryBuild>>> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("cargo-index".into())
        .spawn(move || {
            if tx.send(build_index(execute, setup)).is_ok() {
                context.request_repaint();
            }
        })?;
    Ok(rx)
}

fn build_index(
    execute: crate::ports::CommandOutput,
    mut setup: CargoSetup,
) -> Result<LibraryBuild> {
    let mut index = BTreeMap::new();
    let mut documentation_errors = Vec::new();
    if setup.dependencies.is_empty() {
        setup.cargo_lock = None;
        return Ok(LibraryBuild {
            setup,
            index,
            documentation_errors,
        });
    }
    let dir = tempfile::tempdir()?;
    write_project("fn main() {}\n", dir.path(), &setup)?;
    let metadata = checked(
        execute,
        cargo_command(dir.path()).args([
            "metadata",
            "--format-version",
            "1",
            "--filter-platform",
            "host-tuple",
        ]),
        "Cargo could not resolve dependencies",
    )?;
    let metadata: Metadata = serde_json::from_slice(&metadata.stdout)?;
    let resolved = metadata
        .resolve
        .nodes
        .iter()
        .find(|node| Some(node.id.as_str()) == metadata.resolve.root.as_deref())
        .context("Cargo did not identify the generated package")?;

    let mut versions = BTreeMap::new();
    let mut libraries = Vec::new();
    for (name, _) in setup.dependencies.iter() {
        let package = metadata
            .packages
            .iter()
            .find(|package| package.name == name && resolved.dependencies.contains(&package.id))
            .with_context(|| format!("Cargo did not resolve {name}"))?;
        let target = package
            .targets
            .iter()
            .find(|target| {
                target
                    .kind
                    .iter()
                    .any(|kind| matches!(kind.as_str(), "lib" | "rlib" | "dylib" | "proc-macro"))
            })
            .with_context(|| format!("{name} has no Rust library target"))?;
        versions.insert(name.to_owned(), package.version.clone());
        libraries.push((package, target.name.replace('-', "_")));
    }
    setup.cargo_lock = Some(Lockfile {
        content: std::fs::read_to_string(dir.path().join("Cargo.lock"))
            .context("Cargo did not produce a lockfile")?,
        versions,
    });
    for (package, crate_name) in libraries {
        match index_package(
            execute,
            dir.path(),
            package,
            &crate_name,
            &crate_name,
            &dir.path().join("target"),
        ) {
            Ok(library) => {
                index.insert(package.name.clone(), library);
            }
            Err(error) => documentation_errors.push(format!("{}: {error:#}", package.name)),
        }
    }
    Ok(LibraryBuild {
        setup,
        index,
        documentation_errors,
    })
}

pub(super) fn index_workspace_dependencies(
    execute: crate::ports::CommandOutput,
    manifest: &Path,
    project: &super::CargoProject,
) -> Result<(LibraryIndex, Vec<String>)> {
    let package = project
        .packages
        .iter()
        .find(|package| package.manifest_path.canonicalize().ok().as_deref() == Some(manifest))
        .context("The selected Cargo package is no longer in this workspace")?;
    let mut index = LibraryIndex::new();
    let mut issues = Vec::new();
    if package.dependencies.is_empty() {
        return Ok((index, issues));
    }
    let directory = manifest.parent().context("Missing package directory")?;
    let output = checked(
        execute,
        cargo_command(directory)
            .args([
                "metadata",
                "--format-version",
                "1",
                "--filter-platform",
                "host-tuple",
                "--manifest-path",
            ])
            .arg(manifest),
        "Could not read resolved dependencies",
    )?;
    let metadata: Metadata = serde_json::from_slice(&output.stdout)?;
    let selected = metadata
        .packages
        .iter()
        .find(|candidate| candidate.manifest_path == package.manifest_path)
        .context("Missing selected package in Cargo metadata")?;
    let resolved = metadata
        .resolve
        .nodes
        .iter()
        .find(|node| node.id == selected.id)
        .context("Missing selected Cargo resolution")?;
    let target_directory = project.target_directory.join("blueprint-docs");
    for dependency in &package.dependencies {
        let alias = dependency
            .rename
            .as_deref()
            .unwrap_or(&dependency.name)
            .replace('-', "_");
        let Some(edge) = resolved.deps.iter().find(|edge| edge.name == alias) else {
            continue;
        };
        let Some(library) = metadata
            .packages
            .iter()
            .find(|package| package.id == edge.pkg)
        else {
            continue;
        };
        let Some(target) = library.targets.iter().find(|target| {
            target
                .kind
                .iter()
                .any(|kind| matches!(kind.as_str(), "lib" | "rlib" | "dylib" | "proc-macro"))
        }) else {
            continue;
        };
        let crate_name = target.name.replace('-', "_");
        if index.contains_key(&alias) {
            continue;
        }
        match index_package(
            execute,
            directory,
            library,
            &crate_name,
            &alias,
            &target_directory,
        ) {
            Ok(library) => {
                index.insert(alias, library);
            }
            Err(error) => issues.push(format!("{}: {error:#}", dependency.name)),
        }
    }
    Ok((index, issues))
}

fn index_package(
    execute: crate::ports::CommandOutput,
    dir: &Path,
    package: &Package,
    crate_name: &str,
    alias: &str,
    target: &Path,
) -> Result<StandardLibrary> {
    let specification = format!("{}@{}", package.name, package.version);
    checked(
        execute,
        cargo_command(dir)
            .args(["doc", "--locked", "--no-deps", "--lib", "--target-dir"])
            .arg(target)
            .args(["-p", &specification]),
        "Cargo could not build library documentation",
    )?;
    let root = docs_directory(target, crate_name)?;
    let url = format!(
        "https://docs.rs/{}/{}/{crate_name}",
        package.name, package.version
    );
    crate::rustdoc::load_from(&root, alias, &url)
}

fn checked(
    execute: crate::ports::CommandOutput,
    command: &mut Command,
    message: &str,
) -> Result<Output> {
    let output = execute(command).with_context(|| message.to_owned())?;
    ensure!(
        output.status.success(),
        "{message}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output)
}

fn docs_directory(target: &Path, crate_name: &str) -> Result<std::path::PathBuf> {
    let primary = target.join("doc").join(crate_name);
    if primary.join("index.html").is_file() {
        return Ok(primary);
    }
    for entry in std::fs::read_dir(target)? {
        let candidate = entry?.path().join("doc").join(crate_name);
        if candidate.join("index.html").is_file() {
            return Ok(candidate);
        }
    }
    anyhow::bail!("Rustdoc did not generate an index for {crate_name}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dependencies::Dependency,
        graph::Graph,
        project::{export, open, save},
    };

    #[test]
    fn saved_lockfile_is_used_by_exported_cargo_project() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut graph = Graph::empty();
        graph.cargo.dependencies.insert(
            "semver".into(),
            Dependency {
                version: "1".into(),
                features: Vec::new(),
                default_features: true,
            },
        )?;
        let source = "fn main() { println!(\"{}\", semver::Version::new(1, 2, 3)); }";
        let initial_project = export(source, temp.path(), &graph.cargo)?;
        checked(
            Command::output,
            cargo_command(&initial_project).args(["generate-lockfile", "--offline"]),
            "Could not create test lockfile",
        )?;
        let expected = std::fs::read_to_string(initial_project.join("Cargo.lock"))?;
        graph.cargo.cargo_lock = Some(Lockfile {
            content: expected.clone(),
            versions: BTreeMap::new(),
        });
        let blueprint = temp.path().join("locked.blueprint");
        save(&graph, &blueprint)?;

        let exported = export(source, temp.path(), &open(&blueprint)?.cargo)?;
        assert_eq!(
            std::fs::read_to_string(exported.join("Cargo.lock"))?,
            expected
        );
        let output = checked(
            Command::output,
            cargo_command(&exported).args([
                "run",
                "--offline",
                "--locked",
                "--quiet",
                "--target-dir",
                "target",
            ]),
            "Could not run exported project with its lockfile",
        )?;
        assert_eq!(String::from_utf8(output.stdout)?.trim(), "1.2.3");
        Ok(())
    }
}
