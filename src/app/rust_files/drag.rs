use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use eframe::egui::{self, PointerButton, Popup, PopupCloseBehavior};

use super::{Editor, symbols::local_name};
use crate::{
    graph::{Kind, LocalBinding, NodeId, RustSyntax},
    project::reverse::MemberKind,
};

#[derive(Clone, Copy)]
pub(super) enum Symbol {
    Function(usize),
    Member(usize),
    Local(NodeId),
}

struct SymbolDrag {
    file: usize,
    function: Option<usize>,
    symbol: Symbol,
    name: String,
    category: &'static str,
}

pub(super) struct VariableDrop {
    drag: Arc<SymbolDrag>,
    screen: egui::Pos2,
    point: [f32; 2],
    just_opened: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VariableAccess {
    Get,
    Set,
}

impl Editor {
    pub(super) fn drag_symbol(&self, response: &egui::Response, symbol: Symbol, name: &str) {
        if response.drag_started_by(PointerButton::Primary)
            && let Some(file) = self.rust_files.active
        {
            let source = &self.rust_files.files[file];
            let category = match symbol {
                Symbol::Function(_) => "Function",
                Symbol::Local(_) => "Local variable",
                Symbol::Member(index) => match source.functions.members[index].kind {
                    MemberKind::Macro => "Macro",
                    MemberKind::Constant => "Constant",
                    MemberKind::Static => "Static variable",
                },
            };
            response.dnd_set_drag_payload(SymbolDrag {
                file,
                function: source.selected,
                symbol,
                name: name.to_owned(),
                category,
            });
        }
    }

