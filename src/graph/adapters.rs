//! Explicit, typed Rust expressions. Only offer trait calls with a known
//! standard implementation. Unresolved types never authorize a conversion.
use super::{Graph, Kind, Link, Node, NodeId, OutputType, Pin, RustSyntax, Signal};
use anyhow::{Context, Result, ensure};
use quote::ToTokens;
use syn::Type;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conversion {
    Borrow,
    Reborrow,
    Clone,
    CloneRef,
    From,
    OwnString,
    Checked,
    CheckedResult,
    FloatCast,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    pub conversion: Conversion,
    pub source: String,
    pub target: String,
}

fn integer(name: &str) -> Option<(bool, u8)> {
    let bits = match name {
        "i8" | "u8" => 8,
        "i16" | "u16" => 16,
        "i32" | "u32" => 32,
        "i64" | "u64" => 64,
        "i128" | "u128" => 128,
        "isize" | "usize" => 0,
        _ => return None,
    };
    Some((name.starts_with('i'), bits))
}

fn lossless_integer(from: (bool, u8), to: (bool, u8)) -> bool {
    let ((signed, a), (dest, b)) = (from, to);
    a != 0 && (!signed || dest) && (if b == 0 { 16 } else { b }) >= a + u8::from(signed != dest)
}

fn compact(ty: &Type) -> String {
    ty.to_token_stream().to_string().replace(' ', "")
}

fn is_string(name: &str) -> bool {
    matches!(
        name,
        "String"
            | "std::string::String"
            | "::std::string::String"
            | "alloc::string::String"
            | "::alloc::string::String"
    )
}

fn checked_target(ty: &Type) -> Option<String> {
    let Type::Path(p) = ty else { return None };
    let mut path = p.path.clone();
    let syn::PathArguments::AngleBracketed(args) =
        std::mem::take(&mut path.segments.last_mut()?.arguments)
    else {
        return None;
    };
    if !matches!(
        path.to_token_stream()
            .to_string()
            .replace(' ', "")
            .trim_start_matches("::"),
        "Result" | "std::result::Result" | "core::result::Result"
    ) {
        return None;
    }
    let mut it = args.args.iter();
    let (Some(syn::GenericArgument::Type(ok)), Some(syn::GenericArgument::Type(err)), None) =
        (it.next(), it.next(), it.next())
    else {
        return None;
    };
    matches!(
        compact(err).trim_start_matches("::"),
        "TryFromIntError" | "std::num::TryFromIntError" | "core::num::TryFromIntError"
    )
    .then(|| compact(ok))
}

fn known_clone(ty: &Type) -> bool {
    let name = compact(ty);
    if is_string(&name)
        || integer(&name).is_some()
        || matches!(name.as_str(), "bool" | "char" | "f32" | "f64")
    {
        return true;
    }
    match ty {
        Type::Tuple(t) => t.elems.iter().all(known_clone),
        Type::Array(a) => known_clone(&a.elem),
        Type::Reference(r) => r.mutability.is_none(),
        Type::Path(p) if p.qself.is_none() => {
            let mut path = p.path.clone();
            let Some(last) = path.segments.last_mut() else {
                return false;
            };
            let syn::PathArguments::AngleBracketed(args) = std::mem::take(&mut last.arguments)
            else {
                return false;
            };
            let name = path.to_token_stream().to_string().replace(' ', "");
            let arity = match name.trim_start_matches("::") {
                "Option"
                | "core::option::Option"
                | "std::option::Option"
                | "Vec"
                | "alloc::vec::Vec"
                | "std::vec::Vec"
                | "Box"
                | "std::boxed::Box"
                | "alloc::boxed::Box" => 1,
                "Result" | "std::result::Result" | "core::result::Result" => 2,
                _ => return false,
            };
            args.args.len() == arity
                && args
                    .args
                    .iter()
                    .all(|arg| matches!(arg,syn::GenericArgument::Type(t) if known_clone(t)))
        }
        _ => false,
    }
}

