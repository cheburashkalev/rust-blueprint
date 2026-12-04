use std::fs;

use super::*;
use crate::graph::Kind;

#[test]
fn build_async_result_body_from_palette_nodes() -> Result<()> {
    use crate::graph::{Graph, Link, Operator, Pin, RustAction, RustSyntax, Variant};
    use crate::rust_nodes::RustFunction;
    let mut graph = Graph::empty();
    let mut get = |name: &str| -> Result<NodeId> {
        let id = graph.add(Kind::RustSyntax, [0.0; 2])?;
        let node = graph.nodes.get_mut(&id).context("Missing variable read")?;
        node.value = name.into();
        node.syntax = Some(RustSyntax {
            input_types: Vec::new(),
            title: format!("Get · {name}"),
            inputs: vec![],
            fragments: vec![],
            variadic: None,
            rust_type: None,
        });
        Ok(id)
    };
    let router = get("router")?;
    let listener = get("listener")?;
    let call = graph.add(Kind::RustCallExec, [0.0; 2])?;
    graph.nodes.get_mut(&call).context("Missing call")?.function = RustFunction::from_signature(
        "axum::serve".into(),
        &syn::parse_quote!(fn serve<L, M>(listener: L, make_service: M) -> Server),
    );
    let end = graph.add(
        Kind::RustAction(RustAction::FunctionReturn {
            implicit_tail: true,
        }),
        [0.0; 2],
    )?;
    graph
        .nodes
        .get_mut(&end)
        .context("Missing return")?
        .return_type = "Result<(), Error>".into();
    let link = |from, output, to, input| Link {
        from: Pin {
            node: from,
            slot: output,
        },
        to: Pin {
            node: to,
            slot: input,
        },
    };
    for edge in [
        link(NodeId(0), 0, call, 0),
        link(router, 0, call, 2),
        link(listener, 0, call, 1),
        link(call, 0, end, 0),
    ] {
        graph.connect(edge)?;
    }
    assert!(
        crate::compiler::generate_body(&graph)
            .err()
            .context("Expected a missing return value")?
            .to_string()
            .contains("Connect a value")
    );
    let unit = graph.add(Kind::Unit, [0.0; 2])?;
    let ok = graph.add(Kind::Variant(Variant::Ok), [0.0; 2])?;
    graph.connect(link(unit, 0, ok, 0))?;
    graph.connect(link(ok, 0, end, 1))?;
    assert_eq!(
        crate::compiler::generate_body(&graph)?.trim(),
        "axum::serve(listener, router);\n    return Ok(());"
    );

    graph.switch_call_mode(call)?;
    let wait = graph.add(Kind::Operator(Operator::Await), [0.0; 2])?;
    let propagate = graph.add(Kind::Operator(Operator::Try), [0.0; 2])?;
    let eval = graph.add(Kind::RustAction(RustAction::Evaluate(true)), [0.0; 2])?;
    for edge in [
        link(call, 0, wait, 0),
        link(wait, 0, propagate, 0),
        link(propagate, 0, eval, 1),
        link(NodeId(0), 0, eval, 0),
        link(eval, 0, end, 0),
    ] {
        graph.connect(edge)?;
    }
    let compiled = crate::compiler::generate_body_mapped(&graph)?;
    assert_eq!(
        compiled.code.trim(),
        "axum::serve(listener, router).await?;\n    return Ok(());"
    );
    for (name, id) in [("listener", listener), ("router", router)] {
        assert_eq!(
            compiled.nodes.node_at(
                compiled
                    .code
                    .find(name)
                    .context("Missing argument in generated source")?
            ),
            Some(id)
        );
    }
    Ok(())
}

