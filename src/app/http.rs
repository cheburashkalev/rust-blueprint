use super::{Editor, extensions, panel_ui::PropertyFilter};
use crate::graph::{HttpAction, HttpMethod, JsonFieldEdit, Kind, Node, ResponseFormat};
use eframe::egui;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HttpCanvas {
    Server,
    Handler,
}

impl HttpCanvas {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Server => "HTTP server",
            Self::Handler => "HTTP handler",
        }
    }

    pub(super) fn nodes(self) -> &'static [Kind] {
        use HttpAction::*;
        match self {
            Self::Server => &[
                Kind::HttpAction(CreateServer),
                Kind::HttpAction(AddRoute(HttpMethod::Get)),
                Kind::HttpAction(Serve),
            ],
            Self::Handler => &[
                Kind::HttpAction(ReadJson),
                Kind::HttpAction(MakeJson),
                Kind::HttpAction(Respond(ResponseFormat::Json)),
            ],
        }
    }
}

impl Editor {
    pub(super) fn is_http_project(&self) -> bool {
        self.cargo_project.as_ref().is_some_and(|cargo| {
            cargo.packages().iter().any(|p| {
                Some(p.manifest_path.as_path()) == cargo.selected_manifest() && p.is_http_api()
            })
        })
    }

    pub(super) fn http_canvas(&self) -> Option<HttpCanvas> {
        if !self.is_http_project() {
            return None;
        }
        match self.rust_files.function_name()? {
            "main" => Some(HttpCanvas::Server),
            name if self
                .rust_files
                .current_functions()
                .iter()
                .find(|f| f.name == name)
                .and_then(|f| f.local_call())
                .is_some_and(|f| {
                    !f.method && f.returns.starts_with("impl std::future::Future")
                }) =>
            {
                Some(HttpCanvas::Handler)
            }
            _ => None,
        }
    }
}

pub(super) fn fields(
    ui: &mut egui::Ui,
    node: &mut Node,
    action: HttpAction,
    handlers: &[String],
    filter: &PropertyFilter<'_>,
) -> Option<JsonFieldEdit> {
    match action {
        HttpAction::AddRoute(method) => {
            filter.row(ui, "Method", |ui| {
                egui::ComboBox::from_id_salt("request-method")
                    .selected_text(method.label())
                    .show_ui(ui, |ui| {
                        for next in HttpMethod::ALL {
                            ui.selectable_value(
                                &mut node.kind,
                                Kind::HttpAction(HttpAction::AddRoute(next)),
                                next.label(),
                            );
                        }
                    });
            });
            filter.row(ui, "Path", |ui| ui.text_edit_singleline(&mut node.value));
            filter.row(ui, "Handler", |ui| {
                let label = if node.http_handler.is_empty() {
                    "Select a function…"
                } else {
                    &node.http_handler
                };
                egui::ComboBox::from_id_salt("route-handler")
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        for handler in handlers {
                            ui.selectable_value(&mut node.http_handler, handler.clone(), handler);
                        }
                    });
            });
        }
        HttpAction::Serve => {
            filter.row(ui, "Listen address", |ui| {
                ui.text_edit_singleline(&mut node.value)
            });
        }
        HttpAction::Respond(format) => {
            if format == ResponseFormat::Json {
                filter.row(ui, "Body is encoded JSON", |ui| {
                    ui.checkbox(&mut node.http_raw_json, "")
                });
            }
            filter.row(ui, "Status", |ui| {
                let mut status = node.http_status.unwrap_or(200);
                if ui
                    .add(egui::DragValue::new(&mut status).range(100..=599))
                    .changed()
                {
                    node.http_status = Some(status);
                }
            });
            filter.row(ui, "Format", |ui| {
                egui::ComboBox::from_id_salt("response-format")
                    .selected_text(format.mime())
                    .show_ui(ui, |ui| {
                        for next in [ResponseFormat::Json, ResponseFormat::Text] {
                            ui.selectable_value(
                                &mut node.kind,
                                Kind::HttpAction(HttpAction::Respond(next)),
                                next.mime(),
                            );
                        }
                    });
            });
        }
        HttpAction::ReadJson | HttpAction::MakeJson => {
            return extensions::json_fields(
                ui,
                &node.json_fields,
                filter,
                filter.allows("JSON fields"),
            );
        }
        HttpAction::CreateServer => {}
    }
    None
}
