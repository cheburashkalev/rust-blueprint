//! Contextual pin types for structural literals and standard collection builders.
use super::{Graph, InferredPins, Kind, Link, Node, NodeId, Pin};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use syn::{Expr, ExprArray, GenericArgument, PathArguments, Type, spanned::Spanned};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionShape {
    Vec,
    Set,
    Map,
    Array,
    Repeat,
    Tuple,
}

impl CollectionShape {
    pub fn title(self) -> &'static str {
        match self {
            Self::Vec => "Make Vec",
            Self::Set => "Make HashSet",
            Self::Map => "Make HashMap",
            Self::Array | Self::Repeat => "Array",
            Self::Tuple => "Tuple",
        }
    }

    /// Recognize only an absolute library constructor on one array literal.
    /// Arbitrary from calls may be overloaded or refer to a different type.
    pub fn from_array_call(expr: &Expr) -> Option<(Self, &ExprArray)> {
        let Expr::Call(call) = expr else { return None };
        if !call.attrs.is_empty() || call.args.len() != 1 {
            return None;
        }
        let Expr::Path(func) = &*call.func else {
            return None;
        };
        if func.qself.is_some()
            || !func.attrs.is_empty()
            || func.path.leading_colon.is_none()
            || func
                .path
                .segments
                .iter()
                .any(|p| !matches!(p.arguments, PathArguments::None))
        {
            return None;
        }
        let parts: Vec<_> = func
            .path
            .segments
            .iter()
            .map(|p| p.ident.to_string())
            .collect();
        let shape = match parts
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["std" | "alloc", "vec", "Vec", "from"] => Self::Vec,
            ["std", "collections", "HashSet", "from"] => Self::Set,
            ["std", "collections", "HashMap", "from"] => Self::Map,
            _ => return None,
        };
        let Expr::Array(array) = call.args.first()? else {
            return None;
        };
        array.attrs.is_empty().then_some((shape, array))
    }

    /// Element of an explicitly identified homogeneous collection, even
    /// when no input pins exist yet. Tuples, pairs and repeats do not have
    /// an appendable element type under this policy.
    pub fn homogeneous_element_type(self, ty: &str) -> Option<String> {
        if !matches!(self, Self::Vec | Self::Set | Self::Array) {
            return None;
        }
        self.slots(ty, 1, false)?.pop().flatten()
    }

    fn slots(self, ty: &str, count: usize, semantic: bool) -> Option<Vec<Option<String>>> {
        let parsed: Type = syn::parse_str(ty).ok()?;
        let mut shape = &parsed;
        loop {
            shape = match shape {
                Type::Paren(p) => &p.elem,
                Type::Group(p) => &p.elem,
                _ => break,
            };
        }
        let snippet = |t: &Type| -> Option<String> {
            if matches!(t, Type::Infer(_)) {
                return None;
            }
            ty.get(t.span().byte_range()).map(str::to_owned)
        };
        match (self, shape) {
            (Self::Array, Type::Array(a)) => Some(vec![snippet(&a.elem); count]),
            (Self::Repeat, Type::Array(a)) if count == 2 => {
                Some(vec![snippet(&a.elem), Some("usize".into())])
            }
            (Self::Tuple, Type::Tuple(t)) if t.elems.len() == count => {
                Some(t.elems.iter().map(snippet).collect())
            }
            (Self::Vec | Self::Set | Self::Map, Type::Path(p)) if p.qself.is_none() => {
                let names = p
                    .path
                    .segments
                    .iter()
                    .map(|s| s.ident.to_string())
                    .collect::<Vec<_>>();
                let names = names.iter().map(String::as_str).collect::<Vec<_>>();
                let canonical = matches!(
                    (self, names.as_slice()),
                    (Self::Vec, ["std" | "alloc", "vec", "Vec"])
                        | (Self::Set, ["std", "collections", "HashSet"])
                        | (Self::Map, ["std", "collections", "HashMap"])
                );
                let short = matches!(
                    (self, names.as_slice()),
                    (Self::Vec, ["Vec"]) | (Self::Set, ["HashSet"]) | (Self::Map, ["HashMap"])
                );
                // A short name is safe as a semantic fact of the constructor
                // expression, not as arbitrary user annotation syntax.
                if !(canonical && (semantic || p.path.leading_colon.is_some()) || semantic && short)
                {
                    return None;
                }
                let PathArguments::AngleBracketed(args) = &p.path.segments.last()?.arguments else {
                    return None;
                };
                let get = |i| match args.args.iter().nth(i)? {
                    GenericArgument::Type(t) => snippet(t),
                    _ => None,
                };
                let item = if self == Self::Map {
                    match (get(0), get(1)) {
                        (None, None) => None,
                        (a, b) => Some(format!(
                            "({}, {})",
                            a.as_deref().unwrap_or("_"),
                            b.as_deref().unwrap_or("_")
                        )),
                    }
                } else {
                    get(0)
                };
                Some(vec![item; count])
            }
            _ => None,
        }
    }

    fn construct(self, slots: &[Option<String>]) -> Option<String> {
        let slots: Vec<_> = slots.iter().map(Option::as_deref).collect::<Option<_>>()?;
        if self == Self::Tuple {
            return Some(format!(
                "({}{})",
                slots.join(", "),
                if slots.len() == 1 { "," } else { "" }
            ));
        }
        let first = slots.first()?;
        if slots.iter().any(|ty| !same_type(ty, first)) {
            return None;
        }
        match self {
            Self::Array => Some(format!("[{first}; {}]", slots.len())),
            Self::Vec => Some(format!("::std::vec::Vec<{first}>")),
            Self::Set => Some(format!("::std::collections::HashSet<{first}>")),
            Self::Map => {
                let Type::Tuple(pair) = syn::parse_str(first).ok()? else {
                    return None;
                };
                if pair.elems.len() != 2 {
                    return None;
                }
                let get = |t: &Type| first.get(t.span().byte_range());
                Some(format!(
                    "::std::collections::HashMap<{}, {}>",
                    get(pair.elems.first()?)?,
                    get(pair.elems.last()?)?
                ))
            }
            Self::Tuple | Self::Repeat => None, // The repeat length is a value, not a pin type.
        }
    }
}

