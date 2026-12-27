use super::*;
#[path = "comment_ui.rs"]
mod ui;
#[cfg(test)]
#[path = "comment_resize_tests.rs"]
mod resize_tests;
use crate::gpui_editor::{input::TextInput, shortcuts};
use crate::graph::{CommentFrame, Graph};
use gpui::{Entity, Focusable, Window};
use std::collections::BTreeSet;

const COLORS: [u32; 6] = [0x365c81, 0x347266, 0x846025, 0x714f87, 0x904a55, 0x495364];

#[derive(Default)]
pub(super) struct Comments {
    pub selected: Option<usize>,
    pub drag: Option<Move>,
    pub edit: Option<Draft>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ResizeHandle {
    TopLeft,
    Top,
    TopRight,
    Left,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl ResizeHandle {
    fn sides(self) -> [i8; 2] {
        match self {
            Self::TopLeft => [-1, -1],
            Self::Top => [0, -1],
            Self::TopRight => [1, -1],
            Self::Left => [-1, 0],
            Self::Right => [1, 0],
            Self::BottomLeft => [-1, 1],
            Self::Bottom => [0, 1],
            Self::BottomRight => [1, 1],
        }
    }

    fn cursor(self) -> CursorStyle {
        match self {
            Self::TopLeft | Self::BottomRight => CursorStyle::ResizeUpLeftDownRight,
            Self::TopRight | Self::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
            Self::Left | Self::Right => CursorStyle::ResizeLeftRight,
            Self::Top | Self::Bottom => CursorStyle::ResizeUpDown,
        }
    }

    fn resize(
        self,
        mut position: [f32; 2],
        mut size: [f32; 2],
        shift: [f32; 2],
    ) -> ([f32; 2], [f32; 2]) {
        for (axis, side) in self.sides().into_iter().enumerate() {
            // A click or movement along the other axis must not adjust an
            // old frame that was saved below today's drag minimum.
            if side == 0 || shift[axis] == 0. {
                continue;
            }
            let previous = size[axis];
            size[axis] = (previous + shift[axis] * f32::from(side))
                .max([160., 96.][axis]);
            if side < 0 {
                position[axis] += previous - size[axis];
            }
        }
        (position, size)
    }
}

pub(super) struct Move {
    index: usize,
    start: [f32; 2],
    resize: Option<ResizeHandle>,
    position: [f32; 2],
    size: [f32; 2],
    frames: Vec<(usize, [f32; 2])>,
    nodes: Vec<(NodeId, [f32; 2])>,
    bends: Vec<(usize, usize, [f32; 2])>,
}
impl Move {
    pub(in crate::gpui_editor::canvas) fn cursor(&self) -> Option<CursorStyle> {
        self.resize.map(ResizeHandle::cursor)
    }
}

pub(super) struct Draft {
    target: Target,
    title: Entity<TextInput>,
    pub(super) note: Entity<TextInput>,
    color: u32,
    move_contents: bool,
}
#[derive(Clone, Copy)]
enum Target {
    Frame(usize),
    Node(NodeId),
}

pub(in crate::gpui_editor) fn enclosed(
    graph: &Graph,
    index: usize,
) -> (BTreeSet<NodeId>, Vec<usize>) {
    let Some(frame) = graph.frames.get(index) else {
        return Default::default();
    };
    let nodes = graph
        .nodes
        .iter()
        .filter_map(|(&id, n)| frame.contains(n.position, node_size(n)).then_some(id))
        .collect();
    let frames = graph
        .frames
        .iter()
        .enumerate()
        .filter_map(|(i, f)| {
            (i == index || (frame.contains(f.position, f.size) && f.size != frame.size))
                .then_some(i)
        })
        .collect();
    (nodes, frames)
}

impl Editor {
    pub(in crate::gpui_editor) fn clear_comments(&mut self) {
        self.canvas_state.comments = Comments::default();
    }
    pub(in crate::gpui_editor) fn selected_frame(&self) -> Option<usize> {
        if self.selected.is_some() || !self.canvas_state.selection.is_empty() {
            return None;
        }
        self.canvas_state
            .comments
            .selected
            .filter(|&i| self.session.graph.frames.get(i).is_some())
    }
    pub(in crate::gpui_editor) fn select_frame(&mut self, index: usize) {
        self.clear_route_point();
        self.selected = None;
        self.canvas_state.selection.clear();
        self.canvas_state.comments.selected = Some(index);
    }

    pub(in crate::gpui_editor) fn create_frame(&mut self, at: [f32; 2]) {
        let mut min = [f32::INFINITY; 2];
        let mut max = [f32::NEG_INFINITY; 2];
        let mut include = |p: [f32; 2], size: [f32; 2]| {
            for i in 0..2 {
                min[i] = min[i].min(p[i]);
                max[i] = max[i].max(p[i] + size[i]);
            }
        };
        for id in self
            .canvas_state
            .selection
            .iter()
            .copied()
            .chain(self.selected)
        {
            if let Some(n) = self.session.graph.nodes.get(&id) {
                include(n.position, node_size(n));
                if self.session.graph.notes.contains_key(&id) {
                    include([n.position[0], n.position[1] - 32.], [0., 0.]);
                }
            }
        }
        if let Some(i) = self.selected_frame() {
            let f = &self.session.graph.frames[i];
            include(f.position, f.size);
        }
        let (position, size) = if min[0].is_finite() {
            (
                [min[0] - 28., min[1] - 72.],
                [
                    (max[0] - min[0] + 56.).max(160.),
                    (max[1] - min[1] + 100.).max(96.),
                ],
            )
        } else {
            (at, [360., 200.])
        };
        let index = self.session.graph.frames.len();
        self.session.graph.frames.push(CommentFrame {
            key: self.session.graph.available_frame_keys().next().unwrap_or_default(),
            title: format!("Comment {}", index + 1),
            note: String::new(),
            color: COLORS[index % COLORS.len()],
            position,
            size,
            move_contents: true,
        });
        self.record_change("Create comment", vec![]);
        if self.session.graph.frames.len() <= index {
            return;
        }
        self.select_frame(index);
        self.status = format!(
            "Double-click the title to edit · {} to wrap · Del removes the frame",
            shortcuts::COMMENT
        );
    }

    pub(super) fn begin_comment(
        &mut self,
        index: usize,
        start: [f32; 2],
        resize: Option<ResizeHandle>,
    ) {
        self.cancel_canvas_gesture();
        let Some(f) = self.session.graph.frames.get(index) else {
            return;
        };
        let (ids, indices) = if resize.is_none() && f.move_contents {
            enclosed(&self.session.graph, index)
        } else {
            (BTreeSet::new(), vec![index])
        };
        let nodes = ids
            .iter()
            .map(|id| (*id, self.session.graph.nodes[id].position))
            .collect();
        let frames = indices
            .into_iter()
            .map(|i| (i, self.session.graph.frames[i].position))
            .collect();
        let mut bends = Vec::new();
        for (i, route) in self.session.graph.routes.iter().enumerate() {
            if ids.contains(&route.link.from.node) && ids.contains(&route.link.to.node) {
                for (j, &p) in route.points.iter().enumerate() {
                    if f.contains(p, [0., 0.]) {
                        bends.push((i, j, p));
                    }
                }
            }
        }
        self.canvas_state.comments.drag = Some(Move {
            index,
            start,
            resize,
            position: f.position,
            size: f.size,
            frames,
            nodes,
            bends,
        });
        self.select_frame(index);
    }

    pub(super) fn move_comment(&mut self, at: [f32; 2]) {
        let Some(d) = &self.canvas_state.comments.drag else {
            return;
        };
        let shift = [at[0] - d.start[0], at[1] - d.start[1]];
        let moved = |p: [f32; 2]| [p[0] + shift[0], p[1] + shift[1]];
        if let Some(handle) = d.resize {
            let (position, size) = handle.resize(d.position, d.size, shift);
            if let Some(frame) = self.session.graph.frames.get_mut(d.index) {
                frame.position = position;
                frame.size = size;
            }
            return;
        }
        for &(i, p) in &d.frames {
            self.session.graph.frames[i].position = moved(p);
        }
        for &(id, p) in &d.nodes {
            if let Some(n) = self.session.graph.nodes.get_mut(&id) {
                n.position = moved(p);
            }
        }
        for &(i, j, p) in &d.bends {
            self.session.graph.routes[i].points[j] = moved(p);
        }
    }

    pub(super) fn finish_comment(&mut self, cancel: bool) {
        let Some(d) = &self.canvas_state.comments.drag else {
            return;
        };
        let start = d.start;
        if cancel {
            self.move_comment(start);
        }
        self.canvas_state.comments.drag = None;
        if !cancel && self.session.graph != self.session.previous {
            self.record_change("Adjust comment", vec![]);
        }
    }

    pub(in crate::gpui_editor) fn edit_annotation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (target, title, note, color, move_contents) = if let Some(i) = self.selected_frame() {
            let f = &self.session.graph.frames[i];
            (
                Target::Frame(i),
                f.title.clone(),
                f.note.clone(),
                f.color,
                f.move_contents,
            )
        } else if let Some(id) = self.selected {
            (
                Target::Node(id),
                String::new(),
                self.session.graph.notes.get(&id).cloned().unwrap_or_default(),
                0,
                false,
            )
        } else {
            self.status = format!(
                "Select a node or comment before pressing {}",
                shortcuts::NOTE
            );
            return;
        };
        let title = cx.new(|cx| TextInput::property(title, cx));
        let note = cx.new(|cx| TextInput::property(note, cx));
        let focus = if matches!(target, Target::Frame(_)) {
            &title
        } else {
            &note
        };
        window.focus(&focus.read(cx).focus_handle(cx), cx);
        self.canvas_state.comments.edit = Some(Draft {
            target,
            title,
            note,
            color,
            move_contents,
        });
    }

    pub(super) fn apply_annotation(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.canvas_state.comments.edit.take() else {
            return;
        };
        let note = d.note.read(cx).value().trim().to_owned();
        match d.target {
            Target::Frame(i) => {
                if let Some(f) = self.session.graph.frames.get_mut(i) {
                    let title = d.title.read(cx).value().trim();
                    if !title.is_empty() {
                        f.title = title.into();
                    }
                    f.note = note;
                    f.color = d.color;
                    f.move_contents = d.move_contents;
                }
            }
            Target::Node(id) => {
                if note.is_empty() {
                    self.session.graph.notes.remove(&id);
                } else if self.session.graph.nodes.contains_key(&id) {
                    self.session.graph.notes.insert(id, note);
                }
            }
        }
        self.record_change("Edit annotation", vec![]);
    }
}
