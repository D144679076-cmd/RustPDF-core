//! Engine foundations: real field values, the event object, document-level
//! scripts, runaway-script protection.
#![cfg(feature = "js-actions")]

use rectopdf::js::{JsActionResult, JsContext, JsEngine, JsEvent, JsField};

fn field(name: &str, value: &str, kind: &str) -> JsField {
    JsField {
        id: 0,
        full_name: name.to_owned(),
        partial_name: name.rsplit('.').next().unwrap_or(name).to_owned(),
        kind: kind.to_owned(),
        value: value.to_owned(),
        readonly: false,
        required: false,
        numeric: false,
    }
}

fn ctx(fields: Vec<JsField>) -> JsContext {
    JsContext {
        fields,
        ..Default::default()
    }
}

fn run(script: &str, ev: &JsEvent, c: &JsContext) -> JsActionResult {
    JsEngine::new()
        .unwrap()
        .run_action_in(script, ev, c)
        .unwrap()
}

fn fmt_ev(name: &str, value: &str) -> JsEvent {
    JsEvent::FieldFormat {
        field_name: name.into(),
        value: value.into(),
    }
}

#[test]
fn get_field_reads_real_values_and_null_for_unknown() {
    let c = ctx(vec![field("a", "7", "text"), field("sec.b", "hi", "text")]);
    let r = run(
        r#"event.value = [doc.getField("a").value, doc.getField("a").valueAsString,
            getField("b").value, doc.getField("sec.b").name,
            doc.getField("nope") === null, this.getField("a").type].join("|");"#,
        &fmt_ev("a", ""),
        &c,
    );
    assert_eq!(r.value.as_deref(), Some("7|7|hi|sec.b|true|text"));
}

#[test]
fn numeric_fields_return_numbers() {
    let mut f = field("n", "2.5", "text");
    f.numeric = true;
    let c = ctx(vec![f, field("s", "2.5", "text")]);
    let r = run(
        r#"event.value = [typeof getField("n").value, typeof getField("s").value, getField("n").value * 2].join("|");"#,
        &fmt_ev("n", ""),
        &c,
    );
    assert_eq!(r.value.as_deref(), Some("number|string|5"));
}

#[test]
fn field_value_assignment_is_captured_in_modified_fields() {
    let c = ctx(vec![field("a", "1", "text"), field("b", "2", "text")]);
    let r = run(
        r#"var f = getField("a"); f.value = 5; f.value = 6; getField("b").setValue("x");
           event.value = getField("a").value;"#,
        &fmt_ev("a", ""),
        &c,
    );
    assert_eq!(
        r.modified_fields,
        vec![
            ("a".to_owned(), "6".to_owned()),
            ("b".to_owned(), "x".to_owned())
        ]
    );
    assert_eq!(r.value.as_deref(), Some("6"));
}

#[test]
fn event_value_can_clear_a_field() {
    let c = ctx(vec![field("a", "1", "text")]);
    let r = run(r#"event.value = "";"#, &fmt_ev("a", "keep"), &c);
    assert_eq!(r.value.as_deref(), Some(""));
    // Untouched value is reported as unchanged.
    let r2 = run("var x = 1;", &fmt_ev("a", "keep"), &c);
    assert_eq!(r2.value, None);
}

#[test]
fn event_object_has_acrobat_properties() {
    let c = ctx(vec![field("a", "12", "text")]);
    let ev = JsEvent::FieldKeystroke {
        field_name: "a".into(),
        value: "12".into(),
        change: "3".into(),
        will_commit: false,
        sel_start: 1,
        sel_end: 2,
    };
    let r = run(
        r#"event.value = [event.target.name, event.name, event.change, event.willCommit,
            event.selStart, event.selEnd, event.rc, AFMergeChange(event)].join("|");"#,
        &ev,
        &c,
    );
    assert_eq!(r.value.as_deref(), Some("a|Keystroke|3|false|1|2|true|13"));
    let r2 = run(
        "event.value = String(event.willCommit);",
        &JsEvent::keystroke_commit("a", "12"),
        &c,
    );
    assert_eq!(r2.value.as_deref(), Some("true"));
}

