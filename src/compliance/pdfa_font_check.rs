//! PDF/A font-embedding validation (ISO 19005-1 §6.3.4, rule id `6.2.2`).
//!
//! Every font program must be embedded — the Standard 14 are **not** exempt.
//! Fonts are collected from every place a content stream can select one:
//! page `/Resources` (inherited ones included), Form XObjects (recursively, with
//! a cycle guard), annotation appearance streams, Type3 glyph resources, tiling
//! patterns, ExtGState `/Font` entries and the AcroForm `/DR`.

use std::collections::HashSet;

use super::pdfa::PdfAViolation;
use crate::document::catalog::Catalog;
use crate::error::{PdfError, Result};
use crate::parser::objects::{PdfDict, PdfDocument, PdfObject};

/// Upper bound on `/Parent` hops (guards malformed loops).
const MAX_HOPS: usize = 64;

#[derive(Default)]
struct State {
    /// Stream objects (forms, patterns, appearance streams) already walked.
    visited_streams: HashSet<u32>,
    /// Indirect font objects already checked.
    visited_fonts: HashSet<u32>,
}

/// Report every font reachable from the document that lacks an embedded program.
///
/// Appends a `6.2.2` [`PdfAViolation`] per offending font. Standard-14 fonts are
/// checked like any other. Unreadable sub-objects are skipped, not fatal.
///
/// # Errors
///
/// Returns an error only if the catalog or a page dictionary cannot be read.
pub(super) fn check_font_embedding(doc: &PdfDocument, v: &mut Vec<PdfAViolation>) -> Result<()> {
    let catalog = Catalog::from_document(doc)?;
    let mut st = State::default();

    for i in 0..catalog.page_count {
        let page = catalog.get_page_dict(doc, i)?;
        let loc = format!("page {i}");
        if let Some(res) = inherited_resources(doc, &page) {
            walk_resources(doc, &mut st, &res, &loc, v);
        }
        walk_annotations(doc, &mut st, &page, &loc, v);
    }

    // AcroForm default resources.
    let root = doc
        .trailer
        .get("Root")
        .ok_or_else(|| PdfError::invalid_structure("no /Root in document trailer"))?;
    if let Ok(PdfObject::Dictionary(root)) = doc.resolve(root) {
        if let Some(acro) = root.get("AcroForm").and_then(|a| doc.resolve(a).ok()) {
            if let Some(dr) = acro.as_dict().and_then(|d| d.get("DR")) {
                walk_resources(doc, &mut st, dr, "AcroForm /DR", v);
            }
        }
    }
    Ok(())
}

/// A page's `/Resources` value, walking `/Parent` when the page has none.
fn inherited_resources(doc: &PdfDocument, page: &PdfDict) -> Option<PdfObject> {
    let mut node = page.clone();
    for _ in 0..MAX_HOPS {
        if let Some(r) = node.get("Resources") {
            return Some(r.clone());
        }
        let parent = doc.resolve(node.get("Parent")?).ok()?;
        node = parent.as_dict()?.clone();
    }
    None
}

fn walk_resources(
    doc: &PdfDocument,
    st: &mut State,
    res: &PdfObject,
    loc: &str,
    v: &mut Vec<PdfAViolation>,
) {
    let Some(res) = doc.resolve(res).ok().and_then(|o| o.as_dict().cloned()) else {
        return;
    };

    if let Some(PdfObject::Dictionary(fonts)) = res.get("Font").and_then(|f| doc.resolve(f).ok()) {
        for (name, entry) in &fonts {
            check_font(doc, st, name, entry, loc, v);
        }
    }

    // Form XObjects and tiling patterns are streams carrying their own /Resources.
    for key in ["XObject", "Pattern"] {
        if let Some(PdfObject::Dictionary(map)) = res.get(key).and_then(|m| doc.resolve(m).ok()) {
            for entry in map.values() {
                if let PdfObject::Reference(id, _) = entry {
                    walk_stream(doc, st, *id, loc, v);
                }
            }
        }
    }

    // ExtGState /Font [fontRef size].
    if let Some(PdfObject::Dictionary(map)) = res.get("ExtGState").and_then(|m| doc.resolve(m).ok())
    {
        for (gs_name, gs) in &map {
            let Some(gs) = doc.resolve(gs).ok().and_then(|o| o.as_dict().cloned()) else {
                continue;
            };
            let arr = gs.get("Font").and_then(|f| doc.resolve(f).ok());
            if let Some(PdfObject::Array(a)) = arr {
                if let Some(font) = a.first() {
                    let label = format!("ExtGState {gs_name}");
                    check_font(doc, st, &label, font, loc, v);
                }
            }
        }
    }
}

