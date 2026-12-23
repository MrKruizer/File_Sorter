//! Full-text search index for saved folders (T-011).
//!
//! The index lives in the application data directory (`<data>/indexes/`),
//! never in the searched folder. Indexing is read-only for the user's files.

pub mod duplicates;
pub mod extract;
pub mod index;
pub mod ocr;
pub mod query;
