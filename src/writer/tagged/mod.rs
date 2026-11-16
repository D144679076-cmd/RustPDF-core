//! Tagged-PDF writer — logical structure tree, marked content, and PDF/UA
//! document assembly (ISO 32000-1 §14.7, ISO 14289).
//!
//! - [`tree`] — structure tree arena + `StructTreeRoot`/`StructElem`/
//!   `ParentTree` serialization.
//! - [`attrs`] — standard attribute dictionary builders (`Layout`, `Table`,
//!   `List`).
//! - [`document`] — high-level [`TaggedDocument`](document::TaggedDocument)
//!   that ties pages, marked content, catalog entries, and XMP together.

pub mod attrs;
pub mod document;
pub mod tree;

pub use attrs::{layout_attrs, list_attrs, table_attrs};
pub use document::{TaggedDocument, TaggedPage};
pub use tree::{ElemId, StructChild, StructElemData, TagTree};
