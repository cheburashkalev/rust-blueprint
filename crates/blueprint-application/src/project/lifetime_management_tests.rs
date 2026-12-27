//! Tests for lifetime management (usage detection and safe removal).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::project::custom_types::{TypeField, TypeKind};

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
fn usage_counts_references_per_lifetime() {
    let settings = struct_settings("'a, 'b", "&'a str");
    let usage = usage(&settings);
    assert_eq!(usage.len(), 2);
    assert_eq!(usage[0].name, "'a");
    assert_eq!(usage[0].references, 1);
    assert_eq!(usage[1].name, "'b");
    assert_eq!(usage[1].references, 0);
}

#[test]
fn unused_lists_unreferenced_lifetimes() {
    let settings = struct_settings("'a, 'b", "&'a str");
    let unused = unused(&settings);
    assert_eq!(unused.len(), 1);
    assert_eq!(unused[0].name, "'b");
    assert!(unused[0].unused());
}

#[test]
fn can_remove_is_true_for_unreferenced_lifetime() {
    let settings = struct_settings("'a, 'b", "&'a str");
    assert!(can_remove(&settings, "'b"));
    assert!(!can_remove(&settings, "'a"));
}

#[test]
fn can_remove_is_false_when_a_bound_targets_it() {
    // 'a: 'b keeps 'b alive even though no field mentions 'b directly.
    let settings = struct_settings("'a: 'b, 'b", "&'a str");
    assert!(!can_remove(&settings, "'b"));
}

#[test]
fn removal_of_unused_lifetime_compiles() {
    let settings = struct_settings("'a, 'b", "&'a str");
    assert!(can_remove(&settings, "'b"));
    let updated = crate::project::quick_fix::apply_fix(
        &settings,
        &crate::project::quick_fix::QuickFix {
            id: "remove-b".into(),
            label: "Remove lifetime 'b".into(),
            description: String::new(),
            kind: crate::project::quick_fix::FixKind::Auto,
            lifetime: Some("'b".into()),
            action: crate::project::quick_fix::FixAction::RemoveUnusedLifetime {
                name: "'b".into(),
            },
        },
    )
    .unwrap();
    let compact: String = updated.parameters.split_whitespace().collect();
    assert_eq!(compact, "'a");

    // The trimmed declaration must still compile.
    let parsed = crate::project::reverse::Functions::parse(
        "pub struct Record<'a> {\n    value: &'a str,\n}\n",
    )
    .unwrap();
    let ty = parsed.types.first().unwrap();
    let mut rendered = "pub struct Record<'a> {\n    value: &'a str,\n}\n".to_owned();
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
        "trimmed code should compile:\n{rendered}\nstderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}
