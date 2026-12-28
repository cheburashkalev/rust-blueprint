mod types;
use crate::gpui_editor::graphite as theme;
use super::{
    ClosePopup, Editor,
    input::{Change, TextInput},
};
use gpui::{
    App, Context, Div, ElementId, Entity, FocusHandle, Focusable, KeyBinding, MouseDownEvent,
    ScrollHandle, Subscription, Window, actions, anchored, deferred, div, prelude::*, px, rgb,
};
use std::collections::BTreeSet;
use std::{cell::Cell, rc::Rc};
use types::{Argument, Menu, Row};

pub(super) enum TypeScope {
    LocalAlias,
    Body,
    Function,
    Owner(String),
    Module,
}

actions!(pick_list, [PreviousChoice, NextChoice, AcceptChoice]);

pub(super) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", PreviousChoice, Some("Picker")),
        KeyBinding::new("down", NextChoice, Some("Picker")),
        KeyBinding::new("enter", AcceptChoice, Some("Picker")),
        KeyBinding::new("enter", AcceptChoice, Some("PickerTrigger")),
    ]);
}

pub(super) struct Picker {
    id: ElementId,
    query: Entity<TextInput>,
    active: usize,
    menu: Menu,
    open_above: bool,
    arguments: Vec<TypeArguments>,
    expanded: BTreeSet<&'static str>,
    scroll: ScrollHandle,
    previous: Option<FocusHandle>,
    _change: Subscription,
}

struct TypeArguments {
    path: String,
    parameters: Vec<Argument>,
    values: Vec<String>,
    reference: bool,
}

impl Picker {
    fn rows(&self, mode: InputMode, cx: &App) -> Vec<Row> {
        let query = self.query.read(cx).value();
        if let Some(step) = self.arguments.last()
            && let Menu::Types { bindings, .. } = &self.menu
            && let Some(rows) = step.parameters[step.values.len()].choices(bindings, query)
        {
            return rows;
        }
        let mut rows = self.menu.rows(query, mode, &self.expanded);
        if let Some(step) = self.arguments.last() {
            rows.retain(|r| !matches!(r,Row::Choice(v,_) if v.is_empty()));
            if step.reference && "str".contains(&query.trim().to_lowercase()) {
                rows.retain(|r| !matches!(r,Row::Choice(v,_) if v == "str"));
                rows.insert(0, Row::Choice("str".into(), false));
            }
        }
        rows
    }
}
pub(super) const CONST_TYPES: &[&str] = &[
    "usize", "u8", "u16", "u32", "u64", "u128", "isize", "i8", "i16", "i32", "i64", "i128", "bool",
    "char",
];

