use super::{Editor, canvas::Hint, graphite::{self as g, Icon, glyph}};
use gpui::{
    Context, CursorStyle, Div, DragMoveEvent, ElementId, MouseButton, Pixels, Point, Render, Stateful, Window,
    div, prelude::*, px, rgb,
};
use serde::{Deserialize, Serialize};
use std::{cell::Cell, rc::Rc};

#[cfg(all(test, windows))]
#[path = "dock_tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) enum Zone {
    Left,
    Right,
    Bottom,
}
impl Zone {
    pub(super) const fn index(self) -> usize {
        match self {
            Self::Left => 0,
            Self::Right => 1,
            Self::Bottom => 2,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) enum Pane {
    Explorer,
    Blueprint,
    Details,
    Console,
    Source,
    Problems,
    References,
    Libraries,
    Trace,
}
impl Pane {
    pub(super) const ALL: [Self; 9] = [
        Self::Explorer,
        Self::Blueprint,
        Self::Details,
        Self::Console,
        Self::Source,
        Self::Problems,
        Self::References,
        Self::Libraries,
        Self::Trace,
    ];
    pub(super) const fn index(self) -> usize {
        match self {
            Self::Explorer => 0,
            Self::Blueprint => 1,
            Self::Details => 2,
            Self::Console => 3,
            Self::Source => 4,
            Self::Problems => 5,
            Self::Libraries => 6,
            Self::References => 7,
            Self::Trace => 8,
        }
    }
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Explorer => "Explorer",
            Self::Blueprint => "Outliner",
            Self::Details => "Details",
            Self::Console => "Console",
            Self::Source => "Source",
            Self::Problems => "Problems",
            Self::Libraries => "Libraries",
            Self::References => "References",
            Self::Trace => "Debugger",
        }
    }
}
impl Pane {
    const fn icon(self) -> Icon {
        match self {
            Self::Explorer => Icon::Folder,
            Self::Blueprint => Icon::Graph,
            Self::Details => Icon::PanelRight,
            Self::Console => Icon::Console,
            Self::Source => Icon::File,
            Self::Problems => Icon::Alert,
            Self::References => Icon::Link,
            Self::Libraries => Icon::Library,
            Self::Trace => Icon::Debug,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Dock {
    locations: Vec<Zone>,
}
impl Default for Dock {
    fn default() -> Self {
        Self {
            locations: vec![
                Zone::Left,
                Zone::Left,
                Zone::Right,
                Zone::Bottom,
                Zone::Bottom,
                Zone::Bottom,
                Zone::Bottom,
                Zone::Bottom,
                Zone::Bottom,
                Zone::Left,
            ],
        }
    }
}
impl Dock {
    pub(super) fn panes(&self, zone: Zone) -> Vec<Pane> {
        Pane::ALL
            .into_iter()
            .filter(|pane| self.zone(*pane) == zone)
            .collect()
    }
    pub(super) fn zone(&self, pane: Pane) -> Zone {
        self.locations
            .get(pane.index())
            .copied()
            .unwrap_or(Zone::Bottom)
    }
    pub(super) fn move_pane(&mut self, pane: Pane, zone: Zone) {
        self.locations.resize(Pane::ALL.len(), Zone::Bottom);
        self.locations[pane.index()] = zone;
    }
}
#[derive(Clone, Copy)]
struct DragPane(Pane);
impl Render for DragPane {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_2()
            .bg(rgb(g::EDGE))
            .text_color(rgb(0xffffff))
            .rounded(gpui::px(g::CONTROL_RADIUS))
            .shadow_md()
            .child(self.0.label())
    }
}
#[derive(Clone, Copy)]
pub(super) enum ResizeArea {
    Dock(Zone),
    Explorer,
}
impl From<Zone> for ResizeArea {
    fn from(zone: Zone) -> Self {
        Self::Dock(zone)
    }
}
#[derive(Clone)]
struct Resize {
    area: ResizeArea,
    size: f32,
    start: Rc<Cell<Point<Pixels>>>,
}
impl Render for Resize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
impl Editor {
    pub(super) fn dock_tab(&self, pane: Pane, heading: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let zone = self.settings.dock.zone(pane);
        let active = self.active_panes[zone.index()] == pane
            && (zone != Zone::Bottom || self.settings.bottom);
        let tint = if heading || active { g::TEXT } else { g::QUIET };
        div()
            .id(("dock-tab", pane.index()))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(30.))
            .px(px(8.))
            .whitespace_nowrap()
            .focusable()
            .tab_index(0)
            .focus(|s| s.border_1().border_color(rgb(g::ACCENT)))
            .rounded(px(g::CONTROL_RADIUS))
            .text_size(px(if heading { 17. } else { 13. }))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .cursor_move()
            .text_color(rgb(tint))
            .when(active && !heading, |s| s.bg(rgb(g::ACCENT_BG)))
            .hover(|s| s.bg(rgb(g::HOVER)))
            .when(!heading, |s| s.child(glyph(pane.icon(), if active { g::ACCENT } else { g::MUTED })))
            .child(pane.label())
            .tooltip(move |_, cx| cx.new(|_| Hint(format!("{} · Drag to dock, double-click to detach", pane.label()))).into())
            .on_click(cx.listener(move |editor, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    editor.detach_pane(pane, cx);
                } else {
                    let was_closed = zone == Zone::Bottom && !editor.settings.bottom;
                    editor.reveal_pane(pane);
                    if was_closed {
                        let saved = editor.save_settings();
                        editor.report(saved);
                    }
                }
                cx.notify();
            }))
            .on_drag(DragPane(pane), |drag, _, _, cx| cx.new(|_| *drag))
    }
    pub(super) fn dock_target(&self, zone: Zone, id: impl Into<ElementId>, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id(id)
            .flex()
            .flex_col()
            .min_w(px(0.))
            .min_h(px(0.))
            .drag_over::<DragPane>(|style, _, _, _| style.bg(rgb(g::EDGE)))
            .on_drop(cx.listener(move |editor, drag: &DragPane, _, cx| {
                let previous = editor.settings.dock.zone(drag.0);
                editor.settings.dock.move_pane(drag.0, zone);
                editor.reveal_pane(drag.0);
                if let Some(first) = editor.settings.dock.panes(previous).first()
                    && previous != zone
                    && editor.active_panes[previous.index()] == drag.0
                {
                    editor.active_panes[previous.index()] = *first;
                }
                let result = editor.save_settings();
                editor.report(result);
                cx.notify();
            }))
    }
    pub(super) fn splitter(
        &self,
        area: impl Into<ResizeArea>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let area = area.into();
        let size = match area {
            ResizeArea::Explorer => self.settings.explorer_height,
            ResizeArea::Dock(Zone::Left) => self.settings.left_width,
            ResizeArea::Dock(Zone::Right) => self.settings.right_width,
            ResizeArea::Dock(Zone::Bottom) => self.settings.bottom_height,
        };
        let drag = Resize {
            area,
            size,
            start: Rc::new(Cell::new(Point::default())),
        };
        let horizontal = matches!(area, ResizeArea::Dock(Zone::Bottom) | ResizeArea::Explorer);
        let index = match area {
            ResizeArea::Dock(zone) => zone.index(),
            ResizeArea::Explorer => 3,
        };
        div()
            .id(("dock-splitter", index))
            .flex_shrink_0()
            .when(horizontal, |style| style.h(px(g::SPLITTER)).w_full())
            .when(!horizontal, |style| style.w(px(g::SPLITTER)).h_full())
            .cursor(if horizontal {
                CursorStyle::ResizeUpDown
            } else {
                CursorStyle::ResizeLeftRight
            })
            .bg(rgb(g::SUBTLE))
            .hover(|style| style.bg(rgb(g::ACCENT_BG)))
            .on_drag(drag, |drag, _, window, cx| {
                drag.start.set(window.mouse_position());
                cx.new(|_| drag.clone())
            })
            .on_drag_move(
                cx.listener(|editor, event: &DragMoveEvent<Resize>, window, cx| {
                    let drag = event.drag(cx);
                    let delta = event.event.position - drag.start.get();
                    let max_width = (f32::from(window.viewport_size().width) * 0.4).max(220.);
                    let max_height = (f32::from(window.viewport_size().height) * 0.6).max(100.);
                    match drag.area {
                        ResizeArea::Explorer => {
                            editor.settings.explorer_height =
                                (drag.size + f32::from(delta.y)).clamp(88., max_height)
                        }
                        ResizeArea::Dock(Zone::Left) => {
                            editor.settings.left_width =
                                (drag.size + f32::from(delta.x)).clamp(160., max_width)
                        }
                        ResizeArea::Dock(Zone::Right) => {
                            editor.settings.right_width =
                                (drag.size - f32::from(delta.x)).clamp(220., max_width)
                        }
                        ResizeArea::Dock(Zone::Bottom) => {
                            editor.settings.bottom_height =
                                (drag.size - f32::from(delta.y)).clamp(100., max_height)
                        }
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|editor, _, _, _| {
                    let result = editor.save_settings();
                    editor.report(result);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|editor, _, _, _| {
                    let result = editor.save_settings();
                    editor.report(result);
                }),
            )
    }
}

pub(super) struct FloatingPane {
    editor: gpui::WeakEntity<Editor>,
    focus: gpui::FocusHandle,
    pane: Pane,
    _changes: gpui::Subscription,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Placement {
    bounds: gpui::Bounds<Pixels>,
    maximized: bool,
}

impl Render for FloatingPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.pane;
        let (content, status) = self
            .editor
            .update(cx, |editor, cx| {
                let status = (pane == Pane::Trace
                    && editor.session
                        .job
                        .as_ref()
                        .is_some_and(|job| job.is_debug_session()))
                .then(|| editor.debug_status(cx));
                (Some(editor.pane(pane, cx)), status)
            })
            .unwrap_or_default();
        let body = div().min_h_0().flex_1().overflow_hidden();
        div()
            .track_focus(&self.focus)
            .key_context("FloatingPane")
            .on_action(cx.listener(|view, _: &super::Save, _, cx| {
                let _ = view.editor.update(cx, |editor, cx| {
                    editor.save_current();
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|view, _: &super::Run, _, cx| {
                let _ = view.editor.update(cx, |editor, cx| {
                    editor.execute(false, cx);
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|view, _: &super::DebugRun, _, cx| {
                let _ = view.editor.update(cx, |editor, cx| {
                    editor.execute_debug(cx);
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|view, _: &super::DebugStepInto, _, cx| {
                let _ = view.editor.update(cx, |editor, cx| {
                    editor.send_debug_command(crate::project::DebugCommand::StepInto);
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|view, _: &super::DebugStepOver, _, cx| {
                let _ = view.editor.update(cx, |editor, cx| {
                    editor.send_debug_command(crate::project::DebugCommand::StepOver);
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|view, _: &super::DebugStepOut, _, cx| {
                let _ = view.editor.update(cx, |editor, cx| {
                    editor.send_debug_command(crate::project::DebugCommand::StepOut);
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|view, _: &super::DebugPause, _, cx| {
                let _ = view.editor.update(cx, |editor, cx| {
                    editor.send_debug_command(crate::project::DebugCommand::Pause);
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|view, _: &super::DebugStop, _, cx| {
                let _ = view.editor.update(cx, |editor, cx| {
                    editor.stop_debug_session();
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|view, _: &super::ToggleBreakpoint, _, cx| {
                let _ = view.editor.update(cx, |editor, cx| {
                    editor.toggle_current_breakpoint();
                    cx.notify();
                });
            }))
            .on_action(
                cx.listener(|view, _: &super::ClearProjectBreakpoints, _, cx| {
                    let _ = view.editor.update(cx, |editor, cx| {
                        editor.remove_project_breakpoints();
                        cx.notify();
                    });
                }),
            )
            .on_action(cx.listener(|view, _: &super::NextDiagnostic, _, cx| {
                let _ = view.editor.update(cx, |editor, cx| {
                    let result = editor.next_problem();
                    editor.report(result);
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|view, _: &super::Check, _, cx| {
                let _ = view.editor.update(cx, |editor, cx| {
                    editor.execute(true, cx);
                    cx.notify();
                });
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(g::STRIP))
            .text_color(rgb(g::TEXT))
            .text_size(px(13.))
            .font_family("Segoe UI")
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .bg(rgb(g::HOVER))
                    .child(
                        div()
                            .id("dock-back")
                            .px_3()
                            .py_1()
                            .cursor_pointer()
                            .bg(rgb(g::HOVER))
                            .child("Dock in editor")
                            .on_click(cx.listener(move |view, _, window, cx| {
                                let _ = view.editor.update(cx, |e, cx| {
                                    e.floating.remove(&pane);
                                    cx.notify();
                                });
                                window.remove_window();
                            })),
                    )
                    .children(status),
            )
            .child(body.children(content))
    }
}

impl Editor {
    pub(super) fn restore_detached(&mut self, cx: &mut Context<Self>) {
        if self.welcome_active() || !std::mem::take(&mut self.restore_panes) {
            return;
        }
        for pane in self.settings.detached.keys().copied().collect::<Vec<_>>() {
            self.detach_pane(pane, cx);
        }
    }

    pub(super) fn close_detached(&mut self, cx: &mut Context<Self>) {
        self.opening_panes.clear();
        if self.restore_panes {
            return;
        }
        self.settings.detached.clear();
        for (pane, handle) in std::mem::take(&mut self.floating) {
            if let Ok(placement) = handle.update(cx, |_, window, _| {
                let state = window.window_bounds();
                let placement = Placement {
                    bounds: state.get_bounds(),
                    maximized: matches!(state, gpui::WindowBounds::Maximized(_)),
                };
                window.remove_window();
                placement
            }) {
                self.settings.detached.insert(pane, placement);
            }
        }
        let result = self.save_settings();
        self.report(result);
    }

    fn detach_pane(&mut self, pane: Pane, cx: &mut Context<Self>) {
        if self.floating.contains_key(&pane) || !self.opening_panes.insert(pane) {
            return;
        }
        let editor = cx.entity();
        cx.defer(move |cx| {
            if !editor.read(cx).opening_panes.contains(&pane) {
                return;
            }
            let owner = editor.clone();
            let saved = editor.read(cx).settings.detached.get(&pane).filter(|p| {
                p.bounds.size.width >= px(100.)
                    && p.bounds.size.height >= px(100.)
                    && cx
                        .displays()
                        .iter()
                        .any(|d| d.bounds().contains(&p.bounds.center()))
            });
            let bounds = saved.map_or_else(
                || gpui::WindowBounds::centered(None, gpui::size(px(650.), px(410.)), cx),
                |p| {
                    if p.maximized {
                        gpui::WindowBounds::Maximized(p.bounds)
                    } else {
                        gpui::WindowBounds::Windowed(p.bounds)
                    }
                },
            );
            let visible =
                !cfg!(test) || std::env::var_os("RUST_BLUEPRINT_TEST_SHOW_PANES").is_some();
            let handle = cx.open_window(
                gpui::WindowOptions {
                    window_bounds: Some(bounds),
                    show: visible,
                    focus: visible,
                    titlebar: Some(gpui::TitlebarOptions {
                        title: Some(format!("Rust Blueprint · {}", pane.label()).into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |window, cx| {
                    let weak = editor.downgrade();
                    window.on_window_should_close(cx, move |_, cx| {
                        let _ = weak.update(cx, |editor, cx| {
                            editor.opening_panes.remove(&pane);
                            editor.floating.remove(&pane);
                            cx.notify();
                        });
                        true
                    });
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    cx.new(|cx| FloatingPane {
                        pane,
                        focus,
                        editor: editor.downgrade(),
                        _changes: cx.observe(&editor, |_, _, cx| cx.notify()),
                    })
                },
            );
            cx.spawn(async move |cx| {
                let handle = handle.await;
                cx.update(|cx| {
                    owner.update(cx, |editor, cx| {
                        let wanted = editor.opening_panes.remove(&pane);
                        match handle {
                            Ok(handle) if wanted => {
                                editor.floating.insert(pane, handle);
                            }
                            Ok(handle) => {
                                let _ = handle.update(cx, |_, window, _| window.remove_window());
                            }
                            Err(err) => editor.report(Err(err)),
                        }
                        cx.notify();
                    })
                });
            })
            .detach();
        });
    }
}
