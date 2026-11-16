//! Trust-anchor store for RFC 5280 path validation.
//!
//! A [`TrustAnchor`] is a certificate whose key is trusted without further
//! verification (RFC 5280 §6.1.1 "trust anchor" — the anchor's own signature
//! is *not* checked). Matching of a path certificate against the store is done
//! by **SHA-256 of the encoded SubjectPublicKeyInfo** or by **exact
//! certificate DER equality**, so an anchor matches regardless of the
//! certificate key algorithm (ECDSA anchors match even though link
//! verification in [`super::chain`] currently supports RSA PKCS#1v15 only).
//!
//! With the `trust-roots` feature, [`TrustStore::mozilla`] bundles the Mozilla
//! root program CA list (curl's `cacert.pem` snapshot, ~118 roots). That file
//! is distributed by curl (https://curl.se/ca/cacert.pem) under the MPL-2.0
//! license; see https://curl.se/docs/logo/mozilla-license.html.

use crate::error::{PdfError, Result};
use sha2::Digest;
use x509_cert::certificate::Certificate;
use x509_cert::der::{Decode, Encode};

/// One trust anchor: a certificate we trust directly.
#[derive(Debug, Clone, PartialEq)]
pub struct TrustAnchor {
    /// SHA-256 over the anchor's encoded SubjectPublicKeyInfo — the primary
    /// match key (algorithm-independent).
    pub spki_hash: [u8; 32],
    /// The full certificate DER (used for exact-byte matching and debugging).
    pub der: Vec<u8>,
    /// Human-readable label (subject CN when parseable, else hash prefix).
    pub name: String,
}

impl TrustAnchor {
    /// Build an anchor from a certificate DER, computing its SPKI hash.
    pub fn from_cert_der(der: &[u8]) -> Result<Self> {
        let cert = Certificate::from_der(der)
            .map_err(|e| PdfError::write_error(format!("trust anchor parse: {e}")))?;
        let spki = cert
            .tbs_certificate
            .subject_public_key_info
            .to_der()
            .map_err(|e| PdfError::write_error(format!("trust anchor SPKI encode: {e}")))?;
        let ga = sha2::Sha256::digest(&spki);
        let mut spki_hash = [0u8; 32];
        spki_hash.copy_from_slice(&ga);
        let name = {
            let raw = cert.tbs_certificate.subject.to_string();
            raw.chars().take(64).collect()
        };
        Ok(TrustAnchor {
            spki_hash,
            der: der.to_vec(),
            name,
        })
    }
}

/// SHA-256 of an encoded SubjectPublicKeyInfo — the anchor match key.
fn spki_hash_of(cert: &Certificate) -> Result<[u8; 32]> {
    let spki = cert
        .tbs_certificate
        .subject_public_key_info
        .to_der()
        .map_err(|e| PdfError::write_error(format!("SPKI encode: {e}")))?;
    Ok({
        let ga = sha2::Sha256::digest(&spki);
        let mut h = [0u8; 32];
        h.copy_from_slice(&ga);
        h
    })
}

/// A set of trust anchors.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrustStore {
    anchors: Vec<TrustAnchor>,
}

impl TrustStore {
    /// An empty store (path validation degrades to the legacy, anchor-free
    /// behaviour with [`super::chain::TrustLevel::Unknown`]).
    pub fn empty() -> Self {
        TrustStore {
            anchors: Vec::new(),
        }
    }

    /// Build a store from certificate DERs; unparseable entries are skipped
    /// (recorded nowhere — callers who care should parse each cert first).
    pub fn from_cert_ders(ders: &[&[u8]]) -> Self {
        let mut anchors = Vec::with_capacity(ders.len());
        for der in ders {
            if let Ok(a) = TrustAnchor::from_cert_der(der) {
                anchors.push(a);
            }
        }
        TrustStore { anchors }
    }

    /// Parse a PEM bundle of `BEGIN CERTIFICATE` blocks (e.g. curl's
    /// `cacert.pem`). Unparseable blocks are skipped.
    pub fn from_pem(pem: &str) -> Result<Self> {
        let mut anchors = Vec::new();
        for block in pem_blocks(pem) {
            if let Ok(a) = TrustAnchor::from_cert_der(&block) {
                anchors.push(a);
            }
        }
        if anchors.is_empty() {
            return Err(PdfError::write_error(
                "PEM trust bundle contained no parseable certificates",
            ));
        }
        Ok(TrustStore { anchors })
    }

    /// The bundled Mozilla root-program CA list (curl `cacert.pem` snapshot,
    /// MPL-2.0). Enabled by the `trust-roots` feature.
    #[cfg(feature = "trust-roots")]
    pub fn mozilla() -> Result<Self> {
        Self::from_pem(include_str!("cacert.pem"))
    }

