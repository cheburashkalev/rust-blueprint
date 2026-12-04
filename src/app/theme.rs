use eframe::egui::{self, Color32, Stroke, Vec2};

pub(super) const PANEL: Color32 = Color32::from_gray(37);
pub(super) const SUBTLE: Color32 = Color32::from_rgb(166, 174, 183);
pub(super) const TOOLBAR: Color32 = Color32::from_gray(46);

pub(super) fn configure(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = PANEL;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = Color32::from_gray(23);
    visuals.faint_bg_color = Color32::from_gray(47);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_gray(64));
    visuals.widgets.inactive.bg_fill = Color32::from_gray(49);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_gray(49);
    visuals.widgets.hovered.bg_fill = Color32::from_gray(62);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_gray(62);
    visuals.widgets.active.bg_fill = Color32::from_rgb(42, 71, 93);
    visuals.selection.bg_fill = Color32::from_rgb(42, 71, 93);
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
    ] {
        widget.corner_radius = 3.into();
    }
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.set_visuals_of(egui::Theme::Dark, visuals);
    ctx.style_mut(|style| {
        style.spacing.item_spacing = Vec2::new(5.0, 5.0);
        style.spacing.button_padding = Vec2::new(7.0, 4.0);
    });
}
