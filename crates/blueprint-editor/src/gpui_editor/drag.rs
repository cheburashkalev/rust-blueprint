use crate::{
    graph::{Kind, Link, Node, Pin, RustSyntax},
    rust_nodes::RustFunction,
};
use anyhow::{Context as _, Result, ensure};
use gpui::{AppContext, Context, Div, IntoElement, Render, Stateful, Window, div, prelude::*, rgb};

#[derive(Clone)]
pub(crate) enum Symbol {
    Call(RustFunction),
    Value {
        name: String,
        ty: Option<String>,
        mutable: bool,
    },
    Field {
        name: String,
        source: Pin,
        receiver_type: String,
        read: Box<Node>,
        write: Option<Box<Node>>,
    },
    Macro(RustSyntax),
    Constructor(RustSyntax),
}

impl Render for Symbol {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let title = match self {
            Self::Call(call) => call.path.clone(),
            Self::Value { name, .. } | Self::Field { name, .. } => name.clone(),
            Self::Macro(syntax) | Self::Constructor(syntax) => syntax.title.clone(),
        };
        div()
            .p_2()
            .bg(rgb(0x303944))
            .text_color(rgb(0xe2e6eb))
            .child(title)
    }
}

pub(crate) fn symbol_row(row: Stateful<Div>, payload: Symbol) -> Stateful<Div> {
    row.cursor_grab()
        .on_drag(payload, |symbol: &Symbol, _, _, cx| {
            cx.new(|_| symbol.clone())
        })
}

impl Symbol {
    pub(in crate::gpui_editor) fn local(binding: &crate::graph::LocalBinding) -> Option<Self> {
        let crate::graph::LocalBinding::Named {
            name,
            rust_type,
            mutable,
            ..
        } = binding
        else {
            return None;
        };
        Some(Self::Value {
            name: name.clone(),
            ty: (!rust_type.is_empty()).then(|| rust_type.clone()),
            mutable: *mutable,
        })
    }

    pub(in crate::gpui_editor) fn member(
        member: &crate::project::reverse::Member,
        caller: &crate::project::reverse::Function,
        source: &str,
    ) -> Option<Self> {
        use crate::project::reverse::MemberKind;
        match member.kind {
            MemberKind::Constant | MemberKind::Static if member.readable_from(caller) => {
                Some(Self::Value {
                    name: member.value_path(caller),
                    ty: member.rust_type.clone(),
                    mutable: false,
                })
            }
            MemberKind::Constant | MemberKind::Static => None,
            MemberKind::Macro => member
                .macro_invocation(caller, source)
                .ok()
                .map(Self::Macro),
        }
    }

    pub(in crate::gpui_editor) fn template(&self, set: bool) -> Result<Node> {
        let (kind, syntax, value) = match self {
            Self::Call(call) => return Ok(Node::call(call.clone())),
            Self::Field {
                name,
                read,
                write,
                receiver_type,
                ..
            } => {
                if !set {
                    return Ok((**read).clone());
                }
                return write.as_deref().cloned().with_context(|| {
                    if matches!(syn::parse_str::<syn::Type>(receiver_type),Ok(syn::Type::Reference(r)) if r.mutability.is_none()){
                        format!("Cannot set {name} through {receiver_type}. A shared reference is read-only. Use &mut for this receiver.")
                    }else{
                        format!("Cannot set {name}. The receiver {receiver_type} needs a mutable binding or &mut access.")
                    }
                });
            }
            Self::Macro(syntax) => (Kind::RustInvoke, Some(syntax.clone()), String::new()),
            Self::Constructor(syntax) => (Kind::RustSyntax, Some(syntax.clone()), String::new()),
            Self::Value { name, ty, mutable } => {
                syn::parse_str::<syn::ExprPath>(name).context("Invalid variable path")?;
                if set && !*mutable {
                    if let Some(ty) = ty
                        && ty.starts_with('&')
                    {
                        anyhow::bail!(
                            "Cannot assign to {name}. Its binding is immutable ({ty}). Declare the binding with let mut to reassign it."
                        );
                    }
                    anyhow::bail!(
                        "Cannot assign to {name}. Set requires a mutable local variable."
                    );
                }
                let syntax = RustSyntax {
                    input_types: Vec::new(),
                    title: format!("{} · {name}", if set { "Set" } else { "Get" }),
                    inputs: if set { vec!["Value".into()] } else { vec![] },
                    fragments: if set {
                        vec![format!("{name} = "), ";".into()]
                    } else {
                        vec![]
                    },
                    variadic: None,
                    rust_type: ty.clone(),
                };
                (
                    if set {
                        Kind::VariableSet
                    } else {
                        Kind::RustSyntax
                    },
                    Some(syntax),
                    if set { String::new() } else { name.clone() },
                )
            }
        };
        let mut node = Node::new(kind);
        node.syntax = syntax;
        node.value = value;
        if let Self::Constructor(syntax) = self {
            node.struct_type = syntax.rust_type.clone().unwrap_or_default();
        }
        Ok(node)
    }
}

