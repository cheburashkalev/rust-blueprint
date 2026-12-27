use super::{
    Editor,
    input::{Commit, TextInput},
    sidebar::Filter,
};
use gpui::{
    AnyElement, Context, Div, ElementId, IntoElement, SharedString, Stateful, div, prelude::*, px,
    rgb,
};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct InspectorState {
    filter: Filter,
    closed: BTreeSet<String>,
}

#[derive(Default)]
pub(super) struct Properties {
    groups: Vec<Group>,
    message: Option<String>,
}

pub(super) struct Group {
    category: Option<&'static str>,
    title: String,
    rows: Vec<(String, AnyElement)>,
}

pub(super) fn property(
    value: impl Into<SharedString>,
    commit: fn(&mut Editor, &mut Context<Editor>) -> anyhow::Result<()>,
    cx: &mut Context<Editor>,
) -> gpui::Entity<TextInput> {
    let input = cx.new(|cx| TextInput::inspector_field(value, cx));
    cx.subscribe(&input, move |e, _, event: &Commit, cx| {
        let result = commit(e, cx);
        if result.is_ok() && event.save_document {
            e.save_current();
        }
        e.property_result(result, cx);
    })
    .detach();
    input
}

impl Editor {
    pub(super) fn property_result(&mut self, result: anyhow::Result<()>, cx: &mut Context<Self>) {
        if let Err(error) = result {
            self.set_status(format!("Property not saved · {error:#}"));
        }
        cx.notify();
    }
}

impl Properties {
    pub fn message(text: impl Into<String>) -> Self {
        Self {
            message: Some(text.into()),
            ..Self::default()
        }
    }

    pub fn group(&mut self, title: &str) -> &mut Group {
        let index = self
            .groups
            .iter()
            .position(|g| g.title == title)
            .unwrap_or_else(|| {
                self.groups.push(Group {
                    category: None,
                    title: title.to_owned(),
                    rows: vec![],
                });
                self.groups.len() - 1
            });
        &mut self.groups[index]
    }
}

impl Group {
    pub fn in_category(&mut self, category: &'static str) -> &mut Self {
        self.category = Some(category);
        self
    }

    pub fn row(&mut self, name: impl Into<String>, control: impl IntoElement) {
        let name = name.into();
        self.columns(name.clone(), name, control);
    }

    pub fn argument_row(&mut self, name: impl Into<String>, control: impl IntoElement) {
        let name = name.into();
        self.split_columns(name.clone(), name, control, 0.38);
    }

    pub fn columns(&mut self, terms: String, left: impl IntoElement, right: impl IntoElement) {
        self.split_columns(terms, left, right, 0.53);
    }

    fn split_columns(&mut self, terms: String, left: impl IntoElement, right: impl IntoElement, label_share: f32) {
        let row = div()
            .flex()
            .items_center()
            .min_h(px(25.))
            .bg(rgb(0x242426))
            .border_b_1()
            .border_color(rgb(0x18181a))
            .child(
                div()
                    .w(gpui::relative(label_share))
                    .max_w(px(275.))
                    .min_w_0()
                    .flex_shrink_0()
                    .pl(px(12.))
                    .pr_1()
                    .py(px(3.))
                    .child(left),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .border_l_1()
                    .border_color(rgb(0x19191b))
                    .px_1()
                    .py(px(2.))
                    .child(right),
            );
        self.rows.push((terms, row.into_any_element()));
    }

    pub fn value(&mut self, name: &str, value: impl Into<String>) {
        let value = value.into();
        self.columns(
            format!("{name} {value}"),
            name.to_owned(),
            div().min_w_0().child(value),
        );
    }

    pub fn control(&mut self, name: &str, control: impl IntoElement) {
        self.rows.push((
            name.into(),
            div()
                .bg(rgb(0x242426))
                .px_1()
                .py(px(2.))
                .flex()
                .justify_end()
                .border_b_1()
                .border_color(rgb(0x18181a))
                .child(control)
                .into_any_element(),
        ));
    }
}

pub(super) fn action(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Stateful<Div> {
    super::details::button(id, title)
        .min_h(px(22.))
        .py_0()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.))
        .border_1()
        .border_color(rgb(0x424245))
        .bg(rgb(0x303033))
}

pub(super) fn checkbox(id: impl Into<ElementId>, checked: bool) -> Stateful<Div> {
    action(id, if checked { "✓" } else { "" })
        .min_h(px(22.))
        .h(px(22.))
        .w(px(22.))
        .px_0()
        .bg(rgb(if checked { 0x345b73 } else { 0x141416 }))
}

