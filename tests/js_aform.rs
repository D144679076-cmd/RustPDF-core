//! Unit tests for the Acrobat AForm library and `util.*` helpers running in
//! the embedded QuickJS engine (same JS on native and wasm).
//!
//! Dates avoid DST boundaries (the wasm libc shim has no DST data) and are
//! built from local-time components, so results do not depend on `TZ`.
#![cfg(feature = "js-actions")]

use rectopdf::js::{JsActionResult, JsContext, JsEngine, JsEvent, JsField};

fn field(name: &str, value: &str) -> JsField {
    JsField {
        id: 0,
        full_name: name.to_owned(),
        partial_name: name.rsplit('.').next().unwrap_or(name).to_owned(),
        kind: "text".to_owned(),
        value: value.to_owned(),
        readonly: false,
        required: false,
        numeric: false,
    }
}

fn ctx(fields: &[(&str, &str)]) -> JsContext {
    JsContext {
        fields: fields.iter().map(|(n, v)| field(n, v)).collect(),
        ..Default::default()
    }
}

fn run(script: &str, event: &JsEvent, c: &JsContext) -> JsActionResult {
    JsEngine::new()
        .unwrap()
        .run_action_in(script, event, c)
        .unwrap()
}

/// Run `script` as the Format action of field `t` holding `value`; returns
/// the resulting `event.value`.
fn format(script: &str, value: &str) -> String {
    let c = ctx(&[("t", "")]);
    let ev = JsEvent::FieldFormat {
        field_name: "t".into(),
        value: value.into(),
    };
    run(script, &ev, &c)
        .value
        .unwrap_or_else(|| value.to_owned())
}

/// Keystroke typed at the end of `value`.
fn typed(script: &str, value: &str, change: &str) -> JsActionResult {
    run(
        script,
        &JsEvent::keystroke("t", value, change),
        &ctx(&[("t", value)]),
    )
}

/// Commit-time keystroke check.
fn committed(script: &str, value: &str) -> JsActionResult {
    run(
        script,
        &JsEvent::keystroke_commit("t", value),
        &ctx(&[("t", value)]),
    )
}

fn expr(script_expr: &str) -> String {
    let c = ctx(&[("t", "")]);
    let ev = JsEvent::FieldFormat {
        field_name: "t".into(),
        value: String::new(),
    };
    let r = run(&format!("event.value = String({script_expr});"), &ev, &c);
    r.value.unwrap_or_default()
}

// ---- AFNumber_Format -------------------------------------------------------

