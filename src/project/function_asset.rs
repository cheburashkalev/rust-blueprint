use crate::{
    compiler,
    graph::{Graph, Kind, Link, NodeId, Pin, RustAction},
};
use anyhow::{Context, Result};
use std::{fs, path::Path};

pub(crate) fn write_function_source(path: &Path, header: &str, graph: Graph) -> Result<()> {
    let mut compiled = compiler::generate_body_mapped(&graph)?;
    compiled.nodes.shift(1);
    let source = format!("{header} {{\n{}}}\n", compiled.code);
    let functions = super::reverse::Functions::parse(&source)?;
    let function = functions
        .items
        .first()
        .context("Missing template function")?;
    fs::write(path, &source)?;
    let saved = serde_json::json!({
        "version": 1,
        "views": [{
            "name": function.name, "occurrence": 0, "active": true,
            "source": source[function.item_range.clone()],
            "graph": graph, "canvas": {"pan":[0,0], "zoom":1, "selection":[], "focus_entry":true}, "spans": compiled.nodes,
        }]
    });
    let parent = path.parent().context("Missing source folder")?;
    let views = parent.join(".rust-blueprint");
    fs::create_dir_all(&views)?;
    let name = path
        .file_name()
        .context("Missing source name")?
        .to_string_lossy();
    fs::write(
        views.join(format!("{name}.json")),
        serde_json::to_vec(&saved)?,
    )?;
    Ok(())
}

pub(super) fn write_example(path: &Path, library: bool) -> Result<()> {
    let mut graph = Graph::empty();
    let (action, header) = if library {
        (
            Kind::RustAction(RustAction::FunctionReturn {
                implicit_tail: false,
            }),
            "pub fn greeting() -> &'static str",
        )
    } else {
        (Kind::Print, "fn main()")
    };
    let mut action = crate::graph::Node::new(action);
    if library {
        action.return_type = "&'static str".into();
    }
    let end = graph.place(action, [400., 48.])?;
    let hello = graph.add(Kind::Text, [48., 180.])?;
    graph.connect(Link {
        from: Pin {
            node: NodeId(0),
            slot: 0,
        },
        to: Pin { node: end, slot: 0 },
    })?;
    graph.connect(Link {
        from: Pin {
            node: hello,
            slot: 0,
        },
        to: Pin { node: end, slot: 1 },
    })?;
    write_function_source(path, header, graph)
}
