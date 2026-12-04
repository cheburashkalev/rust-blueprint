use crate::graph::{Kind, Node};
use eframe::egui;

pub use crate::project::reverse::ValueChoices;

pub fn path_member(node: &Node) -> Option<(&str, &str)> {
    if node.kind != Kind::RustSyntax
        || node.name() != "Rust path"
        || !node.syntax.as_ref()?.fragments.is_empty()
    {
        return None;
    }
    let (prefix, member) = node.value.rsplit_once("::")?;
    Some((prefix.trim_end(), member.trim_start()))
}

impl ValueChoices {
    pub fn selected<'a>(&self, node: &'a Node) -> Option<&'a str> {
        let (prefix, name) = path_member(node)?;
        (prefix == self.prefix && self.members.iter().any(|m| m == name)).then_some(name)
    }

    pub fn menu(&self, ui: &mut egui::Ui, node: &mut Node) -> bool {
        let search_id = ui.id().with(("member-search", &self.prefix));
        let mut query = String::new();
        if self.members.len() > 12 {
            query = ui
                .data_mut(|data| data.get_temp::<String>(search_id))
                .unwrap_or_default();
            if ui
                .add(egui::TextEdit::singleline(&mut query).hint_text("Find a value…"))
                .changed()
            {
                ui.data_mut(|data| data.insert_temp(search_id, query.clone()));
            }
            query.make_ascii_lowercase();
        }
        let selected = self.selected(node);
        let mut picked = None;
        egui::ScrollArea::vertical()
            .max_height(270.0)
            .show(ui, |ui| {
                let mut visible = self
                    .members
                    .iter()
                    .filter(|name| query.is_empty() || name.to_ascii_lowercase().contains(&query))
                    .peekable();
                if visible.peek().is_none() {
                    ui.weak("No matching values");
                }
                for name in visible {
                    if ui.selectable_label(selected == Some(name), name).clicked() {
                        picked = Some(name);
                        ui.close();
                    }
                }
            });
        if let Some(name) = picked {
            node.value = format!("{}::{name}", self.prefix);
            ui.data_mut(|data| data.remove::<String>(search_id));
        }
        picked.is_some()
    }
}
