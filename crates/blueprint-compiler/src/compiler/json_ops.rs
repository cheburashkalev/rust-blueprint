use super::missing_input;
use crate::graph::{JsonOp as J, Node, NodeId};
use anyhow::{Context, Result};

// Checked nodes produce (value, success). Read-only operations borrow their
// inputs; updates return a new object or array so other wires keep their value.
pub(super) fn expression(
    op: J,
    node: &Node,
    id: NodeId,
    input: impl Fn(usize) -> Result<Option<String>>,
) -> Result<String> {
    let required = |slot| input(slot)?.with_context(|| missing_input(node, id, slot));
    let key = || -> Result<String> {
        Ok(match input(1)? {
            Some(key) => format!("AsRef::<str>::as_ref(&({key}))"),
            None => format!("{:?}", node.value),
        })
    };
    let checked = |option: String| {
        format!(
            "match {option} {{ Some(value) => (value, true), None => (Default::default(), false) }}"
        )
    };
    Ok(match op {
        J::Null => "serde_json::Value::Null".into(),
        J::Object => "serde_json::json!({})".into(),
        J::Array => "serde_json::json!([])".into(),
        J::Wrap => format!("serde_json::json!(({}))", required(0)?),
        J::Decode => checked(format!(
            "serde_json::from_str::<serde_json::Value>(&({})).ok()",
            required(0)?
        )),
        J::Encode => format!("({}).to_string()", required(0)?),
        J::Pretty => format!("format!(\"{{:#}}\", {})", required(0)?),
        J::IsNull => format!("({}).is_null()", required(0)?),
        J::Type => format!(
            "match &({}) {{ serde_json::Value::Null => \"null\", serde_json::Value::Bool(_) => \"boolean\", serde_json::Value::Number(_) => \"number\", serde_json::Value::String(_) => \"string\", serde_json::Value::Array(_) => \"array\", serde_json::Value::Object(_) => \"object\" }}",
            required(0)?
        ),
        J::Has => format!("({}).get({}).is_some()", required(0)?, key()?),
        J::Get(ty) => checked(format!(
            "({}).get({}).{}",
            required(0)?,
            key()?,
            ty.extraction()
        )),
        J::As(ty) => checked(format!("Some(&({})).{}", required(0)?, ty.extraction())),
        J::Keys => checked(format!(
            "({}).as_object().map(|map| serde_json::Value::Array(map.keys().cloned().map(serde_json::Value::String).collect()))",
            required(0)?
        )),
        J::Length => checked(format!(
            "({}).as_array().map(|array| array.len() as i64)",
            required(0)?
        )),
        J::At => checked(format!(
            "match (({}).as_array(), usize::try_from({}).ok()) {{ (Some(array), Some(index)) => array.get(index).cloned(), _ => None }}",
            required(0)?,
            required(1)?
        )),
        J::Set => format!(
            "match (({}).as_object().cloned(), {}, serde_json::json!(({}))) {{ (Some(mut map), key, value) => {{ map.insert(key.to_owned(), value); (serde_json::Value::Object(map), true) }}, _ => (serde_json::Value::Null, false) }}",
            required(0)?,
            key()?,
            required(2)?
        ),
        J::Remove => format!(
            "match (({}).as_object().cloned(), {}) {{ (Some(mut map), key) => {{ let removed = map.remove(key).is_some(); (serde_json::Value::Object(map), removed) }}, _ => (serde_json::Value::Null, false) }}",
            required(0)?,
            key()?
        ),
        J::Merge => format!(
            "match (({}).as_object().cloned(), ({}).as_object(), {}) {{ (Some(mut map), Some(other), overwrite) => {{ for (key, value) in other {{ if overwrite || !map.contains_key(key) {{ map.insert(key.clone(), value.clone()); }} }} (serde_json::Value::Object(map), true) }}, _ => (serde_json::Value::Null, false) }}",
            required(0)?,
            required(1)?,
            input(2)?.unwrap_or_else(|| "true".into())
        ),
        J::Append => format!(
            "match (({}).as_array().cloned(), serde_json::json!(({}))) {{ (Some(mut array), item) => {{ array.push(item); (serde_json::Value::Array(array), true) }}, _ => (serde_json::Value::Null, false) }}",
            required(0)?,
            required(1)?
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Graph, JsonFieldType as T, Kind, Link, Pin};
    use std::fs;

    fn node(graph: &mut Graph, kind: Kind, inputs: &[(usize, Pin)]) -> Result<Pin> {
        let id = graph.add(kind, [0.; 2])?;
        for &(slot, from) in inputs {
            graph.connect(Link {
                from,
                to: Pin { node: id, slot },
            })?;
        }
        Ok(Pin { node: id, slot: 0 })
    }

    fn literal(graph: &mut Graph, kind: Kind, value: &str) -> Result<Pin> {
        let output = node(graph, kind, &[])?;
        graph
            .nodes
            .get_mut(&output.node)
            .context("Missing literal")?
            .value = value.into();
        Ok(output)
    }

    #[test]
    fn generated_json_graph_round_trips_and_reports_invalid_inputs() -> Result<()> {
        let mut g = Graph::empty();
        let text = literal(&mut g, Kind::Text, r#"{"price":1.75,"items":[null,true]}"#)?;
        let json = node(&mut g, Kind::JsonOp(J::Decode), &[(0, text)])?;
        let name = literal(&mut g, Kind::Text, "price")?;
        let price = node(
            &mut g,
            Kind::JsonOp(J::Get(T::Number)),
            &[(0, json), (1, name)],
        )?;
        let missing = node(&mut g, Kind::JsonOp(J::Get(T::Json)), &[(0, json)])?;
        let wrong_type = node(
            &mut g,
            Kind::JsonOp(J::Get(T::Text)),
            &[(0, json), (1, name)],
        )?;
        let items = literal(&mut g, Kind::Text, "items")?;
        let array = node(
            &mut g,
            Kind::JsonOp(J::Get(T::Array)),
            &[(0, json), (1, items)],
        )?;
        let zero = literal(&mut g, Kind::Integer, "0")?;
        let item = node(&mut g, Kind::JsonOp(J::At), &[(0, array), (1, zero)])?;
        let null = node(&mut g, Kind::JsonOp(J::IsNull), &[(0, item)])?;
        let minus = literal(&mut g, Kind::Integer, "-1")?;
        let out_of_bounds = node(&mut g, Kind::JsonOp(J::At), &[(0, array), (1, minus)])?;
        let longer = node(&mut g, Kind::JsonOp(J::Append), &[(0, array), (1, price)])?;
        let count = node(&mut g, Kind::JsonOp(J::Length), &[(0, longer)])?;
        let object = node(&mut g, Kind::JsonOp(J::Object), &[])?;
        let updated = node(
            &mut g,
            Kind::JsonOp(J::Set),
            &[(0, object), (1, name), (2, longer)],
        )?;
        let keep = literal(&mut g, Kind::Boolean, "false")?;
        let merged = node(
            &mut g,
            Kind::JsonOp(J::Merge),
            &[(0, json), (1, updated), (2, keep)],
        )?;
        let removed = node(&mut g, Kind::JsonOp(J::Remove), &[(0, merged), (1, items)])?;
        let encoded = node(&mut g, Kind::JsonOp(J::Encode), &[(0, removed)])?;
        let keys = node(&mut g, Kind::JsonOp(J::Keys), &[(0, removed)])?;
        let invalid = literal(&mut g, Kind::Text, "{broken")?;
        let failed = node(&mut g, Kind::JsonOp(J::Decode), &[(0, invalid)])?;
        let pretty = node(&mut g, Kind::JsonOp(J::Pretty), &[(0, removed)])?;
        let reparsed = node(&mut g, Kind::JsonOp(J::Decode), &[(0, pretty)])?;
        let type_name = node(&mut g, Kind::JsonOp(J::Type), &[(0, reparsed)])?;
        let null_text = literal(&mut g, Kind::Text, "null")?;
        let null_root = node(&mut g, Kind::JsonOp(J::Decode), &[(0, null_text)])?;
        let success = |pin: Pin| Pin { slot: 1, ..pin };
        let mut exec = Pin {
            node: NodeId(0),
            slot: 0,
        };
        for output in [
            price,
            success(price),
            success(missing),
            success(wrong_type),
            null,
            success(item),
            success(out_of_bounds),
            count,
            encoded,
            keys,
            success(failed),
            type_name,
            success(null_root),
        ] {
            exec = node(&mut g, Kind::Print, &[(0, exec), (1, output)])?;
        }
        let copy: Graph = serde_json::from_slice(&serde_json::to_vec(&g)?)?;
        assert_eq!(g, copy);
        let code = crate::compiler::generate(&copy)?;
        let dir = tempfile::tempdir()?;
        fs::create_dir(dir.path().join("src"))?;
        fs::write(dir.path().join("src/main.rs"), code)?;
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname='json_graph'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nserde_json='1'\n",
        )?;
        let result = std::process::Command::new("cargo")
            .args(["run", "--quiet", "--offline"])
            .env("CARGO_TARGET_DIR", dir.path().join("target"))
            .current_dir(dir.path())
            .output()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            String::from_utf8(result.stdout)?
                .lines()
                .collect::<Vec<_>>(),
            [
                "1.75",
                "true",
                "false",
                "false",
                "true",
                "true",
                "false",
                "3",
                r#"{"price":1.75}"#,
                r#"["price"]"#,
                "false",
                "object",
                "true"
            ]
        );
        Ok(())
    }
}
