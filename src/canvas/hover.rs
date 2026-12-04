use eframe::egui;

use super::{Hit, PinHints};
use crate::{
    docs_ui,
    graph::{Graph, Kind, Pin, Signal},
    rust_nodes::standard::StandardLibrary,
};

pub(super) fn show(ui: &mut egui::Ui, graph: &Graph, hit: Hit, hints: &PinHints<'_>) {
    let library = hints.library;
    ui.set_max_width(440.0);
    match hit {
        Hit::Body(id) => {
            if let Some(node) = graph.nodes.get(&id) {
                if let Some(function) = &node.function {
                    docs_ui::function(ui, function, library);
                } else if let Kind::Operator(operator) = node.kind {
                    ui.strong(operator.label());
                } else if let Some(syntax) = &node.syntax {
                    ui.label(egui::RichText::new(&syntax.title).strong().monospace());
                    if !node.value.is_empty() {
                        ui.code(&node.value);
                    }
                } else if !node.value.is_empty() {
                    ui.code(&node.value);
                }
                if node.call_name().is_some() {
                    ui.weak("Double-click to open the definition");
                }
            }
        }
        Hit::Input(pin) => {
            pin_help(ui, graph, (pin, false), library);
            if let Some(link) = graph.links.iter().find(|link| link.to == pin)
                && let Some(ty) = hints.inferred(link.from.node)
                && graph.nodes[&pin.node]
                    .pin(pin.slot, false)
                    .is_some_and(|(_, signal)| signal == Signal::Value)
            {
                ui.label("Connected type");
                docs_ui::type_help(ui, ty, library, None);
            }
        }
        Hit::Output(pin) => {
            if let Some(ty) = hints.inferred(pin.node)
                && graph
                    .nodes
                    .get(&pin.node)
                    .and_then(|node| node.pin(pin.slot, true))
                    .is_some_and(|(_, signal)| signal != Signal::Flow)
            {
                docs_ui::type_help(ui, ty, library, None);
            } else {
                pin_help(ui, graph, (pin, true), library);
            }
        }
        Hit::Background => {}
    }
}

fn pin_help(
    ui: &mut egui::Ui,
    graph: &Graph,
    (pin, output): (Pin, bool),
    library: Option<&StandardLibrary>,
) {
    let Some(node) = graph.nodes.get(&pin.node) else {
        return;
    };
    if let Some((label, Signal::Flow)) = node.pin(pin.slot, output) {
        ui.strong(label);
        ui.label("Execution");
        return;
    }
    if output && let Some(input) = node.entry_input(pin.slot) {
        ui.strong(&input.name);
        if !input.rust_type.is_empty() {
            docs_ui::type_help(ui, &input.rust_type, library, None);
        }
    } else if let Some(function) = &node.function {
        let ty = if output {
            &function.returns
        } else {
            let Some(parameter) = function.parameters.get(pin.slot - node.kind.inputs().len())
            else {
                return;
            };
            ui.strong(&parameter.name);
            if parameter.name == "self" {
                function
                    .path
                    .rsplit_once("::")
                    .map_or(parameter.rust_type.as_str(), |(owner, _)| owner)
            } else {
                &parameter.rust_type
            }
        };
        docs_ui::type_help(
            ui,
            ty,
            library,
            docs_ui::module_for(&function.path, &graph.modules),
        );
    } else if let Some((label, signal)) = node.pin(pin.slot, output) {
        let ty = match signal {
            Signal::Float => "f64",
            Signal::Int => "i64",
            Signal::Bool => "bool",
            Signal::Text => "&str",
            Signal::Flow => "Execution",
            Signal::Json => "serde_json::Value",
            Signal::JsonInput => "JSON text or value",
            Signal::Router => "axum::Router",
            Signal::Route => "HTTP route",
            Signal::Listener => "tokio::net::TcpListener",
            Signal::Value => "Rust value",
            Signal::Rust => label,
        };
        if label != ty {
            ui.strong(label);
        }
        docs_ui::type_help(ui, ty, library, None);
    }
}
