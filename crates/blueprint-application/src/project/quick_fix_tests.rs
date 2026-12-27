//! Tests for the Quick Fix engine.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::project::custom_types::{analyze_borrows, resolve_elided_borrows};
use syn::parse::Parser;

fn params(text: &str) -> Punctuated<syn::GenericParam, Token![,]> {
    Punctuated::<syn::GenericParam, Token![,]>::parse_terminated
        .parse_str(text)
        .unwrap()
}

fn analyze_borrow_str(
    text: &str,
    parameters: &Punctuated<syn::GenericParam, Token![,]>,
) -> syn::Result<BorrowAnalysis> {
    Ok(analyze_borrows(
        &syn::parse_str(text)?,
        &bound_lifetime_names(parameters),
    ))
}

#[test]
fn complete_type_has_no_fixes() {
    let analysis = analyze_borrow_str("&'a str", &params("'a")).expect("analysis");
    let fixes = fixes_for_analysis(&analysis, &["a".into()], "'b");
    assert!(fixes.is_empty());
}

#[test]
fn elided_borrow_gets_an_automatic_fix() {
    let analysis = analyze_borrow_str("&str", &params("")).expect("analysis");
    let fixes = fixes_for_analysis(&analysis, &[], "'a");
    assert_eq!(fixes.len(), 1);
    assert_eq!(fixes[0].kind, FixKind::Auto);
    assert_eq!(fixes[0].action, FixAction::ResolveElidedBorrows);
    assert_eq!(fixes[0].lifetime.as_deref(), Some("'a"));
}

#[test]
fn elided_borrow_offers_reuse_of_bound_lifetimes() {
    let analysis = analyze_borrow_str("&str", &params("'a, 'b")).expect("analysis");
    let fixes = fixes_for_analysis(&analysis, &["a".into(), "b".into()], "'c");
    // One auto fix + one reuse fix per bound lifetime.
    assert_eq!(fixes.len(), 3);
    assert!(
        fixes
            .iter()
            .any(|f| f.action == FixAction::ResolveElidedBorrows)
    );
    assert!(
        fixes
            .iter()
            .any(|f| f.action == FixAction::UseLifetime { name: "a".into() })
    );
    assert!(
        fixes
            .iter()
            .any(|f| f.action == FixAction::UseLifetime { name: "b".into() })
    );
}

#[test]
fn unbound_lifetime_offers_create_and_reuse() {
    let analysis = analyze_borrow_str("&'x str", &params("'a")).expect("analysis");
    let fixes = fixes_for_analysis(&analysis, &["a".into()], "'b");
    assert!(
        fixes
            .iter()
            .any(|f| f.action == FixAction::CreateLifetime { name: "'x".into() })
    );
    assert!(
        fixes
            .iter()
            .any(|f| f.action == FixAction::UseLifetime { name: "a".into() })
    );
}

#[test]
fn fixes_for_type_matches_analysis_path() {
    let direct = fixes_for_type("&str", &[], "'a");
    let via_analysis = {
        let analysis = analyze_borrow_str("&str", &params("")).expect("analysis");
        fixes_for_analysis(&analysis, &[], "'a")
    };
    assert_eq!(direct, via_analysis);
}

#[test]
fn unparseable_type_yields_no_fixes() {
    let fixes = fixes_for_type("not a type!!", &[], "'a");
    assert!(fixes.is_empty());
}

#[test]
fn referenced_lifetimes_collects_used_names() {
    let names = referenced_lifetimes("&'a Vec<&'b str>");
    assert_eq!(names, vec!["a".to_string(), "b".to_string()]);
}

#[test]
fn referenced_lifetimes_ignores_static_and_elided() {
    let names = referenced_lifetimes("&'a str");
    assert_eq!(names, vec!["a".to_string()]);
}

#[test]
fn bound_lifetime_names_extracts_from_params() {
    let names = bound_lifetime_names(&params("'a, T, 'b, U"));
    assert_eq!(names, vec!["a".to_string(), "b".to_string()]);
}

#[test]
fn next_free_name_avoids_taken() {
    let (resolved, count) = resolve_elided_borrows(&struct_settings("'a, 'b", "&str")).unwrap();
    assert_eq!(count, 1);
    assert_eq!(
        bound_lifetime_names(&params(&resolved.parameters)),
        ["a", "b", "c"]
    );
}

fn struct_settings(parameters: &str, field_type: &str) -> TypeSettings {
    let mut settings = TypeSettings::new(crate::project::custom_types::TypeKind::Structure);
    settings.name = "Record".into();
    settings.parameters = parameters.into();
    settings.body = crate::project::custom_types::TypeBody::Structure {
        fields: vec![crate::project::custom_types::TypeField::new(
            "value".into(),
            field_type.into(),
        )],
        derive_default: false,
    };
    settings
}

#[test]
fn apply_resolve_elided_borrows_adds_a_fresh_lifetime() {
    let settings = struct_settings("", "&str");
    let fix = QuickFix {
        id: "resolve-elided".into(),
        label: "Add lifetime 'a".into(),
        description: String::new(),
        kind: FixKind::Auto,
        lifetime: Some("'a".into()),
        action: FixAction::ResolveElidedBorrows,
    };
    let updated = apply_fix(&settings, &fix).expect("fix");
    assert!(updated.parameters.contains("'a"));
    let TypeBody::Structure { fields, .. } = &updated.body else {
        panic!("expected structure");
    };
    let compact: String = fields[0].rust_type.split_whitespace().collect();
    assert_eq!(compact, "&'astr");
}

