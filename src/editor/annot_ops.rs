//! Markup annotations for the editor UI: add, list, update and delete with undo.
//!
//! Unlike [`super::annotation`] (a general builder), every annotation made here carries
//! `/CA` (opacity), a UTF-16 `/Contents` when needed and a self-contained appearance
//! stream (`/AP /N`, BBox = Rect, page coordinates) so the page renderer and other PDF
//! viewers draw it identically. The appearance is regenerated from the annotation
//! dictionary, so colour, opacity, move and resize edits stay consistent.

use super::annot_appearance::attach_appearance;
use crate::editor::document_editor::PdfEditor;
use crate::error::{PdfError, Result};
use crate::parser::objects::{PdfDict, PdfObject};

/// Kinds of annotation [`add_markup`] can create.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkKind {
    Highlight,
    Underline,
    StrikeOut,
    Square,
    Circle,
    Ink,
    Note,
}

impl MarkKind {
    /// Parse the UI name (`highlight`, `underline`, `strikeout`, `square`, `circle`, `ink`, `note`).
    pub fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "highlight" => Self::Highlight,
            "underline" => Self::Underline,
            "strikeout" => Self::StrikeOut,
            "square" => Self::Square,
            "circle" => Self::Circle,
            "ink" => Self::Ink,
            "note" => Self::Note,
            other => {
                return Err(PdfError::invalid_structure(format!(
                    "unknown annotation kind '{other}'"
                )))
            }
        })
    }

    fn subtype(self) -> &'static str {
        match self {
            Self::Highlight => "Highlight",
            Self::Underline => "Underline",
            Self::StrikeOut => "StrikeOut",
            Self::Square => "Square",
            Self::Circle => "Circle",
            Self::Ink => "Ink",
            Self::Note => "Text",
        }
    }
}

/// Parameters of a new annotation. `coords` meaning depends on `kind`: quad points
/// (8 per quad) for text markup, `[x1,y1,x2,y2]` for shapes, `x,y` pairs for ink and
/// `[x,y]` (top-left of the icon) for notes.
#[derive(Debug, Clone)]
pub struct MarkSpec {
    pub kind: MarkKind,
    pub coords: Vec<f64>,
    pub color: [f64; 3],
    pub opacity: f64,
    pub width: f64,
    pub contents: String,
}

/// One annotation as shown in the UI list.
#[derive(Debug, Clone)]
pub struct AnnotInfo {
    pub id: u32,
    pub subtype: String,
    pub rect: [f64; 4],
    pub color: [f64; 3],
    pub opacity: f64,
    pub contents: String,
    pub width: f64,
}

/// Edits applied by [`update_markup`]; `None` leaves a property unchanged.
#[derive(Debug, Clone, Default)]
pub struct MarkPatch {
    pub color: Option<[f64; 3]>,
    pub opacity: Option<f64>,
    pub contents: Option<String>,
    pub translate: Option<[f64; 2]>,
    pub rect: Option<[f64; 4]>,
}

const NOTE_SIZE: f64 = 20.0;

pub(super) fn num(v: f64) -> PdfObject {
    PdfObject::Real(v)
}

pub(super) fn nums(v: &[f64]) -> PdfObject {
    PdfObject::Array(v.iter().map(|&x| num(x)).collect())
}

pub(super) fn read_f(o: &PdfObject) -> Option<f64> {
    match o {
        PdfObject::Real(f) => Some(*f),
        PdfObject::Integer(i) => Some(*i as f64),
        _ => None,
    }
}

pub(super) fn read_nums(d: &PdfDict, key: &str) -> Vec<f64> {
    match d.get(key) {
        Some(PdfObject::Array(a)) => a.iter().filter_map(read_f).collect(),
        _ => Vec::new(),
    }
}

fn clamp01(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        1.0
    }
}

/// Encode text as a PDF text string: ASCII as-is, otherwise UTF-16BE with a BOM.
fn encode_text(s: &str) -> Vec<u8> {
    if s.is_ascii() {
        return s.as_bytes().to_vec();
    }
    let mut out = vec![0xFE, 0xFF];
    for u in s.encode_utf16() {
        out.extend_from_slice(&u.to_be_bytes());
    }
    out
}