#[test]
fn reopen_restores_exec_result_print_layout_and_source_mapping() -> Result<()> {
    use crate::graph::{Link, Pin};
    let dir = tempfile::tempdir()?;
    let manifest = dir.path().join("Cargo.toml");
    fs::write(
        &manifest,
        "[package]\nmetadata.rust-blueprint.format=1\nname = \"reopen-test\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )?;
    fs::create_dir(dir.path().join("src"))?;
    let path = dir.path().join("src/main.rs");
    fs::write(
        &path,
        "struct Counter;\nimpl Counter { fn plus(&self, value: i64) -> i64 { value + 1 } }\nfn main() { let iog: Counter = Counter; println!(\"{:?}\", iog); }\n",
    )?;
    let context = eframe::CreationContext::_new_kittest(eframe::egui::Context::default());
    let mut editor = Editor::new(&context);
    editor.load_cargo_manifest(&manifest)?;
    let find = |title| {
        editor
            .graph
            .nodes
            .iter()
            .find(|(_, node)| node.display_name() == title)
            .map(|(id, _)| *id)
            .with_context(|| format!("Missing imported node {title}"))
    };
    let set = find("Set · iog")?;
    let get = find("Get · iog")?;
    editor.canvas.select_only(Some(find("Macro · println!")?));
    editor.delete_selected();
    let signature = editor
        .rust_files
        .local_calls()
        .find(|call| call.path.ends_with("::plus"))
        .context("Missing plus")?
        .clone();
    let plus = editor.create_node(Kind::RustCallExec, [224.5, 45.0], Some(signature))?;
    let argument = editor.graph.add(Kind::Integer, [41.0, 169.0])?;
    editor
        .graph
        .nodes
        .get_mut(&argument)
        .context("Missing argument")?
        .value = "9".into();
    let print = editor.graph.add(Kind::Print, [502.0, 40.5])?;
    for (from, output, to, input) in [
        (set, 0, plus, 0),
        (get, 0, plus, 1),
        (argument, 0, plus, 2),
        (plus, 0, print, 0),
        (plus, 1, print, 1),
    ] {
        editor.graph.connect(Link {
            from: Pin {
                node: from,
                slot: output,
            },
            to: Pin {
                node: to,
                slot: input,
            },
        })?;
    }
    editor.save_rust(false)?;
    let source = fs::read_to_string(&path)?;
    assert!(source.contains("println!"));
    assert!(source.contains("let v"));
    let spans = |editor: &Editor| -> Result<Vec<_>> {
        Ok(editor
            .rust_source_preview()
            .context("No source")?
            .1?
            .spans
            .entries()
            .map(|(range, id)| (range.clone(), id))
            .collect())
    };
    let expected_spans = spans(&editor)?;
    assert!(expected_spans.iter().any(|(_, id)| *id == plus));
    let paint = |editor: &mut Editor| {
        use eframe::egui;
        let mut center = [0.0; 2];
        let _ = context.egui_ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 480.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let rect = editor
                        .canvas
                        .show(
                            ui,
                            &mut editor.graph,
                            Default::default(),
                            "main",
                            &Default::default(),
                            &Default::default(),
                        )
                        .0
                        .rect;
                    center = editor.canvas.drop_point(rect, rect.center());
                });
            },
        );
        center
    };
    paint(&mut editor);
    // Move and zoom after saving the source, then close the tab.
    editor
        .graph
        .nodes
        .get_mut(&print)
        .context("Missing Print")?
        .position = [601.0, 54.0];
    editor.canvas.select_only(Some(print));
    editor.canvas.zoom = 1.25;
    let center = paint(&mut editor);
    let expected = editor.graph.clone();
    editor.close_rust_file(0)?;
    drop(editor);
    let mut reopened = Editor::new(&context);
    reopened.load_cargo_manifest(&manifest)?;
    assert_eq!(paint(&mut reopened), center);
    assert_eq!(reopened.graph, expected);
    assert_eq!(reopened.canvas.selected, Some(print));
    assert_eq!(reopened.canvas.zoom, 1.25);
    assert_eq!(spans(&reopened)?, expected_spans);
    assert_eq!(fs::read_to_string(path)?, source);
    Ok(())
}

#[test]
fn external_edits_invalidate_only_the_changed_function_view() -> Result<()> {
    let dir = tempfile::tempdir()?;
    crate::project::test_source_manifest(dir.path(), "main.rs")?;
    let path = dir.path().join("main.rs");
    fs::write(&path, "fn main() {}\nfn other() { }\n")?;
    let context = eframe::CreationContext::_new_kittest(eframe::egui::Context::default());
    let mut editor = Editor::new(&context);
    editor.open_rust_path(path.clone());
    let main_position = [920.5, 74.0];
    editor
        .graph
        .nodes
        .get_mut(&NodeId(0))
        .context("Missing start")?
        .position = main_position;
    editor.focus_rust_function(0, Some(1))?;
    editor.canvas.zoom = 1.5;
    editor.save_rust(false)?;
    let mut reopened = Editor::new(&context);
    reopened.open_rust_path(path.clone());
    assert_eq!(reopened.rust_files.function_name(), Some("other"));
    assert_eq!(reopened.canvas.zoom, 1.5);
    fs::write(
        &path,
        "fn other() { println!(\"changed\"); }\nfn main() {}\n",
    )?;
    let mut changed = Editor::new(&context);
    changed.open_rust_path(path.clone());
    assert_eq!(changed.rust_files.function_name(), Some("main"));
    assert_eq!(changed.graph.nodes[&NodeId(0)].position, main_position);
    changed.focus_rust_function(0, Some(0))?;
    assert!(
        changed
            .graph
            .nodes
            .values()
            .any(|node| node.value.contains("changed"))
    );
    fs::write(view_path(&path), "{")?;
    let mut fallback = Editor::new(&context);
    fallback.open_rust_path(path);
    assert_eq!(fallback.rust_files.function_name(), Some("main"));
    assert_ne!(fallback.graph.nodes[&NodeId(0)].position, main_position);
    Ok(())
}

