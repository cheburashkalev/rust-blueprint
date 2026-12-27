use std::{collections::BTreeSet, fmt::Write};

use anyhow::{Context, Result, ensure};

use super::{graph::routes, json};
use crate::{
    compiler::{CompilerExtension, Effect, Flow, Statement, Values, missing_input},
    graph::{Kind, Node, NodeId, Pin, ResponseFormat},
};

fn emit(flow: &Flow<'_>, start: NodeId, code: &mut String) -> Result<()> {
    code.push_str("use axum::response::IntoResponse;\n\n");
    for (id, _, _) in routes(flow.graph) {
        if flow.outputs.contains_key(&Pin { node: id, slot: 2 }) {
            let header = code.len();
            writeln!(
                code,
                "async fn endpoint_{}(_request_body: String) -> axum::response::Response {{",
                id.0
            )?;
            flow.record(header..code.len(), id);
            flow.emit(id, Some(id), code)?;
            code.push_str("}\n\n");
        }
    }

    let header = code.len();
    code.push_str("#[tokio::main]\nasync fn main() -> Result<(), Box<dyn std::error::Error>> {\n");
    flow.record(header..code.len(), start);
    ensure!(
        flow.emit(start, None, code)?,
        "Connect axum::serve to the Start chain"
    );
    code.push_str("    Ok(())\n}\n");
    Ok(())
}

fn check_router(flow: &Flow<'_>, mut router: NodeId) -> Result<()> {
    let mut paths = BTreeSet::new();
    while flow
        .graph
        .nodes
        .get(&router)
        .is_some_and(|node| node.kind == Kind::HttpRegister)
    {
        let route = flow
            .inputs
            .get(&Pin {
                node: router,
                slot: 1,
            })
            .context("Missing route connection")?;
        let node = flow
            .graph
            .nodes
            .get(&route.node)
            .context("Missing route node")?;
        let Kind::HttpRoute(method) = node.kind else {
            anyhow::bail!("Missing HTTP route");
        };
        let path = &node.value;
        ensure!(
            path.starts_with('/')
                && path
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte)),
            "HTTP route #{} needs a static path such as /health",
            route.node.0
        );
        ensure!(
            paths.insert((method, path)),
            "Duplicate HTTP route {} {path}",
            method.label()
        );
        router = flow
            .inputs
            .get(&Pin {
                node: router,
                slot: 0,
            })
            .context("Missing Router connection")?
            .node;
    }
    Ok(())
}

fn response(
    code: &mut String,
    indent: &str,
    (id, node, value, format): (NodeId, &Node, Option<String>, ResponseFormat),
) -> Result<()> {
    let body = value.map_or_else(
        || format!("{:?}", node.value),
        |value| format!("format!(\"{{}}\", {value})"),
    );
    let status = node.http_status.unwrap_or(200);
    ensure!(
        (200..=599).contains(&status),
        "HTTP response #{} needs a status between 200 and 599",
        id.0
    );
    writeln!(
        code,
        "{indent}(\n{indent}    axum::http::StatusCode::from_u16({status})\n{indent}        .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR),\n{indent}    [(axum::http::header::CONTENT_TYPE, {:?})],\n{indent}    {body},\n{indent}).into_response()",
        format.mime()
    )?;
    Ok(())
}

pub struct HttpCompiler;

impl CompilerExtension for HttpCompiler {
    fn program(&self, flow: &Flow<'_>, start: NodeId, code: &mut String) -> Result<()> {
        if super::graph::needs_server(flow.graph) {
            emit(flow, start, code)
        } else {
            let header = code.len();
            code.push_str("fn main() -> Result<(), Box<dyn std::error::Error>> {\n");
            flow.record(header..code.len(), start);
            flow.emit(start, None, code)?;
            code.push_str("    Ok(())\n}\n");
            Ok(())
        }
    }

    fn endpoint_tail(&self) -> &str {
        "axum::http::StatusCode::NO_CONTENT.into_response()"
    }

