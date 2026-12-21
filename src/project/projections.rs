//! Resolve aggregate pins in the module that will emit the Rust expression.
use super::{
    custom_types::TypeDefinition,
    reverse::Functions,
    rust_modules::limit_scope,
    type_resolution::{self, Access},
};
use crate::graph::{Graph, Kind, Link, Node, NodeId, OutputType, Pin, RustSyntax, StructFieldPin};
use anyhow::{Context, Result, ensure};
use quote::ToTokens;
use syn::{GenericArgument, PathArguments, Type, visit_mut::VisitMut};

pub(crate) struct Shape {
    pub name: String,
    pub fields: Vec<StructFieldPin>,
    pub protected: bool,
    constructor: Option<String>,
    named: bool,
}

impl Shape {
    pub fn projections(&self) -> Vec<StructFieldPin> {
        let mut fields = self.fields.clone();
        for f in &mut fields {
            if self.protected && !type_resolution::is_copy(&f.rust_type) {
                f.borrow = true;
                f.rust_type = format!("&{}", f.rust_type);
            }
        }
        fields
    }

    pub fn make(&self) -> Option<Node> {
        let path = self.constructor.as_ref()?;
        let tuple = path.is_empty();
        let mut syntax = RustSyntax {
            title: format!("Make {}", self.name),
            inputs: vec![],
            input_types: vec![],
            fragments: vec![],
            variadic: None,
            rust_type: Some(self.name.clone()),
        };
        let mut text = format!("{path}{}", if self.named { " { " } else { "(" });
        for f in &self.fields {
            if !syntax.inputs.is_empty() {
                text.push_str(", ");
            }
            if self.named {
                text.push_str(&format!("{}: ", f.name));
            }
            syntax.inputs.push(f.name.clone());
            syntax.input_types.push(f.rust_type.clone());
            syntax.fragments.push(std::mem::take(&mut text));
        }
        if tuple && self.fields.len() == 1 {
            text.push(',');
        }
        text.push_str(if self.named { " }" } else { ")" });
        syntax.fragments.push(text);
        let mut node = Node::new(Kind::RustSyntax);
        node.syntax = Some(syntax);
        Some(node)
    }
}

fn pin(name: String, ty: &Type) -> StructFieldPin {
    StructFieldPin {
        name,
        rust_type: ty.to_token_stream().to_string(),
        selected: false,
        borrow: false,
    }
}

struct Types(Vec<(String, Type)>);
impl VisitMut for Types {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Type::Path(p) = ty
            && p.qself.is_none()
            && let Some((_, actual)) = self.0.iter().find(|(key, _)| p.path.is_ident(key.as_str()))
        {
            *ty = actual.clone();
            return;
        }
        syn::visit_mut::visit_type_mut(self, ty);
    }
}

pub(crate) fn resolve(
    label: &str,
    owner: Option<&TypeDefinition>,
    functions: &Functions,
    module: &[String],
) -> Option<Shape> {
    resolve_in(
        label,
        owner,
        functions,
        module,
        module,
        &mut std::collections::BTreeSet::new(),
    )
}

fn resolve_in(
    label: &str,
    owner: Option<&TypeDefinition>,
    functions: &Functions,
    module: &[String],
    lookup: &[String],
    visited: &mut std::collections::BTreeSet<String>,
) -> Option<Shape> {
    let resolved = type_resolution::resolve(label, owner).ok()?;
    let name = resolved.base;
    let parsed = syn::parse_str::<Type>(&name).ok()?;
    let raw = syn::parse_str::<Type>(label).ok()?;
    let pointer = if let Type::Path(p) = &raw {
        p.path.segments.last().map(|s| s.ident.to_string())
    } else {
        None
    };
    let wrapped = matches!(
        pointer.as_deref(),
        Some("Rc" | "Arc" | "Box" | "Boxed" | "Unique")
    );
    let protected =
        resolved.access != Access::Owned || matches!(pointer.as_deref(), Some("Rc" | "Arc"));
    let constructible = !protected && !wrapped;
    if let Type::Tuple(t) = parsed {
        return (!t.elems.is_empty()).then(|| Shape {
            name,
            fields: t
                .elems
                .iter()
                .enumerate()
                .map(|(i, ty)| pin(i.to_string(), ty))
                .collect(),
            protected,
            constructor: constructible.then(String::new),
            named: false,
        });
    }
    let Type::Path(path) = parsed else {
        return None;
    };
    let last = path.path.segments.last()?;
    let base = path
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::");
    let def = functions
        .types
        .iter()
        .find(|d| {
            d.path_from(lookup) == base
                || d.name == base.strip_prefix("crate::").unwrap_or(&base)
                    && (lookup.is_empty() || base.contains("::"))
        })
        .or_else(|| {
            let mut candidates = functions
                .types
                .iter()
                .filter(|d| d.name.rsplit("::").next() == Some(base.as_str()));
            let unique = candidates.next()?;
            candidates.next().is_none().then_some(unique)
        })?;
    let mut types = Types(Vec::new());
    if let PathArguments::AngleBracketed(args) = &last.arguments {
        types.0 = def
            .generics()
            .type_params()
            .map(|t| t.ident.to_string())
            .zip(args.args.iter().filter_map(|a| {
                if let GenericArgument::Type(t) = a {
                    Some(t.clone())
                } else {
                    None
                }
            }))
            .collect();
    }
    if let Some(alias) = def.alias() {
        if !visited.insert(def.name.clone())
            || visited.len() > 64
            || !module.starts_with(&limit_scope(&def.scope, &[], &alias.vis)?)
        {
            return None;
        }
        let mut target = (*alias.ty).clone();
        types.visit_type_mut(&mut target);
        let mut shape = resolve_in(
            &target.to_token_stream().to_string(),
            None,
            functions,
            module,
            &def.scope,
            visited,
        )?;
        shape.name = name;
        shape.protected |= protected;
        if !constructible {
            shape.constructor = None;
        } else if shape.named && shape.constructor.is_some() {
            shape.constructor = Some(base);
        } else if shape.constructor.as_deref() != Some("") && lookup != module {
            shape.constructor = None;
        }
        return Some(shape);
    }
    let item = def.structure()?;
    let scope = limit_scope(&def.scope, &[], &item.vis)?;
    if !module.starts_with(&scope) {
        return None;
    }
    let conditional = |attrs: &[syn::Attribute]| {
        attrs
            .iter()
            .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
    };
    if conditional(&item.attrs) || item.fields.iter().any(|f| conditional(&f.attrs)) {
        return None;
    }
    let fields = item
        .fields
        .iter()
        .enumerate()
        .filter_map(|(index, f)| {
            if !module.starts_with(&limit_scope(&def.scope, &scope, &f.vis)?) {
                return None;
            }
            let mut ty = f.ty.clone();
            types.visit_type_mut(&mut ty);
            Some(pin(
                f.ident
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| index.to_string()),
                &ty,
            ))
        })
        .collect::<Vec<_>>();
    if fields.is_empty() {
        return None;
    }
    let constructor = (constructible && fields.len() == item.fields.len()).then(|| base.clone());
    Some(Shape {
        name,
        fields,
        protected: protected || functions.drop_types.contains(&def.name),
        constructor,
        named: matches!(item.fields, syn::Fields::Named(_)),
    })
}

