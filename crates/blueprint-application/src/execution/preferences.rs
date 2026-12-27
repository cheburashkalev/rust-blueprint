use crate::{graph::NodeId, project::CargoConfiguration};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Persistent execution preferences. The UI has its own state and flattens
/// this record into the existing settings document for backward compatibility.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExecutionPreferences {
    pub breakpoints: Store,
    pub graph_watches: Vec<GraphWatch>,
    pub expression_watches: Vec<ExpressionWatch>,
    pub next_watch_id: u64,
    pub dap_adapter: Option<PathBuf>,
    pub cargo_configurations: Vec<CargoConfiguration>,
}

impl ExecutionPreferences {
    pub fn allocate_watch_id(&mut self) -> u64 {
        let id = self.next_watch_id.max(1);
        self.next_watch_id = id.saturating_add(1);
        id
    }

    pub fn add_expression_watch(&mut self, expression: &str) -> Result<()> {
        let expression = expression.trim();
        ensure!(!expression.is_empty(), "Enter a Rust expression to watch");
        ensure!(
            !expression.contains(['\n', '\r']),
            "A watch must be a single Rust expression"
        );
        ensure!(
            !self
                .expression_watches
                .iter()
                .any(|watch| watch.expression == expression),
            "This expression is already in Watches"
        );
        let id = self.allocate_watch_id();
        self.expression_watches.push(ExpressionWatch {
            id,
            expression: expression.to_owned(),
        });
        Ok(())
    }

