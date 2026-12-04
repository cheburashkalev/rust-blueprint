use super::*;
use crate::graph::Kind;
use std::fs;

#[test]
#[ignore = "requires the rust-src component"]
fn standalone_blueprint_opens_library_method_without_replacing_the_graph() -> Result<()> {
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    let sig = syn::parse_str("fn as_str(&self) -> &str")?;
    let function =
        crate::rust_nodes::RustFunction::from_signature("std::string::String::as_str".into(), &sig)
            .context("Missing method signature")?;
    let id = editor.create_node(Kind::RustFunctionResult, [150.0, 20.0], Some(function))?;
    let caller = editor.graph.clone();
    editor.open_call_definition(id, &ctx)?;
    let (_, rx) = editor
        .rust_files
        .definition
        .pending
        .take()
        .context("Missing lookup")?;
    editor.show_method(rx.recv()??)?;
    let peek = editor
        .rust_files
        .definition
        .peek
        .last()
        .context("Missing implementation")?;
    assert_eq!(
        peek.target.path.file_name(),
        Some(std::ffi::OsStr::new("string.rs"))
    );
    assert!(peek.graph.is_some());
    assert_eq!(editor.graph, caller);
    Ok(())
}

#[test]
fn imported_calls_resolve_receivers_and_aliased_functions_in_another_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = "mod model; use model::{Second as Value, run as execute}; fn main() { /* 🦀 */ let x = Value; x.plus(); let _ = x.plus(); let _ = execute::<()>(); }";
    crate::project::write_project(source, dir.path(), &Default::default())?;
    let path = dir.path().join("src/model.rs");
    fs::write(
        &path,
        "pub struct First; pub struct Second; impl First { pub fn plus(&self)->u8 {1} } impl Second { pub fn plus(&self)->u8 {2} } pub fn run<T>() -> bool { true }",
    )?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    for (kind, call, definition) in [
        (Kind::RustInvoke, "plus", "Second::plus"),
        (Kind::RustFunctionResult, "plus", "Second::plus"),
        (Kind::RustFunctionResult, "execute", "run"),
    ] {
        editor.load_cargo_manifest(&dir.path().join("Cargo.toml"))?;
        let id = *editor
            .graph
            .nodes
            .iter()
            .find(|(_, n)| n.kind == kind && n.call_name() == Some(call))
            .context("Missing imported call")?
            .0;
        editor.open_call_definition(id, &ctx)?;
        let (_, rx) = editor
            .rust_files
            .definition
            .pending
            .take()
            .context("No lookup")?;
        editor.show_method(rx.recv()??)?;
        assert_eq!(editor.rust_files.function_name(), Some(definition));
        assert_eq!(
            editor
                .rust_files
                .current_path()
                .context("Missing method file")?
                .canonicalize()?,
            path.canonicalize()?
        );
    }
    Ok(())
}
