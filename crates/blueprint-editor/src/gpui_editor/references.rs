//! Search results keep the original analyzer offsets, independent of table order.
use super::{
    analyzer::ReferenceLocation,
    canvas::Hint,
    dock::{Pane, Zone},
    graphite::{self as theme, Icon, glyph},
    outline::ContextTarget,
    result_ui::*,
    scroll::ScrollArea,
    shell::Command,
    sidebar::Filter,
    *,
};
use anyhow::ensure;
pub(super) use blueprint_application::analysis::references::TypeIdentity;
use blueprint_application::analysis::references::{Access, Connection, GraphReference};
use gpui::{Div, FontWeight, ScrollHandle, div, rgb};
use std::{cell::Cell, collections::BTreeSet, rc::Rc};

mod panel;
mod preview;
#[cfg(test)]
mod tests;
const MINT: u32 = 0x70e0c5;
const VIOLET: u32 = 0xc6aeff;
const SPLIT: f32 = 1240.;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Column {
    #[default]
    Location,
    Access,
    Node,
    Consumer,
    Section,
    Expression,
}
#[derive(Clone)]
struct Origin {
    path: PathBuf,
    function: usize,
    target: ContextTarget,
    query: String,
    offset: usize,
    identity: Option<TypeIdentity>,
}
#[derive(Default)]
pub(super) struct Panel {
    origin: Option<Origin>,
    results: Vec<GraphReference>,
    selected: Option<usize>,
    connection: usize,
    size: Rc<Cell<(f32, f32)>>,
    filter: Filter,
    search: String,
    file: Option<String>,
    function: Option<String>,
    access: Option<Access>,
    flat: bool,
    collapsed: BTreeSet<String>,
    sort: Column,
    descending: bool,
    scroll: ScrollHandle,
    stack: ScrollHandle,
    detail: ScrollHandle,
    previous_height: Option<f32>,
}

fn location(r: &GraphReference) -> String {
    let file = r.file.rsplit('/').next().unwrap_or(&r.file);
    r.site.as_ref().map_or_else(
        || file.into(),
        |s| format!("{file}:{}:{}", s.line, s.column),
    )
}
fn expression(r: &GraphReference) -> &str {
    r.site.as_ref().map_or("", |s| &s.expression)
}
fn consumer(r: &GraphReference) -> (&str, &str) {
    r.connections
        .first()
        .map_or(("", ""), |c| (&c.label, &c.pin))
}
impl Panel {
    pub(super) fn start(
        &mut self,
        path: PathBuf,
        function: usize,
        target: ContextTarget,
        query: String,
        offset: usize,
        identity: Option<TypeIdentity>,
    ) {
        if !self.origin.as_ref().is_some_and(|o| {
            o.path == path && o.target == target && o.query == query && o.function == function
        }) {
            self.filter = Default::default();
            self.search.clear();
            self.file = None;
            self.function = None;
            self.access = None;
        }
        self.origin = Some(Origin {
            path,
            function,
            target,
            query,
            offset,
            identity,
        });
        self.results.clear();
        self.selected = None;
        self.connection = 0;
        self.reset();
    }
    fn reset(&mut self) {
        self.collapsed.clear();
        self.scroll.set_offset(Default::default());
        self.stack.set_offset(Default::default());
    }
    fn matches(&self, r: &GraphReference) -> bool {
        self.file.as_ref().is_none_or(|f| f == &r.file)
            && self
                .function
                .as_ref()
                .is_none_or(|name| name == &r.function_name)
            && (self.search.is_empty()
                || [
                    &r.file,
                    &r.function_name,
                    &r.label,
                    &r.section,
                    &location(r),
                    &format!("#{}", r.node.0),
                    &r.rust_type,
                    r.access.label(),
                    expression(r),
                ]
                .iter()
                .any(|s| s.to_lowercase().contains(&self.search))
                || r.connections.iter().any(|c| {
                    format!("{} {} #{}", c.label, c.pin, c.target.0)
                        .to_lowercase()
                        .contains(&self.search)
                }))
    }
    fn order(&self) -> Vec<usize> {
        let mut rows: Vec<_> = self
            .results
            .iter()
            .enumerate()
            .filter(|(_, r)| self.access.is_none_or(|a| a == r.access) && self.matches(r))
            .map(|(i, _)| i)
            .collect();
        rows.sort_by(|&i, &j| {
            let (a, b) = (&self.results[i], &self.results[j]);
            if !self.flat && self.sort != Column::Location && a.file != b.file {
                return a.file.cmp(&b.file);
            }
            let cmp = match self.sort {
                Column::Location => a.file.cmp(&b.file).then_with(|| {
                    a.site
                        .as_ref()
                        .map(|s| (s.line, s.column))
                        .cmp(&b.site.as_ref().map(|s| (s.line, s.column)))
                }),
                Column::Access => a.access.cmp(&b.access),
                Column::Node => (&a.label, a.node).cmp(&(&b.label, b.node)),
                Column::Consumer => consumer(a).cmp(&consumer(b)),
                Column::Section => a.section.cmp(&b.section),
                Column::Expression => expression(a).cmp(expression(b)),
            };
            if self.descending { cmp.reverse() } else { cmp }
        });
        rows
    }
    fn visible(&self, i: usize) -> bool {
        self.flat || !self.collapsed.contains(&self.results[i].file)
    }
    fn positions(&self, order: &[usize]) -> Vec<(usize, usize)> {
        let mut item = 0;
        let mut out = vec![];
        for (pos, &i) in order.iter().enumerate() {
            if !self.flat && (pos == 0 || self.results[order[pos - 1]].file != self.results[i].file)
            {
                item += 1;
            }
            if self.visible(i) {
                out.push((i, item));
                item += 1;
            }
        }
        out
    }
}

