use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use super::{CargoInvocation, CargoOutput, cargo_command};
use crate::rust_nodes::standard::StandardLibrary;

pub type LibraryIndex = BTreeMap<String, StandardLibrary>;

/// Reads generated documentation; locating and walking files are host operations.
pub type LoadLibraryDocs =
    fn(target: &Path, crate_name: &str, alias: &str, docs_base: &str) -> Result<StandardLibrary>;

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    resolve: Resolution,
}

#[derive(Deserialize)]
struct Resolution {
    nodes: Vec<ResolvedPackage>,
}

#[derive(Deserialize)]
struct ResolvedPackage {
    id: String,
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

pub(super) fn index_workspace_dependencies(
    execute: crate::ports::CommandOutput,
    manifest: &Path,
    project: &super::CargoProject,
    manifests: &dyn super::cargo_dependencies::ManifestStore,
    load_docs: LoadLibraryDocs,
) -> Result<(LibraryIndex, Vec<String>)> {
    let package = project
        .packages
        .iter()
        .find(|package| {
            manifests
                .canonicalize(&package.manifest_path)
                .ok()
                .as_deref()
                == Some(manifest)
        })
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
            load_docs,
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
    load_docs: LoadLibraryDocs,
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
    let url = format!(
        "https://docs.rs/{}/{}/{crate_name}",
        package.name, package.version
    );
    load_docs(target, crate_name, alias, &url)
}

fn checked(
    execute: crate::ports::CommandOutput,
    command: &CargoInvocation,
    message: &str,
) -> Result<CargoOutput> {
    let output = execute(command).with_context(|| message.to_owned())?;
    ensure!(
        output.success,
        "{message}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dependencies::{Dependency, Lockfile},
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
            CargoInvocation::capture_for_test,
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
            CargoInvocation::capture_for_test,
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
