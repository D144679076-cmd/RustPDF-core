//! Error types for the PDF core library.
//!
//! Provides structured, descriptive error types with byte-offset context
//! to make debugging malformed PDFs straightforward.

/// The main error type for all PDF processing operations.
#[derive(Debug, thiserror::Error)]
pub enum PdfError {
    /// A lexer-level error encountered during tokenization.
    #[error("Lexer error at byte offset {offset}: {message}")]
    LexerError {
        /// Byte offset in the input where the error was detected.
        offset: usize,
        /// Human-readable description of what went wrong.
        message: String,
    },

    /// The input ended unexpectedly while parsing a token.
    #[error("Unexpected end of input at byte offset {offset}: expected {expected}")]
    UnexpectedEof {
        /// Byte offset where EOF was encountered.
        offset: usize,
        /// What the parser was expecting to find.
        expected: String,
    },

    /// An invalid or unrecognized token was encountered.
    #[error("Invalid token at byte offset {offset}: {detail}")]
    InvalidToken {
        /// Byte offset of the invalid token.
        offset: usize,
        /// Description of why the token is invalid.
        detail: String,
    },

    /// A stream filter is not supported by this implementation.
    #[error("Unsupported filter '/{name}' at byte offset {offset}")]
    UnsupportedFilter {
        /// Byte offset of the stream object.
        offset: usize,
        /// Filter name (e.g. "CCITTFaxDecode").
        name: String,
    },

    /// A filter failed to decode its input data.
    #[error("Filter decode error at byte offset {offset}: {message}")]
    FilterError {
        /// Byte offset of the stream object.
        offset: usize,
        /// Description of the decode failure.
        message: String,
    },

    /// The document or object is encrypted and cannot be read without a password.
    #[error("Document is encrypted at byte offset {offset}")]
    Encrypted {
        /// Byte offset where the encryption dictionary was found.
        offset: usize,
    },

    /// The PDF file header is missing or malformed (`%PDF-m.n` scan, §7.2).
    #[error("Missing or malformed PDF header near byte offset {offset}")]
    Header {
        /// Byte offset of the error: 0 when no `%PDF-` marker exists in the
        /// scan window, else the offset of the corrupt marker.
        offset: usize,
    },

    /// A serialization or write operation failed.
    #[error("Write error: {message}")]
    WriteError {
        /// Byte offset in the output where the failure occurred, or 0 when the
        /// failure is not tied to a position (the common case for write errors).
        offset: usize,
        /// Human-readable description of the write failure.
        message: String,
    },

    /// A structural constraint was violated during editing.
    #[error("Invalid structure: {message}")]
    InvalidStructure {
        /// Byte offset of the offending object in the source file, or 0 when the
        /// violation is not tied to a position (e.g. an API-level precondition).
        offset: usize,
        /// Description of the violated constraint.
        message: String,
    },

    /// A higher license tier is required to use this feature.
    ///
    /// The message names the lowest tier that unlocks the feature, for example
    /// `feature 'merge' requires a Pro license` or
    /// `feature 'encryption' requires an Enterprise license`.
    #[error(
        "feature '{feature}' requires {} {required} license",
        indefinite_article(required)
    )]
    LicenseRequired {
        /// Always 0: a tier check is not tied to a position in any input. Present
        /// so every `PdfError` variant carries a byte offset (R7).
        offset: usize,
        /// The name of the feature that requires a higher tier.
        feature: &'static str,
        /// Name of the lowest tier that unlocks the feature (`"Pro"` or `"Enterprise"`).
        required: &'static str,
    },

    /// A license key was rejected during validation or activation.
    ///
    /// The rendered message starts with a stable `[license:<code>]` token (see
    /// [`LicenseErrorKind::code`]) that the JS SDK maps to typed errors.
    #[error("[license:{}] {message}", kind.code())]
    License {
        /// Machine-readable rejection reason.
        kind: LicenseErrorKind,
        /// Byte offset into the decoded key where the problem was found
        /// (0 when the problem is not tied to a position).
        offset: usize,
        /// Human-readable description.
        message: String,
    },
}

