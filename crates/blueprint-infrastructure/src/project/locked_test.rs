use super::*;
use std::{fs,process::Command};
use anyhow::{Context,Result};
#[cfg(windows)]
#[test]
fn runs_blueprint_when_cargos_default_executable_is_locked() -> Result<()> {
    use std::{os::windows::fs::OpenOptionsExt, time::Duration};

    use crate::project::{RunEvent, run_cargo};

    let workspace = tempfile::tempdir()?;
    let manifest = workspace.path().join("Cargo.toml");
    fs::write(
        &manifest,
        "[package]\nname = \"rust-blueprint\"\nversion = \"0.1.0\"\nedition = \"2024\"",
    )?;
    let sources = workspace.path().join("src");
    fs::create_dir(&sources)?;
    fs::write(
        sources.join("main.rs"),
        "fn main() { println!(\"child started\"); }",
    )?;

    let mut project = CargoProject::open(&manifest)?;
    let (package, target) = project.preferred_target(&manifest).context("No binary")?;
    project.target_directory = workspace.path().join("target");
    let package = &project.packages[package];
    let target = &package.targets[target];
    let debug = project.target_directory.join("debug");
    fs::create_dir_all(&debug)?;
    let executable = debug.join("rust-blueprint.exe");
    fs::write(&executable, b"original executable")?;
    let locked = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&executable)?;

    let command = || -> Result<Command> {
        let mut cargo = package.command(target)?;
        cargo
            .arg("--offline")
            .env("CARGO_TARGET_DIR", &project.target_directory)
            .env("CARGO_BUILD_BUILD_DIR", &project.target_directory);
        Ok(materialize_cargo(&cargo))
    };
    let baseline = command()?.output()?;
    let stderr = String::from_utf8_lossy(&baseline.stderr);
    assert!(!baseline.status.success());
    assert!(stderr.contains("failed to remove file"), "{stderr}");

    let job = run_cargo(
        command()?,
        project.workspace_root.clone(),
        project.self_run_target(target),
        (),
    )?;
    let mut output = String::new();
    let status = loop {
        match job.events.recv_timeout(Duration::from_secs(30))? {
            RunEvent::Output(line) => output.push_str(&line),
            RunEvent::Problem(_) => {}
            RunEvent::BreakpointResolution { .. } | RunEvent::DebugSnapshot(_) => {}
            RunEvent::Finished(status) => break status?,
        }
    };
    assert!(status.ends_with("exit code: 0"), "{status}\n{output}");
    assert!(
        output.lines().any(|line| line == "child started"),
        "{output}"
    );
    drop(locked);
    assert_eq!(fs::read(executable)?, b"original executable");
    Ok(())
}