impl Editor {
    pub(super) fn reveal_inspector_group(&mut self, title: &str, cx: &mut Context<Self>) {
        self.inspector_state.closed.remove(title);
        let filter = self.inspector_state.filter.field("Search properties", cx);
        if !filter.read(cx).value().is_empty() {
            filter.update(cx, |field, cx| field.set_value("", cx));
        }
    }
    pub(super) fn reveal_inspector_member(&mut self, category: &str, title: &str) {
        self.inspector_state
            .closed
            .remove(&format!("category:{category}"));
        self.inspector_state.closed.remove(title);
    }
    pub(super) fn inspector(&mut self, sheet: Properties, cx: &mut Context<Self>) -> Div {
        let input = self.inspector_state.filter.field("Search properties", cx);
        let query = input.read(cx).value().trim().to_lowercase();
        let searching = !query.is_empty();
        let titles: Vec<_> = sheet
            .groups
            .iter()
            .filter(|g| !g.rows.is_empty())
            .flat_map(|g| {
                std::iter::once(g.title.clone()).chain(g.category.map(|c| format!("category:{c}")))
            })
            .collect();
        let mut tools = div()
            .h(px(31.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .px_1()
            .bg(rgb(0x252527))
            .child(div().flex_1().min_w_0().child(input.clone()));
        if searching {
            tools = tools.child(action("details-clear", "×").on_click(cx.listener(
                move |_, _, _, cx| {
                    input.update(cx, |f, cx| f.set_value("", cx));
                    cx.notify();
                },
            )));
        }
        if !searching && !titles.is_empty() {
            tools = tools.child(div().w(px(28.)).child(self.picker(
                "details-options",
                "⚙",
                vec![
                    "Expand all categories".into(),
                    "Collapse all categories".into(),
                ],
                super::picker::InputMode::PanelOptions,
                cx,
                move |editor, value, _, cx| {
                    for title in &titles {
                        if value == "Expand all categories" {
                            editor.inspector_state.closed.remove(title);
                        } else {
                            editor.inspector_state.closed.insert(title.clone());
                        }
                    }
                    cx.notify();
                },
            )));
        }
        let mut list = div().size_full();
        let mut found = false;
        let mut current_category = None;
        let mut counts = std::collections::BTreeMap::new();
        for category in sheet.groups.iter().filter_map(|g| g.category) {
            *counts.entry(category).or_insert(0usize) += 1;
        }
        for group in sheet.groups {
            let full = group.title.to_lowercase().contains(&query)
                || group
                    .category
                    .is_some_and(|c| c.to_lowercase().contains(&query));
            let rows: Vec<_> = group
                .rows
                .into_iter()
                .filter(|(name, _)| full || name.to_lowercase().contains(&query))
                .map(|(_, row)| row)
                .collect();
            if rows.is_empty() {
                continue;
            }
            found = true;
            if let Some(category) = group.category {
                let key = format!("category:{category}");
                let expanded = searching || !self.inspector_state.closed.contains(&key);
                if current_category != Some(category) {
                    current_category = Some(category);
                    let mut heading = div()
                        .id(SharedString::from(key.clone()))
                        .flex()
                        .items_center()
                        .gap_1()
                        .mt_1()
                        .px_1()
                        .min_h(px(26.))
                        .bg(rgb(0x252d36))
                        .text_color(rgb(0xbad9f3))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(div().w(px(10.)).child(if expanded { "▾" } else { "▸" }))
                        .child(category)
                        .child(format!("({})", counts[category]));
                    if !searching {
                        heading = heading
                            .focusable()
                            .tab_index(0)
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(0x354b60)))
                            .focus(|s| s.bg(rgb(0x354b60)))
                            .on_click(cx.listener(move |e, _, _, cx| {
                                if !e.inspector_state.closed.remove(&key) {
                                    e.inspector_state.closed.insert(key.clone());
                                }
                                cx.notify();
                            }));
                    }
                    list = list.child(heading);
                }
                if !expanded {
                    continue;
                }
            } else {
                current_category = None;
            }
            let title = group.title;
            let open = searching || !self.inspector_state.closed.contains(&title);
            let mut header = div()
                .id(SharedString::from(format!("details-group-{title}")))
                .when(group.category.is_some(), |d| d.ml_2())
                .flex()
                .gap_1()
                .items_center()
                .h(px(24.))
                .px_1()
                .bg(rgb(0x303032))
                .border_b_1()
                .border_color(rgb(0x161618))
                .child(div().w(px(10.)).text_color(rgb(0xb5b6bc)).child(if open {
                    "▾"
                } else {
                    "▸"
                }))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(title.clone()),
                );
            if !searching {
                header = header
                    .focusable()
                    .tab_index(0)
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0x39393c)))
                    .focus(|s| s.bg(rgb(0x3e4751)))
                    .on_click(cx.listener(move |e, _, _, cx| {
                        if !e.inspector_state.closed.remove(&title) {
                            e.inspector_state.closed.insert(title.clone());
                        }
                        cx.notify();
                    }));
            }
            list = list.child(header);
            if open {
                list = list.children(rows);
            }
        }
        if let Some(message) = sheet
            .message
            .or_else(|| (!found).then(|| "No matching properties".into()))
        {
            list = list.child(div().p_2().text_color(rgb(0xb8b9bd)).child(message));
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .bg(rgb(0x202022))
            .text_color(rgb(0xe1e1e3))
            .text_size(px(12.))
            .child(tools)
            .child(
                super::scroll::ScrollArea::new("details-scroll", list)
                    .flex_1()
                    .min_h_0(),
            )
    }
}
