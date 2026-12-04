use anyhow::Result;
use eframe::egui::{self, Popup, PopupCloseBehavior};

use super::{Editor, node_tree::NodeTree};
use crate::{
    canvas::NodeMenuRequest,
    graph::{Kind, Link, NodeId, OutputType, Pin},
    rust_nodes::RustFunction,
};

mod call_choice;
#[cfg(test)]
mod coverage;
#[cfg(test)]
mod performance;
mod templates;

pub(super) struct NodeMenu {
    anchor: NodeMenuRequest,
    query: String,
    focus: bool,
    pending: Option<Vec<Choice>>,
}

#[derive(Clone)]
enum NodeOrigin {
    New,
    Template(Box<crate::graph::Node>),
    Existing(NodeId),
}

#[derive(Clone)]
struct Choice {
    kind: Kind,
    origin: NodeOrigin,
    function: Option<RustFunction>,
    enum_value: Option<(String, String)>,
    slot: Option<usize>,
}

impl Choice {
    fn copy_of(node: &crate::graph::Node, slot: Option<usize>) -> Self {
        Self {
            kind: node.kind,
            function: None,
            origin: NodeOrigin::Template(Box::new(node.clone())),
            enum_value: None,
            slot,
        }
    }
}

impl Editor {
    pub(super) fn show_node_menu(&mut self, ui: &egui::Ui) {
        self.catalog.poll();
        let http = self.http_canvas();
        let indexing = self.cargo_libraries_busy();
        let indexing_issues = self.library_index_issue_count();
        if let Some(anchor) = self.canvas.menu_request.take() {
            self.node_menu = Some(NodeMenu {
                anchor,
                query: String::new(),
                focus: true,
                pending: None,
            });
        }
        let Some(menu) = &mut self.node_menu else {
            return;
        };
        if let Some(node) = menu.anchor.node {
            self.show_call_menu(ui, node);
            return;
        }
        let source = menu.anchor.from.and_then(|from| {
            self.graph
                .nodes
                .get(&from.node)
                .and_then(|node| OutputType::from_node(node, from.slot))
                .map(|output| output.with_inferred_type(self.rust_files.inferred_type(from.node)))
        });
        if menu.anchor.from.is_some() && source.is_none() {
            self.node_menu = None;
            return;
        }
        let catalog_functions = self
            .graph
            .modules
            .iter()
            .flat_map(|module| &module.functions)
            .chain(self.rust_files.module_calls())
            .chain(
                self.libraries
                    .index
                    .values()
                    .flat_map(|library| &library.functions),
            )
            .chain(
                self.catalog
                    .library()
                    .into_iter()
                    .flat_map(|library| &library.functions),
            );
        let functions = self
            .rust_files
            .local_calls()
            .chain(
                http.is_none()
                    .then_some(catalog_functions)
                    .into_iter()
                    .flatten(),
            )
            .flat_map(|function| {
                std::iter::once((Kind::RustCallExec, function)).chain(
                    function
                        .has_result()
                        .then_some((Kind::RustFunctionResult, function)),
                )
            });
        let mut open = true;
        let choice = Popup::new(
            ui.id().with(("node-picker", menu.pending.is_some())),
            ui.ctx().clone(),
            menu.anchor.screen,
            ui.layer_id(),
        )
        .open_bool(&mut open)
        .close_behavior(if menu.focus {
            PopupCloseBehavior::IgnoreClicks
        } else {
            PopupCloseBehavior::CloseOnClickOutside
        })
        .show(|ui| {
            let choice = menu.content(
                ui,
                source.as_ref(),
                (functions, &self.plugins, http),
                &self.graph,
                &self.rust_files.palette_values(),
                &mut self.pinned_categories,
            );
            if indexing {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Indexing project libraries…");
                });
            }
            if indexing_issues > 0 && ui.button("Library indexing issues · Details…").clicked() {
                self.workspace.open(super::Pane::Libraries);
            }
            choice
        })
        .and_then(|response| response.inner);

        if let Some(choice) = choice {
            let from = menu.anchor.from;
            let position = menu.anchor.position;
            let result = self.insert_choice(from, (position, choice));
            match result {
                Ok(id) => self.canvas.select_only(Some(id)),
                Err(error) => self.report(Err(error)),
            }
            self.node_menu = None;
        } else if !open {
            self.node_menu = None;
        }
    }

    fn show_call_menu(&mut self, ui: &egui::Ui, id: NodeId) {
        let Some(menu) = &mut self.node_menu else {
            return;
        };
        let Some(node) = self.graph.nodes.get(&id) else {
            self.node_menu = None;
            return;
        };
        let mode = node.other_call_mode();
        let mut duplicate = false;
        let mut open = true;
        let pressed = Popup::new(
            ui.id().with("call-mode"),
            ui.ctx().clone(),
            menu.anchor.screen,
            ui.layer_id(),
        )
        .open_bool(&mut open)
        .close_behavior(if std::mem::take(&mut menu.focus) {
            PopupCloseBehavior::IgnoreClicks
        } else {
            PopupCloseBehavior::CloseOnClickOutside
        })
        .show(|ui| {
            duplicate = ui.button("Duplicate node").clicked();
            mode.is_some_and(|kind| {
                ui.button(if kind == Kind::RustCallExec {
                    "Convert to function call"
                } else {
                    "Convert to value"
                })
                .clicked()
            })
        })
        .is_some_and(|response| response.inner);
        if duplicate {
            let [x, y] = node.position;
            let choice = Choice::copy_of(node, None);
            self.node_menu = None;
            match self.insert_choice(None, ([x + 32.0, y + 36.0], choice)) {
                Ok(id) => self.canvas.select_only(Some(id)),
                Err(error) => self.report(Err(error)),
            }
        } else if pressed {
            self.node_menu = None;
            let result = self.graph.switch_call_mode(id);
            if result.is_ok()
                && mode == Some(Kind::RustCallExec)
                && !self
                    .graph
                    .links
                    .iter()
                    .any(|link| link.to == (Pin { node: id, slot: 0 }))
            {
                self.status = "Connect Exec to run this function call.".into();
            }
            self.report(result);
        } else if !open {
            self.node_menu = None;
        }
    }

    fn insert_choice(
        &mut self,
        from: Option<Pin>,
        (position, choice): ([f32; 2], Choice),
    ) -> Result<NodeId> {
        if let NodeOrigin::Existing(id) = choice.origin {
            if let Some((from, slot)) = from.zip(choice.slot) {
                self.graph.connect_with_hint(
                    Link {
                        from,
                        to: Pin { node: id, slot },
                    },
                    self.rust_files.inferred_type(from.node),
                )?;
            }
            self.canvas.focus_node(id);
            return Ok(id);
        }
        let id = self.create_node(choice.kind, position, choice.function)?;
        if let NodeOrigin::Template(template) = choice.origin {
            self.graph.nodes.insert(
                id,
                crate::graph::Node {
                    position,
                    ..*template
                },
            );
        }
        if let Some((path, ty)) = choice.enum_value {
            let node = self
                .graph
                .nodes
                .get_mut(&id)
                .ok_or_else(|| anyhow::anyhow!("Missing enum node"))?;
            node.value = path;
            node.syntax = Some(crate::graph::RustSyntax {
                input_types: Vec::new(),
                title: "Rust path".into(),
                inputs: vec![],
                fragments: vec![],
                variadic: None,
                rust_type: Some(ty),
            });
        }
        if let Some((from, slot)) = from.zip(choice.slot)
            && let Err(error) = self.graph.connect_with_hint(
                Link {
                    from,
                    to: Pin { node: id, slot },
                },
                self.rust_files.inferred_type(from.node),
            )
        {
            self.graph.nodes.remove(&id);
            return Err(error);
        }
        Ok(id)
    }
}

