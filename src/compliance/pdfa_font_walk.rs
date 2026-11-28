//! Resource walker for PDF/A font embedding.
//!
//! Visits every place a content stream can select a font and hands each font
//! dictionary to [`super::pdfa_fonts::embed_font`]: page `/Resources` (inherited
//! ones included), Form XObjects, tiling patterns, ExtGState `/Font`, Type3
//! glyph resources, annotation appearance streams and the AcroForm `/DR`.
//! Stream visits are cycle-guarded. The read-only twin used by the validator is
//! `pdfa_font_check`.

use super::pdfa_fonts::{dict_of, embed_font, resolve, Ctx, MAX_HOPS};
use crate::editor::PdfEditor;
use crate::error::Result;
use crate::parser::objects::{PdfDict, PdfObject};

/// Embed a font program for every unembedded font reachable from the document.
///
/// Called by the PDF/A converters. Fails with the offending font's name if a
/// font cannot be embedded; the editor may then hold partial changes, which the
/// converters roll back (see `convert_to_pdfa_1b`).
///
/// # Errors
///
/// Returns [`PdfError::InvalidToken`] (offset = the font object's file offset,
/// or 0 for objects created in this session) when no font program resolves for a
/// font, when its program cannot be parsed, or when it is a non-embedded
/// composite (Type0) font, which cannot be substituted safely.
pub(crate) fn embed_missing_fonts(editor: &mut PdfEditor) -> Result<()> {
    let mut ctx = Ctx::default();

    for i in 0..editor.page_count()? {
        let (page_id, page) = editor.get_page_dict(i)?;
        if let Some((owner_id, res)) = find_resources(editor, page_id, &page)? {
            if let Some(new_res) = process_resources(editor, &mut ctx, res)? {
                let mut owner = dict_of(&editor.get_object(owner_id)?);
                owner.insert("Resources".to_owned(), PdfObject::Dictionary(new_res));
                editor.replace_object(owner_id, PdfObject::Dictionary(owner));
            }
        }
        process_annotations(editor, &mut ctx, &page)?;
    }
    process_acroform_dr(editor, &mut ctx)
}

/// Find a page's `/Resources`, walking `/Parent` for inherited ones.
///
/// Returns the object id of the node that owns the entry (so a rewritten direct
/// dictionary can be stored back there) and the raw `/Resources` value.
fn find_resources(
    editor: &PdfEditor,
    page_id: u32,
    page: &PdfDict,
) -> Result<Option<(u32, PdfObject)>> {
    let mut id = page_id;
    let mut node = page.clone();
    for _ in 0..MAX_HOPS {
        if let Some(res) = node.get("Resources") {
            return Ok(Some((id, res.clone())));
        }
        match node.get("Parent") {
            Some(PdfObject::Reference(pid, _)) => {
                id = *pid;
                node = dict_of(&editor.get_object(id)?);
            }
            _ => return Ok(None),
        }
    }
    Ok(None)
}

/// Embed fonts reachable from a `/Resources` value.
///
/// For an indirect resources dictionary, changes are written back in place and
/// `None` is returned. For a direct one, the rewritten dictionary is returned
/// (only when something changed) for the caller to store.
pub(super) fn process_resources(
    editor: &mut PdfEditor,
    ctx: &mut Ctx,
    res: PdfObject,
) -> Result<Option<PdfDict>> {
    let (res_id, mut dict) = match &res {
        PdfObject::Reference(id, _) => match resolve(editor, &res)? {
            PdfObject::Dictionary(d) => (Some(*id), d),
            _ => return Ok(None),
        },
        PdfObject::Dictionary(d) => (None, d.clone()),
        _ => return Ok(None),
    };
    let mut changed = false;

    match dict.get("Font").cloned() {
        Some(PdfObject::Reference(fid, _)) => {
            if let PdfObject::Dictionary(mut map) = editor.get_object(fid)? {
                if process_font_map(editor, ctx, &mut map)? {
                    editor.replace_object(fid, PdfObject::Dictionary(map));
                }
            }
        }
        Some(PdfObject::Dictionary(mut map)) => {
            if process_font_map(editor, ctx, &mut map)? {
                dict.insert("Font".to_owned(), PdfObject::Dictionary(map));
                changed = true;
            }
        }
        _ => {}
    }

    // Form XObjects and tiling patterns are streams carrying their own /Resources.
    for key in ["XObject", "Pattern"] {
        if let Some(xo) = dict.get(key) {
            if let PdfObject::Dictionary(map) = resolve(editor, xo)? {
                for v in map.values() {
                    if let PdfObject::Reference(id, _) = v {
                        process_form(editor, ctx, *id)?;
                    }
                }
            }
        }
    }

    // ExtGState /Font [fontRef size]: the font object is always indirect.
    if let Some(egs) = dict.get("ExtGState") {
        if let PdfObject::Dictionary(map) = resolve(editor, egs)? {
            for gs in map.values() {
                let gs = dict_of(&resolve(editor, gs)?);
                let Some(arr) = gs.get("Font") else { continue };
                if let PdfObject::Array(a) = resolve(editor, arr)? {
                    if let Some(PdfObject::Reference(fid, _)) = a.first() {
                        process_font_ref(editor, ctx, *fid)?;
                    }
                }
            }
        }
    }

    match (changed, res_id) {
        (true, Some(id)) => {
            editor.replace_object(id, PdfObject::Dictionary(dict));
            Ok(None)
        }
        (true, None) => Ok(Some(dict)),
        _ => Ok(None),
    }
}

