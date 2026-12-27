use super::{Disk, stage};
use anyhow::{Context as _, Result};
use blueprint_application::{Document, history::FileEdit};
use blueprint_domain::graph::{Graph, Kind, Node, NodeId};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};
fn sidecar_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".json");
    path.with_file_name(".rust-blueprint").join(name)
}
fn pending_path(path: &Path) -> PathBuf {
    sidecar_path(path).with_extension("json.pending")
}
fn read_optional(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
#[derive(Serialize, Deserialize)]
struct PendingSave {
    version: u32,
    source_before: String,
    source_after: String,
    layout_before: Option<String>,
    layout_after: String,
}

impl PendingSave {
    fn publish(&self, path: &Path) -> Result<fs::File> {
        let file = stage(path, &serde_json::to_vec(self)?)?;
        file.as_file()
            .try_lock()
            .context("Cannot lock pending save")?;
        file.persist_noclobber(path)
            .context("Another save is pending. Reopen the file.")
    }
}

// Build both sides with the real serializer so the tests also cover graph
// validation, source ranges, active views and non-default canvas coordinates.
fn make_pair(path: &Path) -> Result<PendingSave> {
    fs::write(path, "fn value() -> i64 { 10 }\n")?;
    let mut doc = Document::open_with(&Disk, path)?;
    let mut graph = doc.select_graph(0)?;
    doc.save_graph_with(&Disk, 0, &graph)?;
    let layout = sidecar_path(path);
    let source_before = doc.source.clone();
    let layout_before = Some(fs::read_to_string(&layout)?);
    let literal = graph
        .nodes
        .values_mut()
        .find(|n| n.value == "10")
        .context("literal")?;
    literal.value = "42".into();
    literal.position = [411., 183.];
    doc.save_view_with(&Disk, 0, &graph, ([11., 22.], 0.75, None))?;
    assert!(!pending_path(path).exists());
    assert!(doc.source.contains("42"));
    Ok(PendingSave {
        version: 1,
        source_before,
        source_after: doc.source,
        layout_before,
        layout_after: fs::read_to_string(layout)?,
    })
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let source = entry.path();
        let destination = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&source, &destination)?;
        } else {
            fs::copy(source, destination)?;
        }
    }
    Ok(())
}