#[derive(Clone, Copy)]
pub(super) enum InputMode {
    Listed,
    AssociatedName,
    DebugTarget,
    Bound,
    Type(&'static str, Option<u32>),
    ConstType,
    Handler,
    Version,
    PanelOptions,
    IconButton(super::graphite::Icon, &'static str),
    TitleMenu,
    CargoToolbar,
}

impl InputMode {
    fn is_type_picker(self) -> bool {
        matches!(self, Self::Type(..) | Self::ConstType)
    }

    fn empty_label(self) -> &'static str {
        match self {
            Self::Type(label, _) => label,
            Self::Handler => "No handler",
            _ => "Select…",
        }
    }
    fn allows(self, text: &str) -> bool {
        match self {
            Self::Listed | Self::DebugTarget | Self::ConstType | Self::PanelOptions | Self::IconButton(..)
            | Self::TitleMenu | Self::CargoToolbar => false,
            Self::Type(..) => syn::parse_str::<syn::Type>(text).is_ok(),
            Self::Bound => syn::parse_str::<syn::TypeParamBound>(text).is_ok(),
            Self::Handler => syn::parse_str::<syn::Path>(text).is_ok(),
            Self::AssociatedName => text.chars().next().is_some_and(char::is_uppercase) && syn::parse_str::<syn::Ident>(text).is_ok_and(|id|id==text),
            Self::Version => semver::VersionReq::parse(text).is_ok(),
        }
    }
}

fn choices(values: &[String], query: &str, mode: InputMode) -> Vec<(String, bool)> {
    let query = query.trim();
    let needle = query.to_lowercase();
    let mut result: Vec<_> = values
        .iter()
        .filter(|v| {
            let label = if v.is_empty() { mode.empty_label() } else { v };
            label.to_lowercase().contains(&needle)
        })
        .map(|s| (s.clone(), false))
        .collect();
    if !query.is_empty() && !values.iter().any(|v| v == query) && mode.allows(query) {
        result.push((query.to_owned(), true));
    }
    result
}

type Apply = Rc<dyn Fn(&mut Editor, &str, &mut Window, &mut Context<Editor>)>;

impl Editor {
    pub(super) fn select_option<T: Clone + 'static>(
        &self,
        id: impl Into<ElementId>,
        current: &str,
        options: Vec<(String, T)>,
        cx: &mut Context<Self>,
        apply: impl Fn(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) -> Div {
        self.select_option_mode(id, current, options, InputMode::Listed, cx, apply)
    }
    pub(super) fn select_option_mode<T: Clone + 'static>(
        &self,
        id: impl Into<ElementId>,
        current: &str,
        options: Vec<(String, T)>,
        mode: InputMode,
        cx: &mut Context<Self>,
        apply: impl Fn(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) -> Div {
        let labels = options.iter().map(|(title, _)| title.clone()).collect();
        self.picker(
            id,
            current,
            labels,
            mode,
            cx,
            move |e, title, w, cx| {
                if let Some((_, value)) = options.iter().find(|(s, _)| s == title) {
                    apply(e, value.clone(), w, cx);
                }
            },
        )
    }
    pub(super) fn picker(
        &self,
        id: impl Into<ElementId>,
        current: &str,
        options: Vec<String>,
        mode: InputMode,
        cx: &mut Context<Self>,
        apply: impl Fn(&mut Editor, &str, &mut Window, &mut Context<Editor>) + 'static,
    ) -> Div {
        self.menu_picker(
            id,
            current,
            mode,
            cx,
            move |_| Menu::List(options.clone()),
            apply,
        )
    }

