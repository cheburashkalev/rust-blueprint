use anyhow::Result;

use anyhow::Context;
use blueprint_domain::graph::*;

fn typed(graph: &mut Graph, expression: &str, ty: &str) -> Result<Pin> {
    let mut node = Node::new(blueprint_domain::graph::Kind::RustSyntax);
    node.syntax = Some(blueprint_domain::graph::RustSyntax {
        title: "Fixture expression".into(),
        rust_type: Some(ty.into()),
        fragments: vec![expression.into()],
        inputs: Vec::new(),
        input_types: Vec::new(),
        variadic: None,
    });
    Ok(Pin {
        node: graph.place(node, [0., 0.])?,
        slot: 0,
    })
}

#[test]
fn slice_contains_autoderef_binds_the_element_for_wires_and_compiles() -> Result<()> {
    use blueprint_domain::graph::Kind;
    let mut graph = Graph::demo();
    let mut method = Node::call(blueprint_domain::rust_nodes::standard::slice_contains());
    method.kind = Kind::RustCall;
    for ty in ["Vec<i64>", "&std::vec::Vec<i64>", "&[i64]", "[i64; 2]"] {
        assert_eq!(
            OutputType::resolved(ty)
                .context("receiver")?
                .input_on(&method),
            Some((0, "self"))
        );
    }
    for ty in [
        "other::Vec<i64>",
        "String",
        "std::collections::VecDeque<i64>",
    ] {
        assert_eq!(
            OutputType::resolved(ty)
                .context("receiver")?
                .input_on(&method),
            None
        );
    }
    let source = typed(&mut graph, "vec![1_i64, 2]", "Vec<i64>")?;
    let correct = typed(&mut graph, "&2_i64", "&i64")?;
    let wrong = typed(&mut graph, "&2_u8", "&u8")?;
    let method = graph.place(method, [0., 0.])?;
    graph.connect(Link {
        from: source,
        to: Pin {
            node: method,
            slot: 0,
        },
    })?;
    assert_eq!(
        graph.inferred_pins()?.label(
            Pin {
                node: method,
                slot: 1
            },
            false
        ),
        Some("&i64")
    );
    assert!(
        graph
            .connect(Link {
                from: wrong,
                to: Pin {
                    node: method,
                    slot: 1
                }
            })
            .is_err()
    );
    graph.connect(Link {
        from: correct,
        to: Pin {
            node: method,
            slot: 1,
        },
    })?;
    graph.connect(Link {
        from: Pin {
            node: method,
            slot: 0,
        },
        to: Pin {
            node: NodeId(4),
            slot: 1,
        },
    })?;
    let vector_slice = blueprint_domain::rust_nodes::RustFunction::from_signature(
        "std::vec::Vec::as_slice".to_owned(),
        &syn::parse_quote!(fn as_slice(&self) -> &[T]),
    )
    .context("as_slice signature")?;
    let mut slice = Node::call(vector_slice);
    slice.kind = Kind::RustCall;
    let slice = graph.place(slice, [0., 0.])?;
    graph.connect(Link {
        from: source,
        to: Pin {
            node: slice,
            slot: 0,
        },
    })?;
    graph.connect(Link {
        from: Pin {
            node: slice,
            slot: 0,
        },
        to: Pin {
            node: method,
            slot: 0,
        },
    })?;
    assert_eq!(
        graph.inferred_pins()?.label(
            Pin {
                node: slice,
                slot: 0
            },
            true
        ),
        Some("&[i64]")
    );
    let source = blueprint_compiler::generate(&graph)?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    let exe = dir
        .path()
        .join(if cfg!(windows) { "test.exe" } else { "test" });
    std::fs::write(&path, &source)?;
    let build = std::process::Command::new("rustc")
        .arg(&path)
        .arg("-o")
        .arg(&exe)
        .output()?;
    assert!(
        build.status.success(),
        "{source}\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let result = std::process::Command::new(exe).output()?;
    assert!(result.status.success());
    assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "true");
    Ok(())
}
