use std::ops::Range;

use anyhow::{Context, Result};
use syn::spanned::Spanned;

use super::{Function, Functions, interior};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MemberKind {
    Constant,
    Static,
    Macro,
}

pub struct Member {
    pub name_offset: usize,
    pub name: String,
    pub kind: MemberKind,
    pub range: Range<usize>,
    pub rust_type: Option<String>,
    scope: Vec<String>,
    read_scope: Option<Vec<String>>,
}

impl Functions {
    pub(super) fn add_member(
        &mut self,
        ident: &syn::Ident,
        span: proc_macro2::Span,
        kind: MemberKind,
        rust_type: Option<&syn::Type>,
        visibility: Option<&syn::Visibility>,
    ) {
        let range = span.byte_range();
        let name = self
            .scope
            .iter()
            .cloned()
            .chain([ident.to_string()])
            .collect::<Vec<_>>()
            .join("::");
        use quote::ToTokens;
        self.members.push(Member {
            name_offset: ident.span().byte_range().start + self.offset,
            name,
            kind,
            range: (range.start + self.offset)..(range.end + self.offset),
            rust_type: rust_type.map(|ty| ty.to_token_stream().to_string()),
            scope: self.scope.clone(),
            read_scope: visibility
                .and_then(|v| crate::project::rust_modules::limit_scope(&self.scope, &[], v)),
        });
    }
}

impl Member {
    pub fn readable_from(&self, caller: &Function) -> bool {
        self.read_scope
            .as_ref()
            .is_some_and(|scope| caller.module.starts_with(scope))
    }

    pub fn value_path(&self, caller: &Function) -> String {
        let name = self
            .name
            .rsplit_once("::")
            .map_or(self.name.as_str(), |(_, name)| name);
        super::relative_item_path(&caller.module, &self.scope, name)
    }

    pub fn macro_invocation(
        &self,
        caller: &Function,
        source: &str,
    ) -> Result<crate::graph::RustSyntax> {
        let definition = source
            .get(self.range.clone())
            .context("Missing macro definition")?;
        let item: syn::ItemMacro =
            syn::parse_str(definition).context("Invalid macro definition")?;
        let name = item.ident.context("Missing macro name")?;
        let path = if item
            .attrs
            .iter()
            .any(|attr| attr.path().is_ident("macro_export"))
        {
            format!("crate::{name}")
        } else {
            anyhow::ensure!(
                caller.module.starts_with(&self.scope) && self.range.end <= caller.item_range.start,
                "Macro {name}! is outside this function's scope"
            );
            name.to_string()
        };
        super::variadics::invocation(&item.mac, &name, &path)
    }
}

impl Function {
    pub fn insert_local(&self, source: &mut String, statement: &str) -> Result<()> {
        let block = self
            .block
            .as_ref()
            .context("Select a function with a body to add a local variable")?;
        let position = block.stmts.first().map_or_else(
            || interior(&block.brace_token).end,
            |statement| statement.span().byte_range().start,
        ) + self.offset;
        source
            .get(position..)
            .context("Invalid function body range")?;
        let newline = if source.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        source.insert_str(position, &format!("{newline}    {statement}{newline}"));
        Ok(())
    }
}
