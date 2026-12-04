use super::*;
use std::process::Command;

#[test]
fn http_handler_rename_keeps_both_registrations_in_closed_main_canvas() -> Result<()> {
    use crate::{
        graph::{HttpAction, HttpMethod, Kind, Link, Pin},
        project::{self, ProjectKind},
    };
    let dir = tempfile::tempdir()?;
    let manifest = project::create_cargo_project(dir.path(), "rename-api", ProjectKind::HttpApi)?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    editor.load_cargo_manifest(&manifest)?;
    let serve = *editor
        .graph
        .nodes
        .iter()
        .find(|(_, n)| n.kind == Kind::HttpAction(HttpAction::Serve))
        .context("Missing server")?
        .0;
    let extra = editor.graph.add(
        Kind::HttpAction(HttpAction::AddRoute(HttpMethod::Get)),
        [640.0, 350.0],
    )?;
    let route = editor
        .graph
        .nodes
        .get_mut(&extra)
        .context("Missing route")?;
    route.value = "/ready".into();
    route.http_handler = "health::health".into();
    for link in &mut editor.graph.links {
        if link.to.node == serve {
            link.to.node = extra;
        }
    }
    for slot in 0..2 {
        editor.graph.connect(Link {
            from: Pin { node: extra, slot },
            to: Pin { node: serve, slot },
        })?;
    }
    assert!(editor.http_preflight());
    editor.save_rust(true)?;
    editor.open_call_definition(extra, &ctx)?;
    editor.close_rust_file(0)?;
    editor.rename_function(0);
    let mut form = editor.rust_files.rename.take().context("Rename form")?;
    form.name = "status".into();
    assert!(!editor.start_rename(&mut form, &ctx)?);
    let edits = form.pending.context("Analyzer task")?.recv()??;
    editor.commit_rename(edits, None)?;
    let mut restored = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    restored.load_cargo_manifest(&manifest)?;
    let routes: Vec<_> = restored
        .graph
        .nodes
        .values()
        .filter(|n| matches!(n.kind, Kind::HttpAction(HttpAction::AddRoute(_))))
        .collect();
    assert_eq!(routes.len(), 2);
    assert!(routes.iter().all(|r| r.http_handler == "health::status"));
    assert_eq!(restored.graph.nodes[&extra].position, [640.0, 350.0]);
    assert!(restored.http_preflight());
    restored.open_call_definition(extra, &ctx)?;
    assert_eq!(restored.rust_files.function_name(), Some("status"));
    assert!(
        restored
            .graph
            .nodes
            .values()
            .any(|n| matches!(n.kind, Kind::HttpAction(HttpAction::Respond(_))))
    );
    Ok(())
}

#[test]
fn standalone_function_rename_updates_calls() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let path = root.join("example.rs");
    let source = "/*🦀*/ fn old() {}\r\nfn main() { old(); }\r\n";
    fs::write(&path, source)?;
    let offset = source.find("old").context("Missing fixture name")?;
    let session =
        super::super::analyzer::Session::start(root, Some(path.clone()), Default::default())?;
    let edits = analyzer::plan(&session.view, &path, source, offset, "new_name")?;
    assert_eq!(
        edits[0].after,
        "/*🦀*/ fn new_name() {}\r\nfn main() { new_name(); }\r\n"
    );
    Ok(())
}

#[test]
fn renamed_workspace_member_keeps_path_dependencies() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let manifest = root.join("Cargo.toml");
    fs::write(
        &manifest,
        "[workspace]\nmetadata.rust-blueprint.format=1\nmembers=['app','lib']\nresolver='3'\n",
    )?;
    for name in ["lib", "app"] {
        fs::create_dir_all(root.join(name).join("src"))?;
        let deps = if name == "app" {
            "[dependencies]\nlib={path='../lib'}\n"
        } else {
            ""
        };
        fs::write(
            root.join(name).join("Cargo.toml"),
            format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2024'\n{deps}"),
        )?;
    }
    fs::write(root.join("lib/src/lib.rs"), "pub fn read() -> u32 {42}")?;
    fs::write(
        root.join("app/src/main.rs"),
        "fn main() { println!(\"{}\",lib::read()); }",
    )?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx));
    editor.open_cargo_manifest(&manifest);
    let old = root.join("lib");
    assert!(paths::plan(&editor, &old, "app").is_err());
    let (new, edits) = paths::plan(&editor, &old, "shared")?;
    editor.commit_rename(edits, Some((&old, &new)))?;
    let run = Command::new("cargo")
        .current_dir(&root)
        .args(["run", "--offline", "--quiet", "-p", "app"])
        .output()?;
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8(run.stdout)?.trim(), "42");
    Ok(())
}

#[test]
fn rename_across_modules_preserves_calls_and_open_graphs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let src = root.join("src");
    fs::create_dir_all(src.join("data"))?;
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nmetadata.rust-blueprint.format=1\nname='rename-test'\nversion='0.1.0'\nedition='2024'\n",
    )?;
    let main = src.join("main.rs");
    let module = src.join("data/mod.rs");
    fs::write(&module, "mod inner; pub use inner::*;")?;
    let inner = src.join("data/inner.rs");
    fs::write(
        &inner,
        "pub type Count = i64; pub struct Data(pub Count); impl Data { pub fn read(&self) -> Count { self.0 } }",
    )?;
    fs::write(
        &main,
        "mod data; struct Other; impl Other {fn read(&self) {}} fn main() { Other.read(); let x: data::Count = data::Data(42).read(); println!(\"{x}\"); }",
    )?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    editor.open_cargo_manifest(&root.join("Cargo.toml"));
    editor.open_rust_path(inner.clone());
    for (old, new) in [
        ("Data::read", "count"),
        ("Data", "Record"),
        ("Count", "Number"),
    ] {
        let file =
            &editor.rust_files.files[editor.rust_files.active.context("Missing active graph")?];
        if let Some(index) = file.functions.items.iter().position(|f| f.name == old) {
            editor.rename_function(index);
        } else {
            editor.rename_type(old.into());
        }
        let mut form = editor
            .rust_files
            .rename
            .take()
            .context("Missing symbol rename dialog")?;
        form.name = new.into();
        assert!(!editor.start_rename(&mut form, &ctx)?);
        let edits = form.pending.context("Missing analyzer task")?.recv()??;
        editor.commit_rename(edits, None)?;
    }
    assert!(
        fs::read_to_string(&main)?
            .contains("Other.read(); let x: data::Number = data::Record(42).count()")
    );
    for (old, name) in [
        (&inner, "values.rs"),
        (&src.join("data/values.rs"), "Values.rs"),
        (&src.join("data"), "models"),
        (&main, "start.rs"),
    ] {
        editor.rename_explorer_entry(old.to_path_buf());
        let mut form = editor
            .rust_files
            .rename
            .take()
            .context("Missing Explorer rename dialog")?;
        form.name = name.into();
        assert!(editor.start_rename(&mut form, &ctx)?);
    }
    assert_eq!(
        editor.rust_files.current_path(),
        Some(src.join("models/Values.rs").as_path())
    );
    let run = Command::new("cargo")
        .current_dir(&root)
        .args(["run", "--offline", "--quiet"])
        .output()?;
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8(run.stdout)?.trim(), "42");
    Ok(())
}