#[test]
fn function_result_inserts_a_same_module_call_and_evaluates_at_its_uses() -> Result<()> {
    use crate::graph::{Link, Pin, Signal};

    let dir = tempfile::tempdir()?;
    let manifest = dir.path().join("Cargo.toml");
    fs::write(
        &manifest,
        "[package]\nmetadata.rust-blueprint.format=1\nname = \"function-result-test\"\nversion = \"0.1.0\"\nedition = \"2024\"",
    )?;
    let sources = dir.path().join("src");
    fs::create_dir(&sources)?;
    fs::write(
        sources.join("main.rs"),
        r#"
        mod inner {
            pub fn run() {
                if false && should_skip() { unreachable!(); }
                println!("{}", 0);
                println!("{}", 0);
            }
            fn should_skip() -> bool { panic!("evaluated too early") }
            fn double(value: i64) -> i64 { println!("called"); value * 2 }
        }
        fn double(_: i64) -> bool { panic!("resolved the wrong function") }
        fn main() { inner::run(); }
    "#,
    )?;

    let ctx = eframe::egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    editor.open_cargo_manifest(&manifest);
    let run = editor
        .rust_files
        .current_functions()
        .iter()
        .position(|function| function.name == "inner::run")
        .context("Missing function graph")?;
    editor.focus_rust_function(0, Some(run))?;
    let skipped = editor
        .graph
        .nodes
        .values()
        .find(|node| node.name() == "Result · should_skip")
        .context("Expected imported function result")?;
    assert_eq!(skipped.kind, Kind::RustFunctionResult);
    assert_eq!(skipped.pin(0, true), Some(("Result", Signal::Rust)));
    let signature = {
        let mut functions = editor
            .rust_files
            .local_calls()
            .filter(|function| function.path == "self::double");
        let signature = functions
            .next()
            .cloned()
            .context("Missing callable in the current module")?;
        assert!(functions.next().is_none());
        signature
    };
    let doubled = editor.create_node(Kind::RustFunctionResult, [0.0, 0.0], Some(signature))?;
    assert_eq!(
        editor.graph.nodes[&doubled].pin(0, true),
        Some(("i64", Signal::Int))
    );
    assert_eq!(
        editor.graph.nodes[&doubled].pin(0, false),
        Some(("value", Signal::Int))
    );
    let literal = editor.graph.add(Kind::Integer, [0.0, 0.0])?;
    editor
        .graph
        .nodes
        .get_mut(&literal)
        .context("Missing integer")?
        .value = "21".into();
    editor.graph.connect(Link {
        from: Pin {
            node: literal,
            slot: 0,
        },
        to: Pin {
            node: doubled,
            slot: 0,
        },
    })?;
    let consumers: Vec<_> = editor
        .graph
        .nodes
        .iter()
        .filter_map(|(&id, node)| (node.name() == "Macro · println!").then_some(id))
        .collect();
    assert_eq!(consumers.len(), 2);
    for node in consumers {
        editor.graph.connect(Link {
            from: Pin {
                node: doubled,
                slot: 0,
            },
            to: Pin { node, slot: 2 },
        })?;
    }
    editor.save_rust(false)?;
    editor.run(&ctx);
    wait_for_cargo(&mut editor)?;
    let output: Vec<_> = editor
        .console
        .lines()
        .filter(|line| matches!(*line, "called" | "42"))
        .collect();
    assert_eq!(
        output,
        ["called", "42", "called", "42"],
        "{}",
        editor.console
    );
    Ok(())
}

