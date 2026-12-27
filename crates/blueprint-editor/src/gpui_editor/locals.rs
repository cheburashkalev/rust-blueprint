use super::{
    ClosePopup, ConfirmForm, Editor, Save,
    dock::Pane,
    input::{Change, TextInput},
    inspector::{Properties, checkbox, property},
};
use crate::graph::{Graph, Kind, Link, LocalBinding, Node, NodeId, Pin, RustSyntax};
use anyhow::{Context as _, Result, ensure};
use gpui::{Context, Div, Entity, Focusable, Subscription, Window, div, prelude::*, px, rgb};

pub(super) struct LocalName {
    pub id: NodeId,
    existing: bool,
    input: Entity<TextInput>,
    error: Option<(String, String)>,
    _blur: Subscription,
    _typing: Subscription,
}

pub(super) struct LocalProperties {
    id: NodeId,
    ty: Entity<TextInput>,
    initializer: Option<(NodeId, Entity<TextInput>)>,
    mutable: bool,
}

pub(super) fn name_taken(graph: &Graph, name: &str, except: Option<NodeId>) -> bool {
    fn unraw(name: &str) -> &str {
        name.strip_prefix("r#").unwrap_or(name)
    }
    let name = unraw(name);
    graph.nodes.iter().any(|(id, n)| {
        n.entry_inputs.iter().any(|p| unraw(&p.name) == name) ||
        (Some(*id) != except && matches!(&n.local_binding, Some(LocalBinding::Named {name: other, ..}) if unraw(other) == name))
    })
}

fn create_binding(graph: &mut Graph, name: String) -> Result<NodeId> {
    let (&start, entry) = graph
        .nodes
        .iter()
        .find(|(_, n)| n.kind == Kind::Start)
        .context("Missing function entry")?;
    let x = entry.position[0];
    let y = if graph.nodes.len() == 1 {
        entry.position[1]
    } else {
        graph
            .nodes
            .values()
            .map(|n| n.position[1] + super::canvas::node_size(n)[1])
            .fold(entry.position[1], f32::max)
            + 36.
    };
    let start = Pin {
        node: start,
        slot: 0,
    };
    let next = graph.links.iter().find(|l| l.from == start).map(|l| l.to);
    let id = graph.add(Kind::RustLet, [x + 264., y])?;
    let initial = graph.add(Kind::Literal, [x, y + 106.])?;
    graph
        .nodes
        .get_mut(&id)
        .context("Missing local")?
        .local_binding = Some(LocalBinding::Named {
        name,
        rust_type: "bool".into(),
        mutable: false,
        by_ref: false,
    });
    graph
        .nodes
        .get_mut(&initial)
        .context("Missing initializer")?
        .value = "false".into();
    let exec = Pin { node: id, slot: 0 };
    graph.connect(Link {
        from: start,
        to: exec,
    })?;
    if let Some(to) = next {
        graph.connect(Link { from: exec, to })?;
    }
    graph.connect(Link {
        from: Pin {
            node: initial,
            slot: 0,
        },
        to: Pin { node: id, slot: 1 },
    })?;
    Ok(id)
}

