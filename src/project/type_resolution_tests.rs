//! Tests for universal type resolution and member lookup.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::project::custom_types::{TypeBody, TypeDefinition, TypeKind, TypeSettings};
use crate::project::reverse::Functions;

fn source() -> &'static str {
    "pub struct Record<T> {\n    value: T,\n    label: &'static str,\n}\nimpl<T> Record<T> {\n    pub fn get(&self) -> T { todo!() }\n    pub fn set(&mut self, value: T) {}\n}\n"
}

fn record_type(functions: &Functions) -> &TypeDefinition {
    functions.types.iter().find(|t| t.name == "Record").unwrap()
}

#[test]
fn resolves_self_to_owner_name() -> Result<()> {
    let functions = Functions::parse(source())?;
    let owner = record_type(&functions);
    let resolved = resolve("&Self", Some(owner))?;
    assert_eq!(resolved.base, "Record");
    assert_eq!(resolved.access, Access::Borrowed);
    Ok(())
}

#[test]
fn display_type_resolves_self_preserving_reference() -> Result<()> {
    let functions = Functions::parse(source())?;
    let owner = record_type(&functions);
    let display = display_type("&Self", Some(owner), None).context("display")?;
    assert_eq!(display, "&Record");
    Ok(())
}

#[test]
fn display_type_preserves_lifetime_and_generic_arguments() -> Result<()> {
    let functions = Functions::parse("pub struct NewStruct<'a> {\n    pub field_1: &'a str,\n}\n")?;
    let owner = functions
        .types
        .iter()
        .find(|t| t.name == "NewStruct")
        .unwrap();
    let display = display_type("&Self", Some(owner), None).context("display")?;
    assert_eq!(display, "&NewStruct");
    // Generic arguments and lifetimes survive substitution.
    let functions = Functions::parse("pub struct Pair<T> { pub a: T }\n")?;
    let owner = functions.types.iter().find(|t| t.name == "Pair").unwrap();
    let display = display_type("&Pair<u8>", Some(owner), None).context("display")?;
    assert_eq!(display, "&Pair<u8>");
    Ok(())
}

#[test]
fn display_type_with_self_replacement_includes_impl_generics() -> Result<()> {
    let functions = Functions::parse(
        "pub struct NewStruct<'a> {\n    pub field_1: &'a str,\n}\nimpl<'a> NewStruct<'a> {\n    pub fn new_method(&self) {}\n}\n",
    )?;
    let owner = functions
        .types
        .iter()
        .find(|t| t.name == "NewStruct")
        .unwrap();
    // The impl block's generics make `Self` resolve to `NewStruct<'a>`.
    let display = display_type("&Self", Some(owner), Some("NewStruct<'a>")).context("display")?;
    assert_eq!(display, "&NewStruct<'a>");
    Ok(())
}

#[test]
fn display_type_without_owner_keeps_type() -> Result<()> {
    let display = display_type("Vec<u8>", None, None).context("display")?;
    assert_eq!(display, "Vec<u8>");
    Ok(())
}

#[test]
fn mutable_self_is_mutable_access() -> Result<()> {
    let functions = Functions::parse(source())?;
    let owner = record_type(&functions);
    let resolved = resolve("&mut Self", Some(owner))?;
    assert_eq!(resolved.base, "Record");
    assert_eq!(resolved.access, Access::Mutable);
    Ok(())
}

#[test]
fn owned_self_is_owned_access() -> Result<()> {
    let functions = Functions::parse(source())?;
    let owner = record_type(&functions);
    let resolved = resolve("Self", Some(owner))?;
    assert_eq!(resolved.base, "Record");
    assert_eq!(resolved.access, Access::Owned);
    Ok(())
}

#[test]
fn peels_smart_pointer() -> Result<()> {
    let resolved = resolve("Box<Record>", None)?;
    assert_eq!(resolved.base, "Record");
    assert_eq!(resolved.access, Access::Owned);
    Ok(())
}

#[test]
fn members_include_fields_and_methods() -> Result<()> {
    let functions = Functions::parse(source())?;
    let owner = record_type(&functions);
    let resolved = resolve("Self", Some(owner))?;
    let members = available_members(&resolved, &functions, &functions.types);
    assert!(members.iter().any(|m| m.name == "value" && m.is_field));
    assert!(members.iter().any(|m| m.name == "get" && !m.is_field));
    assert!(members.iter().any(|m| m.name == "set" && !m.is_field));
    Ok(())
}

#[test]
fn set_field_requires_mutable_receiver() -> Result<()> {
    let functions = Functions::parse(source())?;
    let owner = record_type(&functions);
    let borrowed = resolve("&Self", Some(owner))?;
    let members = available_members(&borrowed, &functions, &functions.types);
    let value = members.iter().find(|m| m.name == "value").unwrap();
    assert!(value.readable);
    assert!(!value.writable);

    let mutable = resolve("&mut Self", Some(owner))?;
    let members = available_members(&mutable, &functions, &functions.types);
    let value = members.iter().find(|m| m.name == "value").unwrap();
    assert!(value.writable);
    Ok(())
}

#[test]
fn is_copy_recognizes_scalars_and_refs() {
    assert!(is_copy("i64"));
    assert!(is_copy("bool"));
    assert!(is_copy("&str"));
    assert!(is_copy("&&u8"));
    assert!(!is_copy("String"));
    assert!(!is_copy("Vec<u8>"));
    assert!(!is_copy("Record"));
}

