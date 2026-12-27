use super::ProjectBundle;
use crate::{
    compiler,
    graph::{Graph, Kind, Link, NodeId, Pin, RustAction},
};
use anyhow::{Context, Result, ensure};
use std::path::{Component, Path};

pub fn plan_function_source(path: &Path, header: &str, graph: Graph) -> Result<ProjectBundle> {
    ensure!(
        path.components().next().is_some()
            && path
                .components()
                .all(|part| matches!(part, Component::Normal(_))),
        "A function asset needs a relative source path"
    );
    let mut compiled = compiler::generate_body_mapped(&graph)?;
    compiled.nodes.shift(1);
    let source = format!("{header} {{\n{}}}\n", compiled.code);
    let functions = super::reverse::Functions::parse(&source)?;
    let function = functions
        .items
        .first()
        .context("Missing template function")?;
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
    let name = path
        .file_name()
        .context("Missing source name")?
        .to_string_lossy();
    let mut plan = ProjectBundle::default();
    plan.insert(path, source.into_bytes());
    plan.insert(
        views.join(format!("{name}.json")),
        serde_json::to_vec(&saved)?,
    );
    Ok(plan)
}

pub(super) fn plan_example(path: &Path, library: bool) -> Result<ProjectBundle> {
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
    graph.notes.insert(
        end,
        if library {
            "Измените имя функции, тип результата и подключённое значение."
        } else {
            "Измените текст или подключите сюда значение для вывода."
        }
        .into(),
    );
    plan_function_source(path, header, graph)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_application_and_library_graphs_include_editing_hints() -> Result<()> {
        for (name, library, expected_note) in [
            (
                "main.rs",
                false,
                "Измените текст или подключите сюда значение для вывода.",
            ),
            (
                "lib.rs",
                true,
                "Измените имя функции, тип результата и подключённое значение.",
            ),
        ] {
            let directory = tempfile::tempdir()?;
            super::super::write_test_bundle(
                directory.path(),
                &plan_example(Path::new(name), library)?,
            )?;
            let sidecar = directory
                .path()
                .join(".rust-blueprint")
                .join(format!("{name}.json"));
            let value: serde_json::Value = serde_json::from_slice(&std::fs::read(sidecar)?)?;
            let graph: Graph = serde_json::from_value(value["views"][0]["graph"].clone())?;
            assert!(graph.notes.values().any(|note| note == expected_note));
        }
        Ok(())
    }
}