impl NodeMenu {
    fn content<'a>(
        &mut self,
        ui: &mut egui::Ui,
        source: Option<&OutputType<'_>>,
        (functions, plugins, http): (
            impl Iterator<Item = (Kind, &'a RustFunction)>,
            &crate::plugins::Plugins,
            Option<super::http::HttpCanvas>,
        ),
        graph: &crate::graph::Graph,
        enums: &[&crate::canvas::ValueChoices],
        pins: &mut std::collections::BTreeSet<String>,
    ) -> Option<Choice> {
        ui.set_width(305.0);
        if self.pending.is_some() {
            self.focus = false;
            return self.call_choice(ui);
        }
        ui.strong(source.map_or_else(
            || "Add node".into(),
            |source| format!("Connect from {}", source.label),
        ));
        let search = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .hint_text("Find a node…")
                .desired_width(f32::INFINITY),
        );
        if self.focus {
            search.request_focus();
            self.focus = false;
        }
        let query = self.query.to_lowercase();
        egui::ScrollArea::vertical()
            .max_height(330.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let mut grouped = std::collections::BTreeMap::new();
                for (kind, function) in functions {
                    let path = function.path.as_str();
                    let value_mode = kind == Kind::RustFunctionResult;
                    let label = path.to_lowercase();
                    if !label.contains(&query)
                        && !(value_mode && format!("function result · {label}").contains(&query))
                    {
                        continue;
                    }
                    let input = if let Some(source) = source {
                        let Some(pin) = source.input_slot(kind, Some(function)) else {
                            continue;
                        };
                        Some(pin)
                    } else {
                        None
                    };
                    let modes = grouped.entry(path).or_insert([None, None]);
                    modes[usize::from(value_mode)] = Some((kind, Some(function), input));
                }
                let mut tree = NodeTree::default();
                for (path, modes) in grouped {
                    tree.insert(path, modes);
                }
                let enum_matches = http.is_none()
                    && source.is_none()
                    && enums.iter().any(|group| matches_enum(group, &query));
                if enum_matches && let Some(choice) = enum_menu(ui, enums, &query) {
                    return Some(choice);
                }
                let (template_matches, selected) =
                    templates::picker(ui, graph, plugins, source, &query, pins, http);
                if selected.is_some() {
                    return selected;
                }
                if tree.is_empty() && !enum_matches && !template_matches {
                    ui.label("No matching nodes");
                }
                let selected =
                    tree.show(ui, !query.is_empty(), pins, &mut |ui, label, modes| {
                        let Some((kind, function, input)) = modes.iter().flatten().next() else {
                            return false;
                        };
                        let text = input.map_or_else(
                            || label.to_owned(),
                            |(_, name)| format!("{label}  [{name}]"),
                        );
                        ui.push_id(
                            (kind.name(), function.map(|function| function.path.as_str())),
                            |ui| {
                                let badge_kind = if function.is_some() {
                                    Kind::RustCallExec
                                } else {
                                    *kind
                                };
                                super::node_badge::button(ui, &text, (badge_kind, *function))
                                    .on_hover_ui(|ui| {
                                        ui.set_max_width(440.0);
                                        if let Some(function) = function {
                                            crate::docs_ui::function(ui, function, None);
                                        } else {
                                            ui.label(&text);
                                        }
                                    })
                                    .clicked()
                            },
                        )
                        .inner
                    })?;
                let mut choices: Vec<_> = selected
                    .iter()
                    .flatten()
                    .map(|(kind, function, input)| Choice {
                        kind: *kind,
                        function: function.cloned(),
                        origin: NodeOrigin::New,
                        enum_value: None,
                        slot: input.map(|(slot, _)| slot),
                    })
                    .collect();
                if choices.len() == 1 {
                    choices.pop()
                } else {
                    self.pending = Some(choices);
                    self.focus = true;
                    ui.ctx().request_repaint();
                    None
                }
            })
            .inner
    }
}

