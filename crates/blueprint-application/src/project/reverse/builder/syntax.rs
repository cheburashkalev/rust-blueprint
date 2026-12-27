use anyhow::{Context, Result};
use quote::ToTokens;
use syn::{
    Expr, FieldValue, MacroDelimiter, Token,
    punctuated::Punctuated,
    spanned::Spanned,
    token::Semi,
    visit::{self, Visit},
};

use super::Builder;
use crate::graph::{CollectionShape, Kind, Link, NodeId, Operator, Pin, RustSyntax, VariadicArgs, Variant};

impl Builder<'_> {
    pub(super) fn value_node(&mut self, depth: f32, expr: &Expr) -> Result<Pin> {
        let mut lanes = Vec::new();
        let id = self.syntax_node(expr, (depth, 0), &mut lanes)?;
        self.row += lanes.into_iter().fold(1.0_f32, f32::max) - 1.0;
        Ok(id)
    }

    pub(super) fn assignment_operands(
        &mut self,
        depth: f32,
        target: &Expr,
        value: &Expr,
    ) -> Result<[Pin; 2]> {
        let mut lanes = vec![0.0];
        let target = self.syntax_node(target, (depth, 1), &mut lanes)?;
        let value = self.syntax_node(value, (depth, 0), &mut lanes)?;
        self.row += lanes.into_iter().fold(1.0_f32, f32::max);
        Ok([value, target])
    }

    pub(super) fn invoke(
        &mut self,
        flow: Pin,
        depth: f32,
        expr: &Expr,
        semi: Option<&Semi>,
    ) -> Result<Pin> {
        let row = self.row;
        let call = self.add(flow, depth, Kind::RustInvoke, "", 0)?;
        self.row = row;
        let mut lanes = Vec::new();
        let mut syntax = self.build_syntax(
            call.node,
            expr,
            (depth, 0),
            &mut lanes,
            Kind::RustInvoke.inputs().len(),
        )?;
        if let Some(semi) = semi {
            let suffix = self.slice(expr.span().byte_range().end..semi.span.byte_range().end)?;
            syntax
                .fragments
                .last_mut()
                .context("Missing invocation syntax")?
                .push_str(suffix);
        }
        self.graph
            .nodes
            .get_mut(&call.node)
            .context("Missing invocation node")?
            .syntax = Some(syntax);
        self.record(expr.span().byte_range(), call);
        self.row += lanes.into_iter().fold(1.0_f32, f32::max);
        Ok(call)
    }

    fn syntax_node(
        &mut self,
        expr: &Expr,
        (depth, level): (f32, usize),
        lanes: &mut Vec<f32>,
    ) -> Result<Pin> {
        let span = expr.span().byte_range();
        if let Some(pin) = self.entry_source(expr) {
            self.record(span, pin);
            return Ok(pin);
        }
        if level == lanes.len() {
            lanes.push(0.0);
        }
        let level_offset =
            f32::from(u16::try_from(level).context("Rust expression is nested too deeply")?);
        let lane = lanes[level];
        lanes[level] += 1.0;
        let position = [
            288.0 + (depth - level_offset - 1.0) * super::COLUMN,
            45.0 + (self.row + lane) * 152.0,
        ];
        let source = self.slice(span.clone())?;
        if crate::graph::Node::is_absolute_std_string_new(expr) {
            let mut node = crate::graph::Node::new(Kind::RustSyntax);
            node.use_empty_string(source.to_owned());
            let id = self.graph.place(node, position)?;
            let pin = Pin { node: id, slot: 0 };
            self.record(span, pin);
            return Ok(pin);
        }

        let (kind, value) = match source {
            "true" | "false" => (Kind::Boolean, source),
            "()" => (Kind::Unit, ""),
            "None" => (Kind::Variant(Variant::None), ""),
            _ if matches!(expr, Expr::Lit(literal) if literal.attrs.is_empty()) => {
                (Kind::Literal, source)
            }
            _ if matches!(expr, Expr::Call(_) | Expr::MethodCall(_)) => {
                (Kind::RustFunctionResult, source)
            }
            _ => (
                operator(expr).map_or(Kind::RustSyntax, Kind::Operator),
                source,
            ),
        };
        let node = self.graph.add(kind, position)?;
        self.record(span.clone(), Pin { node, slot: 0 });
        if !matches!(
            kind,
            Kind::RustSyntax | Kind::RustFunctionResult | Kind::Operator(_)
        ) {
            self.graph
                .nodes
                .get_mut(&node)
                .context("Missing literal node")?
                .value = value.into();
            return Ok(Pin { node, slot: 0 });
        }

        let mut syntax = self.build_syntax(node, expr, (depth, level + 1), lanes, 0)?;
        if let Some(name) = self.local_path(expr) {
            syntax.title = format!("Get · {name}");
        }
        if kind == Kind::RustFunctionResult && CollectionShape::from_array_call(expr).is_none() {
            let name = syntax.title.split_once(" · ").map(|(_, name)| name);
            syntax.title = name.map_or_else(
                || "Function result".into(),
                |name| format!("Result · {name}"),
            );
        }
        let entry = self
            .graph
            .nodes
            .get_mut(&node)
            .context("Missing syntax node")?;
        if syntax.inputs.is_empty() && matches!(expr, Expr::Path(path) if path.attrs.is_empty()) {
            syntax.fragments.clear();
            entry.value = source.into();
        }
        if let Kind::Operator(op) = kind {
            entry.value = op.symbol().into();
        }
        entry.syntax = Some(syntax);
        Ok(Pin { node, slot: 0 })
    }

    pub(super) fn local_path<'a>(&self, expr: &'a Expr) -> Option<&'a syn::Ident> {
        let Expr::Path(path) = expr else { return None };
        if path.qself.is_some() || !path.attrs.is_empty() {
            return None;
        }
        let name = path.path.get_ident()?;
        self.shadowed
            .contains(&name.to_string(), path.span().byte_range().start)
            .then_some(name)
    }

    fn build_syntax(
        &mut self,
        node: NodeId,
        expr: &Expr,
        (depth, operand_level): (f32, usize),
        lanes: &mut Vec<f32>,
        first_input: usize,
    ) -> Result<RustSyntax> {
        let span = expr.span().byte_range();
        // Keep the borrow and the indexed place on one editable node.
        let expr = match expr {
            Expr::Reference(r) if r.attrs.is_empty() && matches!(&*r.expr, Expr::Index(_)) => {
                &*r.expr
            }
            _ => expr,
        };
        let collection = CollectionShape::from_array_call(expr);
        let mut children = Operands::default();
        let repeat = if let Expr::Macro(call) = expr
            && call
                .mac
                .path
                .segments
                .last()
                .is_some_and(|s| s.ident == "vec")
            && self.variadics.macro_call(self.module, &call.mac).is_some()
        {
            call.mac
                .parse_body_with(|input: syn::parse::ParseStream| {
                    let value = input.parse::<Expr>()?;
                    input.parse::<Token![;]>()?;
                    Ok([value, input.parse::<Expr>()?])
                })
                .ok()
        } else {
            None
        };
        let macro_args = if let Expr::Macro(call) = expr {
            call.mac
                .parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated)
                .ok()
        } else {
            None
        };
        // A macro may have its own grammar. Treat unrecognized expressions
        // as an indivisible source slice, including comments and delimiters.
        let mut syntax = RustSyntax {
            input_types: Vec::new(),
            title: collection.map_or_else(|| title(expr), |(shape, _)| shape.title().into()),
            inputs: Vec::new(),
            fragments: Vec::new(),
            variadic: None,
            rust_type: None,
        };
        if matches!(expr, Expr::Verbatim(_))
            || (matches!(expr, Expr::Macro(_)) && macro_args.is_none() && repeat.is_none())
        {
            syntax.fragments.push(self.slice(span)?.to_owned());
            return Ok(syntax);
        }
        if let Some((_, array)) = collection {
            children.0.extend(array.elems.iter());
        } else if let Some(args) = &repeat {
            children.0.extend(args.iter());
        } else if let Some(args) = &macro_args {
            children.0.extend(args.iter());
        } else {
            visit::visit_expr(&mut children, expr);
        }
        if let Expr::Call(call) = expr
            && self.entry_source(&call.func).is_some()
        {
            children.0.push(&call.func);
        }
        children
            .0
            .sort_by_key(|operand| operand.span().byte_range().start);

        let mut offset = span.start;
        for operand in children.0 {
            let range = operand.span().byte_range();
            if range.start < offset || range.end > span.end || range.is_empty() || range == span {
                continue;
            }
            let input = self.syntax_node(operand, (depth, operand_level), lanes)?;
            let slot = syntax.inputs.len();
            let mut fragment = self.slice(offset..range.start)?.to_owned();
            let name = if let Some((shape, _)) = collection {
                format!("{} {}", if shape == CollectionShape::Map { "Pair" } else { "Item" }, slot + 1)
            } else if let Expr::Struct(structure) = expr
                && let Some(field) = structure
                    .fields
                    .iter()
                    .find(|field| field.expr.span().byte_range() == range)
            {
                let name = field.member.to_token_stream().to_string();
                if field.colon_token.is_none() {
                    fragment.push_str(&name);
                    fragment.push_str(": ");
                }
                name
            } else if let Expr::Call(call) = expr
                && self.entry_source(&call.func).is_some()
            {
                if slot == 0 {
                    "Callee".into()
                } else {
                    format!("Arg {slot}")
                }
            } else {
                pin_name(expr, slot)
            };
            syntax.inputs.push(name);
            syntax.fragments.push(fragment);
            offset = range.end;
            self.graph.links.push(Link {
                from: input,
                to: Pin {
                    node,
                    slot: first_input + slot,
                },
            });
        }

        syntax.fragments.push(self.slice(offset..span.end)?.into());
        if repeat.is_some() {
            syntax.inputs = vec!["Value".into(), "Count".into()];
            syntax.input_types = vec![String::new(), "usize".into()];
        } else if let Some(args) = self.argument_list(expr, macro_args.as_ref()) {
            syntax.set_variadic(args);
        }
        Ok(syntax)
    }

    fn argument_list(
        &self,
        expr: &Expr,
        macro_args: Option<&Punctuated<Expr, Token![,]>>,
    ) -> Option<VariadicArgs> {
        let (args, delimiter, arity) = match expr {
            _ if let Some((_, array)) = CollectionShape::from_array_call(expr) => (
                &array.elems, array.bracket_token.span,
                super::super::variadics::Arity { minimum: 0, prefix: vec![] },
            ),
            Expr::Array(array) => (
                &array.elems,
                array.bracket_token.span,
                super::super::variadics::Arity {
                    minimum: 0,
                    prefix: vec![],
                },
            ),
            Expr::Tuple(tuple) => (
                &tuple.elems,
                tuple.paren_token.span,
                super::super::variadics::Arity {
                    minimum: 1,
                    prefix: vec![],
                },
            ),
            Expr::Macro(call) => {
                let span = match &call.mac.delimiter {
                    MacroDelimiter::Paren(token) => token.span,
                    MacroDelimiter::Brace(token) => token.span,
                    MacroDelimiter::Bracket(token) => token.span,
                };
                (
                    macro_args?,
                    span,
                    self.variadics.macro_call(self.module, &call.mac)?,
                )
            }
            Expr::Call(call) if let Expr::Path(callee) = call.func.as_ref() => {
                if callee.qself.is_some()
                    || self.entry_source(&call.func).is_some()
                    || callee.path.get_ident().is_some_and(|name| {
                        self.shadowed
                            .contains(&name.to_string(), callee.span().byte_range().start)
                    })
                {
                    return None;
                }
                (
                    &call.args,
                    call.paren_token.span,
                    self.variadics.foreign_call(self.module, &callee.path)?,
                )
            }
            _ => return None,
        };
        let mut separators = vec![None];
        for pair in args.pairs() {
            let offset = if let Some(comma) = pair.punct() {
                let argument_end = pair.value().span().byte_range().end;
                Some(comma.span.byte_range().start.checked_sub(argument_end)?)
            } else {
                None
            };
            separators.push(offset);
        }
        let first_named = if matches!(expr, Expr::Macro(_))
            && arity.prefix.last().is_some_and(|label| label == "Format")
        {
            args.iter()
                .enumerate()
                .skip(arity.prefix.len())
                .find_map(|(slot, arg)| match arg {
                    Expr::Assign(assignment) if matches!(assignment.left.as_ref(), Expr::Path(path) if path.path.get_ident().is_some()) => Some(slot),
                    _ => None,
                })
        } else {
            None
        };
        Some(VariadicArgs {
            editable_target: None,
            opening: delimiter
                .open()
                .byte_range()
                .end
                .checked_sub(expr.span().byte_range().start)?,
            separators,
            minimum: arity.minimum,
            prefix: arity.prefix,
            first_named,
        })
    }

    fn entry_source(&self, expr: &Expr) -> Option<Pin> {
        let Expr::Path(path) = expr else { return None };
        if path.qself.is_some() || !path.attrs.is_empty() {
            return None;
        }
        let name = path.path.get_ident()?.to_string();
        if self
            .shadowed
            .contains(&name, expr.span().byte_range().start)
        {
            return None;
        }
        let node = NodeId(0);
        let slot = self
            .graph
            .nodes
            .get(&node)?
            .entry_inputs
            .iter()
            .position(|input| input.name == name)?;
        Some(Pin {
            node,
            slot: slot + 1,
        })
    }
}