/// Why a license key was rejected. Each variant has a stable [`code`](Self::code).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseErrorKind {
    /// Not base64url, truncated, or structurally invalid.
    Malformed,
    /// A pre-Ed25519 (v1, HMAC) key; no longer accepted.
    V1Format,
    /// The Ed25519 signature does not verify against the embedded public key.
    BadSignature,
    /// The key's expiry timestamp is in the past.
    Expired,
    /// The key is domain-locked and the current host is not in its list.
    WrongDomain,
    /// The key is domain-locked but the host name could not be determined.
    DomainUnavailable,
    /// A license is already active in this process.
    AlreadyActivated,
    /// This build embeds only the placeholder release key, so no key can verify.
    NoReleaseKey,
}

impl LicenseErrorKind {
    /// Stable machine-readable code used in error messages and by the JS SDK.
    pub fn code(self) -> &'static str {
        match self {
            LicenseErrorKind::Malformed => "malformed",
            LicenseErrorKind::V1Format => "v1_format",
            LicenseErrorKind::BadSignature => "bad_signature",
            LicenseErrorKind::Expired => "expired",
            LicenseErrorKind::WrongDomain => "wrong_domain",
            LicenseErrorKind::DomainUnavailable => "domain_unavailable",
            LicenseErrorKind::AlreadyActivated => "already_activated",
            LicenseErrorKind::NoReleaseKey => "no_release_key",
        }
    }
}

impl PdfError {
    /// Create a license-rejection error.
    pub fn license(kind: LicenseErrorKind, offset: usize, message: impl Into<String>) -> Self {
        PdfError::License {
            kind,
            offset,
            message: message.into(),
        }
    }

    /// Create a lexer error at the given offset with a descriptive message.
    pub fn lexer(offset: usize, message: impl Into<String>) -> Self {
        PdfError::LexerError {
            offset,
            message: message.into(),
        }
    }

    /// Create an unexpected-EOF error at the given offset.
    pub fn eof(offset: usize, expected: impl Into<String>) -> Self {
        PdfError::UnexpectedEof {
            offset,
            expected: expected.into(),
        }
    }

    /// Create an invalid-token error at the given offset.
    pub fn invalid_token(offset: usize, detail: impl Into<String>) -> Self {
        PdfError::InvalidToken {
            offset,
            detail: detail.into(),
        }
    }

    /// Create an unsupported-filter error.
    pub fn unsupported_filter(offset: usize, name: impl Into<String>) -> Self {
        PdfError::UnsupportedFilter {
            offset,
            name: name.into(),
        }
    }

    /// Create a filter-decode error.
    pub fn filter_error(offset: usize, message: impl Into<String>) -> Self {
        PdfError::FilterError {
            offset,
            message: message.into(),
        }
    }

    /// Create a write/serialization error (byte offset 0: not tied to a position).
    pub fn write_error(message: impl Into<String>) -> Self {
        PdfError::WriteError {
            offset: 0,
            message: message.into(),
        }
    }

    /// Create an invalid-structure error (byte offset 0: not tied to a position).
    pub fn invalid_structure(message: impl Into<String>) -> Self {
        PdfError::InvalidStructure {
            offset: 0,
            message: message.into(),
        }
    }
}

/// Convenience alias used throughout the crate.
pub type Result<T> = std::result::Result<T, PdfError>;

/// `"an"` before a vowel sound, otherwise `"a"` (used in license-tier messages).
fn indefinite_article(word: &str) -> &'static str {
    match word.chars().next() {
        Some('A' | 'E' | 'I' | 'O' | 'U' | 'a' | 'e' | 'i' | 'o' | 'u') => "an",
        _ => "a",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positionless_variants_carry_zero_offset_and_stable_display() {
        match PdfError::write_error("x") {
            PdfError::WriteError { offset, .. } => assert_eq!(offset, 0),
            other => panic!("unexpected {other:?}"),
        }
        match PdfError::invalid_structure("y") {
            PdfError::InvalidStructure { offset, .. } => assert_eq!(offset, 0),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(PdfError::write_error("x").to_string(), "Write error: x");
        assert_eq!(
            PdfError::invalid_structure("y").to_string(),
            "Invalid structure: y"
        );
        let e = PdfError::LicenseRequired {
            offset: 0,
            feature: "merge",
            required: "Pro",
        };
        assert_eq!(e.to_string(), "feature 'merge' requires a Pro license");
    }
}