fn classify(source: &Type, target: &Type) -> Option<Conversion> {
    use Conversion::*;
    let from = compact(source);
    let to = compact(target);
    if let Type::Reference(r) = target
        && r.mutability.is_none()
        && r.lifetime.is_none()
    {
        if from == compact(&r.elem) {
            return Some(Borrow);
        }
        if let Type::Reference(s) = source
            && s.mutability.is_some()
            && compact(&s.elem) == compact(&r.elem)
        {
            return Some(Reborrow);
        }
    }
    if known_clone(target) {
        if from == to
            && matches!(target, Type::Path(_) | Type::Tuple(_) | Type::Array(_))
            && integer(&to).is_none()
            && !matches!(to.as_str(), "bool" | "char" | "f32" | "f64")
        {
            return Some(Clone);
        }
        if let Type::Reference(r) = source
            && compact(&r.elem) == to
        {
            return Some(CloneRef);
        }
    }
    if is_string(&to)
        && let Type::Reference(r) = source
        && compact(&r.elem) == "str"
        && r.mutability.is_none()
    {
        return Some(OwnString);
    }
    if let Some(a) = integer(&from) {
        if let Some(b) = integer(&to)
            && from != to
        {
            return Some(if lossless_integer(a, b) {
                From
            } else {
                Checked
            });
        }
        if let Some(ok) = checked_target(target)
            && let Some(b) = integer(&ok)
            && from != ok
            && !lossless_integer(a, b)
        {
            return Some(CheckedResult);
        }
        if matches!(to.as_str(), "f32" | "f64") {
            return Some(if a.1 != 0 && a.1 <= if to == "f32" { 16 } else { 32 } {
                From
            } else {
                FloatCast
            });
        }
    }
    match (from.as_str(), to.as_str()) {
        ("f32", "f64") => Some(From),
        ("f64", "f32") => Some(FloatCast),
        _ => None,
    }
}

impl Node {
    // Recognise saved expressions by their complete syntax, not the card title.
    pub fn adapter(&self) -> Option<Adapter> {
        if self.kind != Kind::RustSyntax {
            return None;
        }
        let syntax = self.syntax.as_ref()?;
        let source = syntax.input_types.first()?;
        let target = syntax.rust_type.as_ref()?;
        let conversion = classify(&syn::parse_str(source).ok()?, &syn::parse_str(target).ok()?)?;
        let action = Adapter {
            conversion,
            source: source.clone(),
            target: target.clone(),
        };
        (action.node().ok()?.syntax.as_ref() == Some(syntax)).then_some(action)
    }
}

impl Adapter {
    pub fn title(&self) -> &'static str {
        use Conversion::*;
        match self.conversion {
            Borrow => "Borrow · &T",
            Reborrow => "Reborrow · &*",
            Clone | CloneRef => "Clone · explicit copy",
            From => "From · exact",
            OwnString => "From · allocate",
            Checked => "TryFrom · fallback",
            CheckedResult => "TryFrom · Result",
            FloatCast => "Cast · may lose precision",
        }
    }

    pub fn note(&self) -> &'static str {
        use Conversion::*;
        match self.conversion {
            Borrow => "Shared borrow. The source must outlive the reference.",
            Reborrow => "Shared reborrow. Mutation is restricted while it is live.",
            Clone | CloneRef => "Keeps the original. Cloning owned data may allocate.",
            From => "Exact conversion without rounding.",
            OwnString => "Copies text into an owned String and may allocate.",
            Checked => "Out of range uses the On error input. It defaults to 0.",
            CheckedResult => "Returns Result. The receiver handles TryFromIntError.",
            FloatCast => "Rounding can lose precision. Overflow can yield infinity.",
        }
    }

    pub fn node(&self) -> Result<Node> {
        use Conversion::*;
        let src = &self.source;
        let dst = &self.target;
        let (head, tail) = match self.conversion {
            Borrow => ("&(".into(), ")"),
            Reborrow => ("&*(".into(), ")"),
            Clone => (format!("<{src} as ::core::clone::Clone>::clone(&("), "))"),
            CloneRef => (format!("<{dst} as ::core::clone::Clone>::clone("), ")"),
            From | OwnString => (
                format!("<{dst} as ::core::convert::From<{src}>>::from("),
                ")",
            ),
            Checked => (
                format!("(match <{dst} as ::core::convert::TryFrom<{src}>>::try_from("),
                ") { ::core::result::Result::Ok(value) => value, ::core::result::Result::Err(_) => ",
            ),
            CheckedResult => {
                let ok = checked_target(&syn::parse_str(dst)?).context("Missing Result type")?;
                (
                    format!("<{ok} as ::core::convert::TryFrom<{src}>>::try_from("),
                    ")",
                )
            }
            FloatCast => ("((".into(), ") as "),
        };
        let mut syntax = RustSyntax {
            title: self.title().into(),
            inputs: vec!["Value".into()],
            input_types: vec![src.clone()],
            fragments: vec![head, tail.into()],
            variadic: None,
            rust_type: Some(dst.clone()),
        };
        if self.conversion == FloatCast {
            syntax.fragments[1].push_str(&format!("{dst})"));
        }
        if self.conversion == Checked {
            syntax.inputs.push("On error".into());
            syntax.input_types.push(dst.clone());
            syntax.fragments.push(" })".into());
        }
        let mut node = Node::new(Kind::RustSyntax);
        node.syntax = Some(syntax);
        if self.conversion == Checked {
            node.set_default(1, Some("0".into()))?;
        }
        Ok(node)
    }
}

