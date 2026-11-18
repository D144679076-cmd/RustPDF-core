//! WASM digital-signature bindings — the PAdES/LTV surface (Phase E).
//!
//! Two signing entry points plus a transport-aware verify:
//!
//! - [`WasmEditor::sign_pdf_with_options`] — offline signing from a
//!   sign-options JSON object (see
//!   [`crate::signatures::options_json::parse_sign_options_json`]).
//! - [`WasmEditor::sign_pdf_with_options_and_transport`] — same, with a
//!   JavaScript fetch callback injected as the [`HttpTransport`] so the
//!   signer can reach an RFC 3161 TSA (B-T/B-LT/B-LTA) and chase
//!   AIA/CRLDP endpoints for the DSS (B-LT).
//! - [`WasmEditor::verify_signatures_with_transport`] — verification that
//!   fetches missing revocation material on `unknown` verdicts.
//!
//! Browser I/O is asynchronous but [`HttpTransport`] is synchronous — the
//! same pattern as the rest of this bridge (JS hosts all I/O): the callback
//! performs a **synchronous** XHR and hands the bytes back before returning.

use wasm_bindgen::prelude::*;

use super::editor::WasmEditor;
use crate::error::PdfError;
use crate::signatures::HttpTransport;

// ── JS-callback-backed transport ─────────────────────────────────────────────

/// [`HttpTransport`] implemented by a JavaScript callback with the shape
/// `(url, method, contentType, body?) => Uint8Array`.
///
/// The host decides how the request is performed (a synchronous
/// `XMLHttpRequest` is what the SDK glue ships with). Any JS exception, or a
/// return value that is not a `Uint8Array`, becomes a typed [`PdfError`] —
/// the signer/verifier fail closed, never panic (R1).
pub struct WasmFetchTransport {
    callback: js_sys::Function,
}

// SAFETY: `wasm32-unknown-unknown` is single-threaded — this value is only
// ever touched (and the JS callback only ever invoked) from the thread that
// owns it, and `js_sys::Function` holds a reference-counted handle keeping
// the JS object alive for the wrapper's lifetime. There is no cross-thread
// access to guard against; the bound exists only because `HttpTransport`
// requires `Send + Sync` (R8).
unsafe impl Send for WasmFetchTransport {}

// SAFETY: same single-threaded argument as the `Send` impl above (R8).
unsafe impl Sync for WasmFetchTransport {}

impl WasmFetchTransport {
    /// Wrap a JS callback `(url, method, contentType, body?) => Uint8Array`.
    pub fn new(callback: js_sys::Function) -> Self {
        Self { callback }
    }

    /// Invoke the callback and validate its return type.
    fn invoke(
        &self,
        url: &str,
        method: &str,
        content_type: &str,
        body: Option<&[u8]>,
    ) -> Result<Vec<u8>, PdfError> {
        let args = js_sys::Array::new();
        args.push(&JsValue::from_str(url));
        args.push(&JsValue::from_str(method));
        args.push(&JsValue::from_str(content_type));
        args.push(&match body {
            Some(b) => JsValue::from(js_sys::Uint8Array::from(b)),
            None => JsValue::UNDEFINED,
        });
        let ret = self.callback.apply(&JsValue::NULL, &args).map_err(|e| {
            PdfError::write_error(format!("fetch transport callback threw: {}", js_debug(&e)))
        })?;
        ret.dyn_ref::<js_sys::Uint8Array>()
            .map(|a| a.to_vec())
            .ok_or_else(|| {
                PdfError::write_error(format!(
                    "fetch transport callback must return Uint8Array, got: {}",
                    js_debug(&ret)
                ))
            })
    }
}

impl HttpTransport for WasmFetchTransport {
    fn post(&self, url: &str, content_type: &str, body: &[u8]) -> Result<Vec<u8>, PdfError> {
        self.invoke(url, "POST", content_type, Some(body))
    }

    fn get(&self, url: &str) -> Result<Vec<u8>, PdfError> {
        self.invoke(url, "GET", "", None)
    }
}

