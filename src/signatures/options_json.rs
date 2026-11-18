//! Sign-options JSON parsing — the host/WASM bridge into [`SignatureOptions`].
//!
//! The JS surface passes signing options as a JSON object string (the crate
//! keeps its own minimal extractors instead of pulling in `serde_json`; the
//! same pattern as `wasm::editor`). This module lives under `signatures`
//! rather than `wasm` so the parser is covered by native tests on every gate
//! run, on every target.
//!
//! Recognised fields (all optional except `rect`):
//!
//! | key              | type                      | default   |
//! |------------------|---------------------------|-----------|
//! | `rect`           | `[x1, y1, x2, y2]` number array | *required* |
//! | `field_name`     | string                    | `"Sig1"`  |
//! | `page_index`     | integer                   | `0`       |
//! | `reason`         | string                    | —         |
//! | `location`       | string                    | —         |
//! | `contact_info`   | string                    | —         |
//! | `ltv`            | bool                      | `false`   |
//! | `ltv_crls`       | array of base64 DER       | `[]`      |
//! | `ltv_ocsps`      | array of base64 DER       | `[]`      |
//! | `chain_certs`    | array of base64 DER       | `[]`      |
//! | `tsa_url`        | string                    | —         |
//! | `pades_level`    | `"B-B"`/`"B-T"`/`"B-LT"`/`"B-LTA"` | `"B-B"` |
//!
//! Missing keys take their default; a key that is *present* with the wrong
//! type or an invalid value is a typed error (fail loud — a typo must never
//! silently downgrade a signature). `transport` is left [`None`]: the caller
//! injects it (a JS fetch callback on WASM, an HTTP client natively).

use super::pades::PadesLevel;
use super::signer::SignatureOptions;
use super::tsp::HttpTransport;
use crate::error::{PdfError, Result};
use std::sync::Arc;

/// Parse a sign-options JSON object into [`SignatureOptions`].
///
/// `transport` is always [`None`] — set `options.transport` afterwards to
/// enable TSA timestamping / AIA fetching (required for PAdES B-T and above).
///
/// # Errors
/// Missing `rect`, malformed JSON shapes, unknown `pades_level`, invalid
/// base64 entries — all typed [`PdfError`]s, never a panic.
pub fn parse_sign_options_json(json: &str) -> Result<SignatureOptions> {
    let rect = rect_field(json)?;
    let field_name = str_field(json, "field_name")?.unwrap_or_else(|| "Sig1".to_owned());
    let page_index = usize_field(json, "page_index")?.unwrap_or(0);
    let reason = str_field(json, "reason")?;
    let location = str_field(json, "location")?;
    let contact_info = str_field(json, "contact_info")?;
    let ltv = bool_field(json, "ltv")?.unwrap_or(false);
    let ltv_crls = b64_array_field(json, "ltv_crls")?;
    let ltv_ocsps = b64_array_field(json, "ltv_ocsps")?;
    let chain_certs = b64_array_field(json, "chain_certs")?;
    let tsa_url = str_field(json, "tsa_url")?;
    let pades_level = match str_field(json, "pades_level")? {
        Some(s) => s.parse::<PadesLevel>()?,
        None => PadesLevel::default(),
    };

    Ok(SignatureOptions {
        rect,
        page_index,
        field_name,
        reason,
        location,
        contact_info,
        ltv,
        ltv_crls,
        ltv_ocsps,
        chain_certs,
        tsa_url,
        transport: None::<Arc<dyn HttpTransport>>,
        pades_level,
    })
}

// ── Minimal flat-JSON extractors ─────────────────────────────────────────────

/// Locate `"key"` and return the value slice after the `:` (trimmed).
/// Returns `None` when the key is absent. (Flat-object assumption: the key
/// needle includes its closing quote, so `ltv` never matches `ltv_crls`.)
fn value_after<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let pos = json.find(&needle)?;
    let rest = json[pos + needle.len()..].trim_start();
    Some(rest.strip_prefix(':')?.trim_start())
}

/// A JSON string value (`null` and absent → `None`).
fn str_field(json: &str, key: &str) -> Result<Option<String>> {
    let Some(val) = value_after(json, key) else {
        return Ok(None);
    };
    if val.starts_with("null") {
        return Ok(None);
    }
    if val.starts_with('"') {
        return take_json_string(val).map(|(s, _)| Some(s));
    }
    Err(PdfError::invalid_structure(format!(
        "sign options: \"{key}\" must be a string or null"
    )))
}

