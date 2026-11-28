//! WASM bindings for the editor UI's markup annotations (highlight, notes, ink, shapes).

use wasm_bindgen::prelude::*;

use super::editor::WasmEditor;
use crate::editor::{MarkKind, MarkPatch, MarkSpec};

#[wasm_bindgen]
impl WasmEditor {
    /// Add an annotation (`kind`: highlight, underline, strikeout, square, circle, ink, note) as
    /// one undo step and return its object number. `coords` is quad points (text markup),
    /// `[x1,y1,x2,y2]` (shapes), x,y pairs (ink) or `[x,y]` (note). Requires a Pro licence.
    #[allow(clippy::too_many_arguments)]
    pub fn annot_add(
        &mut self,
        page_index: usize,
        kind: &str,
        coords: &[f64],
        r: f64,
        g: f64,
        b: f64,
        opacity: f64,
        width: f64,
        contents: &str,
    ) -> Result<u32, JsError> {
        #[cfg(feature = "crypto")]
        super::check_permission(&self.editor.doc, |p| p.can_annotate, "annotate")?;
        let spec = MarkSpec {
            kind: MarkKind::parse(kind).map_err(|e| JsError::new(&e.to_string()))?,
            coords: coords.to_vec(),
            color: [r, g, b],
            opacity,
            width,
            contents: contents.to_owned(),
        };
        crate::editor::add_markup(&mut self.editor, page_index, &spec)
            .map_err(|e| JsError::new(&e.to_string()))
    }

    /// JSON array of the page's annotations, reflecting pending edits:
    /// `{id, subtype, rect, color, opacity, contents, width}`.
    pub fn annot_list(&self, page_index: usize) -> Result<String, JsError> {
        let list = crate::editor::list_markup(&self.editor, page_index)
            .map_err(|e| JsError::new(&e.to_string()))?;
        let items: Vec<String> = list
            .iter()
            .map(|a| {
                format!(
                    r#"{{"id":{},"subtype":{},"rect":[{},{},{},{}],"color":[{},{},{}],"opacity":{},"contents":{},"width":{}}}"#,
                    a.id,
                    super::json_str(&a.subtype),
                    a.rect[0], a.rect[1], a.rect[2], a.rect[3],
                    a.color[0], a.color[1], a.color[2],
                    a.opacity,
                    super::json_str(&a.contents),
                    a.width,
                )
            })
            .collect();
        Ok(format!("[{}]", items.join(",")))
    }

    /// Edit an annotation as one undo step. Pass empty slices / `None` / a negative opacity for
    /// properties to keep. `translate` is `[dx, dy]`; `rect` (shapes only) is the new bounds.
    pub fn annot_update(
        &mut self,
        annot_id: u32,
        color: &[f64],
        opacity: f64,
        contents: Option<String>,
        translate: &[f64],
        rect: &[f64],
    ) -> Result<(), JsError> {
        #[cfg(feature = "crypto")]
        super::check_permission(&self.editor.doc, |p| p.can_annotate, "annotate")?;
        let patch = MarkPatch {
            color: (color.len() == 3).then(|| [color[0], color[1], color[2]]),
            opacity: (opacity >= 0.0).then_some(opacity),
            contents,
            translate: (translate.len() == 2).then(|| [translate[0], translate[1]]),
            rect: (rect.len() == 4).then(|| [rect[0], rect[1], rect[2], rect[3]]),
        };
        crate::editor::update_markup(&mut self.editor, annot_id, &patch)
            .map_err(|e| JsError::new(&e.to_string()))
    }

    /// Delete an annotation from a page as one undo step.
    pub fn annot_delete(&mut self, page_index: usize, annot_id: u32) -> Result<(), JsError> {
        #[cfg(feature = "crypto")]
        super::check_permission(&self.editor.doc, |p| p.can_annotate, "annotate")?;
        crate::editor::remove_markup(&mut self.editor, page_index, annot_id)
            .map_err(|e| JsError::new(&e.to_string()))
    }
}

/// Pending edits laid over the pristine document, so reads see what `save` would write.
fn with_pending<T>(
    ed: &WasmEditor,
    read: impl FnOnce(&crate::parser::objects::PdfDocument) -> T,
) -> T {
    let overrides: std::collections::HashMap<u32, crate::parser::objects::PdfObject> = ed
        .editor
        .writer
        .all_ids()
        .into_iter()
        .filter_map(|id| ed.editor.writer.get_object(id).map(|o| (id, o.clone())))
        .collect();
    ed.editor.doc.set_overrides(overrides);
    let out = read(&ed.editor.doc);
    ed.editor.doc.clear_overrides();
    out
}

/// `(widget object id, rect, on-state name)` of the kids of a radio group.
fn radio_kids(ed: &WasmEditor, group_id: u32) -> Vec<(u32, [f64; 4], String)> {
    use crate::parser::objects::PdfObject;
    let Ok(PdfObject::Dictionary(g)) = ed.editor.get_object(group_id) else {
        return Vec::new();
    };
    let Some(PdfObject::Array(kids)) = g.get("Kids") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for k in kids {
        let PdfObject::Reference(id, _) = k else {
            continue;
        };
        let Ok(PdfObject::Dictionary(d)) = ed.editor.get_object(*id) else {
            continue;
        };
        let rect: Vec<f64> = match d.get("Rect") {
            Some(PdfObject::Array(a)) => a
                .iter()
                .filter_map(|o| match o {
                    PdfObject::Real(f) => Some(*f),
                    PdfObject::Integer(i) => Some(*i as f64),
                    _ => None,
                })
                .collect(),
            _ => continue,
        };
        if rect.len() < 4 {
            continue;
        }
        let state = match d.get("AP") {
            Some(PdfObject::Dictionary(ap)) => match ap.get("N") {
                Some(PdfObject::Dictionary(n)) => n.keys().find(|k| k.as_str() != "Off").cloned(),
                _ => None,
            },
            _ => None,
        };
        out.push((
            *id,
            [rect[0], rect[1], rect[2], rect[3]],
            state.unwrap_or_else(|| "Yes".to_owned()),
        ));
    }
    out
}