pub(crate) enum PinEdit {
    Split(Box<Node>),
    Recombine(NodeId),
}

pub(crate) fn edit(
    graph: &Graph,
    pin: Pin,
    output: bool,
    owner: Option<&TypeDefinition>,
    functions: &Functions,
    module: &[String],
) -> Option<PinEdit> {
    let node = graph.nodes.get(&pin.node)?;
    for link in &graph.links {
        let other = if output && link.from == pin {
            link.to
        } else if !output && link.to == pin {
            link.from
        } else {
            continue;
        };
        let attached = graph.nodes.get(&other.node)?;
        if other.slot == 0
            && attached.split_pin
            && (if output {
                attached.kind == Kind::BreakStruct
            } else {
                attached.kind == Kind::RustSyntax
            })
        {
            return Some(PinEdit::Recombine(other.node));
        }
        if !output {
            return None;
        }
    }
    let mut helper = if output {
        let ty = OutputType::from_node(node, pin.slot)?.label;
        let shape = resolve(ty, owner, functions, module)?;
        let mut helper = Node::break_struct(ty, shape.projections());
        helper.value = shape.name;
        helper
    } else {
        let ty = node.input_type(pin.slot)?;
        resolve(ty, owner, functions, module)?.make()?
    };
    helper.split_pin = true;
    Some(PinEdit::Split(Box::new(helper)))
}

impl PinEdit {
    pub(crate) fn apply(self, graph: &mut Graph, pin: Pin, output: bool) -> Result<NodeId> {
        let mut next = graph.clone();
        let [x, y] = next
            .nodes
            .get(&pin.node)
            .context("Missing pin owner")?
            .position;
        let selected = match self {
            Self::Split(helper) => {
                ensure!(
                    output || !next.links.iter().any(|l| l.to == pin),
                    "Disconnect the input before splitting it"
                );
                let id = next.place(*helper, [x + if output { 300. } else { -300. }, y])?;
                let other = Pin { node: id, slot: 0 };
                next.connect(if output {
                    Link {
                        from: pin,
                        to: other,
                    }
                } else {
                    Link {
                        from: other,
                        to: pin,
                    }
                })?;
                id
            }
            Self::Recombine(id) => {
                let helper = next.nodes.get(&id).context("Missing split node")?;
                ensure!(
                    helper.split_pin
                        && helper.input_defaults.is_empty()
                        && !next.notes.contains_key(&id),
                    "Clear field values and notes before recombining"
                );
                let other = Pin { node: id, slot: 0 };
                let joining = if output {
                    Link {
                        from: pin,
                        to: other,
                    }
                } else {
                    Link {
                        from: other,
                        to: pin,
                    }
                };
                ensure!(
                    next.links.contains(&joining)
                        && !next
                            .links
                            .iter()
                            .any(|l| *l != joining && (l.to.node == id || l.from.node == id)),
                    "Disconnect field wires before recombining"
                );
                next.links.retain(|l| *l != joining);
                next.prune_routes();
                next.nodes.remove(&id);
                pin.node
            }
        };
        next.validate()?;
        *graph = next;
        Ok(selected)
    }
}

#[cfg(test)]
#[path = "projection_tests.rs"]
mod tests;

#[cfg(test)]
mod alias_tests {
    use super::*;

    #[test]
    fn dimensions_alias_exposes_concrete_fields() -> Result<()> {
        let f = Functions::parse(
            "struct Vec2<T> { pub x:T, pub y:T } type Pair<U> = Vec2<U>; type Dimensions = Pair<usize>; type Loop = Loop;",
        )?;
        let shape = resolve("&Dimensions", None, &f, &[]).context("missing Dimensions")?;
        assert!(shape.protected && shape.make().is_none());
        let pins = shape.projections();
        assert_eq!(
            pins.iter()
                .map(|p| (p.name.as_str(), p.rust_type.as_str()))
                .collect::<Vec<_>>(),
            [("x", "usize"), ("y", "usize")]
        );
        assert!(resolve("Loop", None, &f, &[]).is_none());
        Ok(())
    }
}
