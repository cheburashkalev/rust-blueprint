use super::{Graph, Kind, Link, NodeId, OutputType, Pin, RustSyntax};
use anyhow::{Context, Result, ensure};
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};
use syn::{GenericArgument, PathArguments, Type};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexMode {
    Value,
    Shared,
    Mutable,
}

impl IndexMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Value => "Value (T)",
            Self::Shared => "Shared (&T)",
            Self::Mutable => "Mutable (&mut T)",
        }
    }
    fn prefix(self) -> &'static str {
        match self {
            Self::Value => "",
            Self::Shared => "&",
            Self::Mutable => "&mut ",
        }
    }
}

impl RustSyntax {
    pub fn index_mode(&self) -> Option<IndexMode> {
        if !matches!(self.title.as_str(), "Index" | "Get Element")
            || self.inputs.len() != 2 || self.fragments.len() != 3
        {
            return None;
        }
        let start = self.fragments[0].trim_start();
        Some(
            if start.strip_prefix('&').is_some_and(|s| {
                s.trim_start().strip_prefix("mut").is_some_and(|rest| {
                    rest.is_empty() || rest.starts_with(|c: char| !c.is_alphanumeric() && c != '_')
                })
            }) {
                IndexMode::Mutable
            } else if start.starts_with('&') {
                IndexMode::Shared
            } else {
                IndexMode::Value
            },
        )
    }
}

fn element(ty: &Type) -> Option<&Type> {
    match ty {
        Type::Slice(t) => Some(&t.elem),
        Type::Array(t) => Some(&t.elem),
        Type::Path(t) => {
            let last = t.path.segments.last()?;
            if !matches!(last.ident.to_string().as_str(), "Vec" | "VecDeque") {
                return None;
            }
            let PathArguments::AngleBracketed(args) = &last.arguments else {
                return None;
            };
            let GenericArgument::Type(t) = args.args.first()? else {
                return None;
            };
            Some(t)
        }
        _ => None,
    }
}

impl Graph {
    pub fn set_index_mode(&mut self, id: NodeId, mode: IndexMode) -> Result<()> {
        let syntax = self
            .nodes
            .get_mut(&id)
            .and_then(|n| n.syntax.as_mut())
            .context("Missing Index node")?;
        let old = syntax.index_mode().context("Expected Index")?;
        if old == mode {
            return Ok(());
        }
        let previous = syntax.fragments[0].clone();
        let base = match old {
            IndexMode::Value => previous.as_str(),
            IndexMode::Shared => previous.trim_start()[1..].trim_start(),
            IndexMode::Mutable => previous.trim_start()[1..].trim_start()[3..].trim_start(),
        };
        syntax.fragments[0] = format!("{}{base}", mode.prefix());
        if let Err(e) = self.index_labels(&self.links, None, |_| None) {
            self.nodes
                .get_mut(&id)
                .and_then(|node| node.syntax.as_mut())
                .context("Missing Index syntax during rollback")?
                .fragments[0] = previous;
            return Err(e);
        }
        Ok(())
    }

