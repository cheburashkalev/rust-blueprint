use super::{Range, interior};
use crate::{
    compiler::NodeSpans,
    graph::{Graph, Kind, Link, LocalBinding, LoopKind, MatchArm, Pin, RustAction},
};
use anyhow::{Context, Result};
use syn::{Block, Expr, Stmt, spanned::Spanned};

mod actions;
mod syntax;

// Match 220-wide editor cards with a 24-unit gap on freshly imported graphs.
const COLUMN: f32 = 244.0;
pub(super) struct Builder<'a> {
    pub(super) source: &'a str,
    pub(super) graph: Graph,
    pub(super) row: f32,
    pub(super) shadowed: super::entry::Shadowing,
    pub(super) body_start: usize,
    pub(super) spans: NodeSpans,
    pub(super) variadics: &'a super::Variadics,
    pub(super) module: &'a [String],
}

impl<'a> Builder<'a> {
    pub(super) fn block(&mut self, block: &Block, mut flow: Pin, depth: f32) -> Result<()> {
        let range = interior(&block.brace_token);
        let mut offset = range.start;
        for statement in &block.stmts {
            let span = statement.span().byte_range();
            flow = self.gap(flow, depth, offset..span.start)?;
            flow = self.statement(flow, depth, statement)?;
            self.record(span.clone(), flow);
            offset = span.end;
        }
        self.gap(flow, depth, offset..range.end)?;
        Ok(())
    }

    fn gap(&mut self, flow: Pin, depth: f32, gap: Range<usize>) -> Result<Pin> {
        let raw = self
            .source
            .get(gap.clone())
            .context("Invalid Rust source range")?;
        let code = raw.trim();
        if code.is_empty() {
            return Ok(flow);
        }
        let comment = self.add(flow, depth, Kind::RustAction(RustAction::Comment), code, 0)?;
        let start = gap.start + raw.len() - raw.trim_start().len();
        self.record(start..start + code.len(), comment);
        Ok(comment)
    }

    fn statement(&mut self, flow: Pin, depth: f32, statement: &Stmt) -> Result<Pin> {
        match statement {
            Stmt::Local(local) if local.init.is_some() => return self.local(flow, depth, local),
            Stmt::Expr(Expr::Match(value), semicolon) if value.attrs.is_empty() => {
                return self.match_node(flow, depth, (value, semicolon.is_some()));
            }
            Stmt::Expr(expr, semicolon) => match expr {
                Expr::If(branch) if semicolon.is_none() && branch.attrs.is_empty() => {
                    return self.if_node(flow, depth, (branch, Kind::RustIf));
                }
                Expr::Loop(loop_) if loop_.attrs.is_empty() => {
                    return self.loop_node(flow, depth, expr, semicolon.is_some());
                }
                Expr::While(loop_) if loop_.attrs.is_empty() => {
                    return self.loop_node(flow, depth, expr, semicolon.is_some());
                }
                Expr::ForLoop(loop_) if loop_.attrs.is_empty() => {
                    return self.loop_node(flow, depth, expr, semicolon.is_some());
                }
                _ => {}
            },
            _ => {}
        }
        self.simple_statement(flow, depth, statement)
    }

    fn local(&mut self, flow: Pin, depth: f32, local: &syn::Local) -> Result<Pin> {
        let init = local.init.as_ref().context("Missing Rust initializer")?;
        let kind = if init.diverge.is_some() {
            Kind::RustLetElse
        } else {
            Kind::RustLet
        };
        let equal = init.eq_token.span.byte_range();
        let binding = self
            .slice(local.span().byte_range().start..equal.start)?
            .trim_end();
        let structured = self.local_binding(local, binding)?;
        let prefix = if structured.is_some() { "" } else { binding };
        let next = self.with_value(flow, depth, (kind, prefix, &init.expr))?;
        self.graph
            .nodes
            .get_mut(&next.node)
            .context("Missing local node")?
            .local_binding = structured;
        if let Some((_, body)) = &init.diverge {
            let entry = Pin {
                node: next.node,
                slot: 1,
            };
            match &**body {
                Expr::Block(block) if block.attrs.is_empty() && block.label.is_none() => {
                    self.block(&block.block, entry, depth + 1.0)?;
                }
                expr => {
                    self.expression(entry, depth + 1.0, (expr, None))?;
                }
            }
        }
        Ok(next)
    }

    fn local_binding(&self, local: &syn::Local, prefix: &str) -> Result<Option<LocalBinding>> {
        if !local.attrs.is_empty() || prefix.contains("//") || prefix.contains("/*") {
            return Ok(None);
        }
        let (pattern, rust_type) = match &local.pat {
            syn::Pat::Type(pattern) => (&*pattern.pat, self.slice(pattern.ty.span().byte_range())?),
            pattern => (pattern, ""),
        };
        let binding = if let syn::Pat::Ident(pattern) = pattern
            && pattern.subpat.is_none()
            && pattern.attrs.is_empty()
        {
            LocalBinding::Named {
                name: pattern.ident.to_string(),
                rust_type: rust_type.into(),
                mutable: pattern.mutability.is_some(),
                by_ref: pattern.by_ref.is_some(),
            }
        } else {
            LocalBinding::Pattern(self.slice(local.pat.span().byte_range())?.into())
        };
        Ok(Some(binding))
    }

