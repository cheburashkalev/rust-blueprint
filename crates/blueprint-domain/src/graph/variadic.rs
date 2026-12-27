use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{Graph, NodeId, RustSyntax};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct VariadicArgs {
    // Byte offset after the opening delimiter, in the fragment before the first argument.
    pub opening: usize,
    pub separators: Vec<Option<usize>>,
    pub minimum: usize,
    pub prefix: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_named: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editable_target: Option<CallTarget>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum CallTarget {
    Function,
    Method,
}

#[derive(Clone, Copy)]
pub enum ArgumentEdit {
    Add,
    Remove(usize),
}

impl VariadicArgs {
    fn first_argument(&self) -> usize {
        usize::from(self.editable_target == Some(CallTarget::Method))
    }
    pub fn can_remove(&self, slot: usize, count: usize) -> bool {
        count > self.minimum && slot < count && (slot >= self.prefix.len() || slot + 1 == count)
    }

    fn label(&self, slot: usize) -> String {
        self.prefix
            .get(slot)
            .cloned()
            .unwrap_or_else(|| format!("Arg {}", slot + 1 - self.prefix.len()))
    }

    pub(super) fn valid(&self, syntax: &RustSyntax) -> bool {
        let count = syntax.inputs.len();
        count >= self.minimum
            && self.first_named.is_none_or(|slot| slot < count)
            && self.separators.len() == syntax.fragments.len()
            && self.first_argument() <= self.minimum
            && syntax
                .fragments
                .get(self.first_argument())
                .is_some_and(|first| {
                    first.is_char_boundary(self.opening)
                        && self.separators[self.first_argument()].is_none()
                })
            && self
                .separators
                .iter()
                .zip(&syntax.fragments)
                .enumerate()
                .all(|(index, (comma, fragment))| match comma {
                    Some(offset) => fragment.as_bytes().get(*offset) == Some(&b','),
                    None => index <= self.first_argument() || index == count,
                })
    }
}

impl RustSyntax {
    /// Editable target in a palette call, even after removing its last argument.
    pub fn editable_call_path(&self) -> Option<&str> {
        let args = self.variadic.as_ref()?;
        let target = args.editable_target?;
        let prefix = self
            .fragments
            .get(args.first_argument())?
            .get(..args.opening)?
            .strip_suffix('(')?;
        match target {
            CallTarget::Function => Some(prefix),
            CallTarget::Method => prefix.rsplit_once('.').map(|(_, name)| name),
        }
    }

    pub fn set_call_path(&mut self, path: &str) {
        let Some(old) = self.editable_call_path() else {
            return;
        };
        let len = old.len();
        if let Some(args) = &mut self.variadic {
            let end = args.opening - 1;
            self.fragments[args.first_argument()].replace_range(end - len..end, path);
            args.opening = args.opening - len + path.len();
        }
        let category = self
            .title
            .split_once(" · ")
            .map_or("Result", |(category, _)| category);
        self.title = format!("{category} · {path}");
    }

    pub fn set_variadic(&mut self, args: VariadicArgs) {
        if args.valid(self) {
            for (slot, label) in self.inputs.iter_mut().enumerate() {
                *label = args.label(slot);
            }
            self.variadic = Some(args);
        }
    }

    pub(super) fn println() -> Self {
        Self {
            input_types: Vec::new(),
            title: "println!".into(),
            inputs: Vec::new(),
            fragments: vec!["println!();".into()],
            rust_type: None,
            variadic: Some(VariadicArgs {
                opening: "println!(".len(),
                editable_target: None,
                separators: vec![None],
                minimum: 0,
                prefix: vec!["Format".into()],
                first_named: None,
            }),
        }
    }
}

impl Graph {
    pub fn edit_arguments(&mut self, id: NodeId, edit: ArgumentEdit) -> Result<()> {
        let node = self.nodes.get_mut(&id).context("Missing call node")?;
        let start = node.kind.inputs().len();
        let syntax = node.syntax.as_mut().context("Missing call syntax")?;
        let mut args = syntax.variadic.clone().context("Call has fixed inputs")?;
        ensure!(args.valid(syntax), "Invalid argument list");
        let count = syntax.inputs.len();
        let shift;
        match edit {
            ArgumentEdit::Add => {
                let index = args.first_named.unwrap_or(count);
                shift = (start + index, true);
                if count == args.first_argument() {
                    let suffix = syntax.fragments[count].split_off(args.opening);
                    syntax.fragments.push(suffix);
                    args.separators.push(None);
                } else {
                    let separator = (index + 1).min(count);
                    syntax.fragments.insert(separator, ", ".into());
                    args.separators.insert(separator, Some(0));
                }
                syntax.inputs.push(args.label(count));
                if let Some(first_named) = &mut args.first_named {
                    *first_named += 1;
                    for link in self
                        .links
                        .iter_mut()
                        .chain(self.routes.iter_mut().map(|route| &mut route.link))
                        .filter(|link| link.to.node == id && link.to.slot >= start + index)
                    {
                        link.to.slot += 1;
                    }
                }
            }
            ArgumentEdit::Remove(index) => {
                ensure!(args.can_remove(index, count), "This argument is required");
                let mut right = syntax.fragments.remove(index + 1);
                let right_comma = args.separators.remove(index + 1);
                let left = &mut syntax.fragments[index];
                let separator = &mut args.separators[index];
                if let Some(comma) = *separator {
                    remove_comma(left, comma);
                    *separator = right_comma.map(|offset| left.len() + offset);
                } else if let Some(comma) = right_comma {
                    remove_comma(&mut right, comma);
                }
                left.push_str(&right);
                syntax.inputs.remove(index);
                args.first_named = args.first_named.and_then(|first| {
                    let first = first - usize::from(index < first);
                    (first < count - 1).then_some(first)
                });
                for (slot, name) in syntax.inputs.iter_mut().enumerate().skip(index) {
                    *name = args.label(slot);
                }
                let removed = start + index;
                shift = (removed, false);
                let remap = |link: &mut super::Link| {
                    if link.to.node != id {
                        return true;
                    }
                    if link.to.slot > removed {
                        link.to.slot -= 1;
                        true
                    } else {
                        link.to.slot != removed
                    }
                };
                self.links.retain_mut(remap);
                self.routes.retain_mut(|route| remap(&mut route.link));
            }
        }
        if syntax.title == "Tuple"
            && syntax.inputs.len() == 1
            && let Some(comma @ None) = args.separators.last_mut()
            && let Some(end) = syntax.fragments.last_mut()
        {
            end.insert(0, ',');
            *comma = Some(0);
        }
        let item = match syntax.title.as_str() {
            "Make HashMap" => Some("Pair"),
            "Make Vec" | "Make HashSet" => Some("Item"),
            _ => None,
        };
        if let Some(item) = item {
            for (index, name) in syntax.inputs.iter_mut().enumerate() {
                *name = format!("{item} {}", index + 1);
            }
        }
        syntax.variadic = Some(args);
        node.shift_defaults(shift.0, shift.1);
        Ok(())
    }
}

fn remove_comma(fragment: &mut String, offset: usize) {
    if fragment == ", " {
        fragment.clear();
    } else {
        fragment.remove(offset);
    }
}

impl RustSyntax {
    pub fn vec_repeat(&self) -> Option<bool> {
        if self.title != "Macro · vec!" {
            return None;
        }
        if self.variadic.is_some() {
            return Some(false);
        }
        (self.inputs == ["Value", "Count"] && self.fragments.len() == 3).then_some(true)
    }
}

impl Graph {
    pub fn set_vec_repeat(&mut self, id: NodeId, repeat: bool) -> Result<()> {
        let syntax = self
            .nodes
            .get(&id)
            .and_then(|n| n.syntax.as_ref())
            .context("Missing vec! node")?;
        if syntax.vec_repeat().context("Unsupported vec! syntax")? == repeat {
            return Ok(());
        }
        let count = syntax.inputs.len();
        ensure!(
            count <= 2,
            "Remove extra elements before switching to Repeat. The first two inputs become Value and Count."
        );
        for _ in count..2 {
            self.edit_arguments(id, ArgumentEdit::Add)?;
        }
        let syntax = self.nodes.get_mut(&id).and_then(|n| n.syntax.as_mut()).context("Missing vec! syntax")?;
        if repeat {
            let args = syntax.variadic.as_ref().context("Missing vec! list metadata")?;
            ensure!(args.valid(syntax), "Invalid vec! list");
            let comma = args.separators[1].context("Missing list separator")?;
            syntax.fragments[1].replace_range(comma..comma + 1, ";");
            if let Some(end) = args.separators[2] {
                syntax.fragments[2].remove(end);
            }
            syntax.variadic = None;
            syntax.inputs = vec!["Value".into(), "Count".into()];
            syntax.input_types = vec![String::new(), "usize".into()];
        } else {
            let opening = syntax.fragments[0]
                .find(['[', '(', '{'])
                .context("Missing vec! delimiter")?
                + 1;
            let semi = syn::parse_str::<syn::Token![;]>(&syntax.fragments[1])?
                .span
                .byte_range()
                .start;
            syntax.fragments[1].replace_range(semi..semi + 1, ",");
            syntax.input_types.clear();
            syntax.set_variadic(VariadicArgs {
                opening,
                separators: vec![None, Some(semi), None],
                minimum: 0,
                prefix: vec![],
                first_named: None,
                editable_target: None,
            });
        }
        Ok(())
    }
}