/// Best-effort human-readable rendering of a JS value for error messages.
fn js_debug(v: &JsValue) -> String {
    if let Some(s) = v.as_string() {
        return s;
    }
    format!("{v:?}")
}

// ── WasmEditor signature bindings ────────────────────────────────────────────

#[wasm_bindgen]
impl WasmEditor {
    /// Sign the PDF **offline** and return the signed bytes.
    ///
    /// - `private_key_der` — PKCS#8 RSA private key in DER.
    /// - `cert_der` — signer X.509 certificate in DER.
    /// - `options_json` — sign options object (rect/field metadata, `ltv`,
    ///   `ltv_crls`/`ltv_ocsps`/`chain_certs` as base64 arrays, `tsa_url`,
    ///   `pades_level`); see
    ///   [`crate::signatures::options_json::parse_sign_options_json`].
    ///
    /// No network I/O: a `tsa_url` (or a level requiring one — B-T and
    /// above) fails with a typed error; use
    /// [`Self::sign_pdf_with_options_and_transport`] for PAdES B-T/B-LT/B-LTA.
    /// Requires an Enterprise license.
    pub fn sign_pdf_with_options(
        &self,
        private_key_der: &[u8],
        cert_der: &[u8],
        options_json: &str,
    ) -> Result<js_sys::Uint8Array, JsError> {
        self.sign_with_options(private_key_der, cert_der, options_json, None)
    }

    /// Sign the PDF with a JavaScript fetch callback for network I/O.
    ///
    /// `transport` is a `(url, method, contentType, body?) => Uint8Array`
    /// function (the SDK glue ships `createSyncXhrTransport()`), used to
    /// reach the TSA (`tsa_url`) and to chase AIA/CRLDP endpoints when
    /// `ltv` is set — populating the DSS for PAdES B-LT/B-LTA.
    /// Requires an Enterprise license.
    pub fn sign_pdf_with_options_and_transport(
        &self,
        private_key_der: &[u8],
        cert_der: &[u8],
        options_json: &str,
        transport: js_sys::Function,
    ) -> Result<js_sys::Uint8Array, JsError> {
        self.sign_with_options(
            private_key_der,
            cert_der,
            options_json,
            Some(WasmFetchTransport::new(transport)),
        )
    }

    /// Verify all signatures, *fetching* missing revocation material over
    /// `transport` when an offline verdict comes back `unknown` (offline-
    /// first: embedded DSS/CMS material is always consulted before fetching).
    ///
    /// Returns the same JSON array as `verify_signatures` — each entry
    /// carries `field_name`, `valid`, `covers_whole_file`, `signer_name`,
    /// `timestamp`, `timestamp_trusted`, `chain_*`, `revocation`,
    /// `pades_level` and `doc_timestamp`.
    pub fn verify_signatures_with_transport(
        &self,
        transport: js_sys::Function,
    ) -> Result<String, JsError> {
        let t = WasmFetchTransport::new(transport);
        let results = crate::signatures::verify_signatures_with_transport(&self.original_bytes, &t)
            .map_err(|e| JsError::new(&e.to_string()))?;
        Ok(super::editor::sigs_to_json(&results))
    }
}

impl WasmEditor {
    /// Shared signing path: parse options JSON, optionally inject the
    /// transport, sign.
    fn sign_with_options(
        &self,
        private_key_der: &[u8],
        cert_der: &[u8],
        options_json: &str,
        transport: Option<WasmFetchTransport>,
    ) -> Result<js_sys::Uint8Array, JsError> {
        let mut options = crate::signatures::options_json::parse_sign_options_json(options_json)
            .map_err(|e| JsError::new(&e.to_string()))?;
        if let Some(t) = transport {
            options.transport = Some(std::sync::Arc::new(t));
        }
        let signed = crate::signatures::sign_document(
            &self.original_bytes,
            private_key_der,
            cert_der,
            &options,
        )
        .map_err(|e| JsError::new(&e.to_string()))?;
        Ok(js_sys::Uint8Array::from(signed.as_slice()))
    }
}
