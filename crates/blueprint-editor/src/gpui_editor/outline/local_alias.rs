use super::{Draft, Editor, TextInput};
use crate::{
    gpui_editor::{
        inspector::{Properties, action},
        picker::TypeScope,
    },
    graph::{Graph, Kind, Link, NodeId, Pin, RustAction, RustSyntax},
};
use anyhow::{Context as _, Result, ensure};
use gpui::{Context, Entity, div, prelude::*};
use std::collections::BTreeSet;
use syn::spanned::Spanned;

pub(in crate::gpui_editor) struct Fields {
    function: usize,
    original: Option<(NodeId, String)>,
    name: Entity<TextInput>,
    target: Entity<TextInput>,
    error: Option<String>,
}

// Only follow the outer execution chain: a type declared inside a loop
// or a match arm is not visible throughout the function.
pub(in crate::gpui_editor) fn aliases(graph: &Graph) -> Vec<(NodeId, String, String)> {
    let mut result = Vec::new();
    let Some((&start, _)) = graph.nodes.iter().find(|(_, n)| n.kind == Kind::Start) else {
        return result;
    };
    let mut seen = BTreeSet::new();
    let mut pin = Pin {
        node: start,
        slot: 0,
    };
    while seen.insert(pin.node) {
        let Some(link) = graph.links.iter().find(|l| l.from == pin) else {
            break;
        };
        let id = link.to.node;
        let Some(n) = graph.nodes.get(&id) else { break };
        if n.kind == Kind::RustAction(RustAction::Item)
            && let Ok(item) = syn::parse_str::<syn::ItemType>(&n.value)
            && item.generics.params.is_empty()
        {
            result.push((
                id,
                item.ident.to_string(),
                n.value[item.ty.span().byte_range()].to_owned(),
            ));
        }
        let Some(slot) = (0..n.pin_count(true))
            .find(|&i| matches!(n.pin(i, true), Some(("Then", crate::graph::Signal::Flow))))
        else {
            break;
        };
        pin = Pin { node: id, slot };
    }
    result
}
fn suggestion(output: &str) -> Option<(String, String)> {
    let syn::Type::Path(path) = syn::parse_str::<syn::Type>(output).ok()? else {
        return None;
    };
    let q = path.qself.as_ref()?;
    let owner = &output[q.ty.span().byte_range()];
    if owner == "Self" {
        return None;
    }
    Some((
        path.path.segments.last()?.ident.to_string(),
        output.to_owned(),
    ))
}
fn install(
    graph: &mut Graph,
    name: &str,
    target: &str,
    original: Option<&(NodeId, String)>,
) -> Result<NodeId> {
    let name = name.trim();
    let target = target.trim();
    let id = syn::parse_str::<syn::Ident>(name).context("Enter a type name such as StateType")?;
    ensure!(id.to_string() == name, "Enter only the alias name");
    let ty = syn::parse_str::<syn::Type>(target).context("Select a target type")?;
    ensure!(
        !matches!(ty, syn::Type::Infer(_) | syn::Type::ImplTrait(_)),
        "Choose a concrete type"
    );
    let mut words = target.split(|c: char| !c.is_alphanumeric() && c != '_');
    ensure!(
        !words.any(|s| s == "Self"),
        "A local type cannot capture Self. Select the named structure instead."
    );
    ensure!(
        !matches!(&ty,syn::Type::Path(p) if p.path.is_ident(&id)),
        "A local type cannot refer to itself"
    );
    ensure!(
        !aliases(graph)
            .iter()
            .any(|(node, n, _)| Some(*node) != original.map(|o| o.0)
                && n.trim_start_matches("r#") == name.trim_start_matches("r#")),
        "Local type {name} already exists"
    );
    if let Some((node, old)) = original {
        let n = graph.nodes.get_mut(node).context("Local type removed")?;
        ensure!(
            n.value == *old && n.kind == Kind::RustAction(RustAction::Item),
            "Local type changed. Reopen it."
        );
        let item = syn::parse_str::<syn::ItemType>(old)?;
        let mut value = old.clone();
        value.replace_range(item.ty.span().byte_range(), target);
        syn::parse_str::<syn::ItemType>(&value)?;
        n.value = value;
        return Ok(*node);
    }
    let value = format!("type {name} = {target};");
    syn::parse_str::<syn::ItemType>(&value)?;
    let (&start, entry) = graph
        .nodes
        .iter()
        .find(|(_, n)| n.kind == Kind::Start)
        .context("Missing Start node")?;
    let [x, y] = entry.position;
    let pin = Pin {
        node: start,
        slot: 0,
    };
    let next = graph.links.iter().find(|l| l.from == pin).map(|l| l.to);
    let mut position = [x + 270., y];
    if next.is_some()
        && graph.nodes.iter().any(|(&id, n)| {
            id != start
                && (n.position[0] - position[0]).abs() < 250.
                && (n.position[1] - y).abs() < 125.
        })
    {
        position = [x, y];
        graph.nodes.get_mut(&start).unwrap().position[0] -= 270.;
    }
    let node = graph.add(Kind::RustAction(RustAction::Item), position)?;
    graph.nodes.get_mut(&node).unwrap().value = value;
    let exec = Pin { node, slot: 0 };
    graph.connect(Link {
        from: pin,
        to: exec,
    })?;
    if let Some(to) = next {
        graph.connect(Link { from: exec, to })?;
    }
    Ok(node)
}

