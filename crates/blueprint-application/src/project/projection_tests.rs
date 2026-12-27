use super::*;
use crate::{
    compiler,
    graph::{EntryInput, NodeId},
};
use std::{fs, process::Command};

fn execute(src: &str) -> Result<String> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("main.rs");
    let exe = dir
        .path()
        .join(format!("main{}", std::env::consts::EXE_SUFFIX));
    fs::write(&path, src)?;
    let res = Command::new("rustc")
        .args(["--edition=2024", "-Awarnings"])
        .arg(path)
        .arg("-o")
        .arg(&exe)
        .output()?;
    ensure!(
        res.status.success(),
        "{src}\n{}",
        String::from_utf8_lossy(&res.stderr)
    );
    let result = Command::new(exe).output()?;
    ensure!(result.status.success(), "{src}");
    Ok(String::from_utf8(result.stdout)?.replace('\r', ""))
}
fn p(node: NodeId, slot: usize) -> Pin {
    Pin { node, slot }
}
fn input(ty: &str) -> Graph {
    let mut graph = Graph::empty();
    graph.set_entry_inputs(vec![EntryInput {
        name: "data".into(),
        rust_type: ty.into(),
    }]);
    graph
}
fn split(graph: &mut Graph, pin: Pin, out: bool, f: &Functions) -> Result<NodeId> {
    edit(graph, pin, out, None, f, &[])
        .context("Missing split or recombine action")?
        .apply(graph, pin, out)
}
#[test]
fn bp093_privacy_generics_and_tuple_indices() -> Result<()> {
    let f = Functions::parse(
        "mod a { pub struct Pair<T>(String,pub Vec<T>, pub(super) u8); pub struct Secret { hidden:String, pub ok:bool } }",
    )?;
    let pair = resolve("a::Pair<i64>", None, &f, &[]).context("pair")?;
    assert_eq!(
        pair.fields
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>(),
        ["1", "2"]
    );
    assert_eq!(pair.fields[0].rust_type.replace(' ', ""), "Vec<i64>");
    assert!(pair.make().is_none());
    let outside = resolve("a::Secret", None, &f, &[]).context("secret")?;
    assert_eq!(outside.fields.len(), 1);
    assert_eq!(outside.fields[0].name, "ok");
    assert!(outside.make().is_none());
    let inside = resolve("Secret", None, &f, &["a".into()]).context("inside")?;
    assert_eq!(inside.fields.len(), 2);
    assert!(inside.make().is_some());
    Ok(())
}
#[test]
fn bp093_break_only_moves_requested_field_and_borrows_drop() -> Result<()> {
    for (declaration, ty, argument, borrow) in [
        ("", "Data", "data", false),
        ("", "&Data", "&data", true),
        (
            "impl Drop for Data {fn drop(&mut self){}}",
            "Data",
            "data",
            true,
        ),
    ] {
        let header = format!("struct Data {{ first:String, second:String }} {declaration}");
        let f = Functions::parse(&header)?;
        let mut g = input(ty);
        let pin = p(NodeId(0), 1);
        let id = split(&mut g, pin, true, &f)?;
        assert_eq!(g.nodes[&id].struct_fields[0].borrow, borrow);
        let sink = g.add(Kind::RustBlock, [610., 0.])?;
        g.nodes.get_mut(&sink).context("sink")?.value = format!(
            "let value: {}String = input; println!(\"{{}}\",value);",
            if borrow { "&" } else { "" }
        );
        g.connect(Link {
            from: p(NodeId(0), 0),
            to: p(sink, 0),
        })?;
        g.connect(Link {
            from: p(id, 0),
            to: p(sink, 1),
        })?;
        let body = compiler::generate_body(&g)?;
        assert!(!body.contains(".second"), "{body}");
        let src = format!(
            r#"{header}
        fn show(data:{ty}) {{ {body} println!("{{}}",data.second); }}
        fn main() {{ let data=Data{{first:"one".into(),second:"two".into()}}; show({argument}); }}"#
        );
        assert_eq!(execute(&src)?, "one\ntwo\n");
        let saved = g.clone();
        assert!(split(&mut g, pin, true, &f).is_err());
        assert_eq!(saved, g);
    }
    Ok(())
}
#[test]
fn bp093_split_recombine_both_directions_survive_reload() -> Result<()> {
    let f = Functions::parse("struct Data { a:i64, b:bool } struct Pair(i64,bool);")?;
    for (ty, access) in [
        ("(i64,)", "0"),
        ("(i64,bool)", "0"),
        ("Pair", "0"),
        ("Data", "a"),
    ] {
        let mut g = input(ty);
        let src = p(NodeId(0), 1);
        let before = g.clone();
        let id = split(&mut g, src, true, &f)?;
        assert_eq!(g.nodes[&id].struct_fields[0].name, access);
        let mut g: Graph = serde_json::from_str(&serde_json::to_string(&g)?)?;
        split(&mut g, src, true, &f)?;
        assert_eq!(before, g);
        let id = split(&mut g, src, true, &f)?;
        g.links.clear();
        let target = p(id, 0);
        let before = g.clone();
        let make = split(&mut g, target, false, &f)?;
        let mut g: Graph = serde_json::from_str(&serde_json::to_string(&g)?)?;
        split(&mut g, target, false, &f)?;
        assert_eq!(g, before);
        assert_eq!(split(&mut g, target, false, &f)?, make);
        let node = g.nodes.get_mut(&make).context("make")?;
        node.set_default(0, Some("42_i64".into()))?;
        if node.pin_count(false) > 1 {
            node.set_default(1, Some("true".into()))?;
        }
        assert!(split(&mut g, target, false, &f).is_err());
        let print = g.add(Kind::Print, [700., 40.])?;
        g.connect(Link {
            from: p(NodeId(0), 0),
            to: p(print, 0),
        })?;
        g.connect(Link {
            from: p(id, 0),
            to: p(print, 1),
        })?;
        let src = format!(
            "struct Data {{ a:i64, b:bool }} struct Pair(i64,bool); fn main() {{\n{}}}",
            compiler::generate_body(&g)?
        );
        assert_eq!(execute(&src)?, "42\n");
        let mut source = src;
        let mut previous = None;
        for _ in 0..2 {
            let f = Functions::parse(&source)?;
            let main = f
                .items
                .iter()
                .find(|item| item.name == "main")
                .context("main")?;
            let imported = main.graph(&source)?;
            let counts = (imported.nodes.len(), imported.links.len());
            if let Some(old) = previous.replace(counts) {
                assert_eq!(old, counts, "{source}");
            }
            source = main.replace_body(&source, &imported)?;
            assert_eq!(execute(&source)?, "42\n");
        }
    }
    Ok(())
}