fn matches_enum(group: &crate::canvas::ValueChoices, query: &str) -> bool {
    group.category.to_lowercase().contains(query)
        || group.prefix.to_lowercase().contains(query)
        || group.ty.to_lowercase().contains(query)
        || group
            .members
            .iter()
            .any(|member| member.to_lowercase().contains(query))
}

fn enum_menu(
    ui: &mut egui::Ui,
    enums: &[&crate::canvas::ValueChoices],
    query: &str,
) -> Option<Choice> {
    let mut groups = enums
        .iter()
        .filter(|group| matches_enum(group, query))
        .peekable();
    groups.peek()?;
    egui::CollapsingHeader::new("Enums and constants")
        .default_open(!query.is_empty())
        .id_salt(("enum-values", !query.is_empty()))
        .show(ui, |ui| {
            for group in groups {
                if ui
                    .selectable_label(false, &group.ty)
                    .on_hover_text(&group.prefix)
                    .clicked()
                {
                    let member = group
                        .members
                        .iter()
                        .find(|m| !query.is_empty() && m.to_lowercase().contains(query))
                        .or_else(|| group.members.first())?;
                    return Some(Choice {
                        kind: Kind::RustSyntax,
                        function: None,
                        slot: None,
                        origin: NodeOrigin::New,
                        enum_value: Some((
                            format!("{}::{member}", group.prefix),
                            if group.category == "Enum"
                                || group.prefix.rsplit("::").next() == Some(group.ty.as_str())
                            {
                                group.prefix.clone()
                            } else {
                                group.ty.clone()
                            },
                        )),
                    });
                }
            }
            None
        })
        .body_returned
        .flatten()
}