#[test]
fn apply_use_lifetime_points_borrows_at_existing() {
    let settings = struct_settings("'a", "&str");
    let fix = QuickFix {
        id: "use-a".into(),
        label: "Use lifetime 'a".into(),
        description: String::new(),
        kind: FixKind::Choice,
        lifetime: Some("'a".into()),
        action: FixAction::UseLifetime { name: "'a".into() },
    };
    let updated = apply_fix(&settings, &fix).expect("fix");
    let TypeBody::Structure { fields, .. } = &updated.body else {
        panic!("expected structure");
    };
    let compact: String = fields[0].rust_type.split_whitespace().collect();
    assert_eq!(compact, "&'astr");
}

#[test]
fn apply_create_lifetime_declares_unbound_name() {
    let settings = struct_settings("", "&'x str");
    let fix = QuickFix {
        id: "create-x".into(),
        label: "Add lifetime 'x".into(),
        description: String::new(),
        kind: FixKind::Auto,
        lifetime: Some("'x".into()),
        action: FixAction::CreateLifetime { name: "'x".into() },
    };
    let updated = apply_fix(&settings, &fix).expect("fix");
    assert!(updated.parameters.contains("'x"));
    let TypeBody::Structure { fields, .. } = &updated.body else {
        panic!("expected structure");
    };
    let compact: String = fields[0].rust_type.split_whitespace().collect();
    assert_eq!(compact, "&'xstr");
}

#[test]
fn apply_remove_unused_lifetime_drops_unreferenced_param() {
    let settings = struct_settings("'a, 'b", "&'a str");
    // 'b is not referenced anywhere, so removing it is a no-op on the body.
    let fix = QuickFix {
        id: "remove-b".into(),
        label: "Remove lifetime 'b".into(),
        description: String::new(),
        kind: FixKind::Auto,
        lifetime: Some("'b".into()),
        action: FixAction::RemoveUnusedLifetime { name: "'b".into() },
    };
    let updated = apply_fix(&settings, &fix).expect("fix");
    assert!(!updated.parameters.contains("'b"));
    assert!(updated.parameters.contains("'a"));
}

#[test]
fn apply_remove_unused_lifetime_keeps_referenced_param() {
    let settings = struct_settings("'a, 'b", "&'a str");
    let fix = QuickFix {
        id: "remove-a".into(),
        label: "Remove lifetime 'a".into(),
        description: String::new(),
        kind: FixKind::Auto,
        lifetime: Some("'a".into()),
        action: FixAction::RemoveUnusedLifetime { name: "'a".into() },
    };
    let updated = apply_fix(&settings, &fix).expect("fix");
    // 'a is still referenced, so it must stay.
    assert!(updated.parameters.contains("'a"));
}

/// Render a fixed declaration and confirm the generated Rust compiles. This is
/// the end-to-end guarantee the Quick Fix path must uphold: after applying a
/// fix, the visual editor's output is still valid Rust.
fn renders_and_compiles(source: &str, settings: &TypeSettings) -> Result<()> {
    let parsed = crate::project::reverse::Functions::parse(source)?;
    let ty = parsed.types.first().context("type")?;
    let mut rendered = source.to_owned();
    rendered.replace_range(ty.range.clone(), &ty.render(settings)?);
    ty.sync_method_impls(&mut rendered)?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    std::fs::write(&path, &rendered)?;
    let result = std::process::Command::new("rustc")
        .args(["--edition=2024", "--crate-type=lib", "--emit=metadata"])
        .arg(&path)
        .arg("-o")
        .arg(dir.path().join("test.rmeta"))
        .output()?;
    assert!(
        result.status.success(),
        "fixed code should compile:\n{rendered}\nstderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

#[test]
fn resolve_elided_fix_produces_compiling_code() -> Result<()> {
    let source = "pub struct Record {\n    value: &str,\n}\n".to_owned();
    let parsed = crate::project::reverse::Functions::parse(&source)?;
    let ty = parsed.types.first().context("type")?;
    let settings = ty.settings()?;
    let fix = QuickFix {
        id: "resolve-elided".into(),
        label: "Add lifetime 'a".into(),
        description: String::new(),
        kind: FixKind::Auto,
        lifetime: Some("'a".into()),
        action: FixAction::ResolveElidedBorrows,
    };
    let updated = apply_fix(&settings, &fix)?;
    renders_and_compiles(&source, &updated)
}

#[test]
fn use_lifetime_fix_produces_compiling_code() -> Result<()> {
    let source = "pub struct Record<'a> {\n    value: &str,\n}\n".to_owned();
    let parsed = crate::project::reverse::Functions::parse(&source)?;
    let ty = parsed.types.first().context("type")?;
    let mut settings = ty.settings()?;
    if let TypeBody::Structure { fields, .. } = &mut settings.body {
        fields[0].rust_type = "&str".into();
    }
    let fix = QuickFix {
        id: "use-a".into(),
        label: "Use lifetime 'a".into(),
        description: String::new(),
        kind: FixKind::Choice,
        lifetime: Some("'a".into()),
        action: FixAction::UseLifetime { name: "'a".into() },
    };
    let updated = apply_fix(&settings, &fix)?;
    renders_and_compiles(&source, &updated)
}

#[test]
fn create_lifetime_fix_produces_compiling_code() -> Result<()> {
    let source = "pub struct Record {\n    value: &'x str,\n}\n".to_owned();
    let parsed = crate::project::reverse::Functions::parse(&source)?;
    let ty = parsed.types.first().context("type")?;
    let settings = ty.settings()?;
    let fix = QuickFix {
        id: "create-x".into(),
        label: "Add lifetime 'x".into(),
        description: String::new(),
        kind: FixKind::Auto,
        lifetime: Some("'x".into()),
        action: FixAction::CreateLifetime { name: "'x".into() },
    };
    let updated = apply_fix(&settings, &fix)?;
    renders_and_compiles(&source, &updated)
}
