//! Commit pipeline on the generated `js_forms.pdf` (qty/price/total/grand,
//! date, percent, phone, score, `/CO` order, `/Names /JavaScript`).
#![cfg(feature = "js-actions")]

use rectopdf::js::{build_context, commit_field_value, CommitResult, JsEngine};
use rectopdf::parser::objects::PdfDocument;

fn open() -> (PdfDocument, JsEngine) {
    let bytes = std::fs::read("tests/fixtures/js_forms.pdf").unwrap();
    (PdfDocument::parse(bytes).unwrap(), JsEngine::new().unwrap())
}

fn change<'a>(r: &'a CommitResult, name: &str) -> (&'a str, &'a str) {
    let c = r
        .changes
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no change for {name}: {r:?}"));
    (c.value.as_str(), c.display.as_str())
}

#[test]
fn context_reads_fields_co_order_and_document_scripts() {
    let (doc, _) = open();
    let ctx = build_context(&doc).unwrap();
    let names: Vec<&str> = ctx.fields.iter().map(|f| f.full_name.as_str()).collect();
    assert_eq!(
        names,
        ["qty", "price", "total", "grand", "date", "pct", "phone", "score"]
    );
    assert_eq!(ctx.calc_order, ["total", "grand"]);
    assert_eq!(ctx.doc_scripts.len(), 1);
    assert!(ctx.doc_scripts[0].contains("addTax"));
    assert!(ctx.field("qty").unwrap().numeric);
    assert!(!ctx.field("date").unwrap().numeric);
}

#[test]
fn price_commit_formats_but_keeps_raw_value() {
    let (doc, engine) = open();
    let r = commit_field_value(&doc, &engine, "price", "1234.5").unwrap();
    assert!(r.rc, "{r:?}");
    assert_eq!(change(&r, "price"), ("1234.5", "$1,234.50"));
}

#[test]
fn calculate_cascade_in_co_order_uses_document_function() {
    let (doc, engine) = open();
    let r1 = commit_field_value(&doc, &engine, "qty", "3").unwrap();
    assert_eq!(change(&r1, "qty"), ("3", "3"));
    // price -> total = qty * price -> grand = addTax(total) (doc-level script).
    let r2 = commit_field_value(&doc, &engine, "price", "10").unwrap();
    assert!(r2.rc);
    assert_eq!(change(&r2, "price"), ("10", "$10.00"));
    assert_eq!(change(&r2, "total"), ("30", "$30.00"));
    assert_eq!(change(&r2, "grand"), ("33", "$33.00"));
    assert_eq!(r2.changes[0].name, "price");
    // Changing qty later recomputes from the remembered price.
    let r3 = commit_field_value(&doc, &engine, "qty", "4").unwrap();
    assert_eq!(change(&r3, "total"), ("40", "$40.00"));
    assert_eq!(change(&r3, "grand"), ("44", "$44.00"));
}

#[test]
fn keystroke_rejection_changes_nothing() {
    let (doc, engine) = open();
    let r = commit_field_value(&doc, &engine, "qty", "12abc").unwrap();
    assert!(!r.rc);
    assert!(r.changes.is_empty());
    assert_eq!(r.alerts.len(), 1);
    // Rejected values are not remembered.
    let ctx = engine.context_for(&doc).unwrap();
    assert_eq!(ctx.value_of("qty"), Some(""));
}

#[test]
fn validate_rejects_out_of_range_score() {
    let (doc, engine) = open();
    let bad = commit_field_value(&doc, &engine, "score", "101").unwrap();
    assert!(!bad.rc);
    assert_eq!(bad.alerts.len(), 1);
    let ok = commit_field_value(&doc, &engine, "score", "100").unwrap();
    assert!(ok.rc);
    assert_eq!(change(&ok, "score"), ("100", "100"));
}

#[test]
fn date_percent_phone_formats() {
    let (doc, engine) = open();
    let d = commit_field_value(&doc, &engine, "date", "2024-02-29").unwrap();
    assert_eq!(change(&d, "date"), ("2024-02-29", "29/02/2024"));
    let bad = commit_field_value(&doc, &engine, "date", "31/02/2024").unwrap();
    assert!(!bad.rc);
    let p = commit_field_value(&doc, &engine, "pct", "0.125").unwrap();
    assert_eq!(change(&p, "pct"), ("0.125", "12.5%"));
    let ph = commit_field_value(&doc, &engine, "phone", "5551234567").unwrap();
    assert_eq!(change(&ph, "phone"), ("5551234567", "(555) 123-4567"));
}

#[test]
fn unknown_field_is_an_error() {
    let (doc, engine) = open();
    assert!(commit_field_value(&doc, &engine, "nope", "1").is_err());
}

#[test]
fn json_output_shape() {
    let (doc, engine) = open();
    let r = commit_field_value(&doc, &engine, "price", "2").unwrap();
    let j = r.to_json();
    assert!(
        j.starts_with(
            r#"{"rc":true,"alerts":[],"changes":[{"name":"price","value":"2","display":"$2.00"}"#
        ),
        "{j}"
    );
    let rej = commit_field_value(&doc, &engine, "qty", "x")
        .unwrap()
        .to_json();
    assert!(rej.starts_with(r#"{"rc":false,"alerts":["#), "{rej}");
    assert!(rej.ends_with(r#""changes":[]}"#), "{rej}");
}
