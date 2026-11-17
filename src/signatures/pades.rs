//! PAdES baseline profile layer (ETSI EN 319 142-1).
//!
//! Profiles are *derived*, not claimed: the verifier inspects what a
//! signature actually carries (trusted timestamp, revocation material,
//! archive/document timestamps) and reports the effective level — a
//! B-T document whose timestamp token does not verify is reported B-B,
//! never B-T.
//!
//! - **B-B** — baseline CMS signature (RFC 5652).
//! - **B-T** — B-B + an RFC 3161 content timestamp embedded as a signed
//!   attribute (§B.2), whose token verifies offline.
//! - **B-LT** — B-T + revocation material embedded in the document (DSS /
//!   CMS CRL-OCSP pools) so validation stays possible after the signer's
//!   certs expire.
//! - **B-LTA** — B-LT + archive timestamps (recurring DocTimeStamps covering
//!   the whole file) so the validation material itself stays timestamped.
//!
//! DocTimeStamp (ETSI EN 319 142-1 §4.3 / PAdES Part 4): a signature field
//! whose `/SubFilter` is `ETSI.RFC3161` and whose `/Contents` is a raw RFC
//! 3161 TimeStampToken over the `/ByteRange` digest — no signer key, no
//! SignerInfo-style CMS of our own; the token *is* the signed content.

use std::fmt;

/// PAdES baseline profile level detected for a signature.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PadesLevel {
    /// B-B — baseline CMS signature only.
    #[default]
    Bb,
    /// B-T — B-B + a verifying RFC 3161 content timestamp.
    Bt,
    /// B-LT — B-T + embedded revocation material (DSS/CMS pools).
    Blt,
    /// B-LTA — B-LT + at least one archive (document) timestamp.
    Blta,
}

impl fmt::Display for PadesLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PadesLevel::Bb => write!(f, "B-B"),
            PadesLevel::Bt => write!(f, "B-T"),
            PadesLevel::Blt => write!(f, "B-LT"),
            PadesLevel::Blta => write!(f, "B-LTA"),
        }
    }
}

/// PAdES DocTimeStamp `/SubFilter` value (ETSI EN 319 142-1 §A.2 / Part 4).
pub const SUBFILTER_ETSI_RFC3161: &str = "ETSI.RFC3161";

/// Derive the effective PAdES level from what a verified signature carries.
///
/// `has_trusted_timestamp` — the embedded content timestamp token exists and
/// verifies offline. `has_revocation_material` — a CRL/OCSP verdict was
/// reached from *embedded* material (DSS pools, CMS `[1]`, VRI). Derived
/// levels only ever go up to what the material actually proves: anything
/// less reports the lower level (downgrade detection).
pub fn detect_level(has_trusted_timestamp: bool, has_revocation_material: bool) -> PadesLevel {
    match (has_trusted_timestamp, has_revocation_material) {
        (true, true) => PadesLevel::Blt,
        (true, false) => PadesLevel::Bt,
        (false, _) => PadesLevel::Bb,
    }
}

/// B-LTA = B-LT + archive timestamps. An archive timestamp upgrades a
/// signature only when its own material already reaches B-LT — an archive
/// timestamp over a B-B/B-T signature does not manufacture revocation
/// material, so the level stays where the signature's own evidence puts it.
pub fn upgrade_with_archive_timestamp(level: PadesLevel) -> PadesLevel {
    match level {
        PadesLevel::Blt => PadesLevel::Blta,
        other => other,
    }
}

// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_detection_matrix() {
        assert_eq!(detect_level(false, false), PadesLevel::Bb);
        assert_eq!(detect_level(false, true), PadesLevel::Bb);
        assert_eq!(detect_level(true, false), PadesLevel::Bt);
        assert_eq!(detect_level(true, true), PadesLevel::Blt);
    }

    #[test]
    fn archive_upgrade_only_from_blt() {
        assert_eq!(
            upgrade_with_archive_timestamp(PadesLevel::Blt),
            PadesLevel::Blta
        );
        // No upgrade without B-LT material — downgrade rule preserved.
        assert_eq!(
            upgrade_with_archive_timestamp(PadesLevel::Bb),
            PadesLevel::Bb
        );
        assert_eq!(
            upgrade_with_archive_timestamp(PadesLevel::Bt),
            PadesLevel::Bt
        );
        assert_eq!(
            upgrade_with_archive_timestamp(PadesLevel::Blta),
            PadesLevel::Blta
        );
    }

    #[test]
    fn display_uses_standard_names() {
        assert_eq!(PadesLevel::Bb.to_string(), "B-B");
        assert_eq!(PadesLevel::Bt.to_string(), "B-T");
        assert_eq!(PadesLevel::Blt.to_string(), "B-LT");
        assert_eq!(PadesLevel::Blta.to_string(), "B-LTA");
    }
}
