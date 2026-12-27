use crate::gpui_editor::graphite as theme;
use gpui::{Context, div, prelude::*, px, rgb};

use super::{Editor, TextInput, registry};

fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded(gpui::px(theme::CONTROL_RADIUS))
        .bg(rgb(theme::SUBTLE))
        .hover(|s| s.bg(rgb(theme::HOVER)))
        .cursor_pointer()
        .child(label.into())
}

impl Editor {
    pub(in crate::gpui_editor) fn libraries_panel(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if self.libs.query.is_none() {
            self.libs.query = Some(cx.new(|cx| TextInput::new("", cx)));
        }
        let mut panel = div().id("libraries-panel").p_3().flex().flex_col().gap_2();
        let Some(manifest) = &self.libs.manifest else {
            return panel.child("Open a Cargo project to manage dependencies");
        };
        panel = panel.child(
            div()
                .text_color(rgb(theme::QUIET))
                .child(manifest.display().to_string()),
        );
        let mut search = div().flex().gap_2().items_center();
        if let Some(input) = &self.libs.query {
            search = search.child(div().w(px(240.)).child(input.clone()));
        }
        search = search.child(
            button("crate-search", "Search crates.io")
                .on_click(cx.listener(|this, _, _, cx| this.search_libraries(1, cx))),
        );
        if !self.libs.busy() {
            search = search.child(
                button("crate-index", "Refresh index")
                    .on_click(cx.listener(|this, _, _, cx| this.start_library_job(None, cx))),
            );
        }
        panel = panel.child(search).child(self.libs.message.clone());
        let mut columns = div().flex().gap_4();
        let mut installed = div()
            .flex_1()
            .flex()
            .flex_col()
            .gap_1()
            .child("Installed dependencies");
        let deps = self.session
            .project
            .as_ref()
            .and_then(|p| {
                p.packages
                    .iter()
                    .find(|p| Some(&p.manifest_path) == self.libs.manifest.as_ref())
            })
            .map(|p| p.dependencies.clone())
            .unwrap_or_default();
        for (i, dependency) in deps.into_iter().enumerate() {
            let label = format!(
                "{} {} ({})",
                dependency.rename.as_ref().unwrap_or(&dependency.name),
                dependency.req,
                dependency.kind.as_deref().unwrap_or("normal")
            );
            installed = installed.child(button(("installed-crate", i), label).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.choose_library(dependency.name.clone(), Some(dependency.clone()), cx)
                }),
            ));
        }
        let mut browse = div()
            .flex_1()
            .flex()
            .flex_col()
            .gap_1()
            .child("Browse crates.io");
        for (i, package) in self.libs.results.iter().enumerate() {
            let name = package.id.clone();
            browse = browse.child(button(("browse-crate", i), name.clone()).on_click(
                cx.listener(move |this, _, _, cx| this.choose_library(name.clone(), None, cx)),
            ));
            if let Some(description) = &package.description {
                browse = browse.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme::QUIET))
                        .child(description.clone()),
                );
            }
        }
        let mut pages = div().flex().gap_2();
        if self.libs.page > 1 {
            pages = pages.child(button("crates-prev", "Previous").on_click(cx.listener(
                |this, _, _, cx| this.search_libraries(this.libs.page.saturating_sub(1), cx),
            )));
        }
        if self.libs.page.saturating_mul(registry::PAGE_SIZE) < self.libs.total {
            pages = pages.child(button("crates-next", "Next").on_click(cx.listener(
                |this, _, _, cx| this.search_libraries(this.libs.page.saturating_add(1), cx),
            )));
        }
        browse = browse.child(pages);
        columns = columns.child(installed).child(browse);
        if let Some(name) = &self.libs.selected {
            panel = panel.child(div().mt_2().child(format!("Configure {name}")));
            panel = panel.child("Version requirement");
            if let Some(input) = self.libs.version.clone() {
                let current = input.read(cx).value().to_owned();
                let mut versions: Vec<_> = self
                    .libs
                    .versions
                    .iter()
                    .map(|r| r.version.to_string())
                    .collect();
                if !versions.contains(&current) {
                    versions.insert(0, current.clone());
                }
                panel = panel.child(self.picker(
                    ("crate-release", input.entity_id()),
                    &current,
                    versions,
                    crate::gpui_editor::picker::InputMode::Version,
                    cx,
                    move |_, value, _, cx| {
                        input.update(cx, |f, cx| f.set_value(value.to_owned(), cx));
                    },
                ));
            }
            panel = panel.child("Features (comma separated)");
            if let Some(features) = &self.libs.features {
                panel = panel.child(features.clone());
            }
            if let Some(release) = self.libs.versions.first() {
                panel = panel.child(div().text_size(px(11.)).child(format!(
                        "Available features: {}",
                        release
                            .features
                            .keys()
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
            }
            panel = panel.child(
                button(
                    "default-features",
                    if self.libs.default_features {
                        "✓ Default features"
                    } else {
                        "○ Default features"
                    },
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.libs.default_features = !this.libs.default_features;
                    cx.notify();
                })),
            );
            if self.libs.job.is_none() {
                let mut controls = div().flex().gap_2().child(
                    button("crate-apply", "Apply dependency")
                        .on_click(cx.listener(|this, _, _, cx| this.edit_library(false, cx))),
                );
                if self.libs.edit.is_some() {
                    controls = controls.child(
                        button("crate-remove", "Remove dependency")
                            .on_click(cx.listener(|this, _, _, cx| this.edit_library(true, cx))),
                    );
                }
                panel = panel.child(controls);
            }
        }
        panel.child(columns)
    }
}
