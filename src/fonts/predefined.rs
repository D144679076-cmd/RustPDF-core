//! Adobe predefined CID CMaps (`Adobe-GB1-4`, `UniGB-UCS2-H`, `GBK-EUC-H`, …).
//!
//! Bundles the 71 CMap resource files mirrored in MuPDF's `resources/cmaps`
//! (gzip-compressed Adobe PostScript text, ~780 KB total) and resolves them
//! into [`PredefinedCMap`] lookup structures. A Type0 font whose `/Encoding`
//! names one of these CMaps but does not embed it can then decode its codes:
//!
//! - code → CID via the CMap's `cidchar`/`cidrange`/`notdefrange` entries,
//!   following `usecmap` chains (e.g. `UniGB-UCS2-H` → `UniGB-X`),
//! - CID → Unicode via the matching `Adobe-<Ordering>-UCS2` collection CMap
//!   (or, for `Uni*-UCS2`/`Uni*-UTF16` CMaps whose codes are themselves
//!   Unicode, by inverting their own CID mapping).
//!
//! Gated behind the `cmaps` feature (included by `render` and
//! `wasm-viewer`); with the feature off, [`resolve`] returns `None` and the
//! interpreter keeps its raw-code fallback.

use std::collections::HashMap;
use std::sync::Arc;
#[cfg(feature = "cmaps")]
use std::sync::{Mutex, OnceLock};

use super::cmap::{bytes_to_u32, CMap};

/// A resolved predefined CMap: merged CID mapping + code→Unicode table.
pub struct PredefinedCMap {
    /// Merged CMap (own entries override `usecmap` base entries).
    cmap: CMap,
    /// code → Unicode, keyed by the code as it appears in the stream:
    /// - `Uni*-UCS2`/`Uni*-UTF16` CMaps: codes are Unicode codepoints,
    ///   so the table comes from their own (merged) CID map,
    /// - `Adobe-*-UCS2` collection CMaps: codes are CIDs, mapped directly
    ///   by the file's `bfchar`/`bfrange` entries,
    /// - encoding CMaps (`GB-EUC-H`, `RKSJ`, …): codes go through the CMap's
    ///   CID mapping into the matching collection CMap's Unicode table.
    unicode_by_code: HashMap<u32, String>,
}

impl PredefinedCMap {
    /// CID for a character code (0 = .notdef when unmapped).
    pub fn cid(&self, code: u32) -> u32 {
        self.cmap.cid(code)
    }

    /// Number of bytes a code starting with `first_byte` occupies.
    pub fn code_length(&self, first_byte: u8) -> u8 {
        self.cmap.code_length(first_byte)
    }

    /// Unicode string for a single character code, if mapped.
    pub fn unicode_of_code(&self, code: u32) -> Option<&str> {
        self.unicode_by_code.get(&code).map(String::as_str)
    }

    /// Decode a text-showing string: split into codespace-sized codes, then
    /// look each code up in the Unicode table. Unmapped codes are skipped
    /// (never emitted as raw garbage).
    pub fn decode_text(&self, bytes: &[u8]) -> String {
        let mut out = String::new();
        let mut i = 0;
        while i < bytes.len() {
            let len = self.cmap.code_length(bytes[i]) as usize;
            if len == 0 || i + len > bytes.len() {
                break;
            }
            let code = bytes_to_u32(&bytes[i..i + len]);
            i += len;
            if let Some(s) = self.unicode_by_code.get(&code) {
                out.push_str(s);
            }
        }
        out
    }
}

/// Resolve a predefined CMap by name (`Adobe-GB1-4`, `UniJIS-UCS2-H`, …).
///
/// Returns `None` for unknown names (including versioned names like
/// `Adobe-GB1-4` whose supplement-specific file MuPDF does not bundle —
/// those fall back to the raw-code path). Results are cached process-wide.
#[cfg(feature = "cmaps")]
pub fn resolve(name: &str) -> Option<Arc<PredefinedCMap>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<PredefinedCMap>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().ok()?.get(name) {
        return Some(Arc::clone(hit));
    }
    let resolved = Arc::new(build(name)?);
    if let Ok(mut cache) = cache.lock() {
        cache.insert(name.to_string(), Arc::clone(&resolved));
    }
    Some(resolved)
}

