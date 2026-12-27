use crate::gpui_editor::graphite as theme;
use super::*;
use crate::gpui_editor::{scroll::ScrollArea, shortcuts};
use crate::graph::CameraBookmark;

#[derive(Default)]
pub(super) struct Navigation {
    pub open: bool,
    back: Vec<CameraBookmark>,
    forward: Vec<CameraBookmark>,
}

fn remember(stack: &mut Vec<CameraBookmark>, camera: CameraBookmark) {
    if stack.last() != Some(&camera) {
        if stack.len() >= 100 {
            stack.remove(0);
        }
        stack.push(camera);
    }
}

impl Editor {
    fn capture_view(&self) -> CameraBookmark {
        let node = self.selected.filter(|id| self.session.graph().nodes.contains_key(id));
        let frame = self.selected_frame().map(|i| &self.session.graph().frames[i]);
        let target = node
            .map(|id| {
                let n = &self.session.graph().nodes[&id];
                (n.position, node_size(n))
            })
            .or_else(|| frame.map(|f| (f.position, f.size)));
        let mut parents: Vec<_> = self.session.graph()
            .frames
            .iter()
            .filter(|f| {
                target.is_some_and(|(p, s)| f.contains(p, s))
                    && Some(f.key) != frame.map(|item| item.key)
            })
            .collect();
        parents.sort_by(|a, b| (a.size[0] * a.size[1]).total_cmp(&(b.size[0] * b.size[1])));
        let title = frame
            .map(|f| f.title.clone())
            .or_else(|| node.map(|id| self.session.graph().nodes[&id].display_name().to_string()))
            .unwrap_or_else(|| "Canvas".into());
        CameraBookmark {
            title,
            pan: self.pan,
            zoom: self.zoom,
            node,
            frame: frame.map(|f| f.key),
            anchor: target.map(|(p, _)| p),
            parents: parents.into_iter().map(|f| f.key).collect(),
        }
    }

    pub(in crate::gpui_editor) fn remember_view(&mut self) {
        let view = self.capture_view();
        remember(&mut self.canvas_state.navigation.back, view);
        self.canvas_state.navigation.forward.clear();
    }
    pub(in crate::gpui_editor) fn add_bookmark(&mut self) {
        let view = self.capture_view();
        if self.session.graph().bookmarks.contains(&view) {
            self.status = "View already bookmarked".into();
            return;
        }
        self.session.add_bookmark(view);
        self.record_change("Add camera bookmark", vec![]);
        if self.session.graph().bookmarks.contains(&self.capture_view()) {
            self.status = format!("View saved · {} to open bookmarks", shortcuts::BOOKMARKS);
        }
    }

    pub(in crate::gpui_editor) fn toggle_bookmarks(&mut self) {
        self.canvas_state.navigation.open = !self.canvas_state.navigation.open;
    }

    pub(super) fn jump_bookmark(&mut self, index: usize) {
        if let Some(view) = self.session.graph().bookmarks.get(index).cloned() {
            self.remember_view();
            self.restore_view(view);
        }
    }
    pub(in crate::gpui_editor) fn travel(&mut self, forward: bool) {
        let current = self.capture_view();
        let nav = &mut self.canvas_state.navigation;
        let (from, to) = if forward {
            (&mut nav.forward, &mut nav.back)
        } else {
            (&mut nav.back, &mut nav.forward)
        };
        while let Some(next) = from.pop() {
            if next != current {
                remember(to, current);
                self.restore_view(next);
                break;
            }
        }
    }
    fn restore_view(&mut self, view: CameraBookmark) {
        self.clear_comments();
        self.canvas_state.navigation.open = false;
        self.canvas_state.selection.clear();
        self.selected = view.node.filter(|id| self.session.graph().nodes.contains_key(id));
        let mut position = self.selected.map(|id| self.session.graph().nodes[&id].position);
        if let Some(key) = view.frame
            && let Some(i) = self.session.graph().frames.iter().position(|f| f.key == key)
        {
            self.select_frame(i);
            position = Some(self.session.graph().frames[i].position);
        }
        self.pan = view.pan;
        self.zoom = view.zoom;
        if let Some(original) = view.anchor {
            if let Some(at) = position {
                for axis in 0..2 {
                    self.pan[axis] += (original[axis] - at[axis]) * self.zoom;
                }
            } else if let Some(index) = view
                .parents
                .iter()
                .find_map(|key| self.session.graph().frames.iter().position(|f| f.key == *key))
            {
                self.select_frame(index);
                self.frame_selection();
                self.status = format!("Target removed · {}", self.session.graph().frames[index].title);
            } else {
                self.fit();
                self.status = "Target removed · showing the function".into();
            }
        }
    }
    pub(super) fn bookmark_panel(&self, cx: &mut Context<Self>) -> gpui::Div {
        if !self.canvas_state.navigation.open {
            return div();
        }
        let mut list = div()
            .flex()
            .flex_col()
            .max_h(px((self.bounds[1] - 100.).max(40.)));
        for (i, mark) in self.session.graph().bookmarks.iter().enumerate() {
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id(("visit-bookmark", i))
                            .flex_1()
                            .truncate()
                            .p_1()
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(theme::EDGE)))
                            .child(format!(
                                "{}. {} · {:.0}%",
                                i + 1,
                                mark.title,
                                mark.zoom * 100.
                            ))
                            .on_click(cx.listener(move |e, _, _, cx| {
                                e.jump_bookmark(i);
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id(("remove-bookmark", i))
                            .px_2()
                            .cursor_pointer()
                            .child("×")
                            .on_click(cx.listener(move |e, _, _, cx| {
                                if i < e.session.graph().bookmarks.len() {
                                    e.session.remove_bookmark(i);
                                    e.record_change("Remove bookmark", vec![]);
                                    cx.notify();
                                }
                            })),
                    ),
            );
        }
        div()
            .absolute()
            .top_2()
            .right_2()
            .w(px(300_f32.min(self.bounds[0])))
            .occlude()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .bg(rgb(theme::CARD))
            .text_color(rgb(theme::TEXT))
            .rounded(gpui::px(theme::PANEL_RADIUS))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(format!(
                "Bookmarks · {} / {}",
                shortcuts::BACK,
                shortcuts::FORWARD
            ))
            .child(
                div()
                    .id("bookmark-this-view")
                    .p_1()
                    .cursor_pointer()
                    .bg(rgb(theme::ACCENT_BG))
                    .child(format!("+ Save current view · {}", shortcuts::MARK))
                    .on_click(cx.listener(|e, _, _, cx| {
                        e.add_bookmark();
                        cx.notify();
                    })),
            )
            .child(ScrollArea::new("bookmarks", list).axis(gpui::Axis::Vertical))
    }
}
