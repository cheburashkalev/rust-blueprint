//! Reference cards rendered by the normal editor. This is a visual fixture,
//! not a runnable program. One deliberately incomplete call tests diagnostics.
use super::*;
use crate::graph::{EntryInput, Graph, HttpMethod, Operator, RustAction};
use crate::rust_nodes::{Parameter, RustFunction};
use anyhow::{Context as _, Result};

fn sheet() -> Result<Graph> {
    let mut g = Graph::empty();
    let start = NodeId(0);
    g.nodes.get_mut(&start).context("entry")?.position = [0., 0.];
    let ty = "&mut Vec<crate::отчёты::ПодробнаяСтрокаЗаказа>";
    g.set_entry_inputs(vec![EntryInput {
        name: "orders".into(),
        rust_type: ty.into(),
    }]);
    let call = g.place(
        Node::call(RustFunction {
            path: "crate::reports::validate_orders".into(),
            parameters: vec![Parameter {
                name: "orders".into(),
                rust_type: ty.into(),
                value: String::new(),
            }],
            returns: "bool".into(),
            method: false,
            docs: Default::default(),
        }),
        [272., 0.],
    )?;
    let branch = g.add(Kind::Branch, [544., 0.])?;
    let ret = g.add(
        Kind::RustAction(RustAction::FunctionReturn {
            implicit_tail: false,
        }),
        [816., 0.],
    )?;
    let read = g.place(Node::field_get("quantity", "i64"), [0., 184.])?;
    let multiply = g.add(Kind::Operator(Operator::Multiply), [272., 184.])?;
    let write = g.place(Node::field_set("total", "i64"), [544., 184.])?;
    g.add(Kind::Print, [816., 184.])?;
    let event = g.add(Kind::HttpRoute(HttpMethod::Post), [0., 394.])?;
    g.nodes.get_mut(&event).context("route")?.value = "/orders".into();
    let number = g.add(Kind::Integer, [272., 394.])?;
    g.nodes.get_mut(&number).context("integer")?.value = "42".into();
    g.add(Kind::Add, [544., 394.])?;
    g.place(
        Node::field_get("длинное_название_поля_заказа", "crate::данные::Заказ"),
        [816., 394.],
    )?;
    for (a, x, b, y) in [
        (start, 0, call, 0),
        (start, 1, call, 1),
        (call, 0, branch, 0),
        (call, 1, branch, 1),
        (branch, 0, ret, 0),
        (read, 0, multiply, 0),
        (multiply, 0, write, 2),
    ] {
        g.links.push(Link {
            from: Pin { node: a, slot: x },
            to: Pin { node: b, slot: y },
        });
    }
    Ok(g)
}

#[test]
fn rewiring_every_integer_preserves_its_type_and_the_shared_teal_wires() -> Result<()> {
    use crate::gpui_editor::{pin_display::PinView, pin_palette};
    use blueprint_application::pin_types::INTEGER_PRIMITIVES;
    let mut graph = Graph::empty();
    graph.set_entry_inputs(INTEGER_PRIMITIVES.into_iter().map(|ty| EntryInput {
        name: format!("v_{ty}"), rust_type: ty.into(),
    }).collect());
    let select = graph.add(Kind::Select, [240., 0.])?;
    let print = graph.add(Kind::Print, [480., 0.])?;
    let from = Pin { node: select, slot: 0 };
    graph.connect(Link { from, to: Pin { node: print, slot: 1 } })?;
    for (i, ty) in INTEGER_PRIMITIVES.into_iter().enumerate() {
        let slot = i + 1;
        graph.connect(Link {
            from: Pin { node: NodeId(0), slot },
            to: Pin { node: select, slot: 1 },
        })?;
        let labels = graph.inferred_pins()?;
        let view = PinView::new(&graph.nodes[&select], 0, true, labels.label(from, true)).context("Select output")?;
        assert_eq!(view.data_type(), Some(ty));
        let tone = view.tone.context("resolved pin tint")?;
        assert_eq!(tone.rgb, pin_palette::INTEGER);
        assert_eq!(tone.label_rgb(false), pin_palette::INTEGER);
        assert_eq!(tone.label_rgb(true), pin_palette::INTEGER);
        let geometry = wire_geometry(&graph, None);
        assert_eq!(geometry.wires.len(), 2);
        assert!(geometry.wires.iter().all(|wire| wire.stroke.tint == pin_palette::INTEGER));
    }
    Ok(())
}

#[test]
fn unsigned_int64_library_pin_wire_and_default_keep_the_rust_type() -> Result<()> {
    use crate::gpui_editor::{pin_display::PinView, pin_palette};

    let mut graph = Graph::empty();
    graph.set_entry_inputs(vec![
        EntryInput { name: "duration_ms".into(), rust_type: "u64".into() },
        EntryInput { name: "signed".into(), rust_type: "i64".into() },
    ]);
    let mut call = Node::call(RustFunction {
        path: "std::time::Duration::from_millis".into(),
        parameters: vec![Parameter { name: "millis".into(), rust_type: "u64".into(), value: "300".into() }],
        returns: "Duration".into(),
        method: false,
        docs: Default::default(),
    });
    call.kind = Kind::RustFunctionResult;
    let call = graph.place(call, [250., 170.])?;
    let print = graph.add(Kind::Print, [520., 0.])?;
    graph.nodes.get_mut(&print).context("print")?.print_debug = true;
    let entry = Pin { node: NodeId(0), slot: 0 };
    graph.connect(Link { from: entry, to: Pin { node: print, slot: 0 } })?;
    graph.connect(Link { from: Pin { node: call, slot: 0 }, to: Pin { node: print, slot: 1 } })?;

    let destination = Pin { node: call, slot: 0 };
    let source = Pin { node: NodeId(0), slot: 1 };
    let view = |graph: &Graph, pin: Pin, is_output| -> Result<(String, Option<u32>)> {
        let types = graph.inferred_pins()?;
        let displayed = PinView::new(
            &graph.nodes[&pin.node], pin.slot, is_output, types.label(pin, is_output),
        ).context("pin")?;
        Ok((displayed.type_text().to_owned(), displayed.tone.map(|tone| tone.rgb)))
    };
    assert_eq!(view(&graph, destination, false)?, ("u64".into(), Some(pin_palette::INTEGER)));
    assert_eq!(view(&graph, destination, true)?, ("Duration".into(), None));
    assert_eq!(graph.nodes[&call].default_at(0), Some("300"));
    let inline_code = crate::compiler::generate_body(&graph)?;
    assert!(inline_code.contains("::from_millis") && inline_code.contains("300"));

    let signed = Pin { node: NodeId(0), slot: 2 };
    assert!(graph.connect(Link { from: signed, to: destination }).is_err());
    graph.connect(Link { from: source, to: destination })?;
    let saved = serde_json::to_string(&graph)?;
    let reopened: Graph = serde_json::from_str(&saved)?;
    assert_eq!(view(&reopened, source, true)?, ("u64".into(), Some(pin_palette::INTEGER)));
    assert_eq!(view(&reopened, destination, false)?, view(&reopened, source, true)?);
    assert_eq!(view(&reopened, destination, true)?, ("Duration".into(), None));
    assert_eq!(wire_geometry(&reopened, None).wires.last().map(|wire| wire.stroke.tint), Some(pin_palette::INTEGER));
    assert_eq!(reopened.nodes[&call].default_at(0), Some("300"));
    let wired_code = crate::compiler::generate_body(&reopened)?;
    assert!(wired_code.contains("::from_millis") && wired_code.contains("duration_ms"));
    assert!(!wired_code.contains("300"), "{wired_code}");
    Ok(())
}