#[wasm_bindgen]
impl WasmEditor {
    /// JSON array of the AcroForm fields as they would be saved (pending edits included):
    /// `{id, name, full_name, field_type, value, checked, readonly, required, multiline,
    /// max_len, page, rect, options, kids}`. `kids` lists the widgets of a radio group as
    /// `{id, rect, state}`.
    pub fn form_list(&self) -> Result<String, JsError> {
        let fields = with_pending(self, crate::forms::read_form_fields)
            .map_err(|e| JsError::new(&e.to_string()))?;
        let mut items = Vec::new();
        for f in &fields {
            let opts: Vec<String> = f.options.iter().map(|o| super::json_str(o)).collect();
            let kids: Vec<String> = if f.field_type == crate::forms::FieldType::Radio {
                radio_kids(self, f.id)
                    .iter()
                    .map(|(id, r, st)| {
                        format!(
                            r#"{{"id":{id},"rect":[{},{},{},{}],"state":{}}}"#,
                            r[0],
                            r[1],
                            r[2],
                            r[3],
                            super::json_str(st)
                        )
                    })
                    .collect()
            } else {
                Vec::new()
            };
            items.push(format!(
                r#"{{"id":{},"name":{},"full_name":{},"field_type":{},"value":{},"checked":{},"readonly":{},"required":{},"multiline":{},"max_len":{},"page":{},"rect":[{},{},{},{}],"options":[{}],"kids":[{}]}}"#,
                f.id,
                super::json_str(&f.name),
                super::json_str(&f.full_name),
                super::json_str(&format!("{:?}", f.field_type)),
                super::json_str(&f.value),
                f.checked,
                f.readonly,
                f.required,
                f.multiline,
                f.max_len.map_or("null".to_owned(), |m| m.to_string()),
                f.page_index,
                f.rect[0], f.rect[1], f.rect[2], f.rect[3],
                opts.join(","),
                kids.join(","),
            ));
        }
        Ok(format!("[{}]", items.join(",")))
    }

    /// Set the value of the field with object number `field_id` as one undo step. Text: the
    /// string; checkbox: `"true"`/`"Yes"` or anything else for off; combo/list: the export
    /// value; radio: the on-state name of the chosen button (`"Off"` clears the group).
    pub fn form_set(&mut self, field_id: u32, value: &str) -> Result<(), JsError> {
        use crate::forms::FieldType;
        #[cfg(feature = "crypto")]
        super::check_permission(&self.editor.doc, |p| p.can_fill_forms, "fill_forms")?;
        let fields = with_pending(self, crate::forms::read_form_fields)
            .map_err(|e| JsError::new(&e.to_string()))?;
        let field = fields
            .iter()
            .find(|f| f.id == field_id)
            .ok_or_else(|| JsError::new(&format!("form field {field_id} not found")))?
            .clone();
        if field.readonly {
            return Err(JsError::new("form field is read-only"));
        }
        self.editor.checkpoint();
        let result = match field.field_type {
            FieldType::Text => crate::forms::set_text_field(&mut self.editor, &field, value),
            FieldType::Checkbox => crate::forms::set_checkbox(
                &mut self.editor,
                &field,
                value == "true" || value == "Yes",
            ),
            FieldType::List | FieldType::Combo => {
                crate::forms::set_combo_or_list(&mut self.editor, &field, value)
            }
            FieldType::Radio => set_radio(self, field.id, value),
            _ => Err(crate::error::PdfError::invalid_structure(
                "form_set: unsupported field type",
            )),
        };
        result.map_err(|e| {
            self.editor.discard_checkpoint();
            JsError::new(&e.to_string())
        })
    }
}

/// Select `state` in the radio group `group_id` (`/V` on the group, `/AS` on every widget).
fn set_radio(ed: &mut WasmEditor, group_id: u32, state: &str) -> crate::error::Result<()> {
    use crate::parser::objects::PdfObject;
    let PdfObject::Dictionary(mut g) = ed.editor.get_object(group_id)? else {
        return Err(crate::error::PdfError::invalid_structure(
            "radio group is not a dictionary",
        ));
    };
    let kids = radio_kids(ed, group_id);
    if state != "Off" && !kids.iter().any(|(_, _, s)| s == state) {
        return Err(crate::error::PdfError::invalid_structure(format!(
            "radio group has no button '{state}'"
        )));
    }
    g.insert("V".to_owned(), PdfObject::Name(state.to_owned()));
    ed.editor.replace_object(group_id, PdfObject::Dictionary(g));
    for (id, _, s) in kids {
        if let PdfObject::Dictionary(mut d) = ed.editor.get_object(id)? {
            let on = if s == state { state } else { "Off" };
            d.insert("AS".to_owned(), PdfObject::Name(on.to_owned()));
            ed.editor.replace_object(id, PdfObject::Dictionary(d));
        }
    }
    Ok(())
}
