use std::cell::Cell;

use eframe::egui::{self, Color32, Frame, Layout, Margin, RichText, Stroke, Vec2};

const SURFACE: Color32 = Color32::from_gray(26);
const HEADER: Color32 = Color32::from_gray(47);
const PROPERTY: Color32 = Color32::from_gray(35);
const RULE: Color32 = Color32::from_gray(22);
const ROW_HEIGHT: f32 = 21.0;
const PAD: i8 = 5;

pub(super) fn panel<R>(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.painter()
        .rect_filled(ui.max_rect().intersect(ui.clip_rect()), 0, SURFACE);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 1.0);
        ui.spacing_mut().interact_size.y = 18.0;
        ui.spacing_mut().button_padding = Vec2::new(5.0, 2.0);
        let visuals = ui.visuals_mut();
        visuals.extreme_bg_color = Color32::from_gray(16);
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, HEADER);
        visuals.widgets.inactive.corner_radius = 2.into();
        visuals.selection.bg_fill = Color32::from_rgb(54, 81, 107);
        body(ui)
    })
    .inner
}

pub(super) fn toolbar<R>(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    Frame::new()
        .fill(PROPERTY)
        .inner_margin(Margin::symmetric(PAD, 4))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(body).inner
        })
        .inner
}

pub(super) fn search(ui: &mut egui::Ui, text: &mut String, hint: &str) {
    ui.scope(|ui| {
        let visuals = ui.visuals_mut();
        visuals.widgets.inactive.corner_radius = 9.into();
        visuals.widgets.hovered.corner_radius = 9.into();
        visuals.widgets.active.corner_radius = 9.into();
        let response = ui.add(
            egui::TextEdit::singleline(text)
                .hint_text(hint)
                .margin(Margin {
                    left: 21,
                    right: 7,
                    top: 2,
                    bottom: 2,
                })
                .desired_width(f32::INFINITY),
        );
        let lens = response.rect.left_center() + Vec2::new(9.0, -1.0);
        let stroke = Stroke::new(1.0_f32, ui.visuals().weak_text_color());
        ui.painter().circle_stroke(lens, 3.0, stroke);
        ui.painter()
            .line_segment([lens + Vec2::splat(2.0), lens + Vec2::splat(5.0)], stroke);
    });
}

pub(super) fn section<A, B>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    title: &str,
    open: bool,
    accessory: impl FnOnce(&mut egui::Ui) -> A,
    body: impl FnOnce(&mut egui::Ui) -> B,
) -> (A, Option<B>) {
    let id = ui.make_persistent_id(id);
    let mut state =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, open);
    let accessory = Frame::new()
        .fill(HEADER)
        .inner_margin(Margin::symmetric(PAD, 0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    let result = accessory(ui);
                    ui.with_layout(Layout::left_to_right(egui::Align::Center), |ui| {
                        let spacer = egui::Atom {
                            size: Some(egui::vec2(9.0, 10.0)),
                            ..Default::default()
                        };
                        let toggle = ui.add(
                            egui::Button::new((
                                spacer,
                                RichText::new(title).strong(),
                                egui::Atom::grow(),
                            ))
                            .frame_when_inactive(false)
                            .min_size(egui::vec2(ui.available_width(), ROW_HEIGHT))
                            .truncate(),
                        );
                        if toggle.clicked() {
                            state.toggle(ui);
                        }
                        let center = toggle.rect.left_center() + egui::vec2(8.0, 0.0);
                        let offsets = if state.is_open() {
                            [(-3.0, -1.5), (3.0, -1.5), (0.0, 2.5)]
                        } else {
                            [(-1.5, -3.0), (-1.5, 3.0), (2.5, 0.0)]
                        };
                        ui.painter().add(egui::Shape::convex_polygon(
                            offsets
                                .into_iter()
                                .map(|(x, y)| center + egui::vec2(x, y))
                                .collect(),
                            ui.visuals().weak_text_color(),
                            Stroke::NONE,
                        ));
                    });
                    result
                })
                .inner
            })
            .inner
        })
        .inner;
    let body = state.show_body_unindented(ui, body).map(|body| body.inner);
    (accessory, body)
}

pub(super) fn list_row_with_sense(
    ui: &mut egui::Ui,
    text: impl Into<egui::WidgetText>,
    selected: bool,
    sense: egui::Sense,
) -> egui::Response {
    ui.add(
        egui::Button::selectable(selected, (text.into(), egui::Atom::grow()))
            .sense(sense)
            .min_size(egui::vec2(ui.available_width(), ROW_HEIGHT))
            .truncate(),
    )
}

pub(super) fn list_row_with_detail(
    ui: &mut egui::Ui,
    text: &str,
    detail: egui::text::LayoutJob,
    selected: bool,
    sense: egui::Sense,
) -> egui::Response {
    ui.add(
        egui::Button::selectable(selected, text)
            .sense(sense)
            .right_text(detail)
            .min_size(egui::vec2(ui.available_width(), ROW_HEIGHT))
            .truncate(),
    )
}

pub(super) fn matches(query: &str, label: &str) -> bool {
    query.is_empty() || label.to_lowercase().contains(query)
}

pub(super) struct PropertyFilter<'a> {
    query: &'a str,
    matched: Cell<bool>,
}

impl<'a> PropertyFilter<'a> {
    pub(super) fn new(query: &'a str) -> Self {
        Self {
            query,
            matched: Cell::new(false),
        }
    }

    pub(super) fn searching(&self) -> bool {
        !self.query.is_empty()
    }

    pub(super) fn allows(&self, label: &str) -> bool {
        let matched = matches(self.query, label);
        self.matched.set(self.matched.get() || matched);
        matched
    }

    pub(super) fn no_matches(&self) -> bool {
        self.searching() && !self.matched.get()
    }

    pub(super) fn row<R>(
        &self,
        ui: &mut egui::Ui,
        label: &str,
        value: impl FnOnce(&mut egui::Ui) -> R,
    ) -> Option<R> {
        self.allows(label).then(|| property(ui, label, value))
    }
}

pub(super) fn property<R>(
    ui: &mut egui::Ui,
    label: &str,
    value: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    property_split(
        ui,
        |ui| {
            ui.add(egui::Label::new(label).truncate())
                .on_hover_text(label);
        },
        value,
    )
}

pub(super) fn property_split<R>(
    ui: &mut egui::Ui,
    label: impl FnOnce(&mut egui::Ui),
    value: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    Frame::new()
        .fill(PROPERTY)
        .inner_margin(Margin::symmetric(PAD, 2))
        .stroke(Stroke::new(1.0_f32, RULE))
        .show(ui, |ui| {
            let label_width = (ui.available_width() * 0.42).max(38.0);
            let row = ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(label_width, 18.0),
                    Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_size(egui::vec2(label_width, 18.0));
                        label(ui);
                    },
                );
                value(ui)
            });
            let divider =
                row.response.rect.left() + label_width + ui.spacing().item_spacing.x * 0.5;
            ui.painter().line_segment(
                [
                    egui::pos2(divider, row.response.rect.top()),
                    egui::pos2(divider, row.response.rect.bottom()),
                ],
                Stroke::new(1.0_f32, RULE),
            );
            row.inner
        })
        .inner
}
