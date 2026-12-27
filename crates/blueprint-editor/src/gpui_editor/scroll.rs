//! Shared scrolling surface for panes, popups, tab strips and virtual lists.
//! The viewport and its scrollbar gutters occupy disjoint parts of the frame.
use crate::gpui_editor::graphite as theme;
use gpui::{
    Along, App, Axis, Bounds, CursorStyle, Div, ElementId, HitboxBehavior, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, ScrollEvent, ScrollHandle,
    StyleRefinement, UniformList, UniformListScrollHandle, Window, canvas, div, fill, prelude::*,
    px, rgb,
};
use std::{cell::Cell, rc::Rc};
mod gestures;
use gestures::{Gesture, GestureState};

enum Viewport {
    Content(Div, Option<ScrollHandle>),
    List(Box<UniformList>, Option<UniformListScrollHandle>),
}

#[derive(IntoElement)]
pub(super) struct ScrollArea {
    id: ElementId,
    frame: Div,
    viewport: Viewport,
    axis: Option<Axis>,
}

impl ScrollArea {
    pub(super) fn new(id: impl Into<ElementId>, viewport: Div) -> Self {
        Self {
            id: id.into(),
            frame: div(),
            viewport: Viewport::Content(viewport, None),
            axis: None,
        }
    }
    pub(super) fn track(mut self, handle: &ScrollHandle) -> Self {
        if let Viewport::Content(_, track) = &mut self.viewport {
            *track = Some(handle.clone());
        }
        self
    }
    pub(super) fn list(
        id: impl Into<ElementId>,
        list: UniformList,
        track: Option<UniformListScrollHandle>,
    ) -> Self {
        Self {
            id: id.into(),
            frame: div(),
            viewport: Viewport::List(Box::new(list), track),
            axis: None,
        }
    }
    pub(super) fn axis(mut self, axis: Axis) -> Self {
        self.axis = Some(axis);
        self
    }
}

impl Styled for ScrollArea {
    fn style(&mut self) -> &mut StyleRefinement {
        self.frame.style()
    }
}

struct State {
    handle: UniformListScrollHandle,
    cursor: super::cursor::GestureCursor,
    gutters: Rc<Cell<Gutters>>,
    drag: Rc<Cell<Option<(Axis, Pixels)>>>,
    gesture: GestureState,
}

const GUTTER: Pixels = px(9.);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Gutters {
    right: bool,
    bottom: bool,
}

impl Gutters {
    fn required(self, scroll: &ScrollHandle, axis: Option<Axis>) -> Self {
        let max = scroll.max_offset();
        let right = axis != Some(Axis::Horizontal) && max.y >= px(1.);
        let bottom = axis != Some(Axis::Vertical) && max.x >= px(1.);
        // At an exact fit the two gutters can otherwise keep each other alive.
        if self.right && self.bottom && max.x <= GUTTER && max.y <= GUTTER {
            return Self::default();
        }
        Self { right, bottom }
    }
}