fn operator(expr: &Expr) -> Option<Operator> {
    let (symbols, unary) = match expr {
        Expr::Await(expr) if expr.attrs.is_empty() => return Some(Operator::Await),
        Expr::Try(expr) if expr.attrs.is_empty() => return Some(Operator::Try),
        Expr::Binary(binary) if binary.attrs.is_empty() && !has_let_chain(expr) => {
            (binary.op.to_token_stream(), false)
        }
        Expr::Unary(unary) if unary.attrs.is_empty() => (unary.op.to_token_stream(), true),
        _ => return None,
    };
    let symbol: String = symbols
        .to_string()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    Operator::from_symbol(&symbol, unary)
}

fn has_let_chain(expr: &Expr) -> bool {
    match expr {
        Expr::Let(_) => true,
        Expr::Binary(binary) if matches!(binary.op, syn::BinOp::And(_)) => {
            has_let_chain(&binary.left) || has_let_chain(&binary.right)
        }
        _ => false,
    }
}

#[derive(Default)]
struct Operands<'a>(Vec<&'a Expr>);

impl<'a> Visit<'a> for Operands<'a> {
    fn visit_expr(&mut self, expr: &'a Expr) {
        self.0.push(expr);
    }

    fn visit_expr_call(&mut self, expr: &'a syn::ExprCall) {
        if !matches!(&*expr.func, Expr::Path(_)) {
            self.visit_expr(&expr.func);
        }
        self.0.extend(&expr.args);
    }

    fn visit_field_value(&mut self, field: &'a FieldValue) {
        self.visit_expr(&field.expr);
    }
}

