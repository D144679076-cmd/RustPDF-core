//! `WasmEditor::commit_field_value` end to end on the native rlib target:
//! raw values land in `/V`, formatted text lands in the appearance stream,
//! and the result survives save + reopen.
//!
//! Run with `--features wasm`.
#![cfg(all(feature = "wasm-core", feature = "js-actions"))]

use rectopdf::forms::read_form_fields;
use rectopdf::wasm::editor::WasmEditor;

fn ensure_enterprise_license() {
    use rectopdf::license::test_key::encode_license_key;
    use rectopdf::license::{activate, validate_license_key, Tier};
    let key = encode_license_key(Tier::Enterprise, 0, "integration-test");
    let _ = activate(validate_license_key(&key).expect("test key must be valid"));
}

fn editor() -> WasmEditor {
    ensure_enterprise_license();
    let bytes = std::fs::read("tests/fixtures/js_forms.pdf").unwrap();
    let mut ed = WasmEditor::open(&bytes).unwrap();
    ed.enable_javascript().unwrap();
    ed
}

/// Decoded content of the normal appearance stream of field `name`.
fn appearance_text(doc: &rectopdf::PdfDocument, name: &str) -> String {
    use rectopdf::parser::objects::PdfObject;
    let f = read_form_fields(doc)
        .unwrap()
        .into_iter()
        .find(|f| f.full_name == name)
        .unwrap();
    let widget = doc.resolve(&PdfObject::Reference(f.id, 0)).unwrap();
    let ap = doc
        .resolve(widget.as_dict().unwrap().get("AP").unwrap())
        .unwrap();
    let n = ap.as_dict().unwrap().get("N").unwrap().clone();
    match doc.resolve(&n).unwrap() {
        PdfObject::Stream(s) => {
            String::from_utf8_lossy(&s.decode_with_doc(doc).unwrap()).into_owned()
        }
        other => panic!("unexpected /N: {other:?}"),
    }
}

#[test]
fn commit_applies_raw_value_and_formatted_appearance() {
    let mut ed = editor();
    let j = ed.commit_field_value("qty", "2").unwrap();
    assert!(j.contains(r#""rc":true"#), "{j}");
    let j = ed.commit_field_value("price", "1234.5").unwrap();
    assert!(
        j.contains(r#""name":"total","value":"2469","display":"$2,469.00""#),
        "{j}"
    );

    let saved = ed.save_bytes().unwrap();
    let doc = rectopdf::PdfDocument::parse(saved).unwrap();
    let fields = read_form_fields(&doc).unwrap();
    let val = |n: &str| {
        fields
            .iter()
            .find(|f| f.full_name == n)
            .unwrap()
            .value
            .clone()
    };
    assert_eq!(val("price"), "1234.5");
    assert_eq!(val("total"), "2469");
    assert_eq!(val("grand"), "2715.9");
    assert!(appearance_text(&doc, "price").contains("$1,234.50"));
    assert!(appearance_text(&doc, "total").contains("$2,469.00"));
    assert!(appearance_text(&doc, "grand").contains("$2,715.90"));
}

#[test]
fn rejected_commit_leaves_document_untouched() {
    let mut ed = editor();
    let j = ed.commit_field_value("qty", "12abc").unwrap();
    assert!(j.contains(r#""rc":false"#), "{j}");
    let saved = ed.save_bytes().unwrap();
    let doc = rectopdf::PdfDocument::parse(saved).unwrap();
    let qty = read_form_fields(&doc)
        .unwrap()
        .into_iter()
        .find(|f| f.full_name == "qty")
        .unwrap();
    assert_eq!(qty.value, "");
}

#[test]
fn run_field_action_reports_modified_fields() {
    let mut ed = editor();
    let j = ed.run_field_action("price", "format", "1500", "").unwrap();
    assert!(j.contains(r#""value":"$1,500.00""#), "{j}");
    assert!(j.contains(r#""modified":[]"#), "{j}");
    let j = ed.run_field_action("qty", "keystroke", "12", "x").unwrap();
    assert!(j.contains(r#""rc":false"#), "{j}");
}
