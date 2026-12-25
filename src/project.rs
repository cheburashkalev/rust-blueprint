use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::{dependencies::CargoSetup, graph::Graph};

pub mod cargo_dependencies;
mod cargo_project;
pub mod channels;
pub mod custom_types;
mod dap;
pub(crate) mod dap_adapter;
mod diagnostics;
pub mod event_dispatcher;
mod export_cargo;
mod function_asset;
mod indexing;
pub mod lifetime_bounds;
pub mod lifetime_management;
pub(crate) mod projections;
pub mod quick_fix;
pub mod request_events;
pub mod tasks;
pub mod test_generation;
pub mod timers;
pub mod tracing;
pub mod type_resolution;

#[cfg(test)]
#[path = "project/lifetime_integration_tests.rs"]
mod lifetime_integration_tests;

#[cfg(test)]
#[path = "project/field_resolution_e2e_tests.rs"]
mod field_resolution_e2e_tests;

#[cfg(test)]
#[path = "project/event_dispatcher_tests.rs"]
mod event_dispatcher_tests;

#[cfg(test)]
#[path = "project/request_events_tests.rs"]
mod request_events_tests;

#[cfg(test)]
#[path = "project/channels_tests.rs"]
mod channels_tests;

#[cfg(test)]
#[path = "project/timers_tests.rs"]
mod timers_tests;

#[cfg(test)]
#[path = "project/tasks_tests.rs"]
mod tasks_tests;

pub use export_cargo::export_cargo_project;
pub(crate) use function_asset::write_function_source;
mod migration;
pub use migration::migrate_http_project;
pub(crate) mod http_template;
pub mod reverse;
mod runner;
pub mod rust_modules;
pub use cargo_project::{
    CargoAction, CargoConfiguration, CargoProject, CargoTestScope, Dependency as CargoDependency,
    Package as CargoPackage,
};
pub use diagnostics::{Problem, Severity, SourceLocation};
pub use indexing::LibraryIndex;
pub(crate) use runner::run_trace_rustc_wrapper;
#[cfg(feature = "gpui-ui")]
pub(crate) use runner::{recorded_pin_value, safe_hover_expression, trace_node_for_frame};
#[allow(unused_imports)]
pub use runner::{
    CHECK_PASSED, DebugBreakpoint, DebugCommand, DebugFrame, DebugSnapshot, DebugThread,
    DebugVariable, DebugWatch, DebugWatchValue, RunEvent, RunJob, check_cargo, debug_cargo, run,
    run_cargo, run_cargo_interactive, run_cargo_traced, run_traced,
};

/// Notifies the UI thread that a worker has queued an event.
/// Polling frontends may use the unit implementation.
pub trait WakeUi: Send + 'static {
    fn request_repaint(&self);
}
impl WakeUi for () {
    fn request_repaint(&self) {}
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ProjectKind {
    Binary,
    Library,
    HttpApi,
}

#[derive(Deserialize, Serialize)]
struct Document {
    version: u32,
    graph: Graph,
}

pub fn open_with(path: &Path, plugins: &crate::plugins::Plugins) -> Result<Graph> {
    let mut document: Document =
        serde_json::from_slice(&fs::read(path)?).context("Invalid blueprint file")?;
    anyhow::ensure!(
        matches!(document.version, 1 | 2),
        "Unsupported blueprint version {}",
        document.version
    );
    document.graph.validate_saved()?;
    document.graph.cargo.dependencies.validate()?;
    if document.version == 1 {
        document.graph = plugins.migrate(document.graph)?;
    }
    Ok(document.graph)
}

pub fn save(graph: &Graph, path: &Path) -> Result<()> {
    let parent = path.parent().context("Missing project directory")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(
        &mut temporary,
        &Document {
            version: 2,
            graph: graph.clone(),
        },
    )?;
    temporary.flush()?;
    temporary.persist(path)?;
    Ok(())
}

pub fn export(code: &str, parent: &Path, setup: &CargoSetup) -> Result<PathBuf> {
    let dir = tempfile::Builder::new()
        .prefix("blueprint-program-")
        .tempdir_in(parent)?;
    write_project(code, dir.path(), setup)?;
    Ok(dir.keep())
}

#[cfg(test)]
pub(crate) fn test_source_manifest(root: &Path, target: &str) -> Result<()> {
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[package]\nname='graph-fixture'\nversion='0.1.0'\nedition='2024'\nmetadata.rust-blueprint.format=1\n[lib]\npath='{target}'\n"
        ),
    )?;
    Ok(())
}

pub(crate) fn write_project(code: &str, dir: &Path, setup: &CargoSetup) -> Result<()> {
    write_package(dir, "blueprint-program", "main.rs", code, setup)?;
    install_runtime_modules(dir, "main.rs", false)
}

