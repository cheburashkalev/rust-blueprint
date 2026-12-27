use crate::gpui_editor::graphite as theme;
use super::{Draft, Editor, TextInput, action};
use crate::gpui_editor::{input::Commit, inspector::Properties, picker::CONST_TYPES};
use crate::project::custom_types::{TypeDefinition, bounds, parameter_name};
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
            Self::LocalAlias(_) | Self::Trait { .. } | Self::Member(_) | Self::Bounds(_) => None,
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
                        if result.is_ok() && event.save_document && editor.session.graph_needs_save() {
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
        let Some(ty) = self.session
            .document
            .as_ref()
            .and_then(|doc| doc.functions.types.iter().find(|ty| ty.name == key))
        else {
            return;
        };
        let group = sheet.group("Type parameters");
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
                        .child(div().text_color(gpui::rgb(theme::QUIET)).child("const"))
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
            if let Some(doc) = &self.session.document {
                for site in doc
                    .functions
                    .bound_sites
                    .iter()
                    .filter(|site| site.range.contains(&ty.name_offset))
                {
                    self.bound_rows(group, site, Some(&parameter_name(param)), Some(key), cx);
                }
            }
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
        let doc = self.session.document.as_ref().context("Open a Rust file")?;
        let ty = doc
            .functions
            .types
            .iter()
            .find(|t| t.name == key)
            .context("Type no longer exists")?;
        Ok((ty, &doc.source))
    }

    pub(in crate::gpui_editor) fn declaration_bounds(
        &self,
        sheet: &mut Properties,
        offset: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = &self.session.document else { return };
        for site in doc
            .functions
            .bound_sites
            .iter()
            .filter(|site| site.range.contains(&offset))
        {
            let group = sheet.group(&format!("Bounds - {}", site.label));
            self.bound_rows(group, site, None, None, cx);
        }
    }

    fn bound_rows(
        &self,
        group: &mut crate::gpui_editor::inspector::Group,
        site: &bounds::Site,
        filter: Option<&str>,
        key: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = &self.session.document else { return };
        let mut names = std::collections::BTreeSet::new();
        names.insert("'static".to_owned());
        for lt in site.generics.lifetimes() {
            names.insert(lt.lifetime.to_string());
        }
        let lifetimes = names.clone();
        names.insert("?Sized".into());
        names.extend(doc.functions.traits.iter().map(|t| t.name.clone()));
        names.extend(doc.functions.bound_imports.keys().cloned());
        names.extend(
            crate::project::custom_types::bounds::PRELUDE
                .iter()
                .map(|s| s.to_string()),
        );
        names.extend(
            self.session.standard
                .iter()
                .flat_map(|lib| lib.types.iter())
                .filter(|(_, d)| d.url.as_deref().is_some_and(|v| v.contains("/trait.")))
                .chain(self.libs.indexed_traits())
                .map(|(name, _)| name.clone()),
        );
        for (number, row) in site.groups.iter().enumerate() {
            if let Some(f) = filter
                && f != row.name
                    && (site
                        .generics
                        .params
                        .iter()
                        .any(|p| parameter_name(p) == row.name)
                        || site
                            .generics
                            .params
                            .first()
                            .is_none_or(|p| parameter_name(p) != f))
                {
                    continue;
                }
            let title = if row.predicate {
                format!("where {}", row.name)
            } else {
                format!("{} bounds", row.name)
            };
            let options = if row.lifetime { &lifetimes } else { &names };
            for index in 0..=row.entries.len() {
                let entry = row.entries.get(index);
                let selected = entry.map(|_| index);
                let id = format!("bound-{}-{number}-{index}", site.range.start);
                let owner_key = key.map(str::to_owned);
                let revision = doc.revision();
                let identity = doc.identity.clone();
                let edit = row.clone();
                let commit = move |editor: &mut Self,
                                   value: Option<&str>,
                                   cx: &mut Context<Self>|
                      -> Result<()> {
                    let doc = editor.session.document.as_ref().context("Open a Rust file")?;
                    ensure!(
                        doc.identity == identity && doc.revision() == revision,
                        "Declaration has changed"
                    );
                    if owner_key.is_some() {
                        editor.change_parameters(cx, |source, _| {
                            edit.edit(source, selected, value)
                        })?;
                    } else {
                        let mut source = doc.source.clone();
                        edit.edit(&mut source, selected, value)?;
                        let store = editor.services.documents;
                        editor.write_outline_source(
                            source,
                            |doc, source| doc.save_type_parameters(store,source),
                        )?;
                        editor.panel.signature = None;
                    }
                    Ok(())
                };
                let apply = commit.clone();
                let label = entry
                    .and_then(|(_, r)| doc.source.get(r.clone()))
                    .unwrap_or("+ Add bound");
                let picker = self.picker(
                    id.clone(),
                    label,
                    options
                        .iter()
                        .filter(|v| **v != row.name)
                        .cloned()
                        .collect(),
                    crate::gpui_editor::picker::InputMode::Bound,
                    cx,
                    move |e, value, _, cx| {
                        let result = apply(e, Some(value), cx);
                        e.property_result(result, cx);
                    },
                );
                let mut line = div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .min_w_0()
                    .child(div().flex_1().min_w_0().child(picker));
                if entry.is_some() {
                    let commit = commit.clone();
                    line = line.child(action(format!("{id}-remove"), "\u{d7}").on_click(
                        cx.listener(move |e, _, _, cx| {
                            let result = commit(e, None, cx);
                            e.property_result(result, cx);
                        }),
                    ));
                }
                group.row(&title, line);
                if let Some((bound, _)) = entry
                    && let Ok(syn::TypeParamBound::Trait(t)) =
                        syn::parse_str::<syn::TypeParamBound>(&bound.text)
                    && let Some(segment) = t.path.segments.last()
                {
                    let definition = self.bound_definition(&t);
                    if definition.is_none()
                        && !names.iter().any(|n| {
                            n.rsplit("::")
                                .next()
                                .is_some_and(|leaf| segment.ident == leaf)
                        })
                    {
                        group.value(
                            "Unresolved",
                            format!("{} - check with Cargo", segment.ident),
                        );
                    }
                    for (number, field) in bounds::argument_fields(&t, definition.as_ref())
                        .into_iter()
                        .enumerate()
                    {
                        let edit = commit.clone();
                        let original = t.clone();
                        let current = field.current.clone();
                        let name = field.label.clone();
                        let context = key
                            .map_or(crate::gpui_editor::picker::TypeScope::Function, |k| {
                                crate::gpui_editor::picker::TypeScope::Owner(k.to_owned())
                            });
                        let scope = key
                            .and_then(|k| doc.functions.types.iter().find(|ty| ty.name == k))
                            .map_or(&[][..], |t| t.scope.as_slice());
                        let control = self.rust_type_picker(
                            format!("{id}-arg-{number}"),
                            &current,
                            None,
                            scope,
                            context,
                            cx,
                            move |e, value, _, cx| {
                                let result = field
                                    .apply(original.clone(), value)
                                    .and_then(|text| edit(e, Some(&text), cx));
                                e.property_result(result, cx);
                            },
                        );
                        group.row(format!("{}::{name}", segment.ident), control);
                    }
                }
            }
        }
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
        let store = self.services.documents;
        self.write_outline_source(source, |doc, source| doc.save_type_parameters(store,source))?;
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
        if self.session.graph_needs_save() {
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

    fn compile_bound_source(source: &str) -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("lib.rs"), source)?;
        let output = std::process::Command::new("rustc")
            .current_dir(dir.path())
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "--emit=metadata",
                "lib.rs",
            ])
            .output()?;
        ensure!(
            output.status.success(),
            "{source}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }

    fn bound_edit(
        source: &mut String,
        label: &str,
        name: &str,
        predicate: bool,
        index: Option<usize>,
        value: Option<&str>,
    ) -> Result<()> {
        let doc = Functions::parse(source)?;
        let site = doc
            .bound_sites
            .iter()
            .find(|s| s.label == label)
            .context("site")?;
        let group = site
            .groups
            .iter()
            .find(|r| r.name == name && r.predicate == predicate)
            .context("bound group")?;
        group.edit(source, index, value)?;
        if let Some(ty) = doc
            .types
            .iter()
            .find(|t| site.range.contains(&t.name_offset))
        {
            ty.sync_method_impls(source)?;
        }
        Ok(())
    }

    #[test]
    fn generic_bounds_update_impl_associated_type() -> Result<()> {
        let mut source =
            "struct Seq<T: Iterator<Item=u8>>(T); impl<U: Send + Iterator<Item=u8>> Seq<U> {}"
                .to_owned();
        bound_edit(
            &mut source,
            "Seq",
            "T",
            false,
            Some(0),
            Some("Iterator<Item=String>"),
        )?;
        assert!(
            !source.contains("u8") && source.contains("Send"),
            "{source}"
        );
        compile_bound_source(&source)
    }

    #[test]
    fn generic_bounds_preserve_declaration_and_independent_impl_requirements() -> Result<()> {
        let mut source = r#"/// Keep documentation.
#[derive(Clone)]
pub struct Matrix2<T, /* other */ U = usize> { values: Vec<T>, count: U }
impl<V: Send, W> Matrix2<V,W> where W: Copy { fn read<X: Sync>(&self) {} }
trait Marker {}
impl<A, B> Marker for Matrix2<A,B> where B: Sync {}
"#
        .to_owned();
        for bound in ["Default", "Clone"] {
            bound_edit(&mut source, "Matrix2", "T", false, None, Some(bound))?;
        }
        assert!(
            source.contains("Matrix2<T: Default + Clone, /* other */ U = usize>"),
            "{source}"
        );
        assert!(source.contains("impl<V: Send + Default + Clone, W>"));
        assert!(source.contains("where W: Copy { fn read<X: Sync>"));
        assert!(source.starts_with("/// Keep documentation.\n#[derive(Clone)]"));
        compile_bound_source(&source)?;
        bound_edit(&mut source, "Matrix2", "U", true, None, Some("Sync"))?;
        compile_bound_source(&source)?;
        bound_edit(&mut source, "Matrix2", "U", true, Some(0), None)?;
        bound_edit(&mut source, "Matrix2", "T", false, Some(1), Some("Sync"))?;
        bound_edit(&mut source, "Matrix2", "T", false, Some(0), None)?;
        assert!(source.contains("Matrix2<T: Sync, /* other */ U = usize>"));
        compile_bound_source(&source)
    }

    #[test]
    fn generic_bounds_methods_traits_aliases_impls_and_where_compile() -> Result<()> {
        let mut s = r#"pub enum Message<'a, T, U> { A(&'a T), B(U) }
trait Convert<F> { fn apply<X>(&self, x:X); }
struct Wrapper<T>(T);
impl<T> Wrapper<T> { fn map<U>(&self, x:U) {} }
type Values<T> = Vec<T>;
fn process<T,F>(t:T,f:F) where T: Send {}
"#
        .to_owned();
        for (label, param, predicate, bound) in [
            ("Message", "T", false, "'a"),
            ("Message", "U", false, "AsRef<str>"),
            ("trait Convert", "F", false, "for<'a> Fn(&'a str)"),
            ("fn apply", "X", true, "Into<String>"),
            ("impl Wrapper < T >", "T", false, "Clone"),
            ("fn map", "U", false, "Iterator<Item = String>"),
            ("Values", "T", false, "Clone"),
            ("fn process", "T", true, "Sync"),
            ("fn process", "T", true, "'static"),
            ("fn process", "F", true, "for<'a> Fn(&'a str)"),
        ] {
            bound_edit(&mut s, label, param, predicate, None, Some(bound))?;
        }
        compile_bound_source(&s)?;
        bound_edit(&mut s, "fn process", "F", true, Some(0), None)?;
        compile_bound_source(&s)
    }

    #[test]
    #[ignore = "native GPUI and Rust toolchain"]
    fn generic_bounds_editor_history_reopen_and_member_lookup() -> Result<()> {
        use crate::gpui_editor::{Document, run_window_test};
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("lib.rs");
        std::fs::write(
            &path,
            r#"pub struct Dimensions;
pub struct Matrix2<T> { dimensions: Dimensions, values: Vec<T> }
trait Produce<A> {type Output; fn produce(&self, a:A)->Self::Output;}
fn use_bounds<T: Default + Clone, I, P: Produce<u8,Output=bool>>(v:T, i:I, p:P) where I: Iterator<Item=String> {}
"#,
        )?;
        if std::env::var_os("RUST_BLUEPRINT_TEST_BOUNDS_WINDOW").is_some() {
            use crate::gpui_editor::{input, picker, shortcuts};
            use gpui::AppContext;
            let file = path.clone();
            gpui_platform::application().run(move |cx| {
                input::init(cx);
                picker::init(cx);
                shortcuts::bind(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        titlebar: Some(gpui::TitlebarOptions {
                            title: Some("Matrix2 bounds test".into()),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    move |w, cx| {
                        cx.new(|cx| {
                            let mut e = Editor::new(w, cx);
                            e.welcome = false;
                            e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &file).unwrap(), Some(1))
                                .unwrap();
                            e.select_outline_type("Matrix2", cx).unwrap();
                            e
                        })
                    },
                )
                .detach_and_log_err(cx);
                cx.on_window_closed(|cx, _| cx.quit()).detach();
                cx.activate(true);
            });
            let saved = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
            ensure!(
                saved.source.contains("Matrix2<T: Default + Clone>"),
                "{}",
                saved.source
            );
            return compile_bound_source(&saved.source);
        }
        let standard = blueprint_infrastructure::standard::load()?;
        run_window_test(
            move |cx| {
                cx.open_window(
                    gpui::WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    move |w, cx| {
                        cx.new(|cx| {
                            let mut editor = Editor::new(w, cx);
                            editor.session.standard = Some(standard);
                            editor.welcome = false;
                            editor
                        })
                    },
                )
            },
            move |cx, handle| {
                handle.update(cx, |e, _, cx| -> Result<()> {
                    let doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
                    let index = doc
                        .functions
                        .items
                        .iter()
                        .position(|f| f.name.ends_with("use_bounds"))
                        .context("function")?;
                    e.install_document(doc, Some(index))?;
                    e.select_outline_type("Matrix2", cx)?;
                    for bound in ["Default", "Clone"] {
                        let _form = e.outline_form(cx);
                        e.change_parameters(cx, |source, ty| {
                            bounds::groups(ty.generics(), ty.source_offset)[0].edit(
                                source,
                                None,
                                Some(bound),
                            )
                        })?;
                    }
                    let saved = std::fs::read_to_string(&path)?;
                    assert!(saved.contains("Matrix2<T: Default + Clone>"), "{saved}");
                    assert!(!saved.contains("derive"));
                    e.history(false);
                    assert!(std::fs::read_to_string(&path)?.contains("Matrix2<T: Default>"));
                    e.history(true);
                    let reopened = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
                    assert_eq!(reopened.source, saved);
                    assert_eq!(reopened.functions.bound_sites[0].groups[0].entries.len(), 2);
                    compile_bound_source(&saved)?;
                    let calls = e.bound_calls();
                    for (name, output) in [
                        ("T::default", "T"),
                        ("T::clone", "T"),
                        ("I::next", "Option<String>"),
                        ("P::produce", "bool"),
                    ] {
                        let call = calls.iter().find(|c| c.path == name).with_context(|| {
                            format!(
                                "missing {name}: {:?}",
                                calls.iter().map(|c| &c.path).collect::<Vec<_>>()
                            )
                        })?;
                        assert_eq!(call.returns.split_whitespace().collect::<String>(), output);
                        if name == "P::produce" {
                            assert_eq!(call.parameters[1].rust_type, "u8");
                        }
                    }
                    Ok(())
                })??;
                Ok(())
            },
        )
    }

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
        let mut doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
        let mut graph = doc.select_graph(0)?;
        graph.nodes.values_mut().next().unwrap().position = [321., 654.];
        doc.save_graph_with(&blueprint_infrastructure::storage::Disk, 0, &graph)?;
        source = doc.source.clone();
        let ty = &doc.functions.types[0];
        add_parameter(&mut source, ty, ParameterKind::Type)?;
        ty.sync_method_impls(&mut source)?;
        doc.save_type_parameters(&blueprint_infrastructure::storage::Disk,&source)?;
        assert_eq!(Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?.select_graph(0)?, graph);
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
        let mut session = Session::start_with_wake(blueprint_infrastructure::analyzer::connect, root, None, Arc::new(|| {}))?;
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
            rename_symbol(&blueprint_infrastructure::storage::Disk, &session.view, (&file, &source, offset), name)?;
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
