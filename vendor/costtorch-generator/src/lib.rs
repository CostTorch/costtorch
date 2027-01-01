//! Generate deterministic synthetic FOCUS datasets.

#[allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::too_long_first_doc_paragraph
)]
pub mod catalog;
pub mod cli;
pub mod daily;
pub mod demo;
pub mod full_daily;
#[allow(clippy::missing_errors_doc, clippy::missing_panics_doc)]
pub mod generate;
pub mod reference13;
