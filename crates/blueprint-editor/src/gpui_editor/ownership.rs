//! Cross-node navigation uses rustc spans for the checked document only.
use super::{
    Editor,
    inspector::{Properties, action},
};
#[cfg(test)]
use super::Document;
#[cfg(test)]
use crate::{graph::NodeId, project::{Problem, SourceLocation}};
use gpui::{Context, prelude::*};

pub(super) use blueprint_application::analysis::diagnostics::Conflict;
#[cfg(test)]
use blueprint_application::analysis::diagnostics::field_moves;

impl Editor {
    pub(super) fn ownership_rows(&self, sheet: &mut Properties, cx: &mut Context<Self>) {
        let Some(selected) = self.selected else {
            return;
        };
        let mut row = 0usize;
        for issue in self
            .ownership
            .iter()
            .filter(|c| c.sites.iter().any(|n| n.id == selected))
        {
            let group = sheet.group("Ownership");
            for (index, site) in issue.sites.iter().enumerate() {
                let id = site.id;
                let label = if index == 0 {
                    issue.code.as_str()
                } else {
                    "Related"
                };
                let button = action(
                    ("ownership-site", row),
                    format!("L{} · #{}", site.line, id.0),
                )
                .on_click(cx.listener(move |editor, _, w, cx| {
                    if editor.session.graph().nodes.contains_key(&id)
                        && editor
                            .ownership
                            .iter()
                            .any(|c| c.sites.iter().any(|s| s.id == id))
                    {
                        editor.select_local(id, false);
                        editor.frame_selection();
                        w.focus(&editor.focus, cx);
                        cx.notify();
                    }
                }));
                group.row(label, button);
                group.value(
                    if selected == id { "Selected" } else { "Reason" },
                    site.label.clone(),
                );
                row += 1;
            }
        }
    }
}

#[cfg(test)]
pub(super) fn rustc_problem(path: &std::path::Path, code: &str) -> anyhow::Result<Problem> {
    use anyhow::Context as _;
    let root = path.parent().context("parent")?;
    let result = std::process::Command::new("rustc")
        .args(["--edition", "2024", "--error-format=json", "--out-dir"])
        .arg(root)
        .arg(path)
        .output()?;
    anyhow::ensure!(!result.status.success(), "Expected compiler diagnostic");
    let errors = String::from_utf8(result.stderr)?;
    errors
        .lines()
        .filter_map(|line| Problem::from_rustc_json(&blueprint_infrastructure::storage::Disk, line, root))
        .find(|p| p.code.as_deref() == Some(code))
        .with_context(|| format!("Missing {code}: {errors}"))
}

#[cfg(test)]
pub(super) const BORROWS: &str = "fn main() {\n    let mut name = String::from(\"Ada\");\n    let first = &mut name;\n    let second = &mut name;\n    first.clear();\n    second.clear();\n}\n";

#[cfg(test)]
#[test]
fn bp085_related_positions_are_checked_against_current_source() -> anyhow::Result<()> {
    use anyhow::Context as _;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    for (code, source) in [
        ("E0499", BORROWS),
        (
            "E0597",
            "fn main() {\n let r;\n {\n  let s = String::from(\"short\");\n  r = &s;\n }\n drop(r);\n}\n",
        ),
        (
            "E0502",
            "fn main() {\n let mut s=String::from(\"€\");\n let r=&s;\n s.clear();\n drop(r);\n}\n",
        ),
        (
            "E0382",
            "fn main() {\n let s=String::from(\"€\");\n drop(s);\n drop(s);\n}\n",
        ),
        (
            "E0716",
            "fn main() {\n let r = String::from(\"€\").as_str();\n drop(r);\n}\n",
        ),
    ] {
        std::fs::write(&path, source)?;
        let mut doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
        let graph = doc.select_graph(0)?;
        let spans = doc.source_spans(0, &graph)?;
        let p = rustc_problem(&path, code)?;
        let lines = SourceLocation::line_starts(&doc.source);
        let conflict = Conflict::map(&p, &doc, &spans, &lines)
            .with_context(|| format!("No mapping {code}: {p:?}"))?;
        assert!(conflict.sites.len() >= 2);
        assert!(
            conflict
                .sites
                .iter()
                .all(|s| graph.nodes.contains_key(&s.id))
        );
        assert_ne!(conflict.sites[0].id, conflict.sites[1].id);
        let related = lines[conflict.sites[1].line - 1];
        doc.source.insert(related, ' ');
        assert!(Conflict::map(&p, &doc, &spans, &lines).is_none());
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn partial_move_example(
    path: &std::path::Path,
) -> anyhow::Result<(Document, crate::graph::Graph, Problem, NodeId)> {
    use crate::graph::{Kind, Link, Pin};
    use anyhow::Context as _;
    std::fs::write(
        path,
        "struct Invoice { title: String, customer: String, total: i64 }\nfn send(invoice: Invoice) {}\nfn main() {}\n",
    )?;
    let mut doc = Document::open_with(&blueprint_infrastructure::storage::Disk, path)?;
    let mut g = doc.select_graph(0)?;
    let start = *g
        .nodes
        .iter()
        .find(|(_, n)| n.kind == Kind::Start)
        .context("Start")?
        .0;
    g.nodes.get_mut(&start).context("Start")?.position = [0., 0.];
    let arg = Pin {
        node: start,
        slot: 1,
    };
    let split = crate::project::projections::edit(&g, arg, true, None, &doc.functions, &[])
        .context("Split")?
        .apply(&mut g, arg, true)?;
    let sink = g.add(Kind::RustBlock, [615., 0.])?;
    g.nodes.get_mut(&sink).context("sink")?.value = "drop(input);".into();
    let after = g.add(Kind::RustBlock, [615., 270.])?;
    g.nodes.get_mut(&after).context("after")?.value = "drop(invoice);".into();
    for (a, s, b, t) in [
        (start, 0, sink, 0),
        (split, 0, sink, 1),
        (sink, 0, after, 0),
    ] {
        g.connect(Link {
            from: Pin { node: a, slot: s },
            to: Pin { node: b, slot: t },
        })?;
    }
    doc.save_graph_with(&blueprint_infrastructure::storage::Disk, 0, &g)?;
    let problem = rustc_problem(path, "E0382")?;
    Ok((doc, g, problem, split))
}

#[cfg(test)]
#[test]
fn bp093_move_marks_only_checked_projection() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    let (mut doc, g, problem, id) = partial_move_example(&path)?;
    let spans = doc.source_spans(0, &g)?;
    let lines = SourceLocation::line_starts(&doc.source);
    assert_eq!(
        field_moves(&problem, &doc, &spans, &lines, &g),
        vec![(id, "title".into())],
        "{}\n{problem:?}",
        doc.source
    );
    doc.source = doc.source.replace(".title", ".total");
    assert!(field_moves(&problem, &doc, &spans, &lines, &g).is_empty());
    let reopened = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
    assert_eq!(reopened.select_graph(0)?, g);
    Ok(())
}
