use super::{Effect, Statement, emit_shutdown_signal, missing_input};
use crate::graph::{HttpAction, Node, NodeId, Pin, ResponseFormat};
use anyhow::{Context, Result, ensure};
use std::fmt::Write;

pub(super) fn statement(context: Statement<'_, '_>, action: HttpAction) -> Result<Effect> {
    let Statement {
        values,
        node,
        id,
        code,
        indent,
        ..
    } = context;
    let value = if action == HttpAction::CreateServer {
        None
    } else {
        values.inline_or_connected(Pin { node: id, slot: 1 }, (code, indent))?
    };
    let required = || value.as_deref().with_context(|| missing_input(node, id, 1));
    match action {
        HttpAction::CreateServer => writeln!(code, "{indent}let v{} = axum::Router::new();", id.0)?,
        HttpAction::AddRoute(method) => {
            ensure!(
                crate::graph::valid_route_path(&node.value),
                "Invalid route path on node #{}",
                id.0
            );
            syn::parse_str::<syn::Path>(&node.http_handler).context("Choose a handler function")?;
            writeln!(
                code,
                "{indent}let v{} = {}.clone().route({:?}, axum::routing::{}({}));",
                id.0,
                required()?,
                node.value,
                method.label().to_lowercase(),
                node.http_handler
            )?;
        }
        HttpAction::Serve => {
            node.value
                .parse::<std::net::SocketAddr>()
                .context("Enter a server address such as 127.0.0.1:3000")?;
            writeln!(
                code,
                "{indent}let listener = tokio::net::TcpListener::bind({:?}).await?;",
                node.value
            )?;
            writeln!(
                code,
                "{indent}println!(\"Listening on http://{{}}\", listener.local_addr()?);"
            )?;
            let receiver = emit_shutdown_signal(code, indent, id)?;
            let server_result = format!("__rust_blueprint_server_result_{}", id.0);
            let shutdown_report = format!("__rust_blueprint_shutdown_report_{}", id.0);
            writeln!(
                code,
                "{indent}let {server_result} = tokio::time::timeout(std::time::Duration::from_secs(3), axum::serve(listener, {}.clone()).with_graceful_shutdown(async move {{\n{indent}    tokio::select! {{\n{indent}        _ = tokio::signal::ctrl_c() => {{}},\n{indent}        _ = {receiver} => {{}},\n{indent}    }}\n{indent}}})).await.unwrap_or_else(|_| {{ eprintln!(\"HTTP request drain exceeded 3 seconds\"); Ok(()) }});",
                required()?
            )?;
            writeln!(
                code,
                "{indent}let {shutdown_report} = crate::tasks::shutdown_service_tasks(std::time::Duration::from_secs(5));"
            )?;
            writeln!(
                code,
                "{indent}println!(\"Background tasks remaining after shutdown: {{}}\", {shutdown_report}.remaining);"
            )?;
            writeln!(code, "{indent}{server_result}?;\n{indent}Ok(())")?;
            return Ok(Effect::Terminal);
        }
        HttpAction::ReadJson => {
            let bad = "return axum::response::IntoResponse::into_response((axum::http::StatusCode::BAD_REQUEST, \"Invalid JSON request\"))";
            writeln!(
                code,
                "{indent}let json_{}: serde_json::Value = match serde_json::from_str(&{}) {{ Ok(value) => value, Err(_) => {{ {bad}; }} }};",
                id.0,
                required()?
            )?;
            ensure!(!node.json_fields.is_empty(), "Add at least one JSON field");
            for (slot, field) in node.json_fields.iter().enumerate() {
                let access = field.kind.extraction();
                writeln!(
                    code,
                    "{indent}let v{}_{} = match json_{}.get({:?}).{access} {{ Some(value) => value, None => {{ {bad}; }} }};",
                    id.0,
                    slot + 1,
                    id.0,
                    field.name
                )?;
            }
        }
        HttpAction::Respond(format) => {
            let status = node.http_status.unwrap_or(200);
            ensure!(
                (100..=599).contains(&status),
                "HTTP status must be between 100 and 599"
            );
            let body = match format {
                ResponseFormat::Json if node.http_raw_json => format!(
                    "([(axum::http::header::CONTENT_TYPE, \"application/json\")], ({}).to_string())",
                    required()?
                ),
                ResponseFormat::Json => format!("axum::Json({})", required()?),
                ResponseFormat::Text => format!("({}).to_string()", required()?),
            };
            writeln!(
                code,
                "{indent}return axum::response::IntoResponse::into_response((axum::http::StatusCode::from_u16({status}).unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR), {body}));"
            )?;
            return Ok(Effect::Terminal);
        }
        HttpAction::MakeJson => anyhow::bail!("Make JSON is a value node"),
    }
    Ok(Effect::Continue)
}

pub(super) fn object(
    node: &Node,
    id: NodeId,
    input: impl Fn(usize) -> Result<Option<String>>,
) -> Result<String> {
    let mut fields = Vec::new();
    let mut names = std::collections::BTreeSet::new();
    for (slot, field) in node.json_fields.iter().enumerate() {
        ensure!(
            names.insert(&field.name),
            "Duplicate JSON field {}",
            field.name
        );
        let value = input(slot)?.with_context(|| missing_input(node, id, slot))?;
        fields.push(format!("{:?}: {value}", field.name));
    }
    Ok(format!("serde_json::json!({{ {} }})", fields.join(", ")))
}