#[test]
fn recovery_bp183_project_sidecars_open_after_relocation_to_unicode_path() -> Result<()> {
    let source_parent = tempfile::tempdir()?;
    let source_directory = source_parent.path().join("первый каталог");
    fs::create_dir(&source_directory)?;
    let manifest = crate::project::create_cargo_project(
        &source_directory,
        "portable_library",
        crate::project::ProjectKind::Library,
    )?;
    let source_root = manifest.parent().context("Source project root")?;

    let destination_parent = tempfile::tempdir()?;
    let destination = destination_parent.path().join("перенесённая копия");
    copy_tree(source_root, &destination)?;
    let moved_manifest = destination.join("Cargo.toml");
    let project = crate::project::CargoProject::open(&moved_manifest)?;
    assert_eq!(project.packages.len(), 1);

    let source = destination.join("src/lib.rs");
    let document = Document::open_with(&Disk, &source)?;
    let graph = document.select_graph(0)?;
    assert!(
        graph
            .notes
            .values()
            .any(|note| note.contains("имя функции"))
    );

    let output = std::process::Command::new("cargo")
        .args(["check", "--offline", "--manifest-path"])
        .arg(moved_manifest)
        .current_dir(destination)
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "Cargo check failed after project relocation:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn interrupted_save_reopens_a_consistent_pair_at_each_boundary() -> Result<()> {
    for phase in 0..=2 {
        for first_save in [false, true] {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("пример.rs");
            let layout = sidecar_path(&path);
            let pending = pending_path(&path);
            let mut pair = make_pair(&path)?;
            if first_save {
                pair.layout_before = None;
            }
            if phase == 0 {
                fs::write(&path, &pair.source_before)?;
            }
            if phase < 2 {
                if let Some(before) = &pair.layout_before {
                    fs::write(&layout, before)?;
                } else {
                    fs::remove_file(&layout)?;
                }
            }
            let expected_source = fs::read(&path)?;
            let lock = pair.publish(&pending)?;
            let mut concurrent = Document::open_with(&Disk, &path)?;
            assert!(concurrent.read_only_reason().is_some());
            assert!(concurrent.save_source_with(&Disk, "fn wrong() {}").is_err());
            assert!(pending.exists());
            drop(lock);
            for _ in 0..2 {
                let doc = Document::open_with(&Disk, &path)?;
                assert_eq!(doc.read_only_reason(), None);
                assert_eq!(fs::read(&path)?, expected_source);
                assert!(!pending.exists());
                if phase == 0 {
                    assert_eq!(
                        read_optional(&layout)?.as_deref(),
                        pair.layout_before.as_deref().map(str::as_bytes)
                    );
                } else {
                    assert_eq!(fs::read_to_string(&layout)?, pair.layout_after);
                    assert_eq!(doc.select_camera(0), Some(([11., 22.], 0.75, None)));
                    assert!(
                        doc.select_graph(0)?
                            .nodes
                            .values()
                            .any(|node| node.position == [411., 183.] && node.value == "42")
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn recovery_preserves_external_changes_and_damaged_journals() -> Result<()> {
    for case in ["source", "layout", "truncated", "bad graph", "future"] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("lib.rs");
        let layout = sidecar_path(&path);
        let pending = pending_path(&path);
        let mut pair = make_pair(&path)?;
        match case {
            "source" => fs::write(&path, "fn other() {}\n")?,
            "layout" => fs::write(&layout, "external data")?,
            "bad graph" => {
                fs::write(&layout, pair.layout_before.as_ref().context("before")?)?;
                pair.layout_after = "{}".into();
            }
            "future" => {
                let newer = r#"{"version":999,"views":[]}"#;
                fs::write(&layout, newer)?;
                pair.layout_before = Some(newer.into());
            }
            _ => {}
        }
        drop(pair.publish(&pending)?);
        if case == "truncated" {
            fs::write(&pending, "{")?;
        }
        let snapshot =
            || -> Result<_> { Ok((fs::read(&path)?, fs::read(&layout)?, fs::read(&pending)?)) };
        let before = snapshot()?;
        let mut doc = Document::open_with(&Disk, &path)?;
        assert!(doc.read_only_reason().is_some(), "{case}");
        assert!(
            doc.save_graph_with(&Disk, 0, &doc.select_graph(0)?)
                .is_err()
        );
        assert_eq!(snapshot()?, before, "{case}");
    }
    Ok(())
}

#[test]
fn newer_format_is_readable_from_rust_and_all_document_writes_are_rejected() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    let layout = sidecar_path(&path);
    let pair = make_pair(&path)?;
    let unknown = r#"{"version":999,"views":{"future":"schema"}}"#;
    fs::write(&layout, unknown)?;
    let mut doc = Document::open_with(&Disk, &path)?;
    assert!(
        doc.read_only_reason()
            .is_some_and(|reason| reason.contains("999"))
    );
    let graph = doc.select_graph(0)?;
    assert!(graph.nodes.values().any(|n| n.value == "42"));
    assert!(doc.save_source_with(&Disk, &pair.source_before).is_err());
    struct UnexpectedWrite;
    impl blueprint_application::ports::DocumentStore for UnexpectedWrite {
        fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
            fs::read(path)
        }
        fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
            fs::canonicalize(path)
        }
        fn is_file(&self, path: &Path) -> bool {
            path.is_file()
        }
        fn save_document(&self, _: blueprint_application::ports::SaveDocument<'_>) -> Result<()> {
            panic!("read-only save")
        }
        fn recover_document(
            &self,
            _: &Path,
            _: blueprint_application::ports::ValidateRecovery,
        ) -> Result<()> {
            panic!("read-only recovery")
        }
        fn check(&self, _: &FileEdit, _: bool) -> Result<()> {
            panic!("read-only transaction")
        }
        fn write(&self, _: &FileEdit, _: bool) -> Result<()> {
            panic!("read-only write")
        }
    }
    assert!(
        doc.save_type_parameters(&UnexpectedWrite, &pair.source_before)
            .is_err()
    );
    assert!(doc.save_graph_with(&Disk, 0, &graph).is_err());
    assert!(doc.sidecar_edit_with(&Disk, &pair.source_before).is_err());
    assert_eq!(fs::read_to_string(&path)?, pair.source_after);
    assert_eq!(fs::read_to_string(&layout)?, unknown);
    Ok(())
}

#[test]
fn compare_and_copy_preserve_the_original_and_all_saved_functions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    fs::write(&path, "// пример\nfn value() -> i64 { 1 }\nfn other() {}\n")?;
    let mut doc = Document::open_with(&Disk, &path)?;
    let other = doc.select_graph(1)?;
    doc.save_view_with(&Disk, 1, &other, ([4., 5.], 0.5, None))?;
    let mut graph = doc.select_graph(0)?;
    graph
        .nodes
        .values_mut()
        .find(|node| node.value == "1")
        .context("literal")?
        .value = "42".into();
    let external = doc.source.replace("{ 1 }", "{ 17 }");
    fs::write(&path, &external)?;
    let original_layout = fs::read(sidecar_path(&path))?;
    assert!(doc.save_graph_with(&Disk, 0, &graph).is_err());
    assert!(doc.has_conflict());
    let diff = doc.compare_disk_with(&Disk, &doc.preview(0, &graph)?)?;
    assert!(diff.contains("17") && diff.contains("42") && !diff.contains("fn other"));
    let camera = ([30., -15.], 0.9, None);
    let copy = doc.save_copy_with(&Disk, dir.path(), 0, &graph, camera)?;
    let reopened = Document::open_with(&Disk, &copy)?;
    assert_eq!(reopened.select_graph(0)?, graph);
    assert_eq!(reopened.select_camera(0), Some(camera));
    assert_eq!(reopened.select_camera(1), doc.select_camera(1));
    assert_eq!(fs::read_to_string(&path)?, external);
    assert_eq!(fs::read(sidecar_path(&path))?, original_layout);
    assert!(doc.has_conflict());
    assert!(!Document::open_with(&Disk, &path)?.has_conflict());
    Ok(())
}

#[test]
fn revisiting_a_function_drops_stale_history_on_source_or_layout_change() -> Result<()> {
    use blueprint_application::history::{EditTransaction, GraphHistories, History};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    let mut cache = GraphHistories::default();
    for change_source in [true, false] {
        fs::write(&path, "fn example() {}")?;
        let mut doc = Document::open_with(&Disk, &path)?;
        let graph = doc.select_graph(0)?;
        let mut history = History::new();
        history.record(EditTransaction {
            explorer: None,
            graph_before: Some(graph.clone()),
            graph_after: Some(graph.clone()),
            files: vec![],
            label: "edit".into(),
        });
        cache.park(&doc, 0, history);
        if change_source {
            fs::write(&path, "fn another() {}")?;
        } else {
            doc.save_view_with(&Disk, 0, &graph, ([10., 20.], 1., None))?;
        }
        assert!(
            cache
                .resume(&Document::open_with(&Disk, &path)?, 0)
                .is_none()
        );
    }
    Ok(())
}

#[test]
fn bp00_examples_reopen_every_saved_function_and_preserve_source() -> Result<()> {
    let fixtures =
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join("tests/fixtures/bp00");
    for relative in [
        "discount/src/main.rs",
        "handlers/src/main.rs",
        "http-health/src/main.rs",
        "http-health/src/health.rs",
        "http-health/src/echo.rs",
    ] {
        let fixture = fixtures.join(relative);
        let dir = tempfile::tempdir()?;
        let path = dir
            .path()
            .join(fixture.file_name().context("fixture name")?);
        fs::copy(&fixture, &path)?;
        fs::create_dir(dir.path().join(".rust-blueprint"))?;
        fs::copy(sidecar_path(&fixture), sidecar_path(&path))?;
        let original = fs::read(&path)?;
        let mut doc = Document::open_with(&Disk, &path)?;
        assert!(!doc.functions.items.is_empty(), "{relative}");
        let layout = doc.fixture_layout()?;
        let views = layout["views"].as_array().context("missing views")?;
        assert_eq!(views.len(), doc.functions.items.len());
        for i in 0..doc.functions.items.len() {
            // A missing or stale sidecar would otherwise silently re-import Rust.
            let function = &doc.functions.items[i];
            let occurrence = doc.functions.items[..i]
                .iter()
                .filter(|f| f.name == function.name)
                .count();
            let saved = views
                .iter()
                .find(|view| view["name"] == function.name && view["occurrence"] == occurrence)
                .context("Missing saved function")?;
            assert_eq!(
                saved["source"],
                &doc.source[function.item_range.clone()],
                "{relative}"
            );
            let graph = doc.select_graph(i)?;
            assert_eq!(
                graph,
                serde_json::from_value::<Graph>(saved["graph"].clone())?
            );
            assert!(!graph.links.is_empty(), "{relative} function {i}");
            doc.save_graph_with(&Disk, i, &graph)?;
            assert_eq!(fs::read(&path)?, original, "{relative}");
            let reopened = Document::open_with(&Disk, &path)?;
            assert_eq!(reopened.select_graph(i)?, graph, "{relative}");
        }
    }
    Ok(())
}

#[test]
fn user_event_signatures_require_safe_synchronous_static_payloads() -> Result<()> {
    for (source, expected_valid) in [
        ("fn event(value: u32) {}", true),
        ("fn event(value: &'static str) {}", true),
        ("async fn event(value: u32) {}", false),
        ("unsafe fn event(value: u32) {}", false),
        ("fn event(value: &str) {}", false),
        ("fn event<T>(value: T) {}", false),
        ("fn event(mut value: u32) {}", false),
        ("fn event((left, right): (u32, u32)) {}", false),
    ] {
        let functions = crate::project::reverse::Functions::parse(source)?;
        let function = functions.items.first().context("event function")?;
        assert_eq!(
            Document::validate_user_event(function, source).is_ok(),
            expected_valid,
            "unexpected validation result for {source}"
        );
    }
    Ok(())
}

#[test]
fn await_is_validated_against_the_owning_async_context() -> Result<()> {
    let graph_for = |statement: &str| -> Result<Graph> {
        let mut graph = Graph::empty();
        let statement_id = graph.place(Node::new(Kind::RustStatement), [240., 80.])?;
        graph
            .nodes
            .get_mut(&statement_id)
            .context("statement")?
            .value = statement.into();
        graph.connect(crate::graph::Link {
            from: crate::graph::Pin {
                node: NodeId(0),
                slot: 0,
            },
            to: crate::graph::Pin {
                node: statement_id,
                slot: 0,
            },
        })?;
        Ok(graph)
    };
    for (source, statement, expected_valid) in [
        ("fn sync() {}", "future.await;", false),
        ("async fn asynchronous() {}", "future.await;", true),
        (
            "fn nested_async_block() {}",
            "let _future = async { future.await };",
            true,
        ),
        (
            "async fn nested_sync_closure() {}",
            "let _closure = || future.await;",
            false,
        ),
        (
            "fn nested_async_closure() {}",
            "let _closure = async || future.await;",
            true,
        ),
        (
            "async fn nested_sync_trait_method() {}",
            "trait Local { fn method() { future.await; } }",
            false,
        ),
        (
            "async fn nested_async_trait_method() {}",
            "trait Local { async fn method() { future.await; } }",
            true,
        ),
        (
            "async fn nested_const_initializer() {}",
            "const VALUE: () = { future.await; };",
            false,
        ),
    ] {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("await.rs");
        fs::write(&path, source)?;
        let document = Document::open_with(&Disk, &path)?;
        let result = document.preview(0, &graph_for(statement)?);
        assert_eq!(
            result.is_ok(),
            expected_valid,
            "unexpected `.await` validation result for {source}: {result:?}"
        );
        if !expected_valid {
            assert!(format!("{:#}", result.err().context("expected invalid async source")?).contains("async"));
        }
    }
    Ok(())
}

#[test]
fn moving_a_node_and_camera_does_not_replace_the_rust_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    let source = "fn main() { /* keep formatting */ println!(\"hi\"); }\n";
    fs::write(&path, source)?;
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    fs::File::options()
        .write(true)
        .open(&path)?
        .set_modified(old)?;
    let modified = fs::metadata(&path)?.modified()?;
    let mut doc = Document::open_with(&Disk, &path)?;
    let mut graph = doc.select_graph(0)?;
    let (&id, node) = graph.nodes.iter_mut().next().context("missing entry")?;
    node.position = [333., 127.];
    graph.set_route(graph.links[0], vec![[155., 310.]])?;
    graph.notes.insert(id, "Only visible on the canvas".into());
    graph.bookmarks.push(crate::graph::CameraBookmark {
        title: "Entry".into(),
        pan: [15., 17.],
        zoom: 0.75,
        node: Some(id),
        frame: None,
        anchor: Some([333., 127.]),
        parents: vec![1],
    });
    graph.frames.push(crate::graph::CommentFrame {
        key: 1,
        title: "Parsing".into(),
        note: "Check UTF-8".into(),
        color: 0x365c81,
        position: [-5., -10.],
        size: [720., 340.],
        move_contents: true,
    });
    let camera = ([15., 17.], 0.75, Some(id));
    doc.save_view_with(&Disk, 0, &graph, camera)?;
    assert_eq!(fs::metadata(&path)?.modified()?, modified);
    assert_eq!(fs::read_to_string(&path)?, source);
    let reopened = Document::open_with(&Disk, &path)?;
    assert_eq!(reopened.select_camera(0), Some(camera));
    assert_eq!(reopened.select_graph(0)?, graph);
    Ok(())
}