    pub(in crate::app) fn show_symbol_drag_preview(&self, ctx: &egui::Context) {
        let Some(drag) = egui::DragAndDrop::payload::<SymbolDrag>(ctx) else {
            return;
        };
        let Some(pointer) = ctx.input(|input| {
            input
                .pointer
                .primary_down()
                .then(|| input.pointer.hover_pos())
                .flatten()
        }) else {
            return;
        };
        egui::Area::new(egui::Id::new("symbol-drag-preview"))
            .order(egui::Order::Tooltip)
            .interactable(false)
            .fixed_pos(pointer + egui::vec2(16.0, 18.0))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(240.0);
                    ui.add(egui::Label::new(egui::RichText::new(&drag.name).strong()).truncate());
                    ui.weak(drag.category);
                });
            });
    }

    pub(in crate::app) fn accept_symbol_drop(&mut self, response: &egui::Response) {
        if response.dnd_hover_payload::<SymbolDrag>().is_some() {
            response.ctx.set_cursor_icon(egui::CursorIcon::Copy);
        }
        if response
            .ctx
            .input(|i| i.pointer.button_released(PointerButton::Primary))
            && let Some(drag) = response.dnd_release_payload::<SymbolDrag>()
            && let Some(pointer) = response.ctx.input(|i| i.pointer.interact_pos())
        {
            let point = self.canvas.drop_point(response.rect, pointer);
            if self.is_variable(&drag) {
                let modifiers = response.ctx.input(|input| input.modifiers);
                if modifiers.alt && self.can_set(&drag) {
                    self.finish_symbol_drop(&drag, point, VariableAccess::Set);
                } else if modifiers.ctrl && !modifiers.alt {
                    self.finish_symbol_drop(&drag, point, VariableAccess::Get);
                } else {
                    self.canvas.linking = None;
                    self.canvas.menu_request = None;
                    self.node_menu = None;
                    self.rust_files.variable_drop = Some(VariableDrop {
                        drag,
                        screen: pointer,
                        point,
                        just_opened: true,
                    });
                }
            } else {
                self.finish_symbol_drop(&drag, point, VariableAccess::Get);
            }
            response.ctx.request_repaint();
        }
        self.show_variable_drop_menu(response);
    }

    fn show_variable_drop_menu(&mut self, response: &egui::Response) {
        let Some(mut pending) = self.rust_files.variable_drop.take() else {
            return;
        };
        if self.rust_files.active != Some(pending.drag.file)
            || self.rust_files.files[pending.drag.file].selected != pending.drag.function
        {
            return;
        }
        let mut open = true;
        let access = Popup::new(
            response.id.with("variable-drop"),
            response.ctx.clone(),
            pending.screen,
            response.layer_id,
        )
        .open_bool(&mut open)
        .close_behavior(if std::mem::take(&mut pending.just_opened) {
            PopupCloseBehavior::IgnoreClicks
        } else {
            PopupCloseBehavior::CloseOnClickOutside
        })
        .show(|ui| {
            let name = &pending.drag.name;
            if ui.button(format!("Get {name}")).clicked() {
                Some(VariableAccess::Get)
            } else if ui
                .add_enabled(
                    self.can_set(&pending.drag),
                    egui::Button::new(format!("Set {name}")),
                )
                .on_disabled_hover_text("Set is available for mutable local variables.")
                .clicked()
            {
                Some(VariableAccess::Set)
            } else {
                None
            }
        })
        .and_then(|popup| popup.inner);
        if let Some(access) = access {
            self.finish_symbol_drop(&pending.drag, pending.point, access);
            response.ctx.request_repaint();
        } else if open {
            self.rust_files.variable_drop = Some(pending);
        }
    }

    fn is_variable(&self, drag: &SymbolDrag) -> bool {
        match drag.symbol {
            Symbol::Function(_) => false,
            Symbol::Local(_) => true,
            Symbol::Member(index) => self
                .rust_files
                .files
                .get(drag.file)
                .and_then(|file| file.functions.members.get(index))
                .is_some_and(|member| member.kind != MemberKind::Macro),
        }
    }

    fn can_set(&self, drag: &SymbolDrag) -> bool {
        let Symbol::Local(id) = drag.symbol else {
            return false;
        };
        self.graph.nodes.get(&id).is_some_and(|node| {
            matches!(
                node.local_binding,
                Some(LocalBinding::Named {
                    mutable: true,
                    by_ref: false,
                    ..
                })
            )
        })
    }

    fn finish_symbol_drop(&mut self, drag: &SymbolDrag, point: [f32; 2], access: VariableAccess) {
        match self.insert_symbol(drag, point, access) {
            Ok(id) => {
                self.canvas.select_only(Some(id));
                self.canvas.linking = None;
                self.canvas.menu_request = None;
                self.node_menu = None;
            }
            Err(error) => self.report(Err(error)),
        }
    }

    fn insert_symbol(
        &mut self,
        drag: &SymbolDrag,
        point: [f32; 2],
        access: VariableAccess,
    ) -> Result<NodeId> {
        ensure!(
            self.rust_files.active == Some(drag.file),
            "The source file changed during the drag"
        );
        let file = &self.rust_files.files[drag.file];
        ensure!(
            file.selected == drag.function,
            "The active function changed during the drag"
        );
        let caller = self
            .rust_files
            .current_function()
            .context("Open a function graph first")?;
        ensure!(
            access == VariableAccess::Get || self.can_set(drag),
            "Set requires a mutable local variable"
        );
        match drag.symbol {
            Symbol::Function(index) => {
                let function = file
                    .functions
                    .items
                    .get(index)
                    .context("Missing Rust function")?;
                let signature = function.call_from(caller).with_context(|| {
                    format!("{} has no callable signature for this graph", function.name)
                })?;
                self.create_node(Kind::RustCallExec, point, Some(signature))
            }
            Symbol::Member(index) => {
                let member = file
                    .functions
                    .members
                    .get(index)
                    .context("Missing Rust symbol")?;
                match member.kind {
                    MemberKind::Macro => {
                        let syntax = member.macro_invocation(caller, &file.source)?;
                        let id = self.create_node(Kind::RustInvoke, point, None)?;
                        self.graph
                            .nodes
                            .get_mut(&id)
                            .context("Missing macro node")?
                            .syntax = Some(syntax);
                        Ok(id)
                    }
                    MemberKind::Constant | MemberKind::Static => {
                        let path = member.value_path(caller);
                        let ty = member.rust_type.clone();
                        self.insert_variable(path, ty, point, access)
                    }
                }
            }
            Symbol::Local(id) => {
                let local = self.graph.nodes.get(&id).context("Missing local binding")?;
                let name = local_name(local).context("Missing local name")?;
                syn::parse_str::<syn::Ident>(&name)
                    .context("Select a single local binding to use as a value")?;
                let ty = match &local.local_binding {
                    Some(LocalBinding::Named {
                        rust_type,
                        by_ref: false,
                        ..
                    }) if !rust_type.is_empty() => Some(rust_type.clone()),
                    Some(_) | None => None,
                };
                self.insert_variable(name, ty, point, access)
            }
        }
    }

    fn insert_variable(
        &mut self,
        path: String,
        rust_type: Option<String>,
        point: [f32; 2],
        access: VariableAccess,
    ) -> Result<NodeId> {
        syn::parse_str::<syn::ExprPath>(&path).context("Invalid variable path")?;
        let name = path
            .rsplit_once("::")
            .map_or(path.as_str(), |(_, name)| name);
        let (kind, title, inputs, fragments) = match access {
            VariableAccess::Get => (
                Kind::RustSyntax,
                format!("Get · {name}"),
                Vec::new(),
                Vec::new(),
            ),
            VariableAccess::Set => (
                Kind::VariableSet,
                format!("Set · {name}"),
                vec!["Value".into()],
                vec![format!("{path} = "), ";".into()],
            ),
        };
        let id = self.create_node(kind, point, None)?;
        let node = self
            .graph
            .nodes
            .get_mut(&id)
            .context("Missing variable node")?;
        node.syntax = Some(RustSyntax {
            input_types: Vec::new(),
            title,
            inputs,
            fragments,
            variadic: None,
            rust_type,
        });
        if access == VariableAccess::Get {
            node.value = path;
        }
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, Pos2, RawInput, Rect, Shape, pos2, vec2};

    #[test]
    fn local_method_picker_connects_the_receiver_and_preserves_its_value() -> Result<()> {
        use crate::graph::{Link, OutputType, Pin};

        let dir = tempfile::tempdir()?;
        crate::project::test_source_manifest(dir.path(), "main.rs")?;
        let path = dir.path().join("main.rs");
        let source = r#"
            struct st(i64);
            impl st {
                fn bump(&mut self) { self.0 += 1; }
                fn plus(&self, value: i64) -> i64 { self.0 + value }
            }
            struct Other;
            impl Other { fn plus(&self) -> i64 { 0 } }
            fn main() { let mut iog: st = st(0); println!("{}", 0); }
        "#;
        std::fs::write(&path, source)?;
        let ctx = egui::Context::default();
        let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx));
        editor.open_rust_path(path.clone());
        let get = editor.insert_variable(
            "iog".into(),
            Some("st".into()),
            [0.0; 2],
            VariableAccess::Get,
        )?;
        let output =
            OutputType::from_node(&editor.graph.nodes[&get], 0).context("Missing st pin")?;
        let find = |name: &str, kind| -> Result<_> {
            let mut matches = editor
                .rust_files
                .local_calls()
                .filter(|call| call.path.rsplit("::").next() == Some(name))
                .filter_map(|call| Some((call.clone(), output.input_slot(kind, Some(call))?)));
            let (call, slot) = matches.next().context("Missing compatible method")?;
            assert!(matches.next().is_none());
            assert_eq!(slot, (usize::from(kind == Kind::RustCallExec), "self"));
            Ok(call)
        };
        let bump = find("bump", Kind::RustCallExec)?;
        let mut plus = find("plus", Kind::RustFunctionResult)?;
        plus.parameters[1].value = "41".into();
        let bump = editor.create_node(Kind::RustCallExec, [0.0; 2], Some(bump))?;
        let plus = editor.create_node(Kind::RustFunctionResult, [0.0; 2], Some(plus))?;
        let print = *editor
            .graph
            .nodes
            .iter()
            .find(|(_, n)| n.name() == "Macro · println!")
            .context("Missing print")?
            .0;
        let pin = |node, slot| Pin { node, slot };
        let previous = editor
            .graph
            .links
            .iter()
            .find(|link| link.to == pin(print, 0))
            .context("Missing execution wire")?
            .from;
        for (from, to) in [
            (previous, pin(bump, 0)),
            (pin(bump, 0), pin(print, 0)),
            (pin(get, 0), pin(bump, 1)),
            (pin(get, 0), pin(plus, 0)),
            (pin(plus, 0), pin(print, 2)),
        ] {
            editor.graph.connect(Link { from, to })?;
        }
        editor.save_rust(false)?;
        let binary = dir
            .path()
            .join(format!("example{}", std::env::consts::EXE_SUFFIX));
        let build = std::process::Command::new("rustc")
            .arg(&path)
            .arg("-o")
            .arg(&binary)
            .output()?;
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = std::process::Command::new(binary).output()?;
        assert!(run.status.success());
        assert_eq!(String::from_utf8(run.stdout)?.trim(), "42");
        Ok(())
    }

    #[test]
    fn changing_a_local_type_updates_get_set_and_removes_incompatible_links() -> Result<()> {
        use crate::graph::{Link, Pin};

        let context = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut editor = Editor::new(&context);
        editor.graph = crate::graph::Graph::empty();
        let binding = editor.graph.add(Kind::RustLet, [0.0, 0.0])?;
        editor
            .graph
            .nodes
            .get_mut(&binding)
            .context("Missing binding")?
            .local_binding = Some(LocalBinding::Named {
            name: "count".into(),
            rust_type: "i64".into(),
            mutable: true,
            by_ref: false,
        });
        let get = editor.insert_variable(
            "count".into(),
            Some("i64".into()),
            [0.0, 0.0],
            VariableAccess::Get,
        )?;
        let set = editor.insert_variable(
            "count".into(),
            Some("i64".into()),
            [0.0, 0.0],
            VariableAccess::Set,
        )?;
        let number = editor.graph.add(Kind::Integer, [0.0, 0.0])?;
        let signature = crate::rust_nodes::RustFunction::from_signature(
            "consume".into(),
            &syn::parse_str("fn consume(value: i64)")?,
        )
        .context("Missing signature")?;
        let call = editor.create_node(Kind::RustCallExec, [0.0, 0.0], Some(signature))?;
        let pin = |node, slot| Pin { node, slot };
        editor.graph.connect(Link {
            from: pin(get, 0),
            to: pin(call, 1),
        })?;
        editor.graph.connect(Link {
            from: pin(number, 0),
            to: pin(set, 1),
        })?;
        let flow = Link {
            from: pin(NodeId(0), 0),
            to: pin(call, 0),
        };
        editor.graph.connect(flow)?;

        let Some(LocalBinding::Named { rust_type, .. }) = editor
            .graph
            .nodes
            .get_mut(&binding)
            .and_then(|node| node.local_binding.as_mut())
        else {
            anyhow::bail!("Missing local variable")
        };
        *rust_type = "String".into();
        editor.refresh_local_variable_types(binding);

        for id in [get, set] {
            assert_eq!(
                editor.graph.nodes[&id]
                    .syntax
                    .as_ref()
                    .and_then(|syntax| syntax.rust_type.as_deref()),
                Some("String")
            );
        }
        assert_eq!(editor.graph.links, [flow]);
        assert!(
            editor
                .graph
                .connect(Link {
                    from: pin(number, 0),
                    to: pin(set, 1)
                })
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn dragging_symbols_onto_a_function_graph_creates_connectable_nodes_at_the_pointer()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        crate::project::test_source_manifest(dir.path(), "main.rs")?;
        let path = dir.path().join("main.rs");
        let source = r#"
            macro_rules! show_number { ($number:expr) => { println!("{}", $number) }; }
            const LIMIT: i64 = 40;
            static OFFSET: i64 = 1;
            fn twice(value: i64) -> i64 { value * 2 }
            fn main() { let mut local: i64 = 21; local = 20; }
        "#;
        std::fs::write(&path, source)?;
        let ctx = egui::Context::default();
        let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
        editor.open_rust_files(vec![path]);
        let mut frame = |events| {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 1000.0))),
                    events,
                    ..Default::default()
                },
                |ctx| editor.draw_workspace(ctx),
            )
        };
        frame(Vec::new());
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        for (row, category, title, choice, to) in [
            ("twice", "Function", "twice", None, pos2(660.0, 340.0)),
            (
                "show_number",
                "Macro",
                "Macro · show_number!",
                None,
                pos2(850.0, 340.0),
            ),
            (
                "LIMIT",
                "Constant",
                "Get · LIMIT",
                Some("Get LIMIT"),
                pos2(630.0, 430.0),
            ),
            (
                "OFFSET",
                "Static variable",
                "Get · OFFSET",
                Some("Get OFFSET"),
                pos2(820.0, 430.0),
            ),
            (
                "local",
                "Local variable",
                "Get · local",
                Some("Get local"),
                pos2(630.0, 520.0),
            ),
            (
                "local",
                "Local variable",
                "Set · local",
                Some("Set local"),
                pos2(830.0, 520.0),
            ),
        ] {
            let before = frame(Vec::new());
            let from = before
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Text(text)
                        if text.pos.x < 250.0 && text.galley.text().ends_with(row) =>
                    {
                        Some(text.pos + vec2(10.0, 6.0))
                    }
                    _ => None,
                })
                .with_context(|| format!("Missing {row} row"))?;
            frame(vec![Event::PointerMoved(from)]);
            frame(vec![button(from, true)]);
            frame(vec![Event::PointerMoved(from + vec2(25.0, 0.0))]);
            let preview = frame(vec![Event::PointerMoved(to)]);
            let near_pointer = |output: &egui::FullOutput, label| {
                output.shapes.iter().any(|shape| match &shape.shape {
                    Shape::Text(text) => {
                        text.galley.text() == label
                            && Rect::from_min_size(to, vec2(60.0, 65.0)).contains(text.pos)
                    }
                    _ => false,
                })
            };
            assert!(
                near_pointer(&preview, row),
                "Missing preview name for {row}"
            );
            assert!(
                near_pointer(&preview, category),
                "Missing preview type for {row}"
            );
            frame(vec![button(to, false)]);
            if let Some(choice) = choice {
                let popup = frame(Vec::new());
                let position = popup
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        Shape::Text(text) if text.galley.text() == choice => {
                            Some(text.pos + vec2(5.0, 4.0))
                        }
                        _ => None,
                    })
                    .with_context(|| format!("Missing {choice} in variable menu"))?;
                frame(vec![Event::PointerMoved(position)]);
                frame(vec![button(position, true)]);
                frame(vec![button(position, false)]);
            }
            let after = frame(Vec::new());
            assert!(
                !near_pointer(&after, category),
                "Preview remains after dropping {row}"
            );
            assert!(
                after.shapes.iter().any(|shape| match &shape.shape {
                    Shape::Text(text) =>
                        text.galley.text() == title
                            && Rect::from_min_size(to, vec2(32.0, 32.0)).contains(text.pos),
                    _ => false,
                }),
                "{title} should be drawn at {to:?}"
            );
        }

        use crate::graph::{Link, Pin};
        let find = |name: &str| {
            editor
                .graph
                .nodes
                .iter()
                .find_map(|(&id, node)| (node.name() == name).then_some(id))
                .with_context(|| format!("Missing {name} node"))
        };
        let (binding, local, function, mac) = (
            find("let")?,
            find("Get · local")?,
            find("twice")?,
            find("Macro · show_number!")?,
        );
        let initial = editor
            .graph
            .links
            .iter()
            .find(|link| {
                link.to
                    == (Pin {
                        node: binding,
                        slot: 1,
                    })
            })
            .context("Missing initializer")?
            .from;
        let assignment = editor
            .graph
            .links
            .iter()
            .find(|link| {
                link.from
                    == (Pin {
                        node: binding,
                        slot: 0,
                    })
            })
            .context("Missing imported assignment")?
            .to
            .node;
        let setter = *editor
            .graph
            .nodes
            .last_key_value()
            .context("Missing dropped setter")?
            .0;
        assert_eq!(editor.graph.nodes[&assignment].kind, Kind::VariableSet);
        assert_eq!(editor.graph.nodes[&setter].kind, Kind::VariableSet);
        let pin = |node, slot| Pin { node, slot };
        for (from, to) in [
            (pin(assignment, 0), pin(setter, 0)),
            (initial, pin(setter, 1)),
            (pin(setter, 0), pin(function, 0)),
            (pin(local, 0), pin(function, 1)),
            (pin(function, 0), pin(mac, 0)),
            (pin(function, 1), pin(mac, 1)),
        ] {
            editor.graph.connect(Link { from, to })?;
        }
        let updated = editor
            .rust_files
            .current_function()
            .context("Missing active function")?
            .replace_body(source, &editor.graph)?;
        use crate::project::{RunEvent, run};
        let job = run(updated, editor.graph.cargo.clone(), ctx)?;
        let mut output = String::new();
        loop {
            match job
                .events
                .recv_timeout(std::time::Duration::from_secs(30))?
            {
                RunEvent::Output(line) => output.push_str(&line),
                RunEvent::Problem(problem) => output.push_str(&problem.message),
                RunEvent::Finished(result) => {
                    result?;
                    break;
                }
            }
        }
        assert!(output.lines().any(|line| line == "42"), "{output}");
        Ok(())
    }
}
