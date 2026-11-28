//! QuickJS runtime wrapper for PDF JavaScript action execution.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use crate::error::{PdfError, Result};
use crate::parser::objects::PdfDocument;

use super::context::{build_context, JsContext};

// ---------------------------------------------------------------------------
// Public event / result types
// ---------------------------------------------------------------------------

/// A PDF JavaScript event passed to an action script.
#[derive(Debug, Clone)]
pub enum JsEvent {
    /// `/OpenAction` on document open.
    DocOpen,
    /// Document close (before save/discard).
    DocClose,
    /// Page `/AA /O` (page open).
    PageOpen { page_index: usize },
    /// Page `/AA /C` (page close).
    PageClose { page_index: usize },
    /// Field `/AA /K` — keystroke during text entry, or the final commit
    /// check when `will_commit` is true.
    FieldKeystroke {
        field_name: String,
        /// Full current field value before the keystroke (the value being
        /// committed when `will_commit` is true).
        value: String,
        /// The character(s) being added (empty on commit).
        change: String,
        /// `event.willCommit`: the value is about to be committed.
        will_commit: bool,
        /// `event.selStart`, in UTF-16 code units of `value`.
        sel_start: usize,
        /// `event.selEnd`, in UTF-16 code units of `value`.
        sel_end: usize,
    },
    /// Field `/AA /V` — validate when focus leaves the field.
    FieldValidate { field_name: String, value: String },
    /// Field `/AA /F` — format before display.
    FieldFormat { field_name: String, value: String },
    /// Field `/AA /C` — recalculate (triggered by another field change).
    FieldCalculate { field_name: String },
    /// Button widget mouse-up (submit, reset, or arbitrary JS).
    ButtonMouseUp { field_name: String },
}

impl JsEvent {
    /// A typing keystroke that appends `change` at the end of `value`
    /// (`willCommit` false, caret at the end).
    pub fn keystroke(field_name: &str, value: &str, change: &str) -> Self {
        let end = value.encode_utf16().count();
        JsEvent::FieldKeystroke {
            field_name: field_name.to_owned(),
            value: value.to_owned(),
            change: change.to_owned(),
            will_commit: false,
            sel_start: end,
            sel_end: end,
        }
    }

    /// The commit-time keystroke check for the final `value`.
    pub fn keystroke_commit(field_name: &str, value: &str) -> Self {
        let end = value.encode_utf16().count();
        JsEvent::FieldKeystroke {
            field_name: field_name.to_owned(),
            value: value.to_owned(),
            change: String::new(),
            will_commit: true,
            sel_start: 0,
            sel_end: end,
        }
    }
}

/// Results produced by running a JavaScript action script.
#[derive(Debug, Default)]
pub struct JsActionResult {
    /// `event.rc` — `false` means reject the current change (keystroke/validate).
    pub rc: bool,
    /// `event.value` after the script, `None` when it is unchanged.  An
    /// empty string means the script cleared the value.
    pub value: Option<String>,
    /// Field values changed by `doc.getField(name).value = …`.
    pub modified_fields: Vec<(String, String)>,
    /// Messages queued by `app.alert(…)`.
    pub alerts: Vec<String>,
}

// ---------------------------------------------------------------------------
// JsEngine
// ---------------------------------------------------------------------------

/// Interrupt-handler invocations allowed per script run (QuickJS calls the
/// handler roughly every 10k bytecode operations).
const MAX_INTERRUPT_TICKS: u32 = 4_000;
/// Heap limit for one runtime.
const MEMORY_LIMIT: usize = 64 * 1024 * 1024;