    fn statement(&self, context: Statement<'_, '_>) -> Result<Effect> {
        let Statement {
            flow,
            values,
            node,
            id,
            code,
            indent,
        } = context;
        let value = values.connected(Pin { node: id, slot: 1 }, (code, indent))?;
        match node.kind {
            Kind::HttpResponse(format) => {
                ensure!(
                    values.request.is_some(),
                    "HTTP response #{} must be reached from an HTTP route",
                    id.0
                );
                response(code, indent, (id, node, value, format))?;
                Ok(Effect::Terminal)
            }
            Kind::HttpServe => {
                ensure!(
                    values.request.is_none(),
                    "axum::serve belongs in the Start chain"
                );
                let router = value.with_context(|| missing_input(node, id, 1))?;
                let router_pin = flow
                    .inputs
                    .get(&Pin { node: id, slot: 1 })
                    .context("Missing router connection")?;
                check_router(flow, router_pin.node)?;
                let listener = values
                    .connected(Pin { node: id, slot: 2 }, (code, indent))?
                    .with_context(|| missing_input(node, id, 2))?;
                writeln!(
                    code,
                    "{indent}println!(\"HTTP API listening at http://{{}}\", {listener}.local_addr()?);"
                )?;
                let receiver = crate::compiler::emit_shutdown_signal(code, indent, id)?;
                writeln!(
                    code,
                    "{indent}let __rust_blueprint_server_result_{} = tokio::time::timeout(std::time::Duration::from_secs(3), axum::serve({listener}, {router}).with_graceful_shutdown(async move {{\n{indent}    tokio::select! {{\n{indent}        _ = tokio::signal::ctrl_c() => {{}},\n{indent}        _ = {receiver} => {{}},\n{indent}    }}\n{indent}}})).await.unwrap_or_else(|_| {{ eprintln!(\"HTTP request drain exceeded 3 seconds\"); Ok(()) }});",
                    id.0
                )?;
                writeln!(
                    code,
                    "{indent}let __rust_blueprint_shutdown_report_{} = crate::tasks::shutdown_service_tasks(std::time::Duration::from_secs(5));\n{indent}println!(\"Background tasks remaining after shutdown: {{}}\", __rust_blueprint_shutdown_report_{}.remaining);\n{indent}__rust_blueprint_server_result_{}?;",
                    id.0, id.0, id.0
                )?;
                Ok(Effect::EntryAction)
            }
            _ => anyhow::bail!("Node #{} cannot receive execution", id.0),
        }
    }

    fn value(&self, values: &Values<'_>, pin: Pin, node: &Node) -> Result<String> {
        let id = pin.node;
        let required = |slot| {
            values
                .inputs
                .get(&Pin { node: id, slot })
                .map(|pin| pin.node)
                .with_context(|| missing_input(node, id, slot))
        };
        match node.kind {
            Kind::HttpJsonObject | Kind::HttpJsonRead => json::expression(values, pin, node),
            Kind::HttpRoute(_) if pin.slot == 1 => {
                ensure!(
                    values.request == Some(id),
                    "The request body from route #{} is only available in that route",
                    id.0
                );
                Ok("_request_body.as_str()".into())
            }
            Kind::HttpRouter | Kind::HttpRegister | Kind::HttpBind => {
                ensure!(
                    values.request.is_none(),
                    "HTTP node #{} belongs in the Start chain",
                    id.0
                );
                match node.kind {
                    Kind::HttpRouter => Ok("axum::Router::new()".into()),
                    Kind::HttpRegister => {
                        let router = required(0)?.0;
                        let route = required(1)?;
                        let node = values
                            .graph
                            .nodes
                            .get(&route)
                            .context("Missing route node")?;
                        let Kind::HttpRoute(method) = node.kind else {
                            anyhow::bail!("Missing HTTP route");
                        };
                        Ok(format!(
                            "v{router}.route({:?}, axum::routing::on(axum::routing::MethodFilter::{}, endpoint_{}))",
                            node.value,
                            method.label(),
                            route.0
                        ))
                    }
                    Kind::HttpBind => {
                        let port: u16 = node
                            .value
                            .parse()
                            .with_context(|| format!("Invalid listener port on node #{}", id.0))?;
                        Ok(format!(
                            "tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, {port})).await?"
                        ))
                    }
                    _ => anyhow::bail!("Unsupported HTTP value"),
                }
            }
            _ => anyhow::bail!("Node #{} has no value at this pin", id.0),
        }
    }

    fn reference(&self, pin: Pin, node: &Node) -> String {
        if node.kind == Kind::HttpJsonRead {
            json::reference(pin, node)
        } else {
            format!("v{}", pin.node.0)
        }
    }

    fn value_slots(&self, node: &Node) -> usize {
        if node.kind == Kind::HttpRegister {
            1
        } else {
            node.pin_count(false)
        }
    }
}