    fn menu_picker(
        &self,
        id: impl Into<ElementId>,
        current: &str,
        mode: InputMode,
        cx: &mut Context<Self>,
        make_menu: impl Fn(&Editor) -> Menu + 'static,
        apply: impl Fn(&mut Editor, &str, &mut Window, &mut Context<Editor>) + 'static,
    ) -> Div {
        let id = id.into();
        let state = self.panel.picker.as_ref().filter(|p| p.id == id);
        let initial_value = current.to_owned();
        let key = id.clone();
        use super::graphite::Icon;
        let title_menu = matches!(mode, InputMode::TitleMenu);
        let cargo_toolbar = matches!(mode, InputMode::CargoToolbar);
        let button = match mode {
            InputMode::IconButton(icon, hint) => Some((icon, hint)),
            _ => None,
        };
        let height = if button.is_some() {
            38.
        } else if cargo_toolbar || title_menu {
            32.
        } else if mode.is_type_picker() || matches!(mode, InputMode::PanelOptions) {
            22.
        } else {
            26.
        };
        let trigger = div()
            .id(id)
            .focusable()
            .key_context("PickerTrigger")
            .on_action(cx.listener(|_, _: &AcceptChoice, _, cx| cx.stop_propagation()))
            .tab_index(0)
            .h(px(height))
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .bg(rgb(theme::FIELD))
            .border_1()
            .border_color(rgb(if state.is_some() { theme::ACCENT } else { theme::FIELD_BORDER }))
            .focus(move |s| {
                if title_menu {
                    s.bg(rgb(theme::ACCENT_BG)).border_color(rgb(theme::ACCENT))
                } else {
                    s.border_color(rgb(theme::ACCENT))
                }
            })
            .hover(move |s| {
                if title_menu {
                    s.bg(rgb(theme::HOVER)).text_color(rgb(theme::TEXT))
                } else {
                    s.bg(rgb(theme::HOVER))
                }
            })
            .rounded(gpui::px(theme::CONTROL_RADIUS))
            .cursor_pointer()
            .when(title_menu, |d| {
                d.bg(rgb(if state.is_some() { theme::HOVER } else { theme::STRIP }))
                    .border_color(rgb(theme::STRIP))
                    .text_color(rgb(theme::QUIET))
                    .child(div().flex_1().truncate().child(current.to_owned()))
            })
            .when(cargo_toolbar, |d| {
                d.bg(rgb(theme::STRIP))
                    .border_color(rgb(if state.is_some() { theme::ACCENT } else { theme::BORDER }))
                    .child(theme::glyph(Icon::Target, theme::QUIET))
                    .child(div().flex_1().truncate().child(current.to_owned()))
                    .child(theme::glyph(Icon::Down, theme::QUIET))
            })
            .when(mode.is_type_picker() && !current.is_empty(), |d| {
                let rgb = match mode {
                    InputMode::Type(_, rgb) => rgb,
                    _ => None,
                };
                d.child(types::swatch_with(current, rgb))
            })
            .when(matches!(mode, InputMode::PanelOptions), |d| {
                d.px_0().justify_center().child("⚙")
            })
            .when_some(button, |d, (icon, hint)| {
                d.px_0().justify_center().rounded(px(7.))
                    .bg(rgb(if state.is_some() { theme::ACCENT_BG } else { 0x252931 }))
                    .when(matches!(icon, Icon::More), |d| d.bg(gpui::rgba(0)).border_color(gpui::rgba(0)))
                    .child(theme::glyph(icon, theme::BODY))
                    .tooltip(move |_, cx| cx.new(|_| super::canvas::Hint(hint.into())).into())
            })
            .when(!title_menu && !cargo_toolbar && button.is_none() && !matches!(mode, InputMode::PanelOptions), |d| {
                d.child(div().flex_1().truncate().child(if current.is_empty() {
                    mode.empty_label().into()
                } else {
                    current.to_owned()
                }))
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(rgb(theme::QUIET))
                        .child(if state.is_some() { "▴" } else { "▾" }),
                )
            })
            .on_click(cx.listener(move |e, event: &gpui::ClickEvent, w, cx| {
                if e.panel.picker.as_ref().is_some_and(|p| p.id == key) {
                    e.close_picker(w, cx);
                    return;
                }
                let query = cx.new(|cx| {
                    let initial =
                        if matches!(mode, InputMode::Bound) && !initial_value.starts_with('+') {
                            initial_value.as_str()
                        } else {
                            ""
                        };
                    TextInput::new(initial, cx)
                        .compact_search()
                        .with_placeholder("Search…")
                });
                let change = cx.subscribe(&query, |e, _, _: &Change, cx| {
                    if let Some(p) = &mut e.panel.picker {
                        p.active = 0;
                        p.scroll.set_offset(Default::default());
                    }
                    cx.notify();
                });
                let previous = w.focused(cx);
                w.focus(&query.read(cx).focus_handle(cx), cx);
                let scroll = ScrollHandle::new();
                let menu = make_menu(e);
                let expanded = menu
                    .item(&initial_value)
                    .and_then(|i| i.group())
                    .into_iter()
                    .collect();
                let rows = menu.rows("", mode, &expanded);
                let selected = rows
                    .iter()
                    .position(|r| matches!(r, Row::Choice(v, _) if v == &initial_value))
                    .unwrap_or(0);
                let y = event.position().y;
                let below = w.viewport_size().height - y;
                let menu_height = px((rows.len() as f32 * 21.).min(320.) + 66.);
                let open_above = (button.is_some() || mode.is_type_picker()
                    || matches!(mode, InputMode::DebugTarget | InputMode::Bound | InputMode::AssociatedName))
                    && below < menu_height
                    && y > below;
                scroll.scroll_to_item(selected);
                e.panel.picker = Some(Picker {
                    id: key.clone(),
                    query,
                    active: selected,
                    menu,
                    open_above,
                    arguments: Vec::new(),
                    expanded,
                    scroll,
                    previous,
                    _change: change,
                });
                cx.notify();
            }));
        let wrapper = div().relative().min_w_0().h(px(height)).child(trigger);
        let Some(p) = state else {
            return wrapper;
        };
        let rows = p.rows(mode, cx);
        let count = rows.len();
        let active = p.active.min(count.saturating_sub(1));
        let apply: Apply = Rc::new(apply);
        let bounds = Rc::new(Cell::new(gpui::Bounds::default()));
        let trigger_bounds = bounds.clone();
        let mut list = div()
            .max_h(px(if mode.is_type_picker() { 320. } else { 198. }))
            .flex()
            .flex_col();
        for (i, entry) in rows.iter().enumerate() {
            let row = div()
                .id(("choice", i))
                .flex()
                .items_center()
                .gap_1()
                .h(px(if mode.is_type_picker() { 21. } else { 24. }))
                .flex_shrink_0()
                .px_2()
                .rounded(gpui::px(theme::CONTROL_RADIUS))
                .when(i == active, |s| s.bg(rgb(theme::ACCENT_BG)))
                .hover(|s| s.bg(rgb(theme::ACCENT_HOVER)))
                .cursor_pointer();
            match entry {
                Row::Group(group) => {
                    let group = *group;
                    list = list.child(
                        row.child(if p.expanded.contains(group) {
                            "▾"
                        } else {
                            "▸"
                        })
                        .child(group)
                        .on_click(cx.listener(move |e, _, _, cx| e.toggle_group(group, i, cx))),
                    );
                }
                Row::Choice(value, custom) => {
                    let text = if *custom {
                        format!("Use {value}")
                    } else if value.is_empty() {
                        mode.empty_label().to_owned()
                    } else {
                        value.clone()
                    };
                    let item = p.menu.item(value);
                    let hint = item.map(|item| item.hint().to_owned());
                    let text = match item {
                        Some(i) if !i.parameters.is_empty() => {
                            if i.reference {
                                format!("{value} T")
                            } else {
                                format!(
                                    "{}<{}>",
                                    value,
                                    i.parameters
                                        .iter()
                                        .map(Argument::name)
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                )
                            }
                        }
                        _ => text,
                    };
                    let value = value.clone();
                    let apply = apply.clone();
                    list = list.child(
                        row.when(
                            item.is_some_and(|item| item.group().is_some())
                                && p.query.read(cx).value().is_empty(),
                            |r| r.pl_5(),
                        )
                        .when(mode.is_type_picker() && !value.is_empty(), |r| {
                            r.child(types::swatch(&value))
                        })
                        .child(div().flex_1().truncate().child(text))
                        .child(if value == current { "✓" } else { "" })
                        .when_some(hint, |r, hint| {
                            r.tooltip(move |_, cx| cx.new(|_| TypeHint(hint.clone())).into())
                        })
                        .on_click(cx.listener(move |e, _, w, cx| {
                            e.choose_value(&value, &apply, w, cx);
                            cx.notify();
                        })),
                    );
                }
            }
        }
        if count == 0 {
            list = list.child(div().p_2().text_color(rgb(theme::QUIET)).child("No matches"));
        }
        let popup = div()
            .id("choice-popup")
            .key_context("Picker")
            .occlude()
            .w(px(
                if matches!(mode, InputMode::DebugTarget | InputMode::Bound | InputMode::AssociatedName) {
                    380.
                } else {
                    224.
                },
            ))
            .p_1()
            .flex()
            .flex_col()
            .gap_1()
            .rounded(gpui::px(theme::PANEL_RADIUS))
            .border_1()
            .border_color(rgb(theme::EDGE))
            .bg(rgb(theme::CARD))
            .shadow_md()
            .when_some(p.arguments.last(), |popup, args| {
                let step = &args.parameters[args.values.len()];
                let prompt = match step {
                    Argument::Lifetime(name) => format!("Choose lifetime for {name}"),
                    Argument::Const(name, ty) => format!("Enter {name} ({ty})"),
                    Argument::Type(_) if args.reference => "Choose referenced type".into(),
                    Argument::Type(name) => format!("Choose {name}"),
                };
                popup.child(
                    div()
                        .px_2()
                        .py_1()
                        .child(format!("{} · {prompt}", args.path)),
                )
            })
            .child(p.query.clone())
            .child(
                super::scroll::ScrollArea::new("options", list)
                    .track(&p.scroll)
                    .axis(gpui::Axis::Vertical),
            )
            .when(
                mode.is_type_picker()
                    && p.arguments
                        .last()
                        .is_none_or(|a| matches!(a.parameters[a.values.len()], Argument::Type(_))),
                |d| {
                    let total = if p.query.read(cx).value().trim().is_empty() {
                        match &p.menu {
                            Menu::Types { items, .. } => items.len(),
                            _ => 0,
                        }
                    } else {
                        rows.iter()
                            .filter(|r| matches!(r, Row::Choice(_, false)))
                            .count()
                    };
                    d.child(
                        div()
                            .border_t_1()
                            .border_color(rgb(theme::FIELD_BORDER))
                            .px_2()
                            .py_1()
                            .text_color(rgb(theme::QUIET))
                            .text_size(px(10.))
                            .child(format!(
                                "{total} {}",
                                if total == 1 { "type" } else { "types" }
                            )),
                    )
                },
            )
            .on_action(
                cx.listener(move |e, _: &PreviousChoice, _, cx| e.step_choice(-1, count, cx)),
            )
            .on_action(cx.listener(move |e, _: &NextChoice, _, cx| e.step_choice(1, count, cx)))
            .on_action(cx.listener(|_, _: &AcceptChoice, _, cx| cx.stop_propagation()))
            .on_key_up(cx.listener(move |e, event: &gpui::KeyUpEvent, w, cx| {
                if event.keystroke.key != "enter" || event.keystroke.modifiers.modified() {
                    return;
                }
                // GPUI activates focused buttons on key-up. Restore focus only after accepting it.
                w.prevent_default();
                cx.stop_propagation();
                let Some(p) = &e.panel.picker else { return };
                let rows = p.rows(mode, cx);
                let index = p.active.min(rows.len().saturating_sub(1));
                match rows.get(index) {
                    Some(Row::Group(group)) => e.toggle_group(group, index, cx),
                    Some(Row::Choice(value, _)) => {
                        e.choose_value(value, &apply, w, cx);
                    }
                    None => {}
                }
            }))
            .on_key_down(cx.listener(|e, event: &gpui::KeyDownEvent, w, cx| {
                if event.keystroke.key == "tab" {
                    e.close_picker(w, cx);
                    if event.keystroke.modifiers.shift {
                        w.focus_prev(cx)
                    } else {
                        w.focus_next(cx)
                    }
                    w.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|e, _: &ClosePopup, w, cx| {
                e.close_picker(w, cx);
                cx.stop_propagation();
            }))
            .on_mouse_down_out(cx.listener(move |e, event: &MouseDownEvent, _, cx| {
                if !trigger_bounds.get().contains(&event.position) {
                    e.panel.picker = None;
                    cx.notify();
                }
            }));
        wrapper
            .on_children_prepainted(move |children, _, _| {
                if let Some(first) = children.first() {
                    bounds.set(*first);
                }
            })
            .child(
                div()
                    .absolute()
                    .top(px(if p.open_above { -1. } else { height + 1. }))
                    .left_0()
                    .child(
                        deferred(
                            anchored()
                                .anchor(if p.open_above {
                                    gpui::Anchor::BottomLeft
                                } else {
                                    gpui::Anchor::TopLeft
                                })
                                .snap_to_window_with_margin(px(4.))
                                .child(popup),
                        )
                        .with_priority(1),
                    ),
            )
    }
    fn choose_value(&mut self, value: &str, apply: &Apply, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &mut self.panel.picker else {
            return;
        };
        let choosing_type = p
            .arguments
            .last()
            .is_none_or(|step| matches!(step.parameters[step.values.len()], Argument::Type(_)));
        if choosing_type
            && let Some(item) = p.menu.item(value)
            && !item.parameters.is_empty()
        {
            p.arguments.push(TypeArguments {
                path: value.to_owned(),
                parameters: item.parameters.clone(),
                values: vec![],
                reference: item.reference,
            });
        } else {
            let mut ty = value.to_owned();
            loop {
                let Some(group) = p.arguments.last_mut() else {
                    self.close_picker(w, cx);
                    apply(self, &ty, w, cx);
                    return;
                };
                group.values.push(ty);
                if group.values.len() < group.parameters.len() {
                    break;
                }
                ty = if group.reference {
                    format!("{} {}", group.path, group.values[0])
                } else {
                    format!("{}<{}>", group.path, group.values.join(", "))
                };
                p.arguments.pop();
            }
        }
        p.query.update(cx, |field, cx| field.set_value("", cx));
        p.active = 0;
        p.scroll.set_offset(Default::default());
        w.focus(&p.query.read(cx).focus_handle(cx), cx);
        cx.notify();
    }
    fn toggle_group(&mut self, group: &'static str, index: usize, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.panel.picker {
            if !p.expanded.remove(group) {
                p.expanded.insert(group);
            }
            p.active = index;
        }
        cx.notify();
    }

