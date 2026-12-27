use crate::{
    graph::{Kind, Link, Node, Pin, RustSyntax},
    rust_nodes::RustFunction,
};
use anyhow::{Context as _, Result, ensure};

#[derive(Clone)]
pub enum Symbol {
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

impl Symbol {
    pub fn local(binding: &crate::graph::LocalBinding) -> Option<Self> {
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

    pub fn member(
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

    pub fn template(&self, set: bool) -> Result<Node> {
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

impl crate::session::EditorSession {
    pub fn place_symbol(
        &mut self,
        symbol: &Symbol,
        position: [f32; 2],
        set: bool,
        fields: Vec<Symbol>,
        node_size: fn(&Node) -> [f32; 2],
    ) -> Result<crate::graph::NodeId> {
        self.ensure_editable()?;
        let node = symbol.template(set)?;
        let target = node.kind.inputs().len();
        let mut graph = self.graph.clone();
        let id = graph.place(node, position)?;
        if let Symbol::Field {
            source,
            name,
            receiver_type,
            ..
        } = symbol
        {
            let current = fields.into_iter().find(|field| {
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
                let pos = crate::promotion::vacant(
                    node_size,
                    &graph,
                    &read,
                    [position[0] - node_size(&read)[0] - 36., position[1]],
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
        self.graph = graph;
        Ok(id)
    }
}
