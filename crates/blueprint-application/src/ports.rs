//! Services supplied by the host. Sessions borrow stateless adapters and own their jobs.
use crate::{
    graph::NodeId,
    plugins::Plugins,
    project::{tracing::TraceMap, *},
};
use anyhow::Result;
use blueprint_domain::{dependencies::CargoSetup, rust_nodes::standard::StandardLibrary};
use std::{path::{Path, PathBuf}};

pub enum Launch {
    Source {
        code: String,
        setup: CargoSetup,
        trace: Option<TraceMap>,
    },
    Check {
        command: CargoInvocation,
        root: PathBuf,
    },
    Cargo {
        command: CargoInvocation,
        root: PathBuf,
        isolated: Option<PathBuf>,
    },
    Trace {
        command: CargoInvocation,
        root: PathBuf,
        target: PathBuf,
        map: TraceMap,
    },
    Debug {
        command: CargoInvocation,
        root: PathBuf,
        target: DebugTarget,
        adapter: PathBuf,
        breakpoints: Vec<DebugBreakpoint>,
        map: TraceMap,
    },
}

pub trait ProjectRunner: Sync {
    fn start(&self, request: Launch) -> Result<RunJob>;
    fn trace_node(&self, frame: &DebugFrame, map: &TraceMap) -> Option<(String, NodeId)>;
    fn safe_hover(&self, expression: &str) -> bool;
    fn pin_value(&self, locals: &[DebugVariable], expression: &str) -> Result<DebugVariable>;
    fn adapter(&self) -> Option<PathBuf>;
    fn adapter_hint(&self) -> String;
    fn install_adapter(&self, cancel: &std::sync::atomic::AtomicBool) -> Result<PathBuf>;
}

/// Runs a prepared Cargo invocation and captures both output streams.
pub type CommandOutput = fn(&CargoInvocation) -> std::io::Result<CargoOutput>;

#[derive(Clone, Copy)]
pub struct Services {
    pub command_output: CommandOutput,
    pub clone_repo: fn(&std::path::Path, &str) -> Result<PathBuf>,
    pub fetch_crates: fn(crate::registry::Request) -> Result<crate::registry::Reply>,
    pub settings: &'static dyn SettingsStore,
    pub documents: &'static dyn DocumentStore,
    pub manifests: &'static dyn crate::project::cargo_dependencies::ManifestStore,
    pub project_artifacts: &'static dyn crate::project::ProjectArtifactStore,
    pub load_library_docs: crate::project::indexing::LoadLibraryDocs,
    pub analyzer: crate::analyzer::session::Connect,
    pub std_source_path: crate::analyzer::session::StdSourcePath,
    pub runner: &'static dyn ProjectRunner,
    pub standard_library: fn() -> Result<StandardLibrary>,
    pub load_plugins: fn() -> Plugins,
}

/// Check the entire batch before writing. Each write must recheck for conflicts.
pub trait DocumentStore: Sync {
    fn read(&self, path: &Path) -> std::io::Result<Vec<u8>>;
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf>;
    fn is_file(&self, path: &Path) -> bool;
    /// This inspection never dereferences a symlink at the requested path.
    fn entry_kind_no_follow(&self, _path: &Path) -> std::io::Result<EntryKind> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    fn directory_entries(&self, _path: &Path) -> std::io::Result<Vec<std::ffi::OsString>> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    fn create_directory(&self, _path: &Path) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    fn remove_empty_directory(&self, _path: &Path) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    fn reserve_trash_directory(&self, _root: &Path) -> Result<PathBuf> {
        anyhow::bail!("No project trash adapter")
    }
    /// Recheck that the destination is absent immediately before the native move.
    fn move_to_vacant(&self, _from: &Path, _to: &Path) -> Result<()> {
        anyhow::bail!("No project file movement adapter")
    }
    /// Stage and publish new child artifacts without overwriting existing files.
    /// Roll back only these newly published files if committing the parent fails.
    fn publish_module(
        &self,
        _module: PublishModule<'_>,
        _commit_parent: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        anyhow::bail!("No Rust module publisher")
    }

    fn save_document(&self, request: SaveDocument<'_>) -> Result<()>;
    fn recover_document(&self, identity: &Path, validate: ValidateRecovery) -> Result<()>;
    fn copy_document(&self, request: CopyDocument<'_>, write_view: &mut dyn FnMut(&Path) -> Result<()>) -> Result<PathBuf> {
        let _ = (request, write_view);
        anyhow::bail!("Saving a copy is unsupported by this document store")
    }
    fn check(&self, edit: &crate::history::FileEdit, redo: bool) -> Result<()>;
    fn write(&self, edit: &crate::history::FileEdit, redo: bool) -> Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
    LinkOrSpecial,
}

pub struct PublishModule<'a> {
    pub source_path: &'a Path,
    pub source: &'a [u8],
    pub layout: Option<(&'a Path, &'a [u8])>,
}

/// A single, crash-recoverable source/layout write. The application prepares
/// the bytes; the adapter checks both original files and publishes the pair.
pub type ValidateRecovery = fn(&str, Option<&[u8]>, &[u8]) -> Result<()>;

pub struct CopyDocument<'a> {
    pub parent: &'a Path,
    pub filename: &'a std::ffi::OsStr,
    pub source: &'a str,
    pub layout: Option<&'a [u8]>,
}

pub struct SaveDocument<'a> {
    pub path: &'a Path,
    pub identity: &'a Path,
    pub source_before: &'a str,
    pub source_after: &'a str,
    pub layout_before: Option<&'a [u8]>,
    pub layout_after: &'a [u8],
}

/// The editor owns the JSON schema. The platform resolves paths and writes atomically.
pub trait SettingsStore: Sync {
    /// Runtime location for bundled documentation. In-memory test adapters need not provide it.
    fn executable_directory(&self) -> Option<PathBuf> {
        None
    }
    fn modified_time(&self, _path: &Path) -> Option<std::time::SystemTime> {
        None
    }
    fn load(&self) -> Result<Vec<u8>>;
    fn legacy_recent(&self) -> Option<Vec<PathBuf>>;
    fn save(&self, bytes: &[u8]) -> Result<()>;
}
