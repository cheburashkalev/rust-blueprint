use super::{Graph, Kind, MatchArm, Node, NodeId, RustAction};
use anyhow::{Context, Result, ensure};

#[derive(Clone, Copy)]
pub enum ArmEdit {
    Add,
    Remove(usize),
    Swap(usize, usize),
    ToggleBlock(usize),
}

impl Node {
    /// A palette entry starts with two usable outputs. Imported matches
    /// populate their arms directly, including a valid zero-arm match.
    pub fn palette(kind: Kind) -> Self {
        let mut node = Self::new(kind);
        node.break_terminal = matches!(kind, Kind::RustAction(RustAction::Break(_)));
        if matches!(kind, Kind::RustMatch(_)) {
            node.value = "0_i64".into();
            node.match_arms = ["0", "_"]
                .map(|pattern| MatchArm {
                    pattern: pattern.into(),
                    block: true,
                })
                .into();
        }
        node
    }

    pub fn jump_label(&self) -> Option<&str> {
        let keyword = match self.kind {
            Kind::RustAction(RustAction::Break(_)) => "break",
            Kind::RustAction(RustAction::Continue) => "continue",
            _ => return None,
        };
        let suffix = self
            .value
            .strip_suffix(';')
            .unwrap_or(&self.value)
            .strip_prefix(keyword)?
            .trim();
        (suffix.is_empty()
            || (suffix.starts_with('\'') && !suffix.contains([' ', '/', '\n', '\t'])))
        .then_some(suffix)
    }

    pub fn set_jump_label(&mut self, value: &str) {
        let keyword = match self.kind {
            Kind::RustAction(RustAction::Break(_)) => "break",
            Kind::RustAction(RustAction::Continue) => "continue",
            _ => return,
        };
        let value = value.trim();
        let name = value.trim_start_matches('\'');
        let end = if self.value.ends_with(';') { ";" } else { "" };
        self.value = if value.is_empty() {
            format!("{keyword}{end}")
        } else {
            format!("{keyword} '{name}{end}")
        };
    }
}

impl Graph {
    pub fn resize_sequence(&mut self, id: NodeId, count: u8) -> Result<()> {
        ensure!(
            (1..=32).contains(&count),
            "Sequence requires 1 to 32 outputs"
        );
        let node = self.nodes.get_mut(&id).context("Missing Sequence")?;
        ensure!(matches!(node.kind, Kind::Sequence(_)), "Expected Sequence");
        ensure!(
            !self
                .links
                .iter()
                .any(|l| l.from.node == id && l.from.slot >= usize::from(count)),
            "Disconnect the last output before removing it"
        );
        node.kind = Kind::Sequence(count);
        Ok(())
    }

