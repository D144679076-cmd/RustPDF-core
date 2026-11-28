//! Font fallback resolution for the render pipeline.
//!
//! Resolves font bytes in three tiers:
//!
//! 1. **`RuntimeFontRegistry`** — fonts registered at runtime (used by WASM JS host).
//! 2. **`EmbeddedFontResolver`** — Liberation / DejaVu fonts compiled in via
//!    `include_bytes!`; covers all 14 Standard PDF fonts, always available.
//! 3. **`DirectoryFontResolver`** — native-only; walks a `core-fonts` directory and
//!    serves any of the 186 available TTF/OTF files.

use std::collections::HashMap;
use std::sync::OnceLock;

// ─── Public trait ─────────────────────────────────────────────────────────────

/// Resolves a font name to its raw TTF/OTF bytes.
///
/// Implementations must be `Send + Sync` so they can be stored in `PageRenderer`.
pub trait FontResolver: Send + Sync {
    /// Return raw TTF/OTF bytes for `name`, or `None` if the font is unknown.
    ///
    /// `bold` and `italic` are style hints derived from the font name; implementations
    /// may use or ignore them depending on their lookup strategy.
    fn resolve(&self, name: &str, bold: bool, italic: bool) -> Option<Vec<u8>>;
}

// ─── RuntimeFontRegistry ─────────────────────────────────────────────────────

thread_local! {
    static FONT_REGISTRY: std::cell::RefCell<HashMap<String, Vec<u8>>> =
        std::cell::RefCell::new(HashMap::new());
}

/// Register a font by name so it is available to any [`FontResolver`] in this thread.
///
/// Intended for WASM callers that inject fonts from the JS host at runtime.
pub fn register_font(name: String, data: Vec<u8>) {
    FONT_REGISTRY.with(|r| r.borrow_mut().insert(name.to_lowercase(), data));
}

fn lookup_registered(name: &str) -> Option<Vec<u8>> {
    FONT_REGISTRY.with(|r| r.borrow().get(&name.to_lowercase()).cloned())
}

/// WASM export: register a font from the JS host.
///
/// Called from JavaScript as:
/// ```js
/// const fontBytes = new Uint8Array(await fetch('/fonts/NotoSans.ttf').then(r => r.arrayBuffer()));
/// const nameBytes = new TextEncoder().encode('NotoSans');
/// const namePtr = module._malloc(nameBytes.length);
/// const dataPtr = module._malloc(fontBytes.length);
/// module.HEAPU8.set(nameBytes, namePtr);
/// module.HEAPU8.set(fontBytes, dataPtr);
/// module._pdf_register_font(namePtr, nameBytes.length, dataPtr, fontBytes.length);
/// module._free(namePtr); module._free(dataPtr);
/// ```
///
/// # Safety
///
/// `name_ptr` and `data_ptr` must each point to a readable region of at least
/// `name_len` / `data_len` bytes that stays valid for the duration of the call.
/// The bytes are copied immediately, so the caller may free both regions once
/// this function returns. Passing a null or dangling pointer, or a length
/// exceeding the actual allocation, is undefined behaviour.
#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub unsafe extern "C" fn pdf_register_font(
    name_ptr: *const u8,
    name_len: usize,
    data_ptr: *const u8,
    data_len: usize,
) {
    // SAFETY: JS caller guarantees both pointers are valid and their respective
    // lengths are accurate. Both regions must remain valid for the duration of
    // this call; we copy immediately so no lifetime escapes.
    let name = match std::str::from_utf8(std::slice::from_raw_parts(name_ptr, name_len)) {
        Ok(s) => s.to_string(),
        Err(_) => return,
    };
    let data = std::slice::from_raw_parts(data_ptr, data_len).to_vec();
    register_font(name, data);
}

// ─── Embedded font data (Liberation + DejaVu) ─────────────────────────────────
//
// The faces are embedded as two brotli bundles (see `scripts/compress-fonts.mjs`):
// all 12 Liberation faces in one stream, so they compress against each other as well
// as the raw TTFs do under transfer-level brotli, and DejaVu Sans on its own (only
// needed as a fallback). Each bundle is inflated lazily, once, on first use. Payload layout
// before compression: `u32le count | count x u32le length | face bytes ...`.

/// Inflated bundle payload plus the `(start, end)` byte range of each face.
type InflatedBundle = (Vec<u8>, Vec<(usize, usize)>);

