use super::{
    Editor,
    input::{Change, TextInput},
};
use crate::graph::{HttpAction, Kind, Link, Node, OutputType, Pin};
use gpui::{
    AnyElement, Context, Entity, Focusable, KeyDownEvent, Pixels, Point, ScrollStrategy,
    Subscription, UniformListScrollHandle, Window, anchored, div, prelude::*, px, rgb,
    uniform_list,
};
use std::collections::{BTreeMap, BTreeSet};

struct Choice {
    category: String,
    title: String,
    search: String,
    tag: &'static str,
    node: Node,
    slot: Option<usize>,
    available: bool,
}

#[derive(Default)]
struct Category {
    children: BTreeMap<String, Category>,
    actions: Vec<usize>,
}

#[derive(Clone)]
enum Row {
    Category {
        path: String,
        title: String,
        depth: usize,
        open: bool,
    },
    Action(usize, usize),
}

impl Category {
    fn flatten(
        &self,
        parent: &str,
        depth: usize,
        expanded: &BTreeSet<String>,
        rows: &mut Vec<Row>,
    ) {
        for (title, child) in &self.children {
            let path = if parent.is_empty() {
                title.clone()
            } else {
                format!("{parent}::{title}")
            };
            let open = expanded.contains(&path);
            rows.push(Row::Category {
                path: path.clone(),
                title: title.clone(),
                depth,
                open,
            });
            if open {
                child.flatten(&path, depth + 1, expanded, rows);
            }
        }
        rows.extend(self.actions.iter().map(|id| Row::Action(*id, depth)));
    }
}

pub(super) struct ActionMenu {
    can_paste: bool,
    anchor: Point<Pixels>,
    position: [f32; 2],
    from: Option<Pin>,
    pin_label: Option<String>,
    query: Entity<TextInput>,
    _changes: Subscription,
    choices: Vec<Choice>,
    rows: Vec<Row>,
    expanded: BTreeSet<String>,
    filter: String,
    sensitive: bool,
    active: usize,
    scroll: UniformListScrollHandle,
}

impl ActionMenu {
    fn refresh(&mut self) {
        self.rows = matching_rows(
            &self.choices,
            &self.expanded,
            &self.filter,
            self.sensitive,
            self.from.is_some(),
        );
        self.active = self.active.min(self.rows.len().saturating_sub(1));
    }
}

fn matching_rows(
    choices: &[Choice],
    expanded: &BTreeSet<String>,
    filter: &str,
    sensitive: bool,
    from_pin: bool,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let query = filter.trim();
    let terms: Vec<_> = query.split_whitespace().collect();
    let mut tree = Category::default();
    let mut matches = Vec::new();
    for (index, item) in choices.iter().enumerate() {
        if sensitive && (!item.available || (from_pin && item.slot.is_none())) {
            continue;
        }
        if terms.is_empty() {
            let mut branch = &mut tree;
            for part in item.category.split("::") {
                branch = branch.children.entry(part.to_owned()).or_default();
            }
            branch.actions.push(index);
        } else if terms.iter().all(|term| item.search.contains(term)) {
            let title = item.title.to_lowercase();
            let score = if title == query {
                0
            } else if title.starts_with(query) {
                1
            } else if title.contains(query) {
                2
            } else {
                3
            };
            matches.push((score, &item.title, &item.category, index));
        }
    }
    if terms.is_empty() {
        tree.flatten("", 0, expanded, &mut rows);
    } else {
        matches.sort_unstable();
        rows.extend(
            matches
                .into_iter()
                .map(|(_, _, _, index)| Row::Action(index, 0)),
        );
    }
    rows
}

impl Editor {
    fn action_choices(&self, from: Option<Pin>) -> anyhow::Result<Vec<Choice>> {
        let output =
            from.and_then(|p| OutputType::from_node(self.graph.nodes.get(&p.node)?, p.slot));
        let http_main = self
            .target
            .filter(|(p, _)| {
                self.project
                    .as_ref()
                    .is_some_and(|c| c.packages[*p].is_http_api())
            })
            .and_then(|_| self.document.as_ref()?.functions.items.get(self.function))
            .map(|f| f.name == "main");
        let choices = self
            .node_catalog()?
            .into_iter()
            .map(|action| {
                let available = match (http_main, action.node.kind) {
                    (Some(main), Kind::HttpAction(action)) => {
                        main == matches!(
                            action,
                            HttpAction::CreateServer | HttpAction::AddRoute(_) | HttpAction::Serve
                        )
                    }
                    _ => true,
                };
                let slot = output
                    .as_ref()
                    .and_then(|o| o.input_on(&action.node))
                    .map(|(i, _)| i);
                let path = action.node.function.as_ref().map_or("", |f| &f.path);
                Choice {
                    search: format!("{} {} {} {path}", action.category, action.title, action.tag)
                        .to_lowercase(),
                    category: action.category,
                    title: action.title,
                    tag: action.tag,
                    node: action.node,
                    slot,
                    available,
                }
            })
            .collect();
        Ok(choices)
    }

