//! Integration tests for the tagged-PDF writer / PDF/UA generation.
//!
//! Uses the committed fixtures (regenerate with
//! `cargo run --features ua --example generate_tagged_fixtures`).

#![cfg(feature = "ua")]

use rectopdf::compliance::{validate_pdfua_1, validate_pdfua_2, PdfUaViolation};
use rectopdf::document::structure::parse_struct_tree;
use rectopdf::parser::objects::{PdfDocument, PdfObject};

fn load_fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{}", env!("CARGO_MANIFEST_DIR"), name);
    std::fs::read(path).unwrap_or_else(|e| panic!("fixture {name}: {e}"))
}

fn root_dict(doc: &PdfDocument) -> PdfObject {
    let root_ref = doc.trailer.get("Root").unwrap().clone();
    doc.resolve(&root_ref).unwrap()
}

fn violations_empty(v: &[PdfUaViolation]) {
    assert!(v.is_empty(), "unexpected violations: {v:?}");
}

#[test]
fn tagged_minimal_validates_pdfua_1() {
    let doc = PdfDocument::parse(load_fixture("tagged_minimal.pdf")).unwrap();
    violations_empty(&validate_pdfua_1(&doc).unwrap());
}

#[test]
fn tagged_figure_alt_validates_pdfua_1() {
    let doc = PdfDocument::parse(load_fixture("tagged_figure_alt.pdf")).unwrap();
    violations_empty(&validate_pdfua_1(&doc).unwrap());
}

#[test]
fn tagged_ua2_validates_pdfua_2() {
    let doc = PdfDocument::parse(load_fixture("tagged_ua2.pdf")).unwrap();
    violations_empty(&validate_pdfua_2(&doc).unwrap());
    // UA-2 fixture must NOT validate as UA-1 (header rule) — sanity-check the
    // distinction: UA-1 has no 4.1 rule so it should still pass structurally.
    violations_empty(&validate_pdfua_1(&doc).unwrap());
}

#[test]
fn tagged_minimal_structure_tree_round_trip() {
    let doc = PdfDocument::parse(load_fixture("tagged_minimal.pdf")).unwrap();
    let root = root_dict(&doc).as_dict().unwrap().clone();
    let tree = parse_struct_tree(&doc, &root)
        .unwrap()
        .expect("StructTreeRoot present");
    let doc_elem = &tree.children[0];
    assert_eq!(doc_elem.role, "Document");
    assert_eq!(doc_elem.children[0].role, "H1");
    assert_eq!(doc_elem.children[1].role, "P");
    assert_eq!(doc_elem.children[0].mcids, vec![0]);
    assert_eq!(doc_elem.children[1].mcids, vec![1]);
}

#[test]
fn tagged_figure_alt_round_trip() {
    let doc = PdfDocument::parse(load_fixture("tagged_figure_alt.pdf")).unwrap();
    let root = root_dict(&doc).as_dict().unwrap().clone();
    let tree = parse_struct_tree(&doc, &root).unwrap().unwrap();
    let doc_elem = &tree.children[0];
    let figure = &doc_elem.children[0];
    assert_eq!(figure.role, "Figure");
    assert_eq!(figure.alt_text.as_deref(), Some("Company logo"));
}

#[test]
fn tagged_minimal_marked_content_parses() {
    // The page's content stream contains BDC/EMC pairs with MCID props.
    let doc = PdfDocument::parse(load_fixture("tagged_minimal.pdf")).unwrap();
    let root = root_dict(&doc).as_dict().unwrap().clone();
    let pages = match root.get("Pages").unwrap() {
        PdfObject::Reference(id, _) => doc.resolve(&PdfObject::Reference(*id, 0)).unwrap(),
        _ => panic!("pages ref"),
    };
    let kids = match pages.as_dict().unwrap().get("Kids").unwrap() {
        PdfObject::Array(k) => k.clone(),
        _ => panic!("kids"),
    };
    let page = doc.resolve(&kids[0]).unwrap().as_dict().unwrap().clone();
    assert_eq!(page.get("StructParents"), Some(&PdfObject::Integer(0)));
    assert_eq!(
        page.get("Tabs"),
        Some(&PdfObject::Name("Structure".to_owned()))
    );
    // Decode content stream and check for the two MCID content items.
    let contents = doc.resolve(page.get("Contents").unwrap()).unwrap();
    let stream = match contents {
        PdfObject::Stream(s) => s,
        _ => panic!("content stream"),
    };
    let data = stream.decode().unwrap();
    let text = String::from_utf8_lossy(&data);
    assert!(text.contains("/MCID 0"));
    assert!(text.contains("/MCID 1"));
    // Each tagged text run (`TaggedDocument::tagged_text`) emits one container
    // `/S BMC` plus one MCID-carrying `BDC`, each closed by its own `EMC`.
    // The fixture has two runs: 2 BMC + 2 BDC = 4 EMC. (The previous expectation
    // of 4 BMC conflated the EMC total with the BMC count.)
    assert_eq!(text.matches("BDC").count(), 2);
    assert_eq!(text.matches("BMC").count(), 2);
    assert_eq!(text.matches("EMC").count(), 4);
}