#[test]
fn workspace_check_opens_error_from_non_default_members_test_target() -> Result<()> {
    use eframe::egui;
    use std::time::{Duration, Instant};

    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let manifest = root.join("Cargo.toml");
    fs::write(
        &manifest,
        "[workspace]\nmetadata.rust-blueprint.format=1\nmembers = [\"app\", \"support\"]\ndefault-members = [\"app\"]\nresolver = \"3\"",
    )?;
    for member in ["app", "support"] {
        fs::create_dir_all(root.join(member).join("src"))?;
        fs::write(
            root.join(member).join("Cargo.toml"),
            format!("[package]\nname = \"{member}\"\nversion = \"0.1.0\"\nedition = \"2024\""),
        )?;
        fs::write(root.join(member).join("src/lib.rs"), "pub fn valid() {}\n")?;
    }
    fs::create_dir(root.join("support/tests"))?;
    let path = root.join("support/tests/scenario.rs");
    fs::write(
        &path,
        format!(
            "fn other() {{}}\n{}fn broken() -> u8 {{ \"wrong type\" }}\n",
            "\n".repeat(50)
        ),
    )?;

    let ctx = egui::Context::default();
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut editor = Editor::new(&creation);
    editor.open_cargo_manifest(&manifest);
    editor.check_workspace(&ctx);
    assert!(editor.job.is_some(), "{}", editor.console);
    let deadline = Instant::now() + Duration::from_secs(45);
    while editor.job.is_some() && Instant::now() < deadline {
        editor.poll_run();
        std::thread::sleep(Duration::from_millis(10));
    }
    ensure!(editor.job.is_none(), "Cargo check did not finish");
    let location = editor
        .problems
        .as_ref()
        .context("Missing Problems panel results")?
        .iter()
        .find(|problem| problem.code.as_deref() == Some("E0308"))
        .and_then(|problem| problem.location.clone())
        .with_context(|| format!("Missing the test target diagnostic\n{}", editor.console))?;
    assert_eq!(location.path.canonicalize()?, path.canonicalize()?);
    assert_eq!(location.line, 52);
    editor.jump_to_problem(location)?;
    assert_eq!(editor.rust_files.function_name(), Some("broken"));
    let node = editor
        .canvas
        .selected
        .context("Expected the wrong-type literal to be selected")?;
    assert_eq!(editor.graph.nodes[&node].value, "\"wrong type\"");
    assert!(editor.node_problems().contains_key(&node));
    let frame = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 250.0),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| editor.problem_source_panel(ui));
        },
    );
    assert!(
        frame
            .shapes
            .iter()
            .any(|clipped| matches!(&clipped.shape, egui::Shape::Text(text)
        if text.galley.text() == "52"))
    );
    assert!(
        frame
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape,egui::Shape::Text(text)
        if text.galley.text().contains("fn broken()") && text.galley.job.sections.iter().any(|s|
            s.format.background!=egui::Color32::TRANSPARENT)))
    );
    Ok(())
}

#[test]
fn opening_main_rs_runs_its_cargo_binary_without_opening_the_manifest() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nmetadata.rust-blueprint.format=1\nname = \"direct-open\"\nversion = \"0.1.0\"\nedition = \"2024\"\ndefault-run = \"other\"\n\n[workspace]\n",
    )?;
    let src = dir.path().join("src");
    fs::create_dir_all(src.join("bin"))?;
    let main = src.join("main.rs");
    fs::write(&main, "fn main() { println!(\"ran opened main.rs\"); }")?;
    fs::write(
        src.join("bin/other.rs"),
        "fn main() { println!(\"ran default binary\"); }",
    )?;
    let ctx = eframe::egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));

    editor.open_rust_files(vec![main.clone()]);
    assert_eq!(editor.rust_files.current_path(), Some(main.as_path()));
    editor.run(&ctx);
    wait_for_cargo(&mut editor)?;
    assert!(
        editor
            .console
            .lines()
            .any(|line| line == "ran opened main.rs"),
        "{}",
        editor.console
    );
    Ok(())
}

#[test]
fn cargo_run_marks_the_edited_value_node_in_a_saved_graph() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let manifest = dir.path().join("Cargo.toml");
    fs::write(
        &manifest,
        "[package]\nmetadata.rust-blueprint.format=1\nname = \"map-run\"\nversion = \"0.1.0\"\nedition = \"2024\"",
    )?;
    let sources = dir.path().join("src");
    fs::create_dir(&sources)?;
    fs::write(
        sources.join("main.rs"),
        "fn main() { println!(\"{}\", other()); }\r\nfn other() -> i32 { let _caption = \"é\"; 7 }\r\n",
    )?;
    let ctx = eframe::egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    editor.open_cargo_manifest(&manifest);
    editor.focus_rust_function(0, Some(1))?;
    let value = editor
        .graph
        .nodes
        .iter()
        .find_map(|(&id, node)| (node.value == "7").then_some(id))
        .context("Missing value node")?;
    change_literal(&mut editor, "7", "\"changed to text\"")?;
    editor.save_rust(false)?;
    editor.focus_rust_function(0, Some(0))?;
    editor.run(&ctx);
    wait_for_cargo(&mut editor)?;
    assert!(editor.node_problems().is_empty());
    let location = editor
        .problems
        .iter()
        .flatten()
        .find(|p| p.code.as_deref() == Some("E0308"))
        .and_then(|p| p.location.clone())
        .with_context(|| editor.console.clone())?;
    editor.jump_to_problem(location)?;
    assert_eq!(editor.rust_files.function_name(), Some("other"));
    assert_eq!(editor.canvas.selected, Some(value));
    assert!(editor.node_problems().contains_key(&value));
    Ok(())
}

