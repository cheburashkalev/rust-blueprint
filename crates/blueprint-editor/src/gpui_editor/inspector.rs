use super::{
    Editor,
    input::{Commit, TextInput},
    sidebar::Filter,
    graphite::{self as theme, Icon, glyph},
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
    summary: Option<(String, AnyElement)>,
}

pub(super) struct Group {
    category: Option<&'static str>,
    title: String,
    badge: Option<usize>,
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

    pub fn summary(&mut self, terms: String, summary: impl IntoElement) {
        self.summary = Some((terms, summary.into_any_element()));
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
                    badge: None,
                    rows: vec![],
                });
                self.groups.len() - 1
            });
        &mut self.groups[index]
    }
}

impl Group {
    pub fn badge(&mut self, value: usize) -> &mut Self {
        self.badge = Some(value);
        self
    }

    pub fn full_row(&mut self, terms: impl Into<String>, element: impl IntoElement) {
        self.rows.push((
            terms.into(),
            div().px_2().py_1().min_w_0().child(element).into_any_element(),
        ));
    }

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
        self.split_columns(name.clone(), name, control, 0.36);
    }

    pub fn columns(&mut self, terms: String, left: impl IntoElement, right: impl IntoElement) {
        self.split_columns(terms, left, right, 0.53);
    }

    fn split_columns(&mut self, terms: String, left: impl IntoElement, right: impl IntoElement, label_share: f32) {
        let row = div()
            .flex()
            .items_center()
            .min_h(px(32.))
            .rounded(px(4.))
            .hover(|s| s.bg(rgb(theme::SUBTLE)))
            .child(
                div()
                    .w(gpui::relative(label_share))
                    .max_w(px(275.))
                    .min_w_0()
                    .flex_shrink_0()
                    .pl(px(12.))
                    .pr_1()
                    .py(px(3.))
                    .text_color(rgb(theme::QUIET))
                    .child(left),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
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
                .px_2()
                .py(px(3.))
                .flex()
                .justify_end()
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
        .text_size(px(13.))
        .border_1()
        .border_color(rgb(theme::FIELD_BORDER))
        .bg(rgb(theme::SUBTLE))
}

pub(super) fn checkbox(id: impl Into<ElementId>, checked: bool) -> Stateful<Div> {
    action(id, if checked { "✓" } else { "" })
        .min_h(px(22.))
        .h(px(22.))
        .w(px(22.))
        .px_0()
        .bg(rgb(if checked { theme::ACCENT_BG } else { theme::FIELD }))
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
            .h(px(52.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .px(px(18.))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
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
        let summary_matches = sheet.summary.as_ref().is_some_and(|(terms, _)| {
            searching && terms.to_lowercase().contains(&query)
        });
        let mut list = div()
            .w_full()
            .min_w_0()
            .px(px(18.))
            .pb_4()
            .children(sheet.summary.map(|(_, summary)| summary));
        let mut found = summary_matches;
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
                        .bg(rgb(theme::SUBTLE))
                        .text_color(rgb(theme::QUIET))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(div().w(px(10.)).child(if expanded { "▾" } else { "▸" }))
                        .child(category)
                        .child(format!("({})", counts[category]));
                    if !searching {
                        heading = heading
                            .focusable()
                            .tab_index(0)
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(theme::HOVER)))
                            .focus(|s| s.bg(rgb(theme::HOVER)))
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
                .mt(px(12.))
                .mb(px(3.))
                .flex()
                .gap_2()
                .items_center()
                .h(px(35.))
                .px_2()
                .rounded(px(theme::CONTROL_RADIUS))
                .bg(rgb(theme::SUBTLE))
                .child(glyph(if open { Icon::Down } else { Icon::Right }, theme::QUIET))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(title.clone()),
                )
                .when_some(group.badge, |row, count| {
                    row.child(
                        div()
                            .flex_shrink_0()
                            .pr_1()
                            .text_color(rgb(theme::QUIET))
                            .child(count.to_string()),
                    )
                });
            if !searching {
                header = header
                    .focusable()
                    .tab_index(0)
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::HOVER)))
                    .focus(|s| s.bg(rgb(theme::ACCENT_BG)))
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
            list = list.child(div().p_2().text_color(rgb(theme::BODY)).child(message));
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .bg(rgb(theme::DOCK))
            .text_color(rgb(theme::BODY))
            .text_size(px(13.))
            .child(tools)
            .child(
                super::scroll::ScrollArea::new("details-scroll", list)
                    .flex_1()
                    .min_h_0(),
            )
    }
}
