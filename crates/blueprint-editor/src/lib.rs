//! Native GPUI presentation.
use blueprint_application::{NodeSpans, extension, project};
#[cfg(test)]
use blueprint_application::{analyzer, test_compiler as compiler};
use blueprint_domain::{dependencies, graph, rust_nodes};
mod gpui_editor;
pub use gpui_editor::launch;
