//! Maps checked Rust diagnostics to domain graph nodes and pins.
use crate::{
    NodeSpans,
    document::Document,
    graph::{Graph, NodeId, Pin, Signal},
    project::{Problem, SourceLocation},
};
use std::{ops::Range, path::PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    pub id: NodeId,
    pub line: usize,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub code: String,
    pub sites: Vec<Site>,
}

impl Conflict {
    pub fn map(
        problem: &Problem,
        doc: &Document,
        spans: &NodeSpans,
        lines: &[usize],
    ) -> Option<Self> {
        if problem.related.is_empty() {
            return None;
        }
        let locate = |loc: &SourceLocation| {
            if !loc.matches_file(&doc.path, &doc.identity) || loc.checked_line.is_none() {
                return None;
            }
            let at = loc.offset(&doc.source, lines)?;
            spans.node_at(at)
        };
        let primary = problem.location.as_ref()?;
        let id = locate(primary)?;
        let mut sites = vec![Site {
            id,
            line: primary.line,
            label: problem.message.clone(),
        }];
        for (loc, label) in &problem.related {
            if !loc.matches_file(&doc.path, &doc.identity) {
                continue;
            }
            // Reject the group when one checked line has gone stale. Spans
            // outside this function (e.g. a type definition) have no card.
            loc.offset(&doc.source, lines)?;
            if let Some(node) = locate(loc)
                && !sites.iter().any(|s| s.id == node)
            {
                sites.push(Site {
                    id: node,
                    line: loc.line,
                    label: label.clone(),
                });
            }
        }
        (sites.len() > 1).then(|| Self {
            code: problem.code.clone().unwrap_or_else(|| "Lifetime".into()),
            sites,
        })
    }
}

pub fn field_moves(
    problem: &Problem,
    doc: &Document,
    spans: &NodeSpans,
    lines: &[usize],
    graph: &crate::graph::Graph,
) -> Vec<(NodeId, String)> {
    let mut fields = Vec::new();
    if problem.code.as_deref() != Some("E0382") {
        return fields;
    }
    for loc in &problem.moved_at {
        if loc.checked_line.is_none() || !loc.matches_file(&doc.path, &doc.identity) {
            continue;
        }
        let Some(at) = loc.offset(&doc.source, lines) else {
            continue;
        };
        let Some((range, id)) = spans
            .entries()
            .filter(|(r, id)| {
                r.contains(&at)
                    && graph
                        .nodes
                        .get(id)
                        .is_some_and(|n| n.kind == crate::graph::Kind::BreakStruct)
            })
            .min_by_key(|(r, _)| r.len())
        else {
            continue;
        };
        let Some(expr) = doc.source.get(range.clone()) else {
            continue;
        };
        let Ok(mut expr) = syn::parse_str::<syn::Expr>(expr) else {
            continue;
        };
        while let syn::Expr::Paren(p) = expr {
            expr = *p.expr;
        }
        if let syn::Expr::Field(f) = expr {
            let name = match f.member {
                syn::Member::Named(i) => i.to_string(),
                syn::Member::Unnamed(n) => n.index.to_string(),
            };
            if graph.nodes[&id]
                .struct_fields
                .iter()
                .any(|f| f.name == name && !f.borrow)
            {
                fields.push((id, name));
            }
        }
    }
    fields
}

pub fn mapped_pin(
    graph: &Graph,
    spans: &NodeSpans,
    range: &Range<usize>,
    id: NodeId,
) -> Option<(bool, Pin)> {
    let mut invalid = graph.links.iter().filter(|link| {
        (link.to.node == id || link.from.node == id) && graph.check_link(**link).is_err()
    });
    if let Some(link) = invalid.next()
        && invalid.next().is_none()
    {
        return Some((false, link.to));
    }
    // A mapped expression feeding exactly one argument identifies that input.
    let mut targets = graph.links.iter().filter(|l| {
        l.from.node == id
            && graph
                .nodes
                .get(&id)
                .and_then(|n| n.pin(l.from.slot, true))
                .is_some_and(|(_, s)| s != Signal::Flow)
            && spans
                .entries()
                .any(|(r, n)| n == l.to.node && r.contains(&range.start))
    });
    if let Some(link) = targets.next()
        && targets.next().is_none()
    {
        return Some((false, link.to));
    }
    let node = graph.nodes.get(&id)?;
    let mut outputs = (0..node.pin_count(true))
        .filter(|&i| node.pin(i, true).is_some_and(|(_, s)| s != Signal::Flow));
    let slot = outputs.next()?;
    outputs
        .next()
        .is_none()
        .then_some((true, Pin { node: id, slot }))
}

