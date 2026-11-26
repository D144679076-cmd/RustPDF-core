//! License key v2 wire format: decoding of the signed payload.
//!
//! ```text
//! offset  size   field
//! 0       4      magic "PDL" + version byte 0x02
//! 4       1      tier: 0=Free, 1=Pro, 2=Enterprise
//! 5       8      expiry Unix timestamp, u64 big-endian (0 = perpetual)
//! 13      1      licensee length L (0..=64)
//! 14      L      licensee, UTF-8
//! 14+L    1      domain count N (0..=16)
//! ..      N x    domain: length byte (1..=253) + lowercase ASCII hostname,
//!                exact (`app.example.com`) or wildcard (`*.example.com`)
//! ..      64     Ed25519 signature over every preceding byte
//! ```
//!
//! The whole key is base64url (no padding). Signature verification happens in
//! the parent module *before* the payload is trusted; this module only parses.

use super::domain::is_valid_domain_pattern;
use super::Tier;
use crate::error::{LicenseErrorKind, PdfError, Result};

/// Magic prefix of a v2 key: ASCII "PDL" followed by version byte 2.
pub(super) const MAGIC: [u8; 4] = [b'P', b'D', b'L', 2];
/// Length of the trailing Ed25519 signature.
pub(super) const SIG_LEN: usize = 64;
/// Maximum licensee length in bytes.
pub(super) const MAX_LICENSEE: usize = 64;
/// Maximum number of domain patterns in one key.
pub(super) const MAX_DOMAINS: usize = 16;
/// Smallest possible v2 key: header + empty licensee + zero domains + signature.
pub(super) const MIN_KEY_LEN: usize = 4 + 1 + 8 + 1 + 1 + SIG_LEN;

/// Decoded, *unverified* payload of a v2 key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Payload {
    /// Tier granted by the key.
    pub tier: Tier,
    /// Expiry Unix timestamp, `None` when perpetual.
    pub expiry: Option<u64>,
    /// Licensee name.
    pub licensee: String,
    /// Lowercase domain patterns; empty means unrestricted.
    pub domains: Vec<String>,
}

fn malformed(offset: usize, msg: &str) -> PdfError {
    PdfError::license(LicenseErrorKind::Malformed, offset, msg)
}

/// True when `bytes` look like a retired v1 (HMAC, 105-byte) key.
///
/// v1 keys were exactly 105 bytes with a tier byte (0..=2) first; the v2 magic
/// starts with `'P'`, so the two never collide. Used only to give a clear error.
pub(super) fn is_v1_key(bytes: &[u8]) -> bool {
    bytes.len() == 105 && bytes[0] <= 2
}

