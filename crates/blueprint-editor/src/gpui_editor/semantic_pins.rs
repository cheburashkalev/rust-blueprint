use super::{Editor, pin_palette::Nominal};
use crate::graph::{InferredPins, Pin};
pub(super) use blueprint_application::semantic_pins::is_concrete;
use gpui::Context;
#[cfg(test)]
use {
    super::{Graph, NodeId, pin_palette},
    crate::{
        NodeSpans,
        graph::{Kind, LoopKind},
    },
    blueprint_application::semantic_pins::*,
    std::{collections::BTreeMap, path::PathBuf},
};

impl Editor {
    #[cfg(test)]
    pub(super) fn pin_analysis_busy(&self) -> bool {
        self.session.semantic_pins.busy()
    }
    pub(super) fn semantic_wire_hint(&self, pin: Pin) -> Option<&str> {
        self.session.semantic_wire_hint(pin)
    }
    pub(super) fn pin_nominal(&self, pin: Pin, output: bool) -> Nominal {
        self.session.pin_nominal(pin, output)
    }
    pub(super) fn entry_parameter_nominal(&self, name: &str) -> Nominal {
        self.session.entry_parameter_nominal(name)
    }
    pub(super) fn graph_pin_types(&self) -> InferredPins {
        self.session.graph_pin_types()
    }
    pub(super) fn refresh_pin_analysis(&mut self, cx: &mut Context<Self>) {
        let pending = self.session.semantic_pins.busy();
        self.session.refresh_pin_analysis();
        if !pending && self.session.semantic_pins.busy() {
            self.watch_jobs(cx);
        }
    }
    pub(super) fn poll_pin_analysis(&mut self) -> bool {
        let Some(update) = self.session.poll_pin_analysis() else {
            return false;
        };
        if update.types_changed {
            self.reload_actions();
        }
        if update.converted {
            self.record_change("Use Empty String node", Vec::new());
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context as _, Result};
    use std::{fs, time::Duration};

    // rust-analyzer versions differ in whether the default allocator is explicit
    // in rendered types. Keep the server's real spelling in the application.
    fn comparable(ty: &str) -> String {
        ty.replace(", Global>", ">").replace(",Global>", ">")
    }

    #[test]
    fn expression_ranges_keep_the_whole_expression_and_reject_other_bindings() -> Result<()> {
        let source = " // 🦀\n let v7 = { let input = 3_i64; input * 2 }; ";
        let start = source.find(" let v7").context("binding")?;
        let span = start..source.len();
        let range = expression_range(source, &span, NodeId(7)).context("expression")?;
        assert_eq!(&source[range], "{ let input = 3_i64; input * 2 }");
        assert!(expression_range(source, &span, NodeId(8)).is_none());
        Ok(())
    }

    #[test]
    fn rust_analyzer_finds_real_types_in_a_shared_snapshot() -> Result<()> {
        let source = concat!(
            "struct Record { value: Alias }\n",
            "type Alias = u16;\n",
            "mod custom { pub struct String; impl String { pub fn new() -> u16 { 2 } } }\n",
            "fn twice<T: Copy>(x: T) -> (T, T) { (x, x) }\n",
            "fn main() {\n",
            "    let _string = String::new();\n",
            "    let _vec = Vec::<i64>::new();\n",
            "    let _math = 3_i64 + 2_i64;\n",
            "    let b = Record { value: 7 };\n",
            "    let _inner = b.value;\n",
            "    let _custom = custom::String::new();\n",
            "    let _generic = twice(true);\n",
            "    let _unit = drop(0u8);\n",
            "    let _unknown = not_declared();\n",
            "    let _incomplete = Vec::new();\n",
            "}\n"
        );
        let dir = tempfile::tempdir()?;
        crate::project::write_project(source, dir.path(), &Default::default())?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        let mut analyzer =
            super::super::analyzer::Analyzer::new(blueprint_infrastructure::analyzer::connect, &blueprint_infrastructure::storage::Disk, blueprint_infrastructure::analyzer::std_source_path);
        let snapshot = analyzer.snapshot(&path, source, 1)?;
        let mut spans = NodeSpans::default();
        let mut targets = BTreeMap::new();
        let cases: [(&str, Option<&str>); 9] = [
            ("String::new()", Some("String")),
            ("Vec::<i64>::new()", Some("Vec<i64>")),
            ("3_i64 + 2_i64", Some("i64")),
            ("b.value", Some("u16")),
            ("custom::String::new()", Some("u16")),
            ("twice(true)", Some("(bool, bool)")),
            ("drop(0u8)", Some("()")),
            ("not_declared()", None),
            ("Vec::new()", Some("Vec<_>")),
        ];
        for (index, (expr, _)) in cases.into_iter().enumerate() {
            let start = source.find(expr).with_context(|| expr.to_owned())?;
            let id = NodeId(u32::try_from(index)?);
            spans.insert(start..start + expr.len(), id);
            targets.insert(id, Target::Expression(Pin { node: id, slot: 0 }));
        }
        let types = resolve(&snapshot, &path, source, &spans, &targets)?;
        for (index, (expr, expected)) in cases.into_iter().enumerate() {
            let pin = Pin {
                node: NodeId(u32::try_from(index)?),
                slot: 0,
            };
            assert_eq!(
                types.get(&pin).map(String::as_str).map(comparable),
                expected.map(str::to_string),
                "{expr}: {types:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn palette_proves_std_string_and_vec_but_not_their_namesakes() -> Result<()> {
        let source = r#"
mod custom {
    pub struct String;
    pub struct Vec<T>(pub T);
    fn custom_signature(text: String, vector: Vec<i64>) {}
}
fn standard_signature(text: String, vector: Vec<i64>) {}
fn main() {
    let standard = String::new();
    let fake = custom::String;
    let vector = Vec::<i64>::new();
    let alternative = custom::Vec(1_i64);
    let packed = vec![String::new()];
    let array = [String::new()];
    std::hint::black_box(standard);
    std::hint::black_box(fake);
    std::hint::black_box(vector);
    std::hint::black_box(alternative);
    std::hint::black_box(packed);
    std::hint::black_box(array);
}
"#;
        let dir = tempfile::tempdir()?;
        crate::project::write_project(source, dir.path(), &Default::default())?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        let mut analyzer =
            super::super::analyzer::Analyzer::new(blueprint_infrastructure::analyzer::connect, &blueprint_infrastructure::storage::Disk, blueprint_infrastructure::analyzer::std_source_path);
        let snapshot = analyzer.snapshot(&path, source, 1)?;
        let mut spans = NodeSpans::default();
        let mut targets = Targets::new();
        let cases = [
            ("standard", Some(pin_palette::STRING)),
            ("fake", None),
            ("vector", Some(pin_palette::INTEGER)),
            ("alternative", None),
            ("packed", Some(pin_palette::STRING)),
            ("array", Some(pin_palette::STRING)),
        ];
        for (i, (value, _)) in cases.iter().enumerate() {
            let start = source
                .find(&format!("black_box({value})"))
                .context("value")?
                + "black_box(".len();
            let id = NodeId(i.try_into()?);
            spans.insert(start..start + value.len(), id);
            targets.insert(id, Target::Expression(Pin { node: id, slot: 0 }));
        }
        let (types, identities) =
            resolve_with_nominals(&snapshot, &path, source, &spans, &targets, true)?;
        for (i, (name, expected)) in cases.into_iter().enumerate() {
            let pin = Pin {
                node: NodeId(i.try_into()?),
                slot: 0,
            };
            let raw = types
                .get(&pin)
                .with_context(|| format!("unresolved type of {name}"))?;
            let nominal = identities.get(&pin).copied().unwrap_or_default();
            assert_eq!(
                pin_palette::tone(raw, nominal).map(|tone| tone.rgb),
                expected,
                "{name}: {raw}, {nominal:?}"
            );
        }
        let functions = crate::project::reverse::Functions::parse(source)?;
        for (name, expected) in [("standard_signature", 2), ("custom::custom_signature", 0)] {
            let function = functions
                .items
                .iter()
                .find(|f| f.name == name)
                .context(name)?;
            let mut graph = Graph::empty();
            graph.set_entry_inputs(function.entry_inputs.clone());
            let locations = entry_nominal_locations(&graph, function, source);
            assert_eq!(locations.len(), 2, "{name}");
            let identities = resolve_nominal_locations(&snapshot, &path, source, &locations);
            assert_eq!(identities.len(), expected, "{name}: {identities:?}");
        }
        Ok(())
    }

    #[test]
    fn palette_resolves_typed_binding_and_assignment_even_with_value_unplugged() -> Result<()> {
        let source = r#"
mod custom {
    pub struct String;
    pub fn inner() {
        let mut frame: String = String;
        frame = String;
        std::hint::black_box(frame);
    }
}
fn main() {
    let mut frame: String = String::new();
    frame = String::from("next");
    let option: Option<i64> = None;
    std::hint::black_box((frame, option));
}
"#;
        let dir = tempfile::tempdir()?;
        crate::project::write_project(source, dir.path(), &Default::default())?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        let document = super::super::document::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
        let saved = std::fs::read_to_string(&path)?;
        let mut analyzer =
            super::super::analyzer::Analyzer::new(blueprint_infrastructure::analyzer::connect, &blueprint_infrastructure::storage::Disk, blueprint_infrastructure::analyzer::std_source_path);
        let snapshot = analyzer.snapshot(&path, &saved, 1)?;
        for (name, count) in [("main", 2), ("custom::inner", 0)] {
            let index = document
                .functions
                .items
                .iter()
                .position(|f| f.name == name)
                .context(name)?;
            let mut graph = document.select_graph(index)?;
            assert_eq!(
                nominal_inputs(&graph).len(),
                1,
                "imported declaration in {name}"
            );
            // A Set created through the visual variable picker retains its type
            // metadata in the saved graph; a source-imported Set doesn't yet.
            let set = graph
                .nodes
                .values_mut()
                .find(|n| n.kind == Kind::VariableSet)
                .context("Set assignment")?;
            set.syntax.as_mut().context("Set syntax")?.rust_type = Some("String".into());
            let sites = nominal_inputs(&graph);
            assert_eq!(sites.len(), 2, "{name}");
            for unplug in [false, true] {
                let sketch = if unplug {
                    graph
                        .links
                        .retain(|link| link.to.slot != 1 || !sites.contains_key(&link.to.node));
                    nominal_input_probe(&graph, &sites).context("analysis-only input defaults")?
                } else {
                    graph.clone()
                };
                let (text, spans) = document.live_snapshot(index, &sketch)?;
                let locations = input_nominal_locations(&text, &spans, &sites);
                assert_eq!(locations.len(), 2, "{name}, unplugged: {unplug}\n{text}");
                let facts = resolve_nominal_locations(&snapshot, &path, &text, &locations);
                assert_eq!(facts.len(), count, "{name}, unplugged: {unplug}: {facts:?}");
                for &node in sites.keys() {
                    let expected = graph.nodes[&node]
                        .pin_declared_type(1, false)
                        .context("value type")?;
                    let actual = facts
                        .get(&Pin { node, slot: 1 })
                        .copied()
                        .unwrap_or_default();
                    assert_eq!(
                        pin_palette::tone(expected, actual).map(|tone| tone.rgb),
                        (count > 0).then_some(pin_palette::STRING)
                    );
                }
            }
        }
        assert_eq!(std::fs::read_to_string(&path)?, saved);
        Ok(())
    }

    #[test]
    fn source_import_and_manual_expression_share_semantic_pin_types() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let text = "fn main() { let value = String::new(); std::hint::black_box(value); }";
        crate::project::write_project(text, dir.path(), &Default::default())?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        let doc = super::super::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
        let graph = doc.select_graph(0)?;
        let node = graph
            .nodes
            .iter()
            .find(|(_, node)| {
                node.kind == Kind::RustFunctionResult
                    && node.syntax.as_ref().is_some_and(|s| {
                        s.fragments
                            .iter()
                            .any(|fragment| fragment.contains("String::new"))
                    })
            })
            .map(|(&id, _)| id)
            .context("imported String::new()")?;
        let (source, spans) = doc.live_snapshot(0, &graph)?;
        let targets = candidates(&graph);
        assert!(targets.contains_key(&node));
        let mut analyzer =
            super::super::analyzer::Analyzer::new(blueprint_infrastructure::analyzer::connect, &blueprint_infrastructure::storage::Disk, blueprint_infrastructure::analyzer::std_source_path);
        let snapshot = analyzer.snapshot(&path, &source, 1)?;
        let types = resolve(&snapshot, &path, &source, &spans, &targets)?;
        let pin = Pin { node, slot: 0 };
        assert_eq!(types.get(&pin).map(String::as_str), Some("String"));
        assert_eq!(
            graph.inferred_pins_with(&types)?.label(pin, true),
            Some("String")
        );
        Ok(())
    }

    #[test]
    fn match_payloads_are_inferred_in_their_own_imported_arms() -> Result<()> {
        let text = r#"
type Result<T> = std::result::Result<u8, T>;
type Maybe<T> = std::option::Option<T>;
fn demo<T>(outer: Result<T>, inner: Result<bool>, optional: &Maybe<u32>) {
    match outer {
        Ok(value) => {
            match inner {
                Err(error) => {},
                Ok(value) => {},
            }
        },
        Err(error) => {},
    }
    match optional {
        None => {},
        Some(value) => {},
    }
    match missing() {
        Ok(value) => {},
        Err(error) => {},
    }
}
"#;
        let dir = tempfile::tempdir()?;
        crate::project::write_project(text, dir.path(), &Default::default())?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        let doc = super::super::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
        let function = doc
            .functions
            .items
            .iter()
            .position(|f| f.name == "demo")
            .context("demo")?;
        let graph = doc.select_graph(function)?;
        let (source, spans) = doc.live_snapshot(function, &graph)?;
        let targets = candidates(&graph);
        let mut analyzer =
            super::super::analyzer::Analyzer::new(blueprint_infrastructure::analyzer::connect, &blueprint_infrastructure::storage::Disk, blueprint_infrastructure::analyzer::std_source_path);
        let snapshot = analyzer.snapshot(&path, &source, 1)?;
        let types = resolve(&snapshot, &path, &source, &spans, &targets)?;
        let mut older = NodeSpans::default();
        for (range, id) in spans.entries() {
            if !matches!(targets.get(&id), Some(Target::Match { .. })) {
                older.insert(range.clone(), id);
            }
        }
        let old_types = resolve(&snapshot, &path, &source, &older, &targets)?;
        let outputs: Vec<_> = targets
            .values()
            .filter_map(|t| {
                let Target::Match { payloads, .. } = t else {
                    return None;
                };
                Some(
                    payloads
                        .iter()
                        .map(|p| {
                            let ty = types.get(&p.pin).map(String::as_str);
                            assert_eq!(
                                ty,
                                old_types.get(&p.pin).map(String::as_str),
                                "old match spans"
                            );
                            ty
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        assert_eq!(
            outputs,
            vec![
                vec![Some("u8"), Some("T")],
                vec![Some("bool"), Some("u8")],
                vec![Some("&u32")],
                vec![None, None],
            ]
        );
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses native GPUI, rust-analyzer, and cached crossterm in a scratch project"]
    fn native_match_result_shows_crossterm_payloads_and_updates_connected_print() -> Result<()> {
        use crate::graph::{Link, NODE_TEMPLATES, Node, RustAction};
        use gpui::{AnyWindowHandle, AppContext, WindowOptions};
        let dir = tempfile::tempdir()?;
        let mut setup = crate::dependencies::CargoSetup::default();
        setup.dependencies.insert(
            "crossterm".into(),
            crate::dependencies::Dependency {
                version: "=0.29.0".into(),
                features: vec!["events".into()],
                default_features: true,
            },
        )?;
        crate::project::write_project(
            r#"
fn main() {}
fn scripted_read() -> std::io::Result<crossterm::event::Event> {
    Err(std::io::Error::other("controlled IO failure"))
}
type Result<T> = std::result::Result<crossterm::event::Event, T>;
fn custom_read() -> Result<u16> { Err(42) }
"#,
            dir.path(),
            &setup,
        )?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        super::super::run_window_test(
            |cx| {
                cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |w, cx| cx.new(|cx| Editor::new(w, cx)),
                )
            },
            move |cx, handle| {
                handle.update(cx, |e, _, cx| -> Result<()> {
                    e.install_document(super::super::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?, Some(0))?;
                    let mut read = Node::new(Kind::RustExpr);
                    read.value = "crossterm::event::read()".into();
                    let read = e.session.fixture_graph_mut().place(read, [50., 50.])?;
                    let template = NODE_TEMPLATES
                        .as_ref()
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                        .iter()
                        .find(|t| t.label == "Match Result")
                        .context("Match Result")?;
                    let mut node = template.node.clone();
                    node.value.clear(); // no unwired fallback in this fixture
                    let match_ = e.session.fixture_graph_mut().place(node, [360., 80.])?;
                    let (scrutinee, value, error) = (
                        Pin {
                            node: match_,
                            slot: 1,
                        },
                        Pin {
                            node: match_,
                            slot: 3,
                        },
                        Pin {
                            node: match_,
                            slot: 4,
                        },
                    );
                    let source = Link {
                        from: Pin {
                            node: read,
                            slot: 0,
                        },
                        to: scrutinee,
                    };
                    e.session.fixture_graph_mut().connect(Link {
                        from: Pin {
                            node: NodeId(0),
                            slot: 0,
                        },
                        to: Pin {
                            node: match_,
                            slot: 0,
                        },
                    })?;
                    e.session.fixture_graph_mut().connect(source)?;
                    e.record_change("Add library Result match", Vec::new());
                    let rendered = e.session.live_source()?;
                    assert!(rendered.contains("Err(_)"), "No Err body yet: {rendered}");
                    let complete = |e: &mut Editor, cx: &mut Context<Editor>| -> Result<()> {
                        e.refresh_pin_analysis(cx);
                        let limit = std::time::Instant::now() + Duration::from_secs(85);
                        while e.session.semantic_pins.busy() {
                            e.poll_pin_analysis();
                            anyhow::ensure!(std::time::Instant::now() < limit, "Analyzer timeout");
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        Ok(())
                    };
                    let display = |e: &Editor, pin, out| -> Result<String> {
                        Ok(
                            super::super::pin_display::PinViews::new(e, &e.graph_pin_types())
                                .get(pin, out)
                                .context("visible pin")?
                                .type_text()
                                .into(),
                        )
                    };
                    complete(e, cx)?;
                    assert!(display(e, scrutinee, false)?.contains("Event"));
                    assert_eq!(display(e, value, true)?, "Event");
                    let io_name = display(e, error, true)?;
                    assert!(
                        matches!(io_name.as_str(), "Error" | "std::io::Error"),
                        "{io_name}"
                    );
                    assert_eq!(
                        e.session.live_source()?,
                        rendered,
                        "analysis cannot rewrite generated Rust"
                    );

                    let print = e
                        .session.fixture_graph_mut()
                        .place(Node::new(Kind::Print), [680., 110.])?;
                    let print_exec = Pin {
                        node: print,
                        slot: 0,
                    };
                    let print_value = Pin {
                        node: print,
                        slot: 1,
                    };
                    let err_flow = Link {
                        from: Pin {
                            node: match_,
                            slot: 2,
                        },
                        to: print_exec,
                    };
                    let mut key_check = Node::new(Kind::RustExpr);
                    key_check.value = "input.is_key_press()".into();
                    let key_check = e.session.fixture_graph_mut().place(key_check, [650., 0.])?;
                    let evaluate = e.session.fixture_graph_mut().place(
                        Node::new(Kind::RustAction(RustAction::Evaluate(true))),
                        [850., 0.],
                    )?;
                    e.session.fixture_graph_mut().connect(Link {
                        from: value,
                        to: Pin {
                            node: key_check,
                            slot: 0,
                        },
                    })?;
                    e.session.fixture_graph_mut().connect(Link {
                        from: Pin {
                            node: key_check,
                            slot: 0,
                        },
                        to: Pin {
                            node: evaluate,
                            slot: 1,
                        },
                    })?;
                    e.session.fixture_graph_mut().connect(Link {
                        from: Pin {
                            node: match_,
                            slot: 1,
                        },
                        to: Pin {
                            node: evaluate,
                            slot: 0,
                        },
                    })?;
                    e.session.fixture_graph_mut().connect(err_flow)?;
                    e.session.fixture_graph_mut().connect(Link {
                        from: error,
                        to: print_value,
                    })?;
                    e.session.fixture_graph_mut()
                        .nodes
                        .get_mut(&read)
                        .context("event read")?
                        .value = "scripted_read()".into();
                    e.record_change("Print error in its own arm", Vec::new());
                    complete(e, cx)?;
                    assert_eq!(display(e, error, true)?, io_name);
                    assert_eq!(display(e, print_value, false)?, io_name);
                    let code = e.session.live_source()?;
                    assert!(code.contains("Err(error)"), "{code}");
                    let mut wrong_arm = e.session.graph().clone();
                    wrong_arm.links.retain(|l| *l != err_flow);
                    wrong_arm.connect(Link {
                        from: Pin {
                            node: match_,
                            slot: 1,
                        },
                        to: print_exec,
                    })?;
                    let bad = e
                        .session
                        .document
                        .as_ref()
                        .context("document")?
                        .preview(0, &wrong_arm)
                        .err()
                        .context("error payload must not compile in Ok")?;
                    assert!(format!("{bad:#}").contains("only available inside its own arm"));

                    e.session.fixture_graph_mut()
                        .nodes
                        .get_mut(&read)
                        .context("event read")?
                        .value = "custom_read()".into();
                    e.record_change("Use a different Result alias", Vec::new());
                    assert_eq!(display(e, error, true)?, "?");
                    complete(e, cx)?;
                    assert_eq!(display(e, value, true)?, "Event");
                    assert_eq!(display(e, error, true)?, "u16");
                    assert_eq!(display(e, print_value, false)?, "u16");
                    e.session.fixture_graph_mut().links.retain(|l| *l != source);
                    e.record_change("Disconnect scrutinee", Vec::new());
                    complete(e, cx)?;
                    assert_eq!(display(e, error, true)?, "?");
                    assert_eq!(display(e, print_value, false)?, "?");
                    e.history(false);
                    complete(e, cx)?;
                    assert_eq!(display(e, error, true)?, "u16");
                    e.history(false);
                    complete(e, cx)?;
                    assert_eq!(display(e, error, true)?, io_name);

                    // Run the scratch source via Cargo without invoking the
                    // real blocking terminal read. This proves the std alias
                    // has a real std::io::Error flowing into Print.
                    fs::write(&path, code)?;
                    let output = std::process::Command::new("cargo")
                        .args(["run", "--offline", "--quiet"])
                        .current_dir(dir.path())
                        .env("CARGO_TARGET_DIR", dir.path().join("target"))
                        .output()?;
                    assert!(
                        output.status.success(),
                        "{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    assert_eq!(
                        String::from_utf8(output.stdout)?.trim(),
                        "controlled IO failure"
                    );
                    Ok(())
                })??;
                let window: AnyWindowHandle = handle.into();
                window.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
                Ok(())
            },
        )
    }

    #[test]
    fn for_item_types_follow_rust_iteration_in_imported_loops() -> Result<()> {
        let text = r#"
struct Bag<A, B>(A, B);
impl<A, B> IntoIterator for Bag<A, B> {
    type Item = B;
    type IntoIter = std::iter::Once<B>;
    fn into_iter(self) -> Self::IntoIter { std::iter::once(self.1) }
}
fn demo<T>(generic: impl IntoIterator<Item = T>) {
    let mut items = vec![7_i64, 10];
    for shared in &items {}
    'named: for unique in &mut items {}
    for owned in items {}
    for arr in &[1_u8, 2] {}
    for range in 0_u16..12 {}
    for adapter in [1_i64].iter().enumerate() {}
    for custom in Bag(false, 3_u32) {}
    for generic_item in generic {}
    for unresolved in no_such_function() {}
    for same in [true] { for same in &["nested"] {} }
}
"#;
        let dir = tempfile::tempdir()?;
        crate::project::write_project(text, dir.path(), &Default::default())?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        let doc = super::super::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
        let function = doc
            .functions
            .items
            .iter()
            .position(|f| f.name == "demo")
            .context("demo")?;
        let graph = doc.select_graph(function)?;
        let (source, spans) = doc.live_snapshot(function, &graph)?;
        let targets = candidates(&graph);
        let mut analyzer =
            super::super::analyzer::Analyzer::new(blueprint_infrastructure::analyzer::connect, &blueprint_infrastructure::storage::Disk, blueprint_infrastructure::analyzer::std_source_path);
        let snapshot = analyzer.snapshot(&path, &source, 1)?;
        let types = resolve(&snapshot, &path, &source, &spans, &targets)?;
        // Old sidecars from source import mapped the iterable but not the For itself.
        let mut old_spans = NodeSpans::default();
        for (range, id) in spans.entries() {
            if !matches!(targets.get(&id), Some(Target::ForItem { .. })) {
                old_spans.insert(range.clone(), id);
            }
        }
        let from_old_spans = resolve(&snapshot, &path, &source, &old_spans, &targets)?;
        let expected = BTreeMap::from([
            ("shared", Some("&i64")),
            ("unique", Some("&mut i64")),
            ("owned", Some("i64")),
            ("arr", Some("&u8")),
            ("range", Some("u16")),
            ("adapter", Some("(usize, &i64)")),
            ("custom", Some("u32")),
            ("generic_item", Some("T")),
            ("unresolved", None),
        ]);
        let mut same = Vec::new();
        let mut checked = 0;
        for target in targets.values() {
            let Target::ForItem { pin, binding, .. } = target else {
                continue;
            };
            let ty = types.get(pin).map(String::as_str);
            assert_eq!(ty, from_old_spans.get(pin).map(String::as_str), "{binding}");
            if binding == "same" {
                same.push(ty);
            } else {
                assert_eq!(ty, expected[binding.as_str()], "{binding}: {types:?}");
                checked += 1;
            }
        }
        assert_eq!(checked, expected.len());
        assert_eq!(same, [Some("bool"), Some("&&str")]);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses native GPUI and rust-analyzer against a scratch Cargo project"]
    fn native_for_item_tracks_live_iterable_and_remains_scoped_to_body() -> Result<()> {
        use crate::graph::{Link, Node};
        use gpui::{AnyWindowHandle, AppContext, WindowOptions};
        let dir = tempfile::tempdir()?;
        crate::project::write_project(
            "fn main() {}\nfn detached(items: &Vec<i64>) {}\n",
            dir.path(),
            &Default::default(),
        )?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        super::super::run_window_test(
            |cx| {
                cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |w, cx| cx.new(|cx| Editor::new(w, cx)),
                )
            },
            move |cx, handle| {
                handle.update(cx, |e, _, cx| -> Result<()> {
                    e.install_document(super::super::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?, Some(0))?;
                    let mut raw = Node::new(Kind::RustExpr);
                    raw.value = "&vec![3_i64, 4_i64]".into();
                    let value = e.session.fixture_graph_mut().place(raw, [95., 60.])?;
                    let loop_ = e
                        .session.fixture_graph_mut()
                        .place(Node::new(Kind::Loop(LoopKind::For, false)), [350., 90.])?;
                    let (exec, iterable, body, then, item) = (
                        Pin {
                            node: loop_,
                            slot: 0,
                        },
                        Pin {
                            node: loop_,
                            slot: 1,
                        },
                        Pin {
                            node: loop_,
                            slot: 0,
                        },
                        Pin {
                            node: loop_,
                            slot: 1,
                        },
                        Pin {
                            node: loop_,
                            slot: 2,
                        },
                    );
                    let wire = Link {
                        from: Pin {
                            node: value,
                            slot: 0,
                        },
                        to: iterable,
                    };
                    e.session.fixture_graph_mut().connect(Link {
                        from: Pin {
                            node: NodeId(0),
                            slot: 0,
                        },
                        to: exec,
                    })?;
                    e.session.fixture_graph_mut().connect(wire)?;
                    e.record_change("Add borrowed For", Vec::new());
                    let complete = |e: &mut Editor, cx: &mut Context<Editor>| -> Result<()> {
                        e.refresh_pin_analysis(cx);
                        let limit = std::time::Instant::now() + Duration::from_secs(65);
                        while e.session.semantic_pins.busy() {
                            e.poll_pin_analysis();
                            anyhow::ensure!(std::time::Instant::now() < limit, "Analyzer timeout");
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        Ok(())
                    };
                    let display = |e: &Editor, p, out| -> Result<String> {
                        Ok(
                            super::super::pin_display::PinViews::new(e, &e.graph_pin_types())
                                .get(p, out)
                                .context("visible pin")?
                                .type_text()
                                .into(),
                        )
                    };
                    assert_eq!(display(e, item, true)?, "?");
                    complete(e, cx)?;
                    assert_eq!(comparable(&display(e, iterable, false)?), "&Vec<i64>");
                    assert_eq!(
                        display(e, item, true)?,
                        "&i64",
                        "Item needs no outgoing wire"
                    );
                    assert_eq!(e.semantic_wire_hint(item), Some("&i64"));
                    for (flow, output) in [(exec, false), (body, true), (then, true)] {
                        assert_eq!(display(e, flow, output)?, "Flow");
                    }
                    let print = e.session.fixture_graph_mut().place(Node::new(Kind::Print), [650., 90.])?;
                    let print_value = Pin {
                        node: print,
                        slot: 1,
                    };
                    e.session.fixture_graph_mut().connect(Link {
                        from: body,
                        to: Pin {
                            node: print,
                            slot: 0,
                        },
                    })?;
                    let printed = Link {
                        from: item,
                        to: print_value,
                    };
                    assert!(e.session.graph().plan_wire(printed, None, None)?.unknown);
                    assert!(
                        !e.session.graph()
                            .plan_wire(printed, e.semantic_wire_hint(item), None)?
                            .unknown
                    );
                    e.session.fixture_graph_mut().connect(printed)?;
                    e.record_change("Print Item from Body", Vec::new());
                    complete(e, cx)?;
                    assert_eq!(display(e, print_value, false)?, "&i64");
                    let code = e.session.live_source()?;
                    assert!(code.contains("for item in &vec![3_i64, 4_i64]"), "{code}");
                    let generated = path.with_file_name("generated.rs");
                    fs::write(&generated, code)?;
                    let exe = dir.path().join("scratch.exe");
                    let output = std::process::Command::new("rustc")
                        .arg("--edition=2024")
                        .arg(&generated)
                        .arg("-o")
                        .arg(&exe)
                        .output()?;
                    assert!(
                        output.status.success(),
                        "{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    let run = std::process::Command::new(exe).output()?;
                    assert!(run.status.success());
                    assert_eq!(
                        String::from_utf8(run.stdout)?.lines().collect::<Vec<_>>(),
                        ["3", "4"]
                    );

                    let mut outside = e.session.graph().clone();
                    outside.links.retain(|link| link.from != body);
                    outside.connect(Link {
                        from: then,
                        to: Pin {
                            node: print,
                            slot: 0,
                        },
                    })?;
                    let bad = e
                        .session
                        .document
                        .as_ref()
                        .context("document")?
                        .preview(0, &outside)
                        .err()
                        .context("Item must not compile outside its own Body")?;
                    assert!(
                        format!("{bad:#}").contains("For Item is only available inside its Body")
                    );

                    for (code, expected) in
                        [("vec![7_i64]", "i64"), ("&mut vec![8_i64]", "&mut i64")]
                    {
                        e.session.fixture_graph_mut()
                            .nodes
                            .get_mut(&value)
                            .context("Rust expression")?
                            .value = code.into();
                        e.record_change("Edit iterable", Vec::new());
                        assert_eq!(display(e, item, true)?, "?");
                        complete(e, cx)?;
                        assert_eq!(display(e, item, true)?, expected);
                        assert_eq!(display(e, print_value, false)?, expected);
                    }
                    e.session.fixture_graph_mut().links.retain(|link| *link != wire);
                    e.record_change("Disconnect iterable", Vec::new());
                    assert_eq!(display(e, item, true)?, "?");
                    complete(e, cx)?;
                    assert_eq!(display(e, item, true)?, "?");
                    assert_eq!(display(e, print_value, false)?, "?");
                    e.history(false);
                    complete(e, cx)?;
                    assert_eq!(display(e, item, true)?, "&mut i64");

                    // Without Exec, an arbitrary DAG has no trustworthy
                    // local scope to analyze; do not keep the attached type.
                    e.session.fixture_graph_mut().links.retain(|link| link.to != exec);
                    e.record_change("Detach arbitrary For", Vec::new());
                    complete(e, cx)?;
                    assert_eq!(display(e, item, true)?, "?");

                    // A direct function parameter does have an exact lexical
                    // binding we can safely probe without connecting Exec.
                    let doc = super::super::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
                    let function = doc
                        .functions
                        .items
                        .iter()
                        .position(|f| f.name == "detached")
                        .context("detached function")?;
                    e.install_document(doc, Some(function))?;
                    let loop_ = e
                        .session.fixture_graph_mut()
                        .place(Node::new(Kind::Loop(LoopKind::For, false)), [350., 90.])?;
                    let iterable = Pin {
                        node: loop_,
                        slot: 1,
                    };
                    let item = Pin {
                        node: loop_,
                        slot: 2,
                    };
                    e.session.fixture_graph_mut().connect(Link {
                        from: Pin {
                            node: NodeId(0),
                            slot: 1,
                        },
                        to: iterable,
                    })?;
                    e.record_change("Add detached For over a parameter", Vec::new());
                    complete(e, cx)?;
                    assert_eq!(comparable(&display(e, iterable, false)?), "&Vec<i64>");
                    assert_eq!(display(e, item, true)?, "&i64");
                    assert!(
                        !e.session.live_source()?.contains("for item"),
                        "probe cannot change source"
                    );
                    Ok(())
                })??;
                let window: AnyWindowHandle = handle.into();
                window.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
                Ok(())
            },
        )
    }

    #[test]
    fn raw_literal_and_unit_resolve_without_analyzer_and_numeric_literals_can_stay_open()
    -> Result<()> {
        let mut node = crate::graph::Node::new(Kind::RustExpr);
        for (value, ty) in [
            ("7_i64", Some("i64")),
            ("true", Some("bool")),
            ("()", Some("()")),
            ("7", None),
            ("String::new()", None),
            ("unknown(", None),
        ] {
            node.value = value.into();
            assert_eq!(node.pin_declared_type(0, true), ty, "{value}");
        }
        Ok(())
    }

    #[test]
    fn semantic_fact_propagates_through_generic_wires_without_editing_the_graph() -> Result<()> {
        use crate::graph::{Link, Node};
        let mut graph = Graph::empty();
        let mut raw = Node::new(Kind::RustExpr);
        raw.value = "external()".into();
        let from = Pin {
            node: graph.place(raw, [0., 0.])?,
            slot: 0,
        };
        let select = graph.place(Node::new(Kind::Select), [50., 0.])?;
        let branch = Pin {
            node: select,
            slot: 1,
        };
        let output = Pin {
            node: select,
            slot: 0,
        };
        graph.connect(Link { from, to: branch })?;
        let before = serde_json::to_vec(&graph)?;
        let typed = graph.inferred_pins_with(&BTreeMap::from([(from, "String".to_owned())]))?;
        assert_eq!(typed.label(output, true), Some("String"));
        assert_eq!(typed.label(branch, false), Some("String"));
        assert_eq!(graph.inferred_pins()?.label(output, true), None);
        assert_eq!(before, serde_json::to_vec(&graph)?);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "uses native GPUI and rust-analyzer against a scratch Cargo project"]
    fn native_rust_expression_types_follow_edit_disconnect_and_undo() -> Result<()> {
        use crate::graph::{Link, Node, RustAction};
        use gpui::{AnyWindowHandle, AppContext, WindowOptions};
        let dir = tempfile::tempdir()?;
        crate::project::write_project("fn main() {}\n", dir.path(), &Default::default())?;
        let path = dir.path().join("src/main.rs").canonicalize()?;
        super::super::run_window_test(
            |cx| {
                cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |w, cx| cx.new(|cx| Editor::new(w, cx)),
                )
            },
            move |cx, handle| {
                handle.update(cx, |e, _, cx| -> Result<()> {
                    e.install_document(super::super::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?, Some(0))?;
                    let start = e
                        .session.graph()
                        .nodes
                        .iter()
                        .find(|(_, n)| n.kind == Kind::Start)
                        .map(|(&id, _)| id)
                        .context("Start")?;
                    let mut expression = Node::new(Kind::RustExpr);
                    expression.value = "String::new()".into();
                    let node = e.session.fixture_graph_mut().place(expression, [95., 60.])?;
                    let evaluate = e.session.fixture_graph_mut().place(
                        Node::new(Kind::RustAction(RustAction::Evaluate(true))),
                        [350., 90.],
                    )?;
                    let from = Pin { node, slot: 0 };
                    let target = Pin {
                        node: evaluate,
                        slot: 1,
                    };
                    let wire = Link { from, to: target };
                    e.session.fixture_graph_mut().connect(Link {
                        from: Pin {
                            node: start,
                            slot: 0,
                        },
                        to: Pin {
                            node: evaluate,
                            slot: 0,
                        },
                    })?;
                    e.session.fixture_graph_mut().connect(wire)?;
                    e.record_change("Add opaque expression", Vec::new());
                    let complete = |e: &mut Editor, cx: &mut Context<Editor>| -> Result<()> {
                        e.refresh_pin_analysis(cx);
                        assert!(
                            e.session
                                .semantic_pins
                                .wait_for_request(Duration::from_secs(65))?
                        );
                        Ok(())
                    };
                    let display = |e: &Editor, p, out| -> Result<String> {
                        Ok(
                            super::super::pin_display::PinViews::new(e, &e.graph_pin_types())
                                .get(p, out)
                                .context("visible pin")?
                                .type_text()
                                .into(),
                        )
                    };
                    complete(e, cx)?;
                    assert_eq!(display(e, from, true)?, "String");
                    assert_eq!(display(e, target, false)?, "String");
                    let code = e.session.live_source()?;
                    assert!(code.contains("String::new()"));
                    let generated = path.with_file_name("generated.rs");
                    fs::write(&generated, code)?;
                    let exe = dir.path().join("scratch.exe");
                    let output = std::process::Command::new("rustc")
                        .arg("--edition=2024")
                        .arg(&generated)
                        .arg("-o")
                        .arg(&exe)
                        .output()?;
                    assert!(
                        output.status.success(),
                        "{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    assert!(std::process::Command::new(exe).output()?.status.success());

                    e.session.fixture_graph_mut()
                        .nodes
                        .get_mut(&node)
                        .context("Rust expression")?
                        .value = "Vec::<i64>::new()".into();
                    e.record_change("Edit Rust expression", Vec::new());
                    assert_eq!(display(e, from, true)?, "?");
                    complete(e, cx)?;
                    assert_eq!(comparable(&display(e, from, true)?), "Vec<i64>");
                    assert_eq!(comparable(&display(e, target, false)?), "Vec<i64>");
                    e.session.fixture_graph_mut().links.retain(|l| *l != wire);
                    e.record_change("Disconnect wire", Vec::new());
                    assert_eq!(display(e, from, true)?, "?");
                    assert_eq!(display(e, target, false)?, "?");
                    complete(e, cx)?;
                    assert_eq!(comparable(&display(e, from, true)?), "Vec<i64>");
                    assert_eq!(display(e, target, false)?, "?");
                    e.history(false);
                    complete(e, cx)?;
                    assert_eq!(comparable(&display(e, from, true)?), "Vec<i64>");
                    assert_eq!(comparable(&display(e, target, false)?), "Vec<i64>");
                    Ok(())
                })??;
                let window: AnyWindowHandle = handle.into();
                window.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
                Ok(())
            },
        )
    }
}

#[cfg(test)]
#[path = "semantic_pin_context_tests.rs"]
mod context_tests;
