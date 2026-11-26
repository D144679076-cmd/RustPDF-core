//! Generate the optional-content (OCG / layers) fixtures committed under
//! `tests/fixtures/`.
//!
//! One-time generation tool (kept for reproducibility — re-run after writer
//! changes and diff the output):
//!
//! ```sh
//! cargo run --features writer --example generate_ocg_fixtures
//! ```
//!
//! Produces:
//! - `ocg-layers.pdf` — catalog `/OCProperties` with two groups (`Red`,
//!   `Blue`), default config hiding `Blue`; page content paints a red and a
//!   blue rectangle, each inside an `/OC` marked-content sequence.
//! - `ocg-layers-locked.pdf` — same, with `Blue` in `/D /Locked`.
//! - `ocg-ocmd.pdf` — the blue rectangle is gated by an `/OCMD` (Any) over
//!   both groups so toggling `Red` alone hides it.

use rectopdf::parser::objects::{PdfDict, PdfObject};
use rectopdf::writer::{EmitVersion, PdfWriter};

/// Page content with two marked-content rectangles (`/LRed`, `/LBlue`).
const CONTENT: &[u8] = b"/OC /LRed BDC\n1 0 0 rg 20 20 100 100 re f\nEMC\n/OC /LBlue BDC\n0 0 1 rg 150 20 100 100 re f\nEMC\n";

fn ocg(writer: &mut PdfWriter, name: &str) -> u32 {
    writer.add_object(PdfObject::Dictionary({
        let mut d = PdfDict::new();
        d.insert("Type".to_owned(), PdfObject::Name("OCG".to_owned()));
        d.insert(
            "Name".to_owned(),
            PdfObject::String(name.as_bytes().to_vec()),
        );
        d
    }))
}

fn oc_props_dict(red: u32, blue: u32, off_blue: bool, locked_blue: bool, ocmd: bool) -> PdfDict {
    let mut d = PdfDict::new();
    d.insert(
        "OCGs".to_owned(),
        PdfObject::Array(vec![
            PdfObject::Reference(red, 0),
            PdfObject::Reference(blue, 0),
        ]),
    );
    let mut cfg = PdfDict::new();
    cfg.insert("Name".to_owned(), PdfObject::String(b"Default".to_vec()));
    if off_blue {
        cfg.insert(
            "OFF".to_owned(),
            PdfObject::Array(vec![PdfObject::Reference(blue, 0)]),
        );
    } else {
        cfg.insert(
            "ON".to_owned(),
            PdfObject::Array(vec![
                PdfObject::Reference(red, 0),
                PdfObject::Reference(blue, 0),
            ]),
        );
    }
    if locked_blue {
        cfg.insert(
            "Locked".to_owned(),
            PdfObject::Array(vec![PdfObject::Reference(blue, 0)]),
        );
    }
    d.insert("D".to_owned(), PdfObject::Dictionary(cfg));
    if ocmd {
        // /OCMD that hides when either group is off (Operation /Any over both).
        let mut ocmd = PdfDict::new();
        ocmd.insert("Type".to_owned(), PdfObject::Name("OCMD".to_owned()));
        ocmd.insert(
            "OCGs".to_owned(),
            PdfObject::Array(vec![
                PdfObject::Reference(red, 0),
                PdfObject::Reference(blue, 0),
            ]),
        );
        ocmd.insert("Operation".to_owned(), PdfObject::Name("Any".to_owned()));
        d.insert(
            "OCMDs".to_owned(),
            PdfObject::Array(vec![PdfObject::Dictionary(ocmd.clone())]),
        );
    }
    d
}

