use eframe::egui;
use quote::ToTokens;

use super::node_tree::NodeTree;

pub(super) const VALUE_TYPES: &[&str] = &[
    "bool", "char", "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128",
    "usize", "f32", "f64", "String", "&str", "()",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Container {
    Value,
    Array,
    Vector,
    HashMap,
}

impl Container {
    const ALL: [Self; 4] = [Self::Value, Self::Array, Self::Vector, Self::HashMap];

    fn label(self) -> &'static str {
        match self {
            Self::Value => "Value",
            Self::Array => "Fixed array",
            Self::Vector => "Vector (Vec)",
            Self::HashMap => "Hash table (HashMap)",
        }
    }
}

enum VariableType {
    Value(String),
    Array(Box<Self>, String),
    Vector(Box<Self>),
    HashMap(Box<Self>, Box<Self>),
}

impl VariableType {
    fn read(source: &str) -> Self {
        match syn::parse_str::<syn::Type>(source) {
            Ok(syn::Type::Array(array)) => Self::Array(
                Box::new(Self::read(&array.elem.to_token_stream().to_string())),
                array.len.to_token_stream().to_string(),
            ),
            Ok(syn::Type::Path(path)) => {
                let name = path
                    .path
                    .segments
                    .iter()
                    .map(|part| part.ident.to_string())
                    .collect::<Vec<_>>()
                    .join("::");
                let Some(segment) = path.path.segments.last() else {
                    return Self::Value(source.into());
                };
                let syn::PathArguments::AngleBracketed(args) = &segment.arguments else {
                    return Self::Value(source.into());
                };
                let types: Vec<_> = args
                    .args
                    .iter()
                    .filter_map(|arg| match arg {
                        syn::GenericArgument::Type(ty) => Some(ty.to_token_stream().to_string()),
                        _ => None,
                    })
                    .collect();
                match (name.as_str(), types.as_slice()) {
                    ("Vec" | "std::vec::Vec" | "alloc::vec::Vec", [element]) => {
                        Self::Vector(Box::new(Self::read(element)))
                    }
                    (
                        "HashMap"
                        | "std::collections::HashMap"
                        | "std::collections::hash_map::HashMap",
                        [key, value],
                    ) => Self::HashMap(Box::new(Self::read(key)), Box::new(Self::read(value))),
                    _ => Self::Value(source.into()),
                }
            }
            _ => Self::Value(source.into()),
        }
    }

    fn container(&self) -> Container {
        match self {
            Self::Value(_) => Container::Value,
            Self::Array(..) => Container::Array,
            Self::Vector(_) => Container::Vector,
            Self::HashMap(..) => Container::HashMap,
        }
    }

    fn source(&self) -> String {
        match self {
            Self::Value(name) => name.clone(),
            Self::Array(element, length) => format!("[{}; {length}]", element.source()),
            Self::Vector(element) => format!("std::vec::Vec<{}>", element.source()),
            Self::HashMap(key, value) => format!(
                "std::collections::HashMap<{}, {}>",
                key.source(),
                value.source()
            ),
        }
    }

    fn leaf_type(&self) -> &str {
        match self {
            Self::Value(name) if name.is_empty() => "i64",
            Self::Value(name) => name,
            Self::Array(element, _) | Self::Vector(element) | Self::HashMap(_, element) => {
                element.leaf_type()
            }
        }
    }

    fn needs_runtime(&self) -> bool {
        match self {
            Self::HashMap(..) => true,
            Self::Array(element, _) => element.needs_runtime(),
            Self::Value(_) | Self::Vector(_) => false,
        }
    }

