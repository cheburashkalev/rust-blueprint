use std::fs;

use super::*;
use crate::project::{
    self,
    custom_types::{TypeBody, TypeField},
};

#[test]
fn created_structures_and_aliases_are_selectable_save_their_fields_and_compile() -> Result<()> {
    let root = tempfile::tempdir()?;
    fs::create_dir(root.path().join("src"))?;
    fs::write(
        root.path().join("Cargo.toml"),
        "[package]\nmetadata.rust-blueprint.format=1\nname='custom-types-fixture'\nversion='0.1.0'\nedition='2024'\n",
    )?;
    let path = root.path().join("src/main.rs");
    let original = "// Keep this source comment.\nfn main() { let point = Point::default(); println!(\"{}:{}\", point.x, point.y); }\n";
    fs::write(&path, original)?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx));
    editor.open_rust_path(path.clone());
    let mut alias = TypeSettings::new(TypeKind::Alias);
    alias.name = "Identifier".into();
    alias.body = TypeBody::Alias {
        target: "u64".into(),
    };
    editor.create_custom_type(&NewType {
        kind: TypeKind::Alias,
        scope: vec![],
        settings: alias,
        error: String::new(),
    })?;
    let mut structure = TypeSettings::new(TypeKind::Structure);
    structure.name = "Point".into();
    structure.body = TypeBody::Structure {
        fields: vec![
            TypeField::new("x".into(), "Identifier".into()),
            TypeField::new("y".into(), "i64".into()),
        ],
        derive_default: true,
    };
    editor.create_custom_type(&NewType {
        kind: TypeKind::Structure,
        scope: vec![],
        settings: structure,
        error: String::new(),
    })?;
    let choices = editor.variable_type_names();
    assert!(choices.iter().any(|choice| choice == "Identifier"));
    assert!(choices.iter().any(|choice| choice == "Point"));
    assert_eq!(
        fs::read_to_string(&path)?,
        original,
        "Creation should remain a draft until Save"
    );
    let file = &mut editor.rust_files.files[0];
    let original_settings = file
        .functions
        .types
        .iter()
        .find(|definition| definition.name == "Point")
        .context("Missing Point")?
        .settings()?;
    let mut edited = original_settings.clone();
    if let TypeBody::Structure { fields, .. } = &mut edited.body {
        fields[1].rust_type = "u32".into();
    }
    file.type_drafts.insert(
        "Point".into(),
        TypeDraft {
            original: original_settings,
            edited,
        },
    );
    editor.save_rust(false)?;
    let saved = fs::read_to_string(&path)?;
    assert!(saved.starts_with(original));
    let definitions = project::reverse::Functions::parse(&saved)?;
    let settings = definitions
        .types
        .iter()
        .find(|definition| definition.name == "Point")
        .context("Missing saved Point")?
        .settings()?;
    assert!(
        matches!(settings.body, TypeBody::Structure { fields, .. } if fields[1].rust_type == "u32")
    );
    let project = project::CargoProject::open(&root.path().join("Cargo.toml"))?;
    let package = project.packages.first().context("Missing test package")?;
    let target = package
        .targets
        .iter()
        .find(|target| target.kind.iter().any(|kind| kind == "bin"))
        .context("Missing test binary")?;
    let output = package
        .command(target)?
        .args(["run", "--offline", "--quiet", "--target-dir"])
        .arg(root.path().join("target"))
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout)?.trim(), "0:0");
    Ok(())
}

#[test]
fn invalid_or_duplicate_types_do_not_overwrite_the_existing_source() -> Result<()> {
    let source = "struct Existing {}\nfn main() {}\n";
    let mut settings = TypeSettings::new(TypeKind::Structure);
    settings.name = "Existing".into();
    assert!(project::custom_types::insert(source, &[], &settings).is_err());
    settings.name = "NewType".into();
    settings.body = TypeBody::Structure {
        fields: vec![
            TypeField::new("same".into(), "i64".into()),
            TypeField::new("same".into(), "bool".into()),
        ],
        derive_default: true,
    };
    assert!(project::custom_types::insert(source, &[], &settings).is_err());
    Ok(())
}

