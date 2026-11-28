//! The Acrobat commit pipeline for one field edit:
//! Keystroke(willCommit) -> Validate -> store value -> Calculate (in `/CO`
//! order) -> Format (every field that changed).
//!
//! The pipeline never touches the PDF; it returns the raw values (what goes
//! into `/V`) and the formatted display strings (what the appearance stream
//! should show) so the host can apply them.

use crate::error::{PdfError, Result};
use crate::parser::objects::PdfDocument;

use super::actions::dispatch_with_context;
use super::engine::{JsEngine, JsEvent};

/// One field whose value changed during a commit.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldChange {
    /// Full field name.
    pub name: String,
    /// Raw value, the new `/V`.
    pub value: String,
    /// Text to render: the Format script's `event.value`, or `value`.
    pub display: String,
}

/// Outcome of [`commit_field_value`].
#[derive(Debug, Clone, PartialEq)]
pub struct CommitResult {
    /// `false` when a Keystroke or Validate script rejected the value; in
    /// that case `changes` is empty and nothing should be applied.
    pub rc: bool,
    /// `app.alert` messages raised by any script, in order.
    pub alerts: Vec<String>,
    /// Changed fields: the committed field first, then calculated ones.
    pub changes: Vec<FieldChange>,
}

impl CommitResult {
    /// JSON: `{"rc":bool,"alerts":[..],"changes":[{"name","value","display"}]}`.
    pub fn to_json(&self) -> String {
        use crate::str_literal::quote;
        let alerts: Vec<String> = self.alerts.iter().map(|a| quote(a)).collect();
        let changes: Vec<String> = self
            .changes
            .iter()
            .map(|c| {
                format!(
                    r#"{{"name":{},"value":{},"display":{}}}"#,
                    quote(&c.name),
                    quote(&c.value),
                    quote(&c.display)
                )
            })
            .collect();
        format!(
            r#"{{"rc":{},"alerts":[{}],"changes":[{}]}}"#,
            self.rc,
            alerts.join(","),
            changes.join(",")
        )
    }
}

/// Commit `new_value` into the field `field_name` and run the full script
/// pipeline.  Accepted values are remembered in `engine` so later calls see
/// them even though `doc` is not rewritten.
///
/// Errors only when the field does not exist or the engine fails; script
/// errors are logged and ignored (Acrobat behaviour).
pub fn commit_field_value(
    doc: &PdfDocument,
    engine: &JsEngine,
    field_name: &str,
    new_value: &str,
) -> Result<CommitResult> {
    let mut ctx = engine.context_for(doc)?;
    let full = ctx
        .field(field_name)
        .map(|f| f.full_name.clone())
        .ok_or_else(|| PdfError::js_error(format!("field '{field_name}' not found")))?;
    let mut alerts: Vec<String> = Vec::new();
    let mut value = new_value.to_owned();

    let ks = dispatch_with_context(doc, engine, JsEvent::keystroke_commit(&full, &value), &ctx)?;
    alerts.extend(ks.alerts);
    if !ks.rc {
        return Ok(rejected(alerts));
    }
    if let Some(v) = ks.value {
        value = v;
    }

    let va = dispatch_with_context(
        doc,
        engine,
        JsEvent::FieldValidate {
            field_name: full.clone(),
            value: value.clone(),
        },
        &ctx,
    )?;
    alerts.extend(va.alerts);
    if !va.rc {
        return Ok(rejected(alerts));
    }
    if let Some(v) = va.value {
        value = v;
    }

    let mut changed: Vec<String> = vec![full.clone()];
    ctx.set_value(&full, &value);
    for (n, v) in va.modified_fields.into_iter().chain(ks.modified_fields) {
        if let Some(f) = ctx.set_value(&n, &v) {
            push_unique(&mut changed, f);
        }
    }

    // Calculate in /CO order; each field at most once.
    for name in ctx.calc_order.clone() {
        if name == full {
            continue;
        }
        let r = dispatch_with_context(
            doc,
            engine,
            JsEvent::FieldCalculate {
                field_name: name.clone(),
            },
            &ctx,
        )?;
        alerts.extend(r.alerts);
        if !r.rc {
            continue;
        }
        if let Some(v) = r.value {
            ctx.set_value(&name, &v);
            push_unique(&mut changed, name.clone());
        }
        for (n, v) in r.modified_fields {
            if let Some(f) = ctx.set_value(&n, &v) {
                push_unique(&mut changed, f);
            }
        }
    }

    // Format every changed field; Format never alters the raw value.
    let mut changes = Vec::with_capacity(changed.len());
    for name in changed {
        let raw = ctx.value_of(&name).unwrap_or("").to_owned();
        let f = dispatch_with_context(
            doc,
            engine,
            JsEvent::FieldFormat {
                field_name: name.clone(),
                value: raw.clone(),
            },
            &ctx,
        )?;
        alerts.extend(f.alerts);
        let display = f.value.unwrap_or_else(|| raw.clone());
        engine.set_value_override(&name, &raw);
        changes.push(FieldChange {
            name,
            value: raw,
            display,
        });
    }

    Ok(CommitResult {
        rc: true,
        alerts,
        changes,
    })
}

fn rejected(alerts: Vec<String>) -> CommitResult {
    CommitResult {
        rc: false,
        alerts,
        changes: vec![],
    }
}

fn push_unique(v: &mut Vec<String>, s: String) {
    if !v.contains(&s) {
        v.push(s);
    }
}
