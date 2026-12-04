use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};

use crate::{
    canvas::Canvas,
    compiler::NodeSpans,
    graph::{Graph, NodeId},
    project::SourceLocation,
    project::reverse::{FunctionSettings, Functions},
};

pub(super) struct FunctionView {
    pub graph: Graph,
    pub baseline: Graph,
    pub canvas: Canvas,
}

pub(super) struct RustFile {
    pub path: PathBuf,
    pub identity: PathBuf,
    pub source: String,
    pub disk_source: String,
    pub functions: Functions,
    pub selected: Option<usize>,
    pub views: BTreeMap<usize, FunctionView>,
    pub settings: BTreeMap<usize, SettingsDraft>,
    pub type_drafts: BTreeMap<String, super::types::TypeDraft>,
    pub(super) node_spans: BTreeMap<usize, NodeSpans>,
    pub(super) view_revision: Option<u64>,
    line_starts: Vec<usize>,
}

pub(super) struct SettingsDraft {
    pub original: FunctionSettings,
    pub edited: FunctionSettings,
}

impl SettingsDraft {
    pub fn dirty(&self) -> bool {
        self.original != self.edited
    }
}

impl RustFile {
    pub fn open(path: PathBuf, identity: PathBuf) -> Result<Self> {
        let source = fs::read_to_string(&identity)
            .with_context(|| format!("Could not read {}", path.display()))?;
        let mut file = Self::from_source(path, identity, source)?;
        file.restore_graph_views();
        Ok(file)
    }

    pub(super) fn from_source(path: PathBuf, identity: PathBuf, source: String) -> Result<Self> {
        let functions = Functions::parse(&source)
            .with_context(|| format!("Could not open {}", path.display()))?;
        let selected = functions
            .items
            .iter()
            .position(|f| f.name == "main")
            .or_else(|| {
                functions
                    .items
                    .iter()
                    .position(|function| function.has_body())
            })
            .or_else(|| (!functions.items.is_empty()).then_some(0));
        Ok(Self {
            path,
            identity,
            line_starts: SourceLocation::line_starts(&source),
            disk_source: source.clone(),
            source,
            functions,
            selected,
            views: BTreeMap::new(),
            settings: BTreeMap::new(),
            type_drafts: BTreeMap::new(),
            node_spans: BTreeMap::new(),
            view_revision: None,
        })
    }

    pub fn name(&self) -> &str {
        self.path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Rust file")
    }

    pub fn view(&mut self, index: usize) -> Result<FunctionView> {
        if let Some(view) = self.views.remove(&index) {
            return Ok(view);
        }
        let (mut graph, spans) = self
            .functions
            .items
            .get(index)
            .context("Missing Rust function")?
            .graph_with_spans(&self.source)?;
        self.node_spans.insert(index, spans);
        let canvas = Canvas::arrange_imported(&mut graph);
        Ok(FunctionView {
            baseline: graph.clone(),
            graph,
            canvas,
        })
    }

    pub fn problem_node(&self, location: &SourceLocation) -> Option<NodeId> {
        if self.source != self.disk_source || !location.matches_file(&self.path, &self.identity) {
            return None;
        }
        let index = self.selected?;
        let function = &self.functions.items[index];
        let offset = location.offset(&self.source, &self.line_starts)?;
        if !function.item_range.contains(&offset) || !function.has_body() {
            return None;
        }
        let body = function.body_range()?;
        if offset < body.start {
            return Some(NodeId(0));
        }
        self.node_spans.get(&index)?.node_at(offset - body.start)
    }

    pub fn dirty(&self) -> bool {
        self.source != self.disk_source
            || self.settings.values().any(SettingsDraft::dirty)
            || self
                .type_drafts
                .values()
                .any(super::types::TypeDraft::dirty)
            || self
                .views
                .values()
                .any(|view| source_changed(&view.graph, &view.baseline))
    }

