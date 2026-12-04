use super::*;

impl Editor {
    // A standalone Blueprint has no Rust document tabs. Keep its editable graph
    // mounted while the user explores library implementations in this window.
    pub(super) fn method_preview_window(&mut self, ctx: &egui::Context) {
        let history = &mut self.rust_files.definition.peek;
        let nested = history.len() > 1;
        let Some(peek) = history.last_mut() else {
            return;
        };
        let mut open = true;
        let mut back = false;
        let mut request = None;
        egui::Window::new(format!("Implementation · {}", peek.target.method))
            .id(egui::Id::new("method-implementation"))
            .open(&mut open)
            .default_size([820.0, 480.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if nested {
                        back = ui.small_button("Back").clicked();
                    }
                    ui.label(peek.target.path.display().to_string());
                });
                let target = &peek.target;
                if let Some((graph, canvas, spans)) = &mut peek.graph {
                    let _ = canvas.show(
                        ui,
                        graph,
                        Default::default(),
                        &target.method,
                        &Default::default(),
                        &Default::default(),
                    );
                    if let Some(id) = canvas.definition_request.take() {
                        request = Some((|| {
                            let method = graph.nodes[&id].call_name().context("Missing call")?;
                            let offset = call_offset(&target.source, spans, id, method)
                                .context("No call site for this node")?;
                            Ok((
                                Origin::Peek(id),
                                Query::File {
                                    path: target.path.clone(),
                                    source: target.source.clone(),
                                    offset,
                                },
                                method.to_owned(),
                            ))
                        })());
                    }
                } else {
                    let start = target.source[..target.offset]
                        .rfind('\n')
                        .map_or(0, |i| i + 1);
                    let end = target.source[target.offset..]
                        .find('\n')
                        .map_or(target.source.len(), |i| i + target.offset);
                    crate::app::source::code_view(
                        ui,
                        ui.id().with(&target.path),
                        &target.source,
                        &[],
                        Some((start..end, std::mem::take(&mut peek.scroll))),
                    );
                }
            });
        if !open || back {
            if back {
                history.pop();
            } else {
                history.clear();
            }
            self.rust_files.definition.cancel();
        } else if let Some(request) = request {
            let result = request
                .and_then(|(origin, query, name)| self.request_method(origin, query, name, ctx));
            self.report(result);
        }
    }
}
