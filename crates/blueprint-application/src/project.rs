#[cfg(any(test, feature = "test-support"))]
use std::{fs, io::Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::{dependencies::CargoSetup, graph::Graph};

pub mod cargo_dependencies;
mod cargo_invocation;
mod clone_source;
pub use clone_source::CloneSource;
pub use cargo_invocation::{CargoInvocation, CargoOutput};
mod cargo_project;
pub mod channels;
pub mod custom_types;
pub mod diagnostics;
pub mod event_dispatcher;
mod function_asset;
pub mod indexing;
pub mod lifetime_bounds;
pub mod lifetime_management;
pub mod projections;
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

pub use function_asset::plan_function_source;
mod migration;
pub use migration::migrate_http_project_using;
pub mod http_template;
pub mod reverse;
pub mod runner;
pub mod rust_modules;
pub use cargo_project::{
    CargoAction, CargoConfiguration, CargoProject, CargoTestScope, Dependency as CargoDependency,
    Package as CargoPackage,
};
pub use diagnostics::{Problem, Severity, SourceLocation};
pub use indexing::LibraryIndex;
pub use runner::*;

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
    Blank,
    Binary,
    Library,
    HttpApi,
}

#[derive(Deserialize, Serialize)]
struct Document {
    version: u32,
    graph: Graph,
}

/// A complete project plan, independent of any destination on disk.
#[derive(Default)]
pub struct ProjectBundle {
    files: std::collections::BTreeMap<PathBuf, Vec<u8>>,
}

impl ProjectBundle {
    pub fn files(&self) -> impl Iterator<Item = (&Path, &[u8])> {
        self.files
            .iter()
            .map(|(path, data)| (path.as_path(), data.as_slice()))
    }

    fn insert(&mut self, path: impl Into<PathBuf>, data: impl Into<Vec<u8>>) {
        self.files.insert(path.into(), data.into());
    }

    fn extend(&mut self, other: Self) {
        self.files.extend(other.files);
    }

    fn text(&self, path: &Path) -> Result<&str> {
        let bytes = self
            .files
            .get(path)
            .with_context(|| format!("Missing {}", path.display()))?;
        Ok(std::str::from_utf8(bytes)?)
    }
}

/// Native project publication/copying and legacy graph writes are host services.
pub trait ProjectArtifactStore: Sync {
    fn install_new(&self, parent: &Path, name: &str, bundle: &ProjectBundle) -> Result<PathBuf>;
    fn publish(&self, parent: &Path, prefix: &str, bundle: &ProjectBundle) -> Result<PathBuf>;
    fn export_workspace(&self, root: &Path, parent: &Path) -> Result<PathBuf>;
    fn save_blueprint(&self, path: &Path, bytes: &[u8]) -> Result<()>;
}

pub fn open_using(
    store: &dyn crate::ports::DocumentStore,
    path: &Path,
    plugins: &crate::plugins::Plugins,
) -> Result<Graph> {
    decode_blueprint(&store.read(path)?, plugins)
}

#[cfg(any(test, feature = "test-support"))]
pub fn open_with(path: &Path, plugins: &crate::plugins::Plugins) -> Result<Graph> {
    decode_blueprint(&fs::read(path)?, plugins)
}

fn decode_blueprint(bytes: &[u8], plugins: &crate::plugins::Plugins) -> Result<Graph> {
    let mut document: Document = serde_json::from_slice(bytes).context("Invalid blueprint file")?;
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

pub fn save_using(graph: &Graph, path: &Path, store: &dyn ProjectArtifactStore) -> Result<()> {
    store.save_blueprint(path, &encode_blueprint(graph)?)
}

fn encode_blueprint(graph: &Graph) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec_pretty(&Document {
        version: 2,
        graph: graph.clone(),
    })?)
}

#[cfg(any(test, feature = "test-support"))]
pub fn save(graph: &Graph, path: &Path) -> Result<()> {
    let parent = path.parent().context("Missing project directory")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(&encode_blueprint(graph)?)?;
    temporary.flush()?;
    temporary.persist(path)?;
    Ok(())
}

pub fn export_using(
    code: &str,
    parent: &Path,
    setup: &CargoSetup,
    store: &dyn ProjectArtifactStore,
) -> Result<PathBuf> {
    store.publish(parent, "blueprint-program-", &plan_program(code, setup)?)
}

#[cfg(test)]
pub fn export(code: &str, parent: &Path, setup: &CargoSetup) -> Result<PathBuf> {
    let dir = tempfile::Builder::new()
        .prefix("blueprint-program-")
        .tempdir_in(parent)?;
    write_project(code, dir.path(), setup)?;
    Ok(dir.keep())
}

#[cfg(any(test, feature = "test-support"))]
pub fn test_source_manifest(root: &Path, target: &str) -> Result<()> {
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[package]\nname='graph-fixture'\nversion='0.1.0'\nedition='2024'\nmetadata.rust-blueprint.format=1\n[lib]\npath='{target}'\n"
        ),
    )?;
    Ok(())
}

