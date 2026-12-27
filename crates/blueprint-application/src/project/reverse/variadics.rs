use std::collections::BTreeMap;

use anyhow::{Context, Result};
use proc_macro2::{Delimiter, TokenTree};
use syn::{FnArg, Item, Macro, Pat, PathArguments, spanned::Spanned};

use crate::graph::{RustSyntax, VariadicArgs};

#[derive(Default)]
pub(super) struct Variadics {
    foreign: BTreeMap<Vec<String>, BTreeMap<String, Option<Vec<String>>>>,
    macros: BTreeMap<Vec<String>, Vec<MacroRule>>,
}

struct MacroRule {
    name: String,
    end: usize,
    minimum: Option<usize>,
}

pub(super) struct Arity {
    pub minimum: usize,
    pub prefix: Vec<String>,
}

impl Variadics {
    pub(super) fn from_items(items: &[Item]) -> Self {
        let mut result = Self::default();
        result.collect(items, &mut Vec::new());
        result
    }

    fn collect(&mut self, items: &[Item], module: &mut Vec<String>) {
        for item in items {
            match item {
                Item::Mod(item) if let Some((_, items)) = &item.content => {
                    module.push(item.ident.to_string());
                    self.collect(items, module);
                    module.pop();
                }
                Item::ForeignMod(item) => {
                    let functions = self.foreign.entry(module.clone()).or_default();
                    for item in &item.items {
                        let syn::ForeignItem::Fn(item) = item else {
                            continue;
                        };
                        let prefix = item.sig.variadic.as_ref().map(|_| {
                            item.sig
                                .inputs
                                .iter()
                                .enumerate()
                                .map(|(slot, input)| {
                                    if let FnArg::Typed(input) = input
                                        && let Pat::Ident(pattern) = input.pat.as_ref()
                                    {
                                        return pattern.ident.to_string();
                                    }
                                    format!("Parameter {}", slot + 1)
                                })
                                .collect()
                        });
                        functions
                            .entry(item.sig.ident.to_string())
                            .and_modify(|existing| {
                                if *existing != prefix {
                                    *existing = None;
                                }
                            })
                            .or_insert(prefix);
                    }
                }
                Item::Macro(item) if item.mac.path.is_ident("macro_rules") => {
                    if let Some(name) = &item.ident {
                        self.macros
                            .entry(module.clone())
                            .or_default()
                            .push(MacroRule {
                                name: name.to_string(),
                                end: item.span().byte_range().end,
                                minimum: repetition_minimum(&item.mac),
                            });
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn foreign_call(&self, module: &[String], path: &syn::Path) -> Option<Arity> {
        if path.leading_colon.is_some()
            || path
                .segments
                .iter()
                .any(|part| !matches!(part.arguments, PathArguments::None))
        {
            return None;
        }
        let segments = path
            .segments
            .iter()
            .map(|part| part.ident.to_string())
            .collect::<Vec<_>>();
        let (scope, function) = match segments.as_slice() {
            [name] => (module, name),
            [root, name] if root == "self" => (module, name),
            [root, middle @ .., name] if root == "crate" => (middle, name),
            [root, name] if root == "super" => (module.split_last()?.1, name),
            _ => return None,
        };
        let prefix = self.foreign.get(scope)?.get(function)?.as_ref()?.clone();
        Some(Arity {
            minimum: prefix.len(),
            prefix,
        })
    }

    pub(super) fn macro_call(&self, module: &[String], mac: &Macro) -> Option<Arity> {
        let segments = mac
            .path
            .segments
            .iter()
            .map(|part| &part.ident)
            .collect::<Vec<_>>();
        let name = match segments.as_slice() {
            [name] if mac.path.leading_colon.is_none() => {
                let start = mac.span().byte_range().start;
                for depth in (0..=module.len()).rev() {
                    if let Some(rule) = self.macros.get(&module[..depth]).and_then(|rules| {
                        rules
                            .iter()
                            .rev()
                            .find(|rule| rule.end <= start && **name == rule.name)
                    }) {
                        return Some(Arity {
                            minimum: rule.minimum?,
                            prefix: Vec::new(),
                        });
                    }
                }
                name
            }
            [root, name] if *root == "std" || *root == "core" => name,
            _ => return None,
        };
        let (minimum, prefix): (_, &[_]) = match name.to_string().as_str() {
            "print" | "eprint" | "format" | "format_args" => (1, &["Format"]),
            "println" | "eprintln" | "panic" | "todo" | "unimplemented" | "unreachable" => {
                (0, &["Format"])
            }
            "write" => (2, &["Writer", "Format"]),
            "writeln" => (1, &["Writer", "Format"]),
            "assert" | "debug_assert" => (1, &["Condition", "Format"]),
            "assert_eq" | "assert_ne" | "debug_assert_eq" | "debug_assert_ne" => {
                (2, &["Left", "Right", "Format"])
            }
            "vec" | "dbg" | "concat" => (0, &[]),
            _ => return None,
        };
        Some(Arity {
            minimum,
            prefix: prefix.iter().map(ToString::to_string).collect(),
        })
    }
}

fn repetition_minimum(mac: &Macro) -> Option<usize> {
    matchers(mac).filter_map(|matcher| repeated(&matcher)).min()
}

pub(super) fn invocation(mac: &Macro, name: &syn::Ident, path: &str) -> Result<RustSyntax> {
    let minimum = repetition_minimum(mac);
    let inputs = if let Some(minimum) = minimum {
        (1..=minimum).map(|index| format!("Arg {index}")).collect()
    } else {
        matchers(mac)
            .find_map(|tokens| {
                if tokens.is_empty() {
                    return Some(Vec::new());
                }
                tokens
                    .split(|token| punct(token, ','))
                    .map(binding_name)
                    .collect()
            })
            .with_context(|| {
                format!("{name}! needs a rule with comma-separated expression arguments")
            })?
    };
    let opening = format!("{path}!(");
    let mut fragments = vec![opening.clone()];
    if !inputs.is_empty() {
        fragments.extend(std::iter::repeat_n(", ".to_owned(), inputs.len() - 1));
        fragments.push(");".into());
    } else {
        fragments[0].push_str(");");
    }
    let mut syntax = RustSyntax {
        input_types: Vec::new(),
        title: format!("Macro · {name}!"),
        inputs,
        fragments,
        variadic: None,
        rust_type: None,
    };
    if let Some(minimum) = minimum {
        let separators = syntax
            .fragments
            .iter()
            .map(|fragment| fragment.starts_with(',').then_some(0))
            .collect();
        syntax.set_variadic(VariadicArgs {
            editable_target: None,
            opening: opening.len(),
            separators,
            minimum,
            prefix: Vec::new(),
            first_named: None,
        });
    }
    Ok(syntax)
}

fn matchers(mac: &Macro) -> impl Iterator<Item = Vec<TokenTree>> {
    let tokens = mac.tokens.clone().into_iter().collect::<Vec<_>>();
    tokens
        .split(|token| punct(token, ';') || punct(token, ','))
        .filter_map(|arm| match arm {
            [
                TokenTree::Group(matcher),
                equals,
                arrow,
                TokenTree::Group(_),
            ] if punct(equals, '=') && punct(arrow, '>') => {
                Some(matcher.stream().into_iter().collect())
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .into_iter()
}

fn binding_name(tokens: &[TokenTree]) -> Option<String> {
    let [
        dollar,
        TokenTree::Ident(name),
        colon,
        TokenTree::Ident(fragment),
    ] = tokens
    else {
        return None;
    };
    (punct(dollar, '$')
        && punct(colon, ':')
        && matches!(fragment.to_string().as_str(), "expr" | "expr_2021"))
    .then(|| name.to_string())
}

fn repeated(matcher: &[TokenTree]) -> Option<usize> {
    let [dollar, TokenTree::Group(binding), comma, repeat, tail @ ..] = matcher else {
        return None;
    };
    if !punct(dollar, '$') || !punct(comma, ',') || binding.delimiter() != Delimiter::Parenthesis {
        return None;
    }
    let binding = binding.stream().into_iter().collect::<Vec<_>>();
    binding_name(&binding)?;
    if !tail.is_empty() {
        let [dollar, TokenTree::Group(trailing), optional] = tail else {
            return None;
        };
        if !punct(dollar, '$')
            || !punct(optional, '?')
            || trailing.delimiter() != Delimiter::Parenthesis
            || !matches!(trailing.stream().into_iter().collect::<Vec<_>>().as_slice(), [comma] if punct(comma, ','))
        {
            return None;
        }
    }
    if punct(repeat, '*') {
        Some(0)
    } else if punct(repeat, '+') {
        Some(1)
    } else {
        None
    }
}

fn punct(token: &TokenTree, sign: char) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == sign)
}