/// A JSON boolean value (`null` and absent → `None`; wrong type → error).
fn bool_field(json: &str, key: &str) -> Result<Option<bool>> {
    let Some(val) = value_after(json, key) else {
        return Ok(None);
    };
    if val.starts_with("null") {
        return Ok(None);
    }
    if val.starts_with("true") {
        return Ok(Some(true));
    }
    if val.starts_with("false") {
        return Ok(Some(false));
    }
    Err(PdfError::invalid_structure(format!(
        "sign options: \"{key}\" must be true or false"
    )))
}

/// A JSON integer value (`null` and absent → `None`).
fn usize_field(json: &str, key: &str) -> Result<Option<usize>> {
    let Some(val) = value_after(json, key) else {
        return Ok(None);
    };
    if val.starts_with("null") {
        return Ok(None);
    }
    let end = val.find(|c: char| !c.is_ascii_digit()).unwrap_or(val.len());
    if end == 0 {
        return Err(PdfError::invalid_structure(format!(
            "sign options: \"{key}\" must be a non-negative integer"
        )));
    }
    val[..end].parse::<usize>().map(Some).map_err(|_| {
        PdfError::invalid_structure(format!("sign options: \"{key}\" is not a valid integer"))
    })
}

/// The required `rect` field: `[x1, y1, x2, y2]`.
fn rect_field(json: &str) -> Result<[f64; 4]> {
    let Some(val) = value_after(json, "rect") else {
        return Err(PdfError::invalid_structure(
            "sign options: \"rect\" is required ([x1, y1, x2, y2])",
        ));
    };
    let val = val.trim();
    let Some(mut rest) = val.strip_prefix('[') else {
        return Err(PdfError::invalid_structure(
            "sign options: \"rect\" must be an array of 4 numbers",
        ));
    };
    let mut nums: Vec<f64> = Vec::with_capacity(4);
    loop {
        rest = rest.trim_start();
        if rest.starts_with(']') {
            break;
        }
        let end = rest
            .find(|c: char| !matches!(c, '0'..='9' | '.' | '-' | '+' | 'e' | 'E'))
            .unwrap_or(rest.len());
        if end == 0 {
            return Err(PdfError::invalid_structure(
                "sign options: \"rect\" must be an array of 4 numbers",
            ));
        }
        let n = rest[..end].parse::<f64>().map_err(|_| {
            PdfError::invalid_structure("sign options: \"rect\" contains an invalid number")
        })?;
        nums.push(n);
        rest = rest[end..].trim_start();
        if let Some(r) = rest.strip_prefix(',') {
            rest = r;
        } else if !rest.starts_with(']') {
            return Err(PdfError::invalid_structure(
                "sign options: \"rect\" must be an array of 4 numbers",
            ));
        }
    }
    if nums.len() != 4 {
        return Err(PdfError::invalid_structure(format!(
            "sign options: \"rect\" must have exactly 4 numbers, got {}",
            nums.len()
        )));
    }
    Ok([nums[0], nums[1], nums[2], nums[3]])
}

/// A JSON array of strings (`null`, absent, or `[]` → empty). Elements are
/// quoted strings; anything else is a typed error.
fn str_array_field(json: &str, key: &str) -> Result<Vec<String>> {
    let Some(val) = value_after(json, key) else {
        return Ok(Vec::new());
    };
    let val = val.trim();
    if val.starts_with("null") {
        return Ok(Vec::new());
    }
    let Some(mut rest) = val.strip_prefix('[') else {
        return Err(PdfError::invalid_structure(format!(
            "sign options: \"{key}\" must be an array of strings"
        )));
    };
    let mut out = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.starts_with(']') {
            break;
        }
        if !rest.starts_with('"') {
            return Err(PdfError::invalid_structure(format!(
                "sign options: \"{key}\" must be an array of strings"
            )));
        }
        let (s, remainder) = take_json_string(rest)?;
        out.push(s);
        rest = remainder.trim_start();
        if let Some(r) = rest.strip_prefix(',') {
            rest = r;
        } else if !rest.starts_with(']') {
            return Err(PdfError::invalid_structure(format!(
                "sign options: \"{key}\" must be an array of strings"
            )));
        }
    }
    Ok(out)
}