/// Embed every font in a `/Font` resource map; returns whether the map changed
/// (only direct font dictionaries change the map — indirect ones are replaced
/// in place).
fn process_font_map(editor: &mut PdfEditor, ctx: &mut Ctx, map: &mut PdfDict) -> Result<bool> {
    let mut changed = false;
    let entries: Vec<(String, PdfObject)> =
        map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    for (key, val) in entries {
        match val {
            PdfObject::Reference(id, _) => process_font_ref(editor, ctx, id)?,
            PdfObject::Dictionary(fd) => {
                if let Some(new_fd) = embed_font(editor, ctx, &fd, None)? {
                    map.insert(key, PdfObject::Dictionary(new_fd));
                    changed = true;
                }
            }
            _ => {}
        }
    }
    Ok(changed)
}

/// Embed an indirect font object once (shared fonts are visited a single time).
fn process_font_ref(editor: &mut PdfEditor, ctx: &mut Ctx, id: u32) -> Result<()> {
    if !ctx.visited_fonts.insert(id) {
        return Ok(());
    }
    if let PdfObject::Dictionary(fd) = editor.get_object(id)? {
        if let Some(new_fd) = embed_font(editor, ctx, &fd, Some(id))? {
            editor.replace_object(id, PdfObject::Dictionary(new_fd));
        }
    }
    Ok(())
}

/// Process a Form XObject, tiling pattern (or appearance stream) and its nested resources.
fn process_form(editor: &mut PdfEditor, ctx: &mut Ctx, id: u32) -> Result<()> {
    if !ctx.visited_forms.insert(id) {
        return Ok(());
    }
    let stream = match editor.get_object(id)? {
        PdfObject::Stream(s) => s,
        _ => return Ok(()),
    };
    if stream.dict.get("Subtype").and_then(|o| o.as_name()) == Some("Image") {
        return Ok(());
    }
    if let Some(res) = stream.dict.get("Resources").cloned() {
        if let Some(new_res) = process_resources(editor, ctx, res)? {
            let mut s = stream;
            s.dict
                .insert("Resources".to_owned(), PdfObject::Dictionary(new_res));
            editor.replace_object(id, PdfObject::Stream(s));
        }
    }
    Ok(())
}

/// Visit the appearance streams (`/AP` `/N`, `/D`, `/R`) of every annotation.
fn process_annotations(editor: &mut PdfEditor, ctx: &mut Ctx, page: &PdfDict) -> Result<()> {
    let annots = match page.get("Annots") {
        Some(a) => match resolve(editor, a)? {
            PdfObject::Array(v) => v,
            _ => return Ok(()),
        },
        None => return Ok(()),
    };
    for a in annots {
        let annot = dict_of(&resolve(editor, &a)?);
        let ap = match annot.get("AP") {
            Some(ap) => dict_of(&resolve(editor, ap)?),
            None => continue,
        };
        for key in ["N", "D", "R"] {
            let Some(entry) = ap.get(key) else { continue };
            match entry {
                PdfObject::Reference(id, _) => match editor.get_object(*id)? {
                    PdfObject::Stream(_) => process_form(editor, ctx, *id)?,
                    PdfObject::Dictionary(states) => {
                        for v in states.values() {
                            if let PdfObject::Reference(sid, _) = v {
                                process_form(editor, ctx, *sid)?;
                            }
                        }
                    }
                    _ => {}
                },
                PdfObject::Dictionary(states) => {
                    for v in states.values() {
                        if let PdfObject::Reference(sid, _) = v {
                            process_form(editor, ctx, *sid)?;
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Embed fonts in the AcroForm default resources (`/AcroForm /DR`).
fn process_acroform_dr(editor: &mut PdfEditor, ctx: &mut Ctx) -> Result<()> {
    let cat_id = editor.catalog_id;
    let mut catalog = dict_of(&editor.get_object(cat_id)?);
    let Some(acro) = catalog.get("AcroForm").cloned() else {
        return Ok(());
    };
    let (acro_id, mut acro_dict) = match &acro {
        PdfObject::Reference(id, _) => (Some(*id), dict_of(&resolve(editor, &acro)?)),
        PdfObject::Dictionary(d) => (None, d.clone()),
        _ => return Ok(()),
    };
    let Some(dr) = acro_dict.get("DR").cloned() else {
        return Ok(());
    };
    if let Some(new_dr) = process_resources(editor, ctx, dr)? {
        acro_dict.insert("DR".to_owned(), PdfObject::Dictionary(new_dr));
        match acro_id {
            Some(id) => editor.replace_object(id, PdfObject::Dictionary(acro_dict)),
            None => {
                catalog.insert("AcroForm".to_owned(), PdfObject::Dictionary(acro_dict));
                editor.replace_object(cat_id, PdfObject::Dictionary(catalog));
            }
        }
    }
    Ok(())
}