    /// Number of anchors.
    pub fn len(&self) -> usize {
        self.anchors.len()
    }

    /// True when the store holds no anchors.
    pub fn is_empty(&self) -> bool {
        self.anchors.is_empty()
    }

    /// Anchor names in store order (diagnostics).
    pub fn names(&self) -> Vec<&str> {
        self.anchors.iter().map(|a| a.name.as_str()).collect()
    }

    /// Does `cert_der` match an anchor, by SPKI hash or exact DER bytes?
    pub fn matches(&self, cert_der: &[u8]) -> bool {
        let Ok(cert) = Certificate::from_der(cert_der) else {
            return false;
        };
        let Ok(h) = spki_hash_of(&cert) else {
            return false;
        };
        self.anchors
            .iter()
            .any(|a| a.spki_hash == h || a.der.as_slice() == cert_der)
    }

    /// Subject labels of all anchors matching `cert_der` (diagnostics).
    pub fn matched_names(&self, cert_der: &[u8]) -> Vec<&str> {
        let Ok(cert) = Certificate::from_der(cert_der) else {
            return Vec::new();
        };
        let Ok(h) = spki_hash_of(&cert) else {
            return Vec::new();
        };
        self.anchors
            .iter()
            .filter(|a| a.spki_hash == h || a.der.as_slice() == cert_der)
            .map(|a| a.name.as_str())
            .collect()
    }
}

/// Extract base64 bodies of `BEGIN CERTIFICATE` blocks, returning decoded DER.
fn pem_blocks(pem: &str) -> Vec<Vec<u8>> {
    use base64::Engine;
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    for line in pem.lines() {
        let t = line.trim();
        if t.starts_with("-----BEGIN") && t.ends_with("CERTIFICATE-----") {
            cur = Some(String::new());
        } else if t.starts_with("-----END") {
            if let Some(b64) = cur.take() {
                if let Ok(der) = base64::engine::general_purpose::STANDARD
                    .decode(b64.replace(['\r', '\n', ' '], ""))
                {
                    out.push(der);
                }
            }
        } else if let Some(b64) = cur.as_mut() {
            b64.push_str(t);
        }
    }
    out
}

// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/tests/fixtures/{}",
            env!("CARGO_MANIFEST_DIR"),
            name
        ))
        .expect("fixture")
    }

    #[test]
    fn anchor_from_der_matches_by_spki_and_der() {
        let root = fixture("chain_root.der");
        let inter = fixture("chain_inter.der");
        let store = TrustStore::from_cert_ders(&[&root]);
        assert!(store.matches(&root), "exact DER match");
        assert!(
            store.matches(&inter) == false,
            "unrelated cert must not match"
        );
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn garbage_cert_does_not_match() {
        let store = TrustStore::from_cert_ders(&[&fixture("chain_root.der")]);
        assert!(!store.matches(b"garbage"));
    }

    #[test]
    fn pem_round_trip_through_from_pem() {
        use base64::Engine;
        let root = fixture("chain_root.der");
        let b64 = base64::engine::general_purpose::STANDARD.encode(&root);
        let mut pem = String::from("-----BEGIN CERTIFICATE-----\n");
        for chunk in b64.as_bytes().chunks(64) {
            pem.push_str(std::str::from_utf8(chunk).expect("b64 is ascii"));
            pem.push('\n');
        }
        pem.push_str("-----END CERTIFICATE-----\n");
        let store = TrustStore::from_pem(&pem).expect("parse pem");
        assert_eq!(store.len(), 1);
        assert!(store.matches(&root));
    }

    #[test]
    fn pem_without_certs_is_error() {
        assert!(TrustStore::from_pem("-----BEGIN FOO-----\nAA==\n-----END FOO-----\n").is_err());
        assert!(TrustStore::from_pem("").is_err());
    }

    #[test]
    fn anchor_name_is_subject_string() {
        let root = fixture("chain_root.der");
        let a = TrustAnchor::from_cert_der(&root).expect("anchor");
        assert!(a.name.contains("PdfCore Test Root CA"), "name: {}", a.name);
    }

    #[cfg(feature = "trust-roots")]
    #[test]
    fn mozilla_bundle_loads() {
        let store = TrustStore::mozilla().expect("bundled cacert.pem parses");
        assert!(store.len() > 100, "mozilla bundle should have 100+ roots");
        // ISRG Root X1 must be in the bundle (Let's Encrypt's root).
        assert!(
            store.names().iter().any(|n| n.contains("ISRG Root X1")),
            "ISRG Root X1 missing from bundle"
        );
    }
}
