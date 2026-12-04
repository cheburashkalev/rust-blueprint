use crate::{
    graph::{Kind, Node, RustSyntax},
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
    Macro(RustSyntax),
    Constructor(RustSyntax),
}

impl Render for Symbol {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let title = match self {
            Self::Call(call) => call.path.clone(),
            Self::Value { name, .. } => name.clone(),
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
            Self::Macro(syntax) => (Kind::RustInvoke, Some(syntax.clone()), String::new()),
            Self::Constructor(syntax) => (Kind::RustSyntax, Some(syntax.clone()), String::new()),
            Self::Value { name, ty, mutable } => {
                syn::parse_str::<syn::ExprPath>(name).context("Invalid variable path")?;
                ensure!(!set || *mutable, "Set requires a mutable local variable");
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
        Ok(node)
    }
}