pub fn create_cargo_project(parent: &Path, name: &str, kind: ProjectKind) -> Result<PathBuf> {
    anyhow::ensure!(
        name.chars()
            .all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '-')
            && syn::parse_str::<syn::Ident>(&name.replace('-', "_")).is_ok(),
        "Enter a Cargo package name starting with a letter or underscore"
    );
    let root = parent.join(name);
    let file = if kind == ProjectKind::Library {
        "lib.rs"
    } else {
        "main.rs"
    };
    let staging = tempfile::Builder::new()
        .prefix(".blueprint-project-")
        .tempdir_in(parent)?;
    write_package(staging.path(), name, file, "", &CargoSetup::default())?;
    if kind == ProjectKind::HttpApi {
        http_template::write(staging.path())?;
    } else {
        function_asset::write_example(
            &staging.path().join("src").join(file),
            kind == ProjectKind::Library,
        )?;
    }
    install_runtime_modules(staging.path(), file, true)?;
    fs::create_dir(&root).with_context(|| format!("Could not create {}", root.display()))?;
    let result = fs::rename(staging.path().join("src"), root.join("src"));
    if let Err(error) = result {
        fs::remove_dir(&root)
            .with_context(|| format!("Could not clean up {} after {error}", root.display()))?;
        return Err(error).context("Could not install project sources");
    }
    let manifest = root.join("Cargo.toml");
    if let Err(error) = fs::rename(staging.path().join("Cargo.toml"), &manifest) {
        fs::rename(root.join("src"), staging.path().join("src"))
            .and_then(|()| fs::remove_dir(&root))
            .with_context(|| format!("Could not clean up {} after {error}", root.display()))?;
        return Err(error).context("Could not install Cargo.toml");
    }
    Ok(manifest)
}

fn write_package(dir: &Path, name: &str, file: &str, code: &str, setup: &CargoSetup) -> Result<()> {
    fs::create_dir(dir.join("src"))?;
    let mut manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[package.metadata.rust-blueprint]\nformat = 1\n\n[workspace]\n"
    );
    setup.dependencies.write_manifest(&mut manifest)?;
    if let Some(lock) = &setup.cargo_lock {
        fs::write(dir.join("Cargo.lock"), &lock.content)?;
    }
    fs::write(dir.join("Cargo.toml"), manifest)?;
    fs::write(dir.join("src").join(file), code)?;
    Ok(())
}

fn install_runtime_modules(dir: &Path, root_file: &str, export_types: bool) -> Result<()> {
    let source_dir = dir.join("src");
    let root = source_dir.join(root_file);
    let mut source =
        fs::read_to_string(&root).with_context(|| format!("Could not read {}", root.display()))?;
    let parsed =
        syn::parse_file(&source).with_context(|| format!("Could not parse {}", root.display()))?;
    let modules = [
        "event_dispatcher",
        "request_events",
        "channels",
        "timers",
        "tasks",
    ];
    for module in modules {
        let declared = parsed
            .items
            .iter()
            .any(|item| matches!(item, syn::Item::Mod(declaration) if declaration.ident == module));
        if declared {
            continue;
        }
        if !source.ends_with('\n') {
            source.push('\n');
        }
        source.push_str(&format!("\npub mod {module};\n"));
    }
    if export_types {
        source.push_str(
            "\npub use event_dispatcher::{EventDispatcher, EventListener, SubscriptionId};\n",
        );
        source.push_str(
            "pub use request_events::{ApplicationState, RequestEventDispatcher, RequestEventListener, RequestState, RequestSubscriptionId};\n",
        );
        source.push_str(
            "pub use channels::{ChannelCreateError, ChannelReceiveError, ChannelReceiver, ChannelSendError, ChannelSender};\n",
        );
        source.push_str(
            "pub use timers::{Clock, TestClock, TimerCallback, TimerControl, TimerError, TimerId, TimerScheduler};\n",
        );
        source.push_str(
            "pub use tasks::{CancellationToken, ShutdownReport, TaskHandle, TaskId, TaskManager, TaskOutcome, TaskSpawnError, TaskTimeout};\n",
        );
    }
    fs::write(&root, source).with_context(|| format!("Could not update {}", root.display()))?;
    fs::write(
        source_dir.join("event_dispatcher.rs"),
        include_str!("project/event_dispatcher.rs"),
    )?;
    fs::write(
        source_dir.join("request_events.rs"),
        include_str!("project/request_events.rs"),
    )?;
    fs::write(
        source_dir.join("channels.rs"),
        include_str!("project/channels.rs"),
    )?;
    fs::write(
        source_dir.join("timers.rs"),
        include_str!("project/timers.rs"),
    )?;
    fs::write(
        source_dir.join("tasks.rs"),
        include_str!("project/tasks.rs"),
    )?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn run_program(code: &str, setup: &CargoSetup) -> Result<String> {
    let dir = tempfile::tempdir()?;
    write_project(code, dir.path(), setup)?;
    let mut cargo = cargo_command(dir.path());
    cargo.args(["run", "--quiet", "--target-dir", "target"]);
    if setup.dependencies.is_empty() {
        cargo.arg("--offline");
    }
    if setup.cargo_lock.is_some() {
        cargo.arg("--locked");
    }
    let output = cargo
        .output()
        .context("Could not launch Cargo. Install Rust and check PATH.")?;
    let status = output.status;
    Ok(format!(
        "{}{}\nProcess exited with {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        status
    ))
}

fn cargo_command(dir: &Path) -> Command {
    let mut cargo = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cargo.current_dir(dir);
    hide_console(&mut cargo);
    cargo
}

pub(crate) fn hide_console(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = command;
}

#[cfg(test)]
fn open(path: &Path) -> Result<Graph> {
    open_with(path, &crate::plugins::Plugins::default())
}

#[cfg(test)]
mod api;
#[cfg(test)]
mod tests;