#[test]
fn saves_rust_and_reopens_graph_layout_without_rewriting_other_items() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    fs::write(
        &path,
        "// keep\npub fn first() { println!(\"old\"); }\nfn other() {}\n",
    )?;
    let mut document = Document::open_with(&Disk, &path)?;
    let mut graph = document.select_graph(0)?;
    let node = graph
        .nodes
        .values_mut()
        .find(|node| node.value.contains("old"))
        .context("Missing text node")?;
    node.value = node.value.replace("old", "new");
    node.position = [321.0, 654.0];
    document.save_graph_with(&Disk, 0, &graph)?;
    let reopened = Document::open_with(&Disk, &path)?;
    assert_eq!(reopened.select_graph(0)?, graph);
    assert!(reopened.source.starts_with("// keep\npub fn first()"));
    assert!(reopened.source.ends_with("\nfn other() {}\n"));
    assert!(reopened.source.contains("new"));
    Ok(())
}

#[test]
fn external_changes_are_preserved_when_save_is_rejected() -> Result<()> {
    for change_layout in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("lib.rs");
        fs::write(&path, "fn first() {}\n")?;
        let mut document = Document::open_with(&Disk, &path)?;
        let graph = document.select_graph(0)?;
        let changed = if change_layout {
            sidecar_path(&document.identity)
        } else {
            path.clone()
        };
        fs::create_dir_all(changed.parent().context("Missing parent")?)?;
        fs::write(&changed, "external edit")?;
        assert!(document.save_graph_with(&Disk, 0, &graph).is_err());
        assert_eq!(fs::read_to_string(changed)?, "external edit");
    }
    Ok(())
}

