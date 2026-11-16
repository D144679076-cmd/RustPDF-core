//! PDF/UA validation (ISO 14289-1:2014 "UA-1", ISO 14289-2:2023 "UA-2").
//!
//! Read-only structural validation of the tagging requirements a conforming
//! PDF/UA document must satisfy. Complements the write-side tagged builder
//! in [`crate::writer::tagged`]: output produced by the builder with all
//! required properties should validate clean.
//!
//! Rule numbers follow the commonly cited Matterhorn/ISO 14289 clause
//! numbering for tagging requirements (5.x document structure, 7.x text).

use crate::document::structure::{parse_struct_tree, StructNode};
use crate::document::xmp::parse_xmp_stream;
use crate::error::Result;
use crate::parser::objects::{PdfDict, PdfDocument, PdfObject};

/// A single PDF/UA rule violation found during validation.
#[derive(Debug, Clone)]
pub struct PdfUaViolation {
    /// ISO 14289 clause / Matterhorn-style rule number (e.g. "5.1" for
    /// the /Marked requirement).
    pub rule: String,
    /// Human-readable description of the violation.
    pub description: String,
    /// Object ID of the violating object, if applicable.
    pub obj_id: Option<u32>,
}

/// Standard structure types a `/RoleMap` target must resolve to
/// (ISO 32000-1 §14.7.3 Annex / PDF/UA §5.1 requirement that every custom
/// role maps to a standard one).
const STANDARD_ROLES: &[&str] = &[
    "Document",
    "Part",
    "Art",
    "Sect",
    "Div",
    "BlockQuote",
    "Caption",
    "TOC",
    "TOCI",
    "Index",
    "NonStruct",
    "Private",
    "P",
    "H",
    "H1",
    "H2",
    "H3",
    "H4",
    "H5",
    "H6",
    "L",
    "LI",
    "Lbl",
    "LBody",
    "Table",
    "TR",
    "TH",
    "TD",
    "THead",
    "TFoot",
    "TBody",
    "Figure",
    "Formula",
    "Form",
    "Ruby",
    "Warichu",
    "RB",
    "RT",
    "RP",
    "Span",
    "Quote",
    "Note",
    "Reference",
    "BibEntry",
    "Code",
    "Link",
    "Annot",
];

/// Validate a PDF against PDF/UA-1 (ISO 14289-1:2014).
///
/// Returns a list of violations; an empty list means all implemented
/// structural checks pass (full conformance additionally requires manual
/// review of alt-text quality, logical reading order, etc.).
pub fn validate_pdfua_1(doc: &PdfDocument) -> Result<Vec<PdfUaViolation>> {
    validate(doc, None)
}

/// Validate a PDF against PDF/UA-2 (ISO 14289-2, built on ISO 32000-2).
///
/// Identical structural checks to UA-1 plus the PDF 2.0 file-format
/// requirement.
pub fn validate_pdfua_2(doc: &PdfDocument) -> Result<Vec<PdfUaViolation>> {
    validate(doc, Some("2.0"))
}

fn validate(doc: &PdfDocument, require_version: Option<&str>) -> Result<Vec<PdfUaViolation>> {
    let mut v = Vec::new();
    let root = resolve_root(doc)?;
    if let Some(ver) = require_version {
        check_pdf_version(doc, ver, &mut v);
    }
    check_marked(doc, &root, &mut v);
    check_lang(&root, &mut v);
    check_display_doc_title(&root, &mut v);
    check_metadata_title(doc, &root, &mut v);
    check_struct_tree(doc, &root, &mut v)?;
    Ok(v)
}

/// Resolve a catalog value that may be direct or an indirect reference into
/// a dictionary (when the target is one).
fn resolve_dict(doc: &PdfDocument, obj: Option<&PdfObject>) -> Option<PdfDict> {
    let resolved = match obj {
        Some(PdfObject::Reference(id, _)) => doc.resolve(&PdfObject::Reference(*id, 0)).ok()?,
        Some(o) => o.clone(),
        None => return None,
    };
    match resolved {
        PdfObject::Dictionary(d) => Some(d),
        _ => None,
    }
}

