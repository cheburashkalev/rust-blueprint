use crate::gpui_editor::graphite as theme;
use super::super::{Editor, analyzer::Query, shortcuts};
use super::alignment::Alignment;
use crate::graph::{ArgumentEdit, NodeId};
use gpui::{Context, Div, MouseButton, div, prelude::*, px, rgb};

#[derive(Clone, Copy)]
enum Action {
    Copy,
    Duplicate,
    Frame,
    Collapse,
    Extract,
    VisualMacro,
    UpdateTemplate,
    KeepTemplate,
    LocalTemplate,
    Comment,
    Note,
    Align(Alignment),
    Paste,
    Switch,
    Argument(ArgumentEdit),
    Definition,
    Hover,
    GraphBreakpoint,
    SetBreakpointEnabled(u64, bool),
    EditBreakpoint(u64),
    Remove,
}

impl Editor {
    pub(super) fn node_context(&self, cx: &mut Context<Self>) -> Div {
        let mut menu = div();
        let Some(super::NodeMenu {
            id,
            anchor,
            position,
            paste_at,
            can_paste,
        }) = self.canvas_state.context
        else {
            return menu;
        };
        let Some(node) = self.session.graph().nodes.get(&id) else {
            return menu;
        };
        let count = self
            .canvas_state
            .selection
            .iter()
            .copied()
            .chain(
                self.selected
                    .filter(|id| !self.canvas_state.selection.contains(id)),
            )
            .filter(|id| {
                self.session.graph()
                    .nodes
                    .get(id)
                    .is_some_and(|n| !n.kind.is_signature_node())
            })
            .count();
        let mut actions = vec![
            (
                if count > 1 {
                    format!("Copy {count} nodes")
                } else {
                    "Copy node".into()
                },
                Action::Copy,
            ),
            ("Paste here".into(), Action::Paste),
            ("Duplicate".into(), Action::Duplicate),
            ("Frame selection".into(), Action::Frame),
            ("Go to definition".to_owned(), Action::Definition),
            ("Type information".to_owned(), Action::Hover),
        ];
        if self.session.document.is_some() {
            if let Some(bp) = self.graph_breakpoint(id) {
                actions.push((
                    if bp.enabled {
                        "Disable Breakpoint"
                    } else {
                        "Enable Breakpoint"
                    }
                    .into(),
                    Action::SetBreakpointEnabled(bp.id, !bp.enabled),
                ));
                actions.push(("Edit Breakpoint…".into(), Action::EditBreakpoint(bp.id)));
            }
            actions.push((
                if self.graph_breakpoint(id).is_some() {
                    "Remove Breakpoint".into()
                } else {
                    "Add Breakpoint".into()
                },
                Action::GraphBreakpoint,
            ));
        }
        if count >= 2 {
            actions.push(("Collapse nodes".into(), Action::Collapse));
        }
        if count > 0 && self.session.document.is_some() {
            actions.push(("Extract Function…".into(), Action::Extract));
            actions.push(("Create Visual Macro…".into(), Action::VisualMacro));
        }
        if let Some((name, current, latest)) = super::super::visual_macros::outdated_use(self, id) {
            actions.push((
                format!("Update ‘{name}’ v{current} → v{latest}"),
                Action::UpdateTemplate,
            ));
            actions.push((format!("Keep v{current}"), Action::KeepTemplate));
            actions.push(("Make local copy".into(), Action::LocalTemplate));
        }
        actions.push(("Wrap in comment".into(), Action::Comment));
        actions.push(("Edit canvas note".into(), Action::Note));
        if let Some(label) = node.call_switch_label() {
            actions.push((label.into(), Action::Switch));
        }
        if let Some(syntax) = &node.syntax
            && let Some(args) = &syntax.variadic
        {
            actions.push(("Add argument".into(), Action::Argument(ArgumentEdit::Add)));
            for (slot, label) in syntax.inputs.iter().enumerate() {
                if args.can_remove(slot, syntax.inputs.len()) {
                    actions.push((
                        format!("Remove {label}"),
                        Action::Argument(ArgumentEdit::Remove(slot)),
                    ));
                }
            }
        }
        if self.canvas_state.selection.len() >= 2 {
            for (label, operation) in Alignment::MENU {
                if matches!(operation, Alignment::Space(_)) && self.canvas_state.selection.len() < 3
                {
                    continue;
                }
                actions.push((label.into(), Action::Align(operation)));
            }
            for &link in &self.session.graph().links {
                if (link.from.node == anchor || link.to.node == anchor)
                    && self.canvas_state.selection.contains(&link.from.node)
                    && self.canvas_state.selection.contains(&link.to.node)
                {
                    actions.push((
                        format!(
                            "Straighten {}.{} → {}.{}",
                            link.from.node.0, link.from.slot, link.to.node.0, link.to.slot
                        ),
                        Action::Align(Alignment::Straighten(link)),
                    ));
                }
            }
        }
        if count > 0 {
            actions.push((
                if count > 1 {
                    format!("Delete {count} nodes")
                } else {
                    "Delete node".into()
                },
                Action::Remove,
            ));
        }
        let height = self.bounds[1].max(1.);
        let top = position[1].min((height - actions.len() as f32 * 25. - 10.).max(0.));
        menu = menu
            .occlude()
            .p_1()
            .bg(rgb(theme::CARD))
            .rounded(gpui::px(theme::PANEL_RADIUS))
            .shadow_md()
            .border_1()
            .border_color(rgb(theme::EDGE))
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        for (index, (label, action)) in actions.into_iter().enumerate() {
            let enabled = match action {
                Action::Copy | Action::Duplicate => count > 0,
                Action::Paste => can_paste,
                Action::GraphBreakpoint
                | Action::SetBreakpointEnabled(..)
                | Action::EditBreakpoint(_) => {
                    self.session.job.as_ref().is_none_or(|job| job.is_debug_session())
                }
                _ => true,
            };
            let shortcut = match action {
                Action::Copy => shortcuts::COPY,
                Action::Duplicate => shortcuts::DUPLICATE,
                Action::Frame => shortcuts::FRAME,
                Action::Collapse => shortcuts::COLLAPSE,
                Action::Comment => shortcuts::COMMENT,
                Action::Note => shortcuts::NOTE,
                Action::Paste => shortcuts::PASTE,
                Action::Remove => shortcuts::REMOVE,
                Action::Definition => shortcuts::DEFINITION,
                Action::Hover => shortcuts::INFO,
                Action::GraphBreakpoint => shortcuts::TOGGLE_BREAKPOINT,
                _ => "",
            };
            let row = div()
                .id(("node-context", index))
                .flex()
                .items_center()
                .px_2()
                .h(px(25.))
                .text_color(rgb(if enabled { theme::TEXT } else { theme::MUTED }))
                .child(label)
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme::QUIET))
                        .child(shortcut),
                );
            if !enabled {
                menu = menu.child(row);
                continue;
            }
            #[cfg(all(test, windows))]
            let row = if matches!(action, Action::Switch) {
                row.relative().child(super::card_skin_tests::observe_switch_call_control())
            } else {
                row
            };
            menu = menu.child(
                row.cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::ACCENT_HOVER)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.canvas_state.context = None;
                        this.selected = Some(id);
                        let result = match action {
                            Action::Copy => this.copy_nodes(cx),
                            Action::Duplicate => this.duplicate_nodes(),
                            Action::Align(operation) => {
                                let mut arranged = this.session.graph().clone();
                                operation.apply(
                                    &mut arranged,
                                    &this.canvas_state.selection,
                                    anchor,
                                );
                                this.session.apply_layout(arranged);
                                this.selected = Some(anchor);
                                this.record_change("Align nodes", Vec::new());
                                Ok(())
                            }
                            Action::Comment => {
                                this.create_frame(paste_at);
                                Ok(())
                            }
                            Action::Note => {
                                this.edit_annotation(window, cx);
                                Ok(())
                            }
                            Action::Collapse => this.collapse_selection(),
                            Action::Extract => {
                                this.show_form(crate::gpui_editor::Form::Extract, window, cx);
                                Ok(())
                            }
                            Action::VisualMacro => {
                                if !this.canvas_state.selection.contains(&id) {
                                    this.canvas_state.selection.clear();
                                }
                                this.canvas_state.selection.insert(id);
                                this.show_form(crate::gpui_editor::Form::VisualMacro, window, cx);
                                Ok(())
                            }
                            Action::UpdateTemplate => this.update_visual_template_use(id),
                            Action::KeepTemplate => this.keep_visual_template_use(id),
                            Action::LocalTemplate => this.make_visual_template_local(id),
                            Action::Frame => {
                                this.remember_view();
                                this.frame_selection();
                                Ok(())
                            }
                            Action::Paste => this.paste_nodes(paste_at, window, cx),
                            Action::Switch => this.session.switch_call_mode(id),
                            Action::Argument(edit) => this.edit_node_arguments(id, edit),
                            Action::Definition => {
                                this.canvas_definition(id, cx);
                                return;
                            }
                            Action::Hover => this.analyzer_query(Query::Hover, cx),
                            Action::GraphBreakpoint => this.toggle_graph_breakpoint(id),
                            Action::SetBreakpointEnabled(key, enabled) => {
                                this.set_breakpoint_enabled(key, enabled);
                                Ok(())
                            }
                            Action::EditBreakpoint(key) => {
                                this.edit_breakpoint(key, cx);
                                Ok(())
                            }
                            Action::Remove => {
                                this.delete_canvas_selection();
                                Ok(())
                            }
                        };
                        if result.is_ok() && matches!(action, Action::Switch)
                        {
                            this.changed();
                        }
                        this.report(result);
                        cx.notify();
                    })),
            );
        }
        div()
            .absolute()
            .left(px(position[0].min((self.bounds[0] - 240.).max(0.))))
            .top(px(top))
            .w(px(240.).min(px(self.bounds[0])))
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                super::super::scroll::ScrollArea::new(
                    "node-commands",
                    div().max_h(px(height - top)).child(menu),
                )
                .axis(gpui::Axis::Vertical),
            )
    }

    pub(in crate::gpui_editor) fn canvas_definition(&mut self, id: NodeId, cx: &mut Context<Self>) {
        if !self.enter_definition(id) {
            let result = self.analyzer_query(Query::Definition, cx);
            self.report(result);
        }
        cx.notify();
    }
}