#[test]
fn generated_graph_diagnostics_survive_the_temporary_cargo_project() -> Result<()> {
    use crate::graph::{Link, Pin};

    let ctx = eframe::egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    editor.graph = Graph::empty();
    let node = editor.graph.add(Kind::RustBlock, [200.0, 400.0])?;
    editor.graph.connect(Link {
        from: Pin {
            node: NodeId(0),
            slot: 0,
        },
        to: Pin { node, slot: 0 },
    })?;
    editor
        .graph
        .nodes
        .get_mut(&node)
        .context("Missing block")?
        .value = "let unused = 7;".into();
    editor.run(&ctx);
    wait_for_cargo(&mut editor)?;
    assert_eq!(editor.problem_counts(), (0, 1), "{}", editor.console);
    let warning = editor
        .problems
        .iter()
        .flatten()
        .next()
        .and_then(|warning| warning.location.clone())
        .context("Missing warning source")?;
    assert!(warning.generated);
    assert!(!warning.path.exists());
    assert!(editor.node_problems().contains_key(&node));
    editor.jump_to_problem(warning)?;
    assert_eq!(editor.canvas.selected, Some(node));
    editor
        .graph
        .nodes
        .get_mut(&node)
        .context("Missing block")?
        .value = "missing_function();".into();
    assert!(editor.node_problems().is_empty());
    editor.run(&ctx);
    wait_for_cargo(&mut editor)?;
    assert_eq!(editor.problem_counts().0, 1, "{}", editor.console);
    assert_eq!(editor.problem_counts().1, 0, "{}", editor.console);
    assert!(editor.node_problems().contains_key(&node));
    Ok(())
}

fn wait_for_cargo(editor: &mut Editor) -> Result<()> {
    use std::time::{Duration, Instant};

    ensure!(editor.job.is_some(), "{}", editor.console);
    let deadline = Instant::now() + Duration::from_secs(45);
    while editor.job.is_some() && Instant::now() < deadline {
        editor.poll_run();
        std::thread::sleep(Duration::from_millis(10));
    }
    ensure!(
        editor.job.is_none(),
        "Cargo did not finish: {}",
        editor.console
    );
    Ok(())
}

#[test]
fn selected_collection_types_are_saved_and_compile_with_their_initializers() -> Result<()> {
    use super::symbols::{CreateKind, SymbolEdit, SymbolForm};
    use crate::app::type_picker;

    let dir = tempfile::tempdir()?;
    let manifest = crate::project::create_cargo_project(
        dir.path(),
        "typed-variables",
        crate::project::ProjectKind::Binary,
    )?;
    let root = manifest.parent().context("Missing project folder")?;
    let path = root.join("src/main.rs");
    fs::write(&path, "#[derive(Default)]\nstruct Counter;\nfn main() {}\n")?;
    let context = eframe::CreationContext::_new_kittest(eframe::egui::Context::default());
    let mut editor = Editor::new(&context);
    editor.open_rust_path(path.clone());
    assert!(editor.variable_type_names().contains(&"Counter".into()));
    for (kind, name, ty) in [
        (CreateKind::Local, "count", "i64"),
        (CreateKind::Local, "fixed", "[String; 3]"),
        (CreateKind::Local, "dynamic", "std::vec::Vec<u32>"),
        (
            CreateKind::Local,
            "lookup",
            "std::collections::HashMap<String, std::vec::Vec<i64>>",
        ),
        (CreateKind::Local, "counter", "Counter"),
        (
            CreateKind::Static,
            "LOOKUP",
            "std::collections::HashMap<String, i64>",
        ),
        (CreateKind::Constant, "EMPTY", "[String; 2]"),
    ] {
        let mut form = SymbolForm::new(kind);
        form.name = name.into();
        form.ty = ty.into();
        form.value = type_picker::initial_value(ty, kind != CreateKind::Local);
        editor.edit_symbol(SymbolEdit::Create(&form))?;
    }
    editor.save_rust(false)?;
    let saved = fs::read_to_string(path)?;
    let parsed = syn::parse_file(&saved)?;
    assert!(
        parsed
            .items
            .iter()
            .any(|item| matches!(item, syn::Item::Static(item) if item.ident == "LOOKUP"))
    );
    let checked = std::process::Command::new("cargo")
        .args(["check", "--offline", "--quiet"])
        .current_dir(root)
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .output()?;
    assert!(
        checked.status.success(),
        "{}\n{saved}",
        String::from_utf8_lossy(&checked.stderr)
    );
    Ok(())
}

