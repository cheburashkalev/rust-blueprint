//! Platform adapters for Rust Blueprint.
#[cfg(test)]
use blueprint_application::{http_api, test_compiler as compiler};
use blueprint_domain::{dependencies, graph};
pub mod analyzer;
#[cfg(test)]
mod files_tests;
#[cfg(test)]
mod history_e2e_tests;
mod network;
mod plugins;
pub mod project;
#[cfg(test)]
mod rename_tests;
mod services;
pub mod standard;
pub mod storage;
pub use services::services;
