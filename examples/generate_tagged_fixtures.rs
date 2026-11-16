//! Generate the tagged-PDF / PDF/UA fixtures committed under
//! `tests/fixtures/`.
//!
//! One-time generation tool (kept for reproducibility — re-run after writer
//! changes and diff the output):
//!
//! ```sh
//! cargo run --features ua --example generate_tagged_fixtures
//! ```
//!
//! Produces:
//! - `tagged_minimal.pdf` — one page, `/Lang`, `/MarkInfo /Marked true`,
//!   `/StructTreeRoot` with a `Document > (H1, P)` tree, two tagged text
//!   runs, PDF/UA XMP metadata, `/DisplayDocTitle true`.
//! - `tagged_figure_alt.pdf` — same page plus a `Figure` element carrying
//!   `/Alt` (for alt-text round-trip tests).
//! - `tagged_ua2.pdf` — PDF 2.0 variant (`pdfuaid:rev=2020`).

use pdf_core::compliance;
use pdf_core::writer::tagged::TaggedDocument;

fn main() {
    let out_dir = "tests/fixtures";

    // 1. Minimal tagged document.
    let mut doc = TaggedDocument::new("en-US").unwrap();
    doc.set_title("Tagged Minimal");
    doc.set_author("pdf-core");
    doc.add_page(595.0, 842.0).unwrap();
    doc.tagged_text(0, "H1", "F1", 18.0, 72.0, 720.0, "Chapter 1")
        .unwrap();
    doc.tagged_text(0, "P", "F1", 12.0, 72.0, 690.0, "Hello accessible world.")
        .unwrap();
    let bytes = doc.finish().unwrap();
    std::fs::write(format!("{out_dir}/tagged_minimal.pdf"), &bytes).unwrap();

    // 2. Figure with /Alt.
    let mut doc = TaggedDocument::new("en-US").unwrap();
    doc.set_title("Tagged Figure Alt");
    doc.add_page(595.0, 842.0).unwrap();
    doc.tagged_text(0, "Figure", "F1", 12.0, 72.0, 600.0, "logo")
        .unwrap();
    let root = doc.tree().root();
    let fig = match doc.tree().elem(root).unwrap().children.last() {
        Some(pdf_core::writer::tagged::StructChild::Element(e)) => *e,
        other => panic!("expected element child, got {other:?}"),
    };
    doc.tree_mut().elem_mut(fig).unwrap().alt = Some("Company logo".to_owned());
    let bytes = doc.finish().unwrap();
    std::fs::write(format!("{out_dir}/tagged_figure_alt.pdf"), &bytes).unwrap();

    // 3. PDF/UA-2 variant.
    let mut doc = TaggedDocument::new_ua2("en-US").unwrap();
    doc.set_title("Tagged UA2");
    doc.add_page(595.0, 842.0).unwrap();
    doc.tagged_text(0, "H1", "F1", 18.0, 72.0, 720.0, "UA2 Title")
        .unwrap();
    let bytes = doc.finish().unwrap();
    std::fs::write(format!("{out_dir}/tagged_ua2.pdf"), &bytes).unwrap();

    // Self-check: all three fixtures must validate clean.
    for name in [
        "tagged_minimal.pdf",
        "tagged_figure_alt.pdf",
        "tagged_ua2.pdf",
    ] {
        let data = std::fs::read(format!("{out_dir}/{name}")).unwrap();
        let parsed = pdf_core::parser::objects::PdfDocument::parse(data).unwrap();
        let v = if name == "tagged_ua2.pdf" {
            compliance::validate_pdfua_2(&parsed).unwrap()
        } else {
            compliance::validate_pdfua_1(&parsed).unwrap()
        };
        assert!(v.is_empty(), "{name}: {v:?}");
        println!("{name}: OK");
    }
}
