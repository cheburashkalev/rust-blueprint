use super::{Graph, HttpAction, Kind, NodeId, Pin, Signal};
use std::collections::{BTreeMap, BTreeSet};

impl Graph {
    pub fn http_return_type(&self) -> Option<&'static str> {
        let is_response =
            |node: &super::Node| matches!(node.kind, Kind::HttpAction(HttpAction::Respond(_)));
        if !self.nodes.values().any(is_response) {
            return None;
        }
        let (&start, _) = self.nodes.iter().find(|(_, n)| n.kind == Kind::Start)?;
        self.execution_reachable(start, None)
            .iter()
            .any(|id| self.nodes.get(id).is_some_and(is_response))
            .then_some("axum::response::Response")
    }

    pub fn http_issues(&self, handlers: &[String]) -> Vec<(NodeId, String)> {
        let mut issues = Vec::new();
        let mut routes = BTreeMap::new();
        let start = self
            .nodes
            .iter()
            .find(|(_, node)| node.kind == Kind::Start)
            .map(|(&id, _)| id);
        let reachable = start.map_or_else(BTreeSet::new, |id| self.execution_reachable(id, None));
        for (&id, node) in &self.nodes {
            let Kind::HttpAction(action) = node.kind else {
                continue;
            };
            if action != HttpAction::MakeJson && !reachable.contains(&id) {
                // An action outside the execution chain is dormant. Leave it
                // in the graph without reporting its missing Exec/input pins;
                // it cannot affect the current run until it is connected.
                continue;
            }
            let mut issue = |message: String| issues.push((id, message));
            for slot in 0..node.pin_count(false) {
                if !self
                    .links
                    .iter()
                    .any(|link| link.to == Pin { node: id, slot })
                {
                    let label = node.pin(slot, false).map_or("input", |(label, _)| label);
                    issue(format!("Connect `{label}` on {}", node.name()));
                }
            }
            match action {
                HttpAction::AddRoute(method) => {
                    if !valid_route_path(&node.value) {
                        issue(
                            "Use a path beginning with /; parameters use {name} or a final {*path}"
                                .into(),
                        );
                    }
                    if !handlers.contains(&node.http_handler) {
                        issue(format!(
                            "Missing handler `{}`; choose an existing function",
                            node.http_handler
                        ));
                    }
                    if let Some(previous) = routes.insert((method, &node.value), id) {
                        let message = format!("Duplicate route {} {}", method.label(), node.value);
                        issue(message.clone());
                        issues.push((previous, message));
                    }
                }
                HttpAction::Serve => {
                    if node.value.parse::<std::net::SocketAddr>().is_err() {
                        issue("Enter a server address such as 127.0.0.1:3000".into());
                    }
                }
                HttpAction::ReadJson | HttpAction::MakeJson => {
                    let mut names = BTreeSet::new();
                    for field in &node.json_fields {
                        if field.name.is_empty() || !names.insert(&field.name) {
                            issue("JSON field names must be nonempty and unique".into());
                        }
                    }
                }
                HttpAction::Respond(_) => {
                    if node
                        .http_status
                        .is_some_and(|status| !(100..=599).contains(&status))
                    {
                        issue("HTTP status must be between 100 and 599".into());
                    }
                }
                HttpAction::CreateServer => {}
            }
        }
        for &link in &self.links {
            if let Err(error) = self.check_link(link) {
                issues.push((link.to.node, error.to_string()));
            }
        }
        if let Some(start) = start {
            for &consumer in &reachable {
                for producer in self.http_data_dependencies(consumer) {
                    if !reachable.contains(&producer)
                        || self
                            .execution_reachable(start, Some(producer))
                            .contains(&consumer)
                    {
                        issues.push((
                            consumer,
                            format!(
                                "Execute {} #{} before using its output",
                                self.nodes[&producer].name(),
                                producer.0
                            ),
                        ));
                    }
                }
            }
        }
        issues.sort();
        issues.dedup();
        issues
    }

    fn execution_reachable(&self, start: NodeId, skip: Option<NodeId>) -> BTreeSet<NodeId> {
        let mut reached = BTreeSet::new();
        let mut pending = vec![start];
        while let Some(id) = pending.pop() {
            if Some(id) == skip || !reached.insert(id) {
                continue;
            }
            pending.extend(
                self.links
                    .iter()
                    .filter(|link| {
                        link.from.node == id
                            && self
                                .nodes
                                .get(&id)
                                .and_then(|node| node.pin(link.from.slot, true))
                                .is_some_and(|(_, signal)| signal == Signal::Flow)
                    })
                    .map(|link| link.to.node),
            );
        }
        reached
    }

    fn http_data_dependencies(&self, consumer: NodeId) -> BTreeSet<NodeId> {
        let mut pending = vec![consumer];
        let mut seen = BTreeSet::new();
        let mut producers = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            for link in self.links.iter().filter(|link| link.to.node == id) {
                let Some(node) = self.nodes.get(&link.from.node) else {
                    continue;
                };
                if node
                    .pin(link.from.slot, true)
                    .is_some_and(|(_, signal)| signal == Signal::Flow)
                {
                    continue;
                }
                if matches!(
                    node.kind,
                    Kind::HttpAction(
                        HttpAction::CreateServer | HttpAction::AddRoute(_) | HttpAction::ReadJson
                    )
                ) {
                    producers.insert(link.from.node);
                } else {
                    pending.push(link.from.node);
                }
            }
        }
        producers
    }
}

pub(crate) fn valid_route_path(path: &str) -> bool {
    if !path.starts_with('/') || path.contains(['?', '#']) {
        return false;
    }
    let mut names = BTreeSet::new();
    let mut segments = path.split('/').peekable();
    while let Some(segment) = segments.next() {
        if segment.starts_with([':', '*']) {
            return false;
        }
        if segment.contains(['{', '}']) {
            let Some(name) = segment
                .strip_prefix('{')
                .and_then(|name| name.strip_suffix('}'))
            else {
                return false;
            };
            if name.contains(['{', '}']) {
                return false;
            }
            let name = if let Some(name) = name.strip_prefix('*') {
                if segments.peek().is_some() {
                    return false;
                }
                name
            } else {
                name
            };
            if name.is_empty() || !names.insert(name) {
                return false;
            }
        }
    }
    true
}