impl Node {
    pub fn collection_shape(&self) -> Option<CollectionShape> {
        if !matches!(self.kind, Kind::RustSyntax | Kind::RustFunctionResult)
            || self.function.is_some()
        {
            return None;
        }
        let syntax = self.syntax.as_ref()?;
        if !matches!(
            syntax.title.as_str(),
            "Make Vec" | "Make HashSet" | "Make HashMap" | "Array" | "Tuple"
        ) || syntax.fragments.len() != syntax.inputs.len() + 1
        {
            return None;
        }
        let mut expression = String::new();
        for (i, fragment) in syntax.fragments.iter().enumerate() {
            expression.push_str(fragment);
            if i < syntax.inputs.len() {
                expression.push_str(&format!("__rbp_item_{i}"));
            }
        }
        let expr: Expr = syn::parse_str(&expression).ok()?;
        let (shape, slots): (CollectionShape, Vec<&Expr>) = match &expr {
            Expr::Array(a) if a.attrs.is_empty() => {
                (CollectionShape::Array, a.elems.iter().collect())
            }
            Expr::Tuple(t) if t.attrs.is_empty() => {
                (CollectionShape::Tuple, t.elems.iter().collect())
            }
            Expr::Repeat(r) if r.attrs.is_empty() => {
                (CollectionShape::Repeat, vec![&r.expr, &r.len])
            }
            _ => {
                let (shape, array) = CollectionShape::from_array_call(&expr)?;
                (shape, array.elems.iter().collect())
            }
        };
        (slots.len() == syntax.inputs.len()
            && slots.into_iter().enumerate().all(|(i, expr)| {
                matches!(expr, Expr::Path(p) if p.attrs.is_empty() && p.qself.is_none()
                    && p.path.get_ident().is_some_and(|name| *name == format!("__rbp_item_{i}")))
            }))
        .then_some(shape)
    }
}

fn fixed_array_type(raw: &str, count: usize) -> Option<String> {
    let Type::Array(array) = syn::parse_str(raw).ok()? else { return None };
    let element = raw.get(array.elem.span().byte_range())?;
    Some(format!("[{element}; {count}]"))
}

fn same_type(a: &str, b: &str) -> bool {
    a.chars()
        .filter(|c| !c.is_whitespace())
        .eq(b.chars().filter(|c| !c.is_whitespace()))
}

pub(super) fn complete(raw: &str) -> bool {
    use syn::visit::Visit;
    struct Infer(bool);
    impl<'ast> Visit<'ast> for Infer {
        fn visit_type_infer(&mut self, _: &'ast syn::TypeInfer) {
            self.0 = true;
        }
    }
    let Ok(ty) = syn::parse_str::<Type>(raw) else {
        return false;
    };
    let mut infer = Infer(false);
    infer.visit_type(&ty);
    !infer.0
}

fn consensus<'a>(values: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut values = values.into_iter();
    let first = values.next()?;
    values
        .all(|ty| same_type(first, ty))
        .then(|| first.to_owned())
}