    pub fn edit_arm(&mut self, id: NodeId, edit: ArmEdit) -> Result<()> {
        let node = self.nodes.get_mut(&id).context("Missing match node")?;
        ensure!(
            matches!(node.kind, Kind::RustMatch(_)),
            "Select a match node"
        );
        let count = node.match_arms.len();
        if node.payload(3).is_some() && matches!(edit, ArmEdit::Add | ArmEdit::Remove(_)) {
            ensure!(!self.links.iter().any(|l| l.from.node == id && l.from.slot > count),
                "Disconnect match values before changing the arm count");
        }
        let shift = match edit {
            ArmEdit::Add => {
                let index = node
                    .match_arms
                    .iter()
                    .position(|arm| arm.pattern.trim() == "_")
                    .unwrap_or(count);
                let pattern = if index == count {
                    "_".to_owned()
                } else {
                    // No pattern can be guessed from an arbitrary Rust type.
                    // The new arm stays inactive until its guard is edited.
                    "_ if false".to_owned()
                };
                node.match_arms.insert(
                    index,
                    MatchArm {
                        pattern,
                        block: true,
                    },
                );
                index + 1
            }
            ArmEdit::Remove(index) => {
                ensure!(index < count, "Missing arm");
                ensure!(
                    !self
                        .links
                        .iter()
                        .any(|l| l.from.node == id && l.from.slot == index + 1),
                    "Disconnect this arm before removing it"
                );
                node.match_arms.remove(index);
                index + 1
            }
            ArmEdit::Swap(a, b) => {
                ensure!(a < count && b < count, "Missing arm");
                node.match_arms.swap(a, b);
                0
            }
            ArmEdit::ToggleBlock(index) => {
                let arm = node.match_arms.get_mut(index).context("Missing arm")?;
                arm.block = !arm.block;
                return Ok(());
            }
        };
        for link in self
            .links
            .iter_mut()
            .chain(self.routes.iter_mut().map(|r| &mut r.link))
        {
            if link.from.node != id {
                continue;
            }
            let slot = &mut link.from.slot;
            if *slot > count && node.option_arm().is_some() {
                continue;
            }
            match edit {
                ArmEdit::Add if *slot >= shift => *slot += 1,
                ArmEdit::Remove(_) if *slot > shift => *slot -= 1,
                ArmEdit::Swap(a, b) if *slot == count + a + 1 => *slot = count + b + 1,
                ArmEdit::Swap(a, b) if *slot == count + b + 1 => *slot = count + a + 1,
                ArmEdit::Swap(a, b) if *slot == a + 1 => *slot = b + 1,
                ArmEdit::Swap(a, b) if *slot == b + 1 => *slot = a + 1,
                _ => {}
            }
        }
        Ok(())
    }
}

impl Graph {
    /// Bindings introduced by enclosing loop bodies and match arms. Follow
    /// execution parents only, so a sibling or the continuation cannot see them.
    pub fn pattern_bindings(&self, target: super::Pin) -> std::collections::BTreeSet<String> {
        use syn::{parse::Parser, visit::Visit};
        #[derive(Default)]
        struct Names(std::collections::BTreeSet<String>);
        impl<'a> Visit<'a> for Names {
            fn visit_pat_ident(&mut self, p: &'a syn::PatIdent) {
                let name = p.ident.to_string();
                if name.starts_with("r#")
                    || name.starts_with('_')
                    || name.chars().next().is_some_and(char::is_lowercase)
                {
                    self.0.insert(name);
                }
                syn::visit::visit_pat_ident(self, p);
            }
        }
        let mut names = Names::default();
        let Some(node) = self.nodes.get(&target.node) else {
            return names.0;
        };
        if node
            .pin(target.slot, false)
            .is_none_or(|(_, s)| s == super::Signal::Flow)
        {
            return names.0;
        }
        let mut current = target.node;
        let parents = self
            .links
            .iter()
            .filter(|l| {
                l.to.slot == 0
                    && self.nodes.get(&l.to.node).is_some_and(|n| {
                        n.pin(0, false)
                            .is_some_and(|(_, s)| s == super::Signal::Flow)
                    })
            })
            .map(|l| (l.to.node, l.from))
            .collect::<std::collections::BTreeMap<_, _>>();
        for _ in 0..self.nodes.len() {
            let Some(&pin) = parents.get(&current) else {
                break;
            };
            let Some(parent) = self.nodes.get(&pin.node) else {
                break;
            };
            match parent.kind {
                Kind::Loop(super::LoopKind::For, _) if pin.slot == 0 => {
                    if let Ok(pattern) = syn::Pat::parse_single.parse_str(&parent.value) {
                        names.visit_pat(&pattern);
                    }
                }
                Kind::RustMatch(_) if pin.slot > 0 => {
                    if let Some(arm) = parent.match_arms.get(pin.slot - 1)
                        && let Ok(parsed) =
                            syn::parse_str::<syn::Arm>(&format!("{} => {{}}", arm.pattern))
                    {
                        names.visit_pat(&parsed.pat);
                    }
                }
                _ => {}
            }
            current = pin.node;
        }
        names.0
    }
}