pub fn plan_program(code: &str, setup: &CargoSetup) -> Result<ProjectBundle> {
    let mut plan = package_plan("blueprint-program", "main.rs", code, setup)?;
    add_runtime_modules(&mut plan, "main.rs", false)?;
    Ok(plan)
}

#[cfg(any(test, feature = "test-support"))]
pub fn write_project(code: &str, dir: &Path, setup: &CargoSetup) -> Result<()> {
    write_test_bundle(dir, &plan_program(code, setup)?)
}

pub fn create_cargo_project_using(
    parent: &Path,
    name: &str,
    kind: ProjectKind,
    store: &dyn ProjectArtifactStore,
) -> Result<PathBuf> {
    store.install_new(parent, name, &new_project_plan(name, kind)?)
}

/// Validate the Cargo package name before entering the project installation transaction.
pub fn validate_project_name(name: &str) -> Result<()> {
    anyhow::ensure!(
        name.chars()
            .all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '-')
            && syn::parse_str::<syn::Ident>(&name.replace('-', "_")).is_ok(),
        "Enter a Cargo package name starting with a letter or underscore"
    );
    Ok(())
}

fn new_project_plan(name: &str, kind: ProjectKind) -> Result<ProjectBundle> {
    validate_project_name(name)?;
    let file = if kind == ProjectKind::Library {
        "lib.rs"
    } else {
        "main.rs"
    };
    let mut plan = package_plan(name, file, "", &CargoSetup::default())?;
    if kind == ProjectKind::Blank {
        plan.extend(function_asset::plan_function_source(
            Path::new("src/main.rs"),
            "fn main()",
            Graph::empty(),
        )?);
    } else if kind == ProjectKind::HttpApi {
        http_template::populate(&mut plan)?;
    } else {
        plan.extend(function_asset::plan_example(
            &Path::new("src").join(file),
            kind == ProjectKind::Library,
        )?);
    }
    add_runtime_modules(&mut plan, file, true)?;
    Ok(plan)
}

#[cfg(any(test, feature = "test-support"))]
pub fn create_cargo_project(parent: &Path, name: &str, kind: ProjectKind) -> Result<PathBuf> {
    let plan = new_project_plan(name, kind)?;
    let root = parent.join(name);
    fs::create_dir(&root)?;
    write_test_bundle(&root, &plan)?;
    Ok(root.join("Cargo.toml"))
}

#[cfg(any(test, feature = "test-support"))]
fn write_test_bundle(dir: &Path, bundle: &ProjectBundle) -> Result<()> {
    for (path, data) in bundle.files() {
        let file = dir.join(path);
        fs::create_dir_all(file.parent().context("Missing parent directory")?)?;
        fs::write(file, data)?;
    }
    Ok(())
}

fn package_plan(name: &str, file: &str, code: &str, setup: &CargoSetup) -> Result<ProjectBundle> {
    let mut plan = ProjectBundle::default();
    let mut manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[package.metadata.rust-blueprint]\nformat = 1\n\n[workspace]\n"
    );
    setup.dependencies.write_manifest(&mut manifest)?;
    if let Some(lock) = &setup.cargo_lock {
        plan.insert("Cargo.lock", lock.content.as_bytes());
    }
    plan.insert("Cargo.toml", manifest.into_bytes());
    plan.insert(Path::new("src").join(file), code.as_bytes());
    Ok(plan)
}

#[cfg(any(test, feature = "test-support"))]
pub fn install_runtime_modules(dir: &Path, root_file: &str, export_types: bool) -> Result<()> {
    let root = Path::new("src").join(root_file);
    let mut plan = ProjectBundle::default();
    plan.insert(root.clone(), fs::read(dir.join(root))?);
    add_runtime_modules(&mut plan, root_file, export_types)?;
    write_test_bundle(dir, &plan)
}

fn add_runtime_modules(
    plan: &mut ProjectBundle,
    root_file: &str,
    export_types: bool,
) -> Result<()> {
    let source_dir = Path::new("src");
    let root = source_dir.join(root_file);
    let mut source = plan.text(&root)?.to_owned();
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
    plan.insert(root, source.into_bytes());
    plan.insert(
        source_dir.join("event_dispatcher.rs"),
        include_bytes!("project/event_dispatcher.rs").as_slice(),
    );
    plan.insert(
        source_dir.join("request_events.rs"),
        include_bytes!("project/request_events.rs").as_slice(),
    );
    plan.insert(
        source_dir.join("channels.rs"),
        include_bytes!("project/channels.rs").as_slice(),
    );
    plan.insert(
        source_dir.join("timers.rs"),
        include_bytes!("project/timers.rs").as_slice(),
    );
    plan.insert(
        source_dir.join("tasks.rs"),
        include_bytes!("project/tasks.rs").as_slice(),
    );
    Ok(())
}

#[cfg(test)]
pub fn run_program(code: &str, setup: &CargoSetup) -> Result<String> {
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

pub(crate) fn cargo_command(dir: &Path) -> CargoInvocation {
    CargoInvocation::new(dir)
}

#[cfg(test)]
fn open(path: &Path) -> Result<Graph> {
    open_with(path, &crate::plugins::Plugins::default())
}

#[cfg(test)]
mod api;
#[cfg(test)]
mod tests;