#[test]
fn revision_advances_on_every_write_path() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    fs::write(&path, "fn first() {}\n")?;
    let mut document = Document::open_with(&Disk, &path)?;
    let start = document.revision();
    assert_eq!(start.value(), 0);

    // save_source bumps the revision.
    document.save_source_with(&Disk, "fn first() { second(); }\nfn second() {}\n")?;
    assert!(document.revision() > start);
    let after_source = document.revision();

    // save_view (graph save) bumps it again.
    let graph = document.select_graph(0)?;
    document.save_graph_with(&Disk, 0, &graph)?;
    assert!(document.revision() > after_source);

    // A reopened document starts fresh at 0.
    let reopened = Document::open_with(&Disk, &path)?;
    assert_eq!(reopened.revision().value(), 0);
    Ok(())
}

#[test]
fn stale_revision_is_detected_against_current() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    fs::write(&path, "fn first() {}\n")?;
    let mut document = Document::open_with(&Disk, &path)?;
    let snapshot_revision = document.revision();
    document.save_source_with(&Disk, "fn first() { crate::second(); }\n")?;
    // The snapshot taken before the edit is now stale.
    assert!(snapshot_revision.is_stale_against(document.revision()));
    assert!(!document.revision().is_stale_against(snapshot_revision));
    Ok(())
}

