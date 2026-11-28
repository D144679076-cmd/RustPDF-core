//! Visible-signature appearance: a small bordered box saying "Digitally signed" with the
//! reason and location, attached as the widget's `/AP /N` form XObject.
//!
//! The appearance is part of the signed bytes (it is written before `/ByteRange` is computed),
//! so changing it later invalidates the signature like any other edit.

use crate::parser::objects::{PdfDict, PdfObject, PdfStream};

/// Smallest rectangle side (points) that gets an appearance; smaller or empty rectangles
/// stay invisible.
const MIN_SIDE: f64 = 4.0;

/// Escape `s` as a PDF literal string body in WinAnsi: parentheses and backslash are escaped,
/// characters outside Latin-1 printable ASCII become `?`.
pub(crate) fn pdf_text_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '(' | ')' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            ' '..='~' => out.push(c),
            _ => out.push('?'),
        }
    }
    out
}

/// Build the appearance stream for a signature rectangle `rect` (`[x1, y1, x2, y2]`), or `None`
/// for an invisible (empty or tiny) rectangle.
pub(crate) fn signature_appearance(
    rect: [f64; 4],
    reason: Option<&str>,
    location: Option<&str>,
) -> Option<PdfStream> {
    let w = (rect[2] - rect[0]).abs();
    let h = (rect[3] - rect[1]).abs();
    if w < MIN_SIDE || h < MIN_SIDE {
        return None;
    }
    let size = (h / 4.0).clamp(6.0, 10.0);
    let mut lines = vec!["Digitally signed".to_owned()];
    if let Some(r) = reason.filter(|r| !r.is_empty()) {
        lines.push(format!("Reason: {r}"));
    }
    if let Some(l) = location.filter(|l| !l.is_empty()) {
        lines.push(format!("Location: {l}"));
    }
    let mut c = String::new();
    c.push_str(&format!(
        "q 0.94 0.96 1 rg 0 0 {w:.2} {h:.2} re f 0.18 0.31 0.84 RG 1 w 0.5 0.5 {:.2} {:.2} re S Q\n",
        w - 1.0,
        h - 1.0
    ));
    c.push_str(&format!(
        "BT /F1 {size:.1} Tf 0.1 0.1 0.1 rg {size:.1} TL 4 {:.2} Td\n",
        h - size - 3.0
    ));
    for (i, line) in lines.iter().enumerate() {
        if (i as f64 + 1.0) * size + 3.0 > h {
            break;
        }
        if i > 0 {
            c.push_str("T* ");
        }
        c.push_str(&format!("({}) Tj\n", pdf_text_escape(line)));
    }
    c.push_str("ET\n");

    let mut font = PdfDict::new();
    font.insert("Type".to_owned(), PdfObject::Name("Font".to_owned()));
    font.insert("Subtype".to_owned(), PdfObject::Name("Type1".to_owned()));
    font.insert(
        "BaseFont".to_owned(),
        PdfObject::Name("Helvetica".to_owned()),
    );
    font.insert(
        "Encoding".to_owned(),
        PdfObject::Name("WinAnsiEncoding".to_owned()),
    );
    let mut fonts = PdfDict::new();
    fonts.insert("F1".to_owned(), PdfObject::Dictionary(font));
    let mut resources = PdfDict::new();
    resources.insert("Font".to_owned(), PdfObject::Dictionary(fonts));

    let mut dict = PdfDict::new();
    dict.insert("Type".to_owned(), PdfObject::Name("XObject".to_owned()));
    dict.insert("Subtype".to_owned(), PdfObject::Name("Form".to_owned()));
    dict.insert(
        "BBox".to_owned(),
        PdfObject::Array(vec![
            PdfObject::Real(0.0),
            PdfObject::Real(0.0),
            PdfObject::Real(w),
            PdfObject::Real(h),
        ]),
    );
    dict.insert("Resources".to_owned(), PdfObject::Dictionary(resources));
    dict.insert("Length".to_owned(), PdfObject::Integer(c.len() as i64));
    Some(PdfStream {
        dict,
        raw_data: c.into_bytes(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_parens_backslash_and_non_ascii() {
        assert_eq!(pdf_text_escape(r"a(b)\c"), r"a\(b\)\\c");
        assert_eq!(pdf_text_escape("Hà Nội"), "H? N?i");
    }

    #[test]
    fn invisible_rectangles_get_no_appearance() {
        assert!(signature_appearance([0.0, 0.0, 0.0, 0.0], None, None).is_none());
        assert!(signature_appearance([10.0, 10.0, 12.0, 80.0], None, None).is_none());
    }

    #[test]
    fn visible_rectangle_draws_reason_and_location() {
        let s = signature_appearance(
            [50.0, 50.0, 250.0, 110.0],
            Some("Approved (final)"),
            Some("Hanoi"),
        )
        .unwrap();
        let body = String::from_utf8(s.raw_data.clone()).unwrap();
        assert!(body.contains("(Digitally signed) Tj"));
        assert!(body.contains(r"(Reason: Approved \(final\)) Tj"));
        assert!(body.contains("(Location: Hanoi) Tj"));
        assert_eq!(
            s.dict.get("Length"),
            Some(&PdfObject::Integer(s.raw_data.len() as i64))
        );
    }

    #[test]
    fn lines_that_do_not_fit_are_dropped() {
        let s = signature_appearance([0.0, 0.0, 200.0, 14.0], Some("r"), Some("l")).unwrap();
        let body = String::from_utf8(s.raw_data).unwrap();
        assert!(body.contains("Digitally signed"));
        assert!(!body.contains("Reason"));
    }
}