/// Walk a Form XObject / pattern / appearance stream's `/Resources` once.
fn walk_stream(doc: &PdfDocument, st: &mut State, id: u32, loc: &str, v: &mut Vec<PdfAViolation>) {
    if !st.visited_streams.insert(id) {
        return;
    }
    let Ok(PdfObject::Stream(s)) = doc.get_object(id) else {
        return;
    };
    if s.dict.get("Subtype").and_then(|o| o.as_name()) == Some("Image") {
        return;
    }
    if let Some(res) = s.dict.get("Resources") {
        walk_resources(doc, st, res, loc, v);
    }
}

fn walk_annotations(
    doc: &PdfDocument,
    st: &mut State,
    page: &PdfDict,
    loc: &str,
    v: &mut Vec<PdfAViolation>,
) {
    let Some(PdfObject::Array(annots)) = page.get("Annots").and_then(|a| doc.resolve(a).ok())
    else {
        return;
    };
    for a in annots {
        let Some(annot) = doc.resolve(&a).ok().and_then(|o| o.as_dict().cloned()) else {
            continue;
        };
        let Some(ap) = annot
            .get("AP")
            .and_then(|x| doc.resolve(x).ok())
            .and_then(|o| o.as_dict().cloned())
        else {
            continue;
        };
        for key in ["N", "D", "R"] {
            match ap.get(key) {
                Some(PdfObject::Reference(id, _)) => match doc.get_object(*id) {
                    Ok(PdfObject::Stream(_)) => walk_stream(doc, st, *id, loc, v),
                    Ok(PdfObject::Dictionary(states)) => walk_states(doc, st, &states, loc, v),
                    _ => {}
                },
                Some(PdfObject::Dictionary(states)) => walk_states(doc, st, states, loc, v),
                _ => {}
            }
        }
    }
}

fn walk_states(
    doc: &PdfDocument,
    st: &mut State,
    states: &PdfDict,
    loc: &str,
    v: &mut Vec<PdfAViolation>,
) {
    for s in states.values() {
        if let PdfObject::Reference(id, _) = s {
            walk_stream(doc, st, *id, loc, v);
        }
    }
}

fn has_font_file(desc: &PdfDict) -> bool {
    ["FontFile", "FontFile2", "FontFile3"]
        .iter()
        .any(|k| desc.contains_key(*k))
}

fn violation(msg: String, obj_id: Option<u32>) -> PdfAViolation {
    PdfAViolation {
        rule: "6.2.2".to_owned(),
        description: msg,
        obj_id,
    }
}

/// Check one font (reference or direct dictionary).
fn check_font(
    doc: &PdfDocument,
    st: &mut State,
    name: &str,
    entry: &PdfObject,
    loc: &str,
    v: &mut Vec<PdfAViolation>,
) {
    let font_id = match entry {
        PdfObject::Reference(id, _) => {
            if !st.visited_fonts.insert(*id) {
                return;
            }
            Some(*id)
        }
        _ => None,
    };
    let Some(font) = doc.resolve(entry).ok().and_then(|o| o.as_dict().cloned()) else {
        return;
    };
    let subtype = font.get("Subtype").and_then(|o| o.as_name()).unwrap_or("");

    if subtype == "Type3" {
        // Glyphs are inline procedures; only their resources can name fonts.
        if let Some(res) = font.get("Resources") {
            walk_resources(doc, st, res, loc, v);
        }
        return;
    }

    // Type0: the program lives on the descendant CIDFont's descriptor.
    let (desc_owner, owner_id) = if subtype == "Type0" {
        let desc_fonts = font
            .get("DescendantFonts")
            .and_then(|d| doc.resolve(d).ok());
        match desc_fonts {
            Some(PdfObject::Array(a)) if !a.is_empty() => {
                let id = match &a[0] {
                    PdfObject::Reference(i, _) => Some(*i),
                    _ => None,
                };
                let d = doc.resolve(&a[0]).ok().and_then(|o| o.as_dict().cloned());
                (d.unwrap_or_default(), id.or(font_id))
            }
            _ => (PdfDict::new(), font_id),
        }
    } else {
        (font, font_id)
    };

    let Some(desc_ref) = desc_owner.get("FontDescriptor") else {
        v.push(violation(
            format!("Font '{name}' ({loc}) has no FontDescriptor"),
            owner_id,
        ));
        return;
    };
    let desc_id = match desc_ref {
        PdfObject::Reference(id, _) => Some(*id),
        _ => None,
    };
    let Some(desc) = doc
        .resolve(desc_ref)
        .ok()
        .and_then(|o| o.as_dict().cloned())
    else {
        return;
    };
    if !has_font_file(&desc) {
        v.push(violation(
            format!("Font '{name}' ({loc}) FontDescriptor missing embedded font file"),
            desc_id.or(owner_id),
        ));
    }
}
