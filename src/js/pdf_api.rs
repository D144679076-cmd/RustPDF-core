//! PDF JavaScript API globals registered in each QuickJS context.
//!
//! Instead of Rust closures (which would capture `Ctx` handles and create GC
//! cycles on context teardown), the entire API surface is injected as plain
//! JS source ([`CORE`], [`UTIL`], [`AFORM_NUM`], [`AFORM_DATE`]).  After the
//! action script runs, results are read back from well-known JS globals.
//!
//! Supported surface: `app.alert`, `color.*`, `doc.getField(name)` (real
//! values, `value`/`valueAsString`/`name`/`type`/`readonly`/`required`
//! accessors, `null` for unknown fields), the `event` object (`value`,
//! `change`, `willCommit`, `selStart`, `selEnd`, `target`, `rc`, ...),
//! `util.printf/printd/printx/scand`, and the `AF*` library.

use rquickjs::Ctx;

use super::context::JsContext;
use super::engine::{JsActionResult, JsEvent};

/// `app`, `color`, `doc`, `Field`, `event` construction and result hooks.
const CORE: &str = include_str!("core.js");
/// `util.printf`, `util.printd`, `util.printx`, `util.scand`.
const UTIL: &str = include_str!("util.js");
/// `AFNumber_*`, `AFPercent_*`, `AFSpecial_*`, `AFSimple_Calculate`,
/// `AFRange_Validate` and helpers.
const AFORM_NUM: &str = include_str!("aform_num.js");
/// `AFDate_*`, `AFTime_*`.
const AFORM_DATE: &str = include_str!("aform_date.js");

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// Inject the PDF JS API, load the document snapshot, run document-level
/// scripts and seed the `event` object.  Returns the initial `event.value`.
pub fn register_globals(ctx: &Ctx, ev: &JsEvent, jsctx: &JsContext) -> rquickjs::Result<String> {
    eval_sloppy::<()>(ctx, init_js(jsctx))?;
    for (name, src) in [
        ("core", CORE),
        ("util", UTIL),
        ("aform_num", AFORM_NUM),
        ("aform_date", AFORM_DATE),
    ] {
        if let Err(e) = eval_sloppy::<()>(ctx, src) {
            log::error!("[js-actions] bootstrap {name}: {}", describe(ctx, &e));
            return Err(e);
        }
    }

    for script in &jsctx.doc_scripts {
        if let Err(e) = eval_sloppy::<()>(ctx, script.as_str()) {
            log::warn!("[js-actions] document script error: {}", describe(ctx, &e));
        }
    }
    if !matches!(ev, JsEvent::DocOpen) {
        // Document-level scripts only define helpers outside of open time.
        eval_sloppy::<()>(ctx, "__pdf_alerts.length = 0; __pdf_fields.length = 0;")?;
    }

    let (event_js, initial) = build_event_js(ev, jsctx);
    eval_sloppy::<()>(ctx, event_js)?;
    Ok(initial)
}