    fn step_choice(&mut self, offset: isize, count: usize, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.panel.picker {
            p.active = p
                .active
                .saturating_add_signed(offset)
                .min(count.saturating_sub(1));
            p.scroll.scroll_to_item(p.active);
        }
        cx.stop_propagation();
        cx.notify();
    }
    fn close_picker(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(previous) = self.panel.picker.take().and_then(|p| p.previous) {
            w.focus(&previous, cx);
        }
        cx.notify();
    }
    pub(super) fn type_choices(
        &self,
        input: Entity<TextInput>,
        empty: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let scope = self.session
            .document
            .as_ref()
            .and_then(|doc| doc.functions.items.get(self.session.function))
            .map_or(&[][..], |f| f.module_path());
        self.type_choices_in(input, empty, scope, TypeScope::Function, cx)
    }

    pub(super) fn signature_parameter_type(
        &self,
        input: Entity<TextInput>,
        scope: &[String],
        nominal: super::pin_palette::Nominal,
        cx: &mut Context<Self>,
    ) -> Div {
        self.type_choices_in_with(input, None, scope, TypeScope::Function, nominal, cx)
    }

    pub(super) fn type_choices_in(
        &self,
        input: Entity<TextInput>,
        empty: Option<&'static str>,
        scope: &[String],
        context: TypeScope,
        cx: &mut Context<Self>,
    ) -> Div {
        self.type_choices_in_with(input, empty, scope, context, Default::default(), cx)
    }