#[test]
fn moving_nodes_preserves_exact_rust_source() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    let source = "fn first() { /* keep this */ println!(\"hello\"); }\r\n";
    fs::write(&path, source)?;
    let mut document = Document::open_with(&Disk, &path)?;
    let mut graph = document.select_graph(0)?;
    for node in graph.nodes.values_mut() {
        node.position = [500.0, 600.0];
    }
    let camera = ([21.0, -42.0], 0.75, Some(NodeId(0)));
    document.save_view_with(&Disk, 0, &graph, camera)?;
    assert_eq!(fs::read_to_string(&path)?, source);
    assert_eq!(
        Document::open_with(&Disk, &path)?.select_camera(0),
        Some(camera)
    );
    Ok(())
}

#[test]
fn connected_http_return_updates_only_its_signature_and_preserves_source_mapping() -> Result<()> {
    use crate::graph::{HttpAction, Kind};

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    let prefix = "// keep\npub async fn health() -> axum::response::Response { todo!() }\n";
    fs::write(&path, format!("{prefix}pub(crate) fn hello() {{}}\n"))?;
    let mut doc = Document::open_with(&Disk, &path)?;
    let graph = Graph::http_health()?;
    let response = *graph
        .nodes
        .iter()
        .find(|(_, n)| matches!(n.kind, Kind::HttpAction(HttpAction::Respond(_))))
        .context("missing fixture node")?
        .0;
    let mut disconnected = graph.clone();
    disconnected
        .links
        .retain(|l| l.to.node != response || l.to.slot != 0);
    assert_eq!(disconnected.http_return_type(), None);
    assert_eq!(doc.pending_http_output(1, &disconnected), None);
    let code = doc.preview(1, &graph)?;
    assert!(code.starts_with(&format!(
        "{prefix}pub(crate) fn hello() -> axum::response::Response {{"
    )));
    let position = code.rfind("IntoResponse::into_response").context("response conversion")?;
    assert_eq!(
        doc.source_spans(1, &graph)?.node_at(position),
        Some(response)
    );
    doc.save_graph_with(&Disk, 1, &graph)?;
    let doc = Document::open_with(&Disk, &path)?;
    assert_eq!(doc.source, code);
    assert_eq!(doc.select_graph(1)?, graph);
    assert_eq!(
        doc.source_spans(1, &graph)?.node_at(position),
        Some(response)
    );

    // Projects saved by earlier versions can already have the right body and layout.
    let old = code.replace("fn hello() -> axum::response::Response", "fn hello()");
    fs::write(&path, &old)?;
    let sidecar = sidecar_path(&path);
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&sidecar)?)?;
    saved["views"][0]["source"] = saved["views"][0]["source"]
        .as_str()
        .context("missing source")?
        .replace("fn hello() -> axum::response::Response", "fn hello()")
        .into();
    fs::write(sidecar, serde_json::to_vec(&saved)?)?;
    let mut doc = Document::open_with(&Disk, &path)?;
    let unchanged = doc.select_graph(1)?;
    assert_eq!(doc.preview(1, &unchanged)?, code);
    assert_eq!(
        doc.source_spans(1, &unchanged)?.node_at(position),
        Some(response)
    );
    doc.save_graph_with(&Disk, 1, &unchanged)?;
    assert_eq!(fs::read_to_string(path)?, code);
    Ok(())
}

