//! Tests for lifetime bound analysis and editing.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::project::custom_types::{TypeField, TypeKind};
use syn::parse::Parser;

fn params(text: &str) -> Punctuated<syn::GenericParam, Token![,]> {
    Punctuated::<syn::GenericParam, Token![,]>::parse_terminated
        .parse_str(text)
        .unwrap()
}

fn struct_settings(parameters: &str, field_type: &str) -> TypeSettings {
    let mut settings = TypeSettings::new(TypeKind::Structure);
    settings.name = "Record".into();
    settings.parameters = parameters.into();
    settings.body = TypeBody::Structure {
        fields: vec![TypeField::new("value".into(), field_type.into())],
        derive_default: false,
    };
    settings
}

#[test]
fn declared_bounds_reads_outlives_relations() {
    let bounds = declared_bounds(&params("'a: 'b, T: 'a"));
    assert_eq!(bounds.len(), 2);
    assert_eq!(bounds[0].subject, "'a");
    assert_eq!(bounds[0].target, "b");
    assert!(!bounds[0].automatic);
    assert_eq!(bounds[1].subject, "T");
    assert_eq!(bounds[1].target, "a");
}

#[test]
fn declared_bounds_ignores_trait_bounds() {
    let bounds = declared_bounds(&params("T: Clone"));
    assert!(bounds.is_empty());
}

#[test]
fn render_bound_formats_subject_and_target() {
    let bound = LifetimeBound {
        subject: "'a".into(),
        target: "b".into(),
        automatic: false,
    };
    assert_eq!(render_bound(&bound), "'a: b");
}

#[test]
fn add_bound_appends_outlives_to_subject() {
    let settings = struct_settings("'a, 'b", "&'a str");
    let bound = LifetimeBound {
        subject: "'a".into(),
        target: "'b".into(),
        automatic: true,
    };
    let (updated, changed) = add_bound(&settings, &bound).unwrap();
    assert!(changed);
    let compact: String = updated.parameters.split_whitespace().collect();
    assert_eq!(compact, "'a:'b,'b");
}

#[test]
fn add_bound_is_idempotent() {
    let settings = struct_settings("'a: 'b, 'b", "&'a str");
    let bound = LifetimeBound {
        subject: "'a".into(),
        target: "'b".into(),
        automatic: true,
    };
    let (_, changed) = add_bound(&settings, &bound).unwrap();
    assert!(!changed);
}

#[test]
fn remove_bound_strips_outlives() {
    let settings = struct_settings("'a: 'b, 'b", "&'a str");
    let bound = LifetimeBound {
        subject: "'a".into(),
        target: "'b".into(),
        automatic: false,
    };
    let (updated, changed) = remove_bound(&settings, &bound).unwrap();
    assert!(changed);
    let compact: String = updated.parameters.split_whitespace().collect();
    assert_eq!(compact, "'a,'b");
}

#[test]
fn remove_bound_keeps_others() {
    let settings = struct_settings("'a: 'b, 'a: 'c, 'b, 'c", "&'a str");
    let bound = LifetimeBound {
        subject: "'a".into(),
        target: "'b".into(),
        automatic: false,
    };
    let (updated, changed) = remove_bound(&settings, &bound).unwrap();
    assert!(changed);
    let compact: String = updated.parameters.split_whitespace().collect();
    assert!(compact.contains("'a:'c"));
    assert!(!compact.contains("'a:'b"));
}

#[test]
fn required_bounds_detects_nested_reference_outlives() {
    // `&'long &'short T` implies 'long: 'short.
    let settings = struct_settings("", "&'long &'short T");
    let bounds = required_bounds(&settings);
    assert!(
        bounds
            .iter()
            .any(|b| b.subject == "long" && b.target == "short" && b.automatic)
    );
}

#[test]
fn required_bounds_is_empty_for_independent_borrows() {
    // Two separate fields each borrowing independently imply no relation.
    let mut settings = TypeSettings::new(TypeKind::Structure);
    settings.name = "Record".into();
    settings.body = TypeBody::Structure {
        fields: vec![
            TypeField::new("a".into(), "&'x str".into()),
            TypeField::new("b".into(), "&'y str".into()),
        ],
        derive_default: false,
    };
    let bounds = required_bounds(&settings);
    assert!(bounds.is_empty());
}

/// Applying a bound must produce a declaration that still compiles.
#[test]
fn added_bound_still_compiles_with_rustc() {
    // A field that holds a nested reference `&'a &'b T` already implies
    // `'a: 'b`; declaring the bound explicitly must keep the code valid.
    let settings = struct_settings("'a, 'b", "&'a &'b str");
    let bound = LifetimeBound {
        subject: "'a".into(),
        target: "'b".into(),
        automatic: true,
    };
    let (updated, changed) = add_bound(&settings, &bound).unwrap();
    assert!(changed);
    let source = "pub struct Record<'a, 'b> {\n    value: &'a &'b str,\n}\n".to_owned();
    let parsed = crate::project::reverse::Functions::parse(&source).unwrap();
    let ty = parsed.types.first().unwrap();
    let mut rendered = source.clone();
    rendered.replace_range(ty.range.clone(), &ty.render(&updated).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lib.rs");
    std::fs::write(&path, &rendered).unwrap();
    let result = std::process::Command::new("rustc")
        .args(["--edition=2024", "--crate-type=lib", "--emit=metadata"])
        .arg(&path)
        .arg("-o")
        .arg(dir.path().join("test.rmeta"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "bounded code should compile:\n{rendered}\nstderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}