#[test]
fn calculate_event_is_seeded_with_current_value() {
    let c = ctx(vec![field("t", "41", "text")]);
    let r = run(
        "event.value = Number(event.value) + 1;",
        &JsEvent::FieldCalculate {
            field_name: "t".into(),
        },
        &c,
    );
    assert_eq!(r.value.as_deref(), Some("42"));
}

#[test]
fn multiline_and_quote_values_round_trip() {
    let nasty = "line1\nline2\r\n\"q\" \\ \t \u{2028} </script> \u{1}";
    let c = ctx(vec![field("a", nasty, "text")]);
    let r = run(
        "event.value = event.value + '|' + getField('a').value;",
        &fmt_ev("a", nasty),
        &c,
    );
    assert_eq!(
        r.value.as_deref(),
        Some(format!("{nasty}|{nasty}").as_str())
    );
}

#[test]
fn sloppy_mode_scripts_work() {
    // Implicit global and `this` inside a function: invalid in strict mode.
    let c = ctx(vec![field("a", "", "text")]);
    let r = run(
        r#"implicit = 3; function f() { return typeof this; } event.value = implicit + f();"#,
        &fmt_ev("a", ""),
        &c,
    );
    assert_eq!(r.value.as_deref(), Some("3object"));
}

#[test]
fn script_errors_are_not_fatal() {
    let c = ctx(vec![field("a", "", "text")]);
    let r = run("this is not javascript (", &fmt_ev("a", "x"), &c);
    assert!(r.rc);
    assert_eq!(r.value, None);
    let r2 = run(
        "undefinedFunction(); event.value = 'no';",
        &fmt_ev("a", "x"),
        &c,
    );
    assert_eq!(r2.value, None);
}

#[test]
fn infinite_loop_is_interrupted() {
    let c = ctx(vec![field("a", "", "text")]);
    let engine = JsEngine::new().unwrap();
    let r = engine
        .run_action_in("while (true) {}", &fmt_ev("a", "x"), &c)
        .unwrap();
    assert!(r.rc);
    // The engine stays usable after a runaway script.
    let r2 = engine
        .run_action_in("event.value = 'ok';", &fmt_ev("a", "x"), &c)
        .unwrap();
    assert_eq!(r2.value.as_deref(), Some("ok"));
}

#[test]
fn memory_bomb_is_contained() {
    let c = ctx(vec![field("a", "", "text")]);
    let engine = JsEngine::new().unwrap();
    let r = engine
        .run_action_in(
            "var s = 'x'; for (;;) { s = s + s; }",
            &fmt_ev("a", "x"),
            &c,
        )
        .unwrap();
    assert!(r.rc);
}

#[test]
fn document_scripts_run_before_the_action() {
    let mut c = ctx(vec![field("a", "", "text")]);
    c.doc_scripts = vec![
        "function twice(v) { return v * 2; }".to_owned(),
        "this is broken (".to_owned(),
        "app.alert('only at open');".to_owned(),
    ];
    let r = run("event.value = twice(21);", &fmt_ev("a", ""), &c);
    assert_eq!(r.value.as_deref(), Some("42"));
    // Alerts raised while loading document scripts are dropped after open...
    assert!(r.alerts.is_empty());
    // ... but kept for the open event itself.
    let open = run("", &JsEvent::DocOpen, &c);
    assert_eq!(open.alerts, vec!["only at open".to_owned()]);
}

#[test]
fn engine_value_override_wins_over_document_value() {
    let engine = JsEngine::new().unwrap();
    let doc = rectopdf::parser::objects::PdfDocument::parse(
        std::fs::read("tests/fixtures/js_forms.pdf").unwrap(),
    )
    .unwrap();
    assert_eq!(engine.context_for(&doc).unwrap().value_of("qty"), Some(""));
    engine.set_value_override("qty", "9");
    assert_eq!(engine.context_for(&doc).unwrap().value_of("qty"), Some("9"));
}
