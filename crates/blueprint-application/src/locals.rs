use crate::{
    graph::{Graph, Kind, Link, LocalBinding, Node, NodeId, Pin, RustSyntax},
    session::EditorSession,
};
use anyhow::{Context as _, Result, ensure};
pub fn name_taken(graph: &Graph, name: &str, except: Option<NodeId>) -> bool {
    fn unraw(name: &str) -> &str {
        name.strip_prefix("r#").unwrap_or(name)
    }
    let name = unraw(name);
    graph.nodes.iter().any(|(id, n)| {
        n.entry_inputs.iter().any(|p| unraw(&p.name) == name) ||
        (Some(*id) != except && matches!(&n.local_binding, Some(LocalBinding::Named {name: other, ..}) if unraw(other) == name))
    })
}

pub fn create_binding(
    node_size: fn(&Node) -> [f32; 2],
    graph: &mut Graph,
    name: String,
) -> Result<NodeId> {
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
            .map(|n| n.position[1] + node_size(n)[1])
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

pub fn local_initializer_text(node: &Node) -> Option<&str> {
    match node.kind {
        Kind::Literal | Kind::RustExpr => Some(&node.value),
        Kind::RustSyntax | Kind::RustFunctionResult if node.function.is_none() => {
            let syntax = node.syntax.as_ref()?;
            let [source] = syntax.fragments.as_slice() else {
                return None;
            };
            if syntax.inputs.is_empty()
                && syntax.variadic.is_none()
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

pub fn editable_initializer(graph: &Graph, id: NodeId) -> Option<NodeId> {
    let source = graph
        .links
        .iter()
        .find(|l| l.to == (Pin { node: id, slot: 1 }))?
        .from
        .node;
    (graph
        .nodes
        .get(&source)
        .and_then(local_initializer_text)
        .is_some()
        && !graph.links.iter().any(|l| l.to.node == source)
        && graph.links.iter().filter(|l| l.from.node == source).count() == 1)
        .then_some(source)
}

pub fn default_expression(ty: &str) -> Option<&'static str> {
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

impl EditorSession {
    pub fn create_local(&mut self, node_size: fn(&Node) -> [f32; 2]) -> Result<(NodeId, String)> {
        self.ensure_editable()?;
        ensure!(
            self.document
                .as_ref()
                .and_then(|doc| doc.functions.items.get(self.function))
                .is_some_and(|f| f.has_body()),
            "Select a function with a body"
        );
        let mut name = String::from("new_var");
        let mut index = 1;
        while name_taken(&self.graph, &name, None) {
            name = format!("new_var_{index}");
            index += 1;
        }
        let mut graph = self.graph.clone();
        let id = create_binding(node_size, &mut graph, name.clone())?;
        self.graph = graph;
        Ok((id, name))
    }

    pub fn local_has_shadow(&self, id: NodeId) -> bool {
        matches!(self.graph.nodes.get(&id).and_then(|node| node.local_binding.as_ref()),Some(LocalBinding::Named{name,..}) if name_taken(&self.graph,name,Some(id)))
    }
    pub fn update_local(
        &mut self,
        id: NodeId,
        ty: String,
        is_mutable: bool,
        initializer: Option<(NodeId, String)>,
        owners: Option<&std::collections::BTreeMap<NodeId, NodeId>>,
    ) -> Result<String> {
        self.ensure_editable()?;
        let ty = ty.as_str();
        if !ty.is_empty() {
            syn::parse_str::<syn::Type>(ty).context("Invalid variable type")?;
        }
        let mut graph = self.graph.clone();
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
                        title: "Result · String::new".into(),
                        inputs: Vec::new(),
                        input_types: Vec::new(),
                        fragments: vec![value.into()],
                        variadic: None,
                        rust_type: None,
                    });
                } else {
                    node.kind = if matches!(parsed, syn::Expr::Lit(_)) {
                        Kind::Literal
                    } else {
                        Kind::RustExpr
                    };
                    node.value = value.to_owned();
                    node.syntax = None;
                }
            }
        }
        let ambiguous = name_taken(&graph, &name, Some(id));
        let declaration = id;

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
                    && owners.and_then(|index| index.get(&id).copied()) != Some(declaration)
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
        self.graph = graph;
        Ok(name)
    }
}
