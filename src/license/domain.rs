//! Domain-lock helpers: pattern validation, hostname matching, and (WASM only)
//! reading the current page's hostname.
//!
//! Matching rules (pure functions, host-independent):
//! * case-insensitive; a trailing `.` and a `:port` suffix on the host are ignored;
//! * `example.com` matches exactly that host only;
//! * `*.example.com` matches any subdomain at any depth (`a.example.com`,
//!   `a.b.example.com`) but **not** the bare `example.com` and **not**
//!   look-alikes such as `evil-example.com` -- list both entries to cover both;
//! * `localhost` is not special: dev keys must list it explicitly.
//!
//! This is a client-side deterrent against casually copying a key to another
//! site. The check runs in the visitor's browser and can be patched out; it is
//! not DRM.

/// Normalise a host for comparison: lowercase, drop `:port`, drop trailing dot.
pub(super) fn normalize_host(host: &str) -> String {
    let h = host.trim().to_ascii_lowercase();
    // A single ':' means host:port (IPv6 literals contain several and are
    // never valid domain patterns, so they simply fail to match).
    let h = match (h.find(':'), h.rfind(':')) {
        (Some(a), Some(b)) if a == b => h[..a].to_string(),
        _ => h,
    };
    h.trim_end_matches('.').to_string()
}

/// True when `p` is a legal domain pattern: lowercase `[a-z0-9.-]` labels,
/// optionally prefixed by `*.`, 1..=253 bytes, no empty labels.
pub(super) fn is_valid_domain_pattern(p: &str) -> bool {
    let body = p.strip_prefix("*.").unwrap_or(p);
    if p.is_empty() || p.len() > 253 || body.is_empty() {
        return false;
    }
    body.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    })
}

/// True when `host` is allowed by at least one pattern in `patterns`.
/// An empty list means "unrestricted" and always matches.
pub(super) fn host_matches_any(patterns: &[String], host: &str) -> bool {
    if patterns.is_empty() {
        return true;
    }
    let host = normalize_host(host);
    if host.is_empty() {
        return false;
    }
    patterns.iter().any(|p| match p.strip_prefix("*.") {
        Some(suffix) => host
            .strip_suffix(suffix)
            .is_some_and(|rest| rest.len() > 1 && rest.ends_with('.')),
        None => *p == host,
    })
}

/// Best-effort current hostname on WASM (`window.location.hostname`, or
/// `self.location.hostname` in workers). `None` when unavailable.
#[cfg(all(
    target_arch = "wasm32",
    any(feature = "wasm-core", feature = "js-actions")
))]
pub(super) fn current_hostname() -> Option<String> {
    use js_sys::Reflect;
    use wasm_bindgen::JsValue;
    // `globalThis` is `Window` on the main thread and `WorkerGlobalScope` in
    // workers; both expose `.location.hostname`, so no `web-sys` is needed.
    let global = js_sys::global();
    let loc = Reflect::get(&global, &JsValue::from_str("location")).ok()?;
    if loc.is_undefined() || loc.is_null() {
        return None;
    }
    Reflect::get(&loc, &JsValue::from_str("hostname"))
        .ok()?
        .as_string()
        .filter(|h| !h.is_empty())
}

/// WASM without a JS bridge (`crypto` only): hostname cannot be read.
#[cfg(all(
    target_arch = "wasm32",
    not(any(feature = "wasm-core", feature = "js-actions"))
))]
pub(super) fn current_hostname() -> Option<String> {
    None
}

/// Native builds never enforce domains.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn current_hostname() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pats(p: &[&str]) -> Vec<String> {
        p.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn empty_list_is_unrestricted() {
        assert!(host_matches_any(&[], "anything.example"));
    }

    #[test]
    fn exact_match_and_case_insensitive() {
        let p = pats(&["app.example.com"]);
        assert!(host_matches_any(&p, "app.example.com"));
        assert!(host_matches_any(&p, "APP.Example.COM"));
        assert!(!host_matches_any(&p, "other.example.com"));
        assert!(!host_matches_any(&p, "example.com"));
    }

    #[test]
    fn port_and_trailing_dot_ignored() {
        let p = pats(&["localhost"]);
        assert!(host_matches_any(&p, "localhost:5173"));
        assert!(host_matches_any(&p, "localhost."));
    }

    #[test]
    fn wildcard_matches_subdomains_at_any_depth() {
        let p = pats(&["*.example.com"]);
        assert!(host_matches_any(&p, "a.example.com"));
        assert!(host_matches_any(&p, "a.b.example.com"));
        assert!(host_matches_any(&p, "A.EXAMPLE.COM:8443"));
    }

    #[test]
    fn wildcard_does_not_match_bare_domain() {
        // Documented behaviour: list `example.com` too to cover the apex.
        assert!(!host_matches_any(&pats(&["*.example.com"]), "example.com"));
        assert!(host_matches_any(
            &pats(&["example.com", "*.example.com"]),
            "example.com"
        ));
    }

    #[test]
    fn wildcard_rejects_lookalikes() {
        let p = pats(&["*.example.com"]);
        assert!(!host_matches_any(&p, "evil-example.com"));
        assert!(!host_matches_any(&p, "example.com.evil.org"));
        assert!(!host_matches_any(&p, ".example.com"));
        assert!(!host_matches_any(&p, "xexample.com"));
    }

    #[test]
    fn empty_host_never_matches_locked_key() {
        assert!(!host_matches_any(&pats(&["a.com"]), ""));
        assert!(!host_matches_any(&pats(&["a.com"]), ":80"));
    }

    #[test]
    fn pattern_validation() {
        for ok in ["a.com", "*.a.com", "localhost", "x-y.z1.io"] {
            assert!(is_valid_domain_pattern(ok), "{ok}");
        }
        for bad in [
            "",
            "*.",
            "*",
            "A.com",
            "a..com",
            "-a.com",
            "a b.com",
            "a.com/",
            "*.*.a.com",
            ".a.com",
        ] {
            assert!(!is_valid_domain_pattern(bad), "{bad}");
        }
    }
}