#[test]
fn type_edits_preserve_generics_attributes_other_derives_and_crlf_source() -> Result<()> {
    let root = tempfile::tempdir()?;
    crate::project::test_source_manifest(root.path(), "types.rs")?;
    let path = root.path().join("types.rs");
    let original = "// Untouched header.\r\n#[repr(C)]\r\n#[derive(Clone, Default)]\r\npub struct Holder<T: Default> where T: Clone {\r\n    /// Keep this field documentation.\r\n    pub value: T,\r\n}\r\n// Untouched footer.\r\n";
    fs::write(&path, original)?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx));
    editor.open_rust_path(path.clone());
    let file = &mut editor.rust_files.files[0];
    let settings = file.functions.types[0].settings()?;
    let mut edited = settings.clone();
    if let TypeBody::Structure {
        fields,
        derive_default,
    } = &mut edited.body
    {
        fields.push(TypeField::new("count".into(), "u64".into()));
        *derive_default = false;
    }
    file.type_drafts.insert(
        "Holder".into(),
        TypeDraft {
            original: settings,
            edited,
        },
    );
    editor.save_rust(false)?;
    let saved = fs::read_to_string(&path)?;
    assert!(saved.starts_with("// Untouched header.\r\n"));
    assert!(saved.ends_with("// Untouched footer.\r\n"));
    assert!(!saved.contains("\r\r\n"));
    let parsed = syn::parse_file(&saved)?;
    let syn::Item::Struct(item) = &parsed.items[0] else {
        anyhow::bail!("Missing edited structure")
    };
    assert_eq!(item.generics.params.len(), 1);
    assert!(item.generics.where_clause.is_some());
    assert!(item.attrs.iter().any(|attr| attr.path().is_ident("repr")));
    assert!(
        item.fields
            .iter()
            .next()
            .context("Missing value field")?
            .attrs
            .iter()
            .any(|attr| attr.path().is_ident("doc"))
    );
    let derives = item
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("derive"))
        .map(|attr| {
            attr.parse_args_with(
                syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
            )
        })
        .collect::<syn::Result<Vec<_>>>()?;
    assert!(derives.iter().flatten().any(|path| path.is_ident("Clone")));
    assert!(
        !derives
            .iter()
            .flatten()
            .any(|path| path.is_ident("Default"))
    );
    Ok(())
}

#[test]
fn new_types_use_the_active_inline_module_and_block_invalid_field_saves() -> Result<()> {
    let root = tempfile::tempdir()?;
    crate::project::test_source_manifest(root.path(), "types.rs")?;
    let path = root.path().join("types.rs");
    let original = "type RootCount = u64;\nmod inner { fn work() {} }\n";
    fs::write(&path, original)?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx));
    editor.open_rust_path(path.clone());
    editor.begin_custom_type(TypeKind::Alias);
    let mut form = editor
        .rust_files
        .new_type
        .take()
        .context("Missing creation form")?;
    assert_eq!(form.scope, ["inner"]);
    let choices = editor.custom_type_choices(&form.scope);
    assert!(choices.iter().any(|choice| choice == "super::RootCount"));
    form.settings.name = "Count".into();
    form.settings.body = TypeBody::Alias {
        target: "super::RootCount".into(),
    };
    editor.create_custom_type(&form)?;
    editor.save_rust(false)?;
    let valid_source = fs::read_to_string(&path)?;
    let file = &mut editor.rust_files.files[0];
    let settings = file
        .functions
        .types
        .iter()
        .find(|definition| definition.name == "inner::Count")
        .context("Missing scoped alias")?
        .settings()?;
    let mut edited = settings.clone();
    edited.body = TypeBody::Alias {
        target: "Vec<".into(),
    };
    file.type_drafts.insert(
        "inner::Count".into(),
        TypeDraft {
            original: settings,
            edited,
        },
    );
    assert!(editor.save_rust(false).is_err());
    assert_eq!(fs::read_to_string(&path)?, valid_source);
    assert!(editor.rust_changes_pending());
    Ok(())
}
#[test]
fn create_enum_and_place_it_from_the_palette() -> Result<()> {
    use crate::project::custom_types::EnumVariant;
    let dir = tempfile::tempdir()?;
    crate::project::test_source_manifest(dir.path(), "main.rs")?;
    let path = dir.path().join("main.rs");
    fs::write(&path, "fn main() {}")?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    editor.open_rust_path(path.clone());
    let mut settings = TypeSettings::new(TypeKind::Enum);
    settings.name = "Mode".into();
    settings.body = TypeBody::Enum {
        variants: vec![
            EnumVariant::new("Idle".into()),
            EnumVariant::new("Ready".into()),
        ],
    };
    editor.create_custom_type(&NewType {
        kind: TypeKind::Enum,
        scope: vec![],
        settings,
        error: String::new(),
    })?;
    let mut frame = |events| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| editor.node_palette(ui, "ready"));
            },
        )
    };
    let first = frame(vec![]);
    let pos = first
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == "Mode" => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .context("Missing newly created enum in the palette")?;
    let mut events = vec![egui::Event::PointerMoved(pos)];
    events.extend([true, false].map(|pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Default::default(),
    }));
    frame(events);
    let id = editor.canvas.selected.context("No enum node selected")?;
    let node = &editor.graph.nodes[&id];
    assert_eq!(node.value, "self::Mode::Ready");
    assert_eq!(
        editor
            .rust_files
            .choices_for(id, node)
            .context("Missing disconnected selector")?
            .members,
        ["Idle", "Ready"]
    );
    editor.save_rust(false)?;
    let mut reopened = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    reopened.open_rust_path(path.clone());
    let restored = reopened
        .graph
        .nodes
        .get(&id)
        .context("Missing saved enum node")?;
    assert_eq!(
        reopened
            .rust_files
            .choices_for(id, restored)
            .and_then(|group| group.selected(restored)),
        Some("Ready")
    );
    let build = std::process::Command::new("rustc")
        .arg("--edition=2024")
        .arg(&path)
        .arg("--out-dir")
        .arg(dir.path())
        .output()?;
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let saved = fs::read_to_string(path)?;
    let parsed = syn::parse_file(&saved)?;
    assert!(
        parsed
            .items
            .iter()
            .any(|i| matches!(i,syn::Item::Enum(e) if e.ident == "Mode" && e.variants.len() == 2))
    );
    Ok(())
}