fn resolve_root(doc: &PdfDocument) -> Result<PdfDict> {
    let root_ref = doc
        .trailer
        .get("Root")
        .ok_or_else(|| crate::error::PdfError::invalid_structure("no /Root in document trailer"))?;
    match doc.resolve(root_ref)? {
        PdfObject::Dictionary(d) => Ok(d.clone()),
        _ => Err(crate::error::PdfError::invalid_structure(
            "document /Root is not a dictionary",
        )),
    }
}

/// UA-2 requires PDF 2.0 (ISO 14289-2 §4.1).
fn check_pdf_version(doc: &PdfDocument, _expected: &str, v: &mut Vec<PdfUaViolation>) {
    let ver = doc.version();
    if !ver.is_pdf2_or_later() {
        v.push(PdfUaViolation {
            rule: "4.1".to_owned(),
            description: "PDF/UA-2 requires a PDF 2.0 file (ISO 32000-2)".to_owned(),
            obj_id: None,
        });
    }
}

/// §5.1: /MarkInfo /Marked must be true.
fn check_marked(doc: &PdfDocument, root: &PdfDict, v: &mut Vec<PdfUaViolation>) {
    let marked_true = resolve_dict(doc, root.get("MarkInfo"))
        .map(|d| matches!(d.get("Marked"), Some(PdfObject::Boolean(true))))
        .unwrap_or(false);
    if !marked_true {
        v.push(PdfUaViolation {
            rule: "5.1".to_owned(),
            description: "catalog /MarkInfo must declare /Marked true".to_owned(),
            obj_id: None,
        });
    }
}

/// §5.2: catalog /Lang must be a non-empty text string.
fn check_lang(root: &PdfDict, v: &mut Vec<PdfUaViolation>) {
    let ok = match root.get("Lang") {
        Some(PdfObject::String(bytes)) => !bytes.is_empty(),
        _ => false,
    };
    if !ok {
        v.push(PdfUaViolation {
            rule: "5.2".to_owned(),
            description: "catalog /Lang must be a non-empty language identifier \
                          (e.g. \"en-US\")"
                .to_owned(),
            obj_id: None,
        });
    }
}

/// §7.1: /ViewerPreferences /DisplayDocTitle must be true.
fn check_display_doc_title(root: &PdfDict, v: &mut Vec<PdfUaViolation>) {
    let ok = match root.get("ViewerPreferences") {
        Some(PdfObject::Dictionary(vp)) => {
            matches!(vp.get("DisplayDocTitle"), Some(PdfObject::Boolean(true)))
        }
        _ => false,
    };
    if !ok {
        v.push(PdfUaViolation {
            rule: "7.1".to_owned(),
            description: "catalog /ViewerPreferences must set /DisplayDocTitle true".to_owned(),
            obj_id: None,
        });
    }
}

/// §7.3: XMP dc:title must be present and non-empty.
fn check_metadata_title(doc: &PdfDocument, root: &PdfDict, v: &mut Vec<PdfUaViolation>) {
    let xml = match root.get("Metadata") {
        Some(PdfObject::Reference(id, _)) => match doc.resolve(&PdfObject::Reference(*id, 0)) {
            Ok(PdfObject::Stream(s)) => s.decode().ok(),
            _ => None,
        },
        Some(PdfObject::Stream(s)) => s.decode().ok(),
        _ => None,
    };
    let has_title = xml
        .and_then(|xml| parse_xmp_stream(&xml).ok())
        .and_then(|meta| meta.title.filter(|t| !t.is_empty()))
        .is_some();
    if !has_title {
        v.push(PdfUaViolation {
            rule: "7.3".to_owned(),
            description: "XMP dc:title must be present and non-empty".to_owned(),
            obj_id: None,
        });
    }
}