impl Editor {
    pub(super) fn node_palette(&mut self, ui: &mut egui::Ui, query: &str) {
        let http = self.http_canvas();
        let (_, template) = templates::picker(
            ui,
            &self.graph,
            &self.plugins,
            None,
            query,
            &mut self.pinned_categories,
            http,
        );
        if let Some(choice) = template.or_else(|| {
            http.is_none()
                .then(|| enum_menu(ui, &self.rust_files.palette_values(), query))
                .flatten()
        }) {
            let point = self.canvas.spawn_point(self.graph.nodes.len());
            match self.insert_choice(None, (point, choice)) {
                Ok(id) => self.canvas.select_only(Some(id)),
                Err(error) => self.report(Err(error)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::catalog::Catalog;
    use crate::rust_nodes::standard::StandardLibrary;
    use anyhow::Context;

    #[test]
    fn module_menu_keeps_pin_filtering_search_and_connections_after_mode_choice() -> Result<()> {
        let ctx = egui::Context::default();
        let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
        ctx.style_mut(|style| style.animation_time = 0.0);
        let text = editor.graph.add(Kind::Text, [0.0, 0.0])?;
        let function = |name: &str, signature: &str| -> Result<_> {
            RustFunction::from_signature(format!("crate::api::{name}"), &syn::parse_str(signature)?)
                .context("Missing function signature")
        };
        editor.catalog = Catalog::Ready(StandardLibrary {
            functions: vec![
                function("echo", "fn echo(value: &str) -> i64")?,
                function("number", "fn number(value: i64) -> i64")?,
                function("later", "fn later(value: &str)")?,
            ],
            types: Default::default(),
        });
        editor.node_menu = Some(NodeMenu {
            anchor: NodeMenuRequest {
                node: None,
                from: Some(Pin {
                    node: text,
                    slot: 0,
                }),
                screen: egui::Pos2::ZERO,
                position: [120.0, 80.0],
            },
            query: "crate::api".into(),
            focus: false,
            pending: None,
        });
        let draw = |editor: &mut Editor, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420.0, 550.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| editor.show_node_menu(ui));
                },
            )
        };
        let find = |output: &egui::FullOutput, label: &str| -> Result<_> {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text)
                        if text.galley.text() == label
                            && shape
                                .clip_rect
                                .contains(text.visual_bounding_rect().center()) =>
                    {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .with_context(|| format!("Missing visible node menu item {label}"))
        };
        let click = |pos| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        draw(&mut editor, vec![]);
        let output = draw(&mut editor, vec![]);
        assert_eq!(output.shapes.iter().filter(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "echo  [value]")).count(), 1);
        assert!(find(&output, "number  [value]").is_err());
        let nodes_before = editor.graph.nodes.len();
        let pos = find(&output, "echo  [value]")?;
        draw(&mut editor, click(pos));
        draw(&mut editor, vec![]);
        let modes = draw(&mut editor, vec![]);
        find(&modes, "Function · Exec")?;
        find(&modes, "Function value")?;
        assert_eq!(editor.graph.nodes.len(), nodes_before);
        let pos = find(&modes, "Back")?;
        draw(&mut editor, click(pos));
        let restored = draw(&mut editor, vec![]);
        find(&restored, "crate::api")?;
        find(&restored, "later  [value]")?;
        let pos = find(&restored, "echo  [value]")?;
        draw(&mut editor, click(pos));
        draw(&mut editor, vec![]);
        let modes = draw(&mut editor, vec![]);
        let pos = find(&modes, "Function · Exec")?;
        draw(&mut editor, click(pos));
        let id = editor
            .canvas
            .selected
            .context("No function call inserted")?;
        assert_eq!(editor.graph.nodes[&id].kind, Kind::RustCallExec);
        assert_eq!(
            editor.graph.nodes[&id]
                .function
                .as_ref()
                .context("Missing call signature")?
                .path,
            "crate::api::echo"
        );
        assert!(editor.graph.links.contains(&Link {
            from: Pin {
                node: text,
                slot: 0
            },
            to: Pin { node: id, slot: 1 }
        }));
        editor.node_menu = Some(NodeMenu {
            anchor: NodeMenuRequest {
                node: None,
                from: Some(Pin {
                    node: text,
                    slot: 0,
                }),
                screen: egui::Pos2::ZERO,
                position: [240.0, 80.0],
            },
            query: "Tuple".into(),
            focus: false,
            pending: None,
        });
        draw(&mut editor, vec![]);
        let menu = draw(&mut editor, vec![]);
        draw(&mut editor, click(find(&menu, "Tuple  [Arg 1]")?));
        let tuple = editor.canvas.selected.context("Missing new tuple")?;
        assert_eq!(editor.graph.nodes[&tuple].name(), "Tuple");
        assert!(editor.graph.links.contains(&Link {
            from: Pin {
                node: text,
                slot: 0
            },
            to: Pin {
                node: tuple,
                slot: 0
            }
        }));
        Ok(())
    }
}