fn title(expr: &Expr) -> String {
    let label = match expr {
        Expr::Path(path) if path.path.segments.len() == 1 && path.qself.is_none() => "Variable",
        Expr::Path(_) => "Rust path",
        Expr::Lit(_) => "Literal",
        Expr::Field(field) => return format!("Field · {}", field.member.to_token_stream()),
        Expr::Call(call) => {
            if let Expr::Path(path) = &*call.func {
                let name = path
                    .path
                    .segments
                    .iter()
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>()
                    .join("::");
                return format!("Call · {name}");
            }
            "Call"
        }
        Expr::MethodCall(call) => return format!("Method · {}", call.method),
        Expr::Macro(call) => {
            if let Some(name) = call.mac.path.segments.last() {
                return format!("Macro · {}!", name.ident);
            }
            "Macro"
        }
        Expr::Struct(value) => {
            if let Some(name) = value.path.segments.last() {
                return format!("Build · {}", name.ident);
            }
            "Build struct"
        }
        Expr::Binary(binary) => return format!("Operator {}", binary.op.to_token_stream()),
        Expr::Unary(unary) => return format!("Operator {}", unary.op.to_token_stream()),
        Expr::If(_) => "If value",
        Expr::Match(_) => "Match value",
        Expr::Closure(_) => "Closure",
        Expr::Block(_) => "Block value",
        Expr::Let(_) => "Match pattern",
        Expr::Reference(_) | Expr::RawAddr(_) => "Borrow",
        Expr::Try(_) => "Propagate error · ?",
        Expr::Await(_) => "Await",
        Expr::Cast(_) => "Cast",
        Expr::Index(_) => "Index",
        Expr::Range(_) => "Range",
        Expr::Array(_) | Expr::Repeat(_) => "Array",
        Expr::Tuple(_) => "Tuple",
        Expr::Paren(_) | Expr::Group(_) => "Group",
        Expr::Async(_) => "Async block",
        Expr::Infer(_) => "Placeholder",
        Expr::TryBlock(_) => "Try block",
        Expr::Yield(_) => "Yield",
        Expr::Unsafe(_) => "Unsafe block",
        Expr::Const(_) => "Const block",
        Expr::Assign(_) => "Assignment",
        Expr::Return(_) => "Return value",
        Expr::Break(_) => "Break value",
        Expr::Continue(_) => "Continue",
        Expr::ForLoop(_) | Expr::While(_) | Expr::Loop(_) => "Loop value",
        _ => "Rust syntax",
    };
    label.into()
}

fn pin_name(expr: &Expr, slot: usize) -> String {
    match (expr, slot) {
        (Expr::MethodCall(_) | Expr::Field(_), 0) => "Receiver".into(),
        (Expr::Binary(_), 0) => "Left".into(),
        (Expr::Binary(_), _) => "Right".into(),
        (Expr::Index(_), 0) => "Collection".into(),
        (Expr::Index(_), _) => "Index".into(),
        (Expr::If(_), 0) => "Condition".into(),
        (Expr::If(_), 1) => "True".into(),
        (Expr::If(_), _) => "False".into(),
        (Expr::Match(_), 0) => "Scrutinee".into(),
        (Expr::Closure(_), _) => "Body".into(),
        (Expr::Call(_) | Expr::Macro(_), _) => format!("Arg {}", slot + 1),
        (Expr::MethodCall(_), _) => format!("Arg {slot}"),
        _ => format!("Value {}", slot + 1),
    }
}
