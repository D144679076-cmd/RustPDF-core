//! Appearance streams of the markup annotations made by [`super::annot_ops`].

use super::annot_ops::{num, nums, read_f, read_nums};
use super::document_editor::PdfEditor;
use crate::error::Result;
use crate::parser::objects::{PdfDict, PdfObject};
use crate::writer::streams::make_flate_stream;

fn f(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Appearance content (page coordinates) for the annotation dictionary, or `None`
/// for subtypes this module does not draw.
pub(super) fn appearance(d: &PdfDict) -> Option<(Vec<u8>, bool)> {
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

pub(super) fn attach_appearance(editor: &mut PdfEditor, d: &mut PdfDict) -> Result<()> {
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

#[cfg(test)]
mod tests {
    use super::super::annot_ops::{build_dict, MarkKind, MarkSpec};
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
}
