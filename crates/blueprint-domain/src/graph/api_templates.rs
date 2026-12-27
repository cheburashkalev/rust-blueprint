use super::{
    EntryInput, Graph, HttpAction, HttpMethod, JsonField, JsonFieldType, Kind, Link, NodeId, Pin,
    ResponseFormat,
};
use anyhow::{Context, Result};

impl Graph {
    pub fn http_main() -> Result<Self> {
        let mut graph = Self::empty();
        let create = graph.add(Kind::HttpAction(HttpAction::CreateServer), [260.0, 80.0])?;
        let route = graph.add(
            Kind::HttpAction(HttpAction::AddRoute(HttpMethod::Get)),
            [520.0, 80.0],
        )?;
        graph
            .nodes
            .get_mut(&route)
            .context("Missing route")?
            .http_handler = "health::health".into();
        let serve = graph.add(Kind::HttpAction(HttpAction::Serve), [800.0, 80.0])?;
        graph.notes.insert(
            create,
            "Настройте адрес и порт сервера в Details. Порт 0 выбирает свободный порт.".into(),
        );
        graph.notes.insert(
            route,
            "Настройте метод, путь и обработчик в Details; новые маршруты добавляйте перед Serve."
                .into(),
        );
        graph.notes.insert(
            serve,
            "Serve запускает сервер после настройки маршрутов.".into(),
        );
        for (from, output, to, input) in [
            (NodeId(0), 0, create, 0),
            (create, 0, route, 0),
            (create, 1, route, 1),
            (route, 0, serve, 0),
            (route, 1, serve, 1),
        ] {
            graph.connect(Link {
                from: Pin {
                    node: from,
                    slot: output,
                },
                to: Pin {
                    node: to,
                    slot: input,
                },
            })?;
        }
        Ok(graph)
    }

    pub fn http_health() -> Result<Self> {
        let mut graph = Self::empty();
        let value = graph.add(Kind::Text, [260.0, 240.0])?;
        graph
            .nodes
            .get_mut(&value)
            .context("Missing health value")?
            .value = "ok".into();
        let object = graph.add(Kind::HttpAction(HttpAction::MakeJson), [520.0, 240.0])?;
        graph
            .nodes
            .get_mut(&object)
            .context("Missing JSON object")?
            .json_fields = vec![JsonField {
            name: "status".into(),
            kind: JsonFieldType::Text,
        }];
        let response = graph.add(
            Kind::HttpAction(HttpAction::Respond(ResponseFormat::Json)),
            [800.0, 80.0],
        )?;
        graph.notes.insert(
            value,
            "Измените значение ответа или задайте его нодой из меню действий.".into(),
        );
        graph.notes.insert(
            object,
            "Имена и типы JSON-полей настраиваются в Details.".into(),
        );
        for (from, output, to, input) in [
            (NodeId(0), 0, response, 0),
            (value, 0, object, 0),
            (object, 0, response, 1),
        ] {
            graph.connect(Link {
                from: Pin {
                    node: from,
                    slot: output,
                },
                to: Pin {
                    node: to,
                    slot: input,
                },
            })?;
        }
        Ok(graph)
    }

    pub fn http_echo() -> Result<Self> {
        let mut graph = Self::empty();
        graph.set_entry_inputs(vec![EntryInput {
            name: "body".into(),
            rust_type: "String".into(),
        }]);
        let read = graph.add(Kind::HttpAction(HttpAction::ReadJson), [260.0, 80.0])?;
        let object = graph.add(Kind::HttpAction(HttpAction::MakeJson), [520.0, 240.0])?;
        let fields = vec![
            JsonField {
                name: "message".into(),
                kind: JsonFieldType::Text,
            },
            JsonField {
                name: "count".into(),
                kind: JsonFieldType::Integer,
            },
            JsonField {
                name: "enabled".into(),
                kind: JsonFieldType::Boolean,
            },
        ];
        graph
            .nodes
            .get_mut(&read)
            .context("Missing JSON reader")?
            .json_fields = fields.clone();
        graph
            .nodes
            .get_mut(&object)
            .context("Missing JSON object")?
            .json_fields = fields;
        let response = graph.add(
            Kind::HttpAction(HttpAction::Respond(ResponseFormat::Json)),
            [800.0, 80.0],
        )?;
        for (from, output, to, input) in [
            (NodeId(0), 0, read, 0),
            (NodeId(0), 1, read, 1),
            (read, 0, response, 0),
            (read, 1, object, 0),
            (read, 2, object, 1),
            (read, 3, object, 2),
            (object, 0, response, 1),
        ] {
            graph.connect(Link {
                from: Pin {
                    node: from,
                    slot: output,
                },
                to: Pin {
                    node: to,
                    slot: input,
                },
            })?;
        }
        Ok(graph)
    }
}