    pub(super) fn index_labels<'a>(
        &self,
        links: &[Link],
        hint: Option<(Pin, &str)>,
        known: impl Fn(Pin) -> Option<&'a str>,
    ) -> Result<BTreeMap<Pin, String>> {
        let mut labels = BTreeMap::new();
        let mut pending = Vec::new();
        for link in links {
            if link.to.slot != 0 {
                continue;
            }
            if let Some(mode) = self
                .nodes
                .get(&link.to.node)
                .and_then(|n| n.syntax.as_ref())
                .and_then(RustSyntax::index_mode)
            {
                pending.push((link, mode));
            }
        }
        // A write to a nested place (rows[y][x]) requires writable access
        // through every Index on the collection side, never through the RHS.
        let mut writes = BTreeSet::new();
        for link in links {
            let Some(target) = self.nodes.get(&link.to.node) else {
                continue;
            };
            let assignment = match target.kind {
                Kind::RustAssign(_, _) => link.to.slot == 2,
                Kind::RustSyntax => {
                    link.to.slot == 0
                        && target
                            .syntax
                            .as_ref()
                            .is_some_and(|s| s.title == "Assignment")
                }
                _ => false,
            };
            if assignment
                && let Some(mode) = self
                    .nodes
                    .get(&link.from.node)
                    .and_then(|n| n.syntax.as_ref())
                    .and_then(RustSyntax::index_mode)
            {
                ensure!(
                    mode == IndexMode::Value,
                    "Assign Target requires Index in Value mode with a writable collection"
                );
                writes.insert(link.from.node);
            }
        }
        for (link, mode) in &pending {
            if *mode == IndexMode::Mutable {
                writes.insert(link.to.node);
            }
        }
        while !writes.is_empty() {
            let before = writes.len();
            for (link, _) in &pending {
                if writes.contains(&link.to.node) {
                    writes.insert(link.from.node);
                }
            }
            if before == writes.len() {
                break;
            }
        }
        if pending.is_empty() {
            return Ok(labels);
        }
        for _ in 0..pending.len() {
            let before = labels.len();
            for &(link, mode) in &pending {
                let pin = Pin {
                    node: link.to.node,
                    slot: 0,
                };
                if labels.contains_key(&pin) {
                    continue;
                }
                let Some(source) = self.nodes.get(&link.from.node) else {
                    continue;
                };
                let Some(output) = OutputType::from_node(source, link.from.slot) else {
                    continue;
                };
                let raw = labels
                    .get(&link.from)
                    .map(String::as_str)
                    .or_else(|| hint.filter(|(p, _)| *p == link.from).map(|(_, s)| s))
                    .or_else(|| known(link.from))
                    .unwrap_or(output.label);
                let Ok(mut ty) = syn::parse_str::<Type>(raw) else {
                    continue;
                };
                while let Type::Reference(r) = ty {
                    ensure!(
                        !writes.contains(&pin.node) || r.mutability.is_some(),
                        "Cannot write through Index on a shared reference ({raw}). Use a mutable collection, e.g. Borrow Mut Field."
                    );
                    ty = *r.elem;
                }
                if let Type::Path(path) = &ty
                    && let Some(ident) = path.path.get_ident()
                {
                    let name = ident.to_string();
                    ensure!(
                        !super::pins::primitive_number(&name)
                            && !matches!(name.as_str(), "bool" | "char"),
                        "Cannot index {raw}"
                    );
                }
                let Some(item) = element(&ty) else { continue };
                if let Some(idx) = links
                    .iter()
                    .find(|l| l.to.node == pin.node && l.to.slot == 1)
                    && let Some(n) = self.nodes.get(&idx.from.node)
                {
                    if n.name().contains("Range")
                        || n.syntax
                            .as_ref()
                            .is_some_and(|s| s.fragments.iter().any(|f| f.contains("..")))
                    {
                        continue;
                    }
                    if let Some(o) = OutputType::from_node(n, idx.from.slot) {
                        let t = o.label;
                        if t.contains("Range") {
                            continue;
                        }
                        ensure!(
                            !(super::pins::primitive_number(t) && t != "usize")
                                && !matches!(t, "bool" | "char" | "String"),
                            "Index expects usize, got {t}"
                        );
                    }
                }
                labels.insert(pin, format!("{}{}", mode.prefix(), item.to_token_stream()));
            }
            if labels.len() == before {
                break;
            }
        }
        for link in links {
            let Some(raw) = labels.get(&link.from) else {
                continue;
            };
            let Some(target) = self.nodes.get(&link.to.node) else {
                continue;
            };
            let Some(expected) = target.input_type(link.to.slot) else {
                continue;
            };
            let Some(output) = OutputType::resolved(raw) else {
                continue;
            };
            let same_depth = target.return_type.is_empty()
                || expected.trim_start().starts_with('&') == raw.starts_with('&');
            ensure!(
                same_depth && output.accepts_slot(target, link.to.slot),
                "Index outputs {raw}, but {} expects {expected}. Change Index mode or disconnect this wire.",
                target.name()
            );
        }
        Ok(labels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{EntryInput, NODE_TEMPLATES};
    #[test]
    fn index_mode_connection_order_and_mutability() -> Result<()> {
        for (collection, mode, output, valid) in [
            ("&Vec<T>", IndexMode::Value, "&T", false),
            ("&Vec<T>", IndexMode::Shared, "&T", true),
            ("&Vec<T>", IndexMode::Shared, "T", false),
            ("&mut [u32]", IndexMode::Mutable, "&mut u32", true),
            ("&mut [u32]", IndexMode::Mutable, "&u32", true),
            ("&[u32]", IndexMode::Shared, "&mut u32", false),
            ("[u32; 3]", IndexMode::Value, "u32", true),
            ("[u32; 3]", IndexMode::Value, "bool", false),
        ] {
            for reverse in [false, true] {
                let mut g = Graph::empty();
                g.set_entry_inputs(vec![EntryInput {
                    name: "xs".into(),
                    rust_type: collection.into(),
                }]);
                g.set_function_output(Some(output))?;
                let ret = *g
                    .nodes
                    .iter()
                    .find(|(_, n)| !n.return_type.is_empty())
                    .context("Return node missing")?
                    .0;
                let id = g.place(
                    NODE_TEMPLATES
                        .as_ref()
                        .map_err(|e| anyhow::anyhow!("Invalid templates: {e}"))?
                        .iter()
                        .find(|t| t.label == "Index")
                        .context("Missing template")?
                        .node
                        .clone(),
                    [0., 0.],
                )?;
                g.set_index_mode(id, mode)?;
                let mut links = [
                    Link {
                        from: Pin {
                            node: NodeId(0),
                            slot: 1,
                        },
                        to: Pin { node: id, slot: 0 },
                    },
                    Link {
                        from: Pin { node: id, slot: 0 },
                        to: Pin { node: ret, slot: 1 },
                    },
                ];
                if reverse {
                    links.reverse();
                }
                g.connect(links[0])?;
                let result = g.connect(links[1]);
                assert_eq!(
                    result.is_ok(),
                    valid,
                    "{collection} {mode:?} {output} {reverse} {result:?}"
                );
                if valid && collection == "&Vec<T>" {
                    let before = g.clone();
                    assert!(g.set_index_mode(id, IndexMode::Mutable).is_err());
                    assert!(g.set_index_mode(id, IndexMode::Value).is_err());
                    assert_eq!(before, g);
                    assert_eq!(
                        g.inferred_pins()?.label(Pin { node: id, slot: 0 }, true),
                        Some("&T")
                    );
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod assignment_tests {
    use super::*;
    use crate::graph::{Assignment, EntryInput, NODE_TEMPLATES, Node};

    #[test]
    fn index_assignment_checks_target_in_either_order() -> Result<()> {
        let template = |label: &str| -> Result<Node> {
            Ok(NODE_TEMPLATES
                .as_ref()
                .map_err(|e| anyhow::anyhow!("Invalid templates: {e}"))?
                .iter()
                .find(|t| t.label == label)
                .context("Missing template")?
                .node
                .clone())
        };
        for (target, slot) in [
            (Node::new(Kind::RustAssign(Assignment::Set, true)), 2),
            (Node::new(Kind::RustAssign(Assignment::Add, true)), 2),
            (template("Assignment value")?, 0),
        ] {
            for reverse in [false, true] {
                for ty in ["&Vec<T>", "&[T]", "&mut Vec<T>", "&mut [T]"] {
                    let mut g = Graph::empty();
                    g.set_entry_inputs(vec![EntryInput {
                        name: "xs".into(),
                        rust_type: ty.into(),
                    }]);
                    let index = g.place(template("Index")?, [0., 0.])?;
                    let assign = g.place(target.clone(), [0., 0.])?;
                    let collection = Link {
                        from: Pin {
                            node: NodeId(0),
                            slot: 1,
                        },
                        to: Pin {
                            node: index,
                            slot: 0,
                        },
                    };
                    let write = Link {
                        from: Pin {
                            node: index,
                            slot: 0,
                        },
                        to: Pin { node: assign, slot },
                    };
                    let mut links = [collection, write];
                    if reverse {
                        links.reverse();
                    }
                    g.connect(links[0])?;
                    if ty.starts_with("&mut") {
                        g.connect(links[1])?;
                        let shared = g.place(Node::field_get("values", "&Vec<T>"), [0., 0.])?;
                        let before = g.clone();
                        assert!(
                            g.connect(Link {
                                from: Pin {
                                    node: shared,
                                    slot: 0
                                },
                                ..collection
                            })
                            .is_err()
                        );
                        assert_eq!(g, before);
                    } else {
                        let before = g.clone();
                        assert!(g.check_link(links[1]).is_err());
                        assert!(g.can_connect(links[1], None).is_err());
                        assert!(
                            g.connect(links[1])
                                .err().context("Expected connection rejection")?
                                .to_string()
                                .contains("shared reference")
                        );
                        assert_eq!(before, g);
                        g.links.clear();
                        g.connect(collection)?;
                        g.connect(Link {
                            to: Pin {
                                node: assign,
                                slot: 1,
                            },
                            ..write
                        })?;
                    }
                }
            }
        }
        Ok(())
    }
}