#[test]
fn all_pin_type_labels_are_legible_on_normal_and_highlighted_rows() {
    fn luminance(color: u32) -> f64 {
        [(16, 0.2126), (8, 0.7152), (0, 0.0722)].into_iter().map(|(shift, weight)| {
            let channel = f64::from((color >> shift) & 255) / 255.;
            let linear = if channel <= 0.04045 { channel / 12.92 }
                else { ((channel + 0.055) / 1.055).powf(2.4) };
            linear * weight
        }).sum()
    }
    use style::{BODY, HIGHLIGHT};
    use crate::gpui_editor::pin_palette::*;
    for rgb in [BOOLEAN, INTEGER, FLOAT, STRING, CHAR, STR] {
        let tone = Tone { rgb, collection: false };
        let active_background = if rgb == INTEGER { INTEGER_HIGHLIGHT } else { HIGHLIGHT };
        for (highlight, background) in [(false, BODY), (true, active_background)] {
            let text = tone.label_rgb(highlight);
            let ratio = (luminance(text) + 0.05) / (luminance(background) + 0.05);
            assert!(ratio >= 4.5, "{rgb:06x} / {text:06x}: {ratio}");
        }
    }
    assert!((luminance(INTEGER) + 0.05) / (luminance(INTEGER_WATCH) + 0.05) >= 4.5);
}

#[test]
fn inline_fields_keep_same_geometry_for_calls_operators_and_collections() -> Result<()> {
    let templates = crate::graph::NODE_TEMPLATES.as_ref().context("templates")?;
    let mut nodes = Vec::new();
    for name in ["Make Array", "Make Vec", "Get Element"] {
        let node = &templates.iter().find(|t| t.label == name).context("node")?.node;
        nodes.push((name, node.clone()));
    }
    for (path, ty, field) in [
        ("self::outside_axis", "i64", "limit"),
        ("std::time::Duration::from_millis", "u64", "millis"),
        ("self::debug", "&str", "very_long_parameter_label_for_a_string"),
    ] {
        let call = Node::call(RustFunction {
            path: path.into(),
            parameters: vec![Parameter { name: field.into(), rust_type: ty.into(), value: String::new() }],
            returns: "Duration".into(),
            method: false,
            docs: Default::default(),
        });
        assert_eq!(node_size(&call)[0], style::WIDTH);
        nodes.push((path, call));
    }
    nodes.push(("operator", Node::new(Kind::Operator(Operator::Add))));
    for (name, node) in nodes {
        let input = style::column_width(&node, false);
        let output = style::column_width(&node, true);
        assert!(input + output <= node_size(&node)[0] - 2. * style::BORDER);
        for zoom in [style::INLINE_FIELD_ZOOM, 0.8, 1., 1.2] {
            let (height, font, inset) = canvas_literal_size(zoom);
            assert!(height >= 18. && font >= 12.);
            assert!(height < style::row_height(&node) * zoom);
            let caption_and_gap = if name == "Get Element" { 0. } else {
                style::inline_label_width(input) + style::INLINE_FIELD_GAP
            };
            let field = (input - style::PIN_BOX - style::INLINE_FIELD_END - caption_and_gap) * zoom;
            assert!(field >= 30. && field - 2. * inset >= 22., "{name} at {zoom}: {field}");
            assert!(style::inline_field_visible(zoom, false, false, false));
            assert!(!style::inline_field_visible(zoom, true, false, false));
            assert!(!style::inline_field_visible(zoom, false, true, false));
            assert!(!style::inline_field_visible(zoom, false, false, true));
        }
        assert!(!style::inline_field_visible(0.55, false, false, false));
        if name == "Get Element" {
            assert_eq!(style::pin_at(&node, [119., 30.]), None);
        }
    }
    Ok(())
}

