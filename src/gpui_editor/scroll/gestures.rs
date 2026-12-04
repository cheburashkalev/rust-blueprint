use super::State;
use gpui::{
    Axis, Bounds, Context, Hitbox, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, ScrollHandle, Subscription, Window, fill, point, px, rgb, size,
};
use std::{cell::Cell, rc::Rc, time::Instant};

#[derive(Clone, Copy, Default)]
pub(super) enum Gesture {
    #[default]
    Idle,
    Grab {
        origin: Point<Pixels>,
        offset: Point<Pixels>,
        moved: bool,
    },
    Auto {
        origin: Point<Pixels>,
        last: Instant,
        moved: bool,
    },
}

pub(super) struct GestureState {
    pub mode: Rc<Cell<Gesture>>,
    _escape: Subscription,
    _activation: Subscription,
}

impl GestureState {
    pub(super) fn new(window: &mut Window, cx: &mut Context<State>) -> Self {
        let mode = Rc::new(Cell::new(Gesture::Idle));
        let key_mode = mode.clone();
        let owner = window.window_handle();
        let escape = cx.intercept_keystrokes(move |event, w, cx| {
            if w.window_handle() == owner
                && event.keystroke.key == "escape"
                && matches!(key_mode.get(), Gesture::Auto { .. })
            {
                key_mode.set(Gesture::Idle);
                w.refresh();
                cx.stop_propagation();
            }
        });
        let activation = cx.observe_window_activation(window, |state, w, _| {
            if !w.is_window_active() {
                state.gesture.mode.set(Gesture::Idle);
                state.drag.set(None);
                w.refresh();
            }
        });
        Self {
            mode,
            _escape: escape,
            _activation: activation,
        }
    }
}

pub(super) fn move_to(handle: &ScrollHandle, axis: Option<Axis>, next: Point<Pixels>) -> bool {
    let old = handle.offset();
    let max = handle.max_offset();
    let mut offset = old;
    if axis != Some(Axis::Vertical) {
        offset.x = next.x.clamp(-max.width, px(0.));
    }
    if axis != Some(Axis::Horizontal) {
        offset.y = next.y.clamp(-max.height, px(0.));
    }
    if old == offset {
        return false;
    }
    handle.set_offset(offset);
    true
}

pub(super) fn grab_to(
    mode: &Cell<Gesture>,
    handle: &ScrollHandle,
    axis: Option<Axis>,
    pos: Point<Pixels>,
) -> bool {
    let Gesture::Grab {
        origin,
        offset,
        moved,
    } = mode.get()
    else {
        return false;
    };
    let delta = pos - origin;
    if !moved && delta.magnitude() <= 4. {
        return false;
    }
    mode.set(Gesture::Grab {
        origin,
        offset,
        moved: true,
    });
    move_to(handle, axis, offset + delta);
    true
}

fn speed(distance: Pixels) -> Pixels {
    let d = f32::from(distance);
    px(d.signum() * ((d.abs() - 6.).max(0.) * 8.).min(2400.))
}

pub(super) fn listen(
    mode: &Rc<Cell<Gesture>>,
    handle: &ScrollHandle,
    axis: Option<Axis>,
    hit: Hitbox,
    w: &mut Window,
) {
    match mode.get() {
        Gesture::Auto {
            origin,
            last,
            moved,
        } => {
            let now = Instant::now();
            let elapsed = (now - last).as_secs_f32().min(0.05);
            let delta = w.mouse_position() - origin;
            let step = point(speed(delta.x) * elapsed, speed(delta.y) * elapsed);
            mode.set(Gesture::Auto {
                origin,
                last: now,
                moved,
            });
            if move_to(handle, axis, handle.offset() - step) {
                w.request_animation_frame();
            }
            let mut marker = fill(
                Bounds::centered_at(origin, size(px(17.), px(17.))),
                rgb(0x53677b),
            );
            marker.corner_radii = px(9.).into();
            w.paint_quad(marker);
            for (width, height) in [(9., 2.), (2., 9.)] {
                w.paint_quad(fill(
                    Bounds::centered_at(origin, size(px(width), px(height))),
                    rgb(0xf0f2f5),
                ));
            }
        }
        _ => {}
    }
    let press = mode.clone();
    let scroll = handle.clone();
    w.on_mouse_event(move |ev: &MouseDownEvent, phase, w, cx| {
        if phase.capture() && matches!(press.get(), Gesture::Auto { .. }) {
            press.set(Gesture::Idle);
            w.prevent_default();
            cx.stop_propagation();
            w.refresh();
        } else if phase.bubble() && hit.is_hovered(w) {
            match ev.button {
                MouseButton::Middle => {
                    press.set(Gesture::Auto {
                        origin: ev.position,
                        last: Instant::now(),
                        moved: false,
                    });
                    w.prevent_default();
                    cx.stop_propagation();
                    w.refresh();
                }
                MouseButton::Right => press.set(Gesture::Grab {
                    origin: ev.position,
                    offset: scroll.offset(),
                    moved: false,
                }),
                _ => press.set(Gesture::Idle),
            }
        }
    });
    let moving = mode.clone();
    let scroll = handle.clone();
    w.on_mouse_event(move |ev: &MouseMoveEvent, phase, w, cx| {
        if !phase.capture() {
            return;
        }
        match moving.get() {
            Gesture::Grab { .. } if ev.pressed_button == Some(MouseButton::Right) => {
                if grab_to(&moving, &scroll, axis, ev.position) {
                    w.refresh();
                    cx.stop_propagation();
                }
            }
            Gesture::Grab { .. } => moving.set(Gesture::Idle),
            Gesture::Auto {
                origin,
                last,
                moved,
            } => {
                moving.set(Gesture::Auto {
                    origin,
                    last,
                    moved: moved || (ev.position - origin).magnitude() > 6.,
                });
                w.refresh();
                cx.stop_propagation();
            }
            Gesture::Idle => {}
        }
    });
    let release = mode.clone();
    w.on_mouse_event(move |ev: &MouseUpEvent, phase, w, cx| {
        if !phase.capture() {
            return;
        }
        match (release.get(), ev.button) {
            (Gesture::Grab { moved, .. }, MouseButton::Right) => {
                release.set(Gesture::Idle);
                if moved {
                    cx.stop_propagation();
                    w.refresh();
                }
            }
            (Gesture::Auto { moved, .. }, MouseButton::Middle) => {
                if moved {
                    release.set(Gesture::Idle);
                }
                cx.stop_propagation();
                w.refresh();
            }
            _ => {}
        }
    });
}
