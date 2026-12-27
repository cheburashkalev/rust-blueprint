//! Changes to typed node properties. The caller chooses the history boundary.
use crate::{graph::*, session::EditorSession};
use anyhow::{Context as _, Result, ensure};
#[derive(Clone, PartialEq, Eq)]
pub enum Field {
    Value,
    TextValue,
    Member,
    Status,
    /// Keyed by the JSON field name so a cached input survives removals and
    /// reordering of other fields; `None` only while the field has no name yet.
    JsonName(Option<String>),
    ReturnType,
    EventLimit,
    LoopLabel,
    JumpLabel,
    MatchPattern(usize),
}
impl EditorSession {
    pub fn set_property(&mut self, id: NodeId, field: &Field, value: String) -> Result<()> {
        self.ensure_editable()?;
        if *field == Field::EventLimit {
            let limit = value
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|n| (1..=1024).contains(n))
                .context("Event limit must be between 1 and 1024")?;
            self.graph
                .user_event
                .as_mut()
                .context("Missing user event")?
                .dispatch_limit = limit;
            return Ok(());
        }
        let node = self.graph.nodes.get_mut(&id).context("Missing node")?;
        match field {
            Field::Value | Field::TextValue => node.value = value,
            Field::Member => {
                let name = value.trim();
                syn::parse_str::<syn::Ident>(name).context("Choose a valid field name")?;
                let syntax = node.syntax.as_mut().context("Missing member syntax")?;
                ensure!(
                    syntax.fragments.len() == 2
                        && syntax.fragments[0] == "("
                        && syntax.fragments[1].starts_with(")."),
                    "Invalid field access"
                );
                syntax.fragments[1] = format!(").{name}");
                syntax.title = format!("Field · {name}");
                syntax.rust_type = None;
            }
            Field::Status => {
                node.http_status = Some(
                    value
                        .parse::<u16>()
                        .ok()
                        .filter(|n| (100..=599).contains(n))
                        .context("HTTP status must be between 100 and 599")?,
                )
            }
            Field::ReturnType => node.return_type = value,
            Field::LoopLabel => node.loop_label = value,
            Field::JumpLabel => node.set_jump_label(&value),
            Field::MatchPattern(index) => {
                node.match_arms
                    .get_mut(*index)
                    .context("Missing arm")?
                    .pattern = value
            }
            Field::JsonName(name) => {
                let mut fields = node.json_fields.clone();
                let target = match name {
                    Some(name) => fields.iter_mut().find(|f| &f.name == name),
                    None => fields.first_mut(),
                };
                target.context("This JSON field no longer exists")?.name = value;
                self.graph.apply_json_fields(
                    id,
                    JsonFieldEdit {
                        fields,
                        removed: None,
                    },
                );
            }
            Field::EventLimit => unreachable!(),
        }
        Ok(())
    }

    pub fn name_local(&mut self, id: NodeId, name: &str) -> Result<()> {
        self.ensure_editable()?;
        let ident =
            syn::parse_str::<syn::Ident>(name).context("Enter a valid Rust variable name")?;
        ensure!(ident == name, "Enter just the variable name");
        ensure!(
            !crate::locals::name_taken(&self.graph, name, Some(id)),
            "This name is already used in this function"
        );
        let binding = self
            .graph
            .nodes
            .get_mut(&id)
            .and_then(|n| n.local_binding.as_mut());
        if let Some(LocalBinding::Named { name: old, .. }) = binding {
            *old = name.to_owned();
        }
        Ok(())
    }
    pub fn import_module(&mut self, name: String, source: &str) -> Result<usize> {
        self.ensure_editable()?;
        let module = crate::rust_nodes::import(name, source, self.graph.modules.len())?;
        let count = module.functions.len();
        self.graph.modules.push(module);
        Ok(count)
    }
    pub fn set_cast(&mut self, id: NodeId, value: &str) -> Result<()> {
        self.ensure_editable()?;
        let syntax = self
            .graph
            .nodes
            .get_mut(&id)
            .and_then(|node| node.syntax.as_mut())
            .context("Missing cast")?;
        crate::local_alias::set_cast(syntax, value)
    }
    pub fn set_print_debug(&mut self, id: NodeId, next: bool) -> bool {
        if self.is_read_only() {
            return false;
        }
        if let Some(node) = self.graph.nodes.get_mut(&id)
            && node.kind == Kind::Print
            && node.print_debug != next
        {
            node.print_debug = next;
            true
        } else {
            false
        }
    }
    pub fn set_extension_kind(&mut self, id: NodeId, kind: Kind) {
        if self.is_read_only() {
            return;
        }
        if let Some(node) = self.graph.nodes.get_mut(&id) {
            node.kind = kind;
        }
    }
    pub fn set_http_method(&mut self, id: NodeId, next: HttpMethod) {
        if self.is_read_only() {
            return;
        }
        if let Some(node) = self.graph.nodes.get_mut(&id) {
            node.kind = match node.kind {
                Kind::HttpRoute(_) => Kind::HttpRoute(next),
                _ => Kind::HttpAction(HttpAction::AddRoute(next)),
            };
        }
    }
    pub fn set_http_handler(&mut self, id: NodeId, value: &str) {
        if self.is_read_only() {
            return;
        }
        if let Some(node) = self.graph.nodes.get_mut(&id) {
            node.http_handler = value.to_owned();
        }
    }
    pub fn set_response_format(&mut self, id: NodeId, next: ResponseFormat) {
        if self.is_read_only() {
            return;
        }
        if let Some(node) = self.graph.nodes.get_mut(&id) {
            node.kind = match node.kind {
                Kind::HttpResponse(_) => Kind::HttpResponse(next),
                _ => Kind::HttpAction(HttpAction::Respond(next)),
            };
        }
    }
    pub fn toggle_raw_json(&mut self, id: NodeId) {
        if self.is_read_only() {
            return;
        }
        if let Some(node) = self.graph.nodes.get_mut(&id) {
            node.http_raw_json = !node.http_raw_json;
        }
    }
    pub fn cycle_reentry(&mut self) {
        if self.is_read_only() {
            return;
        }
        if let Some(event) = &mut self.graph.user_event {
            event.reentry = event.reentry.next();
        }
    }
    pub fn set_event_enabled(&mut self, enabled: bool) {
        if self.is_read_only() {
            return;
        }
        self.graph.user_event = enabled.then(UserEvent::default);
    }
    pub fn apply_json_fields(&mut self, id: NodeId, edit: JsonFieldEdit) -> usize {
        if self.is_read_only() {
            return 0;
        }
        self.graph.apply_json_fields(id, edit)
    }
    pub fn switch_call_mode(&mut self, id: NodeId) -> Result<()> {
        self.ensure_editable()?;
        self.graph.switch_call_mode(id)
    }
    pub fn set_index_mode(&mut self, id: NodeId, value: IndexMode) -> Result<()> {
        self.ensure_editable()?;
        self.graph.set_index_mode(id, value)
    }
    pub fn set_vec_repeat(&mut self, id: NodeId, value: bool) -> Result<()> {
        self.ensure_editable()?;
        self.graph.set_vec_repeat(id, value)
    }
    pub fn set_operator(&mut self, id: NodeId, value: Operator) -> Result<()> {
        self.ensure_editable()?;
        self.graph.set_operator(id, value)
    }
    pub fn resize_sequence(&mut self, id: NodeId, value: u8) -> Result<()> {
        self.ensure_editable()?;
        self.graph.resize_sequence(id, value)
    }
    pub fn edit_arm(&mut self, id: NodeId, value: ArmEdit) -> Result<()> {
        self.ensure_editable()?;
        self.graph.edit_arm(id, value)
    }
    pub fn edit_arguments(&mut self, id: NodeId, value: ArgumentEdit) -> Result<()> {
        self.ensure_editable()?;
        self.graph.edit_arguments(id, value)
    }
}
