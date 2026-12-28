//! Resolve a node occurrence and pins against the same text shown by Source.
use super::*;
use crate::graph::{Graph, Pin, Signal};
use blueprint_application::semantic_pins::{CallArguments, argument_ranges};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum PinSort {
    Name,
    Value,
    Connection,
    #[default]
    Line,
}
pub(super) struct Row {
    pub name: String,
    pub value: String,
    pub connection: String,
    pub range: Option<Range<usize>>,
    pub line: Option<usize>,
    pub peer: Option<NodeId>,
    pub peer_slot: Option<usize>,
    pub output: bool,
}
pub(super) struct Mapping {
    pub id: NodeId,
    pub title: String,
    pub ty: String,
    pub call: bool,
    pub pins: Vec<Row>,
    pub span: Option<Range<usize>>,
}
impl SourceView {
    pub(super) fn span(&self, id: NodeId) -> Option<Range<usize>> {
        self.spans
            .entries()
            .filter(|(r, n)| *n == id && self.text.get((*r).clone()).is_some())
            .min_by_key(|(r, _)| {
                (
                    !self.display.cursor.is_some_and(|at| r.contains(&at)),
                    r.len(),
                    r.start,
                )
            })
            .map(|(r, _)| r.clone())
    }
    pub(super) fn sections(&self, g: &Graph) -> Vec<(String, usize, u32)> {
        let mut result = vec![];
        for section in &g.frames {
            if let Some(offset) = self
                .spans
                .entries()
                .filter_map(|(r, id)| {
                    let n = g.nodes.get(&id)?;
                    section.contains(n.position, [0., 0.]).then_some(r.start)
                })
                .min()
            {
                result.push((section.title.clone(), self.line_of(offset), section.color));
            }
        }
        result.sort_by_key(|s| s.1);
        result
    }
    pub(super) fn mapping(&self, g: &Graph, id: NodeId) -> Option<Mapping> {
        let n = g.nodes.get(&id)?;
        let span = self.span(id);
        let args = n
            .function
            .as_ref()
            .and_then(|f| {
                let start = n.kind.inputs().len();
                let call = CallArguments {
                    name: f.path.rsplit("::").next()?.to_owned(),
                    method: f.method,
                    count: f.parameters.len(),
                    inputs: (0..f.parameters.len()).map(|i| (i, i + start)).collect(),
                };
                argument_ranges(&self.text, span.as_ref()?, id, &call)
            })
            .unwrap_or_default();
        let mut pins = Vec::new();
        let mut ty = String::new();
        for output in [false, true] {
            for slot in 0..n.pin_count(output) {
                let pin = Pin { node: id, slot };
                let Some((label, signal)) = n.pin(slot, output) else {
                    continue;
                };
                if signal == Signal::Flow {
                    continue;
                }
                let tp = n.pin_declared_type(slot, output).unwrap_or_default();
                if output && ty.is_empty() {
                    ty = tp.to_string();
                }
                let links: Vec<_> = g
                    .links
                    .iter()
                    .filter_map(|l| {
                        if output && l.from == pin {
                            Some(l.to)
                        } else if !output && l.to == pin {
                            Some(l.from)
                        } else {
                            None
                        }
                    })
                    .collect();
                let default = n.default_at(slot).filter(|_| !output && links.is_empty());
                let input_range = args.iter().find(|(p, _)| *p == pin).map(|(_, r)| {
                    // Generated default arguments can be enclosed by a multiline Rust block.
                    if let Some(v) = default
                        && let Some(part) = self.text.get(r.clone())
                        && let Some(at) = part.find(v)
                    {
                        r.start + at..r.start + at + v.len()
                    } else {
                        r.clone()
                    }
                });
                for peer in links
                    .iter()
                    .copied()
                    .map(Some)
                    .chain(links.is_empty().then_some(None))
                {
                    let other = peer.and_then(|p| g.nodes.get(&p.node));
                    let connection = if let (Some(p), Some(node)) = (peer, other) {
                        let pin_name = node.pin(p.slot, !output).map(|(s, _)| s).unwrap_or("");
                        if output && !pin_name.is_empty() {
                            format!("{} · {}  #{}", node.display_name(), pin_name, p.node.0)
                        } else {
                            format!("{}  #{}", node.display_name(), p.node.0)
                        }
                    } else if default.is_some() {
                        "Default value".into()
                    } else {
                        "Unconnected".into()
                    };
                    let mut range = if output {
                        span.clone()
                    } else {
                        input_range.clone().or_else(|| {
                            let p = peer?;
                            let scope = span.as_ref()?;
                            self.spans
                                .entries()
                                .filter(|(r, target)| {
                                    *target == p.node
                                        && scope.start <= r.start
                                        && r.end <= scope.end
                                })
                                .min_by_key(|(r, _)| r.len())
                                .map(|(r, _)| r.clone())
                        })
                    };
                    if output && let Some(r) = &mut range {
                        // Anchor the result to the closing token of the expression.
                        if let Some((at, _)) = self.text.get(r.clone())?.char_indices().next_back()
                        {
                            r.start += at;
                        }
                    }
                    let line = range.as_ref().map(|r| self.line_of(r.start));
                    let value = if output {
                        if tp.is_empty() { label } else { tp }.to_owned()
                    } else if let Some(default) = default {
                        default.to_owned()
                    } else if let Some(node) = other
                        && !node.value.is_empty()
                    {
                        node.value.clone()
                    } else if let Some(text) = range.as_ref().and_then(|r| self.text.get(r.clone()))
                    {
                        text.trim().replace(['\r', '\n'], " ")
                    } else {
                        tp.to_owned()
                    };
                    let name =
                        if output && (label == tp || label.is_empty() || n.function.is_some()) {
                            "Result"
                        } else {
                            label
                        };
                    pins.push(Row {
                        name: name.to_owned(),
                        value,
                        connection,
                        range,
                        line,
                        peer: peer.map(|p| p.node),
                        peer_slot: peer.map(|p| p.slot),
                        output,
                    });
                }
            }
        }
        Some(Mapping {
            id,
            title: n.display_name().into_owned(),
            ty,
            call: n.function.is_some() || n.call_name().is_some(),
            pins,
            span,
        })
    }
}

impl Mapping {
    pub fn sorted(&self, sort: PinSort, descending: bool) -> Vec<&Row> {
        let mut rows: Vec<_> = self.pins.iter().collect();
        rows.sort_by(|a, b| {
            let cmp = match sort {
                PinSort::Name => a.name.cmp(&b.name),
                PinSort::Value => match (a.value.parse::<i128>(), b.value.parse::<i128>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                    (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                    (Err(_), Err(_)) => a.value.cmp(&b.value),
                },
                PinSort::Connection => a.connection.cmp(&b.connection),
                PinSort::Line => a.line.cmp(&b.line),
            };
            if descending { cmp.reverse() } else { cmp }
        });
        rows
    }
}
