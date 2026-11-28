//! JS5: field values / names / changes are interpolated into the JS event
//! bootstrap; they must round-trip exactly and never break out of the literal.
#![cfg(feature = "js-actions")]

use rectopdf::js::{JsContext, JsEngine, JsEvent, JsField};

fn out_ctx() -> JsContext {
    let f = |n: &str| JsField {
        id: 0,
        full_name: n.into(),
        partial_name: n.into(),
        kind: "text".into(),
        value: String::new(),
        readonly: false,
        required: false,
        numeric: false,
    };
    JsContext {
        fields: vec![f("F"), f("Out")],
        ..Default::default()
    }
}

fn nasty_values() -> Vec<String> {
    let mut v = vec![
        "line1\nline2".to_string(),
        "cr\rlf\r\n".to_string(),
        "ls\u{2028}ps\u{2029}end".to_string(),
        "tab\there".to_string(),
        "nul\u{0}byte".to_string(),
        "trailing backslash\\".to_string(),
        "quote\"quote'tick`".to_string(),
        "</script><!--".to_string(),
        "\"; app.alert(1); \"".to_string(),
        "\\\"; app.alert(1); //".to_string(),
        "${app.alert(1)}".to_string(),
        "Việt \u{1F600} \u{7f} \u{85}".to_string(),
        "\u{8}\u{b}\u{c}\u{1b}".to_string(),
    ];
    let all_ctrl: String = (1u32..0x20).filter_map(char::from_u32).collect();
    v.push(all_ctrl);
    v
}

#[test]
fn event_value_round_trips_exactly_for_control_chars() {
    let engine = JsEngine::new().unwrap();
    for val in nasty_values() {
        // Script stores the received value into a field so it is observable
        // independent of the `event.value` write-back rules.
        let ev = JsEvent::FieldFormat {
            field_name: "F".into(),
            value: val.clone(),
        };
        let r = engine
            .run_action_in(
                "doc.getField('Out').setValue(event.value);",
                &ev,
                &out_ctx(),
            )
            .unwrap();
        assert_eq!(
            r.modified_fields,
            vec![("Out".to_string(), val.clone())],
            "value {val:?} did not round-trip (script must have run)"
        );
        // And event.value write-back.
        let r = engine
            .run_action("event.value = event.value + '!';", &ev)
            .unwrap();
        assert_eq!(r.value, Some(format!("{val}!")), "{val:?}");
    }
}

#[test]
fn field_name_and_change_round_trip() {
    let engine = JsEngine::new().unwrap();
    let name = "a\nb\"c\\".to_string();
    let change = "x\u{2028}y\n".to_string();
    let ev = JsEvent::keystroke(&name, "v\n", &change);
    let r = engine
        .run_action("event.value = event.target_name + '|' + event.change;", &ev)
        .unwrap();
    assert_eq!(r.value, Some(format!("{name}|{change}")));
}

#[test]
fn crafted_values_cannot_inject_code() {
    let engine = JsEngine::new().unwrap();
    for val in nasty_values() {
        for ev in [
            JsEvent::FieldValidate {
                field_name: val.clone(),
                value: val.clone(),
            },
            JsEvent::keystroke(&val, &val, &val),
            JsEvent::FieldCalculate {
                field_name: val.clone(),
            },
            JsEvent::ButtonMouseUp {
                field_name: val.clone(),
            },
        ] {
            let r = engine.run_action("event.rc = true;", &ev).unwrap();
            assert!(r.alerts.is_empty(), "injection via {val:?}: {:?}", r.alerts);
            assert!(r.modified_fields.is_empty());
            assert!(r.rc, "bootstrap must not have failed for {val:?}");
        }
    }
}