/// Parse the signed portion of a v2 key (everything before the signature).
///
/// Returns [`LicenseErrorKind::Malformed`] with the byte offset of the problem
/// for a bad magic, unknown tier, truncation, invalid UTF-8, a bad domain
/// pattern or trailing bytes.
pub(super) fn parse_payload(b: &[u8]) -> Result<Payload> {
    if b.len() < 4 || b[0..4] != MAGIC {
        return Err(malformed(0, "bad license key magic/version"));
    }
    let tier = match b.get(4) {
        Some(0) => Tier::Free,
        Some(1) => Tier::Pro,
        Some(2) => Tier::Enterprise,
        Some(_) => return Err(malformed(4, "unknown tier byte")),
        None => return Err(malformed(4, "license key truncated")),
    };
    let exp_bytes: [u8; 8] = b
        .get(5..13)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| malformed(5, "license key truncated"))?;
    let expiry_raw = u64::from_be_bytes(exp_bytes);
    let expiry = (expiry_raw != 0).then_some(expiry_raw);

    let mut pos = 13;
    let name_len = *b
        .get(pos)
        .ok_or_else(|| malformed(pos, "license key truncated"))? as usize;
    pos += 1;
    if name_len > MAX_LICENSEE {
        return Err(malformed(pos - 1, "licensee name too long"));
    }
    let name = b
        .get(pos..pos + name_len)
        .ok_or_else(|| malformed(pos, "license key truncated"))?;
    let licensee = std::str::from_utf8(name)
        .map_err(|_| malformed(pos, "licensee is not valid UTF-8"))?
        .to_string();
    pos += name_len;

    let count = *b
        .get(pos)
        .ok_or_else(|| malformed(pos, "license key truncated"))? as usize;
    pos += 1;
    if count > MAX_DOMAINS {
        return Err(malformed(pos - 1, "too many domains"));
    }
    let mut domains = Vec::with_capacity(count);
    for _ in 0..count {
        let len = *b
            .get(pos)
            .ok_or_else(|| malformed(pos, "license key truncated"))? as usize;
        pos += 1;
        let raw = b
            .get(pos..pos + len)
            .ok_or_else(|| malformed(pos, "license key truncated"))?;
        let d =
            std::str::from_utf8(raw).map_err(|_| malformed(pos, "domain is not valid UTF-8"))?;
        if !is_valid_domain_pattern(d) {
            return Err(malformed(pos, "invalid domain pattern in license key"));
        }
        domains.push(d.to_string());
        pos += len;
    }
    if pos != b.len() {
        return Err(malformed(pos, "trailing bytes after license payload"));
    }
    Ok(Payload {
        tier,
        expiry,
        licensee,
        domains,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Vec<u8> {
        let mut v = MAGIC.to_vec();
        v.push(1);
        v.extend_from_slice(&0u64.to_be_bytes());
        v.push(4);
        v.extend_from_slice(b"Acme");
        v.push(0);
        v
    }

    #[test]
    fn parse_payload_happy_path() {
        let mut b = base();
        let n = b.len() - 1;
        b[n] = 2;
        for d in ["a.com", "*.b.org"] {
            b.push(d.len() as u8);
            b.extend_from_slice(d.as_bytes());
        }
        let p = parse_payload(&b).unwrap();
        assert_eq!(p.tier, Tier::Pro);
        assert_eq!(p.expiry, None);
        assert_eq!(p.licensee, "Acme");
        assert_eq!(p.domains, vec!["a.com", "*.b.org"]);
    }

    #[test]
    fn parse_payload_rejects_bad_magic() {
        let mut b = base();
        b[3] = 9;
        assert!(parse_payload(&b).is_err());
        assert!(parse_payload(&[]).is_err());
    }

    #[test]
    fn parse_payload_rejects_unknown_tier() {
        let mut b = base();
        b[4] = 3;
        assert!(matches!(
            parse_payload(&b),
            Err(PdfError::License { offset: 4, .. })
        ));
    }

    #[test]
    fn parse_payload_rejects_truncation_everywhere() {
        let b = base();
        for cut in 0..b.len() {
            assert!(parse_payload(&b[..cut]).is_err(), "cut at {cut}");
        }
    }

    #[test]
    fn parse_payload_rejects_trailing_bytes() {
        let mut b = base();
        b.push(0);
        assert!(parse_payload(&b).is_err());
    }

    #[test]
    fn parse_payload_rejects_invalid_utf8_licensee() {
        let mut b = base();
        b[14] = 0xff;
        assert!(parse_payload(&b).is_err());
    }

    #[test]
    fn parse_payload_rejects_oversized_licensee() {
        let mut b = base();
        b[13] = 65;
        assert!(parse_payload(&b).is_err());
    }

    #[test]
    fn parse_payload_rejects_bad_domain_and_too_many() {
        let mut b = base();
        let n = b.len() - 1;
        b[n] = 1;
        b.push(4);
        b.extend_from_slice(b"a b.");
        assert!(parse_payload(&b).is_err());

        let mut b = base();
        let n = b.len() - 1;
        b[n] = 17;
        assert!(parse_payload(&b).is_err());
    }

    #[test]
    fn v1_detector_matches_only_v1_shape() {
        let mut v1 = vec![1u8; 105];
        assert!(is_v1_key(&v1));
        v1[0] = b'P';
        assert!(!is_v1_key(&v1));
        assert!(!is_v1_key(&[1u8; 104]));
    }
}