/// One brotli-compressed font bundle that is inflated at most once.
struct FontBundle {
    compressed: &'static [u8],
    cell: OnceLock<Option<InflatedBundle>>,
}

impl FontBundle {
    const fn new(compressed: &'static [u8]) -> Self {
        Self {
            compressed,
            cell: OnceLock::new(),
        }
    }

    /// Inflates the bundle and indexes its faces; `None` if the blob is corrupt.
    fn inflate(&self) -> Option<InflatedBundle> {
        let mut payload = Vec::new();
        if let Err(e) = brotli_decompressor::BrotliDecompress(&mut &*self.compressed, &mut payload)
        {
            log::warn!("bundled font bundle failed to inflate: {e}");
            return None;
        }
        let word = |at: usize| -> Option<usize> {
            let b = payload.get(at..at.checked_add(4)?)?;
            Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
        };
        let count = word(0)?;
        let mut start = count.checked_mul(4)?.checked_add(4)?;
        let mut ranges = Vec::with_capacity(count);
        for i in 0..count {
            let len = word(4 + 4 * i)?;
            let end = start.checked_add(len)?;
            if end > payload.len() {
                log::warn!("bundled font bundle has an inconsistent header");
                return None;
            }
            ranges.push((start, end));
            start = end;
        }
        Some((payload, ranges))
    }
}

/// A face inside a [`FontBundle`] (`idx` is the position in the bundle).
#[derive(Clone, Copy)]
struct BundledFace {
    bundle: &'static FontBundle,
    idx: usize,
}

impl BundledFace {
    /// Returns the TrueType bytes of this face, inflating its bundle on first use.
    ///
    /// `None` (with a logged warning) only if the committed bundle is damaged.
    fn bytes(self) -> Option<&'static [u8]> {
        let (data, ranges) = self
            .bundle
            .cell
            .get_or_init(|| self.bundle.inflate())
            .as_ref()?;
        let (s, e) = *ranges.get(self.idx)?;
        data.get(s..e)
    }
}

static BUNDLE_LIBERATION: FontBundle =
    FontBundle::new(include_bytes!("../../assets/fonts/bundles/liberation.br"));
static BUNDLE_DEJAVU: FontBundle =
    FontBundle::new(include_bytes!("../../assets/fonts/bundles/dejavu-sans.br"));

const fn face(bundle: &'static FontBundle, idx: usize) -> BundledFace {
    BundledFace { bundle, idx }
}

// `static`, not `const`: a const holding `&BUNDLE_*` (interior-mutable OnceLock) is
// rejected by rustc < 1.89 ("reference to mutable memory in `const`").
static LIBERATION_SANS_REGULAR: BundledFace = face(&BUNDLE_LIBERATION, 0);
static LIBERATION_SANS_BOLD: BundledFace = face(&BUNDLE_LIBERATION, 1);
static LIBERATION_SANS_ITALIC: BundledFace = face(&BUNDLE_LIBERATION, 2);
static LIBERATION_SANS_BOLD_ITALIC: BundledFace = face(&BUNDLE_LIBERATION, 3);

static LIBERATION_SERIF_REGULAR: BundledFace = face(&BUNDLE_LIBERATION, 4);
static LIBERATION_SERIF_BOLD: BundledFace = face(&BUNDLE_LIBERATION, 5);
static LIBERATION_SERIF_ITALIC: BundledFace = face(&BUNDLE_LIBERATION, 6);
static LIBERATION_SERIF_BOLD_ITALIC: BundledFace = face(&BUNDLE_LIBERATION, 7);

static LIBERATION_MONO_REGULAR: BundledFace = face(&BUNDLE_LIBERATION, 8);
static LIBERATION_MONO_BOLD: BundledFace = face(&BUNDLE_LIBERATION, 9);
static LIBERATION_MONO_ITALIC: BundledFace = face(&BUNDLE_LIBERATION, 10);
static LIBERATION_MONO_BOLD_ITALIC: BundledFace = face(&BUNDLE_LIBERATION, 11);

// Best available fallback for Symbol and ZapfDingbats.
static DEJAVU_SANS: BundledFace = face(&BUNDLE_DEJAVU, 0);

