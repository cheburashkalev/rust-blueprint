use std::{collections::BTreeSet, ops::Range};

use anyhow::{Context, Result, ensure};
use quote::ToTokens;
use syn::{
    Block, FnArg, Pat,
    spanned::Spanned,
    visit::{self, Visit},
};

use crate::graph::EntryInput;

use super::FunctionSettings;

pub(super) fn parameters<'a>(arguments: impl IntoIterator<Item = &'a FnArg>) -> Vec<EntryInput> {
    let mut result = Vec::new();
    for argument in arguments {
        match argument {
            FnArg::Receiver(receiver) => result.push(EntryInput {
                name: receiver.self_token.to_token_stream().to_string(),
                rust_type: receiver.ty.to_token_stream().to_string(),
            }),
            FnArg::Typed(argument) => {
                let ty = match &*argument.pat {
                    Pat::Ident(_) => argument.ty.to_token_stream().to_string(),
                    _ => String::new(),
                };
                let mut bindings = Bindings::default();
                bindings.visit_pat(&argument.pat);
                result.extend(bindings.0.into_iter().map(|name| EntryInput {
                    name,
                    rust_type: ty.clone(),
                }));
            }
        }
    }
    result
}

impl FunctionSettings {
    pub fn entry_inputs(&self) -> Result<Vec<EntryInput>> {
        let arguments = self
            .inputs
            .iter()
            .map(|argument| syn::parse_str::<FnArg>(argument))
            .collect::<syn::Result<Vec<_>>>()
            .context("Enter a valid Rust parameter such as value: i64")?;
        ensure!(
            arguments
                .iter()
                .skip(1)
                .all(|arg| !matches!(arg, FnArg::Receiver(_))),
            "The receiver (self) must be the first input"
        );
        let inputs = parameters(&arguments);
        let names: BTreeSet<_> = inputs.iter().map(|input| &input.name).collect();
        ensure!(names.len() == inputs.len(), "Input names must be unique");
        Ok(inputs)
    }
}

pub(super) fn shadowed(block: &Block) -> Shadowing {
    let mut visitor = Shadowing::default();
    visitor.visit_block(block);
    visitor
}

#[derive(Default)]
pub(super) struct Shadowing {
    ranges: Vec<(Range<usize>, Vec<String>)>,
    block_end: usize,
}

impl Shadowing {
    pub(super) fn contains(&self, name: &str, position: usize) -> bool {
        self.ranges.iter().any(|(range, names)| {
            range.contains(&position) && names.iter().any(|binding| binding == name)
        })
    }

    fn bind(&mut self, pattern: &Pat, range: Range<usize>) {
        let mut names = Bindings::default();
        names.visit_pat(pattern);
        self.ranges.push((range, names.0));
    }
}

impl<'ast> Visit<'ast> for Shadowing {
    fn visit_block(&mut self, block: &'ast Block) {
        let end = block.brace_token.span.close().byte_range().start;
        let previous = std::mem::replace(&mut self.block_end, end);
        visit::visit_block(self, block);
        self.block_end = previous;
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        self.bind(
            &local.pat,
            local.semi_token.span.byte_range().end..self.block_end,
        );
        visit::visit_local(self, local);
    }

    fn visit_expr_closure(&mut self, closure: &'ast syn::ExprClosure) {
        let range = closure.body.span().byte_range();
        for param in &closure.inputs {
            self.bind(param, range.clone());
        }
        visit::visit_expr_closure(self, closure);
    }

    fn visit_arm(&mut self, arm: &'ast syn::Arm) {
        self.bind(
            &arm.pat,
            arm.pat.span().byte_range().end..arm.span().byte_range().end,
        );
        visit::visit_arm(self, arm);
    }

    fn visit_expr_for_loop(&mut self, loop_: &'ast syn::ExprForLoop) {
        self.bind(&loop_.pat, loop_.body.span().byte_range());
        visit::visit_expr_for_loop(self, loop_);
    }

    fn visit_expr_let(&mut self, expression: &'ast syn::ExprLet) {
        // Keep potentially shadowed references local throughout a let-chain.
        self.bind(
            &expression.pat,
            expression.expr.span().byte_range().end..self.block_end,
        );
        visit::visit_expr_let(self, expression);
    }
}

#[derive(Default)]
struct Bindings(Vec<String>);

impl<'ast> Visit<'ast> for Bindings {
    fn visit_pat_ident(&mut self, pattern: &'ast syn::PatIdent) {
        let name = pattern.ident.to_string();
        if !self.0.contains(&name) {
            self.0.push(name);
        }
        visit::visit_pat_ident(self, pattern);
    }
}