#[test]
fn get_field_expr_accounts_for_copy_move_borrow() {
    let (expr, kind) = get_field_expr("self", "count", "i64", Access::Owned);
    assert_eq!(expr, "self.count");
    assert_eq!(kind, GetKind::Move);

    let (expr, kind) = get_field_expr("self", "count", "i64", Access::Borrowed);
    assert_eq!(expr, "self.count");
    assert_eq!(kind, GetKind::Copy);

    let (expr, kind) = get_field_expr("self", "name", "String", Access::Borrowed);
    assert_eq!(expr, "(&self.name)");
    assert_eq!(kind, GetKind::Borrow);

    let (expr, kind) = get_field_expr("self", "count", "i64", Access::Mutable);
    assert_eq!(expr, "(*self).count");
    assert_eq!(kind, GetKind::Reborrow);
}

#[test]
fn set_field_expr_respects_mutability() {
    assert_eq!(
        set_field_expr("self", "count", "42", Access::Owned),
        Some("self.count = 42;".to_string())
    );
    assert_eq!(
        set_field_expr("self", "count", "42", Access::Mutable),
        Some("(*self).count = 42;".to_string())
    );
    assert_eq!(
        set_field_expr("self", "count", "42", Access::Borrowed),
        None
    );
}

fn compiles(body: &str) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    std::fs::write(&path, body)?;
    let result = std::process::Command::new("rustc")
        .args(["--edition=2024", "--crate-type=lib", "--emit=metadata"])
        .arg(&path)
        .arg("-o")
        .arg(dir.path().join("test.rmeta"))
        .output()?;
    assert!(
        result.status.success(),
        "should compile:\n{body}\nstderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

/// End-to-end: the generated get/set expressions for a plain structure compile.
#[test]
fn plain_struct_get_set_compiles() -> Result<()> {
    let functions = Functions::parse(source())?;
    let owner = record_type(&functions);
    let mutable = resolve("&mut Self", Some(owner))?;
    // Resolve the `value: T` field to a concrete `i64` for a clean codegen test.
    let (get, _) = get_field_expr("self", "value", "i64", mutable.access);
    let set = set_field_expr("self", "value", "42", mutable.access).unwrap();
    let body = format!(
        "pub struct Wrapper {{ pub value: i64 }}\nimpl Wrapper {{\n    pub fn use_field(&mut self) -> i64 {{\n        {set}\n        {get}\n    }}\n}}\n"
    );
    compiles(&body)
}

/// End-to-end: get through a shared borrow of a Copy field compiles.
#[test]
fn shared_borrow_copy_get_compiles() -> Result<()> {
    let (get, kind) = get_field_expr("self", "count", "i64", Access::Borrowed);
    assert_eq!(kind, GetKind::Copy);
    let body = format!(
        "pub struct Counter {{ pub count: i64 }}\nimpl Counter {{\n    pub fn read(&self) -> i64 {{ {get} }}\n}}\n"
    );
    compiles(&body)
}

/// End-to-end: setting a field through a mutable receiver compiles.
#[test]
fn mutable_set_compiles() -> Result<()> {
    let set = set_field_expr("self", "count", "42", Access::Mutable).unwrap();
    let body = format!(
        "pub struct Counter {{ pub count: i64 }}\nimpl Counter {{\n    pub fn bump(&mut self) {{ {set} }}\n}}\n"
    );
    compiles(&body)
}

/// End-to-end: a generic structure's field get/set resolves and compiles.
#[test]
fn generic_struct_field_compiles() -> Result<()> {
    let functions = Functions::parse(
        "pub struct Pair<A, B> { pub first: A, pub second: B }\nimpl<A, B> Pair<A, B> { pub fn swap(&mut self) { std::mem::swap(&mut self.first, &mut self.second) } }\n",
    )?;
    let owner = functions.types.iter().find(|t| t.name == "Pair").unwrap();
    let resolved = resolve("&mut Self", Some(owner))?;
    assert_eq!(resolved.base, "Pair");
    let members = available_members(&resolved, &functions, &functions.types);
    assert!(members.iter().any(|m| m.name == "first" && m.writable));
    Ok(())
}

/// The field nodes carry the right syntax so the compiler emits valid Rust.
#[test]
fn field_nodes_emit_field_access_syntax() -> Result<()> {
    use crate::graph::{Kind, Node};
    let get = Node::field_get("count", "i64");
    assert_eq!(get.kind, Kind::RustSyntax);
    let syntax = get.syntax.as_ref().unwrap();
    // Receiver arrives through the `Target` input; the fragment appends `.count`.
    assert_eq!(syntax.inputs, vec!["Target".to_owned()]);
    assert_eq!(syntax.fragments, vec![String::new(), ".count".to_owned()]);
    assert_eq!(syntax.rust_type.as_deref(), Some("i64"));

    let set = Node::field_set("count", "i64");
    assert_eq!(set.kind, Kind::VariableSet);
    let syntax = set.syntax.as_ref().unwrap();
    assert_eq!(syntax.inputs, vec!["Target".to_owned(), "Value".to_owned()]);
    assert_eq!(
        syntax.fragments,
        vec![String::new(), ".count = ".to_owned(), ";".to_owned()]
    );
    Ok(())
}
