use super::{Draft, Editor, TextInput};
use crate::{
    gpui_editor::{
        inspector::{Properties, action},
        picker::TypeScope,
    },
    graph::NodeId,
};
use anyhow::{Context as _, Result, ensure};
use gpui::{Context, Entity, div, prelude::*};


pub(in crate::gpui_editor) struct Fields {
    function: usize,
    original: Option<(NodeId, String)>,
    name: Entity<TextInput>,
    target: Entity<TextInput>,
    error: Option<String>,
}

pub(in crate::gpui_editor) use blueprint_application::local_alias::{aliases,cast_type,suggestion};
#[cfg(test)]
use blueprint_application::local_alias::set_cast;
#[cfg(test)]
use blueprint_application::local_alias::install;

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
        let current = aliases(self.session.graph());
        let (name, target, original) = if let Some(id) = existing {
            let (_, name, ty) = current
                .into_iter()
                .find(|v| v.0 == id)
                .context("Local type no longer exists")?;
            (name, ty, Some((id, self.session.graph().nodes[&id].value.clone())))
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
        self.session.install_local_alias(
            fields.name.read(cx).value(),
            fields.target.read(cx).value(),
            fields.original.as_ref(),
        )?;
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
            .ok_or_else(|| anyhow::anyhow!("Missing restored function"))?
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