    fn type_choices_in_with(
        &self,
        input: Entity<TextInput>,
        empty: Option<&'static str>,
        scope: &[String],
        context: TypeScope,
        nominal: super::pin_palette::Nominal,
        cx: &mut Context<Self>,
    ) -> Div {
        let current = input.read(cx).value().to_owned();
        self.rust_type_picker_with(
            ("rust-type", input.entity_id()),
            &current,
            empty,
            scope,
            context,
            nominal,
            cx,
            move |_, value, _, cx| {
                input.update(cx, |f, cx| {
                    if f.value() == value {
                        return;
                    }
                    f.set_value(value.to_owned(), cx);
                    cx.emit(Change);
                    cx.emit(super::input::Commit {
                        save_document: false,
                    });
                });
            },
        )
    }
    pub(super) fn const_type_picker(
        &self,
        id: impl Into<ElementId>,
        current: &str,
        cx: &mut Context<Self>,
        apply: impl Fn(&mut Editor, &str, &mut Window, &mut Context<Editor>) + 'static,
    ) -> Div {
        self.menu_picker(
            id,
            current,
            InputMode::ConstType,
            cx,
            |_| types::const_parameters(),
            apply,
        )
    }

    #[expect(clippy::too_many_arguments, reason = "Keep the view builder inputs explicit at the call site")]
    pub(super) fn rust_type_picker(
        &self,
        id: impl Into<ElementId>,
        current: &str,
        empty: Option<&'static str>,
        scope: &[String],
        context: TypeScope,
        cx: &mut Context<Self>,
        apply: impl Fn(&mut Editor, &str, &mut Window, &mut Context<Editor>) + 'static,
    ) -> Div {
        self.rust_type_picker_with(id, current, empty, scope, context, Default::default(), cx, apply)
    }

