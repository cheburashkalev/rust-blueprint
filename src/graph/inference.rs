//! Inference is derived from the candidate links. Nothing is written back to
//! the function signatures, including on undo, transfer or disconnection.
use super::{Graph, Link, Node, NodeId, OutputType, Pin, Signal};
use anyhow::{Result, ensure};
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};
use syn::{GenericArgument, PathArguments, Type};

type Key = (NodeId, String);
type Bindings = BTreeMap<Key, Term>;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Term {
    Variable(Key),
    Named(String, Vec<Term>),
    Reference(bool, Box<Term>),
    Tuple(Vec<Term>),
    Sequence(Box<Term>, Option<String>),
}

fn names(node: &Node) -> Option<BTreeSet<String>> {
    let signature = &node.function.as_ref()?.docs.signature;
    if signature.is_empty() {
        return None;
    }
    if !signature.split('(').next()?.contains('<') {
        return Some(BTreeSet::new());
    }
    syn::parse_str::<syn::Signature>(signature).ok().map(|s| {
        s.generics
            .type_params()
            .map(|p| p.ident.to_string())
            .collect()
    })
}

pub(super) fn generic_type(node: &Node, raw: &str) -> bool {
    node.function.is_some()
        && syn::parse_str::<Type>(raw)
            .ok()
            .and_then(|ty| Term::parse(&ty, NodeId(0), names(node).as_ref()))
            .is_some_and(|term| term.has(None))
}

pub(super) fn compatible_patterns(source: &Node, output: &str, target: &Node, input: &str) -> bool {
    let parse = |node: &Node, raw: &str, id| {
        let params = if node.function.is_some() {
            names(node)
        } else {
            Some(BTreeSet::new())
        };
        Term::parse(&syn::parse_str(raw).ok()?, NodeId(id), params.as_ref())
    };
    let (Some(left), Some(right)) = (parse(source, output, 0), parse(target, input, 1)) else {
        return false;
    };
    unify(&left, &right, &mut Bindings::new()).is_ok()
}

pub(super) fn accepts_generic(node: &Node, raw: &str, source: &Type) -> bool {
    let Some(left) = Term::parse(source, NodeId(0), Some(&BTreeSet::new())) else {
        return false;
    };
    let Some(right) = syn::parse_str(raw)
        .ok()
        .and_then(|t| Term::parse(&t, NodeId(1), names(node).as_ref()))
    else {
        return false;
    };
    unify(&left, &right, &mut Bindings::new()).is_ok()
}

impl Term {
    fn parse(ty: &Type, id: NodeId, params: Option<&BTreeSet<String>>) -> Option<Self> {
        let inner = |ty: &Type| Self::parse(ty, id, params);
        Some(match ty {
            Type::Paren(t) => return inner(&t.elem),
            Type::Group(t) => return inner(&t.elem),
            Type::Reference(t) => {
                Self::Reference(t.mutability.is_some(), Box::new(inner(&t.elem)?))
            }
            Type::Array(t) => Self::Sequence(
                Box::new(inner(&t.elem)?),
                Some(t.len.to_token_stream().to_string()),
            ),
            Type::Slice(t) => Self::Sequence(Box::new(inner(&t.elem)?), None),
            Type::Tuple(t) => Self::Tuple(t.elems.iter().map(inner).collect::<Option<_>>()?),
            Type::Path(t) if t.qself.is_none() => {
                let mut path = t.path.clone();
                let last = path.segments.last_mut()?;
                let args = match std::mem::take(&mut last.arguments) {
                    PathArguments::None => Vec::new(),
                    PathArguments::AngleBracketed(a) => a
                        .args
                        .iter()
                        .filter(|a| !matches!(a, GenericArgument::Lifetime(_)))
                        .map(|arg| match arg {
                            GenericArgument::Type(ty) => inner(ty),
                            GenericArgument::Const(c) => {
                                Some(Self::Named(c.to_token_stream().to_string(), vec![]))
                            }
                            _ => None,
                        })
                        .collect::<Option<Vec<_>>>()?,
                    _ => return None,
                };
                let name = path.to_token_stream().to_string().replace(' ', "");
                if args.is_empty()
                    && params.map_or_else(
                        || name.len() == 1 && name.as_bytes()[0].is_ascii_uppercase(),
                        |p| p.contains(&name),
                    )
                {
                    Self::Variable((id, name))
                } else {
                    Self::Named(name, args)
                }
            }
            _ => return None,
        })
    }

