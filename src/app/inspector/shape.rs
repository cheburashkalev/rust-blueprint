use super::{PropertyFilter, egui};
use crate::graph::RustSyntax;

pub(super) fn properties(
    ui: &mut egui::Ui,
    syntax: &mut RustSyntax,
    types: &[String],
    filter: &PropertyFilter<'_>,
) {
    if let Some(path) = syntax.editable_call_path() {
        let mut path = path.to_owned();
        let label = if syntax.inputs.first().is_some_and(|name| name == "Receiver") {
            "Method"
        } else {
            "Function"
        };
        filter.row(ui, label, |ui| {
            if ui.text_edit_singleline(&mut path).changed() {
                syntax.set_call_path(&path);
            }
        });
        return;
    }
    let parts = &mut syntax.fragments;
    if syntax.title == "Cast"
        && let Some(last) = parts.last_mut()
        && let Some((prefix, ty)) = last.split_once(" as ")
    {
        let prefix = prefix.to_owned();
        let mut ty = ty.to_owned();
        filter.row(ui, "Target type", |ui| {
            if crate::app::type_picker::picker(ui, &mut ty, types) {
                *last = format!("{prefix} as {ty}");
            }
        });
    } else if syntax.title.starts_with("Field · ")
        && let Some(last) = parts.last_mut()
        && let Some((prefix, field)) = last.rsplit_once('.')
    {
        let prefix = prefix.to_owned();
        let mut field = field.to_owned();
        filter.row(ui, "Field", |ui| {
            if ui.text_edit_singleline(&mut field).changed() {
                *last = format!("{prefix}.{field}");
                syntax.title = format!("Field · {field}");
            }
        });
    } else if syntax.title == "Closure"
        && let Some(first) = parts.first_mut()
        && let Some((start, tail)) = first.split_once('|')
        && let Some((args, end)) = tail.rsplit_once('|')
    {
        let mut args = args.to_owned();
        let start = start.to_owned();
        let end = end.to_owned();
        filter.row(ui, "Parameters", |ui| {
            if ui.text_edit_singleline(&mut args).changed() {
                *first = format!("{start}|{args}|{end}");
            }
        });
    } else if syntax.title.starts_with("Build · ") {
        if let Some(first) = parts.first_mut()
            && let Some((path, rest)) = first.split_once(" {")
        {
            let mut path = path.to_owned();
            let rest = rest.to_owned();
            filter.row(ui, "Structure", |ui| {
                if crate::app::type_picker::picker(ui, &mut path, types) {
                    syntax.title = format!("Build · {path}");
                    *first = format!("{path} {{{rest}");
                }
            });
        }
        for (i, (name, fragment)) in syntax.inputs.iter_mut().zip(parts).enumerate() {
            let suffix = format!("{name}: ");
            if let Some(prefix) = fragment.strip_suffix(&suffix) {
                let prefix = prefix.to_owned();
                filter.row(ui, &format!("Field {}", i + 1), |ui| {
                    if ui.text_edit_singleline(name).changed() {
                        *fragment = format!("{prefix}{name}: ");
                    }
                });
            }
        }
    } else if syntax.variadic.is_none()
        && let Some((category, _)) = syntax.title.split_once(" · ")
        && matches!(category, "Macro" | "Result" | "Method" | "Call")
    {
        let method = syntax.inputs.first().is_some_and(|p| p == "Receiver");
        let index = usize::from(method);
        if let Some(fragment) = parts.get_mut(index) {
            let punctuation = if category == "Macro" { "!(" } else { "(" };
            if let Some(target) = fragment.strip_suffix(punctuation)
                && let Some((prefix, name)) = if method {
                    target.rsplit_once('.')
                } else {
                    Some(("", target))
                }
                && !name.contains(['(', ')', '{', '}'])
            {
                let mut name = name.to_owned();
                let category = category.to_owned();
                let prefix = prefix.to_owned();
                filter.row(
                    ui,
                    if method {
                        "Method"
                    } else if category == "Macro" {
                        "Macro"
                    } else {
                        "Function"
                    },
                    |ui| {
                        if ui.text_edit_singleline(&mut name).changed() {
                            *fragment = format!(
                                "{prefix}{}{name}{punctuation}",
                                if method { "." } else { "" }
                            );
                            syntax.title = format!(
                                "{category} · {name}{}",
                                if category == "Macro" { "!" } else { "" }
                            );
                        }
                    },
                );
            }
        }
    }
}
