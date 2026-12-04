use std::fs;

use super::*;

#[test]
fn runs_default_binary_in_existing_workspace_member_directory() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let manifest = workspace.path().join("Cargo.toml");
    fs::write(
        &manifest,
        "[workspace]\nmembers = [\"app\"]\nresolver = \"3\"",
    )?;
    let app = workspace.path().join("app");
    fs::create_dir_all(app.join("src/bin"))?;
    fs::write(
        app.join("Cargo.toml"),
        "[package]\nname = \"imported-app\"\nversion = \"0.1.0\"\nedition = \"2024\"\ndefault-run = \"worker\"",
    )?;
    fs::write(
        app.join("src/main.rs"),
        "fn main() { println!(\"wrong binary\"); }",
    )?;
    fs::write(
        app.join("src/bin/worker.rs"),
        "fn main() { println!(\"{}\", std::fs::read_to_string(\"data.txt\").unwrap()); }",
    )?;
    fs::write(app.join("data.txt"), "opened existing workspace")?;

    let project = CargoProject::open(&manifest)?;
    let (package, target) = project
        .preferred_target(&manifest)
        .context("No default target")?;
    let package = &project.packages[package];
    assert!(project.self_run_target(&package.targets[target]).is_none());
    let output = package.command(&package.targets[target])?.output()?;

    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout)?.trim(),
        "opened existing workspace"
    );
    Ok(())
}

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
        Ok(cargo)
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