    fn has(&self, key: Option<&Key>) -> bool {
        match self {
            Self::Variable(k) => key.is_none_or(|other| k == other),
            Self::Named(_, args) | Self::Tuple(args) => args.iter().any(|arg| arg.has(key)),
            Self::Sequence(t, _) | Self::Reference(_, t) => t.has(key),
        }
    }

    fn resolved(&self, bindings: &Bindings, budget: &mut usize) -> Result<Self> {
        ensure!(*budget > 0, "Generic type expansion is too large");
        *budget -= 1;
        let mut term = self;
        while let Self::Variable(k) = term
            && let Some(t) = bindings.get(k)
        {
            term = t;
        }
        let mut inner = |t: &Term| t.resolved(bindings, budget);
        Ok(match term {
            Self::Variable(_) => term.clone(),
            Self::Named(name, args) => {
                Self::Named(name.clone(), args.iter().map(inner).collect::<Result<_>>()?)
            }
            Self::Tuple(args) => Self::Tuple(args.iter().map(inner).collect::<Result<_>>()?),
            Self::Sequence(t, n) => Self::Sequence(Box::new(inner(t)?), n.clone()),
            Self::Reference(m, t) => Self::Reference(*m, Box::new(inner(t)?)),
        })
    }

    fn label(&self) -> String {
        let list = |items: &[Term]| items.iter().map(Self::label).collect::<Vec<_>>().join(", ");
        match self {
            Self::Variable((_, name)) => name.clone(),
            Self::Named(name, args) if args.is_empty() => name.clone(),
            Self::Named(name, args) => format!("{name}<{}>", list(args)),
            Self::Tuple(args) => {
                format!("({}{})", list(args), if args.len() == 1 { "," } else { "" })
            }
            Self::Sequence(t, None) => format!("[{}]", t.label()),
            Self::Sequence(t, Some(n)) => format!("[{}; {n}]", t.label()),
            Self::Reference(m, t) => format!("&{}{}", if *m { "mut " } else { "" }, t.label()),
        }
    }
}

fn unify(left: &Term, right: &Term, bindings: &mut Bindings) -> Result<()> {
    let a = left.resolved(bindings, &mut 4096)?;
    let b = right.resolved(bindings, &mut 4096)?;
    if a == b {
        return Ok(());
    }
    match (&a, &b) {
        (Term::Variable(key), term) | (term, Term::Variable(key)) => {
            ensure!(!term.has(Some(key)), "Recursive type for {}", key.1);
            bindings.insert(key.clone(), term.clone());
        }
        (Term::Named(n, x), Term::Named(m, y))
            if n == m
                || ((!n.contains("::") || !m.contains("::"))
                    && n.rsplit("::").next() == m.rsplit("::").next()) =>
        {
            ensure!(
                x.len() == y.len(),
                "Incompatible generic arguments: {} and {}",
                a.label(),
                b.label()
            );
            for (l, r) in x.iter().zip(y) {
                unify(l, r, bindings)?;
            }
        }
        (Term::Tuple(x), Term::Tuple(y)) if x.len() == y.len() => {
            for (l, r) in x.iter().zip(y) {
                unify(l, r, bindings)?;
            }
        }
        (Term::Sequence(x, n), Term::Sequence(y, m)) if n == m => unify(x, y, bindings)?,
        (Term::Reference(m, x), Term::Reference(n, y)) if m == n => unify(x, y, bindings)?,
        _ => anyhow::bail!("Incompatible linked types: {} and {}", a.label(), b.label()),
    }
    Ok(())
}

#[derive(Default)]
pub struct InferredPins {
    labels: BTreeMap<(Pin, bool), String>,
    unresolved: BTreeSet<(Pin, bool)>,
}

impl InferredPins {
    pub fn label(&self, pin: Pin, output: bool) -> Option<&str> {
        self.labels.get(&(pin, output)).map(String::as_str)
    }
    pub fn signal(&self, pin: Pin, output: bool) -> Option<Signal> {
        self.label(pin, output).map(super::pins::rust_signal)
    }
    pub(super) fn unresolved(&self, link: Link) -> bool {
        self.unresolved.contains(&(link.from, true)) || self.unresolved.contains(&(link.to, false))
    }
}

