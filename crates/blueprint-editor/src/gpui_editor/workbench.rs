//! Dock presentation and responsive sizing for the Graphite workbench.
use super::{
    Editor, Tab,
    canvas::Hint,
    dock::{Pane, Zone},
    graphite::{self as g, Icon, glyph},
    scroll::ScrollArea,
    shell::Command,
};
use gpui::{AnyElement, Context, Div, Pixels, Size, Stateful, div, prelude::*, px, rgb};

impl Editor {
    pub(super) fn workbench_bounds(&self, viewport: Size<Pixels>) -> [f32; 2] {
        let width = f32::from(viewport.width);
        let height = f32::from(viewport.height);
        let [left, right] = self.workbench_dock_widths(width);
        let drawer = g::drawer_height(height, self.settings.bottom, self.settings.bottom_height);
        let gap = (if self.settings.left { g::SPLITTER } else { 0. })
            + (if self.settings.right { g::SPLITTER } else { 0. });
        let conflict = self
            .session
            .document
            .as_ref()
            .is_some_and(super::Document::has_conflict);
        [
            (width - left - right - g::RAIL_WIDTH - gap).max(1.),
            (height
                - g::HEADER_HEIGHT
                - g::FILE_TABS_HEIGHT
                - g::GRAPH_TOOLS_HEIGHT
                - g::FOOTER_HEIGHT
                - if self.settings.bottom {
                    drawer + g::SPLITTER
                } else {
                    0.
                }
                - if conflict { 34. } else { 0. })
            .max(1.),
        ]
    }

    fn workbench_dock_widths(&self, width: f32) -> [f32; 2] {
        g::dock_widths(
            width,
            self.settings.left.then_some(self.settings.left_width),
            self.settings.right.then_some(self.settings.right_width),
        )
    }

    pub(super) fn workbench(
        &mut self,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let [left, right] = self.workbench_dock_widths(f32::from(viewport.width));
        let drawer = g::drawer_height(
            f32::from(viewport.height),
            self.settings.bottom,
            self.settings.bottom_height,
        );
        let mut work = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(self.activity_rail(cx));
        if self.settings.left {
            work = work
                .child(self.zone(Zone::Left, left, cx))
                .child(self.splitter(Zone::Left, cx));
        }
        work = work.child(self.graph_area(cx));
        if self.settings.right {
            work =
                work.child(self.splitter(Zone::Right, cx))
                    .child(self.zone(Zone::Right, right, cx));
        }
        let mut body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(work);
        if self.settings.bottom {
            body = body.child(self.splitter(Zone::Bottom, cx)).child(self.zone(
                Zone::Bottom,
                drawer,
                cx,
            ));
        }
        body.into_any_element()
    }

