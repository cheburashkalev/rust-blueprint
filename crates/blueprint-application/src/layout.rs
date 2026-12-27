//! Apply canvas gestures to persistent layout data.
use crate::{graph::*, session::EditorSession};
use anyhow::Result;
use std::collections::BTreeSet;
/// A canvas-only selection, never persisted. The coordinate guards against a
/// shifted index accidentally deleting a different point after a graph edit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoutePoint {
    pub wire: Link,
    pub index: usize,
    pub position: [f32; 2],
}

impl RoutePoint {
    pub fn at(graph: &Graph, wire: Link, index: usize) -> Option<Self> {
        Some(Self {
            wire,
            index,
            position: *graph.route_points(wire).get(index)?,
        })
    }

    pub fn remove(self, graph: &mut Graph) -> bool {
        if !graph.links.contains(&self.wire) {
            return false;
        }
        let Some(route) = graph
            .routes
            .iter()
            .position(|route| route.link == self.wire)
        else {
            return false;
        };
        let points = &mut graph.routes[route].points;
        if points.get(self.index) != Some(&self.position) {
            return false;
        }
        points.remove(self.index);
        if points.is_empty() {
            graph.routes.remove(route);
        }
        true
    }
}

impl EditorSession {
    pub fn maintain_folds(&mut self, scope: Option<u64>) {
        if self.is_read_only() {
            return;
        }
        if let Some(open) = self.graph.folds.iter().find(|f| Some(f.key) == scope) {
            let members = open.members.clone();
            for fold in &mut self.graph.folds {
                if members.is_subset(&fold.members) {
                    fold.members.extend(
                        self.graph
                            .nodes
                            .keys()
                            .filter(|id| !self.previous.nodes.contains_key(id))
                            .copied(),
                    );
                }
            }
        }
        let mut seen = BTreeSet::new();
        self.graph.folds.retain_mut(|fold| {
            fold.members.retain(|id| self.graph.nodes.contains_key(id));
            !fold.members.is_empty() && seen.insert(fold.members.clone())
        });
    }
    pub fn add_fold(&mut self, fold: Fold) {
        if self.is_read_only() {
            return;
        }
        self.graph.folds.push(fold);
    }
    pub fn expand_fold(&mut self, index: usize) -> Result<Fold> {
        self.ensure_editable()?;
        anyhow::ensure!(index < self.graph.folds.len(), "Group removed");
        Ok(self.graph.folds.remove(index))
    }
    pub fn add_bookmark(&mut self, view: CameraBookmark) {
        if self.is_read_only() {
            return;
        }
        if !self.graph.bookmarks.contains(&view) {
            self.graph.bookmarks.push(view);
        }
    }
    pub fn remove_bookmark(&mut self, index: usize) {
        if self.is_read_only() {
            return;
        }
        if index < self.graph.bookmarks.len() {
            self.graph.bookmarks.remove(index);
        }
    }
    pub fn add_comment(&mut self, frame: CommentFrame) {
        if self.is_read_only() {
            return;
        }
        self.graph.frames.push(frame);
    }
    pub fn remove_comment(&mut self, index: usize) {
        if self.is_read_only() {
            return;
        }
        if index < self.graph.frames.len() {
            self.graph.frames.remove(index);
        }
    }
    pub fn resize_comment(&mut self, index: usize, position: [f32; 2], size: [f32; 2]) {
        if self.is_read_only() {
            return;
        }
        if let Some(frame) = self.graph.frames.get_mut(index) {
            frame.position = position;
            frame.size = size;
        }
    }
    pub fn edit_comment(
        &mut self,
        index: usize,
        title: &str,
        note: String,
        color: u32,
        move_contents: bool,
    ) {
        if self.is_read_only() {
            return;
        }
        if let Some(frame) = self.graph.frames.get_mut(index) {
            if !title.trim().is_empty() {
                frame.title = title.trim().into();
            }
            frame.note = note;
            frame.color = color;
            frame.move_contents = move_contents;
        }
    }
    pub fn set_annotation(&mut self, id: NodeId, note: String) {
        if self.is_read_only() {
            return;
        }
        if note.is_empty() {
            self.graph.notes.remove(&id);
        } else if self.graph.nodes.contains_key(&id) {
            self.graph.notes.insert(id, note);
        }
    }
    pub fn move_comment(
        &mut self,
        frames: &[(usize, [f32; 2])],
        nodes: &[(NodeId, [f32; 2])],
        bends: &[(usize, usize, [f32; 2])],
        shift: [f32; 2],
    ) {
        if self.is_read_only() {
            return;
        }
        let moved = |p: [f32; 2]| [p[0] + shift[0], p[1] + shift[1]];
        for &(i, p) in frames {
            if let Some(frame) = self.graph.frames.get_mut(i) {
                frame.position = moved(p);
            }
        }
        for &(id, p) in nodes {
            self.position_node(id, moved(p));
        }
        for &(i, j, p) in bends {
            if let Some(point) = self
                .graph
                .routes
                .get_mut(i)
                .and_then(|r| r.points.get_mut(j))
            {
                *point = moved(p);
            }
        }
    }
    pub fn position_node(&mut self, id: NodeId, position: [f32; 2]) {
        if self.is_read_only() {
            return;
        }
        if let Some(node) = self.graph.nodes.get_mut(&id) {
            node.position = position;
        }
    }
    pub fn apply_layout(&mut self, layout: Graph) {
        if self.is_read_only() {
            return;
        }
        for (id, node) in layout.nodes {
            self.position_node(id, node.position);
        }
        for (frame, layout) in self.graph.frames.iter_mut().zip(layout.frames) {
            if frame.key == layout.key {
                frame.position = layout.position;
                frame.size = layout.size;
            }
        }
        for (route, layout) in self.graph.routes.iter_mut().zip(layout.routes) {
            if route.link == layout.link {
                route.points = layout.points;
            }
        }
    }
    pub fn remove_route_point(&mut self, point: RoutePoint) -> bool {
        if self.is_read_only() {
            return false;
        }
        point.remove(&mut self.graph)
    }
    pub fn move_route_point(&mut self, wire: Link, index: usize, p: [f32; 2], restore: bool) {
        if self.is_read_only() {
            return;
        }
        if let Some(route) = self.graph.routes.iter_mut().find(|r| r.link == wire)
            && (restore
                || !route
                    .points
                    .iter()
                    .enumerate()
                    .any(|(i, point)| i != index && *point == p))
            && let Some(point) = route.points.get_mut(index)
        {
            *point = p;
        }
    }
    pub fn set_route(&mut self, link: Link, points: Vec<[f32; 2]>) -> Result<()> {
        self.ensure_editable()?;
        self.graph.set_route(link, points)
    }
}