pub(super) struct DropChoice {
    symbol: Symbol,
    position: [f32; 2],
}

impl super::Editor {
    pub(super) fn drop_symbol(
        &mut self,
        symbol: &Symbol,
        position: [f32; 2],
        ctrl: bool,
        alt: bool,
    ) {
        self.clear_wire();
        self.canvas_state.context = None;
        self.canvas_state.symbol_drop = None;
        self.canvas_state.error = None;
        if matches!(symbol, Symbol::Field { .. } | Symbol::Value { .. }) && ctrl == alt {
            self.canvas_state.symbol_drop = Some(DropChoice {
                symbol: symbol.clone(),
                position,
            });
            return;
        }
        if let Err(err) = self.place_symbol(symbol, position, alt) {
            self.canvas_state.error = Some(err.to_string());
        }
    }

    fn place_symbol(&mut self, symbol: &Symbol, position: [f32; 2], set: bool) -> Result<()> {
        let node = symbol.template(set)?;
        let target = node.kind.inputs().len();
        let mut graph = self.session.graph.clone();
        let id = graph.place(node, position)?;
        if let Symbol::Field {
            source,
            name,
            receiver_type,
            ..
        } = symbol
        {
            let current = self.draggable_fields().into_iter().find(|field| {
                matches!(field,Symbol::Field{source:p,name:n,receiver_type:ty,..} if p==source && n==name && ty==receiver_type)
            }).context("Field or receiver changed. Drag it again.")?;
            ensure!(
                current.template(set)? == symbol.template(set)?,
                "Field type changed. Drag it again."
            );
            let receiver = graph
                .nodes
                .get(&source.node)
                .context("Missing field receiver")?;
            let from = if receiver.kind == Kind::Start {
                *source
            } else {
                let read = receiver
                    .local_binding
                    .as_ref()
                    .and_then(Symbol::local)
                    .context("Local no longer exists")?
                    .template(false)?;
                let pos = super::promote::vacant(
                    &graph,
                    &read,
                    [position[0] - super::node_size(&read)[0] - 36., position[1]],
                );
                Pin {
                    node: graph.place(read, pos)?,
                    slot: 0,
                }
            };
            graph.connect(Link {
                from,
                to: Pin {
                    node: id,
                    slot: target,
                },
            })?;
        }
        self.session.graph = graph;
        self.selected = Some(id);
        self.canvas_state.selection.clear();
        self.record_change(if set { "Place Set" } else { "Place node" }, Vec::new());
        Ok(())
    }

    pub(super) fn symbol_drop_menu(&self, cx: &mut Context<Self>) -> Div {
        use gpui::{MouseButton, px};
        let Some(choice) = &self.canvas_state.symbol_drop else {
            return div();
        };
        let name = match &choice.symbol {
            Symbol::Field { name, .. } | Symbol::Value { name, .. } => name.clone(),
            _ => return div(),
        };
        let width = self.bounds[0].min(320.);
        let mut menu = div()
            .absolute()
            .occlude()
            .rounded_md()
            .shadow_lg()
            .w(px(width))
            .p_2()
            .bg(rgb(0x262c34))
            .left(px((choice.position[0] * self.zoom + self.pan[0])
                .clamp(0., (self.bounds[0] - width).max(0.))))
            .top(px((choice.position[1] * self.zoom + self.pan[1])
                .clamp(0., (self.bounds[1] - 190.).max(0.))))
            .text_size(px(13.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().truncate().text_color(rgb(0x9fb9da)).child(name));
        for (id, caption, set) in [
            ("drop-get", "Get    ·    Ctrl", false),
            ("drop-set", "Set    ·    Alt", true),
        ] {
            let row = div().id(id).p_1().rounded_sm().child(caption);
            if let Err(error) = choice.symbol.template(set) {
                menu = menu
                    .child(row.text_color(rgb(0x939da9)))
                    .child(div().text_color(rgb(0xf0bd91)).child(error.to_string()));
            } else {
                menu = menu.child(
                    row.cursor_pointer()
                        .hover(|d| d.bg(rgb(0x40556b)))
                        .on_click(cx.listener(move |e, _, w, cx| {
                            if let Some(drop) = e.canvas_state.symbol_drop.take() {
                                e.drop_symbol(&drop.symbol, drop.position, !set, set);
                            }
                            w.focus(&e.focus, cx);
                            cx.notify();
                        })),
                );
            }
        }
        menu
    }
}
#[cfg(all(test, windows))]
#[path = "drag_tests.rs"]
mod tests;
