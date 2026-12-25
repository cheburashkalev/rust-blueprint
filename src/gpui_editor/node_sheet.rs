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
fn data_wires_and_pins_share_types_and_change_when_rewired() -> Result<()> {
    use crate::gpui_editor::{pin_display::PinView, pin_palette};
    let mut graph = Graph::empty();
    graph.set_entry_inputs(vec![
        EntryInput { name: "small".into(), rust_type: "i32".into() },
        EntryInput { name: "large".into(), rust_type: "i64".into() },
    ]);
    let select = graph.add(Kind::Select, [240., 0.])?;
    let print = graph.add(Kind::Print, [480., 0.])?;
    let from = Pin { node: select, slot: 0 };
    graph.connect(Link { from, to: Pin { node: print, slot: 1 } })?;
    for (slot, rgb) in [(1, pin_palette::INT), (2, pin_palette::INT64)] {
        graph.connect(Link {
            from: Pin { node: NodeId(0), slot },
            to: Pin { node: select, slot: 1 },
        })?;
        let labels = graph.inferred_pins()?;
        let view = PinView::new(&graph.nodes[&select], 0, true, labels.label(from, true)).context("Select output")?;
        assert_eq!(view.tone.map(|tone| tone.rgb), Some(rgb));
        let geometry = wire_geometry(&graph, None);
        assert_eq!(geometry.wires.len(), 2);
        assert!(geometry.wires.iter().all(|wire| wire.2 == rgb));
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
    assert_eq!(view(&graph, destination, false)?, ("u64".into(), Some(pin_palette::INT64)));
    assert_eq!(view(&graph, destination, true)?, ("Duration".into(), None));
    assert_eq!(graph.nodes[&call].default_at(0), Some("300"));
    let inline_code = crate::compiler::generate_body(&graph)?;
    assert!(inline_code.contains("::from_millis") && inline_code.contains("300"));

    let signed = Pin { node: NodeId(0), slot: 2 };
    assert!(graph.connect(Link { from: signed, to: destination }).is_err());
    graph.connect(Link { from: source, to: destination })?;
    let saved = serde_json::to_string(&graph)?;
    let reopened: Graph = serde_json::from_str(&saved)?;
    assert_eq!(view(&reopened, source, true)?, ("u64".into(), Some(pin_palette::INT64)));
    assert_eq!(view(&reopened, destination, false)?, view(&reopened, source, true)?);
    assert_eq!(view(&reopened, destination, true)?, ("Duration".into(), None));
    assert_eq!(wire_geometry(&reopened, None).wires.last().map(|wire| wire.2), Some(pin_palette::INT64));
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
    for rgb in [BOOLEAN, BYTE, INT, INT64, FLOAT, STRING, CHAR, STR] {
        let tone = Tone { rgb, collection: false };
        for (highlight, background) in [(false, BODY), (true, HIGHLIGHT)] {
            let text = tone.label_rgb(highlight);
            let ratio = (luminance(text) + 0.05) / (luminance(background) + 0.05);
            assert!(ratio >= 4.5, "{rgb:06x} / {text:06x}: {ratio}");
        }
    }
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
    assert_eq!(geometry.wires[1].2, style::DIM_WIRE);
    assert_eq!(geometry.wires[0].2, color(Signal::Flow));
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
        let doc = super::super::Document::open(&path)?;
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
        let doc = super::super::Document::open(&path)?;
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
        let doc = super::super::Document::open(&path)?;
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
                    e.node_issues.clear();
                    e.node_issues.insert(NodeId(7), "Missing input".into());
                    e.selected = Some(NodeId(1));
                    e.zoom = zoom;
                    e.canvas_state.selection.extend([NodeId(1), NodeId(2)]);
                    e.pan = [(1320. - 1036. * zoom) / 2., (708. - 570. * zoom) / 2.];
                    if fields || partial || searching {
                        e.function = 0;
                        e.document = document;
                        e.reveal_pane(super::super::dock::Pane::Blueprint);
                        e.node_issues.clear();
                    }
                    if let Some(problem) = problem {
                        e.problems = vec![problem];
                        e.refresh_node_issues();
                        e.canvas_state.selection.clear();
                        e.selected = e
                            .graph
                            .nodes
                            .iter()
                            .find(|(_, node)| node.local_binding.is_some())
                            .map(|(id, _)| *id);
                        if partial {
                            e.selected = e
                                .graph
                                .nodes
                                .iter()
                                .find(|(_, n)| n.kind == Kind::BreakStruct)
                                .map(|(id, _)| *id);
                            assert_eq!(e.moved_fields.len(), 1);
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
                        (e.pan, e.zoom) = super::super::layout::fit(&e.graph, [730., 700.]);
                    } else if promotion || fields {
                        e.selected = None;
                        e.canvas_state.selection.clear();
                        e.pan = [90., 85.];
                    }
                    if fixing {
                        e.settings.right_width = 390.;
                        e.reveal_pane(super::super::dock::Pane::Details);
                        (e.pan, e.zoom) = super::super::layout::fit(&e.graph, [660., 700.]);
                        let result = e.select_outline_type("Entry", cx);
                        e.report(result);
                    }
                    if generic || conversions || cases || sequence || lookup {
                        e.canvas_state.selection.clear();
                        e.node_issues.clear();
                        e.settings.right_width = if cases { 390. } else { 330. };
                        e.reveal_pane(super::super::dock::Pane::Details);
                        (e.pan, e.zoom) = super::super::layout::fit(
                            &e.graph,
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
                        e.node_issues.clear();
                        e.pan = [90., 245.];
                        e.zoom = 1.;
                    })?;
                }
                if let Some((project, target, doc)) = workspace {
                    handle.update(cx, |e, w, cx| -> Result<()> {
                        w.focus(&e.focus, cx);
                        e.project = Some(project);
                        e.target = Some(target);
                        e.install_document(doc, Some(0))?;
                        e.reveal_pane(super::super::dock::Pane::Blueprint);
                        if extracting {
                            let doc = e.document.as_ref().context("doc")?;
                            let spans = doc.source_spans(0, &e.graph)?;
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
                            (e.pan, e.zoom) = super::super::layout::fit(&e.graph, [1040., 640.]);
                            return Ok(());
                        }
                        if diagnosing {
                            e.settings.bottom_height = 345.;
                        }
                        e.execute(true, cx);
                        e.show_tab(super::super::Tab::Problems);
                        (e.pan, e.zoom) = super::super::layout::fit(&e.graph, [1050., 450.]);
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
                        let start = e.graph.clone();
                        let pointer = e.canvas_state.origin.get() + point(px(340.), px(420.));
                        let offer = |e: &mut Editor| -> Result<()> {
                            e.start_wire(src, true, false, false, pointer);
                            assert_eq!(e.wire_preview(dst, false)?, "Choose explicit conversion…");
                            e.complete_wire(dst, false);
                            assert!(e.canvas_state.wire_menu.is_some());
                            assert_eq!(e.graph, start);
                            Ok(())
                        };
                        offer(e)?;
                        e.clear_wire();
                        assert_eq!(e.graph, start);
                        offer(e)?;
                        e.apply_adapter()?;
                        let changed = e.graph.clone();
                        assert_eq!(changed.nodes.len(), 4);
                        assert_eq!(changed.nodes[&NodeId(3)].default_at(1), Some("0"));
                        e.history(false);
                        assert_eq!(e.graph, start);
                        e.history(true);
                        assert_eq!(e.graph, changed);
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
                        let links = e
                            .graph
                            .links
                            .iter()
                            .copied()
                            .filter(|l| l.to.node == result.node && l.to.slot != 0)
                            .collect::<Vec<_>>();
                        assert_eq!(links.len(), 2);
                        for wire in links {
                            e.disconnect_wire(wire);
                        }
                        assert_eq!(e.graph.inferred_pins()?.label(result, true), None);
                        e.history(false);
                        assert_eq!(e.graph.inferred_pins()?.label(result, true), Some("i64"));
                        e.history(true);
                        assert_eq!(e.graph.inferred_pins()?.label(result, true), None);
                        e.history(false);
                        e.history(false);
                        e.selected = Some(result.node);
                        assert_eq!(e.graph.links.len(), 5);
                        Ok(())
                    })??;
                }
                gpui::AnyWindowHandle::from(handle).update(cx, |_, w, cx| w.draw(cx).clear(cx))?;
                assert_eq!(
                    handle.read(cx)?.graph.nodes.len(),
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
