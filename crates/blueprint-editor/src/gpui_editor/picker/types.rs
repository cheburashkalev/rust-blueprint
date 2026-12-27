use super::{Editor, InputMode, TypeScope, choices};
use crate::{graph::Signal, project::custom_types::TypeKind};
use gpui::{Div, div, prelude::*, px, rgb};
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};

pub(super) enum Menu {
    List(Vec<String>),
    Types {
        items: Vec<TypeItem>,
        bindings: Vec<Argument>,
    },
}

pub(super) struct TypeItem {
    value: String,
    group: Option<&'static str>,
    hint: String,
    pub(super) parameters: Vec<Argument>,
    pub(super) reference: bool,
}

#[derive(Clone)]
pub(super) enum Argument {
    Type(String),
    Lifetime(String),
    Const(String, String),
}

impl Argument {
    fn from_param(param: &syn::GenericParam) -> Self {
        match param {
            syn::GenericParam::Type(p) => Self::Type(p.ident.to_string()),
            syn::GenericParam::Lifetime(p) => Self::Lifetime(p.lifetime.to_string()),
            syn::GenericParam::Const(p) => {
                Self::Const(p.ident.to_string(), p.ty.to_token_stream().to_string())
            }
        }
    }

    pub(super) fn name(&self) -> &str {
        match self {
            Self::Type(n) | Self::Lifetime(n) | Self::Const(n, _) => n,
        }
    }

