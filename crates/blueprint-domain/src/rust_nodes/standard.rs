use std::collections::BTreeMap;
use super::{Documentation, RustFunction};

pub struct StandardLibrary {
    pub functions: Vec<RustFunction>,
    pub types: BTreeMap<String, Documentation>,
}

impl StandardLibrary {
    pub fn function_docs(&self, path: &str) -> Option<&Documentation> {
        let index = self
            .functions
            .binary_search_by(|function| function.path.as_str().cmp(path))
            .ok()?;
        self.functions.get(index).map(|function| &function.docs)
    }

    pub fn type_docs(&self, path: &str) -> Option<&Documentation> {
        let canonical = match path {
            "Option" | "option::Option" => "std::option::Option",
            "Result" | "result::Result" => "std::result::Result",
            "String" | "string::String" => "std::string::String",
            "Vec" | "vec::Vec" => "std::vec::Vec",
            "Box" | "boxed::Box" => "std::boxed::Box",
            path => path,
        };
        if let Some(docs) = self.types.get(canonical) {
            return Some(docs);
        }
        let suffix = format!("::{canonical}");
        let mut matches = self
            .types
            .iter()
            .filter(|(name, _)| name.ends_with(&suffix));
        let (_, docs) = matches.next()?;
        matches.next().is_none().then_some(docs)
    }
}

/// The core slice membership node remains available on minimal rustup toolchains.
pub fn slice_contains() -> RustFunction {
    RustFunction {
        path: "std::primitive::slice::contains".into(),
        parameters: vec![
            super::Parameter { name: "self".into(), rust_type: "&self".into(), value: String::new() },
            super::Parameter { name: "x".into(), rust_type: "&T".into(), value: String::new() },
        ],
        returns: "bool".into(),
        method: true,
        docs: Documentation {
            signature: "pub fn contains(&self, x: &T) -> bool where T: PartialEq".into(),
            summary: "Returns whether the slice contains an element equal to the given value.".into(),
            url: Some("https://doc.rust-lang.org/std/primitive.slice.html#method.contains".into()),
        },
    }
}