#[test]
#[ignore = "compiles a generated HTTP function against Axum with Cargo"]
fn saved_ordinary_function_with_http_response_compiles() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let src = dir.path().join("src");
    fs::create_dir(&src)?;
    let path = src.join("lib.rs");
    fs::write(&path, "pub fn hello() {}\n")?;
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname='hello_http'\nversion='0.1.0'\nedition='2024'\n[dependencies]\naxum='0.8'\nserde_json='1'\n",
    )?;
    Document::open_with(&Disk, &path)?.save_graph_with(&Disk, 0, &Graph::http_health()?)?;
    let result = std::process::Command::new("cargo")
        .args(["check", "--quiet"])
        .current_dir(dir.path())
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

#[test]
fn rename_preserves_layout_and_unconnected_cards_in_a_saved_canvas() -> Result<()> {
    use crate::graph::{Kind, LocalBinding};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    fs::write(
        &path,
        "fn main() { let total = 1; println!(\"{}\", total); }",
    )?;
    let mut doc = Document::open_with(&Disk, &path)?;
    let mut graph = doc.select_graph(0)?;
    let extra = graph.add(Kind::Text, [425., 327.])?;
    graph.nodes.get_mut(&extra).context("extra")?.value = "total".into();
    let local = *graph
        .nodes
        .iter()
        .find(|(_, n)| n.local_binding.is_some())
        .context("missing fixture node")?
        .0;
    graph.nodes.get_mut(&local).context("local")?.position = [138., 432.];
    let camera = ([37., 56.], 0.8, Some(local));
    doc.save_view_with(&Disk, 0, &graph, camera)?;
    let updated = doc.source.replace("total", "quantity");
    let (sidecar, _, bytes) = doc
        .sidecar_edit_with(&Disk, &updated)?
        .context("Missing graph sidecar")?;
    fs::write(sidecar, bytes)?;
    fs::write(&path, updated)?;
    let doc = Document::open_with(&Disk, &path)?;
    let after = doc.select_graph(0)?;
    assert_eq!(doc.select_camera(0), Some(camera));
    assert_eq!(after.links, graph.links);
    assert_eq!(after.nodes[&extra], graph.nodes[&extra]);
    assert_eq!(after.nodes[&local].position, graph.nodes[&local].position);
    assert!(
        matches!(&after.nodes[&local].local_binding, Some(LocalBinding::Named { name, .. }) if name == "quantity")
    );
    Ok(())
}

