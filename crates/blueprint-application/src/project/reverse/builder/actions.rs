use anyhow::{Context, Result};
use syn::{Expr, Stmt, spanned::Spanned, token::Semi};

use super::Builder;
use crate::graph::{Assignment, Kind, Link, Pin, RustAction, RustSyntax};

impl Builder<'_> {
    pub(super) fn simple_statement(
        &mut self,
        flow: Pin,
        depth: f32,
        statement: &Stmt,
    ) -> Result<Pin> {
        let kind = match statement {
            Stmt::Expr(expr, semicolon) => {
                return self.expression(flow, depth, (expr, semicolon.as_ref()));
            }
            Stmt::Local(local) => {
                let code = self.slice(local.span().byte_range())?;
                let binding = self.local_binding(local, code)?;
                let value = if binding.is_some() { "" } else { code };
                let next = self.add(
                    flow,
                    depth,
                    Kind::RustAction(RustAction::Declaration),
                    value,
                    0,
                )?;
                self.graph
                    .nodes
                    .get_mut(&next.node)
                    .context("Missing declaration node")?
                    .local_binding = binding;
                return Ok(next);
            }
            Stmt::Item(_) => Kind::RustAction(RustAction::Item),
            Stmt::Macro(call) => {
                let expr = Expr::Macro(syn::ExprMacro {
                    attrs: call.attrs.clone(),
                    mac: call.mac.clone(),
                });
                return self.expression(flow, depth, (&expr, call.semi_token.as_ref()));
            }
        };
        let code = self.slice(statement.span().byte_range())?;
        self.add(flow, depth, kind, code, 0)
    }

    pub(super) fn expression(
        &mut self,
        flow: Pin,
        depth: f32,
        (expr, semi): (&Expr, Option<&Semi>),
    ) -> Result<Pin> {
        let semicolon = semi.is_some();
        let span = expr.span().byte_range();
        let end = semi.map_or(span.end, |token| token.span.byte_range().start);
        if matches!(expr, Expr::Call(_) | Expr::MethodCall(_) | Expr::Macro(_)) {
            return self.invoke(flow, depth, expr, semi);
        }
        let assignment = match expr {
            Expr::Assign(assign) => Some((
                Assignment::Set,
                &*assign.left,
                &*assign.right,
                assign.attrs.is_empty(),
            )),
            Expr::Binary(binary) => Assignment::compound(&binary.op)
                .map(|op| (op, &*binary.left, &*binary.right, binary.attrs.is_empty())),
            _ => None,
        };
        if let Some((operator, target, value, no_attributes)) = assignment {
            let separator =
                self.slice(target.span().byte_range().end..value.span().byte_range().start)?;
            if no_attributes && !separator.contains("//") && !separator.contains("/*") {
                if operator == Assignment::Set
                    && let Some(name) = self.local_path(target)
                {
                    let range = value.span().byte_range();
                    let last = semi.map_or(span.end, |token| token.span.byte_range().end);
                    let syntax = RustSyntax {
                        input_types: Vec::new(),
                        title: format!("Set · {name}"),
                        inputs: vec!["Value".into()],
                        fragments: vec![
                            self.slice(span.start..range.start)?.into(),
                            self.slice(range.end..last)?.into(),
                        ],
                        rust_type: None,
                        variadic: None,
                    };
                    let row = self.row;
                    let next = self.add(flow, depth, Kind::VariableSet, "", 0)?;
                    self.row = row;
                    self.graph
                        .nodes
                        .get_mut(&next.node)
                        .context("Missing Set node")?
                        .syntax = Some(syntax);
                    let from = self.value_node(depth, value)?;
                    self.row += 1.0;
                    self.graph.connect(Link {
                        from,
                        to: Pin {
                            node: next.node,
                            slot: 1,
                        },
                    })?;
                    return Ok(next);
                }
                let row = self.row;
                let next = self.add(flow, depth, Kind::RustAssign(operator, semicolon), "", 0)?;
                self.row = row;
                let inputs = self.assignment_operands(depth, target, value)?;
                for (index, from) in inputs.into_iter().enumerate() {
                    self.graph.connect(Link {
                        from,
                        to: Pin {
                            node: next.node,
                            slot: index + 1,
                        },
                    })?;
                }
                return Ok(next);
            }
        }
        let (action, value) = match expr {
            Expr::Continue(_) => {
                let last = semi.map_or(end, |token| token.span.byte_range().end);
                let code = self.slice(span.start..last)?;
                return self.add(flow, depth, Kind::RustAction(RustAction::Continue), code, 0);
            }
            Expr::Verbatim(tokens) if tokens.is_empty() => {
                return self.add(
                    flow,
                    depth,
                    Kind::RustAction(RustAction::Empty),
                    if semicolon { ";" } else { "" },
                    0,
                );
            }
            _ if assignment.is_some() => (
                RustAction::Assign(semicolon),
                assignment.map(|(_, _, value, _)| value),
            ),
            Expr::Return(ret) => (RustAction::Return(semicolon), ret.expr.as_deref()),
            Expr::Break(exit) => (RustAction::Break(semicolon), exit.expr.as_deref()),
            _ => (RustAction::Evaluate(semicolon), Some(expr)),
        };
        let kind = Kind::RustAction(action);
        let Some(value) = value else {
            let prefix = self.slice(span.start..end)?.trim_end();
            return self.add(flow, depth, kind, prefix, 0);
        };
        let split = value.span().byte_range().start;
        let prefix = self.slice(span.start..split)?.trim_end();
        self.with_value(flow, depth, (kind, prefix, value))
    }

    pub(super) fn with_value(
        &mut self,
        flow: Pin,
        depth: f32,
        (kind, prefix, expression): (Kind, &str, &Expr),
    ) -> Result<Pin> {
        let row = self.row;
        let next = self.add(flow, depth, kind, prefix, 0)?;
        self.row = row;
        let value = self.value_node(depth, expression)?;
        self.row += 1.0;
        self.graph.connect(Link {
            from: value,
            to: Pin {
                node: next.node,
                slot: 1,
            },
        })?;
        Ok(next)
    }
}