#[test]
fn number_format_currency_prepend() {
    assert_eq!(
        format(r#"AFNumber_Format(2,0,0,0,"$",true);"#, "1234.5"),
        "$1,234.50"
    );
}

#[test]
fn number_format_negative_styles() {
    let f = |neg: u8, v: &str| format(&format!(r#"AFNumber_Format(2,0,{neg},0,"$",true);"#), v);
    assert_eq!(f(0, "-3"), "-$3.00");
    assert_eq!(f(1, "-3"), "-$3.00");
    assert_eq!(f(2, "-3"), "($3.00)");
    assert_eq!(f(3, "-3"), "($3.00)");
    assert_eq!(f(2, "3"), "$3.00");
}

#[test]
fn number_format_separator_styles() {
    let f = |sep: u8| {
        format(
            &format!(r#"AFNumber_Format(2,{sep},0,0,"",true);"#),
            "1234567.891",
        )
    };
    assert_eq!(f(0), "1,234,567.89");
    assert_eq!(f(1), "1234567.89");
    assert_eq!(f(2), "1.234.567,89");
    assert_eq!(f(3), "1234567,89");
    assert_eq!(f(4), "1'234'567.89");
}

#[test]
fn number_format_currency_append_and_zero_decimals() {
    assert_eq!(
        format(r#"AFNumber_Format(0,0,0,0," EUR",false);"#, "1234.5"),
        "1,235 EUR"
    );
}

#[test]
fn number_format_accepts_decimal_comma_input() {
    assert_eq!(
        format(r#"AFNumber_Format(2,0,0,0,"",true);"#, "12,5"),
        "12.50"
    );
}

#[test]
fn number_format_tiny_negative_has_no_minus_zero() {
    assert_eq!(
        format(r#"AFNumber_Format(2,0,0,0,"",true);"#, "-0.001"),
        "0.00"
    );
}

#[test]
fn number_format_non_numeric_clears_and_empty_stays() {
    assert_eq!(format(r#"AFNumber_Format(2,0,0,0,"",true);"#, "abc"), "");
    assert_eq!(format(r#"AFNumber_Format(2,0,0,0,"",true);"#, ""), "");
}

// ---- AFNumber_Keystroke ----------------------------------------------------

#[test]
fn number_keystroke_rejects_letter_while_typing() {
    let r = typed("AFNumber_Keystroke(2,0,0,0,\"\",true);", "12", "a");
    assert!(!r.rc);
    assert!(r.alerts.is_empty(), "typing rejection is silent");
}

#[test]
fn number_keystroke_accepts_digit_and_decimal_point() {
    assert!(typed("AFNumber_Keystroke(2,0,0,0,\"\",true);", "12", "3").rc);
    assert!(typed("AFNumber_Keystroke(2,0,0,0,\"\",true);", "12", ".").rc);
    assert!(typed("AFNumber_Keystroke(2,0,0,0,\"\",true);", "", "-").rc);
    assert!(!typed("AFNumber_Keystroke(2,0,0,0,\"\",true);", "1", "-").rc);
}

#[test]
fn number_keystroke_rejects_bad_commit_with_alert() {
    let r = committed("AFNumber_Keystroke(2,0,0,0,\"\",true);", "12a");
    assert!(!r.rc);
    assert_eq!(r.alerts.len(), 1);
    assert!(committed("AFNumber_Keystroke(2,0,0,0,\"\",true);", "12.5").rc);
    assert!(committed("AFNumber_Keystroke(2,0,0,0,\"\",true);", "").rc);
}

#[test]
fn keystroke_selection_replaces_text() {
    // "12|34|" with selection over "34" replaced by "x": merged "12x" is bad.
    let ev = JsEvent::FieldKeystroke {
        field_name: "t".into(),
        value: "1234".into(),
        change: "x".into(),
        will_commit: false,
        sel_start: 2,
        sel_end: 4,
    };
    let r = run(
        "event.value = AFMergeChange(event); AFNumber_Keystroke(0,0,0,0,'',true);",
        &ev,
        &ctx(&[("t", "1234")]),
    );
    assert!(!r.rc);
    let ev2 = JsEvent::FieldKeystroke {
        field_name: "t".into(),
        value: "1234".into(),
        change: "9".into(),
        will_commit: false,
        sel_start: 2,
        sel_end: 4,
    };
    let r2 = run(
        "event.value = AFMergeChange(event);",
        &ev2,
        &ctx(&[("t", "1234")]),
    );
    assert_eq!(r2.value.as_deref(), Some("129"));
}

// ---- AFPercent -------------------------------------------------------------

#[test]
fn percent_format_scales_by_100() {
    assert_eq!(format("AFPercent_Format(1,0,false);", "0.125"), "12.5%");
    assert_eq!(format("AFPercent_Format(0,0,true);", "0.07"), "%7");
    assert_eq!(format("AFPercent_Format(2,0,false);", "-0.5"), "-50.00%");
    assert_eq!(format("AFPercent_Format(1,0,false);", "x"), "");
}

#[test]
fn percent_keystroke_validates() {
    assert!(committed("AFPercent_Keystroke(1,0);", "12.5").rc);
    let r = committed("AFPercent_Keystroke(1,0);", "12%");
    assert!(!r.rc);
    assert!(!typed("AFPercent_Keystroke(1,0);", "1", "z").rc);
}

// ---- AFDate / AFTime -------------------------------------------------------

#[test]
fn date_format_ex_parses_iso_and_format() {
    assert_eq!(
        format(r#"AFDate_FormatEx("dd/mm/yyyy");"#, "2024-02-29"),
        "29/02/2024"
    );
    assert_eq!(
        format(r#"AFDate_FormatEx("dd/mm/yyyy");"#, "05/01/2024"),
        "05/01/2024"
    );
    assert_eq!(
        format(r#"AFDate_FormatEx("mmmm d, yyyy");"#, "5 Jan 2024"),
        "January 5, 2024"
    );
    assert_eq!(
        format(r#"AFDate_FormatEx("yyyy-mm-dd");"#, "1/5/2024"),
        "2024-01-05"
    );
}

#[test]
fn date_format_ex_rejects_impossible_dates() {
    assert_eq!(
        format(r#"AFDate_FormatEx("dd/mm/yyyy");"#, "31/02/2024"),
        ""
    );
    assert_eq!(
        format(r#"AFDate_FormatEx("dd/mm/yyyy");"#, "29/02/2023"),
        ""
    );
    assert_eq!(format(r#"AFDate_FormatEx("dd/mm/yyyy");"#, "hello"), "");
}

#[test]
fn date_keystroke_rejects_only_on_commit() {
    let r = committed(r#"AFDate_KeystrokeEx("dd/mm/yyyy");"#, "31/02/2024");
    assert!(!r.rc);
    assert_eq!(r.alerts.len(), 1);
    assert!(committed(r#"AFDate_KeystrokeEx("dd/mm/yyyy");"#, "29/02/2024").rc);
    assert!(typed(r#"AFDate_KeystrokeEx("dd/mm/yyyy");"#, "31/0", "2").rc);
}

#[test]
fn date_format_by_index_uses_acrobat_table() {
    assert_eq!(format("AFDate_Format(2);", "2024-01-05"), "01/05/24");
    assert_eq!(
        format("AFDate_Format(11);", "2024-01-05"),
        "January 5, 2024"
    );
    assert_eq!(format("AFDate_Format(7);", "2024-01-05"), "24-01-05");
}

#[test]
fn date_format_index_out_of_range_is_script_error() {
    // The script throws: logged, event.value unchanged.
    assert_eq!(format("AFDate_Format(99);", "2024-01-05"), "2024-01-05");
}

#[test]
fn time_formats() {
    assert_eq!(format("AFTime_Format(0);", "3:07 pm"), "15:07");
    assert_eq!(format("AFTime_Format(1);", "15:07"), "3:07 pm");
    assert_eq!(format("AFTime_Format(2);", "9:05 am"), "09:05:00");
    assert_eq!(
        format(r#"AFTime_FormatEx("h:MM:ss tt");"#, "23:59:58"),
        "11:59:58 pm"
    );
    assert_eq!(format("AFTime_Format(0);", "25:99"), "");
}

#[test]
fn time_keystroke_commit() {
    assert!(committed("AFTime_Keystroke(0);", "13:45").rc);
    let r = committed("AFTime_Keystroke(0);", "99:99");
    assert!(!r.rc);
    assert_eq!(r.alerts.len(), 1);
}

// ---- AFSpecial -------------------------------------------------------------

#[test]
fn special_format_variants() {
    assert_eq!(format("AFSpecial_Format(0);", "123456"), "12345");
    assert_eq!(format("AFSpecial_Format(1);", "123456789"), "12345-6789");
    assert_eq!(
        format("AFSpecial_Format(2);", "5551234567"),
        "(555) 123-4567"
    );
    assert_eq!(format("AFSpecial_Format(2);", "5551234"), "555-1234");
    assert_eq!(format("AFSpecial_Format(3);", "123456789"), "123-45-6789");
}

#[test]
fn special_keystroke_masks() {
    assert!(committed("AFSpecial_Keystroke(3);", "123-45-6789").rc);
    assert!(committed("AFSpecial_Keystroke(3);", "123456789").rc);
    assert!(!committed("AFSpecial_Keystroke(3);", "12345").rc);
    assert!(!typed("AFSpecial_Keystroke(3);", "12", "x").rc);
    assert!(typed("AFSpecial_Keystroke(3);", "12", "3").rc);
    assert!(committed(r#"AFSpecial_KeystrokeEx("AA-999");"#, "ab-123").rc);
    assert!(!committed(r#"AFSpecial_KeystrokeEx("AA-999");"#, "a1-123").rc);
}

// ---- AFSimple_Calculate / AFRange_Validate --------------------------------

fn calc(script: &str, fields: &[(&str, &str)]) -> Option<String> {
    let mut all = vec![("t", "")];
    all.extend_from_slice(fields);
    let ev = JsEvent::FieldCalculate {
        field_name: "t".into(),
    };
    run(script, &ev, &ctx(&all)).value
}

#[test]
fn simple_calculate_functions() {
    let f = [("a", "1.5"), ("b", "2"), ("c", "")];
    assert_eq!(
        calc(r#"AFSimple_Calculate("SUM", ["a","b"]);"#, &f).as_deref(),
        Some("3.5")
    );
    assert_eq!(
        calc(r#"AFSimple_Calculate("AVG", "a,b,c");"#, &f).as_deref(),
        Some("1.75")
    );
    assert_eq!(
        calc(r#"AFSimple_Calculate("PRD", ["a","b"]);"#, &f).as_deref(),
        Some("3")
    );
    assert_eq!(
        calc(r#"AFSimple_Calculate("MIN", ["a","b"]);"#, &f).as_deref(),
        Some("1.5")
    );
    assert_eq!(
        calc(r#"AFSimple_Calculate("MAX", ["a","b"]);"#, &f).as_deref(),
        Some("2")
    );
}

#[test]
fn simple_calculate_edge_cases() {
    // No numeric inputs gives 0; float noise is cleaned; prefix selects children.
    let f = [("a", ""), ("g.x", "0.1"), ("g.y", "0.2")];
    assert_eq!(
        calc(r#"AFSimple_Calculate("SUM", ["a"]);"#, &f).as_deref(),
        Some("0")
    );
    assert_eq!(
        calc(r#"AFSimple_Calculate("SUM", ["g"]);"#, &f).as_deref(),
        Some("0.3")
    );
    // Unknown function name is a script error: value stays untouched.
    assert_eq!(calc(r#"AFSimple_Calculate("MEDIAN", ["g"]);"#, &f), None);
}

#[test]
fn range_validate() {
    let s = "AFRange_Validate(true, 0, true, 100);";
    assert!(committed(s, "50").rc);
    assert!(committed(s, "").rc);
    let low = run(
        s,
        &JsEvent::FieldValidate {
            field_name: "t".into(),
            value: "-1".into(),
        },
        &ctx(&[("t", "")]),
    );
    assert!(!low.rc);
    assert_eq!(low.alerts.len(), 1);
    let high = run(
        s,
        &JsEvent::FieldValidate {
            field_name: "t".into(),
            value: "101".into(),
        },
        &ctx(&[("t", "")]),
    );
    assert!(!high.rc);
    let bad = run(
        s,
        &JsEvent::FieldValidate {
            field_name: "t".into(),
            value: "abc".into(),
        },
        &ctx(&[("t", "")]),
    );
    assert!(!bad.rc);
    let only_min = run(
        "AFRange_Validate(true, 10, false, 0);",
        &JsEvent::FieldValidate {
            field_name: "t".into(),
            value: "9".into(),
        },
        &ctx(&[("t", "")]),
    );
    assert!(!only_min.rc);
}

// ---- helpers ---------------------------------------------------------------

#[test]
fn make_number_and_exact_match() {
    assert_eq!(expr(r#"AFMakeNumber("1,5")"#), "1.5");
    assert_eq!(expr(r#"AFMakeNumber("1,234.5")"#), "1234.5");
    assert_eq!(expr(r#"AFMakeNumber("1.234,5")"#), "1234.5");
    assert_eq!(expr(r#"AFMakeNumber(" 7 ")"#), "7");
    assert_eq!(expr(r#"AFMakeNumber("abc")"#), "null");
    assert_eq!(expr(r#"AFMakeNumber("")"#), "null");
    assert_eq!(expr(r#"AFExactMatch([/^a/, /^\d+$/], "123")"#), "2");
    assert_eq!(expr(r#"AFExactMatch(/\d+/, "12a")"#), "0");
}

#[test]
fn parse_date_ex() {
    assert_eq!(
        expr(r#"util.printd("yyyy-mm-dd", AFParseDateEx("2024-02-29", "dd/mm/yyyy"))"#),
        "2024-02-29"
    );
    assert_eq!(expr(r#"AFParseDateEx("nope", "dd/mm/yyyy")"#), "null");
}

// ---- util.printf ------------------------------------------------------------

#[test]
fn printf_formats() {
    assert_eq!(
        expr(r#"util.printf("%,0.2f", 1234567.891)"#),
        "1,234,567.89"
    );
    assert_eq!(
        expr(r#"util.printf("%,2.2f", 1234567.891)"#),
        "1.234.567,89"
    );
    assert_eq!(expr(r#"util.printf("%,4.1f", 1234567.891)"#), "1'234'567.9");
    assert_eq!(expr(r#"util.printf("%d items", 3.9)"#), "3 items");
    assert_eq!(
        expr(r#"util.printf("%05d|%+d|% d", 42, 7, 7)"#),
        "00042|+7| 7"
    );
    assert_eq!(
        expr(r#"util.printf("%x|%X|%#x", 255, 255, 255)"#),
        "ff|FF|0xff"
    );
    assert_eq!(
        expr(r#"util.printf("%8.3f|%-6s|%6s|", 3.14159, "ab", "cd")"#),
        "   3.142|ab    |    cd|"
    );
    assert_eq!(expr(r#"util.printf("100%% %s", "ok")"#), "100% ok");
    assert_eq!(expr(r#"util.printf("%.2s", "abcdef")"#), "ab");
    assert_eq!(expr(r#"util.printf("%f", 1.5)"#), "1.500000");
    assert_eq!(expr(r#"util.printf("%d", -7)"#), "-7");
    assert_eq!(expr(r#"util.printf("%05d", -7)"#), "-0007");
}

#[test]
fn printf_missing_argument_is_script_error() {
    // Throws, so the assignment never happens.
    let c = ctx(&[("t", "")]);
    let ev = JsEvent::FieldFormat {
        field_name: "t".into(),
        value: "keep".into(),
    };
    let r = run(r#"event.value = util.printf("%d");"#, &ev, &c);
    assert_eq!(r.value, None);
}

// ---- util.printd / scand ------------------------------------------------------

#[test]
fn printd_formats() {
    assert_eq!(
        expr(r#"util.printd("mmmm d, yyyy", new Date(2024,0,5))"#),
        "January 5, 2024"
    );
    assert_eq!(
        expr(r#"util.printd("dddd ddd dd/mm/yy", new Date(2024,0,5))"#),
        "Friday Fri 05/01/24"
    );
    assert_eq!(
        expr(r#"util.printd("HH:MM:ss tt", new Date(2024,0,5,15,7,9))"#),
        "15:07:09 pm"
    );
    assert_eq!(
        expr(r#"util.printd("h:MM t", new Date(2024,0,5,0,5,0))"#),
        "12:05 a"
    );
    assert_eq!(
        expr(r#"util.printd("hh", new Date(2024,0,5,13,0,0))"#),
        "01"
    );
    assert_eq!(expr(r#"util.printd("mmm", new Date(2024,11,5))"#), "Dec");
    assert_eq!(
        expr(r#"util.printd("\\y yyyy", new Date(2024,0,5))"#),
        "y 2024"
    );
    assert_eq!(
        expr(r#"util.printd(1, new Date(2024,0,5,15,7,9))"#),
        "2024.01.05 15:07:09"
    );
    assert_eq!(
        expr(r#"util.printd(2, new Date(2024,0,5,15,7,9))"#),
        "1/5/24 3:07:09 pm"
    );
}

#[test]
fn printd_invalid_date_is_script_error() {
    let c = ctx(&[("t", "")]);
    let ev = JsEvent::FieldFormat {
        field_name: "t".into(),
        value: "keep".into(),
    };
    let r = run(
        r#"event.value = util.printd("yyyy", new Date(NaN));"#,
        &ev,
        &c,
    );
    assert_eq!(r.value, None);
}

#[test]
fn scand_parses_and_rejects() {
    assert_eq!(
        expr(
            r#"util.printd("yyyy-mm-dd HH:MM", util.scand("dd/mm/yyyy HH:MM", "29/02/2024 13:45"))"#
        ),
        "2024-02-29 13:45"
    );
    assert_eq!(
        expr(r#"util.printd("yyyy-mm-dd", util.scand("mmm d, yyyy", "Jan 5, 2024"))"#),
        "2024-01-05"
    );
    assert_eq!(
        expr(r#"util.printd("yyyy", util.scand("m/d/yy", "1/5/49"))"#),
        "2049"
    );
    assert_eq!(
        expr(r#"util.printd("yyyy", util.scand("m/d/yy", "1/5/50"))"#),
        "1950"
    );
    assert_eq!(
        expr(r#"util.printd("HH:MM", util.scand("h:MM tt", "12:30 am"))"#),
        "00:30"
    );
    assert_eq!(expr(r#"util.scand("dd/mm/yyyy", "31/04/2024")"#), "null");
    assert_eq!(expr(r#"util.scand("dd/mm/yyyy", "junk")"#), "null");
    assert_eq!(expr(r#"util.scand("mmm d yyyy", "Foo 5 2024")"#), "null");
}

// ---- util.printx --------------------------------------------------------------

#[test]
fn printx_masks() {
    assert_eq!(
        expr(r#"util.printx("(999) 999-9999", "5551234567")"#),
        "(555) 123-4567"
    );
    assert_eq!(
        expr(r#"util.printx("(999) 999-9999", "555-123-4567")"#),
        "(555) 123-4567"
    );
    assert_eq!(expr(r#"util.printx("(999) 999-9999", "5551")"#), "(555) 1");
    assert_eq!(expr(r#"util.printx(">AAA-999", "abc12")"#), "ABC-12");
    assert_eq!(expr(r#"util.printx("<XXX", "ABC")"#), "abc");
    assert_eq!(expr(r#"util.printx("??-??", "abcd")"#), "ab-cd");
    assert_eq!(expr(r#"util.printx("99*", "12rest")"#), "12rest");
    assert_eq!(expr(r#"util.printx("\\9999", "12")"#), "912");
    assert_eq!(expr(r#"util.printx("999", "")"#), "");
}