    pub(super) fn open_palette(
        &mut self,
        anchor: Point<Pixels>,
        from: Option<Pin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.has_canvas() {
            return;
        }
        let choices = match self.action_choices(from) {
            Ok(items) => items,
            Err(e) => {
                self.report(Err(e));
                return;
            }
        };
        let query = cx.new(|cx| TextInput::new("", cx).with_placeholder("Search actions…"));
        let changes = cx.subscribe(&query, |e, input, _: &Change, cx| {
            if let Some(m) = &mut e.panel.menu {
                m.filter = input.read(cx).value().to_lowercase();
                m.active = 0;
                m.refresh();
                m.scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }
        });
        let pin_label = from
            .and_then(|p| self.graph.nodes.get(&p.node)?.pin(p.slot, true))
            .map(|(label, _)| label.to_owned());
        let mut menu = ActionMenu {
            can_paste: from.is_none() && super::clipboard::has_nodes(cx),
            position: self.canvas_position(anchor),
            anchor,
            from,
            pin_label,
            query,
            _changes: changes,
            choices,
            rows: vec![],
            expanded: Default::default(),
            filter: String::new(),
            sensitive: self.settings.context_sensitive,
            active: 0,
            scroll: UniformListScrollHandle::new(),
        };
        menu.refresh();
        window.focus(&menu.query.read(cx).focus_handle(cx));
        self.panel.menu = Some(menu);
        cx.notify();
    }

    fn choose_action(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = &mut self.panel.menu else {
            return;
        };
        match menu.rows.get(row) {
            Some(Row::Category { path, open, .. }) => {
                if *open {
                    menu.expanded.remove(path);
                } else {
                    menu.expanded.insert(path.clone());
                }
                menu.active = row;
                menu.refresh();
                window.focus(&menu.query.read(cx).focus_handle(cx));
            }
            Some(Row::Action(index, _)) => {
                let item = &menu.choices[*index];
                let result = (|| -> anyhow::Result<_> {
                    let id = self.graph.place(item.node.clone(), menu.position)?;
                    if let (Some(from), Some(slot)) = (menu.from, item.slot)
                        && let Err(e) = self.graph.connect(Link {
                            from,
                            to: Pin { node: id, slot },
                        })
                    {
                        self.graph.nodes.remove(&id);
                        return Err(e);
                    }
                    Ok(id)
                })();
                match result {
                    Ok(id) => {
                        self.selected = Some(id);
                        self.canvas_state.selection.clear();
                        self.panel.menu = None;
                        self.changed();
                        window.focus(&self.focus);
                    }
                    Err(e) => self.report(Err(e)),
                }
            }
            None => {}
        }
        cx.notify();
    }