    #[expect(clippy::too_many_arguments, reason = "Picker configuration and GPUI window callbacks have distinct lifetimes")]
    fn rust_type_picker_with(
        &self,
        id: impl Into<ElementId>,
        current: &str,
        empty: Option<&'static str>,
        scope: &[String],
        context: TypeScope,
        nominal: super::pin_palette::Nominal,
        cx: &mut Context<Self>,
        apply: impl Fn(&mut Editor, &str, &mut Window, &mut Context<Editor>) + 'static,
    ) -> Div {
        use syn::spanned::Spanned;
        let id = id.into();
        let reference = syn::parse_str::<syn::TypeReference>(current).ok();
        let base = reference
            .as_ref()
            .and_then(|r| current.get(r.elem.span().byte_range()))
            .unwrap_or(current);
        let prefix = reference
            .as_ref()
            .map(|r| {
                format!(
                    "&{}{}",
                    r.lifetime
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_default(),
                    if r.mutability.is_some() { " mut" } else { "" }
                )
            })
            .unwrap_or_default();
        let apply = Rc::new(apply);
        let set_type = apply.clone();
        let selected = prefix.clone();
        let mut lifetimes = vec!["'static".to_owned()];
        if let Some(doc) = &self.session.document {
            let params: Vec<_> = match &context {
                TypeScope::Owner(key) => doc
                    .functions
                    .types
                    .iter()
                    .find(|t| &t.name == key)
                    .into_iter()
                    .flat_map(|t| t.generics().params.iter())
                    .collect(),
                TypeScope::Body | TypeScope::Function => doc
                    .functions
                    .items
                    .get(self.session.function)
                    .into_iter()
                    .flat_map(|f| &f.scoped_generics)
                    .collect(),
                TypeScope::LocalAlias | TypeScope::Module => vec![],
            };
            for param in params {
                if let syn::GenericParam::Lifetime(p) = param {
                    lifetimes.push(p.lifetime.to_string());
                }
            }
        }
        let elided = matches!(&context, TypeScope::Body | TypeScope::Function);
        let scope = scope.to_vec();
        let initial = base.to_owned();
        let picker = self.menu_picker(
            id.clone(),
            base,
            InputMode::Type(empty.unwrap_or("Select type..."), super::pin_palette::tone(current, nominal).map(|tone| tone.rgb)),
            cx,
            move |e| types::catalog(e, &scope, &initial, empty, &context),
            move |e, ty, w, cx| {
                if selected.is_empty() || ty.is_empty() {
                    set_type(e, ty, w, cx);
                } else {
                    set_type(e, &format!("{selected} {ty}"), w, cx);
                }
            },
        );
        if base.is_empty() {
            return picker;
        }
        let base = base.to_owned();
        let mut_base = base.clone();
        let mut choices = vec![("By value".to_owned(), String::new())];
        if elided {
            choices.push(("&".to_owned(), "&".to_owned()));
            choices.push(("&mut".to_owned(), "& mut".to_owned()));
        }
        for lt in lifetimes {
            let value = format!("&{lt}");
            choices.push((value.clone(), value));
        }
        let mut_apply = apply.clone();
        let by_value = prefix.is_empty();
        let lifetime_name = prefix
            .strip_prefix('&')
            .unwrap_or_default()
            .strip_suffix(" mut")
            .unwrap_or_default()
            .to_owned();
        let lifetime = self.select_option(
            gpui::SharedString::from(format!("borrow-{id:?}")),
            if by_value {
                "By value"
            } else if prefix == "& mut" {
                "&mut"
            } else {
                &prefix
            },
            choices,
            cx,
            move |e, prefix, w, cx| {
                let ty = if prefix.is_empty() {
                    if base == "str" {
                        "String".to_owned()
                    } else {
                        base.clone()
                    }
                } else {
                    match prefix.as_str() {
                        "&" => format!("&{base}"),
                        "& mut" => format!("&mut {base}"),
                        _ => format!("{prefix} {base}"),
                    }
                };
                apply(e, &ty, w, cx);
            },
        );
        let mut_toggle = if by_value {
            div()
                .id("borrow-mut-disabled")
                .min_h(px(22.))
                .h(px(22.))
                .w(px(22.))
                .rounded(gpui::px(theme::CONTROL_RADIUS))
                .bg(rgb(theme::FIELD))
                .border_1()
                .border_color(rgb(theme::BORDER))
                .cursor_not_allowed()
                .tooltip(move |_, cx| {
                    cx.new(|_| {
                        TypeHint(
                            "Not applicable: the field owns its value, \
                             so it can not be a mutable borrow. Pick a borrow first."
                                .into(),
                        )
                    })
                    .into()
                })
        } else {
            let checked = prefix.ends_with(" mut");
            super::inspector::checkbox("borrow-mut", checked)
                .tooltip(move |_, cx| {
                    cx.new(|_| {
                        TypeHint(
                            "Mut reference: adds mut to the borrow (&'a mut T). \
                             Click to toggle."
                                .into(),
                        )
                    })
                    .into()
                })
                .on_click(cx.listener(move |e, _, w, cx| {
                    let suffix = if checked { "" } else { " mut" };
                    let ty = format!("&{lifetime_name}{suffix} {mut_base}");
                    mut_apply(e, &ty, w, cx);
                }))
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(div().flex_1().min_w(px(48.)).child(picker))
            .child(div().flex_1().min_w(px(62.)).child(lifetime))
            .child(mut_toggle)
    }
}

struct TypeHint(String);

impl gpui::Render for TypeHint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(gpui::px(theme::CONTROL_RADIUS))
            .bg(rgb(theme::SUBTLE))
            .text_color(rgb(theme::TEXT))
            .text_size(px(12.))
            .child(self.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn const_picker_lists_only_supported_types_and_searches_collapsed_groups() {
        let menu = types::const_parameters();
        let rows = |query: &str| menu.rows(query, InputMode::ConstType, &BTreeSet::new());
        assert!(rows("").contains(&Row::Group("More integers")));
        assert!(!rows("").contains(&Row::Choice("usize".into(), false)));
        assert!(rows("usize").contains(&Row::Choice("usize".into(), false)));
        assert!(rows("String").is_empty());
        assert!(rows("Vec<u8>").is_empty());
        let Menu::Types { items, .. } = &menu else {
            panic!("expected type menu")
        };
        assert_eq!(items.len(), CONST_TYPES.len());
        assert!(CONST_TYPES.iter().all(|ty| menu.item(ty).is_some()));
    }

    #[test]
    fn filtering_keeps_fixed_lists_closed_and_accepts_custom_rust_types() {
        let values = vec![String::new(), "String".into(), "Vec<String>".into()];
        let types = InputMode::Type("Unspecified", None);
        assert_eq!(choices(&values, "STR", InputMode::Listed).len(), 2);
        assert!(choices(&values, "unknown", InputMode::Listed).is_empty());
        assert_eq!(
            choices(&values, "Vec<u8>", types),
            [("Vec<u8>".into(), true)]
        );
        assert_eq!(
            choices(&values, "Vec<", types),
            [("Vec<String>".into(), false)]
        );
        assert_eq!(
            choices(&values, "String", types)[0],
            ("String".into(), false)
        );
    }
}