impl RenderOnce for ScrollArea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.with_id(self.id.clone(), |w| {
            w.use_keyed_state("scroll-area", cx, |w, cx| State {
                handle: UniformListScrollHandle::new(),
                cursor: Default::default(),
                gutters: Default::default(),
                drag: Default::default(),
                gesture: GestureState::new(w, cx),
            })
        });
        let state = state.read(cx);
        let (view, handle) = match self.viewport {
            Viewport::Content(body, track) => {
                let handle = track.unwrap_or_else(|| state.handle.0.borrow().base_handle.clone());
                let body = body.id("viewport").track_scroll(&handle);
                let body = match self.axis {
                    Some(Axis::Vertical) => body.overflow_y_scroll(),
                    Some(Axis::Horizontal) => body.overflow_x_scroll(),
                    None => body.overflow_scroll(),
                };
                (body.into_any_element(), handle)
            }
            Viewport::List(list, track) => {
                let tracked = track.unwrap_or_else(|| state.handle.clone());
                let handle = tracked.0.borrow().base_handle.clone();
                (list.track_scroll(&tracked).into_any_element(), handle)
            }
        };
        let measured = handle.clone();
        let drag = state.drag.clone();
        let gesture = state.gesture.mode.clone();
        let axis = self.axis;
        let cursor = state.cursor.clone();
        let gutters = state.gutters.clone();
        let applied = gutters.get();
        let overlay = canvas(
            move |frame, w, _| {
                let needed = applied.required(&measured, axis);
                if gutters.replace(needed) != needed {
                    w.request_animation_frame();
                }
                let mut bars = Vec::with_capacity(2);
                for (axis, reserved) in [
                    (Axis::Vertical, applied.right),
                    (Axis::Horizontal, applied.bottom),
                ] {
                    if reserved && let Some(bar) = Bar::measure(axis, &measured, frame) {
                        let hit =
                            w.insert_hitbox(bar.track, HitboxBehavior::BlockMouseExceptScroll);
                        let thumb_hit = w.insert_hitbox(bar.thumb, HitboxBehavior::Normal);
                        bars.push((bar, hit, thumb_hit));
                    }
                }
                let surface = (!bars.is_empty())
                    .then(|| w.insert_hitbox(measured.bounds(), HitboxBehavior::Normal));
                (bars, surface)
            },
            move |_, (bars, surface), w, _| {
                let Some(surface) = surface else {
                    drag.set(None);
                    gesture.set(Gesture::Idle);
                    cursor.paint(None, w);
                    return;
                };
                gestures::listen(&gesture, &handle, axis, surface, w);
                if drag
                    .get()
                    .is_some_and(|(axis, _)| !bars.iter().any(|(bar, _, _)| bar.axis == axis))
                {
                    drag.set(None);
                }
                let active_cursor = if let Some((axis, _)) = drag.get() {
                    Some(axis_cursor(axis))
                } else if matches!(
                    gesture.get(),
                    Gesture::Auto { .. } | Gesture::Grab { moved: true, .. }
                ) {
                    Some(match bars.as_slice() {
                        [(bar, _, _)] => axis_cursor(bar.axis),
                        _ => CursorStyle::Crosshair,
                    })
                } else {
                    None
                };
                cursor.paint(active_cursor, w);
                for (bar, hit, thumb_hit) in bars {
                    w.paint_quad(fill(bar.track, rgb(theme::STRIP)));
                    let active = drag.get().is_some_and(|(axis, _)| axis == bar.axis);
                    w.set_cursor_style(CursorStyle::Arrow, &hit);
                    w.set_cursor_style(CursorStyle::PointingHand, &thumb_hit);
                    let color = if active || hit.is_hovered(w) {
                        theme::QUIET
                    } else {
                        theme::SCROLL_THUMB
                    };
                    let mut thumb = fill(bar.thumb.inset(px(1.5)), rgb(color));
                    thumb.corner_radii = px(3.).into();
                    w.paint_quad(thumb);
                    let wheel_hit = hit.clone();
                    let wheel_scroll = handle.clone();
                    w.on_mouse_event(move |ev: &ScrollEvent, phase, w, cx| {
                        if phase.bubble() && wheel_hit.should_handle_scroll(w) {
                            let delta = ev.delta.pixel_delta(w.line_height());
                            let amount = if bar.axis == Axis::Horizontal && delta.x == px(0.) {
                                delta.y
                            } else {
                                delta.along(bar.axis)
                            };
                            let next = wheel_scroll.offset().apply_along(bar.axis, |v| v + amount);
                            if gestures::move_to(&wheel_scroll, Some(bar.axis), next) {
                                w.refresh();
                                cx.stop_propagation();
                            }
                        }
                    });
                    let grab = drag.clone();
                    let scroll = handle.clone();
                    w.on_mouse_event(move |ev: &MouseDownEvent, phase, w, cx| {
                        if phase.bubble() && ev.button == MouseButton::Left && hit.is_hovered(w) {
                            let pos = ev.position.along(bar.axis);
                            let inside = bar.thumb.contains(&ev.position);
                            let offset = if inside {
                                pos - bar.thumb.origin.along(bar.axis)
                            } else {
                                bar.thumb.size.along(bar.axis) * 0.5
                            };
                            grab.set(Some((bar.axis, offset)));
                            bar.scroll(&scroll, pos - offset);
                            w.prevent_default();
                            w.refresh();
                            cx.stop_propagation();
                        }
                    });
                    let grab = drag.clone();
                    let scroll = handle.clone();
                    w.on_mouse_event(move |ev: &MouseMoveEvent, phase, w, cx| {
                        if phase.capture()
                            && let Some((axis, offset)) = grab.get()
                            && axis == bar.axis
                        {
                            if ev.pressed_button == Some(MouseButton::Left) {
                                bar.scroll(&scroll, ev.position.along(axis) - offset);
                                cx.stop_propagation();
                            } else {
                                grab.set(None);
                            }
                            w.refresh();
                        }
                    });
                }
                let grab = drag.clone();
                w.on_mouse_event(move |ev: &MouseUpEvent, phase, w, cx| {
                    if phase.capture() && ev.button == MouseButton::Left && grab.take().is_some() {
                        w.refresh();
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .inset_0();
        self.frame
            .id(self.id)
            .when(applied.right, |frame| frame.pr(GUTTER))
            .when(applied.bottom, |frame| frame.pb(GUTTER))
            .child(view)
            .child(overlay)
    }
}

fn axis_cursor(axis: Axis) -> CursorStyle {
    match axis {
        Axis::Vertical => CursorStyle::ResizeUpDown,
        Axis::Horizontal => CursorStyle::ResizeLeftRight,
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use anyhow::Result;
    use gpui::{AnyWindowHandle, AppContext, Context, Render, WindowOptions};

    struct Sample {
        handle: ScrollHandle,
        content: f32,
    }

    impl Render for Sample {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            ScrollArea::new(
                "sample",
                div().size_full().child(div().size(px(self.content))),
            )
            .size(px(100.))
            .track(&self.handle)
        }
    }

    #[test]
    #[ignore = "uses the native Windows GPUI renderer"]
    fn overflow_reacts_to_layout_and_drag_reaches_both_edges() -> Result<()> {
        let handle = ScrollHandle::new();
        let handle_for_window = handle.clone();
        super::super::run_window_test(
            move |cx| {
                cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    move |_, cx| {
                        cx.new(|_| Sample {
                            handle: handle_for_window.clone(),
                            content: 40.,
                        })
                    },
                )
            },
            move |cx, view| {
                let window = AnyWindowHandle::from(view);
                for extent in [40., 450., 100.] {
                    view.update(cx, |sample, _, cx| {
                        sample.content = extent;
                        cx.notify();
                    })?;
                    for _ in 0..3 {
                        window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                    }
                    if extent > 100. {
                        let origin = gpui::point(px(80.), px(70.));
                        let mode = Cell::new(Gesture::Grab {
                            origin,
                            offset: handle.offset(),
                            moved: false,
                        });
                        for (dx, expected, grabbed) in
                            [(-2., 0., false), (-30., -30., true), (0., 0., true)]
                        {
                            assert_eq!(
                                gestures::grab_to(
                                    &mode,
                                    &handle,
                                    None,
                                    origin + gpui::point(px(dx), px(0.))
                                ),
                                grabbed
                            );
                            assert_eq!(handle.offset(), gpui::point(px(expected), px(0.)));
                        }
                    }
                    for axis in [Axis::Vertical, Axis::Horizontal] {
                        let frame =
                            Bounds::new(handle.bounds().origin, gpui::size(px(100.), px(100.)));
                        let bar = Bar::measure(axis, &handle, frame);
                        assert_eq!(bar.is_some(), extent > 100.);
                        assert_eq!(
                            handle.bounds().size.along(axis),
                            if extent > 100. { px(91.) } else { px(100.) }
                        );
                        if let Some(bar) = bar {
                            let across = axis.invert();
                            assert_eq!(
                                bar.track.origin.along(across),
                                handle.bounds().origin.along(across)
                                    + handle.bounds().size.along(across)
                            );
                            assert_eq!(bar.track.size.along(across), GUTTER);
                            bar.scroll(&handle, px(200.));
                            assert_eq!(handle.offset().along(axis), px(-359.));
                            bar.scroll(&handle, px(-50.));
                            assert_eq!(handle.offset().along(axis), px(0.));
                        }
                    }
                }
                Ok(())
            },
        )
    }
}

#[derive(Clone, Copy)]
struct Bar {
    axis: Axis,
    track: Bounds<Pixels>,
    thumb: Bounds<Pixels>,
    max: Pixels,
}

impl Bar {
    fn measure(axis: Axis, scroll: &ScrollHandle, frame: Bounds<Pixels>) -> Option<Self> {
        let bounds = scroll.bounds();
        let max = scroll.max_offset().along(axis);
        let visible = bounds.size.along(axis);
        let across = axis.invert();
        let edge = bounds.origin.along(across) + bounds.size.along(across);
        let width = GUTTER.min(frame.origin.along(across) + frame.size.along(across) - edge);
        let length = visible;
        if max < px(1.) || length <= px(2.) || width <= px(3.) {
            return None;
        }
        let track = Bounds {
            origin: bounds.origin.apply_along(across, |_| edge),
            size: bounds
                .size
                .apply_along(axis, |_| length)
                .apply_along(across, |_| width),
        };
        let thumb_length = (length * (visible / (visible + max)))
            .max(px(24.))
            .min(length - px(1.));
        let fraction = (-scroll.offset().along(axis) / max).clamp(0., 1.);
        let thumb = Bounds {
            origin: track
                .origin
                .apply_along(axis, |v| v + (length - thumb_length) * fraction),
            size: track.size.apply_along(axis, |_| thumb_length),
        };
        Some(Self {
            axis,
            track,
            thumb,
            max,
        })
    }
    fn scroll(self, handle: &ScrollHandle, leading: Pixels) {
        let travel = self.track.size.along(self.axis) - self.thumb.size.along(self.axis);
        let fraction = ((leading - self.track.origin.along(self.axis)) / travel).clamp(0., 1.);
        handle.set_offset(
            handle
                .offset()
                .apply_along(self.axis, |_| -self.max * fraction),
        );
    }
}