impl Graph {
    pub(super) fn infer_collections(
        &self,
        links: &[Link],
        semantic: &BTreeMap<Pin, String>,
        result: &mut InferredPins,
    ) {
        let shapes: BTreeMap<_, _> = self
            .nodes
            .iter()
            .filter_map(|(&id, node)| Some((id, node.collection_shape()?)))
            .collect();
        if shapes.is_empty() {
            return;
        }
        let mut incoming = BTreeMap::new();
        let mut outgoing = BTreeMap::<NodeId, Vec<Pin>>::new();
        for (&id, &shape) in &shapes {
            let output = Pin { node: id, slot: 0 };
            if shape == CollectionShape::Array
                && let Some(ty) = result.labels.get_mut(&(output, true))
                && let Some(actual) = fixed_array_type(ty, self.nodes[&id].pin_count(false))
            {
                *ty = actual;
            }
        }
        let mut neighbors = BTreeMap::<NodeId, BTreeSet<NodeId>>::new();
        for l in links {
            if shapes.contains_key(&l.to.node) {
                incoming.insert(l.to, l.from);
            }
            if l.from.slot == 0 && shapes.contains_key(&l.from.node) {
                outgoing.entry(l.from.node).or_default().push(l.to);
            }
            if shapes.contains_key(&l.from.node) && shapes.contains_key(&l.to.node) {
                neighbors.entry(l.from.node).or_default().insert(l.to.node);
                neighbors.entry(l.to.node).or_default().insert(l.from.node);
            }
        }
        // First propagate semantic/declarative constraints. Only then fill
        // gaps from concrete connected values, regardless of link order.
        for use_sources in [false, true] {
            let mut queued: BTreeSet<_> = shapes.keys().copied().collect();
            let mut work: VecDeque<_> = queued.iter().copied().collect();
            while let Some(id) = work.pop_front() {
                queued.remove(&id);
                let (shape, node) = (shapes[&id], &self.nodes[&id]);
                let count = node.pin_count(false);
                let output = Pin { node: id, slot: 0 };
                let source_types: Vec<_> = (0..count)
                    .map(|slot| {
                        if !use_sources {
                            return None;
                        }
                        let pin = incoming.get(&Pin { node: id, slot })?;
                        let node = self.nodes.get(&pin.node)?;
                        result
                            .label(*pin, true)
                            .or_else(|| node.pin_declared_type(pin.slot, true))
                            .filter(|raw| complete(raw))
                            .map(str::to_owned)
                    })
                    .collect();
                let actual = semantic
                    .get(&output)
                    .and_then(|ty| shape.slots(ty, count, true));
                let expected: Vec<_> = outgoing
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .filter_map(|pin| {
                        let target = self.nodes.get(&pin.node)?;
                        let raw = result
                            .label(*pin, false)
                            .or_else(|| target.input_type(pin.slot))?;
                        Some((raw.to_owned(), shape.slots(raw, count, false)?))
                    })
                    .collect();
                let common = (!matches!(shape, CollectionShape::Tuple | CollectionShape::Repeat))
                    .then(|| consensus(source_types.iter().flatten().map(String::as_str)))
                    .flatten();
                let mut slots = Vec::new();
                for slot in 0..count {
                    let semantic = actual.as_ref().and_then(|s| s[slot].as_deref());
                    let target = consensus(
                        expected
                            .iter()
                            .filter_map(|(_, slots)| slots[slot].as_deref()),
                    );
                    let source =
                        if matches!(shape, CollectionShape::Tuple | CollectionShape::Repeat) {
                            source_types[slot].as_deref()
                        } else {
                            common.as_deref()
                        };
                    let existing = result.label(Pin { node: id, slot }, false);
                    slots.push(if shape == CollectionShape::Repeat && slot == 1 {
                        Some("usize".to_owned())
                    } else {
                        existing
                            .or(semantic)
                            .map(str::to_owned)
                            .or(target)
                            .or_else(|| source.map(str::to_owned))
                    });
                }
                let mut changed = false;
                for (slot, ty) in slots.iter().enumerate() {
                    if let Some(ty) = ty {
                        let key = (Pin { node: id, slot }, false);
                        if let std::collections::btree_map::Entry::Vacant(v) =
                            result.labels.entry(key)
                        {
                            v.insert(ty.clone());
                            changed = true;
                        }
                    }
                }
                let declared = if shape == CollectionShape::Array {
                    // Context supplies the element type, never a different array length.
                    shape.construct(&slots).or_else(|| {
                        let contextual: Vec<_> = expected.iter()
                            .filter_map(|(raw, _)| fixed_array_type(raw, count))
                            .collect();
                        consensus(contextual.iter().map(String::as_str))
                    })
                } else {
                    consensus(expected.iter().map(|(raw, _)| raw.as_str()))
                };
                let built = || {
                    if !use_sources {
                        return None;
                    }
                    shape.construct(&slots)
                };
                if let Some(ty) = declared.or_else(built)
                    && let std::collections::btree_map::Entry::Vacant(v) =
                        result.labels.entry((output, true))
                {
                    v.insert(ty);
                    changed = true;
                }
                if changed {
                    for &other in neighbors.get(&id).into_iter().flatten() {
                        if queued.insert(other) {
                            work.push_back(other);
                        }
                    }
                }
            }
        }
    }
}