#[test]
fn stages_and_saves_creation_and_removal_of_rust_symbols() -> Result<()> {
    use super::symbols::{CreateKind, SymbolEdit, SymbolForm, local_name};
    use crate::project::reverse::MemberKind;

    let dir = tempfile::tempdir()?;
    crate::project::test_source_manifest(dir.path(), "symbols.rs")?;
    let path = dir.path().join("symbols.rs");
    let original = "#![allow(dead_code)]\n\nfn main() { println!(\"{}\", answer!()); }\n";
    fs::write(&path, original)?;
    let context = eframe::CreationContext::_new_kittest(eframe::egui::Context::default());
    let mut editor = Editor::new(&context);
    editor.open_rust_files(vec![path.clone()]);
    for (kind, name, value) in [
        (CreateKind::Macro, "answer", "() => { 42 };"),
        (CreateKind::Function, "helper", ""),
        (CreateKind::Local, "local_value", "41"),
        (CreateKind::Constant, "LIMIT", "42"),
        (CreateKind::Static, "THRESHOLD", "42"),
    ] {
        let mut form = SymbolForm::new(kind);
        form.name = name.into();
        form.value = value.into();
        editor.edit_symbol(SymbolEdit::Create(&form))?;
    }
    assert_eq!(editor.rust_files.function_name(), Some("helper"));
    assert!(
        editor
            .graph
            .nodes
            .values()
            .any(|node| local_name(node).as_deref() == Some("local_value"))
    );
    assert_eq!(fs::read_to_string(&path)?, original);
    editor.save_rust(false)?;
    let saved = fs::read_to_string(&path)?;
    let macro_position = saved.find("macro_rules! answer").context("Missing macro")?;
    assert!(macro_position < saved.find("fn main").context("Missing entry point")?);
    assert!(
        saved.contains("const LIMIT: i64 = 42;") && saved.contains("static THRESHOLD: i64 = 42;")
    );
    assert!(saved.contains("let local_value: i64 = 41;"));

    let local = editor
        .graph
        .nodes
        .iter()
        .find_map(|(&id, node)| (local_name(node).as_deref() == Some("local_value")).then_some(id))
        .context("Missing local")?;
    editor.delete_local(local)?;
    editor.save_rust(false)?;
    assert!(!fs::read_to_string(&path)?.contains("local_value"));
    editor.edit_symbol(SymbolEdit::DeleteFunction(1))?;
    for name in ["LIMIT", "THRESHOLD", "answer"] {
        let members = &editor.rust_files.files[0].functions.members;
        let index = members
            .iter()
            .position(|member| member.name == name)
            .context("Missing declared item")?;
        if name == "answer" {
            assert!(members[index].kind == MemberKind::Macro);
        }
        editor.edit_symbol(SymbolEdit::DeleteMember(index))?;
    }
    editor.save_rust(false)?;
    let saved = fs::read_to_string(path)?;
    assert!(
        saved.contains("fn main")
            && !saved.contains("fn helper")
            && !saved.contains("macro_rules!")
    );
    assert!(!saved.contains("LIMIT") && !saved.contains("THRESHOLD"));
    Ok(())
}

#[test]
fn saves_function_interface_and_docs_without_rewriting_other_items() -> Result<()> {
    let dir = tempfile::tempdir()?;
    crate::project::test_source_manifest(dir.path(), "interface.rs")?;
    let path = dir.path().join("interface.rs");
    let source = "#![allow(dead_code)]\r\n\r\n/// Old.\r\n#[inline]\r\npub fn sample<T>(old: T) -> (i32, i32) where T: Copy { (1, 2) }\r\n\r\n// Neighbor\r\nfn other() {}\r\n";
    fs::write(&path, source)?;
    let context = eframe::CreationContext::_new_kittest(eframe::egui::Context::default());
    let mut editor = Editor::new(&context);
    editor.open_rust_files(vec![path.clone()]);
    let file = &mut editor.rust_files.files[0];
    let original = file.functions.items[0].settings(&file.source)?;
    assert_eq!(original.documentation, "Old.");
    assert_eq!(original.inputs, ["old: T"]);
    let mut edited = original.clone();
    edited.inputs = vec!["message: &str".into(), "value: T".into()];
    edited.output = "(i64, i64)".into();
    edited.documentation = "Produces a pair.\n\nSecond paragraph.".into();
    file.settings
        .insert(0, super::document::SettingsDraft { original, edited });
    editor.focus_rust_function(0, Some(1))?;
    assert!(editor.rust_changes_pending());
    editor.save_rust(false)?;

    let result = fs::read_to_string(&path)?;
    assert_eq!(
        result,
        "#![allow(dead_code)]\r\n\r\n/// Produces a pair.\r\n///\r\n/// Second paragraph.\r\n#[inline]\r\npub fn sample<T>(message: &str, value: T) -> (i64, i64) where T: Copy { (1, 2) }\r\n\r\n// Neighbor\r\nfn other() {}\r\n"
    );
    assert!(!editor.rust_changes_pending());
    Ok(())
}

