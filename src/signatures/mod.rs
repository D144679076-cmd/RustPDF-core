//! Digital signature support for PDF (ISO 32000-1 §12.8, RFC 5652 PKCS#7/CMS).
//!
//! Gated behind the `signatures` feature flag; requires an Enterprise license.
//!
//! ## Signing
//! ```ignore
//! use rectopdf::signatures::{SignatureOptions, sign_document};
//! let signed_pdf = sign_document(&pdf_bytes, &pkcs8_key, &cert_der, &options)?;
//! ```
//!
//! ## Verification
//! ```ignore
//! use rectopdf::signatures::verify_signatures;
//! for result in verify_signatures(&signed_pdf)? {
//!     println!("{}: valid={}", result.field_name, result.signature_valid);
//! }
//! ```
//!
//! ## Long-term validation material
//! `dss::parse_dss` exposes the Document Security Store (`Catalog /DSS`,
//! ISO 32000-2 §12.8.4) — pooled certs/OCSP/CRLs + per-signature `/VRI` —
//! read-only, lazily resolved.

mod appearance;
pub mod chain;
pub(crate) mod cms;
pub(crate) mod cms_parse;
pub mod dss;
pub mod fetch;
pub mod options_json;
pub mod pades;
pub mod revocation;
pub(crate) mod rsa_ops;
pub mod signer;
pub mod trust;
pub mod tsp;
pub mod verifier;

pub use chain::{validate_chain, validate_chain_anchored, ChainOutcome, TrustLevel};
pub use dss::{parse_dss, DocumentSecurityStore, DssItem, DssPayload, VriEntry, VriInfo};
pub use fetch::{
    aia_ca_issuers_urls, aia_ocsp_urls, build_ocsp_request, crl_distribution_urls, fetch_crl,
    fetch_ocsp, FetchedOcsp,
};
pub use pades::{detect_level, upgrade_with_archive_timestamp, PadesLevel};
pub use revocation::{parse_ocsp_response, RevocationStatus, SingleOcspResponse};
pub use signer::{add_archive_timestamp, sign_document, SignatureOptions};
pub use trust::TrustStore;
pub use tsp::{
    build_timestamp_request, parse_timestamp_response, request_content_timestamp, HttpTransport,
    TimestampResponse,
};
pub use verifier::{
    verify_signatures, verify_signatures_with_store, verify_signatures_with_transport,
    SignatureVerification,
};