    fn menu_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = &mut self.panel.menu else {
            return;
        };
        match event.keystroke.key.as_str() {
            "down" => m.active = (m.active + 1).min(m.rows.len().saturating_sub(1)),
            "up" => m.active = m.active.saturating_sub(1),
            "enter" => {
                let row = m.active;
                self.choose_action(row, window, cx);
                cx.stop_propagation();
                return;
            }
            _ => return,
        }
        m.scroll.scroll_to_item(m.active, ScrollStrategy::Center);
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn action_popup(&self, w: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = self.panel.menu.as_ref()?;
        let viewport = w.viewport_size();
        let heading = m
            .pin_label
            .as_ref()
            .map(|s| format!("Actions for {s}"))
            .unwrap_or_else(|| "All Actions for this Blueprint".into());
        let toggle = div()
            .id("context-sensitive")
            .flex()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .child(
                div()
                    .w(px(13.))
                    .h(px(13.))
                    .flex()
                    .justify_center()
                    .items_center()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(0x636970))
                    .bg(rgb(if m.sensitive { 0x3475a9 } else { 0x303235 }))
                    .child(if m.sensitive { "✓" } else { "" }),
            )
            .child("Context Sensitive")
            .on_click(cx.listener(|e, _, w, cx| {
                if let Some(m) = &mut e.panel.menu {
                    m.sensitive = !m.sensitive;
                    m.active = 0;
                    m.refresh();
                    m.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    w.focus(&m.query.read(cx).focus_handle(cx));
                    e.settings.context_sensitive = m.sensitive;
                    let result = e.settings.save();
                    e.report(result);
                    cx.notify();
                }
            }));
        let mut popup = div()
            .id("graph-actions")
            .occlude()
            .flex()
            .flex_col()
            .w(px(390.).min(viewport.width - px(12.)))
            .h(px(435.).min(viewport.height - px(12.)))
            .rounded_md()
            .shadow_lg()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(0x53565b))
            .bg(rgb(0x202123))
            .text_color(rgb(0xe5e6e8))
            .text_size(px(12.))
            .on_mouse_down_out(cx.listener(|e, _, w, cx| {
                e.panel.menu = None;
                w.focus(&e.focus);
                cx.notify();
            }))
            .on_key_down(cx.listener(Self::menu_key))
            .child(
                div()
                    .h(px(32.))
                    .flex_shrink_0()
                    .px_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(rgb(0x2b2d30))
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(heading))
                    .child(toggle),
            )
            .child(div().flex_shrink_0().px_2().py_1().child(m.query.clone()));
        if m.can_paste && m.filter.is_empty() {
            let at = m.position;
            popup = popup.child(
                div()
                    .id("paste-at-pointer")
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(26.))
                    .px_2()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0x354b60)))
                    .child("Paste nodes here")
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(0xa2a8ae))
                            .child("Ctrl+V"),
                    )
                    .on_click(cx.listener(move |e, _, w, cx| {
                        let result = e.paste_nodes(at, w, cx);
                        e.report(result);
                        cx.notify();
                    })),
            );
        }
        if m.rows.is_empty() {
            popup = popup.child(
                div()
                    .p_3()
                    .text_color(rgb(0xaeb2b8))
                    .child("No matching actions"),
            );
        } else {
            popup = popup.child(
                super::scroll::ScrollArea::list(
                    "menu-scroll",
                    uniform_list(
                        "action-results",
                        m.rows.len(),
                        cx.processor(|e, range: std::ops::Range<usize>, _, cx| {
                            let Some(m) = &e.panel.menu else {
                                return Vec::new();
                            };
                            range
                                .filter_map(|i| {
                                    let row = m.rows.get(i)?;
                                    let (name, tag, depth, color) = match row {
                                        Row::Category {
                                            title, depth, open, ..
                                        } => (
                                            title.as_str(),
                                            if *open { "▾" } else { "▸" },
                                            *depth,
                                            0xbac0c7,
                                        ),
                                        Row::Action(id, depth) => {
                                            let c = &m.choices[*id];
                                            (
                                                c.title.as_str(),
                                                c.tag,
                                                *depth,
                                                match c.tag {
                                                    "HTTP" => 0x85c8cf,
                                                    "flow" => 0xd8b6a2,
                                                    "value" => 0x91cdae,
                                                    "macro" => 0xb4a0d4,
                                                    _ => 0x97c3e1,
                                                },
                                            )
                                        }
                                    };
                                    let mut line = div()
                                        .id(("action-result", i))
                                        .h(px(23.))
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .pr_2()
                                        .pl(px(9. + depth as f32 * 14.))
                                        .cursor_pointer()
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .when(i == m.active, |d| d.bg(rgb(0x324e67)))
                                        .hover(|d| d.bg(rgb(0x38424b)))
                                        .child(
                                            div()
                                                .min_w(px(14.))
                                                .text_size(px(11.))
                                                .text_color(rgb(color))
                                                .child(tag),
                                        )
                                        .child(name.to_owned());
                                    if let Row::Action(id, _) = row
                                        && !m.filter.is_empty()
                                    {
                                        line = line.child(div().flex_1()).child(
                                            div()
                                                .text_color(rgb(0xa2a8ae))
                                                .text_size(px(10.))
                                                .child(m.choices[*id].category.clone()),
                                        );
                                    }
                                    Some(line.on_click(
                                        cx.listener(move |e, _, w, cx| e.choose_action(i, w, cx)),
                                    ))
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .size_full(),
                    Some(m.scroll.clone()),
                )
                .axis(gpui::Axis::Vertical)
                .min_h_0()
                .flex_1(),
            );
        }
        Some(
            anchored()
                .position(m.anchor)
                .snap_to_window_with_margin(px(5.))
                .child(popup)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Graph;

    #[cfg(windows)]
    #[test]
    #[ignore = "uses the native Windows GPUI renderer"]
    fn focused_search_and_enter_insert_at_pointer() -> anyhow::Result<()> {
        use anyhow::Context as _;
        use gpui::{
            AnyWindowHandle, App, Application, Bounds, Keystroke, WindowBounds, WindowHandle,
            WindowOptions, point, size,
        };
        use std::{cell::Cell, rc::Rc};
        fn begin(cx: &mut App, click: Point<Pixels>) -> anyhow::Result<WindowHandle<Editor>> {
            let handle = cx.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(1100.), px(760.)),
                    ))),
                    ..Default::default()
                },
                |w, cx| {
                    cx.new(|cx| {
                        let mut e = Editor::new(w, cx);
                        e.welcome = false;
                        e.settings = Default::default();
                        e.set_graph(Graph::empty());
                        e
                    })
                },
            )?;
            let window: AnyWindowHandle = handle.into();
            window.update(cx, |_, w, cx| w.draw(cx).clear())?;
            handle.update(cx, |e, w, cx| e.open_palette(click, None, w, cx))?;
            window.update(cx, |_, w, cx| -> anyhow::Result<()> {
                w.draw(cx).clear();
                for key in ["i", "n", "t", "e", "g", "e", "r"] {
                    w.dispatch_keystroke(Keystroke::parse(key)?, cx);
                }
                Ok(())
            })??;
            Ok(handle)
        }
        fn finish(
            cx: &mut App,
            handle: WindowHandle<Editor>,
            click: Point<Pixels>,
        ) -> anyhow::Result<()> {
            let e = handle.read(cx)?;
            let menu = e.panel.menu.as_ref().context("action menu did not open")?;
            assert_eq!(menu.anchor, click);
            assert_eq!(menu.query.read(cx).value(), "integer");
            let expected = e.canvas_position(click);
            let enter = Keystroke::parse("enter")?;
            AnyWindowHandle::from(handle).update(cx, |_, w, cx| {
                w.draw(cx).clear();
                w.dispatch_keystroke(enter, cx)
            })?;
            let e = handle.read(cx)?;
            assert!(e.panel.menu.is_none());
            let node = &e.graph.nodes[&e.selected.context("no node selected after Enter")?];
            assert_eq!((node.kind, node.position), (Kind::Integer, expected));
            Ok(())
        }
        let result = Rc::new(Cell::new(None));
        let finished = result.clone();
        Application::new().run(move |cx| {
            let click = point(px(620.), px(370.));
            let opened = begin(cx, click);
            cx.defer(move |cx| {
                finished.set(Some(opened.and_then(|h| finish(cx, h, click))));
                cx.quit();
            });
        });
        result
            .take()
            .context("editor closed before completing the test")?
    }

    fn choice(path: &str, slot: Option<usize>) -> Choice {
        let (module, name) = path.rsplit_once("::").unwrap_or(("Functions", path));
        Choice {
            category: module.into(),
            title: name.into(),
            search: format!("fn {path}").to_lowercase(),
            tag: "fn",
            slot,
            available: true,
            node: Node::new(Kind::Print),
        }
    }

    #[test]
    fn nested_categories_and_search_reach_actions_after_the_first_eighty() {
        let mut choices = (0..100)
            .map(|i| choice(&format!("Functions::app::print_{i}"), None))
            .collect::<Vec<_>>();
        choices.push(choice("Functions::app::print", None));
        let mut expanded = BTreeSet::new();
        assert!(matches!(
            matching_rows(&choices, &expanded, "", true, false).as_slice(),
            [Row::Category {
                depth: 0,
                open: false,
                ..
            }]
        ));
        expanded.extend(["Functions".into(), "Functions::app".into()]);
        assert!(matches!(
            matching_rows(&choices, &expanded, "", true, false).last(),
            Some(Row::Action(100, 2))
        ));
        assert!(matches!(
            matching_rows(&choices, &expanded, "print", true, false).first(),
            Some(Row::Action(100, 0))
        ));
        assert!(matches!(
            matching_rows(&choices, &expanded, "app print_99", true, false).as_slice(),
            [Row::Action(99, 0)]
        ));
    }

    #[test]
    fn context_filters_both_scope_and_compatible_inputs() {
        let mut choices = vec![
            choice("scope::take", Some(2)),
            choice("scope::skip", None),
            choice("scope::other", Some(1)),
        ];
        choices[2].available = false;
        let expanded = BTreeSet::new();
        assert!(matches!(
            matching_rows(&choices, &expanded, "scope", true, true).as_slice(),
            [Row::Action(0, 0)]
        ));
        assert_eq!(
            matching_rows(&choices, &expanded, "scope", true, false).len(),
            2
        );
        assert_eq!(
            matching_rows(&choices, &expanded, "scope", false, true).len(),
            3
        );
    }
}