    fn rail_button(
        id: &'static str,
        title: &'static str,
        icon: Icon,
        active: bool,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .relative()
            .size(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .focusable()
            .tab_index(0)
            .focus(|s| s.border_1().border_color(rgb(g::ACCENT)))
            .cursor_pointer()
            .rounded(px(g::CONTROL_RADIUS))
            .when(active, |s| {
                s.bg(rgb(g::ACCENT_BG)).child(
                    div()
                        .absolute()
                        .left(px(-10.))
                        .top(px(-3.))
                        .w(px(2.))
                        .h(px(38.))
                        .bg(rgb(g::ACCENT))
                        .rounded(px(1.)),
                )
            })
            .hover(|s| s.bg(rgb(g::HOVER)))
            .tooltip(move |_, cx| cx.new(|_| Hint(title.into())).into())
            .child(glyph(icon, if active { g::ACCENT } else { g::QUIET }))
    }

    fn activity_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let explorer_position = self.settings.dock.zone(Pane::Explorer);
        let workspace = explorer_position == Zone::Left && self.settings.left;
        let active = |pane| {
            let zone = self.settings.dock.zone(pane);
            let opened = match zone {
                Zone::Left => self.settings.left,
                Zone::Right => self.settings.right,
                Zone::Bottom => self.settings.bottom,
            };
            opened && self.active_panes[zone.index()] == pane && !self.floating.contains_key(&pane)
        };
        div()
            .id("activity-rail")
            .w(px(g::RAIL_WIDTH))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(16.))
            .pb(px(14.))
            .gap(px(12.))
            .bg(rgb(g::STRIP))
            .border_r_1()
            .border_color(rgb(g::SUBTLE))
            .child(
                Self::rail_button(
                    "left-rail-workspace",
                    "Explorer and Outliner",
                    Icon::PanelLeft,
                    workspace,
                )
                .on_click(cx.listener(move |editor, _, w, cx| {
                    if workspace {
                        editor.dispatch(Command::Show(Zone::Left), w, cx);
                    } else {
                        editor.reveal_pane(Pane::Explorer);
                        let saved = editor.save_settings();
                        editor.report(saved);
                        cx.notify();
                    }
                })),
            )
            .child(
                Self::rail_button(
                    "left-rail-find",
                    "Find in graph · Ctrl+F",
                    Icon::Search,
                    self.find.visible(),
                )
                .on_click(cx.listener(|editor, _, w, cx| editor.dispatch(Command::Find, w, cx))),
            )
            .child(
                Self::rail_button(
                    "left-rail-libraries",
                    "Libraries",
                    Icon::Library,
                    active(Pane::Libraries),
                )
                .on_click(cx.listener(|editor, _, w, cx| {
                    editor.dispatch(Command::Switch(Tab::Libraries), w, cx)
                })),
            )
            .child(
                Self::rail_button(
                    "left-rail-debugger",
                    "Debugger",
                    Icon::Debug,
                    active(Pane::Trace),
                )
                .on_click(cx.listener(|editor, _, w, cx| {
                    editor.dispatch(Command::Switch(Tab::Trace), w, cx)
                })),
            )
            .child(div().flex_1().min_h_0())
            .child(
                Self::rail_button(
                    "left-rail-more",
                    "Workspace controls",
                    Icon::More,
                    self.view_menu,
                )
                .on_click(cx.listener(|editor, _, w, cx| editor.dispatch(Command::View, w, cx))),
            )
    }

    pub(super) fn workbench_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut footer = self
            .dock_target(Zone::Bottom, "drawer-drop-target", cx)
            .w_full()
            .h(px(g::FOOTER_HEIGHT))
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .gap(px(8.))
            .px(px(9.))
            .bg(rgb(g::STRIP))
            .border_t_1()
            .border_color(rgb(g::BORDER));
        if !self.welcome_active() {
            let open = self.settings.bottom;
            footer = footer
                .child(
                    div()
                        .id("content-drawer-toggle")
                        .h(px(30.))
                        .w(px(184.))
                        .px(px(9.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .rounded(px(g::CONTROL_RADIUS))
                        .cursor_pointer()
                        .focusable()
                        .tab_index(0)
                        .focus(|s| s.border_1().border_color(rgb(g::ACCENT)))
                        .hover(|s| s.bg(rgb(g::HOVER)))
                        .bg(rgb(if open { g::ACCENT_BG } else { g::HOVER }))
                        .text_size(px(14.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(g::TEXT))
                        .child(glyph(Icon::Dock, g::ACCENT))
                        .child(div().flex_1().child("Content Drawer"))
                        .child(glyph(if open { Icon::Down } else { Icon::Up }, g::QUIET))
                        .tooltip(move |_, cx| {
                            cx.new(|_| {
                                Hint(if open {
                                    format!(
                                        "Close Content Drawer · {}",
                                        super::shortcuts::CONTENT_DRAWER
                                    )
                                } else {
                                    format!(
                                        "Open Content Drawer · {}",
                                        super::shortcuts::CONTENT_DRAWER
                                    )
                                })
                            })
                            .into()
                        })
                        .on_click(cx.listener(|editor, _, w, cx| {
                            editor.dispatch(Command::Show(Zone::Bottom), w, cx)
                        })),
                )
                .child(
                    div()
                        .w(px(1.))
                        .h(px(20.))
                        .flex_shrink_0()
                        .bg(rgb(g::BORDER)),
                );
            let mut tabs = div()
                .h_full()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(4.));
            for pane in [
                Pane::Console,
                Pane::Problems,
                Pane::References,
                Pane::Source,
                Pane::Libraries,
                Pane::Trace,
                Pane::Explorer,
                Pane::Blueprint,
                Pane::Details,
            ] {
                if self.settings.dock.zone(pane) == Zone::Bottom
                    && !self.floating.contains_key(&pane)
                    && (open || matches!(pane, Pane::Console | Pane::Problems | Pane::References))
                {
                    tabs = tabs.child(self.dock_tab(pane, false, cx));
                }
            }
            footer = footer.child(
                ScrollArea::new("drawer-tabs", tabs)
                    .axis(gpui::Axis::Horizontal)
                    .flex_1()
                    .min_w_0()
                    .h_full(),
            );
        } else {
            footer = footer.child(div().flex_1());
        }
        footer
            .child(
                div()
                    .id("workbench-status")
                    .min_w_0()
                    .max_w(px(320.))
                    .flex_shrink_1()
                    .text_size(px(13.))
                    .text_color(rgb(g::QUIET))
                    .truncate()
                    .child(self.status.clone())
                    .tooltip({
                        let status = self.status.clone();
                        move |_, cx| cx.new(|_| Hint(status.clone())).into()
                    }),
            )
            .child(
                div()
                    .w(px(1.))
                    .h(px(20.))
                    .flex_shrink_0()
                    .bg(rgb(g::BORDER)),
            )
            .child(
                self.check_summary()
                    .id("check-summary")
                    .cursor_pointer()
                    .focusable()
                    .tab_index(0)
                    .focus(|s| s.border_1().border_color(rgb(g::ACCENT)))
                    .on_click(cx.listener(|editor, _, _, cx| {
                        editor.show_tab(Tab::Problems);
                        cx.notify();
                    })),
            )
    }

    pub(super) fn zone(&mut self, zone: Zone, extent: f32, cx: &mut Context<Self>) -> AnyElement {
        let mut panes = self.settings.dock.panes(zone);
        panes.retain(|p| !self.floating.contains_key(p));
        let mut area = self
            .dock_target(zone, ("dock-zone", zone.index()), cx)
            .min_h_0()
            .min_w_0()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(rgb(g::DOCK));
        area = match zone {
            Zone::Left | Zone::Right => area.w(px(extent)).h_full(),
            Zone::Bottom => area.h(px(extent)).w_full(),
        };
        let stack = zone == Zone::Left && panes.as_slice() == [Pane::Explorer, Pane::Blueprint];
        let active = self.active_panes[zone.index()];
        if stack {
            for pane in panes {
                let heading = self.dock_heading(zone, &[pane], true, pane == Pane::Explorer, cx);
                let content = self.pane(pane, cx);
                area = area.child(heading).child(
                    div()
                        .min_h_0()
                        .min_w_0()
                        .when(pane == Pane::Explorer, |divider| {
                            divider
                                .h(px(self.settings.explorer_height))
                                .max_h(gpui::relative(0.65))
                        })
                        .when(pane == Pane::Blueprint, |divider| divider.flex_1())
                        .overflow_hidden()
                        .child(content),
                );
                if pane == Pane::Explorer {
                    area = area.child(self.splitter(super::dock::ResizeArea::Explorer, cx));
                }
            }
        } else {
            if zone != Zone::Bottom {
                area = area.child(self.dock_heading(zone, &panes, panes.len() == 1, true, cx));
            }
            if let Some(pane) = panes.iter().find(|p| **p == active).or(panes.first()) {
                area = area.child(
                    div()
                        .min_h_0()
                        .min_w_0()
                        .flex_1()
                        .overflow_hidden()
                        .child(self.pane(*pane, cx)),
                );
            }
        }
        area.into_any_element()
    }

    fn dock_heading(
        &self,
        zone: Zone,
        panes: &[Pane],
        one_heading: bool,
        can_close: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let icon = if zone == Zone::Left {
            Icon::PanelLeft
        } else {
            Icon::PanelRight
        };
        let mut tabs = div().flex().items_center().w_full().h_full().gap(px(3.));
        for pane in panes {
            tabs = tabs.child(self.dock_tab(*pane, one_heading, cx));
        }
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .w_full()
            .h(px(42.))
            .pl(px(6.))
            .pr(px(8.))
            .flex_shrink_0()
            .bg(rgb(g::DOCK))
            .child(
                ScrollArea::new(
                    ("dock-headings", panes.first().map_or(9, |p| p.index())),
                    tabs,
                )
                .axis(gpui::Axis::Horizontal)
                .min_w_0()
                .h_full()
                .flex_1(),
            )
            .when(can_close, |head| {
                head.child(
                    div()
                        .id(("collapse-dock", zone.index()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(28.))
                        .focusable()
                        .tab_index(0)
                        .focus(|s| s.border_1().border_color(rgb(g::ACCENT)))
                        .cursor_pointer()
                        .rounded(px(4.))
                        .hover(|s| s.bg(rgb(g::HOVER)))
                        .tooltip(|_, cx| cx.new(|_| Hint("Collapse dock".into())).into())
                        .child(glyph(icon, g::QUIET))
                        .on_click(cx.listener(move |editor, _, w, cx| {
                            editor.dispatch(Command::Show(zone), w, cx)
                        })),
                )
            })
    }
}