#[test]
fn multiline_text_and_added_tuple_argument_compile_and_reopen() -> Result<()> {
    use crate::graph::{ArgumentEdit, Link, Pin};

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    fs::write(&path, "fn main() { println!(\"{:?}\", (1_i64, 2_i64)); }\n")?;
    let mut doc = Document::open_with(&Disk, &path)?;
    let mut graph = doc.select_graph(0)?;
    let tuple = *graph
        .nodes
        .iter()
        .find(|(_, node)| {
            node.syntax
                .as_ref()
                .is_some_and(|syntax| syntax.title == "Tuple")
        })
        .context("Tuple not imported")?
        .0;
    let shape = |graph: &Graph| graph.nodes[&tuple].syntax.as_ref().map_or(0, |s| s.inputs.len());
    assert_eq!(shape(&graph), 2);
    graph.edit_arguments(tuple, ArgumentEdit::Add)?;
    assert_eq!(shape(&graph), 3);

    let values = ["\nfirst\n\nquote \" and 🦀\n", ""];
    for value in values {
        let existing = graph.links.iter().find_map(|link| {
            (link.to.node == tuple && link.to.slot == 2).then_some(link.from.node)
        });
        let text = if let Some(id) = existing {
            id
        } else {
            let text = graph.add(Kind::Text, [480., 130.])?;
            graph.connect(Link {
                from: Pin {
                    node: text,
                    slot: 0,
                },
                to: Pin {
                    node: tuple,
                    slot: 2,
                },
            })?;
            text
        };
        graph.nodes.get_mut(&text).context("text node")?.value = value.to_owned();
        doc.save_graph_with(&Disk, 0, &graph)?;
        let reopened = Document::open_with(&Disk, &path)?;
        let after = reopened.select_graph(0)?;
        assert_eq!(after.nodes[&text].value, value);
        assert_eq!(shape(&after), 3);
        assert!(
            reopened.source.contains(&format!("{value:?}")),
            "{}",
            reopened.source
        );
        let build = std::process::Command::new("rustc")
            .args([
                "--edition=2024",
                "--crate-name=blueprint_text",
                "--emit=metadata",
            ])
            .arg(&path)
            .arg("--out-dir")
            .arg(dir.path())
            .output()?;
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
    }
    Ok(())
}
fn key(view: &serde_json::Value, name: &str) -> Result<u64> {
    view["ports"]["parameters"]
        .as_array()
        .context("parameters")?
        .iter()
        .find(|p| p["name"] == name)
        .and_then(|p| p["key"].as_u64())
        .context("missing parameter")
}

#[test]
fn ambiguous_v1_parameter_names_expose_original_wires_without_saving() -> Result<()> {
    let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("tests/fixtures/bp00/discount/src/main.rs");
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    fs::copy(&root, &path)?;
    let layout = sidecar_path(&path);
    fs::create_dir(dir.path().join(".rust-blueprint"))?;
    let mut old: serde_json::Value = serde_json::from_slice(&fs::read(sidecar_path(&root))?)?;
    assert_eq!(old["version"], 1);
    let view = old["views"]
        .as_array_mut()
        .context("views")?
        .iter_mut()
        .find(|v| v["name"] == "discount")
        .context("discount")?;
    let mut graph: Graph = serde_json::from_value(view["graph"].take())?;
    let entry = graph.nodes.get_mut(&NodeId(0)).context("entry")?;
    entry.entry_inputs[1].name = "amount".into();
    let wire = graph
        .links
        .iter()
        .find(|link| link.from.node == NodeId(0) && link.from.slot == 2)
        .context("old wire")?;
    let endpoint = format!("0.2 → {}.{}", wire.to.node.0, wire.to.slot);
    view["graph"] = serde_json::to_value(&graph)?;
    let bytes = serde_json::to_vec(&old)?;
    fs::write(&layout, &bytes)?;
    let mut doc = Document::open_with(&Disk, &path)?;
    assert!(doc.has_wiring_issue());
    let report = doc.wiring_report()?;
    assert!(report.contains("Ambiguous parameter amount"));
    assert!(report.contains("discount #1") && report.contains("0.2 output amount"));
    assert!(report.contains(&endpoint));
    let graph = doc.select_graph(0)?;
    assert!(doc.save_graph_with(&Disk, 0, &graph).is_err());
    assert_eq!(fs::read(layout)?, bytes);
    assert_eq!(fs::read(path)?, fs::read(root)?);
    Ok(())
}

#[test]
fn duplicate_saved_slot_preserves_original_bytes_and_disables_writes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lib.rs");
    let source = "fn difference(a: i64, b: i64) -> i64 { a - b }";
    fs::write(&path, source)?;
    let mut doc = Document::open_with(&Disk, &path)?;
    let graph = doc.select_graph(0)?;
    doc.save_view_with(&Disk, 0, &graph, ([0., 0.], 1., None))?;
    let layout = sidecar_path(&path);
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&layout)?)?;
    let parameters = &mut saved["views"][0]["ports"]["parameters"];
    parameters[1]["slot"] = parameters[0]["slot"].clone();
    let damaged = serde_json::to_vec(&saved)?;
    fs::write(&layout, &damaged)?;
    let mut reopened = Document::open_with(&Disk, &path)?;
    assert!(
        reopened
            .read_only_reason()
            .unwrap_or_default()
            .contains("Duplicate parameter slot")
    );
    let graph = reopened.select_graph(0)?;
    assert!(reopened.save_graph_with(&Disk, 0, &graph).is_err());
    assert_eq!(fs::read(&layout)?, damaged);
    assert_eq!(fs::read_to_string(path)?, source);
    Ok(())
}