fn local_initializer_text(node: &Node) -> Option<&str> {
    match node.kind {
        Kind::Literal | Kind::RustExpr => Some(&node.value),
        Kind::RustSyntax | Kind::RustFunctionResult if node.function.is_none() => {
            let syntax = node.syntax.as_ref()?;
            let [source] = syntax.fragments.as_slice() else { return None };
            if syntax.inputs.is_empty() && syntax.variadic.is_none()
                && Node::string_new_ident(&syn::parse_str(source).ok()?).is_some()
            {
                Some(source)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn editable_initializer(graph: &Graph, id: NodeId) -> Option<NodeId> {
    let source = graph
        .links
        .iter()
        .find(|l| l.to == (Pin { node: id, slot: 1 }))?
        .from
        .node;
    (graph
        .nodes
        .get(&source)
        .and_then(local_initializer_text).is_some()
        && !graph.links.iter().any(|l| l.to.node == source)
        && graph.links.iter().filter(|l| l.from.node == source).count() == 1)
        .then_some(source)
}

pub(super) fn default_expression(ty: &str) -> Option<&'static str> {
    Some(match ty.trim().replace(' ', "").as_str() {
        "bool" => "false",
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128"
        | "usize" => "0",
        "f32" | "f64" => "0.0",
        "String" => "String::new()",
        "&str" | "&'astr" | "&'staticstr" => r#""""#,
        "char" => "'\\0'",
        "()" => "()",
        "Vec<String>" => "Vec::new()",
        "serde_json::Value" => "serde_json::Value::Null",
        _ => return None,
    })
}

impl Editor {
    pub(super) fn select_local(&mut self, id: NodeId, naming: bool) {
        self.panel.outline = None;
        self.selected = Some(id);
        self.canvas_state.selection.clear();
        self.reveal_symbol_details(naming);
    }

    pub(super) fn reveal_symbol_details(&mut self, naming: bool) {
        let dock = &self.settings.dock;
        if !naming
            || self.floating.contains_key(&Pane::Blueprint)
            || dock.zone(Pane::Details) != dock.zone(Pane::Blueprint)
        {
            self.reveal_pane(Pane::Details);
        }
    }

    pub(super) fn create_local(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(
            self.session.document
                .as_ref()
                .and_then(|d| d.functions.items.get(self.session.function))
                .is_some_and(|f| f.has_body()),
            "Select a function with a body"
        );
        self.commit_local_name(cx)?;
        let mut name = String::from("new_var");
        let mut index = 1;
        while name_taken(&self.session.graph, &name, None) {
            name = format!("new_var_{index}");
            index += 1;
        }
        let mut graph = self.session.graph.clone();
        let id = create_binding(&mut graph, name.clone())?;
        self.session.graph = graph;
        self.changed();
        self.select_local(id, true);
        self.sidebar.closed_sections.remove("Local variables");
        self.sidebar
            .symbol_filter
            .field("Search symbols", cx)
            .update(cx, |field, cx| field.set_value("", cx));
        self.sidebar.outline_scroll.scroll_to_bottom();
        self.start_local_name(id, name, false, window, cx)
    }

    pub(super) fn start_local_name(
        &mut self,
        id: NodeId,
        name: String,
        existing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let input = cx.new(|cx| TextInput::new(name, cx));
        let handle = input.read(cx).focus_handle(cx);
        let blur = cx.on_blur(&handle, window, move |e, _, cx| {
            if e.panel
                .local_name
                .as_ref()
                .is_some_and(|edit| edit.id == id)
            {
                if let Err(err) = e.commit_local_name(cx) {
                    e.status = err.to_string();
                    e.panel.local_name = None;
                }
                cx.notify();
            }
        });
        let typing = cx.subscribe(&input, |_, _, _: &Change, cx| cx.notify());
        input.update(cx, |field, cx| field.focus_and_select_all(window, cx));
        self.panel.local_name = Some(LocalName {
            id,
            existing,
            input,
            error: None,
            _blur: blur,
            _typing: typing,
        });
        cx.notify();
        Ok(())
    }

    fn commit_local_name(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let Some(edit) = &self.panel.local_name else {
            return Ok(());
        };
        let name = edit.input.read(cx).value().trim();
        if edit.existing {
            let target = super::outline::RenameTarget::Local(edit.id);
            let name = name.to_owned();
            self.rename_outline_target(&target, &name, cx)?;
            self.panel.local_name = None;
            return Ok(());
        }
        let ident =
            syn::parse_str::<syn::Ident>(name).context("Enter a valid Rust variable name")?;
        ensure!(ident.to_string() == name, "Enter just the variable name");
        ensure!(
            !name_taken(&self.session.graph, name, Some(edit.id)),
            "This name is already used in this function"
        );
        let binding = self.session
            .graph
            .nodes
            .get_mut(&edit.id)
            .and_then(|n| n.local_binding.as_mut());
        if let Some(LocalBinding::Named { name: old, .. }) = binding {
            *old = name.to_owned();
            self.changed();
        }
        self.panel.local_name = None;
        Ok(())
    }

    pub(super) fn local_name_row(&self, edit: &LocalName, cx: &mut Context<Self>) -> Div {
        div()
            .key_context("ProjectForm")
            .flex()
            .flex_col()
            .px_1()
            .bg(rgb(0x294b62))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().text_color(rgb(0x82c9a0)).child("●"))
                    .child(div().flex_1().min_w_0().child(edit.input.clone())),
            )
            .children(
                edit.error
                    .as_ref()
                    .filter(|(value, _)| value == edit.input.read(cx).value())
                    .map(|(_, msg)| div().text_size(px(11.)).child(msg.clone())),
            )
            .on_action(cx.listener(|e, _: &ConfirmForm, w, cx| e.finish_local_name(false, w, cx)))
            .on_action(cx.listener(|e, _: &Save, w, cx| e.finish_local_name(true, w, cx)))
            .on_action(cx.listener(|e, _: &ClosePopup, w, cx| {
                e.panel.local_name = None;
                w.focus(&e.focus, cx);
                cx.stop_propagation();
                cx.notify();
            }))
    }

    fn finish_local_name(&mut self, save: bool, w: &mut Window, cx: &mut Context<Self>) {
        match self.commit_local_name(cx) {
            Ok(()) => {
                if let Some(id) = self.selected {
                    self.select_local(id, false);
                }
                w.focus(&self.focus, cx);
                if save {
                    self.save_current();
                }
            }
            Err(error) => {
                if let Some(edit) = &mut self.panel.local_name {
                    edit.error = Some((edit.input.read(cx).value().to_owned(), error.to_string()));
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn local_details(
        &mut self,
        id: NodeId,
        name: &str,
        ty: &str,
        mutable: bool,
        cx: &mut Context<Self>,
    ) -> Properties {
        let initializer = self.session
            .graph
            .links
            .iter()
            .find(|l| l.to == (Pin { node: id, slot: 1 }))
            .map(|l| l.from.node);
        let editable = editable_initializer(&self.session.graph, id);
        if self
            .panel
            .local_properties
            .as_ref()
            .is_none_or(|p| p.id != id || p.initializer.as_ref().map(|i| i.0) != editable)
        {
            self.panel.local_properties = Some(LocalProperties {
                id,
                ty: property(ty.to_owned(), Self::apply_local_properties, cx),
                mutable,
                initializer: editable.map(|source| {
                    (
                        source,
                        property(
                            local_initializer_text(&self.session.graph.nodes[&source]).unwrap_or_default().to_owned(),
                            Self::apply_local_properties,
                            cx,
                        ),
                    )
                }),
            });
        }
        let visible_name = self
            .panel
            .local_name
            .as_ref()
            .filter(|edit| edit.id == id)
            .map_or(name, |edit| edit.input.read(cx).value());
        let mut sheet = Properties::default();
        let group = sheet.group("Variable");
        self.rename_property(group, "Variable name", visible_name);
        if let Some(props) = &self.panel.local_properties {
            group.row(
                "Variable type",
                self.type_choices_in(props.ty.clone(), Some("Infer from value"), self.session.document.as_ref().and_then(|d|d.functions.items.get(self.session.function)).map_or(&[][..],|f|f.module_path()),super::picker::TypeScope::Body,cx),
            );
            group.row(
                "Mutable",
                checkbox("local-mutable", props.mutable).on_click(cx.listener(|e, _, _, cx| {
                    if let Some(props) = &mut e.panel.local_properties {
                        props.mutable = !props.mutable;
                    }
                    let result = e.apply_local_properties(cx);
                    e.property_result(result, cx);
                })),
            );
            let defaults = sheet.group("Default Value");
            if let Some((_, field)) = &props.initializer {
                defaults.row("Initial value", field.clone());
            } else {
                defaults.value(
                    "Initial value",
                    initializer
                        .and_then(|n| self.session.graph.nodes.get(&n))
                        .map_or_else(|| "Unconnected".into(), |n| n.display_name().into_owned()),
                );
            }
        }
        self.usage_rows(&mut sheet, id, cx);
        sheet
    }

    fn apply_local_properties(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let p = self
            .panel
            .local_properties
            .as_ref()
            .context("Select a variable")?;
        let initializer = p
            .initializer
            .as_ref()
            .map(|(id, f)| (*id, f.read(cx).value().trim().to_owned()));
        self.update_local(
            p.id,
            p.ty.read(cx).value().trim().to_owned(),
            p.mutable,
            initializer,
        )?;
        if let Some((source, field)) = self
            .panel
            .local_properties
            .as_ref()
            .and_then(|p| p.initializer.as_ref())
        {
            let saved = local_initializer_text(&self.session.graph.nodes[source]).unwrap_or_default();
            if field.read(cx).value() != saved {
                field.update(cx, |f, cx| f.set_value(saved.to_owned(), cx));
            }
        }
        Ok(())
    }

    pub(super) fn outline_local_type(
        &mut self,
        id: NodeId,
        ty: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some(LocalBinding::Named { mutable, .. }) = self.session
            .graph
            .nodes
            .get(&id)
            .and_then(|n| n.local_binding.as_ref())
        else {
            anyhow::bail!("Variable no longer exists")
        };
        let initializer = editable_initializer(&self.session.graph, id)
            .map(|source| (source, local_initializer_text(&self.session.graph.nodes[&source]).unwrap_or_default().to_owned()));
        self.update_local(id, ty.to_owned(), *mutable, initializer.clone())?;
        self.select_local(id, false);
        if let Some(p) = &self.panel.local_properties
            && p.id == id
        {
            p.ty.update(cx, |f, cx| f.set_value(ty.to_owned(), cx));
            if let Some((source, old)) = initializer
                && let Some((_, field)) = &p.initializer
                && field.read(cx).value() == old
            {
                field.update(cx, |f, cx| {
                    f.set_value(local_initializer_text(&self.session.graph.nodes[&source]).unwrap_or_default().to_owned(), cx)
                });
            }
        }
        Ok(())
    }

    fn update_local(
        &mut self,
        id: NodeId,
        ty: String,
        is_mutable: bool,
        initializer: Option<(NodeId, String)>,
    ) -> Result<()> {
        let ty = ty.as_str();
        if !ty.is_empty() {
            syn::parse_str::<syn::Type>(ty).context("Invalid variable type")?;
        }
        let mut graph = self.session.graph.clone();
        let Some(LocalBinding::Named {
            name,
            rust_type,
            mutable,
            ..
        }) = graph
            .nodes
            .get_mut(&id)
            .and_then(|n| n.local_binding.as_mut())
        else {
            anyhow::bail!("Variable no longer exists")
        };
        *mutable = is_mutable;
        let old_type = rust_type.clone();
        *rust_type = ty.into();
        let name = name.clone();
        if let Some((source, initial)) = initializer {
            let node = graph
                .nodes
                .get_mut(&source)
                .context("Missing initializer")?;
            let prior = local_initializer_text(node).unwrap_or_default();
            let value = if ty != old_type
                && initial == prior
                && default_expression(&old_type) == Some(initial.as_str())
            {
                default_expression(ty).unwrap_or(&initial)
            } else {
                &initial
            };
            let parsed = syn::parse_str::<syn::Expr>(value).context("Invalid initial value")?;
            if prior != value {
                if Node::is_absolute_std_string_new(&parsed) {
                    node.use_empty_string(value.to_owned());
                } else if Node::string_new_ident(&parsed).is_some() {
                    // Even before rust-analyzer proves it is std's constructor,
                    // this is a zero-argument call, never a generic Rust expression pin.
                    node.kind = Kind::RustFunctionResult;
                    node.value = value.into();
                    node.syntax = Some(RustSyntax {
                        title: "Result · String::new".into(), inputs: Vec::new(), input_types: Vec::new(),
                        fragments: vec![value.into()], variadic: None, rust_type: None,
                    });
                } else {
                    node.kind = if matches!(parsed, syn::Expr::Lit(_)) { Kind::Literal } else { Kind::RustExpr };
                    node.value = value.to_owned();
                    node.syntax = None;
                }
            }

        }
        let ambiguous = name_taken(&graph, &name, Some(id));
        let declaration = id;
        if ambiguous {
            self.prepare_source_view();
        }
        let mut affected = std::collections::BTreeSet::from([id]);
        for (&id, n) in &mut graph.nodes {
            if let Some(s) = &mut n.syntax
                && ((n.kind == Kind::RustSyntax
                    && s.title == format!("Get · {name}")
                    && n.value == name)
                    || (n.kind == Kind::VariableSet
                        && s.fragments.first() == Some(&format!("{name} = "))))
            {
                if ambiguous
                    && self.local_index().and_then(|index| index.owner(id)) != Some(declaration)
                {
                    continue;
                }
                s.rust_type = (!ty.is_empty()).then(|| ty.to_owned());
                affected.insert(id);
            }
        }
        for &wire in &graph.links {
            if affected.contains(&wire.from.node) || affected.contains(&wire.to.node) {
                graph
                    .check_link(wire)
                    .context("Variable type is incompatible with a connected pin")?;
            }
        }
        self.session.graph = graph;
        self.changed();
        self.status = format!("Updated variable {name}");
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::super::{Settings, document::Document};
    use super::*;
    use gpui::{AnyWindowHandle, KeyBinding, Keystroke, WindowOptions};


    #[test]
    #[ignore = "uses native GPUI and rust-analyzer for the local-variable type picker"]
    fn empty_string_default_when_a_new_variable_changes_type() -> Result<()> {
        let dir = tempfile::tempdir()?;
        crate::project::write_project("fn main() {}\n", dir.path(), &Default::default())?;
        let path = dir.path().join("src/main.rs");
        super::super::run_window_test(
            |cx| cx.open_window(WindowOptions {show:false, focus:false, ..Default::default()},
                |w,cx| cx.new(|cx|Editor::new(w,cx))),
            move |cx,handle| {
                handle.update(cx,|e,_,cx| -> Result<()> {
                    e.install_document(Document::open(&path)?,Some(0))?;
                    let local = create_binding(&mut e.session.graph,"frame".into())?;
                    e.record_change("Create test variable",Vec::new());
                    let initial=editable_initializer(&e.session.graph,local).context("editable default")?;
                    e.outline_local_type(local,"String",cx)?;
                    assert_ne!(e.session.graph.nodes[&initial].kind,Kind::RustExpr);
                    assert_eq!(e.session.graph.nodes[&initial].pin_count(false),0);
                    e.refresh_pin_analysis(cx);
                    let limit=std::time::Instant::now()+std::time::Duration::from_secs(65);
                    while e.pin_analysis_busy() {
                        e.poll_pin_analysis();
                        anyhow::ensure!(std::time::Instant::now()<limit,"analyzer timeout");
                        std::thread::sleep(std::time::Duration::from_millis(15));
                    }
                    let n=&e.session.graph.nodes[&initial];
                    assert_eq!(n.name(),"Empty String");
                    assert_eq!(n.pin_declared_type(0,true),Some("String"));
                    assert!(e.session.live_source()?.contains("let frame: String = String::new();"));
                    e.outline_local_type(local,"bool",cx)?;
                    assert_eq!(e.session.graph.nodes[&initial].value,"false");
                    assert!(e.session.graph.nodes[&initial].syntax.is_none());
                    Ok(())
                })??;
                Ok(())
            }
        )
    }

    #[test]
    #[ignore = "uses the native Windows GPUI renderer"]
    fn create_name_inspect_save_and_undo_in_one_function() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("main.rs");
        std::fs::write(
            &path,
            "fn check(new_var: bool) -> bool { let taken = new_var; taken }\nfn other() {}\n",
        )?;
        let doc = Document::open(&path)?;
        super::super::run_window_test(
            move |cx| {
                cx.bind_keys([KeyBinding::new("enter", ConfirmForm, Some("ProjectForm"))]);
                cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |w, cx| {
                        cx.new(|cx| {
                            let mut e = Editor::new(w, cx);
                            e.settings = Settings::default();
                            e
                        })
                    },
                )
            },
            move |cx, handle| {
                let (id, before) = handle.update(cx, |e, w, cx| -> Result<_> {
                    e.install_document(doc, Some(0))?;
                    let before = e.session.graph.clone();
                    e.settings.right = false;
                    e.sidebar.closed_sections.insert("Local variables");
                    e.create_local(w, cx)?;
                    let edit = e
                        .panel
                        .local_name
                        .as_ref()
                        .context("missing inline editor")?;
                    assert!(
                        e.settings.right && !e.sidebar.closed_sections.contains("Local variables")
                    );
                    assert_eq!(edit.input.read(cx).value(), "new_var_1");
                    assert_eq!(e.selected, Some(edit.id));
                    Ok((edit.id, before))
                })??;
                let window = AnyWindowHandle::from(handle);
                let type_keys = |keys: &[&'static str], cx: &mut gpui::App| -> Result<()> {
                    window.update(cx, |_, w, cx| -> Result<()> {
                        w.draw(cx).clear(cx);
                        for key in keys {
                            w.dispatch_keystroke(Keystroke::parse(key)?, cx);
                        }
                        Ok(())
                    })?
                };
                type_keys(&["t", "a", "k", "e", "n", "enter"], cx)?;
                let edit = handle
                    .read(cx)?
                    .panel
                    .local_name
                    .as_ref()
                    .context("duplicate accepted")?;
                assert!(edit.error.is_some());
                super::super::input::init(cx);
                type_keys(&["ctrl-a", "f", "l", "a", "g", "enter"], cx)?;
                handle.update(cx, |e, w, cx| -> Result<()> {
                    assert!(e.panel.local_name.is_none());
                    assert!(e.session.live_source()?.contains("let flag: bool = false;"));
                    let props = e
                        .panel
                        .local_properties
                        .as_mut()
                        .context("missing local Details")?;
                    assert_eq!(props.id, id);
                    props.ty.update(cx, |f, cx| f.set_value("i64", cx));
                    props.mutable = true;
                    props
                        .initializer
                        .as_ref()
                        .context("missing initializer")?
                        .1
                        .update(cx, |f, cx| f.set_value("42", cx));
                    e.apply_local_properties(cx)?;
                    assert!(e.session.live_source()?.contains("let mut flag: i64 = 42;"));
                    e.save_current();
                    assert_eq!(Document::open(&path)?.select_graph(0)?, e.session.graph);
                    assert!(std::fs::read_to_string(&path)?.contains("fn other() {}"));
                    let saved = e.session.graph.clone();
                    e.create_local(w, cx)?;
                    e.history(false);
                    assert_eq!(e.session.graph, saved);
                    e.history(false);
                    e.history(false);
                    e.history(false);
                    assert_eq!(e.session.graph, before);
                    Ok(())
                })??;
                Ok(())
            },
        )
    }
}