impl Graph {
    pub fn inferred_pins(&self) -> Result<InferredPins> {
        self.infer_links(&self.links, None)
    }

    pub(super) fn infer_links(
        &self,
        links: &[Link],
        hint: Option<(Pin, &str)>,
    ) -> Result<InferredPins> {
        let indexed = self.index_labels(links, hint)?;
        let mut terms = BTreeMap::new();
        for (&id, node) in &self.nodes {
            if node.kind == super::Kind::Select {
                for (slot, output) in [(1, false), (2, false), (0, true)] {
                    terms.insert(
                        (Pin { node: id, slot }, output),
                        Term::Variable((id, "T".into())),
                    );
                }
                continue;
            }
            let Some(f) = &node.function else { continue };
            let params = names(node);
            if params.as_ref().is_some_and(BTreeSet::is_empty) {
                continue;
            }
            for (output, slot, raw) in f
                .parameters
                .iter()
                .enumerate()
                .map(|(i, p)| (false, node.kind.inputs().len() + i, p.rust_type.as_str()))
                .chain(std::iter::once((
                    true,
                    usize::from(node.kind == super::Kind::RustCallExec),
                    f.returns.as_str(),
                )))
            {
                if let Ok(ty) = syn::parse_str::<Type>(raw)
                    && let Some(t) = Term::parse(&ty, id, params.as_ref())
                    && t.has(None)
                {
                    terms.insert((Pin { node: id, slot }, output), t);
                }
            }
        }
        let mut bindings = Bindings::new();
        let concrete = |raw: &str| {
            Term::parse(
                &syn::parse_str(raw).ok()?,
                NodeId(0),
                Some(&BTreeSet::new()),
            )
        };
        let mut unknowns = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let repeated = links
            .iter()
            .filter_map(|l| (!seen.insert(l.from)).then_some(l.from))
            .collect::<BTreeSet<_>>();
        for &link in links {
            let Some(source) = self.nodes.get(&link.from.node) else {
                continue;
            };
            let Some(target) = self.nodes.get(&link.to.node) else {
                continue;
            };
            let output = (link.from, true);
            let input = (link.to, false);
            let generic = terms.contains_key(&output) || terms.contains_key(&input);
            if !generic && !repeated.contains(&link.from) {
                continue;
            }
            if !generic
                && source
                    .pin(link.from.slot, true)
                    .is_none_or(|(_, s)| s != Signal::Rust)
            {
                continue;
            }
            let Some(right) = terms
                .get(&input)
                .cloned()
                .or_else(|| concrete(target.input_type(link.to.slot)?))
            else {
                continue;
            };
            let left = if let Some(t) = terms.get(&output) {
                t.clone()
            } else {
                let Some(o) = OutputType::from_node(source, link.from.slot) else {
                    continue;
                };
                let ty = indexed
                    .get(&link.from)
                    .map(String::as_str)
                    .or_else(|| hint.filter(|(pin, _)| *pin == link.from).map(|(_, s)| s))
                    .or_else(|| o.declared_type());
                if let Some(t) = ty
                    .or_else(|| {
                        source
                            .entry_input(link.from.slot)
                            .map(|p| p.rust_type.as_str())
                    })
                    .and_then(concrete)
                {
                    if !generic {
                        continue;
                    }
                    t
                } else {
                    unknowns.insert(output);
                    Term::Variable((link.from.node, format!("?{}", link.from.slot)))
                }
            };
            unify(&left, &right, &mut bindings)?;
        }
        let mut result = InferredPins::default();
        for (pin, term) in terms {
            let ty = term.resolved(&bindings, &mut 4096)?;
            if ty.has(None) {
                result.unresolved.insert(pin);
            } else {
                result.labels.insert(pin, ty.label());
            }
        }
        result.unresolved.extend(unknowns);
        result
            .labels
            .extend(indexed.into_iter().map(|(pin, ty)| ((pin, true), ty)));
        Ok(result)
    }
}
#[cfg(test)]
#[path = "inference_tests.rs"]
mod tests;