    pub(super) fn choices(&self, bindings: &[Argument], query: &str) -> Option<Vec<Row>> {
        let q = query.trim();
        let mut options: Vec<String> = match self {
            Self::Type(_) => return None,
            Self::Lifetime(_) => bindings
                .iter()
                .filter_map(|p| match p {
                    Self::Lifetime(n) => Some(n.clone()),
                    _ => None,
                })
                .chain(["'static".to_owned()])
                .collect(),
            Self::Const(_, ty) => {
                let mut values = bindings
                    .iter()
                    .filter_map(|p| match p {
                        Self::Const(n, t) if t == ty => Some(n.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                if ty == "bool" {
                    values.extend(["true".into(), "false".into()]);
                }
                let literal = q.strip_prefix('-').unwrap_or(q);
                if !values.iter().any(|v| v == q)
                    && match syn::parse_str::<syn::Lit>(literal) {
                        Ok(syn::Lit::Int(i)) => {
                            ty != "bool"
                                && ty != "char"
                                && (i.suffix().is_empty() || i.suffix() == ty)
                                && (!q.starts_with('-') || ty.starts_with('i'))
                        }
                        Ok(syn::Lit::Char(_)) => ty == "char" && !q.starts_with('-'),
                        _ => false,
                    }
                {
                    values.push(q.to_owned());
                }
                values
            }
        };
        options.retain(|name| name.to_lowercase().contains(&q.to_lowercase()));
        options.sort_by_key(|v| v != q);
        Some(options.into_iter().map(|v| Row::Choice(v, false)).collect())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Row {
    Group(&'static str),
    Choice(String, bool),
}

impl Menu {
    pub(super) fn rows(&self, query: &str, mode: InputMode, expanded: &BTreeSet<&str>) -> Vec<Row> {
        let items = match self {
            Self::Types { items, .. } => items,
            Self::List(values) => {
                return choices(values, query, mode)
                    .into_iter()
                    .map(|(v, c)| Row::Choice(v, c))
                    .collect();
            }
        };
        let query = query.trim();
        let needle = query.to_lowercase();
        let mut rows = Vec::new();
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for item in items {
            let label = if item.value.is_empty() {
                mode.empty_label()
            } else {
                &item.value
            };
            if !label.to_lowercase().contains(&needle)
                && !item.hint.to_lowercase().contains(&needle)
                && !item
                    .group
                    .is_some_and(|g| g.to_lowercase().contains(&needle))
            {
                continue;
            }
            let row = Row::Choice(item.value.clone(), false);
            if let Some(group) = item.group {
                groups.entry(group).or_default().push(row);
            } else {
                rows.push(row);
            }
        }
        for (group, children) in groups {
            if query.is_empty() {
                rows.push(Row::Group(group));
                if !expanded.contains(group) {
                    continue;
                }
            }
            rows.extend(children);
        }
        if !query.is_empty() {
            rows.sort_by_key(
                |row| !matches!(row, Row::Choice(value,_) if value.eq_ignore_ascii_case(query)),
            );
        }
        if !query.is_empty() && !items.iter().any(|i| i.value == query) && mode.allows(query) {
            rows.push(Row::Choice(query.to_owned(), true));
        }
        rows
    }

    pub(super) fn item(&self, value: &str) -> Option<&TypeItem> {
        match self {
            Self::List(_) => None,
            Self::Types { items, .. } => items.iter().find(|i| i.value == value),
        }
    }
}

impl TypeItem {
    pub(super) fn group(&self) -> Option<&'static str> {
        self.group
    }
    pub(super) fn hint(&self) -> &str {
        &self.hint
    }
}

fn builtins(mut add: impl FnMut(&str, Option<&'static str>, &str)) {
    for (value, hint) in [
        ("bool", "Boolean · true or false"),
        ("u8", "Byte · unsigned 8-bit integer"),
        ("i32", "Signed 32-bit integer"),
        ("i64", "Signed 64-bit integer"),
        ("f32", "32-bit floating-point number"),
        ("f64", "64-bit floating-point number"),
        ("String", "Owned UTF-8 text"),
        ("&str", "Borrowed UTF-8 text"),
        ("char", "Unicode scalar value"),
        ("()", "Unit · the empty tuple"),
    ] {
        add(value, None, hint);
    }
    for (value, hint) in [
        ("i8", "Signed 8-bit integer"),
        ("i16", "Signed 16-bit integer"),
        ("i128", "Signed 128-bit integer"),
        ("u16", "Unsigned 16-bit integer"),
        ("u32", "Unsigned 32-bit integer"),
        ("u64", "Unsigned 64-bit integer"),
        ("u128", "Unsigned 128-bit integer"),
        ("usize", "Pointer-sized unsigned integer"),
        ("isize", "Pointer-sized signed integer"),
    ] {
        add(value, Some("More integers"), hint);
    }
}

pub(super) fn const_parameters() -> Menu {
    let mut items = Vec::new();
    builtins(|value, group, hint| {
        if super::CONST_TYPES.contains(&value) {
            items.push(TypeItem {
                value: value.into(),
                group,
                hint: hint.into(),
                parameters: vec![],
                reference: false,
            });
        }
    });
    Menu::Types {
        items,
        bindings: vec![],
    }
}

pub(super) fn catalog(
    editor: &Editor,
    scope: &[String],
    current: &str,
    empty: Option<&str>,
    context: &TypeScope,
) -> Menu {
    let mut items = Vec::new();
    let mut seen = BTreeSet::new();
    let mut bindings: Vec<Argument> = editor.session
        .document
        .as_ref()
        .map(|document| match context {
            TypeScope::Owner(key) => document
                .functions
                .types
                .iter()
                .find(|t| t.name == *key)
                .map(|t| {
                    t.generics()
                        .params
                        .iter()
                        .map(Argument::from_param)
                        .collect()
                })
                .unwrap_or_default(),
            TypeScope::Body | TypeScope::Function => document
                .functions
                .items
                .get(editor.session.function)
                .map(|f| f.scoped_generics.iter().map(Argument::from_param).collect())
                .unwrap_or_default(),
            TypeScope::Module | TypeScope::LocalAlias => Vec::new(),
        })
        .unwrap_or_default();
    if matches!(context, TypeScope::Body | TypeScope::Function) {
        bindings.insert(0, Argument::Lifetime("'_".into()));
    }
    let mut add = |value: &str, group, hint: &str, parameters: Vec<Argument>| {
        if seen.insert(value.to_owned()) {
            items.push(TypeItem {
                value: value.into(),
                group,
                hint: hint.into(),
                reference: value.starts_with('&') && !parameters.is_empty(),
                parameters,
            });
        }
    };
    if matches!(context, TypeScope::Body) {
        for (_, name, target) in crate::gpui_editor::outline::local_alias::aliases(editor.session.graph()) {
            add(&name, Some("Local types"), &target, vec![]);
        }
    }
    if let Some(label) = empty {
        add("", None, label, vec![]);
    }
    if matches!(context, TypeScope::Body | TypeScope::Function)
        && editor.session
            .document
            .as_ref()
            .and_then(|d| d.functions.items.get(editor.session.function))
            .is_some_and(|f| f.owner.is_some())
    {
        add(
            "Self",
            Some("Type parameters"),
            "Current implementing type",
            vec![],
        );
    }
    if let TypeScope::Owner(key) = context
        && let Some(def) = editor.session
            .document
            .as_ref()
            .and_then(|d| d.functions.traits.iter().find(|t| t.name == *key))
    {
        for name in def
            .associated_items
            .iter()
            .filter_map(|s| s.strip_prefix("type "))
        {
            add(
                &format!("Self::{name}"),
                Some("Associated types"),
                "Current trait",
                vec![],
            );
            add(
                &format!("Option<Self::{name}>"),
                Some("Associated types"),
                "Optional associated type",
                vec![],
            );
        }
    }
    if let Some(doc) = &editor.session.document {
        let owner = match context {
            TypeScope::Owner(key) => Some(key.as_str()),
            TypeScope::Body | TypeScope::LocalAlias | TypeScope::Function => doc
                .functions
                .items
                .get(editor.session.function)
                .and_then(|f| f.owner.as_deref()),
            TypeScope::Module => None,
        };
        if let Some(owner) = owner
            && doc.functions.types.iter().any(|t| t.name == owner)
        {
            for tr in &doc.functions.traits {
                let name = tr.name.rsplit("::").next().unwrap_or(&tr.name);
                if tr.name.rsplit_once("::").map_or("", |(prefix, _)| prefix) != scope.join("::") {
                    continue;
                }
                for assoc in tr
                    .associated_items
                    .iter()
                    .filter_map(|s| s.strip_prefix("type "))
                {
                    if let Some(def) = doc.functions.types.iter().find(|t| t.name == owner)
                        && def.generics().params.is_empty()
                    {
                        let local = owner.rsplit("::").next().unwrap_or(owner);
                        add(
                            &format!("<{local} as {name}>::{assoc}"),
                            Some("Associated types"),
                            "Qualified associated type",
                            vec![],
                        );
                    }
                    if matches!(context, TypeScope::LocalAlias) {
                        continue;
                    }
                    let projection = format!("<Self as {name}>::{assoc}");
                    add(
                        &projection,
                        Some("Associated types"),
                        "Type defined by a trait implementation",
                        vec![],
                    );
                    add(
                        &format!("Option<{projection}>"),
                        Some("Associated types"),
                        "Optional associated type",
                        vec![],
                    );
                }
            }
        }
    }
    builtins(|value, group, hint| add(value, group, hint, vec![]));
    add(
        "Vec<String>",
        Some("Collections"),
        "Growable array of owned strings",
        vec![],
    );
    if editor.session.graph().uses_json_values()
        || editor.session.project.as_ref().is_some_and(|project| {
            project.packages.iter().any(|pkg| {
                pkg.dependencies
                    .iter()
                    .any(|d| d.name == "serde_json" && d.rename.is_none())
            })
        })
    {
        add("serde_json::Value", Some("JSON"), "A JSON value", vec![]);
    }
    add(
        "std::slice::Iter",
        Some("Generic types"),
        "Iterator over borrowed slice elements",
        vec![Argument::Lifetime("'a".into()), Argument::Type("T".into())],
    );
    for p in &bindings {
        if let Argument::Type(name) = p {
            if matches!(context, TypeScope::Body | TypeScope::Function) {
                add(
                    &format!("std::slice::Iter<'_, {name}>"),
                    Some("Generic types"),
                    "Borrowed iterator from .iter()",
                    vec![],
                );
            }
            add(
                name,
                Some("Type parameters"),
                "Type parameter in scope",
                vec![],
            );
        }
    }
    if let Some(document) = &editor.session.document {
        for def in &document.functions.types {
            let generics = def.generics();
            let path = def.path_from(scope);
            let group = match def.kind() {
                TypeKind::Structure => "Structures",
                TypeKind::Enum => "Enums",
                TypeKind::Alias => "Type aliases",
            };
            add(
                &path,
                Some(group),
                &format!("{} · {}", def.kind().label(), def.name),
                generics.params.iter().map(Argument::from_param).collect(),
            );
        }
    }
    for (name, params, hint) in [
        ("Vec", vec!["T"], "Growable array"),
        ("Option", vec!["T"], "Optional value"),
        ("Result", vec!["T", "E"], "Success or error"),
    ] {
        add(
            name,
            Some("Generic types"),
            hint,
            params
                .into_iter()
                .map(|n| Argument::Type(n.into()))
                .collect(),
        );
    }
    if !current.is_empty() {
        add(current, Some("Other types"), "Current Rust type", vec![]);
    }
    Menu::Types { items, bindings }
}

pub(super) fn swatch(value: &str) -> Div {
    swatch_with(value, None)
}

pub(super) fn swatch_with(value: &str, tone: Option<u32>) -> Div {
    let tone = tone.or_else(|| {
        super::super::pin_palette::tone(value, Default::default()).map(|tone| tone.rgb)
    });
    let signal = match value {
        "bool" => Signal::Bool,
        "char" | "&str" | "String" => Signal::Text,
        "f32" | "f64" => Signal::Float,
        "serde_json::Value" => Signal::Json,
        _ => Signal::Rust,
    };
    div()
        .w(px(11.))
        .h(px(5.))
        .flex_shrink_0()
        .rounded_full()
        .bg(rgb(tone.unwrap_or_else(|| super::super::canvas::color(signal))))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use crate::project::reverse::Functions;

    #[test]
    fn type_picker_lists_all_integers_separately_with_the_same_teal_swatch() {
        use blueprint_application::pin_types::INTEGER_PRIMITIVES;
        let mut found = BTreeSet::new();
        builtins(|value, _, _| {
            if INTEGER_PRIMITIVES.contains(&value) {
                found.insert(value.to_owned());
            }
        });
        assert_eq!(found, INTEGER_PRIMITIVES.map(str::to_owned).into_iter().collect());
        let mut choices = Vec::new();
        builtins(|value, _, hint| {
            if matches!(value, "i32" | "i64") {
                choices.push((value.to_owned(), hint.to_owned()));
            }
        });
        assert_eq!(choices, [
            ("i32".to_owned(), "Signed 32-bit integer".to_owned()),
            ("i64".to_owned(), "Signed 64-bit integer".to_owned()),
        ]);
        let teal = Some(gpui::Fill::from(rgb(0x22c99a)));
        for value in INTEGER_PRIMITIVES.into_iter().chain(["&i8", "&mut usize", "[i16; 2]", "::std::vec::Vec<u128>"]) {
            assert_eq!(swatch(value).style().background, teal, "{value}");
            assert_eq!(swatch_with(value, None).style().background, teal, "{value}");
        }
        for (value, unchanged) in [("bool", 0xa32a44), ("f64", 0xa5e644),
            ("char", 0xba9bf4), ("::std::string::String", 0xe833b3), ("crate::i32", 0x91baf1)] {
            assert_eq!(swatch(value).style().background, Some(gpui::Fill::from(rgb(unchanged))));
        }
    }

    #[test]
    fn lifetime_arguments_use_the_names_bound_by_the_current_impl_and_method() -> anyhow::Result<()>
    {
        let document = Functions::parse(
            "struct View<'decl>(&'decl str); impl<'owner> View<'owner> { fn with<'arg>(&self, _: &'arg str) {} } fn other() {}",
        )?;
        let lifetime = Argument::Lifetime("'decl".into());
        let choices_for = |index: usize| {
            let parameters = document.items[index]
                .scoped_generics
                .iter()
                .map(Argument::from_param)
                .collect::<Vec<_>>();
            lifetime.choices(&parameters, "").unwrap()
        };
        assert_eq!(
            choices_for(0),
            ["'owner", "'arg", "'static"].map(|s| Row::Choice(s.into(), false))
        );
        assert_eq!(choices_for(1), [Row::Choice("'static".into(), false)]);
        Ok(())
    }
}