fn build(off_blue: bool, locked_blue: bool, ocmd: bool) -> rectopdf::Result<Vec<u8>> {
    let mut writer = PdfWriter::new();
    writer.set_emit_version(EmitVersion::V2_0);

    let red = ocg(&mut writer, "Red");
    let blue = ocg(&mut writer, "Blue");

    // Properties resources for the BDC tags. Property dictionaries carry
    // optional content through an /OC key (ISO 32000-1 §8.11.4.4).
    let properties_id = writer.add_object(PdfObject::Dictionary({
        let mut p = PdfDict::new();
        p.insert(
            "LRed".to_owned(),
            PdfObject::Dictionary({
                let mut d = PdfDict::new();
                d.insert("OC".to_owned(), PdfObject::Reference(red, 0));
                d
            }),
        );
        if ocmd {
            let mut ocmd_d = PdfDict::new();
            ocmd_d.insert("Type".to_owned(), PdfObject::Name("OCMD".to_owned()));
            ocmd_d.insert(
                "OCGs".to_owned(),
                PdfObject::Array(vec![
                    PdfObject::Reference(red, 0),
                    PdfObject::Reference(blue, 0),
                ]),
            );
            ocmd_d.insert("Operation".to_owned(), PdfObject::Name("Any".to_owned()));
            p.insert(
                "LBlue".to_owned(),
                PdfObject::Dictionary({
                    let mut d = PdfDict::new();
                    d.insert("OC".to_owned(), PdfObject::Dictionary(ocmd_d));
                    d
                }),
            );
        } else {
            p.insert(
                "LBlue".to_owned(),
                PdfObject::Dictionary({
                    let mut d = PdfDict::new();
                    d.insert("OC".to_owned(), PdfObject::Reference(blue, 0));
                    d
                }),
            );
        }
        p
    }));

    let content_id = writer.add_object(PdfObject::Stream(Box::new(
        rectopdf::writer::streams::make_raw_stream(CONTENT.to_vec(), {
            let mut d = PdfDict::new();
            d.insert(
                "Length".to_owned(),
                PdfObject::Integer(CONTENT.len() as i64),
            );
            d
        }),
    )));

    let page_id = writer.add_object(PdfObject::Dictionary({
        let mut d = PdfDict::new();
        d.insert("Type".to_owned(), PdfObject::Name("Page".to_owned()));
        d.insert(
            "MediaBox".to_owned(),
            PdfObject::Array(vec![
                PdfObject::Integer(0),
                PdfObject::Integer(0),
                PdfObject::Integer(300),
                PdfObject::Integer(150),
            ]),
        );
        d.insert("Contents".to_owned(), PdfObject::Reference(content_id, 0));
        d.insert(
            "Resources".to_owned(),
            PdfObject::Dictionary({
                let mut r = PdfDict::new();
                r.insert(
                    "Properties".to_owned(),
                    PdfObject::Reference(properties_id, 0),
                );
                r
            }),
        );
        d
    }));

    let pages_id = writer.add_object(PdfObject::Dictionary({
        let mut d = PdfDict::new();
        d.insert("Type".to_owned(), PdfObject::Name("Pages".to_owned()));
        d.insert(
            "Kids".to_owned(),
            PdfObject::Array(vec![PdfObject::Reference(page_id, 0)]),
        );
        d.insert("Count".to_owned(), PdfObject::Integer(1));
        d
    }));

    let cat = writer.add_object(PdfObject::Dictionary({
        let mut d = PdfDict::new();
        d.insert("Type".to_owned(), PdfObject::Name("Catalog".to_owned()));
        d.insert("Pages".to_owned(), PdfObject::Reference(pages_id, 0));
        d.insert(
            "OCProperties".to_owned(),
            PdfObject::Dictionary(oc_props_dict(red, blue, off_blue, locked_blue, ocmd)),
        );
        d
    }));

    writer.serialize_all(cat, None, None)
}

fn write(name: &str, bytes: &[u8]) {
    std::fs::write(format!("tests/fixtures/{name}"), bytes)
        .unwrap_or_else(|e| panic!("write {name}: {e}"));
    println!("{name}  ({} bytes)", bytes.len());
}

fn main() -> rectopdf::Result<()> {
    write("ocg-layers.pdf", &build(true, false, false)?);
    write("ocg-layers-locked.pdf", &build(true, true, false)?);
    write("ocg-ocmd.pdf", &build(true, false, true)?);
    Ok(())
}