    pub(super) fn preview(
        &self,
        active: Option<&Graph>,
    ) -> Result<crate::app::source::Preview<'_>> {
        use std::borrow::Cow;
        let (code, parsed, updated) = if active.is_some() || self.dirty() {
            let (text, spans) = self.render_with_spans(active, None)?;
            let functions = Functions::parse(&text)?;
            (Cow::Owned(text), Some(functions), spans)
        } else {
            (Cow::Borrowed(self.source.as_str()), None, BTreeMap::new())
        };
        let functions = parsed.as_ref().unwrap_or(&self.functions);
        let mut spans = NodeSpans::default();
        if let Some(index) = self.selected
            && let Some(function) = functions.items.get(index)
        {
            if let Some(body) = function.body_range() {
                spans = updated
                    .get(&index)
                    .or_else(|| self.node_spans.get(&index))
                    .cloned()
                    .unwrap_or_default();
                spans.shift(body.start);
                spans.insert(function.item_range.start..body.start, NodeId(0));
            } else {
                spans.insert(function.item_range.clone(), NodeId(0));
            }
        }
        Ok(crate::app::source::Preview {
            code,
            spans,
            active: self.selected,
            functions: functions
                .items
                .iter()
                .map(|f| f.item_range.clone())
                .collect(),
        })
    }

    pub fn render_excluding(
        &self,
        active: Option<&Graph>,
        excluded: Option<usize>,
    ) -> Result<String> {
        self.render_with_spans(active, excluded)
            .map(|(source, _)| source)
    }

    fn render_with_spans(
        &self,
        active: Option<&Graph>,
        excluded: Option<usize>,
    ) -> Result<(String, BTreeMap<usize, NodeSpans>)> {
        let mut output = self.source.clone();
        let mut spans = BTreeMap::new();
        for (index, function) in self.functions.items.iter().enumerate().rev() {
            if excluded == Some(index) {
                continue;
            }
            let draft = if self.selected == Some(index) && active.is_some() {
                active
            } else {
                self.views
                    .get(&index)
                    .filter(|view| source_changed(&view.graph, &view.baseline))
                    .map(|view| &view.graph)
            };
            if let Some(graph) = draft {
                let (updated, nodes) = function
                    .replace_body_with_spans(&output, graph)
                    .with_context(|| format!("Could not generate {}", function.name))?;
                output = updated;
                spans.insert(index, nodes);
            }
            if let Some(settings) = self
                .settings
                .get(&index)
                .filter(|settings| settings.dirty())
            {
                output = function
                    .replace_settings(output, (&settings.original, &settings.edited))
                    .with_context(|| format!("Could not update {}", function.name))?;
            }
        }
        if self
            .type_drafts
            .values()
            .any(super::types::TypeDraft::dirty)
        {
            let definitions = Functions::parse(&output)?;
            for definition in definitions.types.iter().rev() {
                if let Some(draft) = self
                    .type_drafts
                    .get(&definition.name)
                    .filter(|draft| draft.dirty())
                {
                    let mut replacement = definition
                        .render(&draft.edited)
                        .with_context(|| format!("Could not update {}", definition.name))?;
                    if output.contains("\r\n") {
                        replacement = replacement.replace("\r\n", "\n").replace('\n', "\r\n");
                    }
                    output.replace_range(definition.range.clone(), &replacement);
                }
            }
        }
        Ok((output, spans))
    }

    pub fn save(&mut self, active: Option<&Graph>) -> Result<()> {
        if active.is_none() && !self.dirty() {
            return Ok(());
        }
        let (updated, spans) = self.render_with_spans(active, None)?;
        let functions = Functions::parse(&updated)?;
        self.persist_source(&updated)?;
        self.accept_source_edit(updated.clone(), updated, functions);
        self.node_spans.extend(spans);
        self.settings.clear();
        self.type_drafts.clear();
        for (&index, view) in &mut self.views {
            view.graph
                .set_entry_inputs(self.functions.items[index].entry_inputs.clone());
            view.baseline = view.graph.clone();
        }
        Ok(())
    }

    pub fn append_saved_item(&mut self, item: &str) -> Result<()> {
        let source = format!("{}{item}", self.source);
        let functions = Functions::parse(&source)?;
        let disk = format!("{}{item}", self.disk_source);
        self.persist_source(&disk)?;
        self.accept_source_edit(disk, source, functions);
        Ok(())
    }

    pub fn accept_source_edit(&mut self, disk: String, source: String, functions: Functions) {
        self.disk_source = disk;
        self.line_starts = SourceLocation::line_starts(&source);
        self.source = source;
        self.functions = functions;
    }

    fn persist_source(&self, updated: &str) -> Result<()> {
        persist_checked_source(&self.path, &self.identity, &self.disk_source, updated)
    }

    pub fn replace_draft(
        &mut self,
        source: String,
        functions: Functions,
        selected: Option<usize>,
    ) -> Result<Option<FunctionView>> {
        let mapped_view = selected
            .map(|index| -> Result<_> {
                let (mut graph, spans) = functions.items[index].graph_with_spans(&source)?;
                let canvas = Canvas::arrange_imported(&mut graph);
                Ok((
                    index,
                    spans,
                    FunctionView {
                        baseline: graph.clone(),
                        graph,
                        canvas,
                    },
                ))
            })
            .transpose()?;
        self.node_spans.clear();
        let view = mapped_view.map(|(index, spans, view)| {
            self.node_spans.insert(index, spans);
            view
        });
        self.line_starts = SourceLocation::line_starts(&source);
        self.source = source;
        self.functions = functions;
        self.selected = selected;
        self.views.clear();
        self.settings.clear();
        self.type_drafts.clear();
        Ok(view)
    }
}

pub(super) fn persist_checked_source(
    path: &Path,
    identity: &Path,
    expected: &str,
    updated: &str,
) -> Result<()> {
    ensure!(
        fs::canonicalize(path)? == identity && fs::read_to_string(identity)? == expected,
        "{} changed on disk. Close and reopen the file to load the new version.",
        path.display()
    );
    let directory = identity.parent().context("Missing Rust source directory")?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(updated.as_bytes())?;
    file.as_file()
        .set_permissions(fs::metadata(identity)?.permissions())?;
    file.persist(identity)?;
    Ok(())
}

pub(super) fn identity(path: &Path) -> Result<PathBuf> {
    ensure!(
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("rs")),
        "Choose a .rs file"
    );
    fs::canonicalize(path).with_context(|| format!("Could not open {}", path.display()))
}

pub(super) fn source_changed(graph: &Graph, baseline: &Graph) -> bool {
    graph.links != baseline.links
        || graph.links.iter().any(|link| {
            let current = graph
                .nodes
                .get(&link.from.node)
                .and_then(|node| node.entry_input(link.from.slot))
                .map(|input| input.name.as_str());
            let original = baseline
                .nodes
                .get(&link.from.node)
                .and_then(|node| node.entry_input(link.from.slot))
                .map(|input| input.name.as_str());
            current != original
        })
        || graph.nodes.len() != baseline.nodes.len()
        || graph.nodes.iter().any(|(id, node)| {
            baseline.nodes.get(id).is_none_or(|previous| {
                node.kind != previous.kind
                    || node.match_arms != previous.match_arms
                    || node.syntax != previous.syntax
                    || node.value != previous.value
                    || node.http_handler != previous.http_handler
                    || node.http_raw_json != previous.http_raw_json
                    || node.http_status != previous.http_status
                    || node.json_fields != previous.json_fields
                    || node.local_binding != previous.local_binding
                    || node.loop_label != previous.loop_label
                    || node.function != previous.function
            })
        })
}