#[test]
fn required_trait_method_previews_and_saves_signature_while_default_uses_graph() -> Result<()> {
    use eframe::egui;

    let dir = tempfile::tempdir()?;
    crate::project::test_source_manifest(dir.path(), "damage.rs")?;
    let path = dir.path().join("damage.rs");
    let source = r#"trait Damage {
    fn hit(&self, amount: u32) -> bool;
    fn reset(&mut self) { println!("reset"); }
}
"#;
    fs::write(&path, source)?;
    let ctx = egui::Context::default();
    let context = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut editor = Editor::new(&context);
    editor.open_rust_files(vec![path.clone()]);
    assert_eq!(editor.rust_files.function_name(), Some("Damage::reset"));
    assert!(
        editor
            .graph
            .nodes
            .values()
            .any(|node| node.value == "\"reset\"")
    );

    editor.open_current_function(0);
    assert!(editor.rust_files.signature_only());
    let file = &mut editor.rust_files.files[0];
    let original = file.functions.items[0].settings(&file.source)?;
    let mut edited = original.clone();
    edited.inputs.push("source: &str".into());
    edited.output = "Option<u32>".into();
    file.settings
        .insert(0, super::document::SettingsDraft { original, edited });

    let frame = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(340.0, 350.0),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| editor.trait_signature(ui));
        },
    );
    let labels: Vec<_> = frame
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        })
        .collect();
    assert!(labels.contains(&"source"));
    assert!(labels.contains(&"&str"));
    assert!(labels.contains(&"Option<u32>"));
    editor.save_rust(false)?;
    assert_eq!(
        fs::read_to_string(&path)?,
        source.replace(
            "amount: u32) -> bool;",
            "amount: u32, source: &str) -> Option<u32>;"
        )
    );
    Ok(())
}

#[test]
fn saves_drafts_across_functions_and_files_after_switching_tabs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    crate::project::test_source_manifest(dir.path(), "first.rs")?;
    let first = dir.path().join("first.rs");
    let second = dir.path().join("second.rs");
    fs::write(
        &first,
        "const KEEP: i32 = 7;\nfn one() -> i32 { 1 }\nfn two() -> i32 { 2 }\n",
    )?;
    fs::write(&second, "fn one() -> i32 { 3 }\n")?;
    let context = eframe::CreationContext::_new_kittest(eframe::egui::Context::default());
    let mut editor = Editor::new(&context);

    editor.open_rust_files(vec![first.clone(), second.clone(), first.clone()]);
    assert_eq!(editor.rust_files.files.len(), 2);
    change_literal(&mut editor, "1", "101")?;
    editor.focus_rust_function(0, Some(1))?;
    change_literal(&mut editor, "2", "202")?;
    editor.focus_rust_file(1)?;
    change_literal(&mut editor, "3", "303")?;
    editor.focus_rust_file(0)?;
    assert_eq!(editor.rust_files.function_name(), Some("two"));
    editor.focus_rust_function(0, Some(0))?;
    assert!(editor.graph.nodes.values().any(|node| node.value == "101"));
    editor.save_rust(false)?;

    let source = fs::read_to_string(&first)?;
    assert!(source.starts_with("const KEEP: i32 = 7;\n"));
    assert_eq!(source.matches("101").count(), 1);
    assert_eq!(source.matches("202").count(), 1);
    assert_eq!(fs::read_to_string(&second)?, "fn one() -> i32 { 3 }\n");
    assert!(editor.rust_changes_pending());

    editor.save_rust(true)?;
    assert!(fs::read_to_string(&second)?.contains("303"));
    assert!(!editor.rust_changes_pending());
    Ok(())
}

#[test]
fn save_preserves_external_changes_and_keeps_the_draft_dirty() -> Result<()> {
    let dir = tempfile::tempdir()?;
    crate::project::test_source_manifest(dir.path(), "file.rs")?;
    let path = dir.path().join("file.rs");
    fs::write(&path, "fn value() -> i32 { 1 }")?;
    let context = eframe::CreationContext::_new_kittest(eframe::egui::Context::default());
    let mut editor = Editor::new(&context);
    editor.open_rust_files(vec![path.clone()]);
    change_literal(&mut editor, "1", "2")?;
    fs::write(&path, "fn value() -> i32 { 3 }")?;

    let Err(error) = editor.save_rust(false) else {
        anyhow::bail!("Save should detect the disk change");
    };
    assert!(error.to_string().contains("changed on disk"));
    assert_eq!(fs::read_to_string(path)?, "fn value() -> i32 { 3 }");
    assert!(editor.rust_changes_pending());
    Ok(())
}

