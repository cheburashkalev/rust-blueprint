use super::{Draft, Editor, TextInput, action};
use crate::gpui_editor::{input::Commit, inspector::Properties, picker::CONST_TYPES};
use crate::project::custom_types::{TypeDefinition, parameter_name};
use anyhow::{Context as _, Result, ensure};
use gpui::{Context, Entity, Window, div, prelude::*};
use quote::ToTokens;
use syn::{GenericParam, spanned::Spanned};

fn name_span(param: &GenericParam) -> proc_macro2::Span {
    match param {
        GenericParam::Type(p) => p.ident.span(),
        GenericParam::Const(p) => p.ident.span(),
        GenericParam::Lifetime(p) => p.lifetime.ident.span(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParameterKind {
    Type,
    Lifetime,
    Const,
}

pub(super) fn parameter_text(param: &GenericParam) -> String {
    match param {
        GenericParam::Const(p) => p.ident.to_string(),
        GenericParam::Lifetime(p) if p.attrs.is_empty() && p.bounds.is_empty() => {
            p.lifetime.ident.to_string()
        }
        _ => param.to_token_stream().to_string(),
    }
}

fn set_const_type(
    source: &mut String,
    ty: &TypeDefinition,
    index: usize,
    value: &str,
) -> Result<()> {
    ensure!(
        CONST_TYPES.contains(&value),
        "Choose a const parameter type from the list"
    );
    let Some(GenericParam::Const(param)) = ty.generics().params.iter().nth(index) else {
        anyhow::bail!("Const parameter no longer exists");
    };
    let span = param.ty.span().byte_range();
    source.replace_range(
        ty.source_offset + span.start..ty.source_offset + span.end,
        value,
    );
    Ok(())
}

fn add_parameter(source: &mut String, ty: &TypeDefinition, kind: ParameterKind) -> Result<usize> {
    let g = ty.generics();
    let names = ty.parameter_names();
    let bases: &[&str] = match kind {
        ParameterKind::Type => &["T", "U", "V"],
        ParameterKind::Lifetime => &["'a", "'b"],
        ParameterKind::Const => &["N", "M"],
    };
    let name = bases
        .iter()
        .map(|s| s.to_string())
        .chain((1..=names.len() + 1).map(|n| format!("{}{n}", bases[0])))
        .find(|name| !names.iter().any(|p| p.trim_start_matches("r#") == name))
        .context("No available parameter name")?;
    let declaration = if kind == ParameterKind::Const {
        format!("const {name}: usize")
    } else {
        name
    };
    // Lifetimes precede types and constants. Defaulted parameters come last.
    let before = g.params.iter().enumerate().find(|(_, p)| match p {
        GenericParam::Type(p) => kind == ParameterKind::Lifetime || p.default.is_some(),
        GenericParam::Const(p) => kind == ParameterKind::Lifetime || p.default.is_some(),
        GenericParam::Lifetime(_) => false,
    });
    if let Some((index, first)) = before {
        source.insert_str(
            ty.source_offset + first.span().byte_range().start,
            &format!("{declaration}, "),
        );
        return Ok(index);
    }
    if let Some(gt) = g.gt_token {
        let sep = if g.params.is_empty() || g.params.trailing_punct() {
            ""
        } else {
            ", "
        };
        source.insert_str(
            ty.source_offset + gt.span.byte_range().start,
            &format!("{sep}{declaration}"),
        );
    } else {
        let end = ty.name_offset + ty.name.rsplit("::").next().unwrap_or(&ty.name).len();
        source.insert_str(end, &format!("<{declaration}>"));
    }
    Ok(g.params.len())
}

fn remove_parameter(source: &mut String, ty: &TypeDefinition, index: usize) -> Result<()> {
    let g = ty.generics();
    let pair = g
        .params
        .pairs()
        .nth(index)
        .context("Parameter no longer exists")?;
    let (start, end) = if g.params.len() == 1 {
        (
            g.lt_token.context("Missing <")?.span,
            g.gt_token.context("Missing >")?.span,
        )
    } else {
        (
            pair.value().span(),
            pair.punct().map_or(pair.value().span(), |comma| comma.span),
        )
    };
    source.replace_range(
        ty.source_offset + start.byte_range().start..ty.source_offset + end.byte_range().end,
        "",
    );
    Ok(())
}

impl Draft {
    fn type_parameters(&self) -> Option<(&str, &[Entity<TextInput>])> {
        match self {
            Self::Type {
                key, parameters, ..
            }
            | Self::TypeName {
                key, parameters, ..
            } => Some((key, parameters)),
            Self::Member(_) => None,
        }
    }
}

impl Editor {
    pub(super) fn parameter_inputs(
        &self,
        ty: &TypeDefinition,
        cx: &mut Context<Self>,
    ) -> Vec<Entity<TextInput>> {
        ty.generics()
            .params
            .iter()
            .enumerate()
            .map(|(index, param)| {
                let original = parameter_text(param);
                let input = cx.new(|cx| TextInput::inspector_field(original.clone(), cx));
                cx.subscribe(&input, move |editor, input, event: &Commit, cx| {
                    if editor
                        .panel
                        .outline
                        .as_ref()
                        .and_then(Draft::type_parameters)
                        .and_then(|(_, rows)| rows.get(index))
                        == Some(&input)
                    {
                        let value = input.read(cx).value().trim().to_owned();
                        let result = editor.edit_parameter(index, &value, cx);
                        if result.is_err() {
                            input.update(cx, |field, cx| field.set_value(original.clone(), cx));
                        }
                        if result.is_ok() && event.save_document && editor.graph_needs_save() {
                            editor.save_current();
                        }
                        editor.property_result(result, cx);
                    }
                })
                .detach();
                input
            })
            .collect()
    }

    pub(super) fn parameter_group(
        &self,
        sheet: &mut Properties,
        key: &str,
        parameters: &[Entity<TextInput>],
        cx: &mut Context<Self>,
    ) {
        let group = sheet.group("Type parameters");
        let Some(ty) = self
            .document
            .as_ref()
            .and_then(|doc| doc.functions.types.iter().find(|ty| ty.name == key))
        else {
            return;
        };
        for (index, (input, param)) in parameters.iter().zip(&ty.generics().params).enumerate() {
            let remove = action(("remove-type-parameter", index), "×").on_click(cx.listener(
                move |e, _, _, cx| {
                    let result =
                        e.change_parameters(cx, |source, ty| remove_parameter(source, ty, index));
                    e.property_result(result, cx);
                },
            ));
            if let GenericParam::Const(p) = param {
                let current = p.ty.to_token_stream().to_string();
                let field = input.clone();
                let picker = self.const_type_picker(
                    ("const-parameter-type", index),
                    &current,
                    cx,
                    move |editor, value, _, cx| {
                        if editor
                            .panel
                            .outline
                            .as_ref()
                            .and_then(Draft::type_parameters)
                            .and_then(|(_, rows)| rows.get(index))
                            != Some(&field)
                        {
                            return;
                        }
                        let result = editor.change_parameters(cx, |source, ty| {
                            set_const_type(source, ty, index, value)
                        });
                        editor.property_result(result, cx);
                    },
                );
                group.columns(
                    format!("Const parameter {} {current}", p.ident),
                    div()
                        .flex()
                        .gap_1()
                        .items_center()
                        .child(div().text_color(gpui::rgb(0xa6adb5)).child("const"))
                        .child(div().flex_1().min_w_0().child(input.clone())),
                    div()
                        .flex()
                        .gap_1()
                        .items_center()
                        .child(div().flex_1().min_w_0().child(picker))
                        .child(remove.flex_shrink_0()),
                );
                continue;
            }
            group.row(
                if matches!(param, GenericParam::Lifetime(_)) {
                    "Lifetime"
                } else {
                    "Type"
                },
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(input.clone()))
                    .child(remove),
            );
        }
        let add =
            action("add-type-parameter", "+ Add parameter").on_click(cx.listener(|e, _, w, cx| {
                let result = e.new_parameter(ParameterKind::Type, w, cx);
                e.property_result(result, cx);
            }));
        let other = self.select_option(
            "other-generic-parameters",
            "More",
            vec![
                ("Add lifetime".into(), ParameterKind::Lifetime),
                ("Add const parameter".into(), ParameterKind::Const),
            ],
            cx,
            |e, kind, w, cx| {
                let result = e.new_parameter(kind, w, cx);
                e.property_result(result, cx);
            },
        );
        group.control(
            "Add parameter",
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(add)
                .child(div().w(gpui::px(65.)).child(other)),
        );
    }

    fn parameter_definition(&self) -> Result<(&TypeDefinition, &str)> {
        ensure!(!self.file_actions.busy(), "Wait for the rename to finish");
        let (key, _) = self
            .panel
            .outline
            .as_ref()
            .and_then(Draft::type_parameters)
            .context("Select a type")?;
        let doc = self.document.as_ref().context("Open a Rust file")?;
        let ty = doc
            .functions
            .types
            .iter()
            .find(|t| t.name == key)
            .context("Type no longer exists")?;
        Ok((ty, &doc.source))
    }

    fn change_parameters<T>(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut String, &TypeDefinition) -> Result<T>,
    ) -> Result<T> {
        let (ty, source) = self.parameter_definition()?;
        let key = ty.name.clone();
        let mut source = source.to_owned();
        let result = edit(&mut source, ty)?;
        ty.sync_method_impls(&mut source)?;
        self.write_outline_source(source, crate::gpui_editor::Document::save_type_parameters)?;
        self.select_outline_type(&key, cx)?;
        Ok(result)
    }

    fn new_parameter(
        &mut self,
        kind: ParameterKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let index = self.change_parameters(cx, |source, ty| add_parameter(source, ty, kind))?;
        if let Some(input) = self
            .panel
            .outline
            .as_ref()
            .and_then(Draft::type_parameters)
            .and_then(|(_, rows)| rows.get(index))
        {
            input.update(cx, |field, cx| field.focus_and_select_all(window, cx));
        }
        Ok(())
    }

    fn edit_parameter(&mut self, index: usize, value: &str, cx: &mut Context<Self>) -> Result<()> {
        let (ty, _) = self.parameter_definition()?;
        let param = ty
            .generics()
            .params
            .iter()
            .nth(index)
            .context("Parameter no longer exists")?;
        let old = parameter_name(param);
        if matches!(param, GenericParam::Const(_)) {
            let name = syn::parse_str::<syn::Ident>(value)
                .context("Enter just the const parameter name, for example N")?;
            return self.rename_parameter(index, &old, &name.to_string(), cx);
        }
        let lifetime;
        let value = if matches!(param, GenericParam::Lifetime(_))
            && syn::parse_str::<syn::Ident>(value).is_ok()
        {
            lifetime = format!("'{value}");
            &lifetime
        } else {
            value
        };
        let edited = syn::parse_str::<GenericParam>(value)
            .context("Enter one generic parameter, such as T")?;
        let name = parameter_name(&edited);
        ensure!(
            std::mem::discriminant(param) == std::mem::discriminant(&edited),
            "Keep the same parameter kind"
        );
        ensure!(
            name != "'static" && name != "'_",
            "Choose a lifetime name such as a or data"
        );
        if old == name {
            if param.to_token_stream().to_string() == edited.to_token_stream().to_string() {
                return Ok(());
            }
            let span = param.span().byte_range();
            let range = ty.source_offset + span.start..ty.source_offset + span.end;
            return self.change_parameters(cx, |source, _| {
                source.replace_range(range, value);
                Ok(())
            });
        }
        // Replacing the entire field with just a name retains bounds, attributes and defaults.
        if value != name {
            let mut expected = param.clone();
            match (&mut expected, &edited) {
                (GenericParam::Type(a), GenericParam::Type(b)) => a.ident = b.ident.clone(),
                (GenericParam::Const(a), GenericParam::Const(b)) => a.ident = b.ident.clone(),
                (GenericParam::Lifetime(a), GenericParam::Lifetime(b)) => {
                    a.lifetime = b.lifetime.clone()
                }
                _ => anyhow::bail!("Rename the parameter before editing its declaration"),
            }
            ensure!(
                expected.to_token_stream().to_string() == edited.to_token_stream().to_string(),
                "Rename the parameter before editing its declaration"
            );
        }
        self.rename_parameter(index, &old, &name, cx)
    }

    fn rename_parameter(
        &mut self,
        index: usize,
        old: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if old == name {
            return Ok(());
        }
        ensure!(
            !self
                .parameter_definition()?
                .0
                .parameter_names()
                .iter()
                .any(|p| p.trim_start_matches("r#") == name.trim_start_matches("r#")),
            "A parameter named {name} already exists"
        );
        if self.graph_needs_save() {
            self.save()?;
        }
        let (ty, _) = self.parameter_definition()?;
        let param = ty
            .generics()
            .params
            .iter()
            .nth(index)
            .context("Parameter no longer exists")?;
        ensure!(
            parameter_name(param) == old,
            "Parameter changed before rename"
        );
        let offset = ty.source_offset + name_span(param).byte_range().start;
        let owner = ty.name.rsplit("::").next().unwrap_or(&ty.name).to_owned();
        let selection = self.symbol_selection().context("Select a type")?;
        self.start_symbol_rename(offset, name, cx)?;
        self.file_actions.restore = Some((selection, owner));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use crate::project::reverse::Functions;

    #[test]
    fn changing_const_type_edits_only_its_type_and_matching_impls() -> Result<()> {
        let mut source = "/* café */ struct Packet<const N /* capacity */: usize = 8>; impl<const M: usize> Packet<M> { fn size(&self) {} }".to_owned();
        let ty = &Functions::parse(&source)?.types[0];
        assert_eq!(parameter_text(&ty.generics().params[0]), "N");
        let original = source.clone();
        assert!(set_const_type(&mut source, ty, 0, "String").is_err());
        assert_eq!(source, original);
        set_const_type(&mut source, ty, 0, "u16")?;
        ty.sync_method_impls(&mut source)?;
        assert!(source.contains("N /* capacity */: u16 = 8"));
        let compact = source.split_whitespace().collect::<String>();
        assert!(compact.contains("impl<constM:u16>Packet<M>"));
        Ok(())
    }

    #[test]
    fn method_graph_survives_adding_a_type_parameter_and_the_project_builds() -> Result<()> {
        use crate::gpui_editor::Document;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("lib.rs");
        let mut source = "mod api { pub struct Record {} }".to_owned();
        let target = |source: &mut String, signature| -> Result<()> {
            Functions::parse(source)?.method_targets["api::Record"].insert(source, signature, "\n")
        };
        target(&mut source, "pub fn before(&self)")?;
        std::fs::write(&path, &source)?;
        let mut doc = Document::open(&path)?;
        let mut graph = doc.select_graph(0)?;
        graph.nodes.values_mut().next().unwrap().position = [321., 654.];
        doc.save_graph(0, &graph)?;
        source = doc.source.clone();
        let ty = &doc.functions.types[0];
        add_parameter(&mut source, ty, ParameterKind::Type)?;
        ty.sync_method_impls(&mut source)?;
        doc.save_type_parameters(&source)?;
        assert_eq!(Document::open(&path)?.select_graph(0)?, graph);
        // A second method is created after the type already has a parameter.
        target(&mut source, "pub fn after(&self)")?;
        let source = source.replace("Record<T> {}", "Record<T> { value: T }");
        std::fs::write(&path, &source)?;
        let result = std::process::Command::new("rustc")
            .args(["--edition=2024", "--crate-type=lib", "--emit=metadata"])
            .arg(&path)
            .arg("-o")
            .arg(dir.path().join("test.rmeta"))
            .output()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(())
    }

    #[test]
    fn changing_enum_parameters_preserves_local_names_and_specializations() -> Result<()> {
        let mut source = "mod api { enum E<Value = u8> { V(Value) } impl<T> E<T> { fn f(&self) {} } impl E<u8> {} } mod other { enum E {} impl E {} }".to_owned();
        let before = Functions::parse(&source)?;
        let ty = &before.types[0];
        let index = add_parameter(&mut source, ty, ParameterKind::Const)?;
        ty.sync_method_impls(&mut source)?;
        let compact = source.split_whitespace().collect::<String>();
        assert!(compact.contains("impl<constN:usize,T>E<N,T>{fnf(&self){}"));
        assert!(source.contains("impl E<u8> {}"));
        assert!(source.ends_with("mod other { enum E {} impl E {} }"));
        let updated = Functions::parse(&source)?;
        remove_parameter(&mut source, &updated.types[0], index)?;
        updated.types[0].sync_method_impls(&mut source)?;
        assert!(
            source
                .split_whitespace()
                .collect::<String>()
                .contains("impl<T>E<T>")
        );
        Ok(())
    }

    #[test]
    fn rename_generic_updates_its_bound_and_payload_in_scope() -> Result<()> {
        use crate::analyzer::{Session, session::Documents};
        use crate::gpui_editor::files::rename_symbol;
        use std::{fs, sync::Arc};
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='generic_rename'\nversion='0.1.0'\nedition='2024'\n",
        )?;
        fs::create_dir(root.join("src"))?;
        let file = root.join("src/lib.rs");
        let source =
            "struct Packet<'a, T, const N: usize>(&'a [T; N]) where T: Clone;\nstruct Other<T>(T);";
        fs::write(&file, source)?;
        let mut session = Session::start_with_wake(root, None, Arc::new(|| {}))?;
        for (index, name) in [(0, "'data"), (1, "Value"), (2, "SIZE")] {
            let source = fs::read_to_string(&file)?;
            let parsed = Functions::parse(&source)?;
            let ty = &parsed.types[0];
            let offset =
                ty.source_offset + name_span(&ty.generics().params[index]).byte_range().start;
            session.sync(Documents::from([(
                file.clone(),
                Arc::from(source.as_str()),
            )]))?;
            rename_symbol(&session.view, (&file, &source, offset), name)?;
        }
        assert_eq!(
            fs::read_to_string(file)?,
            "struct Packet<'data, Value, const SIZE: usize>(&'data [Value; SIZE]) where Value: Clone;\nstruct Other<T>(T);"
        );
        Ok(())
    }

    #[test]
    fn parameter_buttons_preserve_source_and_respect_defaults() -> Result<()> {
        let before = "\u{feff}mod api { /* café */ struct Pair<'a, r#T, E = ()>(&'a T, E); }";
        let mut source = before.to_owned();
        let definition = &Functions::parse(&source)?.types[0];
        let index = add_parameter(&mut source, definition, ParameterKind::Type)?;
        let parsed = Functions::parse(&source)?;
        assert_eq!(parsed.types[0].parameter_names(), ["'a", "r#T", "U", "E"]);
        remove_parameter(&mut source, &parsed.types[0], index)?;
        assert_eq!(source.replace(",  E", ", E"), before);
        for declaration in ["struct A;", "enum A { First }", "type A = u32;"] {
            let mut source = declaration.to_owned();
            let index = add_parameter(
                &mut source,
                &Functions::parse(declaration)?.types[0],
                ParameterKind::Type,
            )?;
            let parsed = Functions::parse(&source)?;
            assert_eq!(parsed.types[0].display_name(), "A<T>");
            remove_parameter(&mut source, &parsed.types[0], index)?;
            assert_eq!(source, declaration);
        }
        Ok(())
    }
}
