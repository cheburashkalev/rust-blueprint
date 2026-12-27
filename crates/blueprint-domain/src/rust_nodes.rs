use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use quote::ToTokens;
use serde::{Deserialize, Serialize};
use syn::{FnArg, Item, Pat, ReturnType, Signature};

mod documentation;
pub mod standard;
pub use documentation::{Documentation, type_path};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct RustFunction {
    pub path: String,
    pub parameters: Vec<Parameter>,
    pub returns: String,
    #[serde(default)]
    pub method: bool,
    #[serde(default)]
    pub docs: Documentation,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Parameter {
    pub name: String,
    pub rust_type: String,
    pub value: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct RustModule {
    pub name: String,
    pub source: String,
    pub functions: Vec<RustFunction>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub types: BTreeMap<String, Documentation>,
}

impl RustFunction {
    pub fn from_signature(path: String, signature: &Signature) -> Option<Self> {
        if signature.unsafety.is_some() || signature.variadic.is_some() {
            return None;
        }
        let mut parameters = Vec::new();
        let mut method = false;
        for (index, parameter) in signature.inputs.iter().enumerate() {
            let parameter = match parameter {
                FnArg::Typed(parameter) => parameter,
                FnArg::Receiver(receiver) => {
                    method = true;
                    parameters.push(Parameter {
                        name: "self".into(),
                        rust_type: receiver.to_token_stream().to_string(),
                        value: String::new(),
                    });
                    continue;
                }
            };
            let name = match parameter.pat.as_ref() {
                Pat::Ident(binding) => binding.ident.to_string(),
                _ => format!("arg{}", index + 1),
            };
            parameters.push(Parameter {
                name,
                rust_type: parameter.ty.to_token_stream().to_string(),
                value: String::new(),
            });
        }
        let mut returns = match &signature.output {
            ReturnType::Default => "()".into(),
            ReturnType::Type(_, ty) => ty.to_token_stream().to_string(),
        };
        if signature.asyncness.is_some() {
            returns = format!("impl std::future::Future<Output = {returns}>");
        }
        Some(Self {
            path,
            parameters,
            returns,
            method,
            docs: Documentation {
                signature: signature.to_token_stream().to_string(),
                ..Documentation::default()
            },
        })
    }

    pub fn receiver_owner(&self) -> Option<&str> {
        self.generic_receiver()
            .or_else(|| self.path.rsplit_once("::").map(|(owner, _)| owner))
    }

    /// These documented APIs use the implementation's T in both the receiver
    /// and the pin signatures. Rustdoc doesn't include impl parameters in the
    /// function declaration of an inherent method.
    pub fn generic_receiver(&self) -> Option<&'static str> {
        match self.path.as_str() {
            "std::primitive::slice::contains" => Some("[T]"),
            "std::vec::Vec::as_slice" | "std::vec::Vec::as_mut_slice" => Some("std::vec::Vec<T>"),
            _ => None,
        }
    }

    pub fn has_result(&self) -> bool {
        !matches!(self.returns.trim(), "" | "()" | "!")
    }
}

pub fn import(name: String, source: &str, index: usize) -> Result<RustModule> {
    let mut file = syn::parse_file(source)?;
    let mut functions = Vec::new();
    let mut types = BTreeMap::new();
    for item in &mut file.items {
        if let Some((name, docs)) = documentation::type_item(item) {
            types.insert(name, docs);
        }
        let Item::Fn(function) = item else {
            continue;
        };
        if function.sig.ident == "main"
            || function
                .attrs
                .iter()
                .any(|attr| attr.path().is_ident("test"))
        {
            continue;
        }
        let path = format!("blueprint_module_{index}::{}", function.sig.ident);
        if let Some(mut node) = RustFunction::from_signature(path, &function.sig) {
            node.docs.summary = documentation::doc_comments(&function.attrs);
            function.vis = syn::parse_quote!(pub(super));
            functions.push(node);
        }
    }
    ensure!(
        !functions.is_empty(),
        "No supported top-level Rust functions in {name}"
    );
    let source = file.into_token_stream().to_string();
    Ok(RustModule {
        name,
        source,
        functions,
        types,
    })
}

pub fn validate_expression(source: &str) -> syn::Result<()> {
    syn::parse_str::<syn::Expr>(source).map(|_| ())
}
