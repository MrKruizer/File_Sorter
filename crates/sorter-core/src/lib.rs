//! Sorter core library.
//!
//! This crate contains all file-system, configuration, planning, journal,
//! search and undo logic. It must stay independent from any GUI toolkit.

pub mod autosort;
pub mod backups;
pub mod batch;
pub mod classify;
pub mod config;
pub mod date_source;
pub mod error;
pub mod execute;
pub mod fsutil;
pub mod journal;
pub mod logging;
pub mod overview;
pub mod path_guard;
pub mod paths;
pub mod plan;
pub mod scan;
pub mod search;
pub mod temp_pair;
pub mod undo;

pub use error::CoreError;

/// Version of the core crate (from Cargo metadata).
pub const CORE_VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_not_empty() {
        assert!(!CORE_VERSION.is_empty());
    }
}