impl Editor {
    pub(super) fn collect_graph_references(
        &mut self,
        locations: Vec<ReferenceLocation>,
    ) -> Result<()> {
        let Some(origin) = &self.references.origin else {
            return Ok(());
        };
        self.references.results = self.session.collect_graph_references(
            self.services.documents,
            locations,
            origin.identity.as_ref(),
        )?;
        self.references.selected = None;
        let state = &mut self.references;
        if !state
            .results
            .iter()
            .any(|r| Some(&r.file) == state.file.as_ref())
        {
            state.file = None;
        }
        if !state
            .results
            .iter()
            .any(|r| Some(&r.function_name) == state.function.as_ref())
        {
            state.function = None;
        }
        if !state.results.iter().any(|r| Some(r.access) == state.access) {
            state.access = None;
        }
        self.show_tab(Tab::References);
        Ok(())
    }

    fn reference_document(&mut self, path: &Path, function: usize) -> Result<()> {
        let here = |e: &Editor| {
            e.session
                .document
                .as_ref()
                .is_some_and(|d| d.identity == path)
                && e.session.function == function
        };
        if !here(self) {
            self.open_source(path, Some(function))?;
        }
        ensure!(
            here(self),
            "Could not open the graph containing this reference"
        );
        Ok(())
    }

    fn focus_reference_node(&mut self, id: NodeId) {
        self.clear_comments();
        self.canvas_state.selection.clear();
        self.selected = Some(id);
        self.frame_selection();
        self.canvas_state.hovered_pin = None;
        if self.settings.dock.zone(Pane::Blueprint) != self.settings.dock.zone(Pane::References) {
            self.reveal_pane(Pane::Blueprint);
        }
    }

