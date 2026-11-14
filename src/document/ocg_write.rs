//! Optional content (layers) — write support (`writer` feature).
//!
//! Updates the default configuration (`/OCProperties /D`) so layer
//! visibility changes persist through incremental updates and full
//! rewrites. [`set_layer_visibility`] is the single entry point used by the
//! editor APIs (`PdfEditor`, WASM bridge, SDK).
//!
//! Reading + render-side evaluation lives in [`crate::document::ocg`].

use crate::error::{PdfError, Result};
use crate::parser::objects::{PdfDict, PdfObject};

use super::ocg::layers;

use crate::editor::document_editor::PdfEditor;

/// Set the visibility of one optional content group in the default
/// configuration and flag the document for save.
///
/// - `visible = false` → the group's reference is appended to `/D /OFF`
///   (and removed from `/ON` if present).
/// - `visible = true`  → the reference is removed from `/OFF` (and appended
///   to `/ON` so it overrides a `/BaseState /OFF` default).
///
/// Locked layers (`/D /Locked`) are rejected — UI layers panels show them
/// as non-interactive.
///
/// # Errors
/// Returns `Err` when the document has no `/OCProperties`, the layer id is
/// unknown, or the layer is locked.
pub fn set_layer_visibility(editor: &mut PdfEditor, layer_id: u32, visible: bool) -> Result<()> {
    let doc = &editor.doc;
    let exists = layers(doc)?.iter().any(|l| l.id == layer_id);
    if !exists {
        return Err(PdfError::invalid_structure(
            "set_layer_visibility: unknown optional content group id",
        ));
    }

    let catalog_id = editor.catalog_id;
    let catalog = take_dict(editor.get_object(catalog_id)?)?;

    // /OCProperties may be an indirect object or an inline catalog dict.
    let (ocprops_id, mut ocprops) = match catalog.get("OCProperties") {
        Some(PdfObject::Reference(id, _)) => {
            let id = *id;
            let dict = take_dict(editor.get_object(id)?)?;
            (Some(id), dict)
        }
        Some(obj) => (None, take_dict(obj.clone())?),
        None => {
            return Err(PdfError::invalid_structure(
                "set_layer_visibility: catalog has no /OCProperties",
            ))
        }
    };

    // /D default configuration may itself be indirect.
    let (config_id, mut config) = match ocprops.get("D") {
        Some(PdfObject::Reference(id, _)) => {
            let id = *id;
            let dict = take_dict(editor.get_object(id)?)?;
            (Some(id), dict)
        }
        Some(obj) => (None, take_dict(obj.clone())?),
        None => {
            return Err(PdfError::invalid_structure(
                "set_layer_visibility: /OCProperties has no default config /D",
            ))
        }
    };

    // Locked layers cannot be toggled.
    if ref_array_contains(&config, "Locked", layer_id) {
        return Err(PdfError::invalid_structure(
            "set_layer_visibility: layer is locked",
        ));
    }

    // Mutate /ON and /OFF.
    if visible {
        remove_ref(&mut config, "OFF", layer_id);
        ensure_ref(&mut config, "ON", layer_id);
    } else {
        remove_ref(&mut config, "ON", layer_id);
        ensure_ref(&mut config, "OFF", layer_id);
    }

    // Write the config back through the chain of ownership.
    if let Some(id) = config_id {
        editor.replace_object(id, PdfObject::Dictionary(config));
    } else {
        ocprops.insert("D".to_string(), PdfObject::Dictionary(config));
    }
    if let Some(id) = ocprops_id {
        editor.replace_object(id, PdfObject::Dictionary(ocprops));
    } else {
        let mut catalog = catalog;
        catalog.insert("OCProperties".to_string(), PdfObject::Dictionary(ocprops));
        editor.replace_object(catalog_id, PdfObject::Dictionary(catalog));
    }

    // Drop cached page/override state so re-reads see the new config.
    editor.doc.clear_page_table();
    Ok(())
}

/// Toggle a layer via a document-level convenience that re-opens the PDF
/// bytes with a fresh editor — useful for callers that only have bytes
/// (e.g. CLI, server handlers).
///
/// Returns the updated PDF bytes.
pub fn set_layer_visibility_bytes(bytes: &[u8], layer_id: u32, visible: bool) -> Result<Vec<u8>> {
    let mut editor = PdfEditor::open(bytes.to_vec())?;
    set_layer_visibility(&mut editor, layer_id, visible)?;
    editor.save_append(bytes)
}

// ---------------------------------------------------------------------------
// Dict helpers
// ---------------------------------------------------------------------------

fn take_dict(obj: PdfObject) -> Result<PdfDict> {
    match obj {
        PdfObject::Dictionary(d) => Ok(d),
        _ => Err(PdfError::invalid_structure(
            "set_layer_visibility: expected dictionary",
        )),
    }
}

fn ref_array_contains(dict: &PdfDict, key: &str, id: u32) -> bool {
    match dict.get(key) {
        Some(PdfObject::Array(arr)) => arr
            .iter()
            .any(|o| matches!(o, PdfObject::Reference(r, _) if *r == id)),
        _ => false,
    }
}

/// Remove every reference with object number `id` from the array at `key`
/// (creating an empty array when absent, harmless when it shrinks to empty).
fn remove_ref(dict: &mut PdfDict, key: &str, id: u32) {
    let arr = match dict.get_mut(key) {
        Some(PdfObject::Array(arr)) => arr,
        _ => return,
    };
    arr.retain(|o| !matches!(o, PdfObject::Reference(r, _) if *r == id));
}

/// Append `Reference(id, gen)` to the array at `key` unless already present.
fn ensure_ref(dict: &mut PdfDict, key: &str, id: u32) {
    if ref_array_contains(dict, key, id) {
        return;
    }
    // Preserve generation number from the /OCGs listing when the array
    // already exists; 0 is safe for freshly written groups.
    let gen = dict
        .get("OCGs")
        .and_then(|o| match o {
            PdfObject::Array(arr) => arr.iter().find_map(|g| match g {
                PdfObject::Reference(r, gen) if *r == id => Some(*gen),
                _ => None,
            }),
            _ => None,
        })
        .unwrap_or(0);
    let entry = dict
        .entry(key.to_string())
        .or_insert_with(|| PdfObject::Array(Vec::new()));
    if let PdfObject::Array(arr) = entry {
        arr.push(PdfObject::Reference(id, gen));
    }
}
