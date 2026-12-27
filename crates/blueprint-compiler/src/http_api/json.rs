use std::{collections::BTreeSet, fmt::Write};

use crate::{
    compiler::{Values, missing_input},
    graph::{JsonFieldType, Kind, Node, Pin},
};
use anyhow::{Context, Result, ensure};

pub fn expression(values: &Values<'_>, pin: Pin, node: &Node) -> Result<String> {
    let id = pin.node;
    let mut keys = BTreeSet::new();
    for field in &node.json_fields {
        ensure!(
            keys.insert(&field.name),
            "Duplicate JSON field {:?} on node #{}",
            field.name,
            id.0
        );
    }
    let required = |slot| {
        values
            .input(Pin { node: id, slot })?
            .with_context(|| missing_input(node, id, slot))
    };
    match node.kind {
        Kind::HttpJsonObject => {
            let mut code = String::from("serde_json::json!({");
            for (slot, field) in node.json_fields.iter().enumerate() {
                let value = required(slot)?;
                write!(code, "\n    {:?}: {value},", field.name)?;
            }
            code.push_str("\n})");
            Ok(code)
        }
        Kind::HttpJsonRead => {
            let input = required(0)?;
            let in_handler = values.request.is_some();
            let invalid_object = error_return(in_handler, "Expected a JSON object");
            let mut code = format!(
                concat!(
                    "{{\n    let json = match serde_json::from_str::<serde_json::Value>(&({}).to_string()) {{\n",
                    "        Ok(value) if value.is_object() => value,\n",
                    "        _ => {},\n",
                    "    }};\n"
                ),
                input, invalid_object
            );
            for (slot, field) in node.json_fields.iter().enumerate() {
                let key = &field.name;
                let extract = field.kind.extraction();
                let error =
                    error_return(in_handler, &format!("Missing or invalid JSON field: {key}"));
                writeln!(
                    code,
                    concat!(
                        "    let Some(field_{}) = json.get({:?}).{} else {{\n",
                        "        {};\n",
                        "    }};"
                    ),
                    slot, key, extract, error
                )?;
            }
            code.push_str("    (");
            for slot in 0..node.json_fields.len() {
                write!(code, "field_{slot},")?;
            }
            code.push_str(")\n}");
            Ok(code)
        }
        _ => anyhow::bail!("Unsupported JSON node"),
    }
}

pub fn reference(pin: Pin, node: &Node) -> String {
    let base = format!("v{}.{}", pin.node.0, pin.slot);
    match node.json_fields.get(pin.slot).map(|field| field.kind) {
        Some(JsonFieldType::Text) => format!("{base}.as_str()"),
        Some(JsonFieldType::Json | JsonFieldType::Object | JsonFieldType::Array) => {
            format!("{base}.clone()")
        }
        Some(JsonFieldType::Integer | JsonFieldType::Number | JsonFieldType::Boolean) | None => {
            base
        }
    }
}

fn error_return(in_handler: bool, message: &str) -> String {
    if in_handler {
        format!("return (axum::http::StatusCode::BAD_REQUEST, {message:?}).into_response()")
    } else {
        format!("return Err({message:?}.into())")
    }
}
