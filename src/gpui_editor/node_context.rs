use super::super::{Editor, analyzer::Query};
use crate::graph::{ArgumentEdit, Kind, NodeId};
use gpui::{Context, Div, MouseButton, div, prelude::*, px, rgb};

#[derive(Clone, Copy)]
enum Action {
    Copy,
    Paste,
    Switch,
    Argument(ArgumentEdit),
    Definition,
    Hover,
    Remove,
}

impl Editor {
    pub(super) fn node_context(&self, cx: &mut Context<Self>) -> Div {
        let mut menu = div();
        let Some(super::NodeMenu {
            id,
            position,
            paste_at,
            can_paste,
        }) = self.canvas_state.context
        else {
            return menu;
        };
        let Some(node) = self.graph.nodes.get(&id) else {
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
                self.graph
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
            ("Go to definition".to_owned(), Action::Definition),
            ("Type information".to_owned(), Action::Hover),
        ];
        if let Some(mode) = node.other_call_mode() {
            actions.push((
                if mode == Kind::RustCallExec {
                    "Convert to execution"
                } else {
                    "Convert to result"
                }
                .into(),
                Action::Switch,
            ));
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
            .bg(rgb(0x252a31))
            .border_1()
            .border_color(rgb(0x50555d))
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        for (index, (label, action)) in actions.into_iter().enumerate() {
            let enabled = match action {
                Action::Copy => count > 0,
                Action::Paste => can_paste,
                _ => true,
            };
            let shortcut = match action {
                Action::Copy => "Ctrl+C",
                Action::Paste => "Ctrl+V",
                Action::Remove => "Del",
                _ => "",
            };
            let row = div()
                .id(("node-context", index))
                .flex()
                .items_center()
                .px_2()
                .h(px(25.))
                .text_color(rgb(if enabled { 0xe2e5e9 } else { 0x787e85 }))
                .child(label)
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(0x9198a0))
                        .child(shortcut),
                );
            if !enabled {
                menu = menu.child(row);
                continue;
            }
            menu = menu.child(
                row.cursor_pointer()
                    .hover(|s| s.bg(rgb(0x354b60)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.canvas_state.context = None;
                        this.selected = Some(id);
                        let result = match action {
                            Action::Copy => this.copy_nodes(cx),
                            Action::Paste => this.paste_nodes(paste_at, window, cx),
                            Action::Switch => this.graph.switch_call_mode(id),
                            Action::Argument(edit) => this.graph.edit_arguments(id, edit),
                            Action::Definition => {
                                this.canvas_definition(id, cx);
                                return;
                            }
                            Action::Hover => this.analyzer_query(Query::Hover, cx),
                            Action::Remove => {
                                this.delete_canvas_selection();
                                Ok(())
                            }
                        };
                        if result.is_ok() && matches!(action, Action::Switch | Action::Argument(_))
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
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(
                super::super::scroll::ScrollArea::new(
                    "node-commands",
                    div().max_h(px(height - top)).child(menu),
                )
                .axis(gpui::Axis::Vertical),
            )
    }

    pub(super) fn canvas_definition(&mut self, id: NodeId, cx: &mut Context<Self>) {
        if !self.enter_definition(id) {
            let result = self.analyzer_query(Query::Definition, cx);
            self.report(result);
        }
        cx.notify();
    }
}
