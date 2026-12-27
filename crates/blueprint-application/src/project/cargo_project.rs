use std::{
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::CargoInvocation;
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

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CargoAction {
    Check,
    Run,
    Test,
}

impl CargoAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Check => "Check",
            Self::Run => "Run",
            Self::Test => "Test",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CargoTestScope {
    #[default]
    Target,
    Package,
    Workspace,
}

impl CargoTestScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Target => "Target",
            Self::Package => "Package",
            Self::Workspace => "Workspace",
        }
    }
}

/// A user-local Cargo invocation. Environment overrides are deliberately not
/// part of the persisted model, so credentials stay in the process environment.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CargoConfiguration {
    pub name: String,
    pub manifest: PathBuf,
    pub package_id: String,
    pub target_name: String,
    pub target_kind: Vec<String>,
    pub action: CargoAction,
    #[serde(default)]
    pub test_scope: CargoTestScope,
    #[serde(default)]
    pub test_filter: String,
    pub features: Vec<String>,
    /// Cargo options before `--`.
    pub cargo_arguments: Vec<String>,
    /// Program or test-harness arguments after `--`.
    pub program_arguments: Vec<String>,
    pub working_directory: PathBuf,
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
    pub fn target_index(
        &self,
        package_id: &str,
        target_name: &str,
        target_kind: &[String],
    ) -> Option<(usize, usize)> {
        let (package_index, package) = self
            .packages
            .iter()
            .enumerate()
            .find(|(_, package)| package.id == package_id)?;
        let target_index = package
            .targets
            .iter()
            .position(|target| target.name == target_name && target.kind == target_kind)?;
        Some((package_index, target_index))
    }

    pub fn configured_command(&self, config: &CargoConfiguration) -> Result<CargoInvocation> {
        ensure!(
            config.manifest == self.workspace_root.join("Cargo.toml"),
            "Cargo configuration belongs to a different workspace"
        );
        let package = self
            .packages
            .iter()
            .find(|package| package.id == config.package_id)
            .context("Cargo configuration package no longer exists")?;
        let target = package
            .targets
            .iter()
            .find(|target| target.name == config.target_name && target.kind == config.target_kind)
            .context("Cargo configuration target no longer exists")?;
        package.configured_command(target, config)
    }

    pub fn self_run_target(&self, target: &Target) -> Option<PathBuf> {
        (cfg!(windows)
            && target.run_flag().is_some()
            && target.name.eq_ignore_ascii_case("rust-blueprint"))
        .then(|| self.target_directory.join("blueprint-runs"))
    }

    pub fn check_command(&self) -> CargoInvocation {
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

    pub fn is_blueprint_manifest_with(
        manifest: &Path,
        store: &dyn super::cargo_dependencies::ManifestStore,
    ) -> bool {
        Self::has_blueprint_marker(manifest, &|path| store.read(path))
    }

    pub(crate) fn has_blueprint_marker(manifest: &Path, read: &impl Fn(&Path) -> Result<String>) -> bool {
        if manifest.file_name().is_none_or(|name| name != "Cargo.toml") {
            return false;
        }
        let Ok(text) = read(manifest) else {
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

    #[cfg(any(test, feature = "test-support"))]
    pub fn open_blueprint(manifest: &Path) -> Result<Self> {
        Self::open_blueprint_with(manifest, CargoInvocation::capture_for_test)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn open_blueprint_with(
        manifest: &Path,
        execute: crate::ports::CommandOutput,
    ) -> Result<Self> {
        Self::open_marked_manifest(manifest, execute, |path| Ok(std::fs::read_to_string(path)?))
    }

    pub fn open_blueprint_using(
        manifest: &Path,
        execute: crate::ports::CommandOutput,
        store: &dyn super::cargo_dependencies::ManifestStore,
    ) -> Result<Self> {
        Self::open_marked_manifest(manifest, execute, |path| store.read(path))
    }

    fn open_marked_manifest(
        manifest: &Path,
        execute: crate::ports::CommandOutput,
        read: impl Fn(&Path) -> Result<String>,
    ) -> Result<Self> {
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
                .any(|dir| Self::has_blueprint_marker(&dir.join("Cargo.toml"), &read)),
            MESSAGE
        );
        let project = Self::open_with(&manifest, execute)?;
        ensure!(
            Self::has_blueprint_marker(&project.workspace_root.join("Cargo.toml"), &read),
            MESSAGE
        );
        Ok(project)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn open(manifest: &Path) -> Result<Self> {
        Self::open_with(manifest, CargoInvocation::capture_for_test)
    }

    pub fn open_with(manifest: &Path, execute: crate::ports::CommandOutput) -> Result<Self> {
        let dir = manifest
            .parent()
            .context("Missing Cargo project directory")?;
        let output = execute(
            cargo_command(dir)
                .args([
                    "metadata",
                    "--format-version",
                    "1",
                    "--no-deps",
                    "--offline",
                    "--manifest-path",
                ])
                .arg(manifest),
        )
        .context("Could not launch Cargo. Install Rust and check PATH.")?;
        ensure!(
            output.success,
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

    /// Searchable picker entries for every Cargo package target in this workspace.
    /// Package-relative paths disambiguate targets when names repeat, and default
    /// workspace members are listed first and explicitly identified.
    pub fn target_choices(&self) -> Vec<(String, (usize, usize))> {
        let mut choices = Vec::new();
        for (package_index, package) in self.packages.iter().enumerate() {
            let default_member = self.workspace_default_members.contains(&package.id);
            let relative_path = package
                .manifest_path
                .parent()
                .and_then(|path| path.strip_prefix(&self.workspace_root).ok())
                .filter(|path| !path.as_os_str().is_empty())
                .map(|path| path.display().to_string());
            let package_label = relative_path.map_or_else(
                || package.name.clone(),
                |path| format!("{} · {path}", package.name),
            );
            for (target_index, target) in package.targets.iter().enumerate() {
                let default_marker = if default_member {
                    " · default member"
                } else {
                    ""
                };
                choices.push((
                    format!(
                        "{} / {} · {}{}",
                        package_label,
                        target.name,
                        target.kind.join(", "),
                        default_marker
                    ),
                    (package_index, target_index),
                ));
            }
        }
        choices.sort_by_key(|(_, (package_index, target_index))| {
            let package = &self.packages[*package_index];
            let target = &package.targets[*target_index];
            (
                !self.workspace_default_members.contains(&package.id),
                package.name.clone(),
                package.manifest_path.clone(),
                target.kind.join(", "),
                target.name.clone(),
            )
        });
        choices
    }
}

impl Package {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn is_http_api(&self) -> bool {
        self.metadata
            .as_ref()
            .and_then(|metadata| metadata.blueprint.template.as_deref())
            == Some("http-api")
    }

    pub fn command(&self, target: &Target) -> Result<CargoInvocation> {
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

    fn configured_command(&self, target: &Target, config: &CargoConfiguration) -> Result<CargoInvocation> {
        ensure!(
            !config
                .cargo_arguments
                .iter()
                .any(|argument| argument == "--"),
            "Put program and test-harness arguments in the Program/test arguments field"
        );
        ensure!(
            config.action != CargoAction::Check || config.program_arguments.is_empty(),
            "Check configurations cannot have program arguments"
        );
        ensure!(
            config.action == CargoAction::Test
                || (config.test_scope == CargoTestScope::Target && config.test_filter.is_empty()),
            "Test scope and test filter only apply to Test configurations"
        );
        ensure!(
            config.test_scope != CargoTestScope::Workspace || config.features.is_empty(),
            "Workspace tests use Cargo arguments such as --all-features instead of package features"
        );
        let dir = self
            .manifest_path
            .parent()
            .context("Missing Cargo package directory")?;
        let mut cargo = cargo_command(dir);
        match config.action {
            CargoAction::Check => {
                cargo.args(["check", "--message-format=json", "--color", "never"]);
                append_target_selection(&mut cargo, target)?;
            }
            CargoAction::Run => {
                let flag = target
                    .run_flag()
                    .context("Run configurations need an executable or example target")?;
                cargo.args(["run", flag, &target.name]);
            }
            CargoAction::Test => {
                cargo.args(["test", "--color", "never"]);
                if config.test_scope == CargoTestScope::Target {
                    append_target_selection(&mut cargo, target)?;
                }
            }
        }
        cargo.args(["--manifest-path"]).arg(&self.manifest_path);
        if config.action == CargoAction::Test && config.test_scope == CargoTestScope::Workspace {
            cargo.arg("--workspace");
        } else {
            cargo.args(["--package", &self.id]);
        }

        let features: std::collections::BTreeSet<_> = if config.action == CargoAction::Test
            && config.test_scope == CargoTestScope::Workspace
        {
            config.features.iter().cloned().collect()
        } else {
            target
                .required_features
                .iter()
                .chain(&config.features)
                .cloned()
                .collect()
        };
        if !features.is_empty() {
            cargo.args([
                "--features",
                &features.into_iter().collect::<Vec<_>>().join(","),
            ]);
        }
        cargo.args(&config.cargo_arguments);
        if config.action == CargoAction::Test && !config.test_filter.is_empty() {
            cargo.arg(&config.test_filter);
        }
        if matches!(config.action, CargoAction::Run | CargoAction::Test) {
            if config.action == CargoAction::Run {
                cargo.arg("--message-format=json");
            }
            cargo.arg("--").args(&config.program_arguments);
        }
        cargo.current_dir(&config.working_directory);
        Ok(cargo)
    }

    pub fn debug_launch(
        &self,
        target: &Target,
        configuration: Option<&CargoConfiguration>,
    ) -> Result<(CargoInvocation, super::DebugTarget)> {
        let mut program = super::DebugTarget {
            name: target.name.clone(),
            package_id: self.id.clone(),
            kinds: target.kind.clone(),
            ..Default::default()
        };
        let Some(config) = configuration.filter(|c| c.action != CargoAction::Check) else {
            ensure!(
                target.run_flag().is_some(),
                "Select a binary, example or specific test to debug"
            );
            return Ok((self.debug_command(target)?, program));
        };
        ensure!(
            config.package_id == self.id
                && config.target_name == target.name
                && config.target_kind == target.kind,
            "Select a configuration for the active target"
        );
        for arg in &config.cargo_arguments {
            let flag = arg.split('=').next().unwrap_or_default();
            ensure!(
                !matches!(
                    flag,
                    "--target-dir"
                        | "--message-format"
                        | "--manifest-path"
                        | "--workspace"
                        | "--package"
                        | "--bin"
                        | "--bins"
                        | "--example"
                        | "--examples"
                        | "--lib"
                        | "--test"
                        | "--tests"
                        | "--all-targets"
                        | "--bench"
                        | "--benches"
                        | "--no-run"
                        | "--doc"
                        | "--all"
                        | "--exclude"
                ) && !arg.starts_with("-p"),
                "Debug controls the Cargo option {flag}. Remove it from Cargo arguments"
            );
        }
        program.is_test = config.action == CargoAction::Test;
        if program.is_test {
            ensure!(
                config.test_scope == CargoTestScope::Target && !config.test_filter.trim().is_empty(),
                "Debug one test by choosing Target scope and entering its full test name"
            );
            ensure!(
                target
                    .kind
                    .iter()
                    .any(|kind| matches!(kind.as_str(), "test" | "lib" | "bin" | "rlib")),
                "Choose a unit or integration test target"
            );
            ensure!(
                !config.test_filter.trim().starts_with('-'),
                "Enter the full test name without command-line flags"
            );
            for option in &config.program_arguments {
                ensure!(
                    matches!(
                        option.as_str(),
                        "--ignored"
                            | "--include-ignored"
                            | "--nocapture"
                            | "--no-capture"
                            | "--show-output"
                            | "--quiet"
                            | "-q"
                    ) || option.starts_with("--test-threads=")
                        || option.starts_with("--color="),
                    "Unsupported argument for a single test: {option}. Put its exact name in Test filter"
                );
            }
            program
                .arguments
                .extend([config.test_filter.trim().to_string(), "--exact".into()]);
        }
        program
            .arguments
            .extend(config.program_arguments.iter().cloned());
        // Reuse Run/Test validation, feature selection and working directory.
        let mut build = config.clone();
        build.test_filter.clear();
        build.program_arguments.clear();
        let configured = self.configured_command(target, &build)?;
        let mut cargo = CargoInvocation::new(configured.directory());
        if program.is_test {
            cargo.args(["test", "--no-run", "--message-format=json"]);
        } else {
            cargo.args(["build", "--color", "never"]);
        }
        cargo.args(
            configured
                .arguments()
                .iter()
                .skip(1)
                .take_while(|arg| *arg != "--"),
        );
        Ok((cargo, program))
    }

    pub fn debug_command(&self, target: &Target) -> Result<CargoInvocation> {
        let dir = self
            .manifest_path
            .parent()
            .context("Missing Cargo package directory")?;
        let mut cargo = cargo_command(dir);
        cargo.arg("build");
        if let Some(flag) = target.run_flag() {
            cargo.args([flag, &target.name]);
        }
        cargo
            .args([
                "--color",
                "never",
                "--message-format=json",
                "--manifest-path",
            ])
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

fn append_target_selection(command: &mut CargoInvocation, target: &Target) -> Result<()> {
    if target.kind.iter().any(|kind| kind == "test") {
        command.args(["--test", &target.name]);
    } else if target.kind.iter().any(|kind| kind == "bench") {
        command.args(["--bench", &target.name]);
    } else if target.kind.iter().any(|kind| kind == "bin") {
        command.args(["--bin", &target.name]);
    } else if target.kind.iter().any(|kind| kind == "example") {
        command.args(["--example", &target.name]);
    } else if target.kind.iter().any(|kind| {
        matches!(
            kind.as_str(),
            "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro"
        )
    }) {
        command.arg("--lib");
    } else {
        anyhow::bail!(
            "Cargo configurations do not support target kind `{}`",
            target.kind.join(", ")
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "cargo_project_tests.rs"]
mod tests;