/// §5.3 (structure tree present) + role-map (§5.1) and Figure /Alt (§7.4)
/// checks via the shared structure-tree parser.
fn check_struct_tree(doc: &PdfDocument, root: &PdfDict, v: &mut Vec<PdfUaViolation>) -> Result<()> {
    match parse_struct_tree(doc, root)? {
        None => {
            v.push(PdfUaViolation {
                rule: "5.3".to_owned(),
                description: "catalog has no /StructTreeRoot — document is untagged".to_owned(),
                obj_id: None,
            });
        }
        Some(tree) => walk_violations(&tree, v),
    }
    Ok(())
}

/// Walk the structure tree and collect role-map / figure violations.
fn walk_violations(node: &StructNode, v: &mut Vec<PdfUaViolation>) {
    if !STANDARD_ROLES.contains(&node.struct_type.as_str()) && node.role == node.struct_type {
        v.push(PdfUaViolation {
            rule: "5.1".to_owned(),
            description: format!(
                "non-standard structure type '{}' is not mapped to a standard \
                 role via /RoleMap",
                node.struct_type
            ),
            obj_id: None,
        });
    }
    if node.role == "Figure" && node.alt_text.is_none() && node.actual_text.is_none() {
        v.push(PdfUaViolation {
            rule: "7.4".to_owned(),
            description: "Figure structure element has no /Alt or /ActualText \
                          alternative"
                .to_owned(),
            obj_id: None,
        });
    }
    for child in &node.children {
        walk_violations(child, v);
    }
}

// ─────────────────────────────────────────────────────────────────────────────

#[cfg(all(test, feature = "ua"))]
mod tests {
    use super::*;
    use crate::parser::objects::PdfDict;
    use crate::writer::document::PdfWriter;

    /// Build a tagged document with valid xref offsets via PdfWriter, using
    /// inline structure-tree objects. No /Metadata → expect a 7.3 violation.
    fn build_tagged_fixture() -> Vec<u8> {
        let mut w = PdfWriter::new();
        let catalog_id = w.reserve_id();
        let pages_id = w.reserve_id();
        let page_id = w.reserve_id();
        let elem_id = w.reserve_id();

        let mut elem = PdfDict::new();
        elem.insert("Type".to_owned(), PdfObject::Name("StructElem".to_owned()));
        elem.insert("S".to_owned(), PdfObject::Name("P".to_owned()));
        elem.insert("P".to_owned(), PdfObject::Reference(0, 0)); // patched below
        elem.insert("Pg".to_owned(), PdfObject::Reference(page_id, 0));
        elem.insert("K".to_owned(), PdfObject::Integer(0));
        let elem_dict = elem;

        let mut parent_tree = PdfDict::new();
        parent_tree.insert(
            "Nums".to_owned(),
            PdfObject::Array(vec![
                PdfObject::Integer(0),
                PdfObject::Array(vec![PdfObject::Reference(elem_id, 0)]),
            ]),
        );
        let mut str_root = PdfDict::new();
        str_root.insert(
            "Type".to_owned(),
            PdfObject::Name("StructTreeRoot".to_owned()),
        );
        str_root.insert(
            "K".to_owned(),
            PdfObject::Array(vec![PdfObject::Reference(elem_id, 0)]),
        );
        str_root.insert("ParentTree".to_owned(), PdfObject::Dictionary(parent_tree));

        let mut mark_info = PdfDict::new();
        mark_info.insert("Marked".to_owned(), PdfObject::Boolean(true));
        let mut vp = PdfDict::new();
        vp.insert("DisplayDocTitle".to_owned(), PdfObject::Boolean(true));

        let mut catalog = PdfDict::new();
        catalog.insert("Type".to_owned(), PdfObject::Name("Catalog".to_owned()));
        catalog.insert("Pages".to_owned(), PdfObject::Reference(pages_id, 0));
        catalog.insert("Lang".to_owned(), PdfObject::String(b"en-US".to_vec()));
        catalog.insert("MarkInfo".to_owned(), PdfObject::Dictionary(mark_info));
        catalog.insert("StructTreeRoot".to_owned(), PdfObject::Dictionary(str_root));
        catalog.insert("ViewerPreferences".to_owned(), PdfObject::Dictionary(vp));

        let mut page = PdfDict::new();
        page.insert("Type".to_owned(), PdfObject::Name("Page".to_owned()));
        page.insert("Parent".to_owned(), PdfObject::Reference(pages_id, 0));
        page.insert(
            "MediaBox".to_owned(),
            PdfObject::Array(
                [0.0, 0.0, 612.0, 792.0]
                    .iter()
                    .map(|v| PdfObject::Real(*v))
                    .collect(),
            ),
        );
        page.insert("StructParents".to_owned(), PdfObject::Integer(0));
        page.insert("Tabs".to_owned(), PdfObject::Name("Structure".to_owned()));

        let mut pages = PdfDict::new();
        pages.insert("Type".to_owned(), PdfObject::Name("Pages".to_owned()));
        pages.insert(
            "Kids".to_owned(),
            PdfObject::Array(vec![PdfObject::Reference(page_id, 0)]),
        );
        pages.insert("Count".to_owned(), PdfObject::Integer(1));

        w.add_object(PdfObject::Dictionary(pages));
        w.add_object(PdfObject::Dictionary(page));
        // Patch the element's /P to point at itself's parent placeholder —
        // PDF tolerates a dangling /P for this structural test; keep it
        // simple by pointing /P at the (inline) root is impossible, so the
        // test leaves /P as null.
        let mut elem = elem_dict;
        elem.insert("P".to_owned(), PdfObject::Null);
        w.set_object(elem_id, PdfObject::Dictionary(elem));
        w.set_object(catalog_id, PdfObject::Dictionary(catalog));

        w.serialize_all(catalog_id, None, None).unwrap()
    }

