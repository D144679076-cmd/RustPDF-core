//! Automatic font embedding for PDF/A conversion (ISO 19005-1 §6.3.4).
//!
//! PDF/A requires every font program to be embedded, including the Standard 14.
//! [`embed_missing_fonts`] walks every font dictionary reachable from page
//! `/Resources` (inherited ones included), Form XObjects (recursively, with a
//! cycle guard), annotation appearance streams and the AcroForm `/DR`, and for
//! each simple font lacking `/FontFile`, `/FontFile2` or `/FontFile3`:
//!
//! 1. resolves a font program via [`crate::fonts::font_resolver::resolve_strict`]
//!    (runtime-registered host font, then the bundled Liberation faces);
//! 2. embeds it whole as a Flate-compressed `/FontFile2` (`/Length1` set);
//! 3. creates or completes the `/FontDescriptor` from the program's metrics;
//! 4. keeps a consistent existing `/Widths`, otherwise rebuilds
//!    `/FirstChar`/`/LastChar`/`/Widths` from the program's glyph advances.
//!
//! If no program can be resolved the conversion fails with an error naming the
//! font — it never silently succeeds. No subsetting is performed (the crate has
//! no glyf/loca subsetter), so the whole face is embedded once and shared by all
//! fonts that resolve to the same program.

use std::collections::{HashMap, HashSet};

use super::pdfa_font_metrics::{read_metrics, FontProgramMetrics};
use crate::editor::PdfEditor;
use crate::error::{PdfError, Result};
use crate::fonts::encoding::{BaseEncoding, Encoding};
use crate::fonts::font_resolver::resolve_strict;
use crate::fonts::truetype::TrueTypeFont;
use crate::parser::objects::{PdfDict, PdfObject};
use crate::writer::streams::make_flate_stream;

/// Upper bound on `/Parent` and reference-chain hops (guards malformed loops).
const MAX_HOPS: usize = 64;

/// Traversal state shared across pages.
#[derive(Default)]
struct Ctx {
    visited_forms: HashSet<u32>,
    visited_fonts: HashSet<u32>,
    /// Lower-cased `/BaseFont` → object id of the already-embedded `/FontFile2`.
    file_cache: HashMap<String, u32>,
}

/// Embed a font program for every unembedded font reachable from the document.
///
/// Called by the PDF/A converters. Fails with the offending font's name if a
/// font cannot be embedded; the editor may then hold partial changes and
/// should be discarded by the caller.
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

fn dict_of(obj: &PdfObject) -> PdfDict {
    obj.as_dict().cloned().unwrap_or_default()
}