    pub fn remove_watch(&mut self, id: u64) -> bool {
        let existing = self.graph_watches.len() + self.expression_watches.len();
        self.graph_watches.retain(|watch| watch.id != id);
        self.expression_watches.retain(|watch| watch.id != id);
        existing != self.graph_watches.len() + self.expression_watches.len()
    }
}
impl Default for ExecutionPreferences {
    fn default() -> Self {
        Self {
            breakpoints: Default::default(),
            graph_watches: vec![],
            expression_watches: vec![],
            next_watch_id: 1,
            dap_adapter: None,
            cargo_configurations: vec![],
        }
    }
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct GraphTarget {
    pub function_name: String,
    pub occurrence: usize,
    pub node: NodeId,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct GraphWatch {
    pub id: u64,
    pub path: PathBuf,
    pub target: GraphTarget,
    pub slot: usize,
    #[serde(default)]
    pub output: bool,
    #[serde(default)]
    pub trace_node: Option<NodeId>,
    #[serde(default)]
    pub trace_only: bool,
    #[serde(default)]
    pub type_name: Option<String>,
    pub name: String,
    pub expression: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ExpressionWatch {
    pub id: u64,
    pub expression: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Breakpoint {
    pub id: u64,
    pub path: PathBuf,
    /// Zero-based source line.
    pub line: usize,
    pub enabled: bool,
    anchor: LineAnchor,
    #[serde(default)]
    pub unbound_reason: Option<String>,
    #[serde(skip)]
    pub resolved_line: Option<usize>,
    #[serde(skip)]
    pub adapter_message: Option<String>,
    #[serde(default)]
    pub graph_target: Option<GraphTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_message: Option<String>,
}

impl Breakpoint {
    pub fn warning(&self) -> Option<&str> {
        self.unbound_reason.as_deref().or_else(|| {
            if self.enabled && self.resolved_line.is_none() {
                self.adapter_message.as_deref()
            } else {
                None
            }
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Store {
    next_id: u64,
    breakpoints: Vec<Breakpoint>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
struct LineAnchor {
    line: String,
    before: String,
    after: String,
}

impl Store {
    pub fn all(&self) -> &[Breakpoint] {
        &self.breakpoints
    }

    pub fn at(&self, path: &Path, line: usize) -> Option<&Breakpoint> {
        let path = path.to_owned();
        self.breakpoints.iter().find(|breakpoint| {
            breakpoint.path == path
                && breakpoint.line == line
                && breakpoint.graph_target.is_none()
                && breakpoint.unbound_reason.is_none()
        })
    }

    pub fn graph_at(
        &self,
        path: &Path,
        function_name: &str,
        occurrence: usize,
        node: NodeId,
    ) -> Option<&Breakpoint> {
        let path = path.to_owned();
        self.breakpoints.iter().find(|breakpoint| {
            breakpoint.path == path
                && breakpoint.graph_target.as_ref().is_some_and(|target| {
                    target.function_name == function_name
                        && target.occurrence == occurrence
                        && target.node == node
                })
        })
    }

    /// Toggle a source breakpoint at a zero-based line. Returns `true` when a
    /// breakpoint was added and `false` when an existing one was removed.
    pub fn toggle(&mut self, path: &Path, line: usize, source: &str) -> Result<bool> {
        let path = path.to_owned();
        if let Some(index) = self.breakpoints.iter().position(|breakpoint| {
            breakpoint.path == path && breakpoint.line == line && breakpoint.graph_target.is_none()
        }) {
            if self.breakpoints[index].unbound_reason.is_some() {
                let anchor = LineAnchor::capture(source, line)
                    .with_context(|| format!("Source line {} no longer exists", line + 1))?;
                let breakpoint = &mut self.breakpoints[index];
                breakpoint.anchor = anchor;
                breakpoint.unbound_reason = None;
                breakpoint.resolved_line = None;
                breakpoint.adapter_message = None;
                return Ok(true);
            }
            self.breakpoints.remove(index);
            return Ok(false);
        }

        let anchor = LineAnchor::capture(source, line)
            .with_context(|| format!("Source line {} no longer exists", line + 1))?;
        let id = self.allocate_id();
        self.breakpoints.push(Breakpoint {
            id,
            path,
            line,
            enabled: true,
            anchor,
            unbound_reason: None,
            resolved_line: None,
            adapter_message: None,
            graph_target: None,
            condition: None,
            hit_condition: None,
            log_message: None,
        });
        Ok(true)
    }

    /// Toggle a breakpoint attached to a visual graph node. The node identity
    /// is persisted separately from its generated Rust line so edits to other
    /// nodes do not silently move the breakpoint.
    pub fn toggle_graph(&mut self, path: &Path, target: GraphTarget) -> bool {
        let path = path.to_owned();
        if let Some(index) = self.breakpoints.iter().position(|breakpoint| {
            breakpoint.path == path && breakpoint.graph_target.as_ref() == Some(&target)
        }) {
            self.breakpoints.remove(index);
            return false;
        }
        let id = self.allocate_id();
        self.breakpoints.push(Breakpoint {
            id,
            path,
            // Graph targets resolve this to an executable line when a debug
            // build starts. This placeholder is never shown in the gutter.
            line: 0,
            enabled: true,
            anchor: LineAnchor::default(),
            unbound_reason: None,
            resolved_line: None,
            adapter_message: None,
            graph_target: Some(target),
            condition: None,
            hit_condition: None,
            log_message: None,
        });
        true
    }

    pub fn set_enabled(&mut self, id: u64, enabled: bool) -> bool {
        let Some(breakpoint) = self.breakpoints.iter_mut().find(|item| item.id == id) else {
            return false;
        };
        breakpoint.enabled = enabled;
        true
    }

    pub fn set_details(
        &mut self,
        id: u64,
        condition: String,
        hit_condition: String,
        log_message: String,
    ) -> Result<()> {
        let breakpoint = self
            .breakpoints
            .iter_mut()
            .find(|item| item.id == id)
            .context("Breakpoint no longer exists")?;
        breakpoint.condition = nonempty(condition);
        breakpoint.hit_condition = nonempty(hit_condition);
        breakpoint.log_message = nonempty(log_message);
        breakpoint.resolved_line = None;
        breakpoint.adapter_message = None;
        Ok(())
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.breakpoints.len();
        self.breakpoints.retain(|breakpoint| breakpoint.id != id);
        self.breakpoints.len() != before
    }

    pub fn move_to(&mut self, id: u64, path: &Path, line: usize, source: &str) -> Result<()> {
        let path = path.to_owned();
        ensure!(
            !self.breakpoints.iter().any(|item| {
                item.id != id
                    && item.path == path
                    && item.line == line
                    && item.graph_target.is_none()
                    && item.unbound_reason.is_none()
            }),
            "A breakpoint already exists at line {}",
            line + 1
        );
        let anchor = LineAnchor::capture(source, line)
            .with_context(|| format!("Source line {} no longer exists", line + 1))?;
        let breakpoint = self
            .breakpoints
            .iter_mut()
            .find(|item| item.id == id)
            .context("Breakpoint no longer exists")?;
        breakpoint.path = path;
        breakpoint.line = line;
        breakpoint.anchor = anchor;
        breakpoint.graph_target = None;
        breakpoint.unbound_reason = None;
        breakpoint.resolved_line = None;
        breakpoint.adapter_message = None;
        Ok(())
    }

    /// Reattach saved source breakpoints after the file has changed. A unique
    /// matching line is moved; a deleted or ambiguous line remains visible as
    /// unbound until the user moves or removes it.
    pub fn reconcile(&mut self, path: &Path, source: &str) {
        let path = path.to_owned();
        for breakpoint in self
            .breakpoints
            .iter_mut()
            .filter(|item| item.path == path && item.graph_target.is_none())
        {
            match breakpoint.anchor.resolve(source, breakpoint.line) {
                Some(line) => {
                    if line != breakpoint.line {
                        breakpoint.line = line;
                        breakpoint.resolved_line = None;
                        breakpoint.adapter_message = None;
                    }
                    breakpoint.anchor = LineAnchor::capture(source, line).unwrap_or_default();
                    breakpoint.unbound_reason = None;
                }
                None => {
                    breakpoint.resolved_line = None;
                    breakpoint.adapter_message = None;
                    breakpoint.unbound_reason =
                        Some("The source line was removed or is ambiguous after the edit".into());
                }
            }
        }
    }

    pub fn set_adapter_location(
        &mut self,
        id: u64,
        resolved_line: Option<usize>,
        message: Option<String>,
    ) -> bool {
        let Some(breakpoint) = self.breakpoints.iter_mut().find(|item| item.id == id) else {
            return false;
        };
        breakpoint.resolved_line = resolved_line;
        breakpoint.adapter_message = message;
        true
    }

    pub fn set_unbound_reason(&mut self, id: u64, reason: Option<String>) {
        if let Some(breakpoint) = self.breakpoints.iter_mut().find(|item| item.id == id) {
            breakpoint.unbound_reason = reason;
            if breakpoint.unbound_reason.is_some() {
                breakpoint.resolved_line = None;
                breakpoint.adapter_message = None;
            }
        }
    }

    fn allocate_id(&mut self) -> u64 {
        let minimum = self
            .breakpoints
            .iter()
            .map(|item| item.id)
            .max()
            .unwrap_or_default()
            .saturating_add(1);
        self.next_id = self.next_id.max(minimum).max(1);
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }
}

fn nonempty(value: String) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

impl LineAnchor {
    fn capture(source: &str, line: usize) -> Option<Self> {
        let lines = source_lines(source);
        let text = lines.get(line)?;
        let before = (0..line)
            .rev()
            .find_map(|index| {
                let line = normalize(&lines[index]);
                (!line.is_empty()).then_some(line)
            })
            .unwrap_or_default();
        let after = (line + 1..lines.len())
            .find_map(|index| {
                let line = normalize(&lines[index]);
                (!line.is_empty()).then_some(line)
            })
            .unwrap_or_default();
        Some(Self {
            line: normalize(text),
            before,
            after,
        })
    }

    fn resolve(&self, source: &str, old_line: usize) -> Option<usize> {
        let lines = source_lines(source);
        let old_line_matches = lines
            .get(old_line)
            .is_some_and(|line| normalize(line) == self.line);

        let candidates: Vec<_> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| normalize(line) == self.line)
            .map(|(line, _)| line)
            .collect();
        match candidates.as_slice() {
            [] => None,
            [line] => Some(*line),
            _ => {
                let ranked: Vec<_> = candidates
                    .iter()
                    .map(|line| (*line, self.context_score(&lines, *line)))
                    .collect();
                let best_score = ranked.iter().map(|(_, score)| *score).max()?;
                if best_score == 0 {
                    return old_line_matches.then_some(old_line);
                }
                let mut best = ranked
                    .iter()
                    .filter(|(_, score)| *score == best_score)
                    .map(|(line, _)| *line);
                let line = best.next()?;
                best.next().is_none().then_some(line)
            }
        }
    }

    fn context_score(&self, lines: &[String], line: usize) -> u8 {
        let before = (0..line)
            .rev()
            .find_map(|index| {
                let value = normalize(&lines[index]);
                (!value.is_empty()).then_some(value)
            })
            .unwrap_or_default();
        let after = (line + 1..lines.len())
            .find_map(|index| {
                let value = normalize(&lines[index]);
                (!value.is_empty()).then_some(value)
            })
            .unwrap_or_default();
        u8::from(before == self.before && !self.before.is_empty())
            + u8::from(after == self.after && !self.after.is_empty())
    }
}

fn source_lines(source: &str) -> Vec<String> {
    let starts = crate::project::SourceLocation::line_starts(source);
    starts
        .iter()
        .enumerate()
        .map(|(line, start)| {
            let end = starts.get(line + 1).copied().unwrap_or(source.len());
            source[*start..end]
                .trim_end_matches(['\r', '\n'])
                .to_owned()
        })
        .collect()
}

fn normalize(line: &str) -> String {
    line.trim()
        .strip_prefix('\u{feff}')
        .unwrap_or(line.trim())
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

use crate::{
    Document,
    ports::{DocumentStore, EntryKind, ProjectRunner},
    project::{
        CargoAction, CargoTestScope, DebugBreakpoint, DebugWatch,
        tracing::{TraceFunction, TraceMap},
    },
    session::EditorSession,
};

pub struct CargoConfigurationDraft<'a> {
    pub name: &'a str,
    pub action: CargoAction,
    pub test_scope: CargoTestScope,
    pub test_filter: &'a str,
    pub features: &'a str,
    pub cargo_arguments: &'a str,
    pub program_arguments: &'a str,
    pub working_directory: &'a str,
}

impl EditorSession {
    pub fn prepare_cargo_configuration(
        &self,
        documents: &dyn DocumentStore,
        draft: CargoConfigurationDraft<'_>,
    ) -> Result<CargoConfiguration> {
        let name = draft.name.trim();
        ensure!(!name.is_empty(), "Enter a configuration name");
        let project = self
            .project
            .as_ref()
            .context("Open a Cargo workspace first")?;
        let (p, t) = self.target.context("Select a Cargo target")?;
        let package = project
            .packages
            .get(p)
            .context("Selected Cargo package no longer exists")?;
        let target = package
            .targets
            .get(t)
            .context("Selected Cargo target no longer exists")?;
        let package_root = package
            .manifest_path
            .parent()
            .context("Missing Cargo package directory")?;
        let working_directory =
            documents.canonicalize(&package_root.join(draft.working_directory.trim()))?;
        ensure!(
            documents.entry_kind_no_follow(&working_directory)? == EntryKind::Directory,
            "Cargo working directory must be an existing folder"
        );
        let configuration = CargoConfiguration {
            name: name.to_owned(),
            manifest: project.workspace_root.join("Cargo.toml"),
            package_id: package.id().to_owned(),
            target_name: target.name.clone(),
            target_kind: target.kind.clone(),
            action: draft.action,
            test_scope: draft.test_scope,
            test_filter: draft.test_filter.trim().to_owned(),
            features: crate::workspace::parse_features(draft.features),
            cargo_arguments: crate::workspace::parse_json_arguments(
                draft.cargo_arguments,
                "Cargo arguments",
            )?,
            program_arguments: crate::workspace::parse_json_arguments(
                draft.program_arguments,
                "Program/test arguments",
            )?,
            working_directory,
        };
        project.configured_command(&configuration)?;
        Ok(configuration)
    }

    pub fn activate_cargo_configuration(
        &mut self,
        configuration: CargoConfiguration,
    ) -> Result<()> {
        let project = self
            .project
            .as_ref()
            .context("Open a Cargo workspace first")?;
        ensure!(
            configuration.manifest == project.workspace_root.join("Cargo.toml"),
            "Configuration belongs to a different workspace"
        );
        let index = project
            .target_index(
                &configuration.package_id,
                &configuration.target_name,
                &configuration.target_kind,
            )
            .context("Configuration target no longer exists")?;
        project.configured_command(&configuration)?;
        self.target = Some(index);
        self.active_cargo_configuration = Some(configuration);
        Ok(())
    }
}

impl ExecutionPreferences {
    pub fn remember_cargo_configuration(&mut self, configuration: CargoConfiguration) {
        self.cargo_configurations.retain(|existing| {
            existing.manifest != configuration.manifest || existing.name != configuration.name
        });
        self.cargo_configurations.push(configuration);
    }

    pub fn resolve_breakpoints(
        &mut self,
        documents: &dyn DocumentStore,
        map: &TraceMap,
        candidates: &[Breakpoint],
        reset_adapter: bool,
    ) -> Vec<DebugBreakpoint> {
        let mut resolved = Vec::new();
        for breakpoint in candidates {
            let result = if let Some(target) = &breakpoint.graph_target {
                graph_breakpoint_location(documents, map, &breakpoint.path, target)
                    .map(|(line, function)| (line, Some((function, target.node))))
            } else {
                Some((breakpoint.line, None))
            };
            if let Some((line, trace_node)) = result {
                self.breakpoints.set_unbound_reason(breakpoint.id, None);
                if reset_adapter {
                    self.breakpoints
                        .set_adapter_location(breakpoint.id, None, None);
                }
                resolved.push(DebugBreakpoint {
                    id: breakpoint.id,
                    path: breakpoint.path.clone(),
                    line,
                    trace_node,
                    condition: breakpoint.condition.clone(),
                    hit_condition: breakpoint.hit_condition.clone(),
                    log_message: breakpoint.log_message.clone(),
                });
            } else {
                self.breakpoints.set_unbound_reason(
                    breakpoint.id,
                    Some("Graph node has no executable Rust source range".into()),
                );
            }
        }
        resolved
    }
}

pub fn graph_breakpoint_location(
    documents: &dyn DocumentStore,
    map: &TraceMap,
    path: &Path,
    target: &GraphTarget,
) -> Option<(usize, String)> {
    let function = graph_function(documents, map, path, target)?;
    let node = function.nodes.iter().find(|node| node.id == target.node)?;
    let source = String::from_utf8(documents.read(path).ok()?).ok()?;
    let prefix = source.get(..node.source_range.start)?;
    Some((
        prefix.bytes().filter(|byte| *byte == b'\n').count(),
        function.id.clone(),
    ))
}

pub fn graph_function_id(
    documents: &dyn DocumentStore,
    map: &TraceMap,
    path: &Path,
    target: &GraphTarget,
) -> Option<String> {
    Some(graph_function(documents, map, path, target)?.id.clone())
}

fn graph_function<'a>(
    documents: &dyn DocumentStore,
    map: &'a TraceMap,
    path: &Path,
    target: &GraphTarget,
) -> Option<&'a TraceFunction> {
    let identity = documents.canonicalize(path).ok();
    let mut functions: Vec<_> = map
        .functions
        .iter()
        .filter(|function| {
            function.name == target.function_name
                && (function.source_path == path
                    || (identity.is_some()
                        && documents.canonicalize(&function.source_path).ok() == identity))
        })
        .collect();
    functions.sort_by_key(|function| function.source_range.start);
    functions.dedup_by_key(|function| function.source_range.start);
    functions.get(target.occurrence).copied()
}

impl ExpressionWatch {
    pub fn as_debug_watch(&self) -> DebugWatch {
        DebugWatch {
            inline_offset: None,
            id: self.id,
            function_id: None,
            name: self.expression.clone(),
            expression: self.expression.clone(),
        }
    }
}
impl EditorSession {
    pub fn graph_target_for_node(&self, node: NodeId) -> Option<(PathBuf, GraphTarget)> {
        let document = self.document.as_ref()?;
        let function = document.functions.items.get(self.function)?;
        let occurrence = document
            .functions
            .items
            .iter()
            .take(self.function)
            .filter(|candidate| candidate.name == function.name && candidate.has_body())
            .count();
        Some((
            document.identity.clone(),
            GraphTarget {
                function_name: function.name.clone(),
                occurrence,
                node,
            },
        ))
    }

    pub fn pin_debug_watches(
        &self,
        map: &crate::project::tracing::TraceMap,
        watches: &[GraphWatch],
        documents: &dyn DocumentStore,
        runner: &dyn ProjectRunner,
    ) -> Vec<crate::project::DebugWatch> {
        let mut graphs = std::collections::BTreeMap::new();
        watches
            .iter()
            .filter(|watch| !watch.trace_only)
            .filter_map(|watch| {
                let function_id = graph_function_id(documents, map, &watch.path, &watch.target)?;
                let pin = crate::graph::Pin {
                    node: watch.target.node,
                    slot: watch.slot,
                };
                let current = self
                    .graph_target_for_node(pin.node)
                    .is_some_and(|(path, target)| path == watch.path && target == watch.target);
                let graph = if current {
                    Some(&self.graph)
                } else {
                    graphs
                        .entry(function_id.clone())
                        .or_insert_with(|| {
                            let other;
                            let doc = match self
                                .document
                                .as_ref()
                                .filter(|doc| doc.identity == watch.path)
                            {
                                Some(doc) => doc,
                                None => {
                                    other = Document::open_with(documents, &watch.path).ok()?;
                                    &other
                                }
                            };
                            let (index, _) = doc
                                .functions
                                .items
                                .iter()
                                .enumerate()
                                .filter(|(_, f)| {
                                    f.name == watch.target.function_name && f.has_body()
                                })
                                .nth(watch.target.occurrence)?;
                            doc.select_graph(index).ok()
                        })
                        .as_ref()
                };
                let inline_offset =
                    graph.and_then(|graph| Self::hover_offset(graph, pin, watch.output, runner));
                Some(crate::project::DebugWatch {
                    inline_offset,
                    id: watch.id,
                    function_id: Some(function_id),
                    name: watch.name.clone(),
                    expression: watch.expression.clone(),
                })
            })
            .collect()
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expression_watches_share_stable_ids_and_reject_bad_text() -> Result<()> {
        let mut prefs = ExecutionPreferences::default();
        assert_eq!(prefs.allocate_watch_id(), 1);
        assert!(prefs.add_expression_watch("   ").is_err());
        assert!(prefs.add_expression_watch("a\nb").is_err());
        prefs.add_expression_watch(" foo() ")?;
        assert!(prefs.add_expression_watch("foo()").is_err());
        let id = prefs.expression_watches[0].id;
        assert_eq!(id, 2);
        assert_eq!(
            prefs.expression_watches[0].as_debug_watch().expression,
            "foo()"
        );
        assert!(prefs.remove_watch(id));
        assert!(!prefs.remove_watch(id));
        assert_eq!(prefs.allocate_watch_id(), 3);
        Ok(())
    }
    #[test]
    fn breakpoint_relocates_when_lines_are_inserted_before_it() -> Result<()> {
        let mut store = Store::default();
        let path = Path::new("demo.rs");
        let original = "fn main() {\n    first();\n    target();\n}\n";
        store.toggle(path, 2, original)?;
        store.reconcile(
            path,
            "fn main() {\n    inserted();\n    first();\n    target();\n}\n",
        );

        assert_eq!(store.all()[0].line, 3);
        assert!(store.all()[0].unbound_reason.is_none());
        Ok(())
    }

    #[test]
    fn breakpoint_becomes_unbound_when_its_source_line_is_removed() -> Result<()> {
        let mut store = Store::default();
        let path = Path::new("demo.rs");
        store.toggle(path, 1, "fn main() {\n    target();\n}\n")?;
        store.reconcile(path, "fn main() {\n    replacement();\n}\n");

        assert!(store.all()[0].unbound_reason.is_some());
        assert_eq!(store.all()[0].line, 1);
        Ok(())
    }

    #[test]
    fn repeated_lines_relocate_with_context_or_remain_unbound_if_ambiguous() -> Result<()> {
        let mut store = Store::default();
        let path = Path::new("demo.rs");
        let original = "fn main() {\n    left();\n    target();\n    right();\n}\n";
        store.toggle(path, 2, original)?;
        store.reconcile(
            path,
            "fn main() {\n    left();\n    target();\n    right();\n    target();\n}\n",
        );
        assert_eq!(store.all()[0].line, 2);

        let mut ambiguous = Store::default();
        ambiguous.toggle(
            path,
            2,
            "fn main() {\n    head();\n    target();\n    tail();\n}\n",
        )?;
        ambiguous.reconcile(
            path,
            "fn main() {\n    inserted();\n    head();\n    target();\n    tail();\n    head();\n    target();\n    tail();\n}\n",
        );
        assert!(ambiguous.all()[0].unbound_reason.is_some());
        Ok(())
    }

    #[test]
    fn enable_move_remove_and_adapter_resolution_are_tracked_by_stable_id() -> Result<()> {
        let mut store = Store::default();
        let path = Path::new("demo.rs");
        store.toggle(path, 1, "fn main() {\n    first();\n    second();\n}\n")?;
        let id = store.all()[0].id;
        assert!(store.set_enabled(id, false));
        assert!(!store.all()[0].enabled);
        store.move_to(id, path, 2, "fn main() {\n    first();\n    second();\n}\n")?;
        assert_eq!(store.all()[0].line, 2);
        assert!(store.set_adapter_location(
            id,
            Some(3),
            Some("The line is shared with the containing statement".into())
        ));
        assert_eq!(store.all()[0].resolved_line, Some(3));
        assert!(store.remove(id));
        assert!(store.all().is_empty());
        Ok(())
    }

    #[test]
    fn settings_round_trip_saved_breakpoints_but_drop_transient_adapter_locations() -> Result<()> {
        let mut store = Store::default();
        let path = Path::new("demo.rs");
        store.toggle(path, 1, "fn main() {\n    target();\n}\n")?;
        let id = store.all()[0].id;
        store.set_enabled(id, false);
        store.set_adapter_location(id, Some(2), Some("resolved".into()));

        let encoded = serde_json::to_vec(&store)?;
        let restored: Store = serde_json::from_slice(&encoded)?;
        assert_eq!(restored.all()[0].id, id);
        assert_eq!(restored.all()[0].path, path);
        assert_eq!(restored.all()[0].line, 1);
        assert!(!restored.all()[0].enabled);
        assert!(restored.all()[0].resolved_line.is_none());
        assert!(restored.all()[0].adapter_message.is_none());
        Ok(())
    }

    #[test]
    fn conditional_hit_and_logpoint_details_round_trip() -> Result<()> {
        let mut store = Store::default();
        let path = Path::new("demo.rs");
        store.toggle(path, 1, "fn main() {\n    target();\n}\n")?;
        let id = store.all()[0].id;
        store.set_details(
            id,
            " value > 2 ".into(),
            ">= 5".into(),
            "value = {value}".into(),
        )?;

        let encoded = serde_json::to_vec(&store)?;
        let restored: Store = serde_json::from_slice(&encoded)?;
        assert_eq!(restored.all()[0].condition.as_deref(), Some("value > 2"));
        assert_eq!(restored.all()[0].hit_condition.as_deref(), Some(">= 5"));
        assert_eq!(
            restored.all()[0].log_message.as_deref(),
            Some("value = {value}")
        );
        Ok(())
    }
}
