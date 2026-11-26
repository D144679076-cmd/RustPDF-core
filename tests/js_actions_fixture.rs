//! Runs the crafted `js_actions.pdf` format action through the JS engine
//! natively; the same file is exercised in real browsers against the
//! `wasm32-unknown-unknown` build (packages/sdk/e2e), which must match.
#![cfg(feature = "js-actions")]

use pdf_core::js::{dispatch_doc_event, JsEngine, JsEvent};
use pdf_core::parser::objects::PdfDocument;

#[test]
fn format_action_number_conversions_are_exact() {
    let bytes = std::fs::read("tests/fixtures/js_actions.pdf").unwrap();
    let doc = PdfDocument::parse(bytes).unwrap();
    let engine = JsEngine::new().unwrap();
    let r = dispatch_doc_event(
        &doc,
        &engine,
        JsEvent::FieldFormat {
            field_name: "calc".into(),
            value: String::new(),
        },
    )
    .unwrap();
    let v = r.value.expect("event.value set by the action");
    let parts: Vec<&str> = v.split('|').collect();
    assert_eq!(parts[0], "0.30000000000000004");
    assert_eq!(parts[1], "1e+21");
    assert_eq!(parts[2], "123.46");
    assert_eq!(parts[3], "1.235e+3");
    assert_eq!(parts[4], "0.00000123");
    assert_eq!(parts[5], "ff");
    assert_eq!(parts[6], "314.159");
    assert_eq!(parts[7], "1.4142135623730951");
    assert_eq!(parts[8], "true");
    assert_eq!(parts[9], "1.000000");
    assert_eq!(parts[10], "0.785398");
    assert_eq!(parts[11], "5e-324");
    assert_eq!(parts[12], "-5e-8");
    assert_eq!(parts[13], "2024-02-29T12:34:56.000Z");
    assert_eq!(parts[14], "number");
    assert_eq!(parts[16], r#"{"a":[1,2.5,"x"],"b":null}"#);
    assert_eq!(r.alerts, vec!["done:17".to_string()]);
}