/// The checked source and replacement range are private to the application.
/// UI consumers only display and return the full verified preview.
pub struct Preview {
    pub before: String,
    pub after: String,
    pub message: String,
    pub applicable: bool,
    range: Range<usize>,
    replacement: String,
    path: PathBuf,
    revision: crate::document::Revision,
}

use crate::{files, history, ports::DocumentStore, session::EditorSession};
use anyhow::{Context as _, Result, ensure};

impl Preview {
    /// Re-import a scratch copy of the affected function. Never assume that
    /// node IDs survive reverse import, or that the edit is at the error site.
    pub fn graph_change(
        &self, doc: &Document, function: usize, spans: &NodeSpans,
    ) -> Option<(NodeId, Graph, NodeId)> {
        if self.path != doc.identity || self.revision != doc.revision() {
            return None;
        }
        let original = doc.functions.items.get(function)?;
        let body = original.body_range()?;
        if !body.contains(&self.range.start) || self.range.end > body.end {
            return None;
        }
        let before = spans.node_at(self.range.start)?;
        let mut text = doc.source.clone();
        text.replace_range(self.range.clone(), &self.replacement);
        let parsed = crate::project::reverse::Functions::parse(&text).ok()?;
        let changed = parsed.items.get(function)?;
        if original.name != changed.name || changed.body_range()?.start != body.start {
            return None;
        }
        let (graph, map) = changed.graph_with_spans(&text).ok()?;
        let after = map.node_at(self.range.start.checked_sub(body.start)?)?;
        Some((before, graph, after))
    }
}

pub struct ProblemLocation {
    pub path: PathBuf,
    pub text: String,
    pub range: Range<usize>,
    pub line: usize,
    pub caption: String,
    pub excerpt: String,
    /// None means source-only navigation; Some(None) means a workspace file
    /// without a function at the diagnostic's location.
    pub function: Option<Option<usize>>,
}