/// Feature-off stub: no predefined CMaps are bundled, so resolution always
/// fails and the interpreter keeps its raw-code fallback.
#[cfg(not(feature = "cmaps"))]
pub fn resolve(_name: &str) -> Option<Arc<PredefinedCMap>> {
    None
}

/// Build (parse + merge + invert) a predefined CMap. Feature-gated body.
#[cfg(feature = "cmaps")]
fn build(name: &str) -> Option<PredefinedCMap> {
    // Identity-H/V are handled natively by the interpreter (raw 2-byte
    // codes); MuPDF bundles stub files for them that would decode nothing.
    if name == "Identity-H" || name == "Identity-V" {
        return None;
    }

    // Walk the usecmap chain: requested file first, base files last.
    let mut chain: Vec<(String, CMap)> = Vec::new();
    let mut current = name.to_string();
    for _ in 0..4 {
        let cmap = load_cmap(&current)?;
        let next = cmap.usecmap().map(str::to_string);
        chain.push((current.clone(), cmap));
        match next {
            Some(n) => current = n,
            None => break,
        }
    }

    // Merge base-first so derived entries override.
    let mut merged = CMap::new();
    for (_, cmap) in chain.iter().rev() {
        merge_cmap(&mut merged, cmap);
    }

    // Code spaces: the requested file's own ranges define the code layout;
    // fall back to the base's when the requested file has none.
    let own_spaces = chain
        .first()
        .map(|(_, c)| c.code_spaces_snapshot())
        .unwrap_or_default();
    let mut cmap = std::mem::take(&mut merged);
    if !own_spaces.is_empty() {
        cmap.set_code_spaces(own_spaces);
    }

    let unicode_by_code = build_unicode_table(name, &chain, &cmap);

    Some(PredefinedCMap {
        cmap,
        unicode_by_code,
    })
}

/// Decompress + parse one bundled CMap file.
#[cfg(feature = "cmaps")]
fn load_cmap(name: &str) -> Option<CMap> {
    use std::io::Read;

    let gz: &[u8] = super::predefined_registry::CMAP_FILES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, bytes)| *bytes)?;
    let mut raw = Vec::new();
    flate2::read::GzDecoder::new(gz)
        .read_to_end(&mut raw)
        .ok()?;
    CMap::parse(&raw).ok()
}

/// Copy-merge `src` entries into `dst` (dst's existing entries win for the
/// char map; CID map entries inserted later win).
#[cfg(feature = "cmaps")]
fn merge_cmap(dst: &mut CMap, src: &CMap) {
    dst.extend_from(src);
}

