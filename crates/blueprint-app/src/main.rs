#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Some(code) = blueprint_infrastructure::project::run_trace_rustc_wrapper() {
        std::process::exit(code);
    }
    let services: blueprint_application::ports::Services = blueprint_infrastructure::services();
    blueprint_editor::launch(services);
}