#[test]
fn rendered_pin_centers_hit_the_same_port_at_three_scales_and_dpis() -> Result<()> {
    let mut graph = sheet()?;
    for label in ["Make Array", "Make Vec", "Get Element", "Index"] {
        let template = crate::graph::NODE_TEMPLATES.as_ref().context("templates")?
            .iter().find(|template| template.label == label).context("collection node")?;
        let id = graph.place(template.node.clone(), [0., 630.])?;
        let node = &graph.nodes[&id];
        if style::collection_builder(node) {
            let [w, h] = node_size(node);
            assert!(style::pin_at(node, [w - 15., 630. + h - 12.]).is_none());
            graph.edit_arguments(id, crate::graph::ArgumentEdit::Add)?;
            assert_eq!(node_size(&graph.nodes[&id])[1], h + ROW);
        }
    }
    for node in graph.nodes.values() {
        for output in [false, true] {
            for slot in 0..node.pin_count(output) {
                let center = pin_offset(node, slot, output);
                for scale in [1., 1.5, 2.] {
                    for zoom in [0.45, 0.85, 1.2] {
                        let hit = center.map(|v| {
                            let pixels = ((v * zoom + 31.25) * scale).round();
                            (pixels / scale - 31.25) / zoom
                        });
                        assert_eq!(style::pin_at(node, hit), Some((output, slot)));
                    }
                }
            }
        }
        assert!(style::pin_at(node, node.position).is_none());
    }
    assert_eq!(
        style::glyph(Signal::Rust, "&mut Vec<заказ::Позиция>", true),
        "▦"
    );
    assert_eq!(style::glyph(Signal::Flow, "", false), "▷");
    let flow = style::path_wires(
        &graph,
        (
            true,
            Pin {
                node: NodeId(0),
                slot: 0,
            },
        ),
    );
    assert_eq!(flow, [0, 2, 4].into_iter().collect());
    let data = style::path_wires(
        &graph,
        (
            false,
            Pin {
                node: NodeId(2),
                slot: 1,
            },
        ),
    );
    assert_eq!(data, [1, 3].into_iter().collect());
    let geometry = wire_geometry(
        &graph,
        Some((
            true,
            Pin {
                node: NodeId(0),
                slot: 0,
            },
        )),
    );
    assert_eq!(geometry.wires[1].stroke.tint, style::DIM_WIRE);
    assert_eq!(geometry.wires[0].stroke.tint, 0xffffff);
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "renders the BP03 card sheet in a native GPUI window"]
fn bp03_reference_sheet() -> Result<()> {
    use gpui::{Bounds, WindowBounds, WindowOptions, size};
    let promotion = std::env::var_os("BP072_SHEET").is_some();
    let mut graph = if promotion { Graph::demo() } else { sheet()? };
    let ownership = std::env::var_os("BP074_SHEET").is_some();
    let borrowing = std::env::var_os("BP085_SHEET").is_some();
    let fixing = std::env::var_os("BP085_FIX_SHEET").is_some();
    let fields = std::env::var_os("BP073_SHEET").is_some() || ownership || borrowing || fixing;
    let mut problem = None;
    let mut demo_dir = None;
    let mut document = None;
    if fields {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("invoice.rs");
        let code = if fixing {
            "struct Entry<'text> { title: &'text str, description: &str }\nfn main() {\n    let title = String::from(\"Report\");\n    drop(title);\n}\n"
        } else if borrowing {
            super::super::ownership::BORROWS
        } else if ownership {
            "fn main() {\n    let invoice: String = String::from(\"A-007\");\n    drop(invoice);\n    drop(invoice);\n}\n"
        } else {
            "struct Invoice { amount:i64 }\nfn copy_amount(source:&Invoice, destination:&mut Invoice) {let mut limit: i64 = 42;}\n"
        };
        std::fs::write(&path, code)?;
        if borrowing {
            problem = Some(super::super::ownership::rustc_problem(&path, "E0499")?);
        } else if ownership {
            problem = Some(super::super::local_usage::moved_problem(&path)?);
        }
        let doc = super::super::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
        graph = doc.select_graph(0)?;
        document = Some(doc);
        demo_dir = Some(dir);
    }
    let generic = std::env::var_os("BP083_SHEET").is_some();
    if generic {
        graph = Graph::empty();
        graph.nodes.get_mut(&NodeId(0)).context("start")?.position = [0., 0.];
        let f = RustFunction::from_signature(
            "choose".into(),
            &syn::parse_str("fn choose<Item>(first: Item, second: Item) -> Item")?,
        )
        .context("choose")?;
        let choice = graph.place(Node::call(f), [332., 0.])?;
        let a = graph.add(Kind::Integer, [0., 146.])?;
        let b = graph.add(Kind::Integer, [0., 292.])?;
        graph.nodes.get_mut(&a).context("a")?.value = "21".into();
        graph.nodes.get_mut(&b).context("b")?.value = "42".into();
        let print = graph.add(Kind::Print, [652., 0.])?;
        for (src, out, dst, input) in [
            (NodeId(0), 0, choice, 0),
            (a, 0, choice, 1),
            (b, 0, choice, 2),
            (choice, 0, print, 0),
            (choice, 1, print, 1),
        ] {
            graph.connect(Link {
                from: Pin {
                    node: src,
                    slot: out,
                },
                to: Pin {
                    node: dst,
                    slot: input,
                },
            })?;
        }
        graph.validate()?;
    }
    let conversions = std::env::var_os("BP084_SHEET").is_some();
    if conversions {
        graph = Graph::empty();
        graph.nodes.get_mut(&NodeId(0)).context("start")?.position = [0., 0.];
        let f = RustFunction::from_signature(
            "set_limit".into(),
            &syn::parse_str("fn set_limit(limit: u8)")?,
        )
        .context("limit")?;
        let sink = graph.place(Node::call(f), [650., 0.])?;
        let source = graph.add(Kind::Integer, [0., 180.])?;
        graph.nodes.get_mut(&source).context("integer")?.value = "300".into();
        graph.connect(Link {
            from: Pin {
                node: NodeId(0),
                slot: 0,
            },
            to: Pin {
                node: sink,
                slot: 0,
            },
        })?;
    }
    let lookup = std::env::var_os("BP094_SHEET").is_some();
    if lookup {
        graph = Graph::empty();
        graph.nodes.get_mut(&NodeId(0)).context("Start")?.position = [0., 0.];
        let make = |label: &str| -> Result<Node> {
            Ok(crate::graph::NODE_TEMPLATES
                .as_ref()
                .context("templates")?
                .iter()
                .find(|t| t.label == label)
                .context("template")?
                .node
                .clone())
        };
        let get = graph.place(make("HashMap · Get")?, [0., 195.])?;
        graph
            .nodes
            .get_mut(&get)
            .context("get")?
            .set_default(1, Some("7_i64".into()))?;
        let mut map = make("Make HashMap")?;
        map.set_default(0, Some("(1_i64, 10_i64)".into()))?;
        map.set_default(1, Some("(7_i64, 42_i64)".into()))?;
        let source = graph.place(map, [-284., 185.])?;
        let choice = graph.place(make("Match Option")?, [300., 0.])?;
        for (a, b, slot) in [(NodeId(0), choice, 0), (source, get, 0), (get, choice, 1)] {
            graph.connect(Link {
                from: Pin { node: a, slot: 0 },
                to: Pin { node: b, slot },
            })?;
        }
        for (slot, text) in [(1, "value"), (2, "-1")] {
            let print = graph.add(Kind::Print, [608., (slot - 1) as f32 * 202.])?;
            graph.notes.insert(print, format!("Print · {text}"));
            graph
                .nodes
                .get_mut(&print)
                .context("print")?
                .set_default(1, Some(text.into()))?;
            graph.connect(Link {
                from: Pin { node: choice, slot },
                to: Pin {
                    node: print,
                    slot: 0,
                },
            })?;
        }
        graph.validate()?;
        crate::compiler::generate_body(&graph)?;
    }
    let sequence = std::env::var_os("BP092_SHEET").is_some();
    if sequence {
        graph = Graph::empty();
        graph.nodes.get_mut(&NodeId(0)).context("start")?.position = [0., 0.];
        let seq = graph.add(Kind::Sequence(3), [302., 0.])?;
        let select = graph.add(Kind::Select, [300., 332.])?;
        let choice = graph.nodes.get_mut(&select).context("Select")?;
        for (i, expr) in ["true", "40 + 2", "0"].into_iter().enumerate() {
            choice.set_default(i, Some(expr.into()))?;
        }
        graph.connect(Link {
            from: Pin {
                node: NodeId(0),
                slot: 0,
            },
            to: Pin { node: seq, slot: 0 },
        })?;
        for slot in 0..3 {
            let sink = graph.add(Kind::Print, [635., slot as f32 * 180.])?;
            graph.connect(Link {
                from: Pin { node: seq, slot },
                to: Pin {
                    node: sink,
                    slot: 0,
                },
            })?;
            if slot == 2 {
                graph.connect(Link {
                    from: Pin {
                        node: select,
                        slot: 0,
                    },
                    to: Pin {
                        node: sink,
                        slot: 1,
                    },
                })?;
            } else {
                graph
                    .nodes
                    .get_mut(&sink)
                    .context("Print")?
                    .set_default(1, Some((slot + 1).to_string()))?;
            }
        }
        graph.validate()?;
    }
    let cases = std::env::var_os("BP091_SHEET").is_some();
    if cases {
        graph = Graph::empty();
        graph.nodes.get_mut(&NodeId(0)).context("start")?.position = [0., 0.];
        let m = graph.place(Node::palette(Kind::RustMatch(false)), [310., 0.])?;
        graph.edit_arm(m, crate::graph::ArmEdit::Add)?;
        let match_node = graph.nodes.get_mut(&m).context("match")?;
        match_node.match_arms[1].pattern = "1..=9".into();
        let value = graph.add(Kind::Integer, [0., 165.])?;
        graph.nodes.get_mut(&value).context("number")?.value = "7".into();
        for (src, slot) in [(NodeId(0), 0), (value, 1)] {
            graph.connect(Link {
                from: Pin { node: src, slot: 0 },
                to: Pin { node: m, slot },
            })?;
        }
        for (i, value) in ["0", "10", "100"].into_iter().enumerate() {
            let node = graph.add(Kind::Print, [635., i as f32 * 156.])?;
            graph.notes.insert(node, format!("Output · {value}"));
            graph
                .nodes
                .get_mut(&node)
                .context("print")?
                .set_default(1, Some(value.into()))?;
            graph.connect(Link {
                from: Pin {
                    node: m,
                    slot: i + 1,
                },
                to: Pin { node, slot: 0 },
            })?;
        }
        graph.validate()?;
    }
    let partial = std::env::var_os("BP093_SHEET").is_some();
    if partial {
        let dir = tempfile::tempdir()?;
        let (doc, g, issue, _) =
            super::super::ownership::partial_move_example(&dir.path().join("main.rs"))?;
        document = Some(doc);
        graph = g;
        problem = Some(issue);
        demo_dir = Some(dir);
    }
    let searching = std::env::var_os("BP101_SHEET").is_some();
    if searching {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("invoices.rs");
        std::fs::write(
            &path,
            r#"struct Invoice { total: i64 }
fn main() { let invoice_total = 42_i64; send_invoice(invoice_total); }
fn send_invoice(total:i64) { println!("{}", total); }
mod archive { pub fn send_invoice(total:i64) { println!("{}",total); } }
"#,
        )?;
        let doc = super::super::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
        graph = doc.select_graph(0)?;
        graph
            .notes
            .insert(NodeId(0), "Invoice processing starts here".into());
        document = Some(doc);
        demo_dir = Some(dir);
    }
    let diagnosing = std::env::var_os("BP104_SHEET").is_some();
    let extracting = std::env::var_os("BP113_SHEET").is_some();
    let checking = extracting || diagnosing || std::env::var_os("BP103_SHEET").is_some();
    let mut workspace = None;
    if checking {
        let dir = tempfile::tempdir()?;
        let manifest = crate::project::create_cargo_project(
            dir.path(),
            "invoices",
            crate::project::ProjectKind::Binary,
        )?;
        let path = manifest.parent().context("root")?.join("src/main.rs");
        std::fs::write(
            &path,
            if extracting {
                "fn total(price: i64, rate: i64) -> i64 {\n    let discount = price * rate / 100;\n    let net = price - discount;\n    net + discount\n}\nfn main() { println!(\"{}\", total(500, 20)); }\n"
            } else if diagnosing {
                "fn main() {\n    let total = 3_i64;\n    total += 1;\n    println!(\"{}\", total);\n}\n"
            } else {
                "fn main(){ let total:i64=true; println!(\"{}\", total); }\n"
            },
        )?;
        let doc = super::super::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
        graph = doc.select_graph(0)?;
        let project = crate::project::CargoProject::open(&manifest)?;
        let target = project.preferred_target(&manifest).context("target")?;
        workspace = Some((project, target, doc));
        demo_dir = Some(dir);
    }
    let folding = std::env::var_os("BP112_SHEET").is_some();
    if folding {
        graph = sheet()?;
        graph.nodes.retain(|id, _| id.0 <= 3);
        graph.links.retain(|l| l.to.node.0 <= 3);
        graph.nodes.get_mut(&NodeId(3)).context("return")?.position = [910., 0.];
    }
    let count = graph.nodes.len();
    if std::env::var_os("BP07_SHEET").is_some() {
        let node = graph
            .nodes
            .values_mut()
            .find(|n| n.kind == Kind::RustCallExec)
            .context("call")?;
        node.function
            .as_mut()
            .context("signature")?
            .parameters
            .extend(
                [
                    ("enabled", "bool", "true"),
                    ("limit", "u8", "42"),
                    ("title", "&str", "\"Sales\""),
                ]
                .map(|(name, ty, value)| Parameter {
                    name: name.into(),
                    rust_type: ty.into(),
                    value: value.into(),
                }),
            );
        for node in graph.nodes.values_mut() {
            if node.kind == Kind::Add {
                node.set_default(0, Some("321".into()))?;
                node.set_default(1, Some("-12".into()))?;
            }
            if node.kind == Kind::Operator(Operator::Multiply) {
                node.position[1] += 66.;
            }
        }
    }
    let comments = std::env::var_os("BP05_SHEET").is_some();
    if comments {
        for (id, node) in &mut graph.nodes {
            if id.0 >= 4 {
                node.position[1] += 68.;
            }
            if id.0 >= 8 {
                node.position[1] += 40.;
            }
        }
        graph.notes.insert(NodeId(1), "Validate each order".into());
        for (key, title, note, color, position, size) in [
            (
                1,
                "Order processing",
                "",
                0x365c81,
                [-55., -165.],
                [1150., 900.],
            ),
            (
                2,
                "01   Check inputs",
                "Reject incomplete orders before changing totals",
                0x347266,
                [-26., -100.],
                [1090., 285.],
            ),
            (
                3,
                "02   Update totals",
                "",
                0x714f87,
                [-26., 208.],
                [1090., 255.],
            ),
        ] {
            graph.frames.push(crate::graph::CommentFrame {
                key,
                title: title.into(),
                note: note.into(),
                color,
                position,
                size,
                move_contents: true,
            });
        }
    }
    let zoom = std::env::var("BP03_ZOOM")
        .ok()
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(1.);
    let visible = std::env::var_os("BP03_ZOOM").is_some();
    let result = Rc::new(Cell::new(None));
    let finished = result.clone();
    gpui_platform::application().run(move |cx| {
        if searching || checking || folding {
            super::super::input::init(cx);
            super::super::shortcuts::bind(cx);
        }
        let bounds = Bounds::centered(None, size(px(1320.), px(840.)), cx);
        let task = cx.open_window(
            WindowOptions {
                show: visible,
                focus: false,
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |w, cx| {
                cx.new(|cx| {
                    let mut e = Editor::new(w, cx);
                    e.welcome = false;
                    e.settings = super::super::Settings {
                        left: false,
                        right: false,
                        bottom: false,
                        ..Default::default()
                    };
                    e.set_graph(graph);
                    e.session.node_issues.clear();
                    e.session.node_issues.insert(NodeId(7), "Missing input".into());
                    e.selected = Some(NodeId(1));
                    e.zoom = zoom;
                    e.canvas_state.selection.extend([NodeId(1), NodeId(2)]);
                    e.pan = [(1320. - 1036. * zoom) / 2., (708. - 570. * zoom) / 2.];
                    if fields || partial || searching {
                        e.session.function = 0;
                        e.session.document = document;
                        e.reveal_pane(super::super::dock::Pane::Blueprint);
                        e.session.node_issues.clear();
                    }
                    if let Some(problem) = problem {
                        e.session.problems = vec![problem];
                        e.refresh_node_issues();
                        e.canvas_state.selection.clear();
                        e.selected = e.session.graph()
                            .nodes
                            .iter()
                            .find(|(_, node)| node.local_binding.is_some())
                            .map(|(id, _)| *id);
                        if partial {
                            e.selected = e.session.graph()
                                .nodes
                                .iter()
                                .find(|(_, n)| n.kind == Kind::BreakStruct)
                                .map(|(id, _)| *id);
                            assert_eq!(e.session.moved_fields.len(), 1);
                        }
                        if borrowing {
                            e.selected = e
                                .ownership
                                .first()
                                .and_then(|issue| issue.sites.first())
                                .map(|s| s.id);
                        }
                        e.settings.right_width = 330.;
                        e.reveal_pane(super::super::dock::Pane::Details);
                        (e.pan, e.zoom) = super::super::layout::fit(e.session.graph(), [730., 700.]);
                    } else if promotion || fields {
                        e.selected = None;
                        e.canvas_state.selection.clear();
                        e.pan = [90., 85.];
                    }
                    if fixing {
                        e.settings.right_width = 390.;
                        e.reveal_pane(super::super::dock::Pane::Details);
                        (e.pan, e.zoom) = super::super::layout::fit(e.session.graph(), [660., 700.]);
                        let result = e.select_outline_type("Entry", cx);
                        e.report(result);
                    }
                    if generic || conversions || cases || sequence || lookup {
                        e.canvas_state.selection.clear();
                        e.session.node_issues.clear();
                        e.settings.right_width = if cases { 390. } else { 330. };
                        e.reveal_pane(super::super::dock::Pane::Details);
                        (e.pan, e.zoom) = super::super::layout::fit(
                            e.session.graph(),
                            [if cases { 906. } else { 970. }, 700.],
                        );
                    }
                    if comments {
                        e.pan[1] = (708. - 900. * zoom) / 2. + 165. * zoom;
                        e.select_frame(1);
                        e.add_bookmark();
                    }
                    e
                })
            },
        );
        cx.spawn(async move |cx| {
            let opened = task.await;
            let check = cx.update(|cx| -> Result<()> {
                let handle = opened?;
                if folding {
                    handle.update(cx, |e, w, cx| {
                        w.focus(&e.focus, cx);
                        e.session.node_issues.clear();
                        e.pan = [90., 245.];
                        e.zoom = 1.;
                    })?;
                }
                if let Some((project, target, doc)) = workspace {
                    handle.update(cx, |e, w, cx| -> Result<()> {
                        w.focus(&e.focus, cx);
                        e.session.project = Some(project);
                        e.session.target = Some(target);
                        e.install_document(doc, Some(0))?;
                        e.reveal_pane(super::super::dock::Pane::Blueprint);
                        if extracting {
                            let doc = e.session.document.as_ref().context("doc")?;
                            let spans = doc.source_spans(0, e.session.graph())?;
                            e.selected = None;
                            e.canvas_state.selection = spans
                                .entries()
                                .filter_map(|(r, id)| {
                                    doc.source[r.clone()].starts_with("let ").then_some(id)
                                })
                                .collect();
                            e.show_form(super::super::Form::Extract, w, cx);
                            e.field
                                .update(cx, |f, cx| f.set_value("compute_totals", cx));
                            e.finish_form(cx)?;
                            (e.pan, e.zoom) = super::super::layout::fit(e.session.graph(), [1040., 640.]);
                            return Ok(());
                        }
                        if diagnosing {
                            e.settings.bottom_height = 345.;
                        }
                        e.execute(true, cx);
                        e.show_tab(super::super::Tab::Problems);
                        (e.pan, e.zoom) = super::super::layout::fit(e.session.graph(), [1050., 450.]);
                        Ok(())
                    })??;
                }
                if searching {
                    handle.update(cx, |e, w, cx| {
                        e.open_find(true, w, cx);
                    })?;
                }
                if conversions {
                    handle.update(cx, |e, _, _| -> Result<()> {
                        let src = Pin {
                            node: NodeId(2),
                            slot: 0,
                        };
                        let dst = Pin {
                            node: NodeId(1),
                            slot: 1,
                        };
                        let start = e.session.graph().clone();
                        let pointer = e.canvas_state.origin.get() + point(px(340.), px(420.));
                        let offer = |e: &mut Editor| -> Result<()> {
                            e.start_wire(src, true, false, false, pointer);
                            assert_eq!(e.wire_preview(dst, false)?.label, "Choose explicit conversion…");
                            e.complete_wire(dst, false);
                            assert!(e.canvas_state.wire_menu.is_some());
                            assert_eq!(e.session.graph(), &start);
                            Ok(())
                        };
                        offer(e)?;
                        e.clear_wire();
                        assert_eq!(e.session.graph(), &start);
                        offer(e)?;
                        e.apply_adapter()?;
                        let changed = e.session.graph().clone();
                        assert_eq!(changed.nodes.len(), 4);
                        assert_eq!(changed.nodes[&NodeId(3)].default_at(1), Some("0"));
                        e.history(false);
                        assert_eq!(e.session.graph(), &start);
                        e.history(true);
                        assert_eq!(e.session.graph(), &changed);
                        e.history(false);
                        e.selected = Some(NodeId(1));
                        offer(e)?;
                        Ok(())
                    })??;
                }
                if generic {
                    handle.update(cx, |e, _, _| -> Result<()> {
                        let result = Pin {
                            node: NodeId(1),
                            slot: 1,
                        };
                        let links = e.session.graph()
                            .links
                            .iter()
                            .copied()
                            .filter(|l| l.to.node == result.node && l.to.slot != 0)
                            .collect::<Vec<_>>();
                        assert_eq!(links.len(), 2);
                        for wire in links {
                            e.disconnect_wire(wire);
                        }
                        assert_eq!(e.session.graph().inferred_pins()?.label(result, true), None);
                        e.history(false);
                        assert_eq!(e.session.graph().inferred_pins()?.label(result, true), Some("i64"));
                        e.history(true);
                        assert_eq!(e.session.graph().inferred_pins()?.label(result, true), None);
                        e.history(false);
                        e.history(false);
                        e.selected = Some(result.node);
                        assert_eq!(e.session.graph().links.len(), 5);
                        Ok(())
                    })??;
                }
                gpui::AnyWindowHandle::from(handle).update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                assert_eq!(
                    handle.read(cx)?.session.graph().nodes.len(),
                    if fields
                        || conversions
                        || cases
                        || sequence
                        || lookup
                        || partial
                        || searching
                        || checking
                        || folding
                    {
                        count
                    } else if promotion || generic {
                        5
                    } else {
                        12
                    }
                );
                Ok(())
            });
            finished.set(Some(check));
            if visible {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(if extracting {
                        10
                    } else {
                        4
                    }))
                    .await;
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    drop(demo_dir);
    result.take().context("No reference frame")?
}


#[cfg(windows)]
#[test]
#[ignore = "renders the user's saved scratch graph in hidden GPUI; set BLUEPRINT_BORROW_TINT_SNAKE"]
fn native_snake_for_item_applies_primitive_tone_to_label_pin_and_wire() -> Result<()> {
    use crate::gpui_editor::{pin_display::PinViews, pin_palette::{self, INTEGER}};
    use gpui::{AnyWindowHandle, AppContext, WindowOptions};
    use std::{path::PathBuf, time::{Duration, Instant}};

    let path = PathBuf::from(std::env::var_os("BLUEPRINT_BORROW_TINT_SNAKE")
        .context("path to the saved scratch Snake main.rs")?).canonicalize()?;
    let original = std::fs::read(&path)?;
    super::super::run_window_test(
        |cx| cx.open_window(
            WindowOptions { show: false, focus: false, ..Default::default() },
            |w, cx| cx.new(|cx| Editor::new(w, cx)),
        ),
        move |cx, handle| {
            handle.update(cx, |e, _, cx| -> Result<()> {
                e.install_document(super::super::Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?, Some(0))?;
                let deadline = Instant::now() + Duration::from_secs(80);
                for _ in 0..3 {
                    e.refresh_pin_analysis(cx);
                    while e.pin_analysis_busy() {
                        e.poll_pin_analysis();
                        anyhow::ensure!(Instant::now() < deadline, "analyzer timed out");
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    if e.graph_pin_types().label(Pin {node: NodeId(88), slot: 2}, true) == Some("&i64") {
                        break;
                    }
                }
                let inferred = e.graph_pin_types();
                let pins = PinViews::new(e, &inferred);
                let expected = pin_palette::tone("i64", Default::default()).context("i64 tone")?;
                let geometry = projected_wires(
                    e.session.graph(), None, None, &folds::View::new(e.session.graph(), None), None, None, 0,
                    &inferred, |pin| pins.get(pin, true)?.tone.map(|tone| tone.rgb),
                );
                for id in [NodeId(88), NodeId(100)] {
                    let pin = Pin {node: id, slot: 2};
                    let item = pins.get(pin, true).context("Item")?;
                    assert_eq!(item.type_text(), "&i64");
                    assert_eq!(item.tone, Some(expected));
                    assert_eq!(item.main_canvas_label(false, item.tone.map(|tone| tone.label_rgb(false))),
                        ("&i64", Some(INTEGER)));
                    let iterable = pins.get(Pin {node: id, slot: 1}, false).context("Iterable")?;
                    assert!(style::collection_type(iterable.type_text()));
                    let node = &e.session.graph().nodes[&id];
                    let point = pin_offset(node, 2, true);
                    let colors: Vec<_> = geometry.wires.iter().filter(|wire| wire.curve.0[0] == point)
                        .map(|wire| wire.stroke.tint).collect();
                    assert!(!colors.is_empty(), "no wire from {id:?}");
                    assert!(colors.iter().all(|&rgb| rgb == INTEGER), "{id:?}: {colors:?}");
                }
                assert_eq!(e.session.live_source()?.as_bytes(), original);
                assert_eq!(std::fs::read(&path)?, original);
                e.zoom = 1.;
                e.pan = [-5600., -4370.];
                Ok(())
            })??;
            let window: AnyWindowHandle = handle.into();
            window.update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
            Ok(())
        },
    )
}

#[test]
fn mutable_borrow_marks_outer_types_without_changing_pin_type_or_color() -> Result<()> {
    use crate::gpui_editor::{pin_display::PinView, pin_palette};
    let mut entry = Node::new(Kind::Start);
    let cases = [
        ("&mut i64", Some(false)), ("& 'a mut i64", Some(false)),
        ("(&'a mut Vec<i64>)", Some(true)), ("&mut [i64]", Some(true)),
        ("&i64", None), ("i64", None), ("*mut i64", None), ("Vec<&mut i64>", None),
        ("&Vec<&mut i64>", None), ("&mut _", None), ("{unknown}", None),
    ];
    entry.entry_inputs = cases.iter().map(|(ty, _)| EntryInput {
        name: "value".into(), rust_type: (*ty).into(),
    }).collect();
    for (i,(ty, expected)) in cases.into_iter().enumerate() {
        let view = PinView::new(&entry, i+1, true, None).context("entry pin")?;
        assert_eq!(view.mutable_borrow.map(|b| b.collection), expected, "{ty}");
        assert_eq!(view.type_text(), if ty == "{unknown}" { "?" } else { ty });
        if ty == "&mut i64" {
            assert_eq!(view.tone.map(|tone| tone.rgb), Some(pin_palette::INTEGER));
        }
    }
    assert!(PinView::new(&entry, 0, true, Some("&mut i64")).context("Exec")?.mutable_borrow.is_none());

    for (sig, expected) in [
        ("fn test(&mut self)", true), ("fn test(&'a mut self)", true),
        ("fn test(&self)", false), ("fn test(mut self)", false),
        ("fn test(self: &mut Self)", true), ("fn test(self: Box<Self>)", false),
        ("fn test(self: std::pin::Pin<&mut Self>)", false),
    ] {
        let call = Node::call(RustFunction::from_signature("Counter::test".into(), &syn::parse_str(sig)?)
            .context("method metadata")?);
        let pin = call.kind.inputs().len();
        // Even a mutable object feeding a shared/owned receiver doesn't change its mode.
        let view = PinView::new(&call, pin, false, Some("&mut Counter")).context("receiver")?;
        assert_eq!(view.mutable_borrow.is_some(), expected, "{sig}");
    }
    let print = Node::new(Kind::Print);
    let view = PinView::new(&print, 1, false, Some("&'a mut i64")).context("semantic hint")?;
    assert!(view.mutable_borrow.is_some());
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "hidden Windows GPUI canvas with editable and connected borrow pins; needs BLUEPRINT_MUTABLE_BORROW_PROJECT"]
fn native_mutable_borrow_pins_keep_connections_and_editor_run() -> Result<()> {
    use crate::gpui_editor::{Document, Settings, input, pin_display::PinViews, run_window_test, shortcuts};
    use gpui::{AnyWindowHandle, WindowOptions};
    use std::{path::PathBuf, time::{Duration, Instant}};

    let path = PathBuf::from(std::env::var_os("BLUEPRINT_MUTABLE_BORROW_PROJECT")
        .context("scratch fixture root")?).canonicalize()?;
    let manifest = path.join("Cargo.toml");
    let source = path.join("src").join("main.rs");
    let original = std::fs::read(&source)?;
    run_window_test(
        |cx| {
            input::init(cx);
            shortcuts::bind(cx);
            cx.open_window(WindowOptions { show: false, focus: false, ..Default::default() }, |w,cx| {
                cx.new(|cx| {
                    let mut e = Editor::new(w,cx);
                    e.settings = Settings::default();
                    e.welcome = false;
                    e
                })
            })
        },
        move |cx, handle| {
            let window = AnyWindowHandle::from(handle);
            let (source_pin, mutable_call, shared_receiver, mutable_receiver) = handle.update(cx, |e, _, cx| -> Result<_> {
                let project = crate::project::CargoProject::open_blueprint(&manifest)?;
                e.session.target = project.preferred_target(&manifest);
                e.session.project = Some(project);
                let doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &source)?;
                let index = doc.functions.items.iter().position(|f|f.name=="main").context("main")?;
                e.install_document(doc, Some(index))?;
                // Exercise the real Check/Run entry with compilable actual Rust.
                for check in [true,false] {
                    e.execute(check,cx);
                    anyhow::ensure!(e.session.job.is_some(), "Cargo did not start: {}",e.status);
                    let deadline=Instant::now()+Duration::from_secs(70);
                    while e.session.job.is_some() {
                        e.poll_jobs(cx);
                        anyhow::ensure!(Instant::now()<deadline, "Cargo timed out");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    if check {
                        assert_eq!(e.session.checks.cargo, crate::gpui_editor::checks::Phase::Passed);
                    } else {
                        assert!(e.console.lines().any(|l|l.trim()=="14") && e.console.contains("exit code: 0"),"{}",e.console);
                    }
                }
                assert_eq!(std::fs::read(&source)?,original);
                let doc=Document::open_with(&blueprint_infrastructure::storage::Disk, &source)?;
                let index=doc.functions.items.iter().position(|f|f.name=="modes").context("modes")?;
                e.install_document(doc,Some(index))?;
                let create = |graph: &mut Graph, path: &str, signature: &str, pos| -> Result<Pin> {
                    let callee = RustFunction::from_signature(path.into(), &syn::parse_str(signature)?)
                        .context("callee")?;
                    let call = Node::call(callee);
                    let slot = call.kind.inputs().len();
                    Ok(Pin{node:graph.place(call,pos)?,slot})
                };
                let mutable_call=create(e.session.fixture_graph_mut(),"self::adjust","fn adjust(value: &mut i64,n: &i64, extra:i64)",[340.,50.])?;
                let shared_receiver=create(e.session.fixture_graph_mut(),"Counter::read","fn read(&self) -> i64",[340.,235.])?;
                let mutable_receiver=create(e.session.fixture_graph_mut(),"Counter::bump","fn bump(&mut self, by:i64)",[340.,420.])?;
                for (pin, expected) in [(mutable_call,true),(shared_receiver,false),(mutable_receiver,true)] {
                    let inferred=e.graph_pin_types();
                    let view=PinViews::new(e,&inferred).get(pin,false).context("unwired call pin")?;
                    assert_eq!(view.mutable_borrow.is_some(),expected);
                }
                let (&start, node)=e.session.graph().nodes.iter().find(|(_,n)|n.kind==Kind::Start).context("start")?;
                for (name, expected) in [
                    ("alias",Some(false)), ("shared_alias",None), ("list",Some(true)),
                    ("nested",None), ("pointer",None), ("borrowed",None),
                    ("owned",None), ("plain",Some(false)), ("object",Some(false)),
                ] {
                    let slot=node.entry_inputs.iter().position(|entry|entry.name==name).context("entry")?+1;
                    let inferred=e.graph_pin_types();
                    let view=PinViews::new(e,&inferred).get(Pin{node:start,slot},true).context("entry pin")?;
                    assert_eq!(view.mutable_borrow.map(|b|b.collection),expected,"{name}: {}",view.type_text());
                }
                let find=|name|node.entry_inputs.iter().position(|entry|entry.name==name).map(|i|Pin{node:start,slot:i+1}).context("connector");
                let plain=find("plain")?;
                let object=find("object")?;
                e.session.fixture_graph_mut().connect(Link{from:plain,to:mutable_call})?;
                e.session.fixture_graph_mut().connect(Link{from:object,to:shared_receiver})?;
                e.session.fixture_graph_mut().connect(Link{from:object,to:mutable_receiver})?;
                e.record_change("Test mutable borrow display",Vec::new());
                e.pan=[36.,55.];
                e.zoom=1.;
                cx.notify();
                Ok((plain,mutable_call,shared_receiver,mutable_receiver))
            })??;

            for zoom in [1.0,0.65] {
                handle.update(cx, |e,_,cx| { e.zoom=zoom; cx.notify(); })?;
                window.update(cx, |_,w,cx| w.draw(cx).clear(cx))?;
                handle.update(cx, |e,_,_| -> Result<()> {
                    let inferred=e.graph_pin_types();
                    let views=PinViews::new(e,&inferred);
                    for (pin,expected) in [(mutable_call,true),(shared_receiver,false),(mutable_receiver,true)] {
                        assert_eq!(views.get(pin,false).context("wired call pin")?.mutable_borrow.is_some(),expected);
                    }
                    let from=views.get(source_pin,true).context("mutable source")?;
                    assert_eq!(from.tone.map(|t|t.rgb),Some(crate::gpui_editor::pin_palette::INTEGER));
                    assert_eq!(inferred.label(source_pin,true).unwrap_or(from.type_text()).replace(' ', ""), "&muti64");
                    assert!(e.session.graph().links.contains(&Link{from:source_pin,to:mutable_call}));
                    Ok(())
                })??;
            }
            Ok(())
        }
    )
}

fn variable_get_test_node(name: &str, ty: &str) -> Result<Node> {
    Symbol::Value {
        name: name.into(),
        ty: Some(ty.into()),
        mutable: true,
    }.template(false)
}

#[test]
fn variable_get_uses_one_row_and_a_port_only_hitbox() -> Result<()> {
    use crate::gpui_editor::{pin_display::PinView, pin_palette};
    let mut graph = Graph::empty();
    let id = graph.place(variable_get_test_node("value", "i64")?, [20., 50.])?;
    let end = graph.add(Kind::Print, [350., 60.])?;
    let wire = Link { from: Pin { node: id, slot: 0 }, to: Pin { node: end, slot: 1 } };
    graph.connect(wire)?;
    let get = &graph.nodes[&id];
    let size = node_size(get);
    assert_eq!(style::variable_get_name(get), Some("value"));
    assert_eq!(style::header_height(get), 0.);
    assert_eq!(size[1], style::row_height(get) + 2. * style::BORDER);
    assert!(!style::shows_value_footer(get));
    let center = pin_offset(get, 0, true);
    assert_eq!(center, [get.position[0] + size[0] - style::PIN_INSET, get.position[1] + size[1] / 2.]);
    assert_eq!(style::pin_at(get, center), Some((true, 0)));
    assert_eq!(style::pin_at(get, [get.position[0] + size[0] / 2., center[1]]), None);
    assert_eq!(style::pin_at(get, [get.position[0] + size[0] + 2., center[1]]), None);
    let wires = wire_geometry(&graph, None);
    assert!(wires.connected_pins.contains(&(true, wire.from)));
    assert_eq!(wires.wires[0].curve.0[0], center);
    assert_eq!(wires.wires[0].stroke.tint, pin_palette::INTEGER);

    let long_name = "a_pretty_long_variable_whose_complete_name_is_available_in_the_tooltip";
    let wide = variable_get_test_node(long_name, "&mut i64")?;
    assert!(node_size(&wide)[0] > size[0] && node_size(&wide)[0] <= style::WIDTH);
    let view = PinView::new(&wide, 0, true, None).context("mutable Get outlet")?;
    assert!(view.mutable_borrow.is_some());
    assert_eq!(variable_tooltip(long_name, &view), format!("{long_name}: &mut i64"));
    let vec = variable_get_test_node("items", "::std::vec::Vec<i64>")?;
    let view = PinView::new(&vec, 0, true, None).context("collection Get outlet")?;
    assert!(view.tone.is_some_and(|tone| tone.collection));

    let set = Symbol::Value { name: "value".into(), ty: Some("i64".into()), mutable: true }.template(true)?;
    let field = Node::field_get("value", "i64");
    let call = Node::call(RustFunction::from_signature("value".into(), &syn::parse_str("fn value() -> i64")?)
        .context("call signature")?);
    assert_eq!(style::variable_get_name(&set), None);
    assert_eq!(style::variable_set_name(&set), Some("value"));
    for other in [&field, &call] {
        assert_eq!(style::variable_get_name(other), None);
        assert!(style::header_height(other) > 0.);
    }
    let mut lookalike = variable_get_test_node("value", "i64")?;
    lookalike.syntax.as_mut().context("syntax")?.inputs.push("extra".into());
    assert_eq!(style::variable_get_name(&lookalike), None);
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "native hidden Windows GPUI canvas, drag, Arrange and Check/Run on BLUEPRINT_VARIABLE_GET_PROJECT"]
fn native_compact_variable_get_uses_real_canvas_and_persists_drag() -> Result<()> {
    use crate::gpui_editor::{Document, Settings, input, pin_display::PinViews, run_window_test, shortcuts};
    use gpui::{AnyWindowHandle, WindowOptions};
    use std::{path::PathBuf, time::{Duration, Instant}};

    let root=PathBuf::from(std::env::var_os("BLUEPRINT_VARIABLE_GET_PROJECT").context("scratch fixture root")?).canonicalize()?;
    let source=root.join("src").join("main.rs");
    let manifest=root.join("Cargo.toml");
    let initial=std::fs::read(&source)?;

    run_window_test(
        |cx| {
            input::init(cx);
            shortcuts::bind(cx);
            cx.open_window(WindowOptions { show:false, focus:false, ..Default::default() }, |w,cx| {
                cx.new(|cx| {
                    let mut e=Editor::new(w,cx);
                    e.settings=Settings::default();
                    e.welcome=false;
                    e
                })
            })
        },
        move |cx,handle| {
            let window=AnyWindowHandle::from(handle);
            let (get, link)=handle.update(cx, |e, _, cx| -> Result<_> {
                let project=crate::project::CargoProject::open_blueprint(&manifest)?;
                e.session.target=project.preferred_target(&manifest);
                e.session.project=Some(project);
                let doc=Document::open_with(&blueprint_infrastructure::storage::Disk, &source)?;
                let index=doc.functions.items.iter().position(|f|f.name=="main").context("main")?;
                e.install_document(doc,Some(index))?;
                let (&get,_)=e.session.graph().nodes.iter().find(|(_,n)| style::variable_get_name(n)==Some("count"))
                    .context("source-imported Get count")?;
                let link=*e.session.graph().links.iter().find(|l|l.from==(Pin{node:get,slot:0})).context("wired count")?;
                let start=e.session.graph().nodes[&get].position;
                let anchor=pin_offset(&e.session.graph().nodes[&get],0,true);
                e.zoom=0.65;
                e.selected=Some(get);
                e.canvas_state.selection.clear();
                // The same drag implementation as the card's mouse listener, but
                // no system pointer or desktop interaction on a hidden window.
                e.begin_drag(Some(get),point(px(100.),px(100.)));
                e.update_drag(point(px(132.5),px(113.)),true);
                e.finish_canvas_drag();
                let moved=e.session.graph().nodes[&get].position;
                assert!((moved[0]-start[0]-50.).abs()<0.01 && (moved[1]-start[1]-20.).abs()<0.01);
                let moved_anchor=pin_offset(&e.session.graph().nodes[&get],0,true);
                assert!((moved_anchor[0]-anchor[0]-50.).abs()<0.01);
                assert_eq!(style::pin_at(&e.session.graph().nodes[&get],moved_anchor),Some((true,0)));
                e.arrange_canvas(crate::gpui_editor::layout::ArrangeMode::Connected);
                let (pan, zoom)=crate::gpui_editor::layout::fit(e.session.graph(),[1100.,720.]);
                assert!(pan.iter().all(|p|p.is_finite()) && zoom > 0.);
                let position=e.session.graph().nodes[&get].position;
                e.save()?;
                let doc=Document::open_with(&blueprint_infrastructure::storage::Disk, &source)?;
                e.install_document(doc,Some(index))?;
                assert_eq!(std::fs::read(&source)?,initial);
                assert_eq!(e.session.graph().nodes[&get].position,position);
                assert!(e.session.graph().links.contains(&link));
                assert_eq!(style::variable_get_name(&e.session.graph().nodes[&get]),Some("count"));
                assert_eq!(style::pin_at(&e.session.graph().nodes[&get],pin_offset(&e.session.graph().nodes[&get],0,true)),Some((true,0)));
                for check in [true,false] {
                    e.execute(check,cx);
                    anyhow::ensure!(e.session.job.is_some(),"Cargo did not start: {}",e.status);
                    let deadline=Instant::now()+Duration::from_secs(80);
                    while e.session.job.is_some() {
                        e.poll_jobs(cx);
                        anyhow::ensure!(Instant::now()<deadline,"Cargo timed out");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    if check {
                        assert_eq!(e.session.checks.cargo,crate::gpui_editor::checks::Phase::Passed);
                    } else {
                        assert!(e.console.contains("12|true|sample|3") && e.console.contains("exit code: 0"),"{}",e.console);
                    }
                }
                assert_eq!(std::fs::read(&source)?,initial);
                // Detached test Get cards in memory exercise exact palette and
                // both existing special glyphs without changing saved source.
                for (i,(name,ty,expected,collection,mutable)) in [
                    ("enabled","bool",crate::gpui_editor::pin_palette::BOOLEAN,false,false),
                    ("stored_title","::std::string::String",crate::gpui_editor::pin_palette::STRING,false,false),
                    ("items","::std::vec::Vec<i64>",crate::gpui_editor::pin_palette::INTEGER,true,false),
                    ("borrowed_value","&mut i64",crate::gpui_editor::pin_palette::INTEGER,false,true),
                ].into_iter().enumerate() {
                    let id=e.session.fixture_graph_mut().place(variable_get_test_node(name,ty)?,[35.,210.+46.*i as f32])?;
                    assert_eq!(style::variable_get_name(&e.session.graph().nodes[&id]),Some(name));
                    let inferred=e.graph_pin_types();
                    let view=PinViews::new(e,&inferred).get(Pin{node:id,slot:0},true).context("fixture Get")?;
                    assert_eq!(view.tone.map(|t|t.rgb),Some(expected));
                    assert_eq!(view.tone.is_some_and(|t|t.collection),collection);
                    assert_eq!(view.mutable_borrow.is_some(),mutable);
                    assert!(variable_tooltip(name,&view).starts_with(name));
                }
                e.pan=[120.,25.];
                e.zoom=1.;
                cx.notify();
                Ok((get,link))
            })??;
            for zoom in [1.,0.65] {
                handle.update(cx, |e,_,cx|{ e.zoom=zoom; cx.notify(); })?;
                window.update(cx, |_,w,cx|w.draw(cx).clear(cx))?;
                handle.update(cx, |e,_,_| {
                    let wire=wire_geometry(e.session.graph(),None);
                    assert!(wire.connected_pins.contains(&(true,link.from)));
                    let anchor=pin_offset(&e.session.graph().nodes[&get],0,true);
                    assert!(wire.wires.iter().any(|w|w.curve.0[0]==anchor));
                })?;
            }
            Ok(())
        }
    )
}

#[test]
fn variable_set_groups_existing_exec_and_value_ports_without_a_data_output() -> Result<()> {
    use crate::graph::LocalBinding;
    let set = Symbol::Value { name: "count".into(), ty: Some("i64".into()), mutable: true }.template(true)?;
    let mut declaration = Node::new(Kind::RustLet);
    declaration.local_binding = Some(LocalBinding::Named {
        name: "caption".into(), rust_type: "::std::string::String".into(), mutable: true, by_ref: false,
    });
    for (node, name) in [(&set, "count"), (&declaration, "caption")] {
        assert_eq!(style::variable_set_name(node), Some(name));
        assert_eq!(node.pin_count(false),2);
        assert_eq!(node.pin_count(true),1);
        assert_eq!(node.pin(0,true).context("output")?.1, Signal::Flow);
        let [width,height]=node_size(node);
        let a=pin_offset(node,0,false);
        let b=pin_offset(node,0,true);
        let value=pin_offset(node,1,false);
        assert_eq!(a[1],b[1]);
        assert_eq!(a[0],value[0]);
        assert!(a[1]<value[1] && value[1]<height);
        assert_eq!(style::pin_at(node,a),Some((false,0)));
        assert_eq!(style::pin_at(node,b),Some((true,0)));
        assert_eq!(style::pin_at(node,value),Some((false,1)));
        assert_eq!(style::pin_at(node,[width/2.,a[1]]),None);
        assert_eq!(style::pin_at(node,[width/2.,value[1]]),None);
        assert_eq!(style::pin_at(node,[width-4.,value[1]]),None);
        assert_eq!(style::variable_set_socket(node,1,true),None);
        assert!(!style::shows_value_footer(node));
    }
    assert_eq!(style::variable_set_name(&Node::field_set("amount","i64")),None);
    assert_eq!(style::variable_set_name(&Node::new(Kind::SetMembers)),None);
    assert_eq!(style::variable_set_name(&Node::new(Kind::RustLetElse)),None);
    assert_eq!(style::variable_set_name(&variable_get_test_node("count","i64")?),None);
    Ok(())
}