/// Code→Unicode strategy, keyed by the code as it appears in the stream:
/// - `Uni*-UCS2`/`Uni*-UTF16` files map *Unicode codepoints* to CIDs — the
///   codes themselves are the Unicode values.
/// - `Adobe-*-UCS2` collection files map CIDs to Unicode directly, and
///   (codespace `<0000> <FFFF>`) the CID *is* the code.
/// - everything else maps *encoding codes* to CIDs — chain through the CID
///   map into the collection's `Adobe-<Ordering>-UCS2` Unicode table.
#[cfg(feature = "cmaps")]
fn build_unicode_table(
    name: &str,
    chain: &[(String, CMap)],
    merged: &CMap,
) -> HashMap<u32, String> {
    let uni_ucs2 = name.starts_with("Uni") && (name.contains("-UCS2") || name.contains("-UTF16"));
    if uni_ucs2 {
        // Code IS the Unicode codepoint (later derived entries already won
        // in `merged`); strings straight from the codepoints.
        let mut out = HashMap::with_capacity(merged.cid_map_len());
        for (&code, _) in merged.cid_map_entries() {
            if let Some(ch) = char::from_u32(code) {
                out.insert(code, ch.to_string());
            }
        }
        return out;
    }
    if name.starts_with("Adobe-") && name.ends_with("-UCS2") {
        // Collection file: char map keys are CIDs, and with the full
        // <0000> <FFFF> code space the CID equals the code.
        return merged.cid_to_unicode_snapshot();
    }
    // Encoding file: CID → Unicode via the collection for its ordering.
    let Some(ordering) = chain
        .iter()
        .find_map(|(_, c)| c.ordering().map(str::to_string))
    else {
        return HashMap::new();
    };
    let Some(collection) = load_cmap(&format!("Adobe-{ordering}-UCS2")) else {
        return HashMap::new();
    };
    let cid_uni = collection.cid_to_unicode_snapshot();
    let mut out = HashMap::with_capacity(cid_uni.len());
    for (&code, &cid) in merged.cid_map_entries() {
        if let Some(uni) = cid_uni.get(&cid) {
            out.insert(code, uni.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(feature = "cmaps")]
    fn resolves_encoding_file_cid_lookup() {
        // GB-EUC-H: <A1A1> → CID 96, <21> → CID 814 (from its cidrange).
        let pcm = resolve("GB-EUC-H").expect("GB-EUC-H bundled");
        assert_eq!(pcm.cid(0xA1A1), 96);
        assert_eq!(pcm.cid(0x21), 814);
        assert_eq!(pcm.cid(0x00), 7716, "notdefrange");
        // 1-byte codespace for <00>-<80>, 2-byte for <A1A1>-<FEFE>.
        assert_eq!(pcm.code_length(0x21), 1);
        assert_eq!(pcm.code_length(0xA1), 2);
    }

    #[test]
    #[cfg(feature = "cmaps")]
    fn unigb_ucs2_inverts_own_cid_map() {
        // UniGB-UCS2-H codes are Unicode: <3127> → CID 734 (own cidchar),
        // plus the full UniGB-X base (e.g. U+0391 → CID 525).
        let pcm = resolve("UniGB-UCS2-H").expect("bundled");
        assert_eq!(pcm.cid(0x3127), 734);
        assert_eq!(pcm.cid(0x0391), 525, "base UniGB-X entry merged");
        // Inverted CID→Unicode: CID 734 ↔ U+3127, CID 525 ↔ U+0391.
        assert_eq!(pcm.decode_text(&[0x31, 0x27]), "\u{3127}");
        assert_eq!(pcm.decode_text(&[0x03, 0x91]), "\u{0391}");
    }

    #[test]
    #[cfg(feature = "cmaps")]
    fn collection_ucs2_maps_cid_to_unicode() {
        // Adobe-GB1-UCS2: bfrange <0001> <005f> <0020> → CID 1..0x5f map to
        // U+0020..U+007E; bfchar <0063> → U+00B7.
        let pcm = resolve("Adobe-GB1-UCS2").expect("bundled");
        assert_eq!(pcm.decode_text(&[0x00, 0x01]), "\u{0020}");
        assert_eq!(pcm.decode_text(&[0x00, 0x5f]), "\u{007e}");
        assert_eq!(pcm.decode_text(&[0x00, 0x63]), "\u{00b7}");
    }

    #[test]
    #[cfg(feature = "cmaps")]
    fn usecmap_chain_via_intermediate() {
        // GBK2K-V → GBK2K-H → GBK-X: chain depth 2 resolves.
        let pcm = resolve("GBK2K-V").expect("bundled");
        assert!(pcm.code_length(0x81) >= 1, "codespaces inherited");
    }

    #[test]
    fn versioned_names_unavailable() {
        // Supplement-specific names are not bundled → None → caller falls
        // back to the raw-code path.
        assert!(resolve("Adobe-GB1-4").is_none());
        assert!(resolve("Adobe-Japan1-6").is_none());
        assert!(resolve("NoSuchCMap").is_none());
    }

    #[test]
    fn identity_always_unavailable() {
        // Identity-H/V are handled natively by the interpreter, never through
        // the predefined table.
        assert!(resolve("Identity-H").is_none());
    }
}