    #[test]
    fn tagged_minimal_passes_structural_checks() {
        let doc = PdfDocument::parse(build_tagged_fixture()).unwrap();
        let v = validate_pdfua_1(&doc).unwrap();
        // /Metadata absent → 7.3 fires; every other implemented check passes.
        assert!(
            v.iter()
                .all(|x| x.rule != "5.1" && x.rule != "5.2" && x.rule != "7.1"),
            "unexpected violations: {:?}",
            v
        );
        assert!(v.iter().any(|x| x.rule == "7.3"));
    }

    #[test]
    fn unmarked_doc_fails_core_checks() {
        let bare = b"%PDF-1.7\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >> endobj\n\
xref\n\
0 4\n\
0000000000 65535 f \n\
0000000009 00000 n \n\
0000000100 00000 n \n\
0000000200 00000 n \n\
trailer\n\
<< /Size 4 /Root 1 0 R >>\n\
startxref\n\
0\n\
%%EOF\n";
        let doc = PdfDocument::parse(bare.to_vec()).unwrap();
        let v = validate_pdfua_1(&doc).unwrap();
        let rules: Vec<&str> = v.iter().map(|x| x.rule.as_str()).collect();
        assert!(rules.contains(&"5.1"), "missing 5.1: {:?}", rules);
        assert!(rules.contains(&"5.2"), "missing 5.2: {:?}", rules);
        assert!(rules.contains(&"5.3"), "missing 5.3: {:?}", rules);
        assert!(rules.contains(&"7.1"), "missing 7.1: {:?}", rules);
        assert!(rules.contains(&"7.3"), "missing 7.3: {:?}", rules);
    }

    #[test]
    fn ua2_requires_pdf2_header() {
        let doc = PdfDocument::parse(build_tagged_fixture()).unwrap();
        let v = validate_pdfua_2(&doc).unwrap();
        assert!(v.iter().any(|x| x.rule == "4.1"));
    }
}
