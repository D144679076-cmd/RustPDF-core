//! # Recto
//!
//! A Rust-based PDF processing core library targeting WebAssembly.
//!
//! This crate provides low-level PDF parsing, rendering, writing, and editing
//! capabilities. It is designed to be compiled to both native targets and
//! WebAssembly via `wasm-pack`.
//!
//! ## Modules
//!
//! - [`parser`] — PDF tokenization, object parsing, and document loading.
//! - [`document`] — Document structure: catalog, pages, metadata, outlines.
//! - [`error`] — Shared error types used across the crate.
#![cfg_attr(feature = "mobile", allow(unpredictable_function_pointer_comparisons))]

// The crate README doubles as the crates.io page: compile its Rust examples as
// doctests so they cannot drift from the real API.
#[cfg(all(doctest, feature = "render", feature = "writer", feature = "search"))]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub mod compliance;
pub mod content;
#[cfg(feature = "crypto")]
pub mod crypto;
pub mod display;
pub mod document;
#[cfg(feature = "writer")]
pub mod editor;
pub mod error;
#[cfg(all(feature = "ffi", not(target_arch = "wasm32")))]
pub mod ffi;
pub mod fonts;
#[cfg(feature = "forms")]
pub mod forms;
#[cfg(feature = "js-actions")]
pub mod js;
#[cfg(feature = "crypto")]
pub mod license;
pub mod parser;
#[cfg(feature = "render")]
pub mod render;
#[cfg(all(feature = "server", not(target_arch = "wasm32")))]
pub mod server;
#[cfg(feature = "signatures")]
pub mod signatures;
#[cfg(any(feature = "js-actions", feature = "wasm-core", feature = "wasm-viewer"))]
pub(crate) mod str_literal;
pub mod streaming;
pub mod text;
#[cfg(any(feature = "wasm-core", feature = "wasm-viewer"))]
pub mod wasm;
#[cfg(feature = "writer")]
pub mod writer;

// uniffi scaffolding initialisation — enables `uniffi-bindgen generate` to
// produce Swift/Kotlin wrappers from the compiled native library.
// The scaffolding macro (uniffi 0.25) compares fn pointers, which newer rustc flags;
// the crate-level `cfg_attr` allow below silences that macro-generated lint.
#[cfg(all(feature = "mobile", not(target_arch = "wasm32")))]
uniffi::setup_scaffolding!("rectopdf");

// Re-export the most commonly used public types at the crate root.
#[cfg(feature = "writer")]
pub use editor::MergeBuilder;
pub use error::{PdfError, Result};
pub use parser::objects::{PdfDict, PdfDocument, PdfObject, PdfStream};
