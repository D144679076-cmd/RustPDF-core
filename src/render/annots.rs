//! Draws annotation appearance streams (`/AP /N`) on top of the page content.
//!
//! The page renderer interprets one content stream, so the annotations are appended to it as
//! `q <matrix> cm /AnnotN Do Q` operations, with the appearance streams added to the page's
//! XObject resources. Links, popups, redaction marks and hidden annotations are skipped; form
//! widgets are only drawn for signature fields (text, check and choice fields are edited by the
//! host UI, which draws its own widgets).

use std::sync::Arc;

use crate::document::page::Page;
use crate::error::Result;
use crate::parser::objects::{PdfDict, PdfDocument, PdfObject};

fn nums(doc: &PdfDocument, o: Option<&PdfObject>) -> Vec<f64> {
    let Some(o) = o else { return Vec::new() };
    match doc.resolve(o) {
        Ok(PdfObject::Array(a)) => a
            .iter()
            .filter_map(|v| match doc.resolve(v) {
                Ok(PdfObject::Real(f)) => Some(f),
                Ok(PdfObject::Integer(i)) => Some(i as f64),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Matrix mapping an appearance's transformed BBox onto the annotation Rect (ISO 32000-1 12.5.5).
fn fit_matrix(bbox: &[f64], matrix: &[f64], rect: &[f64]) -> Option<[f64; 6]> {
    if bbox.len() < 4 || rect.len() < 4 {
        return None;
    }
    let m = if matrix.len() >= 6 {
        [
            matrix[0], matrix[1], matrix[2], matrix[3], matrix[4], matrix[5],
        ]
    } else {
        [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
    };
    let corners = [
        (bbox[0], bbox[1]),
        (bbox[2], bbox[1]),
        (bbox[0], bbox[3]),
        (bbox[2], bbox[3]),
    ];
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for (x, y) in corners {
        let tx = m[0] * x + m[2] * y + m[4];
        let ty = m[1] * x + m[3] * y + m[5];
        x0 = x0.min(tx);
        y0 = y0.min(ty);
        x1 = x1.max(tx);
        y1 = y1.max(ty);
    }
    let (rx0, ry0) = (rect[0].min(rect[2]), rect[1].min(rect[3]));
    let (rx1, ry1) = (rect[0].max(rect[2]), rect[1].max(rect[3]));
    let sx = if x1 - x0 > 1e-9 {
        (rx1 - rx0) / (x1 - x0)
    } else {
        1.0
    };
    let sy = if y1 - y0 > 1e-9 {
        (ry1 - ry0) / (y1 - y0)
    } else {
        1.0
    };
    Some([sx, 0.0, 0.0, sy, rx0 - x0 * sx, ry0 - y0 * sy])
}

/// Content and resources to render for `page`: the page content with annotation appearances
/// appended (unchanged when there are none).
pub(crate) fn page_content(doc: &PdfDocument, page: &Page) -> Result<(Vec<u8>, Arc<PdfDict>)> {
    let content = page.decode_contents(doc)?;
    let resources = page.resources.raw.clone();
    let annots = match page.dict.get("Annots").map(|a| doc.resolve(a)) {
        Some(Ok(PdfObject::Array(a))) => a,
        _ => return Ok((content, Arc::new(resources))),
    };
    let mut ops = String::new();
    let mut found = PdfDict::new();
    for (i, entry) in annots.iter().enumerate() {
        let Ok(PdfObject::Dictionary(d)) = doc.resolve(entry) else {
            continue;
        };
        let subtype = match d.get("Subtype") {
            Some(PdfObject::Name(n)) => n.as_str(),
            _ => continue,
        };
        let flags = d.get("F").and_then(|f| f.as_integer()).unwrap_or(0);
        if flags & (2 | 32) != 0 || matches!(subtype, "Popup" | "Link" | "Redact") {
            continue;
        }
        if subtype == "Widget" && !matches!(d.get("FT"), Some(PdfObject::Name(n)) if n == "Sig") {
            continue;
        }
        let Some(PdfObject::Dictionary(ap)) = d.get("AP").and_then(|a| doc.resolve(a).ok()) else {
            continue;
        };
        let Some(n) = ap.get("N") else { continue };
        // N is a stream reference, or a dictionary of states selected by /AS.
        let stream_ref = match doc.resolve(n) {
            Ok(PdfObject::Stream(_)) => n.clone(),
            Ok(PdfObject::Dictionary(states)) => {
                let Some(PdfObject::Name(state)) = d.get("AS") else {
                    continue;
                };
                match states.get(state) {
                    Some(r) => r.clone(),
                    None => continue,
                }
            }
            _ => continue,
        };
        let Ok(PdfObject::Stream(st)) = doc.resolve(&stream_ref) else {
            continue;
        };
        let Some(m) = fit_matrix(
            &nums(doc, st.dict.get("BBox")),
            &nums(doc, st.dict.get("Matrix")),
            &nums(doc, d.get("Rect")),
        ) else {
            continue;
        };
        let name = format!("RectoAnnot{i}");
        ops += &format!(
            "q {} {} {} {} {} {} cm /{name} Do Q\n",
            m[0], m[1], m[2], m[3], m[4], m[5]
        );
        found.insert(name, stream_ref);
    }
    if found.is_empty() {
        return Ok((content, Arc::new(resources)));
    }
    let mut resources = resources;
    let mut xobjects = match resources.get("XObject").map(|x| doc.resolve(x)) {
        Some(Ok(PdfObject::Dictionary(x))) => x,
        _ => PdfDict::new(),
    };
    xobjects.extend(found);
    resources.insert("XObject".to_owned(), PdfObject::Dictionary(xobjects));
    let mut out = b"q\n".to_vec();
    out.extend_from_slice(&content);
    out.extend_from_slice(b"\nQ\n");
    out.extend_from_slice(ops.as_bytes());
    Ok((out, Arc::new(resources)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_identity_when_bbox_equals_rect() {
        let m = fit_matrix(&[10.0, 20.0, 50.0, 60.0], &[], &[10.0, 20.0, 50.0, 60.0]).unwrap();
        assert_eq!(m, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    }

    #[test]
    fn fit_scales_and_translates_local_bbox() {
        let m = fit_matrix(&[0.0, 0.0, 10.0, 10.0], &[], &[100.0, 200.0, 120.0, 230.0]).unwrap();
        assert_eq!(m, [2.0, 0.0, 0.0, 3.0, 100.0, 200.0]);
    }

    #[test]
    fn fit_rejects_short_arrays() {
        assert!(fit_matrix(&[0.0, 0.0], &[], &[0.0; 4]).is_none());
        assert!(fit_matrix(&[0.0; 4], &[], &[0.0; 3]).is_none());
    }
}