impl EditorSession {
    pub fn prepare_problem_location(
        &self,
        store: &dyn DocumentStore,
        issue: &Problem,
    ) -> Result<Option<ProblemLocation>> {
        let Some(loc) = issue.location.as_ref().filter(|loc| !loc.generated) else {
            return Ok(None);
        };
        let path = store.canonicalize(&loc.path)?;
        let text = String::from_utf8(store.read(&path)?)?;
        let range = loc
            .checked_range(&text)
            .context("Source changed. Run Check again.")?;
        let excerpt = text
            .lines()
            .nth(loc.line - 1)
            .unwrap_or_default()
            .to_owned();
        let root = self
            .project
            .as_ref()
            .and_then(|project| store.canonicalize(&project.workspace_root).ok());
        let display = root
            .as_ref()
            .and_then(|root| path.strip_prefix(root).ok())
            .unwrap_or(&path);
        let caption = format!(
            "{} · {}:{} · {}",
            display.display(),
            loc.line,
            loc.column,
            issue.code.as_deref().unwrap_or(issue.severity.label()),
        );
        let function = if root.as_ref().is_some_and(|root| path.starts_with(root))
            && let Ok(doc) = Document::for_search_with(store, &path)
        {
            ensure!(doc.source == text, "Source changed. Run Check again.");
            Some(
                doc.functions
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.item_range.contains(&range.start))
                    .min_by_key(|(_, f)| f.item_range.len())
                    .map(|(i, _)| i),
            )
        } else {
            None
        };
        Ok(Some(ProblemLocation {
            path,
            text,
            range,
            line: loc.line,
            caption,
            excerpt,
            function,
        }))
    }

    pub fn problem_preview(&self, index: usize, text: &str) -> Option<Preview> {
        let doc = self.document.as_ref()?;
        let issue = self.problems.get(index)?;
        let (suggestion, range) = issue
            .suggestions
            .iter()
            .filter(|s| !s.site.generated && s.site.matches_file(&doc.path, &doc.identity))
            .filter_map(|s| Some((s, s.site.checked_range(text)?)))
            .max_by_key(|(s, _)| s.automatic)?;
        let start = text[..range.start].rfind('\n').map_or(0, |p| p + 1);
        let end = text[range.end..]
            .find('\n')
            .map_or(text.len(), |p| p + range.end);
        let before = text[start..end].to_string();
        let mut after = before.clone();
        after.replace_range(
            range.start - start..range.end - start,
            &suggestion.replacement,
        );
        Some(Preview {
            before,
            after,
            message: suggestion.message.clone(),
            applicable: suggestion.automatic,
            range,
            replacement: suggestion.replacement.clone(),
            path: doc.identity.clone(),
            revision: doc.revision(),
        })
    }

    pub fn apply_problem_fix(
        &mut self,
        store: &dyn DocumentStore,
        index: usize,
        text: &str,
        preview: &Preview,
    ) -> Result<()> {
        ensure!(
            self.job.is_none() && !self.graph_needs_save(),
            "Finish checking and save changes first"
        );
        let doc = self.document.as_ref().context("Open a document")?;
        doc.check_snapshot_with(store)?;
        ensure!(text == doc.source, "Source changed. Check again.");
        let fix = self
            .problem_preview(index, text)
            .context("Suggestion expired")?;
        ensure!(
            fix.applicable
                && preview.path == fix.path
                && preview.revision == fix.revision
                && preview.range == fix.range
                && preview.replacement == fix.replacement,
            "Refresh the preview first"
        );
        let mut after = doc.source.clone();
        after.replace_range(fix.range, &fix.replacement);
        let path = doc.identity.clone();
        let mut tx = files::review_commit(
            store,
            vec![(path.clone(), doc.source.clone(), after)],
            vec![],
            |_| true,
            "Apply compiler suggestion",
        )?
        .context("Edit cancelled")?;
        tx.graph_before = Some(self.graph.clone());
        let updated = Document::open_with(store, &path)
            .and_then(|doc| Ok((doc.select_graph(self.function)?, doc)));
        let (graph, doc) = match updated {
            Ok(updated) => updated,
            Err(error) => {
                history::apply_files(store, &tx.files, false)?;
                return Err(error);
            }
        };
        tx.graph_after = Some(graph.clone());
        self.graph = graph.clone();
        self.baseline = graph.clone();
        self.previous = graph;
        self.document = Some(doc);
        self.edit_history.record(tx);
        self.invalidate_checks();
        Ok(())
    }

    pub fn refresh_node_issues(&mut self) -> Vec<Conflict> {
        let mut ownership = Vec::new();
        self.moved_fields.clear();
        self.diagnostic_nodes.clear();
        self.diagnostic_nodes.resize(self.problems.len(), None);
        self.node_issues = self.graph.http_issues(&self.handlers).into_iter().collect();
        for (id, targets) in self.graph.break_target_index() {
            if let Some(diagnostic) = targets.diagnostic {
                self.node_issues.entry(id).or_insert_with(|| {
                    let level = if targets.reachable { "Error" } else { "Warning" };
                    format!("{level}: {diagnostic}")
                });
            }
        }
        self.checks.has_node_errors = !self.node_issues.is_empty();
        let Some(doc) = &self.document else {
            return ownership;
        };
        if self.problems.is_empty() || self.graph != self.baseline {
            return ownership;
        }
        let Ok(spans) = doc.source_spans(self.function, &self.graph) else {
            return ownership;
        };
        let lines = SourceLocation::line_starts(&doc.source);
        for (index, problem) in self.problems.iter().enumerate() {
            self.moved_fields
                .extend(field_moves(problem, doc, &spans, &lines, &self.graph));
            if let Some(conflict) = Conflict::map(problem, doc, &spans, &lines) {
                for site in &conflict.sites {
                    self.node_issues
                        .entry(site.id)
                        .or_insert_with(|| format!("{} · {}", conflict.code, site.label));
                }
                ownership.push(conflict);
            }
            if let Some(loc) = &problem.location
                && loc.matches_file(&doc.path, &doc.identity)
                && let Some(at) = loc.offset(&doc.source, &lines)
                && let Some(id) = spans.node_at(at)
            {
                // A valid Empty String operation is not itself unused: Rust
                // is warning about a local whose initial value is overwritten.
                let id = if problem.code.as_deref() == Some("unused_assignments")
                    && self.graph.nodes[&id].empty_string_card_source().is_some()
                {
                    let mut uses = self.graph.links.iter().filter(|link| link.from.node == id);
                    match (uses.next(), uses.next()) {
                        (Some(link), None)
                            if link.to.slot == 1
                                && self.graph.nodes[&link.to.node].kind
                                    == crate::graph::Kind::RustLet =>
                        {
                            link.to.node
                        }
                        _ => id,
                    }
                } else {
                    id
                };

                self.diagnostic_nodes[index] = Some(id);
                let mut message = format!("{}: {}", problem.severity.label(), problem.message);
                if let Some(location) = crate::visual_macros::diagnostic_location(&self.graph, id) {
                    message.push_str(&format!(" · {location}"));
                }
                self.node_issues.entry(id).or_insert(message);
            }
        }
        ownership
    }
}