    fn if_node(
        &mut self,
        flow: Pin,
        depth: f32,
        (branch, kind): (&syn::ExprIf, Kind),
    ) -> Result<Pin> {
        let next = self.with_value(flow, depth, (kind, "", &branch.cond))?;
        let next = Pin { slot: 2, ..next };
        self.block(
            &branch.then_branch,
            Pin {
                node: next.node,
                slot: 0,
            },
            depth + 1.0,
        )?;
        if let Some((_, other)) = &branch.else_branch {
            let entry = Pin {
                node: next.node,
                slot: 1,
            };
            match &**other {
                Expr::If(nested) if nested.attrs.is_empty() => {
                    self.if_node(entry, depth + 1.0, (nested, Kind::RustElseIf))?;
                }
                Expr::Block(block) if block.attrs.is_empty() && block.label.is_none() => {
                    let before = self.row;
                    self.block(&block.block, entry, depth + 1.0)?;
                    if before == self.row {
                        self.add(
                            entry,
                            depth + 1.0,
                            Kind::RustAction(RustAction::Empty),
                            "",
                            0,
                        )?;
                    }
                }
                expr => {
                    self.expression(entry, depth + 1.0, (expr, None))?;
                }
            }
        }
        Ok(next)
    }

    fn match_node(
        &mut self,
        flow: Pin,
        depth: f32,
        (value, semicolon): (&syn::ExprMatch, bool),
    ) -> Result<Pin> {
        let next = self.with_value(flow, depth, (Kind::RustMatch(semicolon), "", &value.expr))?;
        self.record(value.match_token.span.byte_range(), next);
        for (index, arm) in value.arms.iter().enumerate() {
            let pattern = self
                .slice(
                    arm.span().byte_range().start..arm.fat_arrow_token.span().byte_range().start,
                )?
                .trim()
                .to_owned();
            let block = match &*arm.body {
                Expr::Block(block) if block.attrs.is_empty() && block.label.is_none() => {
                    Some(&block.block)
                }
                _ => None,
            };
            self.graph
                .nodes
                .get_mut(&next.node)
                .context("Missing match node")?
                .match_arms
                .push(MatchArm {
                    pattern,
                    block: block.is_some(),
                });
            let entry = Pin {
                node: next.node,
                slot: index + 1,
            };
            let row = self.row;
            if let Some(block) = block {
                self.block(block, entry, depth + 1.0)?;
            } else {
                self.expression(entry, depth + 1.0, (&arm.body, None))?;
            }
            if self.row == row {
                self.add(
                    entry,
                    depth + 1.0,
                    Kind::RustAction(RustAction::Empty),
                    "",
                    0,
                )?;
            }
        }
        Ok(next)
    }

    fn loop_node(
        &mut self,
        flow: Pin,
        depth: f32,
        expression: &Expr,
        semicolon: bool,
    ) -> Result<Pin> {
        let (kind, body, label, value, binding) = match expression {
            Expr::While(expr) => (
                LoopKind::While,
                &expr.body,
                &expr.label,
                Some(&*expr.cond),
                "",
            ),
            Expr::ForLoop(expr) => (
                LoopKind::For,
                &expr.body,
                &expr.label,
                Some(&*expr.expr),
                self.slice(expr.pat.span().byte_range())?,
            ),
            Expr::Loop(expr) => (LoopKind::Infinite, &expr.body, &expr.label, None, ""),
            _ => unreachable!(),
        };
        let header = self
            .slice(
                expression.span().byte_range().start
                    ..body.brace_token.span.open().byte_range().start,
            )?
            .trim_end();
        let next = if !semicolon && (header.contains("//") || header.contains("/*")) {
            self.add(flow, depth, Kind::RustLoop, header, 0)?
        } else if let Some(value) = value {
            self.with_value(flow, depth, (Kind::Loop(kind, semicolon), binding, value))?
        } else {
            self.add(flow, depth, Kind::Loop(kind, semicolon), "", 0)?
        };
        if matches!(self.graph.nodes[&next.node].kind, Kind::Loop(LoopKind::For, _))
            && let Expr::ForLoop(loop_) = expression
            && let syn::Pat::Ident(binding) = &*loop_.pat
        {
            self.record(binding.ident.span().byte_range(), next);
        }
        if let Some(label) = label {
            self.graph
                .nodes
                .get_mut(&next.node)
                .context("Missing loop node")?
                .loop_label = label.name.to_string();
        }
        self.block(
            body,
            Pin {
                node: next.node,
                slot: 0,
            },
            depth + 1.0,
        )?;
        Ok(Pin { slot: 1, ..next })
    }

    fn slice(&self, range: Range<usize>) -> Result<&'a str> {
        self.source.get(range).context("Invalid Rust source range")
    }

    fn record(&mut self, range: Range<usize>, pin: Pin) {
        if range.start >= self.body_start {
            self.spans.insert(
                (range.start - self.body_start)..(range.end - self.body_start),
                pin.node,
            );
        }
    }

    fn add(&mut self, from: Pin, depth: f32, kind: Kind, code: &str, exit: usize) -> Result<Pin> {
        let node = self
            .graph
            .add(kind, [288.0 + depth * COLUMN, 45.0 + self.row * 152.0])?;
        self.graph
            .nodes
            .get_mut(&node)
            .context("Missing imported node")?
            .value = code.into();
        self.graph.connect(Link {
            from,
            to: Pin { node, slot: 0 },
        })?;
        self.row += 1.0;
        Ok(Pin { node, slot: exit })
    }
}