fn change_literal(editor: &mut Editor, before: &str, after: &str) -> Result<()> {
    editor
        .graph
        .nodes
        .values_mut()
        .find(|node| node.name() == "Literal" && node.value == before)
        .context("Missing imported literal")?
        .value = after.into();
    Ok(())
}

#[test]
fn associated_functions_are_created_on_the_selected_generic_type() -> Result<()> {
    use symbols::{CreateKind, SymbolEdit, SymbolForm};
    let dir = tempfile::tempdir()?;
    crate::project::test_source_manifest(dir.path(), "main.rs")?;
    let path = dir.path().join("main.rs");
    let original = r#"mod game {
    pub struct Player<T = u32>(pub T) where T: Copy;
    impl<T: Copy> Player<T> { fn existing(&self) {} }
}
fn main() { let mut p = game::Player(3); p.update(); game::Player::<u32>::reset(); }
"#;
    fs::write(&path, original)?;
    let ctx = eframe::egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx));
    editor.open_rust_path(path.clone());
    for (name, receiver) in [("update", "&mut self"), ("reset", "")] {
        let mut form = SymbolForm::new(CreateKind::Function);
        form.owner = Some("game::Player".into());
        form.crate_visible = true;
        form.name = name.into();
        form.receiver = receiver;
        editor.edit_symbol(SymbolEdit::Create(&form))?;
        let function = editor
            .rust_files
            .current_function()
            .context("Missing selected graph")?;
        assert_eq!(function.owner.as_deref(), Some("game::Player"));
        assert_eq!(function.name.rsplit("::").next(), Some(name));
        let start = editor
            .graph
            .nodes
            .values()
            .find(|node| node.kind == Kind::Start)
            .context("Missing entry")?;
        assert_eq!(
            start.entry_inputs.first().map(|pin| pin.name.as_str()),
            (!receiver.is_empty()).then_some("self")
        );
        assert!(editor.edit_symbol(SymbolEdit::Create(&form)).is_err());
    }
    assert_eq!(fs::read_to_string(&path)?, original);
    editor.save_rust(false)?;
    let output = std::process::Command::new("rustc")
        .arg(&path)
        .arg("--out-dir")
        .arg(dir.path())
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn details_selects_a_project_type_in_a_compact_parameter_row() -> Result<()> {
    use crate::app::panel_ui::PropertyFilter;
    use eframe::egui;
    let dir = tempfile::tempdir()?;
    crate::project::test_source_manifest(dir.path(), "model.rs")?;
    let path = dir.path().join("model.rs");
    fs::write(
        &path,
        "struct Meter; impl Meter { fn plus(&self, mut value: i64) {} }",
    )?;
    let ctx = egui::Context::default();
    let mut editor = Editor::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    editor.open_rust_path(path.clone());
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut draw = |events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(430.0, 700.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    editor.function_details(ui, &PropertyFilter::new(""));
                });
            },
        )
    };
    let find = |frame: &egui::FullOutput, label: &str| -> Result<egui::Pos2> {
        frame
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .with_context(|| format!("Missing {label} in function Details"))
    };
    let frame = draw(vec![]);
    let name = find(&frame, "mut value")?;
    let ty = find(&frame, "i64")?;
    assert!(ty.x > name.x && (ty.y - name.y).abs() < 6.0);
    for label in [
        "i64",
        "Project types",
        "Meter",
        "No return value",
        "Built-in types",
        "Boolean",
        "bool",
    ] {
        let pos = find(&draw(vec![]), label)?;
        let mut events = vec![egui::Event::PointerMoved(pos)];
        for pressed in [true, false] {
            events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        draw(events);
        draw(vec![]);
    }
    let entry = editor
        .graph
        .nodes
        .values()
        .find(|n| n.kind == Kind::Start)
        .context("Missing Start")?;
    assert!(
        entry
            .entry_inputs
            .iter()
            .any(|p| p.name == "value" && p.rust_type == "Meter")
    );
    let (&end, _) = editor
        .graph
        .nodes
        .iter()
        .find(|(_, n)| {
            n.name() == "Return" && n.pin(1, false) == Some(("bool", crate::graph::Signal::Bool))
        })
        .context("Selecting an output should add Return immediately")?;
    let value = editor.graph.add(Kind::Boolean, [0.0, 0.0])?;
    editor.graph.connect(crate::graph::Link {
        from: crate::graph::Pin {
            node: value,
            slot: 0,
        },
        to: crate::graph::Pin { node: end, slot: 1 },
    })?;
    editor.save_rust(false)?;
    let saved = fs::read_to_string(path)?;
    assert!(saved.contains("fn plus(&self, mut value: Meter) -> bool"));
    assert!(saved.contains("return "));
    Ok(())
}
