//! Cross-module integration tests for the lifetime toolchain: the borrow
//! analyzer, the quick-fix engine, the bound/management engines and the
//! transactional history all working together, verified end-to-end against
//! `rustc`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::project::custom_types::{
    TypeBody, TypeField, TypeKind, TypeSettings, analyze_borrows, resolve_elided_borrows,
};
use crate::project::lifetime_bounds::{LifetimeBound, add_bound, required_bounds};
use crate::project::lifetime_management::{can_remove, unused};
use crate::project::quick_fix::{FixAction, FixKind, QuickFix, apply_fix, fixes_for_analysis};
use anyhow::{Context as _, Result};
use std::fs;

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

fn compile(source: &str) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    fs::write(&path, source)?;
    let result = std::process::Command::new("rustc")
        .args(["--edition=2024", "--crate-type=lib", "--emit=metadata"])
        .arg(&path)
        .arg("-o")
        .arg(dir.path().join("test.rmeta"))
        .output()?;
    assert!(
        result.status.success(),
        "should compile:\n{source}\nstderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

fn render(settings: &TypeSettings) -> Result<String> {
    let source = "pub struct Record {\n    value: i64,\n}\n".to_owned();
    let parsed = crate::project::reverse::Functions::parse(&source)?;
    let ty = parsed.types.first().context("type")?;
    let mut rendered = source;
    rendered.replace_range(ty.range.clone(), &ty.render(settings)?);
    Ok(rendered)
}

/// The headline user story: pick `&str` for a field, the editor adds an
/// independent lifetime, and the result compiles.
#[test]
fn elided_borrow_flow_resolves_and_compiles() -> Result<()> {
    let settings = struct_settings("", "&str");
    let (resolved, added) = resolve_elided_borrows(&settings)?;
    assert_eq!(added, 1);
    assert_eq!(resolved.parameters, "'a");
    let rendered = render(&resolved)?;
    let compact = rendered.split_whitespace().collect::<String>();
    assert!(compact.contains("structRecord<'a>"), "{compact}");
    assert!(compact.contains("&'astr"), "{compact}");
    compile(&rendered)
}

/// A nested reference implies an outlives bound; adding it keeps the code valid.
#[test]
fn nested_outlives_bound_flow_compiles() -> Result<()> {
    let settings = struct_settings("'a, 'b", "&'a &'b str");
    let required = required_bounds(&settings);
    assert!(required.iter().any(|b| b.subject == "a" && b.target == "b"));
    let bound = LifetimeBound {
        subject: "'a".into(),
        target: "'b".into(),
        automatic: true,
    };
    let (updated, changed) = add_bound(&settings, &bound)?;
    assert!(changed);
    let rendered = render(&updated)?;
    compile(&rendered)
}

/// An unbound lifetime picked in the field gets declared on save, and the code
/// compiles.
#[test]
fn unbound_lifetime_flow_declares_and_compiles() -> Result<()> {
    let settings = struct_settings("", "&'x str");
    let analysis = analyze_borrows(&syn::parse_str("&'x str")?, &[]);
    let fixes = fixes_for_analysis(&analysis, &[], "'a");
    let bound = apply_fix(&settings, fixes.first().context("Missing lifetime fix")?)?;
    assert_eq!(bound.parameters, "'x");
    let rendered = render(&bound)?;
    compile(&rendered)
}

/// A lifetime left unused after an edit is detected and safely removable.
#[test]
fn unused_lifetime_flow_removes_and_compiles() -> Result<()> {
    let settings = struct_settings("'a, 'b", "&'a str");
    let unused = unused(&settings);
    assert_eq!(unused.len(), 1);
    assert_eq!(unused[0].name, "'b");
    assert!(can_remove(&settings, "'b"));
    let fix = QuickFix {
        id: "remove-b".into(),
        label: "Remove lifetime 'b".into(),
        description: String::new(),
        kind: FixKind::Auto,
        lifetime: Some("'b".into()),
        action: FixAction::RemoveUnusedLifetime { name: "'b".into() },
    };
    let updated = apply_fix(&settings, &fix)?;
    let rendered = render(&updated)?;
    let compact = rendered.split_whitespace().collect::<String>();
    assert!(!compact.contains("'b"), "{compact}");
    compile(&rendered)
}

/// The quick-fix engine and the analysis agree on what a type needs.
#[test]
fn quick_fix_agrees_with_analysis() -> Result<()> {
    let settings = struct_settings("", "&str");
    let analysis = analyze_borrows(&syn::parse_str("&str")?, &[]);
    let fixes = fixes_for_analysis(&analysis, &[], "'a");
    assert!(
        fixes
            .iter()
            .any(|f| f.action == FixAction::ResolveElidedBorrows)
    );
    let updated = apply_fix(&settings, &fixes[0])?;
    let rendered = render(&updated)?;
    compile(&rendered)
}