/// Follow references through the editor's copy-on-write view.
fn resolve(editor: &PdfEditor, obj: &PdfObject) -> Result<PdfObject> {
    let mut cur = obj.clone();
    for _ in 0..MAX_HOPS {
        match cur {
            PdfObject::Reference(id, _) => cur = editor.get_object(id)?,
            other => return Ok(other),
        }
    }
    Err(PdfError::invalid_token(0, "reference chain too deep"))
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
fn process_resources(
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

    if let Some(xo) = dict.get("XObject") {
        if let PdfObject::Dictionary(map) = resolve(editor, xo)? {
            for v in map.values() {
                if let PdfObject::Reference(id, _) = v {
                    process_form(editor, ctx, *id)?;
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
            PdfObject::Reference(id, _) => {
                if !ctx.visited_fonts.insert(id) {
                    continue;
                }
                if let PdfObject::Dictionary(fd) = editor.get_object(id)? {
                    if let Some(new_fd) = embed_font(editor, ctx, &fd, Some(id))? {
                        editor.replace_object(id, PdfObject::Dictionary(new_fd));
                    }
                }
            }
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

/// Process a Form XObject (or appearance stream) and its nested resources.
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

fn has_font_file(desc: &PdfDict) -> bool {
    ["FontFile", "FontFile2", "FontFile3"]
        .iter()
        .any(|k| desc.contains_key(*k))
}

fn font_err(editor: &PdfEditor, id: Option<u32>, msg: String) -> PdfError {
    let offset = id.and_then(|i| editor.doc.object_offset(i)).unwrap_or(0);
    PdfError::invalid_token(offset, msg)
}

/// Strip a `ABCDEF+` subset tag from a PostScript name.
fn strip_subset_tag(name: &str) -> &str {
    match name.split_once('+') {
        Some((tag, rest)) if tag.len() == 6 && tag.chars().all(|c| c.is_ascii_uppercase()) => rest,
        _ => name,
    }
}

/// Embed a program into one font dictionary. `Ok(None)` means nothing to do.
fn embed_font(
    editor: &mut PdfEditor,
    ctx: &mut Ctx,
    font: &PdfDict,
    font_id: Option<u32>,
) -> Result<Option<PdfDict>> {
    let subtype = font.get("Subtype").and_then(|o| o.as_name()).unwrap_or("");
    let base_font = font
        .get("BaseFont")
        .and_then(|o| o.as_name())
        .unwrap_or("")
        .to_owned();

    match subtype {
        "Type3" => return Ok(None),
        "Type0" => return check_type0(editor, font, font_id, &base_font),
        _ => {}
    }

    // Existing descriptor (indirect or direct), if any.
    let (desc_id, existing_desc) = match font.get("FontDescriptor") {
        Some(PdfObject::Reference(id, _)) => (Some(*id), dict_of(&editor.get_object(*id)?)),
        Some(PdfObject::Dictionary(d)) => (None, d.clone()),
        _ => (None, PdfDict::new()),
    };
    if has_font_file(&existing_desc) {
        return Ok(None);
    }

    if base_font.is_empty() {
        return Err(font_err(
            editor,
            font_id,
            "cannot embed font: dictionary has no /BaseFont".to_owned(),
        ));
    }
    let ps_name = strip_subset_tag(&base_font).to_owned();
    let program = resolve_strict(&ps_name).ok_or_else(|| {
        font_err(
            editor,
            font_id,
            format!(
                "cannot embed font '{base_font}': no font program available \
                 (not registered via register_font and no bundled substitute)"
            ),
        )
    })?;
    let ttf = TrueTypeFont::parse(&program).map_err(|e| {
        font_err(
            editor,
            font_id,
            format!("cannot embed font '{base_font}': program unreadable: {e}"),
        )
    })?;
    let metrics = read_metrics(&program).ok_or_else(|| {
        font_err(
            editor,
            font_id,
            format!("cannot embed font '{base_font}': program lacks head/hhea tables"),
        )
    })?;

    // One shared /FontFile2 per distinct program.
    let key = ps_name.to_lowercase();
    let file_id = match ctx.file_cache.get(&key) {
        Some(id) => *id,
        None => {
            let mut extras = PdfDict::new();
            extras.insert(
                "Length1".to_owned(),
                PdfObject::Integer(program.len() as i64),
            );
            let stream = make_flate_stream(&program, extras)?;
            let id = editor.add_object(PdfObject::Stream(Box::new(stream)));
            ctx.file_cache.insert(key, id);
            id
        }
    };

    let desc = complete_descriptor(existing_desc, &ps_name, &metrics, file_id);
    let flags = desc.get("Flags").and_then(|o| o.as_integer()).unwrap_or(32);
    let desc_ref = match desc_id {
        Some(id) => {
            editor.replace_object(id, PdfObject::Dictionary(desc));
            id
        }
        None => editor.add_object(PdfObject::Dictionary(desc)),
    };

    let mut out = font.clone();
    out.insert("Subtype".to_owned(), PdfObject::Name("TrueType".to_owned()));
    out.insert(
        "FontDescriptor".to_owned(),
        PdfObject::Reference(desc_ref, 0),
    );

    let symbolic = flags & 4 != 0 && flags & 32 == 0;
    let enc_obj = match font.get("Encoding") {
        Some(e) => Some(resolve(editor, e)?),
        None => None,
    };
    let encoding = if symbolic {
        None
    } else {
        Some(build_encoding(enc_obj.as_ref()))
    };
    if enc_obj.is_none() && !symbolic {
        out.insert(
            "Encoding".to_owned(),
            PdfObject::Name("WinAnsiEncoding".to_owned()),
        );
    }

    apply_widths(editor, font, &mut out, &ttf, encoding.as_ref())?;
    Ok(Some(out))
}

/// Reject non-embedded CID fonts: CID→glyph mapping cannot be inferred.
fn check_type0(
    editor: &PdfEditor,
    font: &PdfDict,
    font_id: Option<u32>,
    base_font: &str,
) -> Result<Option<PdfDict>> {
    let desc_fonts = match font.get("DescendantFonts") {
        Some(d) => resolve(editor, d)?,
        None => PdfObject::Null,
    };
    let embedded = match &desc_fonts {
        PdfObject::Array(a) => match a.first() {
            Some(first) => {
                let cid = dict_of(&resolve(editor, first)?);
                match cid.get("FontDescriptor") {
                    Some(d) => has_font_file(&dict_of(&resolve(editor, d)?)),
                    None => false,
                }
            }
            None => false,
        },
        _ => false,
    };
    if embedded {
        Ok(None)
    } else {
        Err(font_err(
            editor,
            font_id,
            format!(
                "cannot embed composite font '{base_font}': non-embedded Type0/CID \
                 fonts cannot be substituted automatically"
            ),
        ))
    }
}

/// Fill a descriptor's missing entries from program metrics and attach the file.
fn complete_descriptor(
    mut desc: PdfDict,
    ps_name: &str,
    m: &FontProgramMetrics,
    file_id: u32,
) -> PdfDict {
    let italic = m.italic_angle != 0.0 || ps_name.to_lowercase().contains("italic");
    let italic = italic || ps_name.to_lowercase().contains("oblique");
    let bold = m.weight_class >= 600 || ps_name.to_lowercase().contains("bold");
    let lower = ps_name.to_lowercase();
    let mut flags = 32; // Nonsymbolic
    if m.fixed_pitch {
        flags |= 1;
    }
    if lower.contains("times") || lower.contains("serif") {
        flags |= 2;
    }
    if italic {
        flags |= 64;
    }
    if bold {
        flags |= 1 << 18; // ForceBold
    }

    let mut set = |k: &str, v: PdfObject| {
        desc.entry(k.to_owned()).or_insert(v);
    };
    set("Type", PdfObject::Name("FontDescriptor".to_owned()));
    set("FontName", PdfObject::Name(ps_name.to_owned()));
    set("Flags", PdfObject::Integer(flags));
    set(
        "FontBBox",
        PdfObject::Array(m.bbox.iter().map(|v| PdfObject::Integer(*v)).collect()),
    );
    set("ItalicAngle", PdfObject::Real(m.italic_angle));
    set("Ascent", PdfObject::Integer(m.ascent));
    set("Descent", PdfObject::Integer(m.descent));
    set("CapHeight", PdfObject::Integer(m.cap_height));
    set("StemV", PdfObject::Integer(if bold { 140 } else { 80 }));
    desc.insert("FontFile2".to_owned(), PdfObject::Reference(file_id, 0));
    desc
}

/// Build the code→glyph-name table the font's `/Encoding` selects.
///
/// Absent or unknown encodings default to WinAnsi (the encoding the converter
/// writes for fonts that had none).
fn build_encoding(enc: Option<&PdfObject>) -> Encoding {
    match enc {
        Some(PdfObject::Name(n)) => {
            Encoding::from_base(BaseEncoding::from_name(n).unwrap_or(BaseEncoding::WinAnsi))
        }
        Some(PdfObject::Dictionary(d)) => {
            let base = d
                .get("BaseEncoding")
                .and_then(|o| o.as_name())
                .and_then(BaseEncoding::from_name)
                .unwrap_or(BaseEncoding::Standard);
            let mut e = Encoding::from_base(base);
            if let Some(PdfObject::Array(diffs)) = d.get("Differences") {
                let mut code: i64 = 0;
                let mut pairs: Vec<(u8, String)> = Vec::new();
                for item in diffs {
                    match item {
                        PdfObject::Integer(n) => code = *n,
                        PdfObject::Name(name) => {
                            if let Ok(c) = u8::try_from(code) {
                                pairs.push((c, name.clone()));
                            }
                            code += 1;
                        }
                        _ => {}
                    }
                }
                let refs: Vec<(u8, &str)> = pairs.iter().map(|(c, n)| (*c, n.as_str())).collect();
                e.apply_differences(&refs);
            }
            e
        }
        _ => Encoding::from_base(BaseEncoding::WinAnsi),
    }
}

/// Keep a consistent existing `/Widths`, otherwise rebuild it from `ttf`.
fn apply_widths(
    editor: &PdfEditor,
    original: &PdfDict,
    out: &mut PdfDict,
    ttf: &TrueTypeFont,
    encoding: Option<&Encoding>,
) -> Result<()> {
    let first = original.get("FirstChar").and_then(|o| o.as_integer());
    let last = original.get("LastChar").and_then(|o| o.as_integer());
    if let (Some(f), Some(l), Some(w)) = (first, last, original.get("Widths")) {
        if let PdfObject::Array(arr) = resolve(editor, w)? {
            let numeric = arr
                .iter()
                .all(|o| matches!(o, PdfObject::Integer(_) | PdfObject::Real(_)));
            if l >= f && f >= 0 && l <= 255 && numeric && arr.len() as i64 == l - f + 1 {
                return Ok(());
            }
        }
    }

    let upm = ttf.units_per_em.max(1) as f64;
    let widths: Vec<PdfObject> = (32u32..=255)
        .map(|code| {
            let ch = match encoding {
                Some(e) => e.decode_char(code as u8),
                None => char::from_u32(code),
            };
            let w = ch
                .and_then(|c| ttf.glyph_id(c as u32))
                .map(|gid| (ttf.glyph_advance(gid) as f64 * 1000.0 / upm).round() as i64)
                .unwrap_or(0);
            PdfObject::Integer(w)
        })
        .collect();
    out.insert("FirstChar".to_owned(), PdfObject::Integer(32));
    out.insert("LastChar".to_owned(), PdfObject::Integer(255));
    out.insert("Widths".to_owned(), PdfObject::Array(widths));
    Ok(())
}