/// A JSON array of base64-encoded DER blobs → decoded bytes per entry.
/// Absent / `null` / `[]` → empty. Empty or non-base64 entries fail closed.
fn b64_array_field(json: &str, key: &str) -> Result<Vec<Vec<u8>>> {
    use base64::Engine as _;
    let entries = str_array_field(json, key)?;
    entries
        .iter()
        .enumerate()
        .map(|(i, s)| {
            if s.is_empty() {
                return Err(PdfError::invalid_structure(format!(
                    "sign options: \"{key}[{i}]\" is empty"
                )));
            }
            base64::engine::general_purpose::STANDARD
                .decode(s.as_bytes())
                .map_err(|e| {
                    PdfError::invalid_structure(format!(
                        "sign options: \"{key}[{i}]\" is not valid base64: {e}"
                    ))
                })
        })
        .collect()
}

// ── JSON string reading ──────────────────────────────────────────────────────

/// Decode the JSON string at `s` (must start with `"`), returning
/// `(decoded, remainder_after_closing_quote)`. Handles the standard escapes
/// including `\uXXXX` (with UTF-16 surrogate pairs).
fn take_json_string(s: &str) -> Result<(String, &str)> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'"') {
        return Err(PdfError::invalid_structure("expected JSON string"));
    }
    let mut out = String::new();
    let mut i = 1usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Ok((out, &s[i + 1..])),
            b'\\' => {
                i += 1;
                let esc = *bytes.get(i).ok_or_else(|| {
                    PdfError::invalid_structure("unterminated escape in JSON string")
                })?;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    b'r' => out.push('\r'),
                    b'b' => out.push('\u{8}'),
                    b'f' => out.push('\u{c}'),
                    b'u' => {
                        let hex = bytes.get(i + 1..i + 5).ok_or_else(|| {
                            PdfError::invalid_structure("truncated \\u escape in JSON string")
                        })?;
                        let hex = std::str::from_utf8(hex).map_err(|_| {
                            PdfError::invalid_structure("invalid \\u escape in JSON string")
                        })?;
                        let cp = u32::from_str_radix(hex, 16).map_err(|_| {
                            PdfError::invalid_structure("invalid \\u escape in JSON string")
                        })?;
                        i += 4;
                        let ch = if (0xD800..0xDC00).contains(&cp) {
                            // High surrogate: pair it with the following \uDC00-\uDFFF.
                            let next = bytes.get(i + 1..i + 7).and_then(|b| {
                                b.strip_prefix(b"\\u").and_then(|h| {
                                    std::str::from_utf8(h)
                                        .ok()
                                        .and_then(|s| u32::from_str_radix(s, 16).ok())
                                })
                            });
                            match next {
                                Some(low) if (0xDC00..0xE000).contains(&low) => {
                                    i += 6;
                                    char::from_u32(
                                        0x1_0000 + ((cp - 0xD800) << 10) + (low - 0xDC00),
                                    )
                                }
                                _ => None,
                            }
                        } else {
                            char::from_u32(cp)
                        };
                        out.push(ch.ok_or_else(|| {
                            PdfError::invalid_structure("invalid code point in \\u escape")
                        })?);
                    }
                    _ => {
                        return Err(PdfError::invalid_structure(format!(
                            "invalid escape \\{} in JSON string",
                            esc as char
                        )))
                    }
                }
                i += 1;
            }
            _ => {
                // Copy the next full UTF-8 character.
                let c = s[i..]
                    .chars()
                    .next()
                    .ok_or_else(|| PdfError::invalid_structure("invalid UTF-8 in JSON string"))?;
                out.push(c);
                i += c.len_utf8();
            }
        }
    }
    Err(PdfError::invalid_structure("unterminated JSON string"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signatures::PadesLevel;

    fn b64(bytes: &[u8]) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    #[test]
    fn parses_full_options() {
        let der1 = b64(&[0x30, 0x03, 0x02, 0x01, 0x05]);
        let der2 = b64(&[0x30, 0x00]);
        let json = format!(
            r#"{{"field_name":"Contract","page_index":2,"rect":[72.5,720,300,760],
               "reason":"I approve","location":"Hanoi","contact_info":"a@b.c",
               "ltv":true,"ltv_crls":["{der1}"],"ltv_ocsps":["{der2}"],
               "chain_certs":["{der1}","{der2}"],
               "tsa_url":"http://tsa.test/rfc3161","pades_level":"B-LT"}}"#
        );
        let o = parse_sign_options_json(&json).expect("parse");
        assert_eq!(o.field_name, "Contract");
        assert_eq!(o.page_index, 2);
        assert_eq!(o.rect, [72.5, 720.0, 300.0, 760.0]);
        assert_eq!(o.reason.as_deref(), Some("I approve"));
        assert_eq!(o.location.as_deref(), Some("Hanoi"));
        assert_eq!(o.contact_info.as_deref(), Some("a@b.c"));
        assert!(o.ltv);
        assert_eq!(o.ltv_crls, vec![vec![0x30, 0x03, 0x02, 0x01, 0x05]]);
        assert_eq!(o.ltv_ocsps, vec![vec![0x30, 0x00]]);
        assert_eq!(o.chain_certs.len(), 2);
        assert_eq!(o.tsa_url.as_deref(), Some("http://tsa.test/rfc3161"));
        assert_eq!(o.pades_level, PadesLevel::Blt);
        assert!(o.transport.is_none(), "transport is caller-injected");
    }

    #[test]
    fn minimal_options_take_defaults() {
        let o = parse_sign_options_json(r#"{"rect":[1,2,3,4]}"#).expect("parse");
        assert_eq!(o.field_name, "Sig1");
        assert_eq!(o.page_index, 0);
        assert_eq!(o.rect, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(o.reason, None);
        assert!(!o.ltv);
        assert!(o.ltv_crls.is_empty() && o.ltv_ocsps.is_empty() && o.chain_certs.is_empty());
        assert_eq!(o.tsa_url, None);
        assert_eq!(o.pades_level, PadesLevel::Bb);
    }

    #[test]
    fn missing_rect_is_an_error() {
        let err = parse_sign_options_json(r#"{"field_name":"X"}"#).expect_err("no rect");
        assert!(err.to_string().contains("\"rect\" is required"), "{err}");
    }

    #[test]
    fn wrong_rect_shape_is_an_error() {
        let err = parse_sign_options_json(r#"{"rect":[1,2,3]}"#).expect_err("3 numbers");
        assert!(err.to_string().contains("exactly 4"), "{err}");
        let err = parse_sign_options_json(r#"{"rect":"top"}"#).expect_err("not array");
        assert!(err.to_string().contains("array of 4"), "{err}");
    }

    #[test]
    fn unknown_pades_level_is_an_error() {
        let err =
            parse_sign_options_json(r#"{"rect":[1,2,3,4],"pades_level":"B-X"}"#).expect_err("bad");
        assert!(err.to_string().contains("unknown pades_level"), "{err}");
    }

    #[test]
    fn invalid_base64_fails_closed() {
        let err = parse_sign_options_json(r#"{"rect":[1,2,3,4],"ltv_crls":["not base64!!"]}"#)
            .expect_err("bad b64");
        assert!(err.to_string().contains("not valid base64"), "{err}");
        let err = parse_sign_options_json(r#"{"rect":[1,2,3,4],"chain_certs":[""]}"#)
            .expect_err("empty entry");
        assert!(err.to_string().contains("is empty"), "{err}");
    }

    #[test]
    fn wrong_types_are_loud_not_silent() {
        let err =
            parse_sign_options_json(r#"{"rect":[1,2,3,4],"ltv":"yes"}"#).expect_err("str bool");
        assert!(err.to_string().contains("true or false"), "{err}");
        let err = parse_sign_options_json(r#"{"rect":[1,2,3,4],"page_index":"one"}"#)
            .expect_err("str idx");
        assert!(err.to_string().contains("integer"), "{err}");
        let err =
            parse_sign_options_json(r#"{"rect":[1,2,3,4],"field_name":7}"#).expect_err("num name");
        assert!(err.to_string().contains("string"), "{err}");
    }

    #[test]
    fn strings_unescape_including_surrogates() {
        let o = parse_sign_options_json(
            r#"{"rect":[1,2,3,4],"reason":"line1\nline2 \"quoted\" \\ \u0041 \uD83D\uDE00"}"#,
        )
        .expect("parse");
        assert_eq!(
            o.reason.as_deref(),
            Some("line1\nline2 \"quoted\" \\ A \u{1F600}")
        );
    }

    #[test]
    fn key_needles_do_not_cross_match() {
        // `ltv` must not pick up `ltv_crls`, and vice versa.
        let o = parse_sign_options_json(
            r#"{"rect":[1,2,3,4],"ltv_crls":["MQ=="],"ltv":true,"tsa_url":null}"#,
        )
        .expect("parse");
        assert!(o.ltv, "\"ltv\" needle must not hit \"ltv_crls\"");
        assert_eq!(o.ltv_crls, vec![b"1".to_vec()]);
        assert_eq!(o.tsa_url, None);
    }
}
