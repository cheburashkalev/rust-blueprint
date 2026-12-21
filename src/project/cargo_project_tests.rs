use std::fs;

use super::*;

#[test]
fn workspace_target_choices_cover_target_kinds_and_disambiguate_repeated_names() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let manifest = workspace.path().join("Cargo.toml");
    fs::write(
        &manifest,
        "[workspace]\nmembers = [\"crates/core\", \"apps/cli\"]\ndefault-members = [\"crates/core\"]\nresolver = \"3\"\n",
    )?;

    let core = workspace.path().join("crates/core");
    fs::create_dir_all(core.join("src"))?;
    fs::create_dir_all(core.join("examples"))?;
    fs::create_dir_all(core.join("tests"))?;
    fs::write(
        core.join("Cargo.toml"),
        "[package]\nname = \"core-lib\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[features]\nfast = []\n",
    )?;
    fs::write(core.join("src/lib.rs"), "pub fn value() -> i32 { 1 }\n")?;
    fs::write(core.join("src/main.rs"), "fn main() {}\n")?;
    fs::write(core.join("examples/demo.rs"), "fn main() {}\n")?;
    fs::write(core.join("tests/shared.rs"), "#[test] fn works() {}\n")?;

    let cli = workspace.path().join("apps/cli");
    fs::create_dir_all(cli.join("src"))?;
    fs::create_dir_all(cli.join("tests"))?;
    fs::write(
        cli.join("Cargo.toml"),
        "[package]\nname = \"cli\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[features]\nfast = []\n\n[[bin]]\nname = \"worker\"\npath = \"src/worker.rs\"\n",
    )?;
    fs::write(cli.join("src/main.rs"), "fn main() {}\n")?;
    fs::write(
        cli.join("src/worker.rs"),
        "fn main() { let args: Vec<_> = std::env::args().skip(1).collect(); assert_eq!(args, [\"--message-format=json\", \"two words\"]); }\n",
    )?;
    fs::write(cli.join("tests/shared.rs"), "#[test] fn works() {}\n")?;

    let project = CargoProject::open(&manifest)?;
    let preferred = project.preferred_target(&manifest).context("target")?;
    assert_eq!(project.packages[preferred.0].name, "core-lib");

    let choices = project.target_choices();
    assert!(choices[0].0.contains("default member"), "{choices:?}");
    for (target, kind) in [
        ("core_lib", "lib"),
        ("core-lib", "bin"),
        ("demo", "example"),
        ("shared", "test"),
        ("worker", "bin"),
    ] {
        assert!(
            choices
                .iter()
                .any(|(label, _)| { label.contains(&format!("/ {target} · {kind}")) }),
            "Missing {kind} target {target}: {choices:?}"
        );
    }
    let shared_tests: Vec<_> = choices
        .iter()
        .filter(|(label, _)| label.contains("/ shared · test"))
        .collect();
    assert_eq!(shared_tests.len(), 2, "{choices:?}");
    let core_path = std::path::Path::new("crates").join("core");
    let cli_path = std::path::Path::new("apps").join("cli");
    assert!(shared_tests[0].0.contains(&core_path.display().to_string()));
    assert!(shared_tests[0].0.contains("default member"));
    assert!(shared_tests[1].0.contains(&cli_path.display().to_string()));
    assert_ne!(shared_tests[0].0, shared_tests[1].0);

    let cli = project
        .packages
        .iter()
        .find(|package| package.name == "cli")
        .context("cli package")?;
    let worker_index = project
        .target_index(cli.id(), "worker", &["bin".into()])
        .context("worker target")?;
    let worker = &project.packages[worker_index.0].targets[worker_index.1];
    let working_directory = workspace.path().join("apps/cli").canonicalize()?;
    let run = CargoConfiguration {
        name: "cli with args".into(),
        manifest: project.workspace_root.join("Cargo.toml"),
        package_id: cli.id().to_owned(),
        target_name: worker.name.clone(),
        target_kind: worker.kind.clone(),
        action: CargoAction::Run,
        test_scope: CargoTestScope::Target,
        test_filter: String::new(),
        features: vec!["fast".into()],
        cargo_arguments: vec!["--quiet".into()],
        program_arguments: vec!["--message-format=json".into(), "two words".into()],
        working_directory: working_directory.clone(),
    };
    let mut command = project.configured_command(&run)?;
    command.env("CARGO_NET_OFFLINE", "true");
    let arguments: Vec<_> = command
        .get_args()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    let separator = arguments
        .iter()
        .position(|argument| argument == "--")
        .context("program argument separator")?;
    assert!(arguments[..separator].contains(&"--message-format=json".into()));
    assert!(arguments[..separator].contains(&"--quiet".into()));
    assert!(arguments[separator + 1..].contains(&"--message-format=json".into()));
    assert!(arguments[separator + 1..].contains(&"two words".into()));
    assert_eq!(command.get_current_dir(), Some(working_directory.as_path()));
    let persisted = serde_json::to_value(&run)?;
    assert!(persisted.get("environment").is_none());

    let core = project
        .packages
        .iter()
        .find(|package| package.name == "core-lib")
        .context("core package")?;
    let shared = core
        .targets
        .iter()
        .find(|target| target.name == "shared" && target.kind.iter().any(|kind| kind == "test"))
        .context("shared integration test")?;
    let test = CargoConfiguration {
        action: CargoAction::Test,
        package_id: core.id().to_owned(),
        target_name: shared.name.clone(),
        target_kind: shared.kind.clone(),
        program_arguments: vec!["works".into()],
        ..run.clone()
    };
    let command = project.configured_command(&test)?;
    let arguments: Vec<_> = command
        .get_args()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    assert!(arguments.iter().any(|argument| argument == "--test"));
    assert!(arguments.iter().any(|argument| argument == "shared"));
    assert!(arguments.iter().any(|argument| argument == "works"));
    let mut command = project.configured_command(&test)?;
    command.env("CARGO_NET_OFFLINE", "true");
    let output = command.output()?;
    ensure!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    ensure!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );

    let package_test = CargoConfiguration {
        test_scope: CargoTestScope::Package,
        test_filter: "works".into(),
        action: CargoAction::Test,
        program_arguments: Vec::new(),
        ..test.clone()
    };
    let mut command = project.configured_command(&package_test)?;
    command.env("CARGO_NET_OFFLINE", "true");
    let output = command.output()?;
    ensure!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let workspace_test = CargoConfiguration {
        test_scope: CargoTestScope::Workspace,
        test_filter: "works".into(),
        features: Vec::new(),
        ..package_test
    };
    let mut command = project.configured_command(&workspace_test)?;
    let arguments: Vec<_> = command
        .get_args()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    assert!(arguments.iter().any(|argument| argument == "--workspace"));
    assert!(!arguments.iter().any(|argument| argument == "--package"));
    command.env("CARGO_NET_OFFLINE", "true");
    let output = command.output()?;
    ensure!(
        output.status.success()
            && String::from_utf8_lossy(&output.stdout)
                .matches("1 passed")
                .count()
                == 2,
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let library = core
        .targets
        .iter()
        .find(|target| target.kind.iter().any(|kind| kind == "lib"))
        .context("library target")?;
    let check = CargoConfiguration {
        name: "check library".into(),
        package_id: core.id().to_owned(),
        target_name: library.name.clone(),
        target_kind: library.kind.clone(),
        action: CargoAction::Check,
        cargo_arguments: vec!["--keep-going".into()],
        program_arguments: Vec::new(),
        ..run.clone()
    };
    let command = project.configured_command(&check)?;
    let arguments: Vec<_> = command
        .get_args()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    assert!(arguments.iter().any(|argument| argument == "--lib"));
    assert!(arguments.iter().any(|argument| argument == "--keep-going"));
    assert!(arguments.iter().any(|argument| argument == "--features"));
    assert!(!arguments.iter().any(|argument| argument == "--"));
    let mut command = project.configured_command(&check)?;
    command.env("CARGO_NET_OFFLINE", "true");
    let output = command.output()?;
    ensure!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let output = project.configured_command(&run)?.output()?;
    ensure!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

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
