#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod analyzer;
mod gpui_editor;
mod plugins;
mod project;

use rust_blueprint::{compiler, dependencies, extension, graph, http_api, rust_nodes};

fn main() {
    if let Some(code) = project::run_trace_rustc_wrapper() {
        std::process::exit(code);
    }
    gpui_editor::launch();
}
