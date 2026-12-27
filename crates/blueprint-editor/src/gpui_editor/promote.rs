use crate::gpui_editor::graphite as theme;
use super::*;
use crate::gpui_editor::input::TextInput;
use crate::graph::Graph;
use anyhow::{Context as _, Result, ensure};
use gpui::{Entity, Window};
use std::collections::BTreeSet;

use blueprint_application::promotion::Plan;
pub(super) struct Preview {
    plan: Plan,
    original: Graph,
    name: Entity<TextInput>,
    ty: Entity<TextInput>,
    mutable: bool,
    error: Option<String>,
}

impl Editor {
    pub(super) fn preview_promotion(
        &mut self,
        pin: Pin,
        output: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(
            self.session.has_canvas()
                && self.session
                    .document
                    .as_ref()
                    .is_none_or(|d| d.read_only_reason().is_none()),
            "Select an editable Rust function"
        );
        let plan = Plan::build(self.session.graph(), pin, output)?;
        let name = cx.new(|cx| TextInput::property(plan.name.clone(), cx));
        let ty = cx
            .new(|cx| TextInput::property(plan.ty.clone(), cx).with_placeholder("Infer from Rust"));
        let menu = self
            .canvas_state
            .wire_menu
            .as_mut()
            .context("Pin menu closed")?;
        name.update(cx, |field, cx| field.focus_and_select_all(w, cx));
        menu.preview = Some(Preview {
            plan,
            original: self.session.graph().clone(),
            name,
            ty,
            mutable: false,
            error: None,
        });
        Ok(())
    }

    fn commit_promotion(
        &mut self,
        seat: Pin,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let preview = self
            .canvas_state
            .wire_menu
            .as_ref()
            .and_then(|m| m.preview.as_ref())
            .context("Preview closed")?;
        ensure!(
            &preview.original == self.session.graph(),
            "Graph changed. Reopen the pin menu"
        );
        ensure!(
            self.session.document
                .as_ref()
                .is_none_or(|d| d.read_only_reason().is_none()),
            "Document is read only"
        );
        let id = self.session.promote_local(
            &preview.plan,
            seat,
            preview.name.read(cx).value(),
            preview.ty.read(cx).value(),
            preview.mutable,
            node_size,
        )?;
        self.clear_wire();
        self.canvas_state.error = None;
        self.record_change("Promote to Local Variable", Vec::new());
        let mut bounds = self.bounds;
        let was_open = (
            self.settings.left,
            self.settings.right,
            self.settings.bottom,
        );
        self.select_local(id, false);
        if self.settings.left && !was_open.0 {
            bounds[0] -= self.settings.left_width + 4.;
        }
        if self.settings.right && !was_open.1 {
            bounds[0] -= self.settings.right_width + 4.;
        }
        if self.settings.bottom && !was_open.2 {
            bounds[1] -= self.settings.bottom_height + 4.;
        }
        self.sidebar.closed_sections.remove("Local variables");
        self.sidebar
            .symbol_filter
            .field("Search symbols", cx)
            .update(cx, |field, cx| field.set_value("", cx));
        self.sidebar.outline_scroll.scroll_to_bottom();
        // Keep the initializer and getter in view with the selected declaration.
        let mut nearby: BTreeSet<_> = self.session.graph().nodes.range(id..).map(|(&id, _)| id).collect();
        for link in &self.session.graph().links {
            if link.from.node >= id || link.to.node >= id {
                nearby.extend([link.from.node, link.to.node]);
            }
        }
        let context = nearby.iter().filter_map(|n| self.session.graph().nodes.get(n));
        if let Some(camera) = crate::gpui_editor::layout::fit_nodes(context, bounds) {
            (self.pan, self.zoom) = camera;
        }
        w.focus(&self.focus, cx);
        Ok(())
    }

    pub(super) fn promotion_menu(
        &self,
        preview: &Preview,
        at: [f32; 2],
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let width = self.bounds[0].min(390.);
        let height = self.bounds[1].min(410.);
        let mut content =
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .bg(rgb(theme::CARD))
                .text_size(px(13.))
                .child("Promote to Local Variable")
                .child(div().text_color(rgb(style::MUTED)).child(
                    match preview.plan.targets.len() {
                        0 => "The value will initialize a new local".to_owned(),
                        1 => "One input will read this variable".to_owned(),
                        count => format!("{count} inputs will read this variable"),
                    },
                ))
                .child("Name")
                .child(preview.name.clone())
                .child("Type")
                .child(preview.ty.clone())
                .child(
                    div()
                        .id("promote-mut")
                        .cursor_pointer()
                        .child(if preview.mutable {
                            "☑ Mutable"
                        } else {
                            "☐ Mutable"
                        })
                        .on_click(cx.listener(|e, _, _, cx| {
                            if let Some(p) = e
                                .canvas_state
                                .wire_menu
                                .as_mut()
                                .and_then(|m| m.preview.as_mut())
                            {
                                p.mutable = !p.mutable;
                            }
                            cx.notify();
                        })),
                )
                .when_some(preview.error.clone(), |d, error| {
                    d.child(div().text_color(rgb(style::ISSUE)).child(error))
                })
                .child("Choose where to declare · Esc to cancel");
        for (i, &seat) in preview.plan.seats.iter().enumerate() {
            let node = &preview.original.nodes[&seat.node];
            let label = node.pin(seat.slot, true).map_or("?", |p| p.0);
            let next = preview
                .original
                .links
                .iter()
                .find(|l| l.from == seat)
                .map(|l| {
                    format!(
                        " → {} #{}",
                        preview.original.nodes[&l.to.node].display_name(),
                        l.to.node.0
                    )
                })
                .unwrap_or_default();
            let title = format!(
                "{} #{} · {}{}",
                node.display_name(),
                seat.node.0,
                label,
                next
            );
            content = content.child(
                div()
                    .id(("promote-at", i))
                    .px_2()
                    .py_1()
                    .flex_shrink_0()
                    .rounded(gpui::px(theme::CONTROL_RADIUS))
                    .bg(rgb(theme::ACCENT_BG))
                    .hover(|d| d.bg(rgb(theme::ACCENT_HOVER)))
                    .cursor_pointer()
                    .child(title)
                    .on_click(cx.listener(move |e, _, w, cx| {
                        if let Err(err) = e.commit_promotion(seat, w, cx)
                            && let Some(preview) = e
                                .canvas_state
                                .wire_menu
                                .as_mut()
                                .and_then(|m| m.preview.as_mut())
                        {
                            preview.error = Some(err.to_string());
                        }
                        cx.notify();
                    })),
            );
        }
        div()
            .absolute()
            .occlude()
            .shadow_lg()
            .w(px(width))
            .max_h(px(height))
            .left(px(at[0].clamp(0., (self.bounds[0] - width).max(0.))))
            .top(px(at[1].clamp(0., (self.bounds[1] - height).max(0.))))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                super::super::scroll::ScrollArea::new("promotion", content.max_h(px(height)))
                    .axis(gpui::Axis::Vertical),
            )
    }
}
#[cfg(test)]
#[path = "promote_tests.rs"]
mod tests;
