#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod canvas;
mod docs_ui;
mod analyzer;
mod plugins;
mod project;
use rust_blueprint::{compiler, dependencies, extension, graph, http_api, rust_nodes};

const MIN_WINDOW: eframe::egui::Vec2 = eframe::egui::vec2(900.0, 600.0);

fn restore_window(mut viewport: eframe::egui::ViewportBuilder) -> eframe::egui::ViewportBuilder {
    if viewport
        .inner_size
        .is_some_and(|size| !size.is_finite() || size.x < MIN_WINDOW.x || size.y < MIN_WINDOW.y)
    {
        viewport.position = None;
        viewport = viewport.with_inner_size(MIN_WINDOW).with_maximized(true);
    }
    viewport
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1340.0, 820.0])
            .with_min_inner_size(MIN_WINDOW),
        window_builder: Some(Box::new(restore_window)),
        ..Default::default()
    };
    let v23 = "Hello, Rust!";
    println!("{}", v23);
    eframe::run_native(
        "Rust Blueprint",
        options,
        Box::new(|cc| Ok(Box::new(app::Editor::new(cc)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{ViewportBuilder, pos2, vec2};

    #[test]
    fn restores_a_usable_window_after_closing_minimized() {
        // eframe clamps the saved zero size to 64 points before the window hook.
        let viewport = restore_window(
            ViewportBuilder::default()
                .with_inner_size([64.0, 64.0])
                .with_position([-32000.0, -32000.0]),
        );
        assert_eq!(viewport.maximized, Some(true));
        assert_eq!(viewport.inner_size, Some(MIN_WINDOW));
        assert_eq!(viewport.position, None);

        let viewport = restore_window(
            ViewportBuilder::default()
                .with_inner_size([1060.0, 720.0])
                .with_position([-1200.0, 40.0])
                .with_maximized(false),
        );
        assert_eq!(viewport.inner_size, Some(vec2(1060.0, 720.0)));
        assert_eq!(viewport.position, Some(pos2(-1200.0, 40.0)));
        assert_eq!(viewport.maximized, Some(false));
    }
}