/// Embedded QuickJS runtime for evaluating PDF JavaScript actions.
///
/// QuickJS is single-threaded; on WASM this matches the runtime model.
/// One engine instance is shared for the lifetime of a document session.
pub struct JsEngine {
    // SAFETY: rquickjs Runtime and Context are not Send; the engine must stay
    // on the thread that created it. On WASM there is only one thread.
    runtime: rquickjs::Runtime,
    ticks: Arc<AtomicU32>,
    /// Committed field values that are newer than the parsed document
    /// (the editor keeps edits as pending objects, so `PdfDocument` is stale).
    overrides: RefCell<BTreeMap<String, String>>,
}

impl JsEngine {
    /// Create a new QuickJS runtime with a memory limit and a runaway-script
    /// interrupt handler.
    pub fn new() -> Result<Self> {
        let runtime = rquickjs::Runtime::new().map_err(|e| PdfError::js_error(format!("{e}")))?;
        runtime.set_memory_limit(MEMORY_LIMIT);
        let ticks = Arc::new(AtomicU32::new(0));
        let t = Arc::clone(&ticks);
        runtime.set_interrupt_handler(Some(Box::new(move || {
            t.fetch_add(1, Ordering::Relaxed) >= MAX_INTERRUPT_TICKS
        })));
        Ok(Self {
            runtime,
            ticks,
            overrides: RefCell::new(BTreeMap::new()),
        })
    }

    /// Record a committed field value that the parsed document does not
    /// reflect yet (full field name).  Later contexts built by
    /// [`context_for`](JsEngine::context_for) use it.
    pub fn set_value_override(&self, full_name: &str, value: &str) {
        self.overrides
            .borrow_mut()
            .insert(full_name.to_owned(), value.to_owned());
    }

    /// Build the script context for `doc` with the engine's value overrides
    /// applied.
    pub fn context_for(&self, doc: &PdfDocument) -> Result<JsContext> {
        let mut ctx = build_context(doc)?;
        for (name, value) in self.overrides.borrow().iter() {
            ctx.set_value(name, value);
        }
        Ok(ctx)
    }

    /// Execute `script` with an empty document context (no fields, no
    /// document-level scripts).
    pub fn run_action(&self, script: &str, event: &JsEvent) -> Result<JsActionResult> {
        self.run_action_in(script, event, &JsContext::default())
    }

    /// Execute `script` in the context of `event` against the document
    /// snapshot `jsctx` (field values, document-level scripts).
    ///
    /// A fresh QuickJS `Context` is created per call so scripts cannot leak
    /// state between unrelated action invocations.  Script errors and
    /// interrupted (runaway) scripts are logged and are not fatal.
    pub fn run_action_in(
        &self,
        script: &str,
        event: &JsEvent,
        jsctx: &JsContext,
    ) -> Result<JsActionResult> {
        let ctx = rquickjs::Context::full(&self.runtime)
            .map_err(|e| PdfError::js_error(format!("{e}")))?;
        self.ticks.store(0, Ordering::Relaxed);

        ctx.with(|ctx| {
            let initial = crate::js::pdf_api::register_globals(&ctx, event, jsctx)
                .map_err(|e| PdfError::js_error(crate::js::pdf_api::describe(&ctx, &e)))?;

            let eval_result: std::result::Result<rquickjs::Value, _> =
                crate::js::pdf_api::eval_sloppy(&ctx, script);
            if let Err(e) = eval_result {
                // Non-fatal per Acrobat behaviour.
                log::warn!(
                    "[js-actions] script error: {}",
                    crate::js::pdf_api::describe(&ctx, &e)
                );
            }

            // A runaway script exhausted the budget; give collection its own.
            self.ticks.store(0, Ordering::Relaxed);
            crate::js::pdf_api::collect_result(&ctx, &initial)
                .map_err(|e| PdfError::js_error(format!("{e}")))
        })
    }
}

// ---------------------------------------------------------------------------
// Error helper
// ---------------------------------------------------------------------------

impl PdfError {
    pub(crate) fn js_error(msg: impl Into<String>) -> Self {
        PdfError::InvalidToken {
            offset: 0,
            detail: format!("JS: {}", msg.into()),
        }
    }
}