#[test]
fn v1_import_and_external_parameter_reorder_preserve_consumers_layout_and_spans() -> Result<()> {
    let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("tests/fixtures/bp00/discount/src/main.rs");
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    let layout = sidecar_path(&path);
    fs::create_dir(dir.path().join(".rust-blueprint"))?;
    fs::copy(&root, &path)?;
    fs::copy(sidecar_path(&root), &layout)?;
    let original_bytes = fs::read(&layout)?;
    let mut doc = Document::open_with(&Disk, &path)?;
    let initial = doc.fixture_layout()?;
    let original = initial["views"]
        .as_array()
        .context("views")?
        .iter()
        .find(|v| v["name"] == "discount")
        .context("discount")?;
    let original_key = &original["function_key"];
    let amount_key = key(original, "amount")?;
    let percent_key = key(original, "percent")?;
    assert_ne!(amount_key, percent_key);
    assert_eq!(fs::read(&layout)?, original_bytes);
    let mut graph = doc.select_graph(0)?;
    let first = NodeId(0);
    graph.nodes.get_mut(&first).context("entry")?.position = [111., 222.];
    doc.save_view_with(&Disk, 0, &graph, ([1., 2.], 0.75, None))?;
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&layout)?)?;
    assert_eq!(saved["version"], 2);
    assert_ne!(
        saved["views"][0]["function_key"],
        saved["views"][1]["function_key"]
    );
    let edited = doc
        .source
        .replace("amount: i32, percent: i32", "percent: i32, amount: i32")
        .replace("amount * percent", "amount  *   percent");
    fs::write(&path, &edited)?;
    let mut reopened = Document::open_with(&Disk, &path)?;
    assert_eq!(reopened.read_only_reason(), None);
    let after = reopened.select_graph(0)?;
    assert_eq!(after.nodes[&first].position, [111., 222.]);
    assert_eq!(after.nodes[&first].entry_inputs[0].name, "percent");
    let mut checked = BTreeSet::new();
    for link in graph
        .links
        .iter()
        .filter(|l| l.from.node == first && l.from.slot > 0)
    {
        checked.insert(link.from.slot);
        assert!(after.links.iter().any(|new| new.from.node == first
            && new.from.slot == 3 - link.from.slot
            && new.to == link.to));
    }
    assert_eq!(checked, BTreeSet::from([1, 2]));
    let old_pos = doc.source.find("percent /").context("percent")?;
    let new_pos = edited.find("percent /").context("percent")?;
    let old_node = doc
        .source_spans(0, &graph)?
        .node_at(old_pos)
        .context("mapped node")?;
    assert_eq!(
        reopened.source_spans(0, &after)?.node_at(new_pos),
        Some(old_node)
    );
    reopened.save_graph_with(&Disk, 0, &after)?;
    let final_doc = Document::open_with(&Disk, &path)?;
    let stable = final_doc.fixture_layout()?;
    let view = stable["views"]
        .as_array()
        .context("views")?
        .iter()
        .find(|v| v["name"] == "discount")
        .context("discount")?;
    assert_eq!(&view["function_key"], original_key);
    assert_eq!(key(view, "amount")?, amount_key);
    assert_eq!(key(view, "percent")?, percent_key);
    assert_eq!(final_doc.source, edited);
    let status = std::process::Command::new("rustfmt")
        .args(["--edition", "2024"])
        .arg(&path)
        .status()?;
    assert!(status.success());
    let formatted = fs::read_to_string(&path)?;
    assert_ne!(formatted, edited);
    let mut formatted_doc = Document::open_with(&Disk, &path)?;
    let formatted_graph = formatted_doc.select_graph(0)?;
    assert_eq!(formatted_graph, after);
    formatted_doc.save_view_with(&Disk, 0, &formatted_graph, ([2., 3.], 1., None))?;
    assert_eq!(fs::read_to_string(&path)?, formatted);
    assert_eq!(final_doc.select_graph(0)?, after);
    Ok(())
}
