use eframe::egui;

use super::{Choice, Editor, Kind, NodeMenu, NodeMenuRequest, RustFunction};

impl NodeMenu {
    pub(super) fn call_choice(&mut self, ui: &mut egui::Ui) -> Option<Choice> {
        let choices = self.pending.as_ref()?;
        let function = choices.first()?.function.as_ref()?;
        if ui.small_button("Back").clicked() {
            self.pending = None;
            self.focus = true;
            return None;
        }
        ui.add(
            egui::Label::new(
                egui::RichText::new(function.path.rsplit("::").next().unwrap_or(&function.path))
                    .strong(),
            )
            .truncate(),
        );
        ui.add(egui::Label::new(&function.path).truncate())
            .on_hover_text(&function.path);
        ui.separator();
        let mut selected = None;
        for choice in choices {
            let (label, hint) = match (function.method, choice.kind == Kind::RustFunctionResult) {
                (true, false) => ("Method · Exec", "Run through the execution pins"),
                (false, false) => ("Function · Exec", "Run through the execution pins"),
                (true, true) => ("Method value", "Use the method's result as an argument"),
                (false, true) => ("Function value", "Use the function's result as an argument"),
            };
            if ui
                .add_sized([ui.available_width(), 28.0], egui::Button::new(label))
                .on_hover_text(hint)
                .clicked()
            {
                selected = Some(choice.clone());
            }
        }
        if selected.is_some() {
            self.pending = None;
        }
        selected
    }
}

impl Editor {
    pub(in crate::app) fn choose_function_node(
        &mut self,
        function: RustFunction,
        ctx: &egui::Context,
    ) {
        if !function.has_result() {
            self.add_node(Kind::RustCallExec, Some(function));
            return;
        }
        let position = self.canvas.spawn_point(self.graph.nodes.len());
        self.node_menu = Some(NodeMenu {
            anchor: NodeMenuRequest {
                node: None,
                from: None,
                screen: ctx
                    .input(|input| input.pointer.interact_pos())
                    .unwrap_or_else(|| ctx.content_rect().center()),
                position,
            },
            query: String::new(),
            focus: true,
            pending: Some(vec![
                Choice {
                    kind: Kind::RustCallExec,
                    origin: super::NodeOrigin::New,
                    enum_value: None,
                    function: Some(function.clone()),
                    slot: None,
                },
                Choice {
                    kind: Kind::RustFunctionResult,
                    origin: super::NodeOrigin::New,
                    enum_value: None,
                    function: Some(function),
                    slot: None,
                },
            ]),
        });
        self.workspace.open(crate::app::Pane::Graph);
        ctx.request_repaint();
    }
}
