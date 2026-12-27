pub(super) use blueprint_application::files::*;
use blueprint_application::history::{EditTransaction,apply_files};
#[path = "files_ui.rs"]
mod ui;
pub(super) use ui::Actions;

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
