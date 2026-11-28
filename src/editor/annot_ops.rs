//! Markup annotations for the editor UI: add, list, update and delete with undo.
//!
//! Unlike [`super::annotation`] (a general builder), every annotation made here carries
//! `/CA` (opacity), a UTF-16 `/Contents` when needed and a self-contained appearance
//! stream (`/AP /N`, BBox = Rect, page coordinates) so the page renderer and other PDF
//! viewers draw it identically. The appearance is regenerated from the annotation
//! dictionary, so colour, opacity, move and resize edits stay consistent.

use crate::editor::document_editor::PdfEditor;
use crate::error::{PdfError, Result};
use crate::parser::objects::{PdfDict, PdfObject};
use crate::writer::streams::make_flate_stream;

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

fn num(v: f64) -> PdfObject {
    PdfObject::Real(v)
}

fn nums(v: &[f64]) -> PdfObject {
    PdfObject::Array(v.iter().map(|&x| num(x)).collect())
}

fn read_f(o: &PdfObject) -> Option<f64> {
    match o {
        PdfObject::Real(f) => Some(*f),
        PdfObject::Integer(i) => Some(*i as f64),
        _ => None,
    }
}

fn read_nums(d: &PdfDict, key: &str) -> Vec<f64> {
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

fn build_dict(spec: &MarkSpec, page_id: u32) -> PdfDict {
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

fn f(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Appearance content (page coordinates) for the annotation dictionary, or `None`
/// for subtypes this module does not draw.
fn appearance(d: &PdfDict) -> Option<(Vec<u8>, bool)> {
    let subtype = match d.get("Subtype") {
        Some(PdfObject::Name(n)) => n.as_str(),
        _ => return None,
    };
    let c = read_nums(d, "C");
    let c = if c.len() >= 3 {
        [c[0], c[1], c[2]]
    } else {
        [1.0, 1.0, 0.0]
    };
    let rect = read_nums(d, "Rect");
    if rect.len() < 4 {
        return None;
    }
    let width = match d.get("BS") {
        Some(PdfObject::Dictionary(bs)) => bs.get("W").and_then(read_f).unwrap_or(1.0),
        _ => 1.0,
    };
    let quads = read_nums(d, "QuadPoints");
    let mut s = String::from("/GS gs\n");
    let mut multiply = false;
    match subtype {
        "Highlight" => {
            multiply = true;
            s += &format!("{} {} {} rg\n", f(c[0]), f(c[1]), f(c[2]));
            for q in quads.chunks_exact(8) {
                s += &format!(
                    "{} {} m {} {} l {} {} l {} {} l h f\n",
                    f(q[0]),
                    f(q[1]),
                    f(q[2]),
                    f(q[3]),
                    f(q[6]),
                    f(q[7]),
                    f(q[4]),
                    f(q[5])
                );
            }
        }
        "Underline" | "StrikeOut" => {
            s += &format!("{} {} {} RG\n", f(c[0]), f(c[1]), f(c[2]));
            for q in quads.chunks_exact(8) {
                let h = ((q[1] - q[5]).abs()).max(1.0);
                s += &format!("{} w\n", f((h / 14.0).clamp(0.6, 2.5)));
                let (x1, y1, x2, y2) = if subtype == "Underline" {
                    (q[4], q[5], q[6], q[7])
                } else {
                    (
                        (q[0] + q[4]) / 2.0,
                        (q[1] + q[5]) / 2.0,
                        (q[2] + q[6]) / 2.0,
                        (q[3] + q[7]) / 2.0,
                    )
                };
                s += &format!("{} {} m {} {} l S\n", f(x1), f(y1), f(x2), f(y2));
            }
        }
        "Square" | "Circle" => {
            s += &format!("{} {} {} RG\n{} w\n", f(c[0]), f(c[1]), f(c[2]), f(width));
            let h = width / 2.0;
            let (x1, y1, x2, y2) = (rect[0] + h, rect[1] + h, rect[2] - h, rect[3] - h);
            if subtype == "Square" {
                s += &format!("{} {} {} {} re S\n", f(x1), f(y1), f(x2 - x1), f(y2 - y1));
            } else {
                let (cx, cy, rx, ry) = (
                    (x1 + x2) / 2.0,
                    (y1 + y2) / 2.0,
                    (x2 - x1) / 2.0,
                    (y2 - y1) / 2.0,
                );
                let k = 0.552_284_75;
                s += &format!(
                    "{} {} m {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c h S\n",
                    f(cx + rx), f(cy),
                    f(cx + rx), f(cy + k * ry), f(cx + k * rx), f(cy + ry), f(cx), f(cy + ry),
                    f(cx - k * rx), f(cy + ry), f(cx - rx), f(cy + k * ry), f(cx - rx), f(cy),
                    f(cx - rx), f(cy - k * ry), f(cx - k * rx), f(cy - ry), f(cx), f(cy - ry),
                    f(cx + k * rx), f(cy - ry), f(cx + rx), f(cy - k * ry), f(cx + rx), f(cy)
                );
            }
        }
        "Ink" => {
            s += &format!(
                "{} {} {} RG\n{} w\n1 J 1 j\n",
                f(c[0]),
                f(c[1]),
                f(c[2]),
                f(width)
            );
            if let Some(PdfObject::Array(strokes)) = d.get("InkList") {
                for st in strokes {
                    if let PdfObject::Array(pts) = st {
                        let v: Vec<f64> = pts.iter().filter_map(read_f).collect();
                        for (i, p) in v.chunks_exact(2).enumerate() {
                            s += &format!(
                                "{} {} {}\n",
                                f(p[0]),
                                f(p[1]),
                                if i == 0 { "m" } else { "l" }
                            );
                        }
                        s += "S\n";
                    }
                }
            }
        }
        "Text" => {
            let (x, y, w, h) = (rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1]);
            s += &format!(
                "{} {} {} rg\n0.2 0.2 0.2 RG\n1 w\n{} {} {} {} re B\n",
                f(c[0]),
                f(c[1]),
                f(c[2]),
                f(x + 1.0),
                f(y + h * 0.3),
                f(w - 2.0),
                f(h * 0.65)
            );
            s += &format!(
                "{} {} m {} {} l {} {} l h B\n",
                f(x + w * 0.2),
                f(y + h * 0.3),
                f(x + w * 0.2),
                f(y + 1.0),
                f(x + w * 0.45),
                f(y + h * 0.3)
            );
            s += &format!(
                "0.2 0.2 0.2 RG\n{} {} m {} {} l S\n{} {} m {} {} l S\n",
                f(x + w * 0.2),
                f(y + h * 0.75),
                f(x + w * 0.8),
                f(y + h * 0.75),
                f(x + w * 0.2),
                f(y + h * 0.55),
                f(x + w * 0.65),
                f(y + h * 0.55)
            );
        }
        _ => return None,
    }
    Some((s.into_bytes(), multiply))
}

fn attach_appearance(editor: &mut PdfEditor, d: &mut PdfDict) -> Result<()> {
    let Some((content, multiply)) = appearance(d) else {
        return Ok(());
    };
    let rect = read_nums(d, "Rect");
    let ca = d.get("CA").and_then(read_f).unwrap_or(1.0);
    let mut gs = PdfDict::new();
    gs.insert("Type".to_owned(), PdfObject::Name("ExtGState".to_owned()));
    gs.insert("CA".to_owned(), num(ca));
    gs.insert("ca".to_owned(), num(ca));
    if multiply {
        gs.insert("BM".to_owned(), PdfObject::Name("Multiply".to_owned()));
    }
    let mut gs_map = PdfDict::new();
    gs_map.insert("GS".to_owned(), PdfObject::Dictionary(gs));
    let mut res = PdfDict::new();
    res.insert("ExtGState".to_owned(), PdfObject::Dictionary(gs_map));
    let mut extra = PdfDict::new();
    extra.insert("Type".to_owned(), PdfObject::Name("XObject".to_owned()));
    extra.insert("Subtype".to_owned(), PdfObject::Name("Form".to_owned()));
    extra.insert("BBox".to_owned(), nums(&rect[..4]));
    extra.insert("Resources".to_owned(), PdfObject::Dictionary(res));
    let stream = make_flate_stream(&content, extra)?;
    let ap_id = editor.add_object(PdfObject::Stream(Box::new(stream)));
    let mut ap = PdfDict::new();
    ap.insert("N".to_owned(), PdfObject::Reference(ap_id, 0));
    d.insert("AP".to_owned(), PdfObject::Dictionary(ap));
    Ok(())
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
    fn highlight_dict_has_rect_opacity_and_multiply_appearance() {
        let q = vec![10.0, 20.0, 50.0, 20.0, 10.0, 10.0, 50.0, 10.0];
        let d = build_dict(&spec(MarkKind::Highlight, q), 3);
        assert_eq!(read_nums(&d, "Rect"), vec![10.0, 10.0, 50.0, 20.0]);
        assert_eq!(d.get("CA").and_then(read_f), Some(0.5));
        let (content, multiply) = appearance(&d).unwrap();
        assert!(multiply);
        assert!(String::from_utf8(content).unwrap().contains(" f\n"));
    }

    #[test]
    fn ellipse_and_ink_appearance_stroke_with_colour() {
        let d = build_dict(&spec(MarkKind::Circle, vec![0.0, 0.0, 40.0, 20.0]), 3);
        let (c, _) = appearance(&d).unwrap();
        let s = String::from_utf8(c).unwrap();
        assert!(s.contains("1 0 0 RG") && s.contains("c h S"));
        let d = build_dict(&spec(MarkKind::Ink, vec![0.0, 0.0, 5.0, 5.0, 9.0, 1.0]), 3);
        let (c, _) = appearance(&d).unwrap();
        assert!(String::from_utf8(c).unwrap().contains("5 5 l"));
    }

    #[test]
    fn unknown_subtype_has_no_appearance() {
        let mut d = PdfDict::new();
        d.insert("Subtype".to_owned(), PdfObject::Name("Sound".to_owned()));
        d.insert("Rect".to_owned(), nums(&[0.0, 0.0, 1.0, 1.0]));
        assert!(appearance(&d).is_none());
        assert!(appearance(&PdfDict::new()).is_none());
    }

    #[test]
    fn shift_moves_alternating_axes() {
        let mut d = PdfDict::new();
        d.insert("Rect".to_owned(), nums(&[1.0, 2.0, 3.0, 4.0]));
        shift(&mut d, "Rect", 10.0, 100.0);
        assert_eq!(read_nums(&d, "Rect"), vec![11.0, 102.0, 13.0, 104.0]);
    }
}
