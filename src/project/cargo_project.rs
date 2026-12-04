use std::{
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use super::cargo_command;

#[derive(Deserialize)]
pub struct CargoProject {
    pub workspace_root: PathBuf,
    pub target_directory: PathBuf,
    pub packages: Vec<Package>,
    workspace_default_members: Vec<String>,
}

#[derive(Deserialize)]
pub struct Package {
    id: String,
    pub name: String,
    pub version: String,
    pub manifest_path: PathBuf,
    pub targets: Vec<Target>,
    pub dependencies: Vec<Dependency>,
    default_run: Option<String>,
    #[serde(default)]
    metadata: Option<PackageMetadata>,
}

#[derive(Default, Deserialize)]
struct PackageMetadata {
    #[serde(default, rename = "rust-blueprint")]
    blueprint: BlueprintMetadata,
}

#[derive(Default, Deserialize)]
struct BlueprintMetadata {
    template: Option<String>,
}

#[derive(Deserialize)]
pub struct Target {
    pub name: String,
    pub kind: Vec<String>,
    pub src_path: PathBuf,
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
}

#[derive(Clone, Deserialize)]
pub struct Dependency {
    pub name: String,
    pub rename: Option<String>,
    pub req: String,
    pub kind: Option<String>,
    pub target: Option<String>,
    pub source: Option<String>,
    pub path: Option<PathBuf>,
    pub features: Vec<String>,
    pub uses_default_features: bool,
    pub optional: bool,
}

impl CargoProject {
    pub fn self_run_target(&self, target: &Target) -> Option<PathBuf> {
        (cfg!(windows)
            && target.run_flag().is_some()
            && target.name.eq_ignore_ascii_case(env!("CARGO_PKG_NAME")))
        .then(|| self.target_directory.join("blueprint-runs"))
    }

    pub fn check_command(&self) -> Command {
        let mut command = cargo_command(&self.workspace_root);
        command.args([
            "check",
            "--workspace",
            "--all-targets",
            "--keep-going",
            "--message-format=json",
            "--color",
            "never",
        ]);
        command
    }

    pub(crate) fn is_blueprint_manifest(manifest: &Path) -> bool {
        if manifest.file_name().is_none_or(|name| name != "Cargo.toml") {
            return false;
        }
        let Ok(text) = std::fs::read_to_string(manifest) else {
            return false;
        };
        let Ok(doc) = text.parse::<toml_edit::DocumentMut>() else {
            return false;
        };
        ["package", "workspace"].into_iter().any(|section| {
            let Some(marker) = doc
                .get(section)
                .and_then(|item| item.get("metadata"))
                .and_then(|item| item.get("rust-blueprint"))
            else {
                return false;
            };
            match marker.get("format") {
                Some(version) => version.as_integer() == Some(1),
                None => {
                    section == "package"
                        && marker.get("template").and_then(|v| v.as_str()) == Some("http-api")
                }
            }
        })
    }

    pub(crate) fn open_blueprint(manifest: &Path) -> Result<Self> {
        const MESSAGE: &str = "Choose a project created in Rust Blueprint (File > New Project).";
        let manifest = std::path::absolute(manifest)?;
        ensure!(
            manifest
                .file_name()
                .is_some_and(|name| name == "Cargo.toml"),
            MESSAGE
        );
        ensure!(
            manifest
                .ancestors()
                .skip(1)
                .any(|dir| Self::is_blueprint_manifest(&dir.join("Cargo.toml"))),
            MESSAGE
        );
        let project = Self::open(&manifest)?;
        ensure!(
            Self::is_blueprint_manifest(&project.workspace_root.join("Cargo.toml")),
            MESSAGE
        );
        Ok(project)
    }

    pub fn open(manifest: &Path) -> Result<Self> {
        let dir = manifest
            .parent()
            .context("Missing Cargo project directory")?;
        let output = cargo_command(dir)
            .args([
                "metadata",
                "--format-version",
                "1",
                "--no-deps",
                "--offline",
                "--manifest-path",
            ])
            .arg(manifest)
            .output()
            .context("Could not launch Cargo. Install Rust and check PATH.")?;
        ensure!(
            output.status.success(),
            "Could not open {}\n{}",
            manifest.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).context("Invalid Cargo workspace metadata")
    }

    pub fn preferred_target(&self, manifest: &Path) -> Option<(usize, usize)> {
        self.packages
            .iter()
            .enumerate()
            .filter_map(|(package_index, package)| {
                let (target_index, _) =
                    package
                        .targets
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, target)| {
                            if target.run_flag() == Some("--bin")
                                && package.default_run.as_ref() == Some(&target.name)
                            {
                                0
                            } else if target.run_flag() == Some("--bin") {
                                1
                            } else {
                                2
                            }
                        })?;
                Some((package_index, target_index))
            })
            .min_by_key(|&(package_index, target_index)| {
                let package = &self.packages[package_index];
                (
                    package.manifest_path != manifest,
                    !self.workspace_default_members.contains(&package.id),
                    package.targets[target_index].run_flag() != Some("--bin"),
                )
            })
    }
}

impl Package {
    pub fn is_http_api(&self) -> bool {
        self.metadata
            .as_ref()
            .and_then(|metadata| metadata.blueprint.template.as_deref())
            == Some("http-api")
    }

    pub fn command(&self, target: &Target) -> Result<Command> {
        let dir = self
            .manifest_path
            .parent()
            .context("Missing Cargo package directory")?;
        let mut cargo = cargo_command(dir);
        match target.run_flag() {
            Some(flag) => {
                cargo.args(["run", flag, &target.name]);
            }
            None => {
                cargo.arg("check");
                match target.kind.first().map(String::as_str) {
                    Some("test") => cargo.args(["--test", &target.name]),
                    Some("bench") => cargo.args(["--bench", &target.name]),
                    Some("lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro") => {
                        cargo.arg("--lib")
                    }
                    _ => &mut cargo,
                };
            }
        }
        cargo
            .args(["--color", "never", "--manifest-path"])
            .arg(&self.manifest_path)
            .args(["--package", &self.id]);
        if !target.required_features.is_empty() {
            cargo.args(["--features", &target.required_features.join(",")]);
        }
        Ok(cargo)
    }
}

impl Target {
    pub fn run_flag(&self) -> Option<&'static str> {
        if self.kind.iter().any(|kind| kind == "bin") {
            Some("--bin")
        } else if self.kind.iter().any(|kind| kind == "example") {
            Some("--example")
        } else {
            None
        }
    }
}

#[cfg(test)]
#[path = "cargo_project_tests.rs"]
mod tests;