    pub(super) fn open_graph_reference(&mut self, index: usize) -> Result<()> {
        let r = self
            .references
            .results
            .get(index)
            .context("Reference expired. Refresh the list.")?;
        let (path, func) = (r.path.clone(), r.function);
        self.reference_document(&path, func)?;
        let r = self
            .references
            .results
            .get(index)
            .context("Refresh references")?;
        let node = self
            .session
            .graph()
            .nodes
            .get(&r.node)
            .context("Node no longer exists. Refresh references.")?;
        ensure!(
            node.display_name() == r.label,
            "Node changed. Refresh references."
        );
        if let Some(s) = &r.site {
            let doc = self.session.document.as_ref().context("Missing document")?;
            let (text, spans) = doc.live_snapshot(func, self.session.graph())?;
            ensure!(
                s.matches(&text) && spans.node_at(s.range.start) == Some(r.node),
                "Source changed. Refresh references."
            );
        }
        let id = r.node;
        self.references.selected = Some(index);
        self.references.connection = 0;
        self.references.detail.set_offset(Default::default());
        if self.references.size.get().0 < SPLIT {
            self.references.stack.scroll_to_top_of_item(1);
        }
        if self.settings.dock.zone(Pane::References) == Zone::Bottom
            && !self.floating.contains_key(&Pane::References)
            && self.settings.bottom_height < 365.
        {
            self.settings.bottom_height = 392.;
        }
        self.focus_reference_node(id);
        Ok(())
    }
    fn step_reference(&mut self, back: bool) -> Result<()> {
        let s = &self.references;
        let positions = s.positions(&s.order());
        let n = positions.len();
        ensure!(n > 0, "No visible references");
        let pos = positions.iter().position(|(i, _)| Some(*i) == s.selected);
        let next = match (pos, back) {
            (Some(i), true) => (i + n - 1) % n,
            (Some(i), false) => (i + 1) % n,
            (None, true) => n - 1,
            _ => 0,
        };
        let (index, item) = positions[next];
        s.scroll.scroll_to_item(item);
        self.open_graph_reference(index)
    }
    fn reference_source(&mut self, index: usize) -> Result<()> {
        self.open_graph_reference(index)?;
        let r = &self.references.results[index];
        let range = r.site.as_ref().context("No source mapping")?.range.clone();
        self.problem.showing = false;
        self.navigate_trace_source(range, Some(r.node));
        Ok(())
    }
    fn reference_origin(&mut self, refresh: bool, cx: &mut Context<Self>) -> Result<()> {
        let o = self
            .references
            .origin
            .clone()
            .context("Find references first")?;
        self.reference_document(&o.path, o.function)?;
        if refresh {
            return self.find_context_references(&o.target, cx);
        }
        match o.target {
            ContextTarget::Local(id) => {
                let node = self
                    .session
                    .graph()
                    .nodes
                    .get(&id)
                    .context("Variable no longer exists")?;
                ensure!(
                    matches!(&node.local_binding,Some(crate::graph::LocalBinding::Named{name,..}) if *name==o.query),
                    "Variable changed. Refresh references."
                );
                self.focus_reference_node(id);
            }
            ContextTarget::Function(i) => {
                let doc = self.session.document.as_ref().context("Missing document")?;
                ensure!(
                    doc.functions
                        .items
                        .get(i)
                        .is_some_and(|f| f.name == o.query),
                    "Function changed. Refresh references."
                );
                self.reference_document(&o.path, i)?;
                if let Some((&id, _)) = self
                    .session
                    .graph()
                    .nodes
                    .iter()
                    .find(|(_, n)| n.kind == Kind::Start)
                {
                    self.focus_reference_node(id);
                }
            }
            _ => {
                let range = o.offset..o.offset + o.query.len();
                ensure!(
                    self.session.live_source()?.get(range.clone()) == Some(&o.query),
                    "Definition changed. Refresh references."
                );
                self.problem.showing = false;
                self.navigate_trace_source(range, None);
            }
        }
        Ok(())
    }
    pub(super) fn reference_badge(&self) -> Option<(NodeId, String, u32)> {
        let s = &self.references;
        let i = s.selected?;
        let r = s.results.get(i)?;
        let zone = self.settings.dock.zone(Pane::References);
        let shown = match zone {
            Zone::Left => self.settings.left,
            Zone::Right => self.settings.right,
            Zone::Bottom => self.settings.bottom,
        };
        if (!self.floating.contains_key(&Pane::References)
            && (!shown || self.active_panes[zone.index()] != Pane::References))
            || Some(r.node) != self.selected
            || self.session.document.as_ref()?.identity != r.path
            || self.session.function != r.function
        {
            return None;
        }
        let positions = s.positions(&s.order());
        let at = positions.iter().position(|(j, _)| *j == i)?;
        Some((
            r.node,
            format!("Reference {} / {}", at + 1, positions.len()),
            BLUE,
        ))
    }
}
