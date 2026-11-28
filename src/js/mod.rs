//! JavaScript Actions Engine (ISO 32000-1 §12.6).
//!
//! Gated on the `js-actions` Cargo feature.  Embeds QuickJS via `rquickjs`
//! (~1 MB overhead) and exposes a PDF JavaScript API surface compatible with
//! the Acrobat spec.
//!
//! - [`engine`]  — QuickJS runtime wrapper
//! - [`context`] — document snapshot (field values, `/Names /JavaScript`, `/CO`)
//! - [`commit`]  — keystroke/validate/calculate/format pipeline for one commit
//! - [`pdf_api`] — PDF global objects (`app`, `event`, `doc`, `util`, `AF*`)
//! - [`actions`] — action dispatch and PDF structure navigation

pub mod actions;
pub mod commit;
pub mod context;
pub mod engine;
mod libc_shim;
pub mod pdf_api;

pub use actions::{dispatch_doc_event, dispatch_with_context};
pub use commit::{commit_field_value, CommitResult, FieldChange};
pub use context::{build_context, JsContext, JsField};
pub use engine::{JsActionResult, JsEngine, JsEvent};
