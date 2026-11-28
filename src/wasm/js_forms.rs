//! WASM bindings for the Acrobat-style form JavaScript pipeline.
//!
//! [`WasmEditor::commit_field_value`] runs Keystroke (willCommit) ->
//! Validate -> Calculate (`/AcroForm /CO` order) -> Format for one edit and
//! applies the result to the document: `/V` gets the raw value, the
//! appearance stream shows the formatted display string.
//!
//! Call [`WasmEditor::enable_javascript`] first.

use wasm_bindgen::prelude::*;

use super::editor::WasmEditor;

#[wasm_bindgen]
impl WasmEditor {
    /// Commit `value` into the form field `field_name` (full or partial
    /// name) through the field's JavaScript actions.
    ///
    /// Pipeline: `/AA /K` keystroke (`willCommit = true`), `/AA /V`
    /// validate, store, `/AA /C` calculate of every field in `/AcroForm /CO`
    /// order, `/AA /F` format of every changed field.  On success the raw
    /// values are written to `/V` and the formatted strings are drawn in the
    /// appearance streams (text fields); the document is changed.  When a
    /// script rejects the value (`event.rc = false`) nothing is changed.
    ///
    /// Returns JSON: `{"rc": bool, "alerts": string[], "changes":
    /// [{"name": string, "value": string, "display": string}]}` where
    /// `changes` lists the committed field first, then calculated fields.
    /// Show `alerts` to the user (they are the scripts' `app.alert` texts).
    ///
    /// Errors: JavaScript not enabled, unknown field, or no permission to
    /// fill forms.
    pub fn commit_field_value(&mut self, field_name: &str, value: &str) -> Result<String, JsError> {
        #[cfg(feature = "crypto")]
        super::check_permission(&self.editor.doc, |p| p.can_fill_forms, "fill_forms")?;
        let engine = self.js_engine.as_ref().ok_or_else(|| {
            JsError::new("JavaScript not enabled; call enable_javascript() first")
        })?;
        let result = crate::js::commit_field_value(&self.editor.doc, engine, field_name, value)
            .map_err(|e| JsError::new(&e.to_string()))?;
        if result.rc {
            for c in &result.changes {
                self.apply_field_display(&c.name, &c.value, &c.display)?;
            }
        }
        Ok(result.to_json())
    }

    /// Write `value` to `/V` of `name` and draw `display` in its appearance.
    fn apply_field_display(
        &mut self,
        name: &str,
        value: &str,
        display: &str,
    ) -> Result<(), JsError> {
        let fields = crate::forms::read_form_fields(&self.editor.doc)
            .map_err(|e| JsError::new(&e.to_string()))?;
        let field = fields
            .iter()
            .find(|f| f.full_name == name || f.name == name)
            .ok_or_else(|| JsError::new(&format!("field '{name}' not found")))?
            .clone();
        if field.field_type == crate::forms::FieldType::Text {
            crate::forms::set_text_field_display(&mut self.editor, &field, value, display)
                .map_err(|e| JsError::new(&e.to_string()))
        } else {
            self.set_field_value(name, value)
        }
    }
}