/// Display names of every font family the embedded resolver can render distinctly.
///
/// These are the only faces compiled into the WASM build (Liberation Sans/Serif/
/// Mono + DejaVu Sans), exposed so the editor's font picker lists exactly what it
/// can actually render. Aliases that map to the same face (e.g. Arial→Liberation
/// Sans) are listed because users search by familiar name; DejaVu Sans is included
/// for broad Unicode coverage (e.g. Vietnamese). Native builds additionally serve
/// ~186 directory fonts, but those aren't available in the browser.
pub const EMBEDDED_FONT_FAMILIES: &[&str] = &[
    "Helvetica",
    "Arial",
    "Times New Roman",
    "Times-Roman",
    "Courier New",
    "Courier",
    "DejaVu Sans",
];

/// Bundled bytes for a *known* family only (no catch-all fallback).
///
/// Returns `None` for unknown families and for `symbol`/`zapfdingbats`, which
/// have no faithful bundled substitute.
fn embedded_font_bytes_exact(family: &str, bold: bool, italic: bool) -> Option<&'static [u8]> {
    let face: BundledFace = match (family, bold, italic) {
        // Helvetica / Arial family → Liberation Sans
        ("helvetica" | "arial" | "liberationsans" | "helveticaneue" | "arialmt", false, false) => {
            LIBERATION_SANS_REGULAR
        }
        ("helvetica" | "arial" | "liberationsans" | "helveticaneue" | "arialmt", true, false) => {
            LIBERATION_SANS_BOLD
        }
        ("helvetica" | "arial" | "liberationsans" | "helveticaneue" | "arialmt", false, true) => {
            LIBERATION_SANS_ITALIC
        }
        ("helvetica" | "arial" | "liberationsans" | "helveticaneue" | "arialmt", true, true) => {
            LIBERATION_SANS_BOLD_ITALIC
        }

        // Times / Times New Roman family → Liberation Serif
        ("times" | "timesnewroman" | "timesnewromanps" | "liberationserif", false, false) => {
            LIBERATION_SERIF_REGULAR
        }
        ("times" | "timesnewroman" | "timesnewromanps" | "liberationserif", true, false) => {
            LIBERATION_SERIF_BOLD
        }
        ("times" | "timesnewroman" | "timesnewromanps" | "liberationserif", false, true) => {
            LIBERATION_SERIF_ITALIC
        }
        ("times" | "timesnewroman" | "timesnewromanps" | "liberationserif", true, true) => {
            LIBERATION_SERIF_BOLD_ITALIC
        }

        // Courier / Courier New family → Liberation Mono
        ("courier" | "couriernew" | "liberationmono", false, false) => LIBERATION_MONO_REGULAR,
        ("courier" | "couriernew" | "liberationmono", true, false) => LIBERATION_MONO_BOLD,
        ("courier" | "couriernew" | "liberationmono", false, true) => LIBERATION_MONO_ITALIC,
        ("courier" | "couriernew" | "liberationmono", true, true) => LIBERATION_MONO_BOLD_ITALIC,

        _ => return None,
    };
    face.bytes()
}

fn embedded_font_bytes(family: &str, bold: bool, italic: bool) -> Option<&'static [u8]> {
    if let Some(b) = embedded_font_bytes_exact(family, bold, italic) {
        return Some(b);
    }
    // Symbol and ZapfDingbats — best-effort fallback with DejaVu Sans.
    // Unknown family (e.g. CID names like "CIDFont+F1") — DejaVu Sans covers
    // Latin Extended, Vietnamese, Greek, and Cyrillic as a Unicode fallback.
    DEJAVU_SANS.bytes()
}