pub(in crate::gpui_editor) fn cast_type(s: &RustSyntax) -> Option<&str> {
    if s.title != "Cast" || s.fragments.len() != 2 {
        return None;
    }
    let suffix = &s.fragments[1];
    let (_, ty) = suffix.split_once(" as ")?;
    syn::parse_str::<syn::Type>(ty).ok()?;
    Some(ty)
}
pub(in crate::gpui_editor) fn set_cast(s: &mut RustSyntax, ty: &str) -> Result<()> {
    syn::parse_str::<syn::Type>(ty)?;
    let len = cast_type(s).context("Select a Cast node")?.len();
    let suffix = &mut s.fragments[1];
    suffix.truncate(suffix.len() - len);
    suffix.push_str(ty);
    s.rust_type = Some(ty.to_owned());
    Ok(())
}

impl Editor {
    pub(super) fn begin_alias(
        &mut self,
        existing: Option<NodeId>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let doc = self.session.document.as_ref().context("Open a Rust file")?;
        let f = doc
            .functions
            .items
            .get(self.session.function)
            .filter(|f| f.has_body())
            .context("Select a function with a body")?;
        let current = aliases(&self.session.graph);
        let (name, target, original) = if let Some(id) = existing {
            let (_, name, ty) = current
                .into_iter()
                .find(|v| v.0 == id)
                .context("Local type no longer exists")?;
            (name, ty, Some((id, self.session.graph.nodes[&id].value.clone())))
        } else {
            let (name, ty) = suggestion(&f.settings(&doc.source)?.output)
                .filter(|(name, _)| !current.iter().any(|v| v.1 == *name))
                .unwrap_or_default();
            (name, ty, None)
        };
        self.select_outline_properties();
        self.panel.outline = Some(Draft::LocalAlias(Fields {
            function: self.session.function,
            original,
            name: cx.new(|cx| TextInput::new(name, cx)),
            target: cx.new(|cx| TextInput::new(target, cx)),
            error: None,
        }));
        self.reveal_inspector_group("Local type alias", cx);
        self.reveal_symbol_details(true);
        Ok(())
    }
    fn save_alias(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let Some(Draft::LocalAlias(fields)) = &self.panel.outline else {
            return Ok(());
        };
        ensure!(
            fields.function == self.session.function,
            "Select the function again"
        );
        let mut graph = self.session.graph.clone();
        install(
            &mut graph,
            fields.name.read(cx).value(),
            fields.target.read(cx).value(),
            fields.original.as_ref(),
        )?;
        self.session.graph = graph;
        self.changed();
        self.panel.outline = None;
        self.sidebar.closed_sections.remove("Local types");
        self.sidebar
            .symbol_filter
            .field("Search symbols", cx)
            .update(cx, |f, cx| f.set_value("", cx));
        self.sidebar.outline_scroll.scroll_to_bottom();
        Ok(())
    }
    pub(super) fn alias_form(
        &self,
        sheet: &mut Properties,
        fields: &Fields,
        cx: &mut Context<Self>,
    ) {
        let group = sheet.group("Local type alias");
        let Some(f) = self.session
            .document
            .as_ref()
            .and_then(|d| d.functions.items.get(self.session.function))
        else {
            return;
        };
        group.value("Function", f.name.clone());
        let creating = fields.original.is_none();
        if creating {
            group.row("Name", fields.name.clone());
        } else {
            group.value("Name", fields.name.read(cx).value().to_owned());
        }
        group.row(
            "Target type",
            self.type_choices_in(
                fields.target.clone(),
                None,
                f.module_path(),
                TypeScope::LocalAlias,
                cx,
            ),
        );
        if let Some(error) = &fields.error {
            group.value("Not saved", error.clone());
        }
        let cancel = action("cancel-local-alias", "Cancel").on_click(cx.listener(|e, _, _, cx| {
            e.panel.outline = None;
            cx.notify();
        }));
        let save = action(
            "create-local-alias",
            if creating { "Create" } else { "Apply" },
        )
        .on_click(cx.listener(|e, _, _, cx| {
            let result = e.save_alias(cx);
            if let Err(error) = &result
                && let Some(Draft::LocalAlias(fields)) = &mut e.panel.outline
            {
                fields.error = Some(format!("{error:#}"));
            }
            e.property_result(result, cx);
        }));
        group.control(
            "Create Apply",
            div().flex().gap_1().child(cancel).child(save),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::reverse::Functions;

    #[test]
    fn mangle_seed_local_type_and_cast() -> Result<()> {
        let src = r#"
type StateType = u8;
trait RandomNumberEngine { type StateType; }
struct PCG32Fast;
impl RandomNumberEngine for PCG32Fast { type StateType = u64; }
impl PCG32Fast {
    const DEFAULT_SEED: u64 = 0xcafef00dd15ea5e5;
    fn mangle_seed(seed: Option<<Self as RandomNumberEngine>::StateType>) -> <PCG32Fast as RandomNumberEngine>::StateType {
        seed.unwrap_or(Self::DEFAULT_SEED) | (3 as i64)
    }
}
fn main(){
    assert_eq!(PCG32Fast::mangle_seed(None),0xcafef00dd15ea5e7);
    assert_eq!(PCG32Fast::mangle_seed(Some(4)),7);
    assert_eq!(StateType::BITS,8);
}
"#;
        let parsed = Functions::parse(src)?;
        let fun = parsed
            .items
            .iter()
            .find(|f| f.name.ends_with("mangle_seed"))
            .context("method")?;
        let (name, target) = suggestion(&fun.settings(src)?.output).context("suggestion")?;
        assert_eq!(name, "StateType");
        let mut graph = fun.graph(src)?;
        let id = install(&mut graph, &name, &target, None)?;
        assert_eq!(aliases(&graph).len(), 1);
        assert!(install(&mut graph, &name, "u32", None).is_err());
        assert!(
            install(
                &mut graph,
                "Other",
                "<Self as RandomNumberEngine>::StateType",
                None
            )
            .is_err()
        );
        let cast = graph
            .nodes
            .values_mut()
            .filter_map(|n| n.syntax.as_mut())
            .find(|s| s.title == "Cast")
            .context("cast node")?;
        set_cast(cast, &target)?;
        set_cast(cast, &name)?;
        let updated = fun.replace_body(src, &graph)?;
        assert!(
            updated.contains("type StateType = <PCG32Fast as RandomNumberEngine>::StateType;"),
            "{updated}"
        );
        let reopened = Functions::parse(&updated)?;
        let restored = reopened
            .items
            .iter()
            .find(|f| f.name.ends_with("mangle_seed"))
            .unwrap()
            .graph(&updated)?;
        assert_eq!(aliases(&restored).len(), 1);
        let old = graph.nodes[&id].value.clone();
        install(&mut graph, &name, "u64", Some(&(id, old)))?;
        assert_eq!(aliases(&graph)[0].2, "u64");
        let dir = tempfile::tempdir()?;
        let exe = dir
            .path()
            .join(format!("check{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(dir.path().join("test.rs"), &updated)?;
        let result = std::process::Command::new("rustc")
            .current_dir(dir.path())
            .args(["--edition=2024", "test.rs", "-o"])
            .arg(&exe)
            .output()?;
        ensure!(
            result.status.success(),
            "{updated}\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
        ensure!(
            std::process::Command::new(exe).status()?.success(),
            "seed mismatch"
        );
        Ok(())
    }
}