/// Decode a PDF text string (UTF-16BE with BOM, UTF-8 or Latin-1).
fn decode_text(b: &[u8]) -> String {
    if b.len() >= 2 && b[0] == 0xFE && b[1] == 0xFF {
        let units: Vec<u16> = b[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    match std::str::from_utf8(b) {
        Ok(s) => s.to_owned(),
        Err(_) => b.iter().map(|&c| c as char).collect(),
    }
}

fn bbox(points: &[f64]) -> [f64; 4] {
    let mut r = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in points.chunks_exact(2) {
        r[0] = r[0].min(p[0]);
        r[1] = r[1].min(p[1]);
        r[2] = r[2].max(p[0]);
        r[3] = r[3].max(p[1]);
    }
    r
}

fn norm_rect(r: [f64; 4]) -> [f64; 4] {
    [
        r[0].min(r[2]),
        r[1].min(r[3]),
        r[0].max(r[2]),
        r[1].max(r[3]),
    ]
}

fn validate(spec: &MarkSpec) -> Result<()> {
    let n = spec.coords.len();
    let ok = match spec.kind {
        MarkKind::Highlight | MarkKind::Underline | MarkKind::StrikeOut => {
            n >= 8 && n.is_multiple_of(8)
        }
        MarkKind::Square | MarkKind::Circle => n == 4,
        MarkKind::Ink => n >= 4 && n.is_multiple_of(2),
        MarkKind::Note => n == 2,
    };
    if !ok || spec.coords.iter().any(|v| !v.is_finite()) {
        return Err(PdfError::invalid_structure(format!(
            "invalid coordinates for {} annotation ({} values)",
            spec.kind.subtype(),
            n
        )));
    }
    Ok(())
}

pub(super) fn build_dict(spec: &MarkSpec, page_id: u32) -> PdfDict {
    let width = if spec.width > 0.0 { spec.width } else { 1.0 };
    let rect = match spec.kind {
        MarkKind::Highlight | MarkKind::Underline | MarkKind::StrikeOut => bbox(
            &spec
                .coords
                .chunks_exact(2)
                .flat_map(|p| [p[0], p[1]])
                .collect::<Vec<_>>(),
        ),
        MarkKind::Square | MarkKind::Circle => norm_rect([
            spec.coords[0],
            spec.coords[1],
            spec.coords[2],
            spec.coords[3],
        ]),
        MarkKind::Ink => {
            let b = bbox(&spec.coords);
            let pad = width / 2.0 + 1.0;
            [b[0] - pad, b[1] - pad, b[2] + pad, b[3] + pad]
        }
        MarkKind::Note => [
            spec.coords[0],
            spec.coords[1] - NOTE_SIZE,
            spec.coords[0] + NOTE_SIZE,
            spec.coords[1],
        ],
    };
    let mut d = PdfDict::new();
    d.insert("Type".to_owned(), PdfObject::Name("Annot".to_owned()));
    d.insert(
        "Subtype".to_owned(),
        PdfObject::Name(spec.kind.subtype().to_owned()),
    );
    d.insert("Rect".to_owned(), nums(&rect));
    d.insert("F".to_owned(), PdfObject::Integer(4));
    d.insert("C".to_owned(), nums(&spec.color));
    d.insert("CA".to_owned(), num(clamp01(spec.opacity)));
    d.insert("P".to_owned(), PdfObject::Reference(page_id, 0));
    if !spec.contents.is_empty() || spec.kind == MarkKind::Note {
        d.insert(
            "Contents".to_owned(),
            PdfObject::String(encode_text(&spec.contents)),
        );
    }
    match spec.kind {
        MarkKind::Highlight | MarkKind::Underline | MarkKind::StrikeOut => {
            d.insert("QuadPoints".to_owned(), nums(&spec.coords));
        }
        MarkKind::Ink => {
            d.insert(
                "InkList".to_owned(),
                PdfObject::Array(vec![nums(&spec.coords)]),
            );
        }
        MarkKind::Note => {
            d.insert("Name".to_owned(), PdfObject::Name("Comment".to_owned()));
            d.insert("Open".to_owned(), PdfObject::Boolean(false));
        }
        MarkKind::Square | MarkKind::Circle => {}
    }
    if matches!(
        spec.kind,
        MarkKind::Ink | MarkKind::Square | MarkKind::Circle
    ) {
        let mut bs = PdfDict::new();
        bs.insert("W".to_owned(), num(width));
        d.insert("BS".to_owned(), PdfObject::Dictionary(bs));
    }
    d
}

fn annots_of(editor: &PdfEditor, page_dict: &PdfDict) -> Vec<PdfObject> {
    match page_dict.get("Annots") {
        Some(PdfObject::Array(a)) => a.clone(),
        Some(PdfObject::Reference(id, _)) => match editor.get_object(*id) {
            Ok(PdfObject::Array(a)) => a,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// Add an annotation to `page_index` as one undo step. Requires a Pro licence.
/// Returns the annotation object number.
pub fn add_markup(editor: &mut PdfEditor, page_index: usize, spec: &MarkSpec) -> Result<u32> {
    #[cfg(feature = "crypto")]
    crate::license::require(crate::license::Tier::Pro, "add_markup")?;
    validate(spec)?;
    let (page_id, mut page_dict) = editor.get_page_dict(page_index)?;
    let mut d = build_dict(spec, page_id);
    editor.checkpoint();
    let id = match attach_appearance(editor, &mut d) {
        Ok(()) => editor.add_object(PdfObject::Dictionary(d)),
        Err(e) => {
            editor.discard_checkpoint();
            return Err(e);
        }
    };
    let mut annots = annots_of(editor, &page_dict);
    annots.push(PdfObject::Reference(id, 0));
    page_dict.insert("Annots".to_owned(), PdfObject::Array(annots));
    editor.replace_object(page_id, PdfObject::Dictionary(page_dict));
    Ok(id)
}

/// List the user-visible annotations of a page (links, popups and widgets are skipped),
/// reflecting pending edits.
pub fn list_markup(editor: &PdfEditor, page_index: usize) -> Result<Vec<AnnotInfo>> {
    let (_, page_dict) = editor.get_page_dict(page_index)?;
    let mut out = Vec::new();
    for entry in annots_of(editor, &page_dict) {
        let PdfObject::Reference(id, _) = entry else {
            continue;
        };
        let Ok(PdfObject::Dictionary(d)) = editor.get_object(id) else {
            continue;
        };
        let subtype = match d.get("Subtype") {
            Some(PdfObject::Name(n)) => n.clone(),
            _ => continue,
        };
        if matches!(subtype.as_str(), "Link" | "Popup" | "Widget" | "Redact") {
            continue;
        }
        let rect = read_nums(&d, "Rect");
        if rect.len() < 4 {
            continue;
        }
        let c = read_nums(&d, "C");
        let width = match d.get("BS") {
            Some(PdfObject::Dictionary(bs)) => bs.get("W").and_then(read_f).unwrap_or(1.0),
            _ => 1.0,
        };
        out.push(AnnotInfo {
            id,
            subtype,
            rect: [rect[0], rect[1], rect[2], rect[3]],
            color: if c.len() >= 3 {
                [c[0], c[1], c[2]]
            } else {
                [1.0, 1.0, 0.0]
            },
            opacity: d.get("CA").and_then(read_f).unwrap_or(1.0),
            contents: match d.get("Contents") {
                Some(PdfObject::String(b)) => decode_text(b),
                _ => String::new(),
            },
            width,
        });
    }
    Ok(out)
}

fn shift(d: &mut PdfDict, key: &str, dx: f64, dy: f64) {
    if let Some(PdfObject::Array(a)) = d.get(key) {
        let moved: Vec<PdfObject> = a
            .iter()
            .enumerate()
            .map(|(i, o)| match read_f(o) {
                Some(v) => num(v + if i % 2 == 0 { dx } else { dy }),
                None => o.clone(),
            })
            .collect();
        d.insert(key.to_owned(), PdfObject::Array(moved));
    }
}

/// Apply `patch` to annotation `id` as one undo step and regenerate its appearance.
pub fn update_markup(editor: &mut PdfEditor, id: u32, patch: &MarkPatch) -> Result<()> {
    #[cfg(feature = "crypto")]
    crate::license::require(crate::license::Tier::Pro, "update_markup")?;
    let PdfObject::Dictionary(mut d) = editor.get_object(id)? else {
        return Err(PdfError::invalid_structure(format!(
            "annotation {id} is not a dictionary"
        )));
    };
    if let Some(c) = patch.color {
        d.insert("C".to_owned(), nums(&c));
    }
    if let Some(o) = patch.opacity {
        d.insert("CA".to_owned(), num(clamp01(o)));
    }
    if let Some(text) = &patch.contents {
        d.insert("Contents".to_owned(), PdfObject::String(encode_text(text)));
    }
    if let Some([dx, dy]) = patch.translate {
        for key in ["Rect", "QuadPoints"] {
            shift(&mut d, key, dx, dy);
        }
        if let Some(PdfObject::Array(strokes)) = d.get("InkList").cloned() {
            let moved: Vec<PdfObject> = strokes
                .iter()
                .map(|s| {
                    let mut tmp = PdfDict::new();
                    tmp.insert("k".to_owned(), s.clone());
                    shift(&mut tmp, "k", dx, dy);
                    tmp.get("k").cloned().unwrap_or(PdfObject::Null)
                })
                .collect();
            d.insert("InkList".to_owned(), PdfObject::Array(moved));
        }
    }
    if let Some(r) = patch.rect {
        let is_shape =
            matches!(d.get("Subtype"), Some(PdfObject::Name(n)) if n == "Square" || n == "Circle");
        if !is_shape {
            return Err(PdfError::invalid_structure(
                "only square and circle annotations can be resized",
            ));
        }
        d.insert("Rect".to_owned(), nums(&norm_rect(r)));
    }
    editor.checkpoint();
    if let Err(e) = attach_appearance(editor, &mut d) {
        editor.discard_checkpoint();
        return Err(e);
    }
    editor.replace_object(id, PdfObject::Dictionary(d));
    Ok(())
}

/// Remove annotation `annot_id` from `page_index` as one undo step.
pub fn remove_markup(editor: &mut PdfEditor, page_index: usize, annot_id: u32) -> Result<()> {
    editor.checkpoint();
    super::annotation::delete_annotation(editor, page_index, annot_id).inspect_err(|_| {
        editor.discard_checkpoint();
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(kind: MarkKind, coords: Vec<f64>) -> MarkSpec {
        MarkSpec {
            kind,
            coords,
            color: [1.0, 0.0, 0.0],
            opacity: 0.5,
            width: 2.0,
            contents: String::new(),
        }
    }

    #[test]
    fn parse_kind_happy_and_error() {
        assert_eq!(MarkKind::parse("ink").unwrap(), MarkKind::Ink);
        assert!(MarkKind::parse("laser").is_err());
    }

    #[test]
    fn validate_rejects_bad_coordinate_counts() {
        assert!(validate(&spec(MarkKind::Highlight, vec![0.0; 8])).is_ok());
        assert!(validate(&spec(MarkKind::Highlight, vec![0.0; 7])).is_err());
        assert!(validate(&spec(MarkKind::Square, vec![0.0; 3])).is_err());
        assert!(validate(&spec(MarkKind::Note, vec![f64::NAN, 0.0])).is_err());
    }

    #[test]
    fn text_round_trips_through_utf16() {
        let s = "Ghi chú: đường Việt";
        assert_eq!(decode_text(&encode_text(s)), s);
        assert_eq!(encode_text("abc"), b"abc".to_vec());
    }

    #[test]
    fn shift_moves_alternating_axes() {
        let mut d = PdfDict::new();
        d.insert("Rect".to_owned(), nums(&[1.0, 2.0, 3.0, 4.0]));
        shift(&mut d, "Rect", 10.0, 100.0);
        assert_eq!(read_nums(&d, "Rect"), vec![11.0, 102.0, 13.0, 104.0]);
    }
}
