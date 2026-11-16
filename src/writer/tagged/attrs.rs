//! Structure element attribute dictionaries (ISO 32000-1 §14.7.5).
//!
//! Small builders for the common standard attribute classes callers need
//! when producing tagged documents. Each returns a `PdfDict` ready to pass
//! to [`crate::writer::tagged::tree::TagTree::elem_mut`] via `attributes`.

use crate::parser::objects::{PdfDict, PdfObject};

/// Build a `Layout` attribute dictionary (§14.7.5.5).
///
/// `placement` — optional `/Placement` value (`Block`, `Inline`, `Before`,
/// `After`, `Start`, `End`).
/// `bbox` — optional `/BBox` in default user-space units.
pub fn layout_attrs(placement: Option<&str>, bbox: Option<[f64; 4]>) -> PdfDict {
    let mut d = PdfDict::new();
    d.insert("O".to_owned(), PdfObject::Name("Layout".to_owned()));
    if let Some(p) = placement {
        d.insert("Placement".to_owned(), PdfObject::Name(p.to_owned()));
    }
    if let Some(b) = bbox {
        d.insert(
            "BBox".to_owned(),
            PdfObject::Array(b.iter().map(|v| PdfObject::Real(*v)).collect()),
        );
    }
    d
}

/// Build a `Table` attribute dictionary (§14.7.5.6).
///
/// `headers` — `/Headers`: array of `/ID`-named header cells covering this one.
/// `scope` — optional `/Scope` for `TH` cells (`Row`, `Column`, `Both`).
pub fn table_attrs(headers: &[&str], scope: Option<&str>) -> PdfDict {
    let mut d = PdfDict::new();
    d.insert("O".to_owned(), PdfObject::Name("Table".to_owned()));
    if !headers.is_empty() {
        d.insert(
            "Headers".to_owned(),
            PdfObject::Array(
                headers
                    .iter()
                    .map(|h| PdfObject::String(h.as_bytes().to_vec()))
                    .collect(),
            ),
        );
    }
    if let Some(s) = scope {
        d.insert("Scope".to_owned(), PdfObject::Name(s.to_owned()));
    }
    d
}

/// Build a `List` attribute dictionary (§14.7.5.4).
///
/// `list_number` — `/ListNumber`: the item's ordinal in its parent list.
/// `symbol` — `/Symbol`: the bullet text rendered for this item.
pub fn list_attrs(list_number: i64, symbol: Option<&str>) -> PdfDict {
    let mut d = PdfDict::new();
    d.insert("O".to_owned(), PdfObject::Name("List".to_owned()));
    d.insert("ListNumber".to_owned(), PdfObject::Integer(list_number));
    if let Some(s) = symbol {
        d.insert(
            "Symbol".to_owned(),
            PdfObject::String(s.as_bytes().to_vec()),
        );
    }
    d
}

// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_minimal() {
        let d = layout_attrs(None, None);
        assert_eq!(d.get("O"), Some(&PdfObject::Name("Layout".to_owned())));
        assert!(!d.contains_key("Placement"));
        assert!(!d.contains_key("BBox"));
    }

    #[test]
    fn layout_full() {
        let d = layout_attrs(Some("Block"), Some([0.0, 0.0, 100.0, 50.0]));
        assert_eq!(
            d.get("Placement"),
            Some(&PdfObject::Name("Block".to_owned()))
        );
        match d.get("BBox") {
            Some(PdfObject::Array(a)) => assert_eq!(a.len(), 4),
            other => panic!("expected BBox array, got {:?}", other),
        }
    }

    #[test]
    fn table_with_headers_and_scope() {
        let d = table_attrs(&["h1", "h2"], Some("Column"));
        match d.get("Headers") {
            Some(PdfObject::Array(a)) => assert_eq!(a.len(), 2),
            other => panic!("expected Headers array, got {:?}", other),
        }
        assert_eq!(d.get("Scope"), Some(&PdfObject::Name("Column".to_owned())));
    }

    #[test]
    fn table_minimal_has_no_headers_key() {
        let d = table_attrs(&[], None);
        assert!(!d.contains_key("Headers"));
        assert!(!d.contains_key("Scope"));
    }

    #[test]
    fn list_attrs_with_symbol() {
        let d = list_attrs(3, Some("•"));
        assert_eq!(d.get("ListNumber"), Some(&PdfObject::Integer(3)));
        assert!(d.contains_key("Symbol"));
    }
}