    fn edit(&mut self, ui: &mut egui::Ui, choices: &[String]) -> bool {
        let previous = self.container();
        let mut container = previous;
        egui::ComboBox::from_id_salt("container")
            .width(ui.available_width())
            .selected_text(container.label())
            .show_ui(ui, |ui| {
                for choice in Container::ALL {
                    ui.selectable_value(&mut container, choice, choice.label());
                }
            });
        let mut changed = container != previous;
        if changed {
            let old = std::mem::replace(self, Self::Value("i64".into()));
            let element = match old {
                Self::Value(name) => Box::new(Self::Value(if name.is_empty() {
                    "i64".into()
                } else {
                    name
                })),
                Self::Array(element, _) | Self::Vector(element) | Self::HashMap(_, element) => {
                    element
                }
            };
            *self = match container {
                Container::Value => Self::Value(element.leaf_type().into()),
                Container::Array => Self::Array(element, "1".into()),
                Container::Vector => Self::Vector(element),
                Container::HashMap => {
                    Self::HashMap(Box::new(Self::Value("String".into())), element)
                }
            };
        }
        match self {
            Self::Value(name) => changed |= named_type(ui, name, choices),
            Self::Array(element, length) => {
                ui.label("Length");
                if let Ok(mut count) = length.parse::<usize>() {
                    if ui
                        .add(egui::DragValue::new(&mut count).range(0..=usize::MAX))
                        .changed()
                    {
                        *length = count.to_string();
                        changed = true;
                    }
                } else {
                    ui.label(length.as_str());
                    if ui.small_button("Use numeric length").clicked() {
                        *length = "1".into();
                        changed = true;
                    }
                }
                ui.label("Element type");
                changed |= ui.push_id("element", |ui| element.edit(ui, choices)).inner;
            }
            Self::Vector(element) => {
                ui.label("Element type");
                changed |= ui.push_id("element", |ui| element.edit(ui, choices)).inner;
            }
            Self::HashMap(key, value) => {
                ui.label("Key type");
                changed |= ui.push_id("key", |ui| key.edit(ui, choices)).inner;
                ui.label("Value type");
                changed |= ui.push_id("value", |ui| value.edit(ui, choices)).inner;
            }
        }
        changed
    }

    fn initial_value(&self, constant: bool) -> String {
        match self {
            Self::Value(name) => match name.trim() {
                "bool" => "false".into(),
                "char" => "'\\0'".into(),
                "String" | "std::string::String" => "String::new()".into(),
                "&str" | "& str" | "&'static str" => "\"\"".into(),
                "()" => "()".into(),
                "f32" | "f64" => "0.0".into(),
                ty if VALUE_TYPES.contains(&ty) => "0".into(),
                _ => "std::default::Default::default()".into(),
            },
            Self::Array(element, length) if constant => {
                format!("[const {{ {} }}; {length}]", element.initial_value(true))
            }
            Self::Array(element, _) => {
                format!("std::array::from_fn(|_| {})", element.initial_value(false))
            }
            Self::Vector(_) => "std::vec::Vec::new()".into(),
            Self::HashMap(..) => "std::collections::HashMap::new()".into(),
        }
    }
}

struct TypeOption<'a> {
    source: &'a str,
    categories: Vec<String>,
    label: String,
}

impl<'a> TypeOption<'a> {
    fn new(source: &'a str) -> Self {
        let builtin = match source.trim() {
            "i8" | "i16" | "i32" | "i64" | "i128" | "isize" => Some("Signed integers"),
            "u8" | "u16" | "u32" | "u64" | "u128" | "usize" => Some("Unsigned integers"),
            "f32" | "f64" => Some("Floating point"),
            "String" | "&str" | "& str" | "char" => Some("Text"),
            "bool" => Some("Boolean"),
            "()" => Some("Unit"),
            _ => None,
        };
        let (categories, label) = if let Some(group) = builtin {
            (vec!["Built-in types".into(), group.into()], source.into())
        } else if let Ok(syn::Type::Path(path)) = syn::parse_str(source)
            && path.qself.is_none()
            && let Some(last) = path.path.segments.last()
        {
            let mut categories: Vec<_> = path
                .path
                .segments
                .iter()
                .take(path.path.segments.len() - 1)
                .map(|part| part.ident.to_string())
                .collect();
            if categories.is_empty() {
                categories.push("Project types".into());
            }
            (categories, last.to_token_stream().to_string())
        } else {
            (vec!["Compound types".into()], source.into())
        };
        Self {
            source,
            categories,
            label,
        }
    }

    fn matches(&self, query: &str) -> bool {
        self.source.to_lowercase().contains(query)
            || self
                .categories
                .iter()
                .any(|part| part.to_lowercase().contains(query))
    }
}

fn named_type(ui: &mut egui::Ui, name: &mut String, choices: &[String]) -> bool {
    type_list(ui, name, choices, None, false)
}