impl Graph {
    pub fn adapter_for(&self, link: Link, moving: Option<Link>) -> Option<Adapter> {
        let from = self.nodes.get(&link.from.node)?;
        let to = self.nodes.get(&link.to.node)?;
        if from.pin(link.from.slot, true)?.1 == Signal::Flow
            || to.pin(link.to.slot, false)?.1 == Signal::Flow
            || link.from.node == link.to.node
        {
            return None;
        }
        let links = self
            .links
            .iter()
            .copied()
            .filter(|old| Some(*old) != moving && old.to != link.to)
            .collect::<Vec<_>>();
        if super::reaches(link.to.node, link.from.node, &links) {
            return None;
        }
        let inferred = self.infer_links(&links, None).ok()?;
        let out = OutputType::from_node(from, link.from.slot)?;
        let source = inferred
            .label(link.from, true)
            .or_else(|| out.declared_type())
            .or_else(|| {
                from.entry_input(link.from.slot)
                    .map(|p| p.rust_type.as_str())
            })?;
        let target = inferred
            .label(link.to, false)
            .or_else(|| to.input_type(link.to.slot))?;
        if inferred.unresolved(link)
            && (inferred.label(link.from, true).is_none()
                && super::inference::generic_type(from, source)
                || inferred.label(link.to, false).is_none()
                    && super::inference::generic_type(to, target))
        {
            return None;
        }
        let a = syn::parse_str::<Type>(source).ok()?;
        let b = syn::parse_str::<Type>(target).ok()?;
        if [source, target].iter().any(|s| {
            s.split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|part| part == "_")
        }) {
            return None;
        }
        Some(Adapter {
            conversion: classify(&a, &b)?,
            source: source.into(),
            target: target.into(),
        })
    }

    /// Commit both halves together. Recheck after menu interaction so changing
    /// a signature never applies the previously displayed conversion.
    pub fn insert_adapter(
        &mut self,
        link: Link,
        moving: Option<Link>,
        adapter: &Adapter,
        position: [f32; 2],
    ) -> Result<NodeId> {
        ensure!(
            self.adapter_for(link, moving).as_ref() == Some(adapter),
            "Conversion is no longer applicable"
        );
        if let Some(old) = moving {
            ensure!(
                self.links.contains(&old) && (old.from == link.from || old.to == link.to),
                "Original wire changed"
            );
        }
        let mut staged = self.clone();
        let old = moving.unwrap_or(link);
        let points = staged.route_points(old).to_vec();
        staged.links.retain(|l| *l != old && l.to != link.to);
        staged.prune_routes();
        let node = staged.place(adapter.node()?, position)?;
        let mid = Pin { node, slot: 0 };
        let left = Link {
            from: link.from,
            to: mid,
        };
        let right = Link {
            from: mid,
            to: link.to,
        };
        staged.connect(left)?;
        staged.connect(right)?;
        let (before, after) = points.split_at(points.len() / 2);
        staged.set_route(left, before.to_vec())?;
        staged.set_route(right, after.to_vec())?;
        *self = staged;
        Ok(node)
    }
}

#[cfg(test)]
#[path = "adapter_tests.rs"]
mod tests;