/// Read post-script state from well-known globals and build a result.
/// `initial` is the `event.value` the script started with.
pub fn collect_result(ctx: &Ctx, initial: &str) -> rquickjs::Result<JsActionResult> {
    let mut result = JsActionResult {
        rc: true,
        ..Default::default()
    };
    // Normalises event.value / event.rc into plain globals (numbers -> text).
    if eval_sloppy::<()>(ctx, "__pdf_finalize();").is_err() {
        return Ok(result);
    }
    let globals = ctx.globals();
    result.rc = globals.get::<_, bool>("__pdf_out_rc").unwrap_or(true);
    if let Ok(v) = globals.get::<_, String>("__pdf_out_value") {
        if v != initial {
            result.value = Some(v);
        }
    }

    if let Ok(arr) = globals.get::<_, rquickjs::Array>("__pdf_alerts") {
        for i in 0..arr.len() {
            if let Ok(s) = arr.get::<String>(i) {
                result.alerts.push(s);
            }
        }
    }

    if let Ok(arr) = globals.get::<_, rquickjs::Array>("__pdf_fields") {
        for i in 0..arr.len() {
            if let Ok(pair) = arr.get::<rquickjs::Object>(i) {
                let name: String = pair.get("name").unwrap_or_default();
                let value: String = pair.get("value").unwrap_or_default();
                if !name.is_empty() {
                    result.modified_fields.push((name, value));
                }
            }
        }
    }

    Ok(result)
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

/// Evaluate `src` as global *sloppy-mode* code.  Acrobat scripts rely on
/// sloppy semantics (implicit globals, `this` at function level), while
/// rquickjs defaults to strict.
pub(crate) fn eval_sloppy<'js, V: rquickjs::FromJs<'js>>(
    ctx: &Ctx<'js>,
    src: impl Into<Vec<u8>>,
) -> rquickjs::Result<V> {
    let mut opts = rquickjs::context::EvalOptions::default();
    opts.strict = false;
    ctx.eval_with_options(src, opts)
}

/// Human-readable text of a QuickJS error (message and stack when it is a
/// pending JS exception).
pub(crate) fn describe(ctx: &Ctx, e: &rquickjs::Error) -> String {
    if matches!(e, rquickjs::Error::Exception) {
        let v = ctx.catch();
        if let Some(ex) = v.as_exception() {
            return format!(
                "{} {}",
                ex.message().unwrap_or_default(),
                ex.stack().unwrap_or_default()
            );
        }
        return format!("{v:?}");
    }
    e.to_string()
}

/// `var __pdf_init = { fields: [...] };` — the field snapshot.
fn init_js(jsctx: &JsContext) -> String {
    let mut s = String::from("var __pdf_init = { fields: [");
    for (i, f) in jsctx.fields.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!(
            "{{n:{},p:{},t:{},v:{},ro:{},rq:{},num:{}}}",
            js_str(&f.full_name),
            js_str(&f.partial_name),
            js_str(&f.kind),
            js_str(&f.value),
            f.readonly,
            f.required,
            f.numeric
        ));
    }
    s.push_str("] };");
    s
}

/// Build the JS that seeds `event`, and the initial `event.value`.
fn build_event_js(ev: &JsEvent, jsctx: &JsContext) -> (String, String) {
    let cur = |name: &str| jsctx.value_of(name).unwrap_or("").to_owned();
    let (name, kind, target, value, extra): (&str, &str, Option<&str>, String, String) = match ev {
        JsEvent::DocOpen => ("Open", "Doc", None, String::new(), String::new()),
        JsEvent::DocClose => ("Close", "Doc", None, String::new(), String::new()),
        JsEvent::PageOpen { page_index } => (
            "Open",
            "Page",
            None,
            String::new(),
            format!(",pageNum:{page_index}"),
        ),
        JsEvent::PageClose { page_index } => (
            "Close",
            "Page",
            None,
            String::new(),
            format!(",pageNum:{page_index}"),
        ),
        JsEvent::FieldKeystroke {
            field_name,
            value,
            change,
            will_commit,
            sel_start,
            sel_end,
        } => (
            "Keystroke",
            "Field",
            Some(field_name),
            value.clone(),
            format!(
                ",change:{},willCommit:{},selStart:{},selEnd:{}",
                js_str(change),
                will_commit,
                sel_start,
                sel_end
            ),
        ),
        JsEvent::FieldValidate { field_name, value } => (
            "Validate",
            "Field",
            Some(field_name),
            value.clone(),
            String::new(),
        ),
        JsEvent::FieldFormat { field_name, value } => (
            "Format",
            "Field",
            Some(field_name),
            value.clone(),
            String::new(),
        ),
        JsEvent::FieldCalculate { field_name } => (
            "Calculate",
            "Field",
            Some(field_name),
            cur(field_name),
            String::new(),
        ),
        JsEvent::ButtonMouseUp { field_name } => (
            "Mouse Up",
            "Field",
            Some(field_name),
            String::new(),
            String::new(),
        ),
    };
    let target_js = match target {
        Some(t) => format!(",target:{}", js_str(t)),
        None => String::new(),
    };
    let js = format!(
        "__pdf_make_event({{name:{},type:{},value:{}{}{}}});",
        js_str(name),
        js_str(kind),
        js_str(&value),
        target_js,
        extra
    );
    (js, value)
}

/// Wrap `s` in a JS string literal, escaping quotes, backslashes, control
/// characters and U+2028/2029 so it cannot break out of the literal.
fn js_str(s: &str) -> String {
    crate::str_literal::quote(s)
}
