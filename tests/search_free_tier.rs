//! Search is available on the Free tier: this integration binary never
//! activates a license, and the library is compiled without `cfg(test)`, so
//! `license::require` is enforced for real.

use pdf_core::text::{search_document, search_page};
use pdf_core::PdfDocument;

fn multipage() -> PdfDocument {
    let data = include_bytes!("fixtures/multipage.pdf").to_vec();
    PdfDocument::parse(data).expect("fixture parses")
}

#[cfg(feature = "crypto")]
#[test]
fn free_tier_is_active() {
    assert_eq!(
        pdf_core::license::current_tier(),
        pdf_core::license::Tier::Free
    );
}

#[test]
fn search_document_works_on_free_tier() {
    let results = search_document(&multipage(), "Page 2", true).expect("search must not be gated");
    assert!(!results.is_empty());
    assert_eq!(results[0].page_index, 1);
}

#[test]
fn search_page_works_on_free_tier() {
    let results = search_page(&multipage(), 0, "page 1", false).expect("search must not be gated");
    assert!(!results.is_empty());
}

#[cfg(feature = "search")]
#[test]
fn regex_search_works_on_free_tier() {
    use pdf_core::text::{search_document_regex, search_page_regex};
    let doc = multipage();
    assert!(!search_document_regex(&doc, r"Page \d", true)
        .expect("regex search must not be gated")
        .is_empty());
    assert!(!search_page_regex(&doc, 0, r"Page \d", true)
        .expect("regex page search must not be gated")
        .is_empty());
}

#[cfg(feature = "crypto")]
#[test]
fn other_pro_gates_still_enforced_on_free_tier() {
    use pdf_core::license::{require, Tier};
    assert!(require(Tier::Pro, "x").is_err());
}
