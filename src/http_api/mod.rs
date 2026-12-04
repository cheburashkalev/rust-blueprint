use crate::{
    extension::{Description, Field, NodeDescription},
    graph::{HttpMethod, Kind, ResponseFormat},
};
pub mod compiler;
pub mod dependencies;
pub mod graph;
mod json;
pub fn describe() -> Description {
    let help = |text: &str| Field::Help(text.into());
    let response = |format: ResponseFormat| NodeDescription {
        kind: Kind::HttpResponse(format),
        default_value: default_value(Kind::HttpResponse(format)).into(),
        fields: vec![
            help(format.mime()),
            Field::Number {
                label: "Status".into(),
                min: 200,
                max: 599,
                initial: 200,
            },
            Field::Text {
                label: "Body when no pin is connected".into(),
                multiline: true,
            },
        ],
    };
    Description {
        id: "http".into(),
        name: "HTTP API".into(),
        group: "HTTP API".into(),
        sample: "Load API sample".into(),
        nodes: vec![
            NodeDescription {
                kind: Kind::HttpRouter,
                default_value: default_value(Kind::HttpRouter).into(),
                fields: vec![help("Creates an empty axum::Router.")],
            },
            NodeDescription {
                kind: Kind::HttpRegister,
                default_value: default_value(Kind::HttpRegister).into(),
                fields: vec![help("Registers a handler on the router.")],
            },
            NodeDescription {
                kind: Kind::HttpBind,
                default_value: default_value(Kind::HttpBind).into(),
                fields: vec![
                    help("Address: 127.0.0.1"),
                    Field::Text {
                        label: "Port".into(),
                        multiline: false,
                    },
                    help("Port 0 asks the OS for a free port."),
                ],
            },
            NodeDescription {
                kind: Kind::HttpServe,
                default_value: default_value(Kind::HttpServe).into(),
                fields: vec![help("Starts Axum on the connected TCP listener.")],
            },
            NodeDescription {
                kind: Kind::HttpRoute(HttpMethod::Get),
                default_value: default_value(Kind::HttpRoute(HttpMethod::Get)).into(),
                fields: vec![
                    Field::Choice {
                        label: "Method".into(),
                        options: HttpMethod::ALL
                            .into_iter()
                            .map(|method| (method.label().into(), Kind::HttpRoute(method)))
                            .collect(),
                    },
                    Field::Text {
                        label: "Path".into(),
                        multiline: false,
                    },
                    help("Connect Route to Router::route. Then starts the handler."),
                ],
            },
            NodeDescription {
                kind: Kind::HttpJsonObject,
                default_value: String::new(),
                fields: vec![help("Add one input per JSON field."), Field::JsonFields],
            },
            NodeDescription {
                kind: Kind::HttpJsonRead,
                default_value: String::new(),
                fields: vec![
                    help(
                        "Add one output per required JSON field. Invalid input fails the run or returns HTTP 400 in a handler.",
                    ),
                    Field::JsonFields,
                ],
            },
            response(ResponseFormat::Json),
            response(ResponseFormat::Text),
        ],
    }
}

pub(crate) const fn default_value(kind: Kind) -> &'static str {
    match kind {
        Kind::HttpRoute(_) => "/health",
        Kind::HttpBind => "3000",
        Kind::HttpResponse(ResponseFormat::Json) => r#"{"ok":true}"#,
        Kind::HttpResponse(ResponseFormat::Text) => "OK",
        _ => "",
    }
}