/// Strict font lookup used where a wrong substitute is worse than none (PDF/A
/// embedding): runtime-registered fonts first, then (native only) the font
/// directory configured with [`set_font_directory`], then the bundled faces for
/// a known family. Unlike [`EmbeddedFontResolver::resolve`] there is **no**
/// DejaVu catch-all, and `Symbol`/`ZapfDingbats` are not served from bundled data.
///
/// `name` is a PDF `/BaseFont` (a `ABCDEF+` subset prefix is ignored).
/// Returns `None` when no faithful program is available.
pub fn resolve_strict(name: &str) -> Option<Vec<u8>> {
    let name = match name.split_once('+') {
        Some((tag, rest)) if tag.len() == 6 && tag.chars().all(|c| c.is_ascii_uppercase()) => rest,
        _ => name,
    };
    if let Some(data) = lookup_registered(name) {
        return Some(data);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(data) = lookup_in_font_directory(name) {
        return Some(data);
    }
    let (family, bold, italic) = normalize_font_name(name);
    embedded_font_bytes_exact(&family, bold, italic).map(|b| b.to_vec())
}

// ─── Name normalisation helpers ───────────────────────────────────────────────

/// Split a PDF font name into (base_family_lowercase, is_bold, is_italic).
///
/// Handles names like `"Helvetica-BoldOblique"`, `"Times-Roman"`,
/// `"Arial,BoldItalic"`, `"Arial MT"`.
pub fn normalize_font_name(name: &str) -> (String, bool, bool) {
    let lower = name.to_lowercase();
    let bold = lower.contains("bold");
    let italic = lower.contains("italic") || lower.contains("oblique");

    // Everything before the first '-' or ',' is the family name.
    let family_raw = name.split(['-', ',']).next().unwrap_or(name);
    // Strip common suffixes like " MT", " PS" and collapse whitespace.
    let family = family_raw
        .trim_end_matches(" MT")
        .trim_end_matches(" PS")
        .trim();
    let family = family
        .to_lowercase()
        .replace([' ', '_'], "")
        .replace("mt", "")
        .replace("ps", "");

    (family, bold, italic)
}

/// Normalise a font file stem for directory index lookup.
///
/// `"LiberationSans-Regular"` → `"liberationsansregular"`
#[cfg(not(target_arch = "wasm32"))]
fn normalize_for_index(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

// ─── EmbeddedFontResolver ────────────────────────────────────────────────────

/// Resolves fonts using statically embedded Liberation and DejaVu font bytes.
///
/// Covers all 14 Standard PDF fonts plus common aliases. Always available,
/// including in WASM builds.
pub struct EmbeddedFontResolver;

impl FontResolver for EmbeddedFontResolver {
    fn resolve(&self, name: &str, _bold: bool, _italic: bool) -> Option<Vec<u8>> {
        // Runtime-registered fonts take highest priority.
        if let Some(data) = lookup_registered(name) {
            return Some(data);
        }
        let (family, bold, italic) = normalize_font_name(name);
        embedded_font_bytes(&family, bold, italic).map(|b| b.to_vec())
    }
}

// ─── DirectoryFontResolver (native only) ──────────────────────────────────────

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
    static FONT_DIRECTORY: std::cell::RefCell<Option<DirectoryFontResolver>> =
        const { std::cell::RefCell::new(None) };
}

/// Configure (or, with `None`, clear) the font directory consulted by
/// [`resolve_strict`] — and therefore by the PDF/A converters — for this thread.
///
/// The directory is indexed recursively for `.ttf`/`.otf` files. Lookup order in
/// [`resolve_strict`] is: [`register_font`] → this directory → bundled faces.
/// Native only; WASM hosts use `register_font`.
#[cfg(not(target_arch = "wasm32"))]
pub fn set_font_directory(root: Option<&std::path::Path>) {
    let resolver = root.map(DirectoryFontResolver::new);
    FONT_DIRECTORY.with(|d| *d.borrow_mut() = resolver);
}

#[cfg(not(target_arch = "wasm32"))]
fn lookup_in_font_directory(name: &str) -> Option<Vec<u8>> {
    FONT_DIRECTORY.with(|d| d.borrow().as_ref().and_then(|r| r.lookup_exact(name)))
}

/// Resolves fonts by walking a `core-fonts` directory at runtime.
///
/// Covers all 186 fonts in the ONLYOFFICE core-fonts repository.
/// Falls back to [`EmbeddedFontResolver`] for standard PDF fonts when the
/// directory does not contain a direct name match.
///
/// Not available in WASM builds — use `pdf_register_font` from the JS host
/// to supply additional fonts at runtime.
#[cfg(not(target_arch = "wasm32"))]
pub struct DirectoryFontResolver {
    /// Normalised font name → path on disk.
    index: HashMap<String, std::path::PathBuf>,
    fallback: EmbeddedFontResolver,
}

#[cfg(not(target_arch = "wasm32"))]
impl DirectoryFontResolver {
    /// Build a resolver by walking `root` (the `core-fonts` directory).
    ///
    /// All `.ttf` and `.otf` files found recursively are indexed; path
    /// errors are logged and skipped.
    pub fn new(root: &std::path::Path) -> Self {
        let mut index = HashMap::new();
        walk_fonts(root, &mut index);
        log::debug!(
            "DirectoryFontResolver: indexed {} fonts from {}",
            index.len(),
            root.display()
        );
        DirectoryFontResolver {
            index,
            fallback: EmbeddedFontResolver,
        }
    }

    /// Directory-only lookup (no bundled/DejaVu fallback): `None` unless a file
    /// in the directory matches `name`.
    ///
    /// Tries the normalised name, the name without a trailing `MT`, and each of
    /// those with `regular` appended (`NotoSans` matches `NotoSans-Regular.ttf`).
    pub fn lookup_exact(&self, name: &str) -> Option<Vec<u8>> {
        let key = normalize_for_index(name);
        let no_mt = key.strip_suffix("mt").unwrap_or(&key).to_owned();
        let candidates = [
            key.clone(),
            no_mt.clone(),
            format!("{key}regular"),
            format!("{no_mt}regular"),
        ];
        for cand in &candidates {
            if let Some(path) = self.index.get(cand) {
                match std::fs::read(path) {
                    Ok(data) => return Some(data),
                    Err(e) => log::warn!(
                        "font read failed for '{}' at {}: {}",
                        name,
                        path.display(),
                        e
                    ),
                }
            }
        }
        None
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl FontResolver for DirectoryFontResolver {
    fn resolve(&self, name: &str, bold: bool, italic: bool) -> Option<Vec<u8>> {
        // Runtime-registered fonts take highest priority.
        if let Some(data) = lookup_registered(name) {
            return Some(data);
        }
        // EmbeddedFontResolver handles the 14 Standard PDF fonts and common aliases.
        if let Some(data) = self.fallback.resolve(name, bold, italic) {
            return Some(data);
        }
        // Try direct normalised-name lookup against the directory index.
        let key = normalize_for_index(name);
        if let Some(path) = self.index.get(&key) {
            match std::fs::read(path) {
                Ok(data) => return Some(data),
                Err(e) => log::warn!(
                    "font read failed for '{}' at {}: {}",
                    name,
                    path.display(),
                    e
                ),
            }
        }
        None
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn walk_fonts(root: &std::path::Path, index: &mut HashMap<String, std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_fonts(&path, index);
        } else {
            let ext = path
                .extension()
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_default();
            if ext == "ttf" || ext == "otf" {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    // First file wins for any given normalised key.
                    index.entry(normalize_for_index(stem)).or_insert(path);
                }
            }
        }
    }
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_font_name_standard() {
        let cases = [
            ("Helvetica", "helvetica", false, false),
            ("Helvetica-Bold", "helvetica", true, false),
            ("Helvetica-Oblique", "helvetica", false, true),
            ("Helvetica-BoldOblique", "helvetica", true, true),
            ("Times-Roman", "times", false, false),
            ("Times-Bold", "times", true, false),
            ("Times-Italic", "times", false, true),
            ("Times-BoldItalic", "times", true, true),
            ("Courier", "courier", false, false),
            ("Courier-Bold", "courier", true, false),
            ("Courier-Oblique", "courier", false, true),
            ("Courier-BoldOblique", "courier", true, true),
            ("Symbol", "symbol", false, false),
            ("ZapfDingbats", "zapfdingbats", false, false),
        ];
        for (input, expected_family, expected_bold, expected_italic) in cases {
            let (family, bold, italic) = normalize_font_name(input);
            assert_eq!(family, expected_family, "family mismatch for '{}'", input);
            assert_eq!(bold, expected_bold, "bold mismatch for '{}'", input);
            assert_eq!(italic, expected_italic, "italic mismatch for '{}'", input);
        }
    }

    #[test]
    fn test_embedded_resolver_covers_all_14_standard_fonts() {
        let resolver = EmbeddedFontResolver;
        let standard_fonts = [
            "Helvetica",
            "Helvetica-Bold",
            "Helvetica-Oblique",
            "Helvetica-BoldOblique",
            "Times-Roman",
            "Times-Bold",
            "Times-Italic",
            "Times-BoldItalic",
            "Courier",
            "Courier-Bold",
            "Courier-Oblique",
            "Courier-BoldOblique",
            "Symbol",
            "ZapfDingbats",
        ];
        for name in standard_fonts {
            let result = resolver.resolve(name, false, false);
            assert!(
                result.is_some(),
                "EmbeddedFontResolver should resolve standard font '{}'",
                name
            );
            assert!(
                result.unwrap().len() > 1000,
                "font data for '{}' looks too small",
                name
            );
        }
    }

    #[test]
    fn test_embedded_resolver_common_aliases() {
        let resolver = EmbeddedFontResolver;
        for name in ["Arial", "TimesNewRoman", "CourierNew"] {
            assert!(
                resolver.resolve(name, false, false).is_some(),
                "should resolve alias '{}'",
                name
            );
        }
    }

    #[test]
    fn test_runtime_registry_round_trip() {
        register_font("TestFont".to_string(), vec![1, 2, 3, 4]);
        let result = lookup_registered("testfont");
        assert_eq!(result, Some(vec![1, 2, 3, 4]));
        // Resolver also picks it up.
        let resolver = EmbeddedFontResolver;
        assert!(resolver.resolve("TestFont", false, false).is_some());
        // Clean up to avoid affecting other tests.
        FONT_REGISTRY.with(|r| r.borrow_mut().remove("testfont"));
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn test_directory_resolver_indexes_core_fonts() {
        // Prefer the commercial-grade font directory; fall back to core-fonts for dev builds.
        let commercial =
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../commercial-fonts"));
        let legacy = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../core-fonts"));
        let font_dir = if commercial.exists() {
            commercial
        } else if legacy.exists() {
            legacy
        } else {
            return; // Skip if neither directory is present in CI
        };
        let resolver = DirectoryFontResolver::new(font_dir);
        assert!(
            resolver.index.len() > 100,
            "expected >100 fonts indexed, got {}",
            resolver.index.len()
        );
        // Standard fonts should still resolve via the embedded fallback.
        assert!(resolver.resolve("Helvetica", false, false).is_some());
    }

    /// Every bundled face must inflate to exactly its raw `.ttf` source (guards
    /// against editing a font without re-running scripts/compress-fonts.mjs).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn bundled_fonts_match_raw_ttf() {
        let styles = ["Regular", "Bold", "Italic", "BoldItalic"];
        let mut faces: Vec<(BundledFace, String)> = Vec::new();
        for (f, family) in ["Sans", "Serif", "Mono"].iter().enumerate() {
            for (i, st) in styles.iter().enumerate() {
                faces.push((
                    face(&BUNDLE_LIBERATION, 4 * f + i),
                    format!("liberation/Liberation{family}-{st}"),
                ));
            }
        }
        faces.push((DEJAVU_SANS, "dejavu/DejaVuSans".to_string()));
        for (f, stem) in faces {
            let inflated = f.bytes().expect("inflate");
            assert_eq!(&inflated[..4], &[0, 1, 0, 0], "{stem}: not a TrueType file");
            let path = format!("{}/assets/fonts/{stem}.ttf", env!("CARGO_MANIFEST_DIR"));
            if let Ok(raw) = std::fs::read(&path) {
                assert!(
                    raw == inflated,
                    "{stem}: bundle is stale, run scripts/compress-fonts.mjs"
                );
            }
        }
    }

    #[test]
    fn corrupt_bundle_yields_none_not_panic() {
        static BAD: FontBundle = FontBundle::new(&[1, 2, 3, 4, 5]);
        assert!(face(&BAD, 0).bytes().is_none());
        // Valid brotli stream is not needed: an empty slice must also be handled.
        static EMPTY: FontBundle = FontBundle::new(&[]);
        assert!(face(&EMPTY, 0).bytes().is_none());
    }

    #[test]
    fn bundled_faces_are_cached() {
        let a = EmbeddedFontResolver.resolve("Helvetica", false, false);
        assert!(a.is_some() && a == EmbeddedFontResolver.resolve("Helvetica", false, false));
        let p1 = LIBERATION_SANS_REGULAR.bytes().map(|s| s.as_ptr());
        let p2 = LIBERATION_SANS_REGULAR.bytes().map(|s| s.as_ptr());
        assert!(p1.is_some() && p1 == p2);
        // Styles of one family share a single inflated buffer.
        assert_ne!(LIBERATION_SANS_BOLD.bytes().map(|s| s.as_ptr()), p1);
    }
}