pub(super) fn type_list(
    ui: &mut egui::Ui,
    name: &mut String,
    choices: &[String],
    empty_label: Option<&str>,
    allow_custom: bool,
) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt("value-type")
        .truncate()
        .width(ui.available_width())
        .height(300.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .selected_text(if name.is_empty() {
            empty_label.unwrap_or("Choose type")
        } else {
            name.as_str()
        })
        .show_ui(ui, |ui| {
            ui.set_min_width(180.0);
            ui.set_min_height(240.0);
            ui.set_max_width(440.0);
            let id = ui.id().with("type-search");
            let mut query = ui
                .data_mut(|data| data.get_temp::<String>(id))
                .unwrap_or_default();
            ui.add(
                egui::TextEdit::singleline(&mut query)
                    .hint_text("Find a type…")
                    .desired_width(f32::INFINITY),
            );
            let search = query.to_lowercase();
            ui.data_mut(|data| data.insert_temp(id, query.clone()));
            if let Some(label) = empty_label
                && (search.is_empty() || label.to_lowercase().contains(&search))
                && ui.selectable_label(name.is_empty(), label).clicked()
            {
                name.clear();
                changed = true;
                ui.close_kind(egui::UiKind::Menu);
            }
            let options: Vec<_> = choices
                .iter()
                .map(|choice| TypeOption::new(choice))
                .filter(|option| option.matches(&search))
                .collect();
            let mut tree = NodeTree::default();
            for option in &options {
                let mut branch = &mut tree;
                for category in &option.categories {
                    branch = branch.category(category);
                }
                branch.insert_item(&option.label, option.source);
            }
            let query_text = query.trim();
            if allow_custom
                && tree.is_empty()
                && !query_text.is_empty()
                && !choices.iter().any(|ty| ty == query_text)
                && syn::parse_str::<syn::Type>(query_text).is_ok()
            {
                if ui.button(format!("Use Rust type: {query_text}")).clicked() {
                    *name = query_text.to_owned();
                    changed = true;
                    ui.close_kind(egui::UiKind::Menu);
                }
            } else if tree.is_empty() {
                ui.weak("No matching types");
            }
            if let Some(selected) =
                tree.show_categories(ui, !search.is_empty(), &mut |ui, label, choice| {
                    ui.add_sized(
                        [ui.available_width(), 24.0],
                        egui::Button::selectable(name == *choice, (label, egui::Atom::grow()))
                            .truncate(),
                    )
                    .on_hover_text(*choice)
                    .clicked()
                })
            {
                *name = (*selected).to_owned();
                changed = true;
                ui.close_kind(egui::UiKind::Menu);
            }
        });
    changed
}

pub(super) fn picker(ui: &mut egui::Ui, source: &mut String, choices: &[String]) -> bool {
    let mut ty = VariableType::read(source);
    let changed = ui.vertical(|ui| ty.edit(ui, choices)).inner;
    if changed {
        *source = ty.source();
    }
    changed
}

pub(super) fn initial_value(source: &str, constant: bool) -> String {
    let ty = VariableType::read(source);
    ty.initial_value(constant && !ty.needs_runtime())
}

pub(super) fn needs_lazy_initialization(source: &str) -> bool {
    VariableType::read(source).needs_runtime()
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, Result};

    #[test]
    fn categorized_types_keep_the_selected_namespace_and_search_inside_generics() -> Result<()> {
        let ctx = egui::Context::default();
        super::super::theme::configure(&ctx);
        ctx.style_mut(|style| style.animation_time = 0.0);
        let choices: Vec<String> = VALUE_TYPES
            .iter()
            .copied()
            .chain([
                "library::alpha::Record",
                "library::beta::Record",
                "std::collections::HashMap<String, library::alpha::Record>",
            ])
            .map(str::to_owned)
            .collect();
        let mut selected = "i64".to_owned();
        let draw = |selected: &mut String, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(440.0, 600.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        named_type(ui, selected, &choices);
                    });
                },
            )
        };
        let find = |output: &egui::FullOutput, label: &str| -> Result<_> {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .with_context(|| format!("Missing type category or choice {label}"))
        };
        let click = |pos| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };

        for label in ["i64", "library", "beta", "Record"] {
            let output = draw(&mut selected, vec![]);
            let pos = find(&output, label)?;
            draw(&mut selected, click(pos));
            draw(&mut selected, vec![]);
        }
        assert_eq!(selected, "library::beta::Record");
        let closed = draw(&mut selected, vec![]);
        assert!(find(&closed, "Find a type…").is_err());

        let pos = find(&closed, &selected)?;
        draw(&mut selected, click(pos));
        let open = draw(&mut selected, vec![]);
        let pos = find(&open, "Find a type…")?;
        draw(&mut selected, click(pos));
        draw(
            &mut selected,
            vec![egui::Event::Text("std::collections::HashMap".into())],
        );
        let matches = draw(&mut selected, vec![]);
        assert!(find(&matches, "std").is_ok() && find(&matches, "collections").is_ok());
        assert!(find(&matches, "alpha").is_err());
        let pos = matches
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text().starts_with("HashMap <") => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .context("Missing generic type in the filtered category")?;
        draw(&mut selected, click(pos));
        assert_eq!(
            selected,
            "std::collections::HashMap<String, library::alpha::Record>"
        );
        Ok(())
    }
}
