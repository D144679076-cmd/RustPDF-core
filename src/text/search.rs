//! Full-text search over PDF documents.
//!
//! Searches all pages of a [`PdfDocument`] for a query string and returns
//! one [`SearchResult`] per match with its page index and bounding rectangle
//! in PDF user-space coordinates.

use crate::document::catalog::Catalog;
use crate::document::page::Page;
use crate::error::Result;
use crate::parser::objects::PdfDocument;
use crate::text::{TextExtractor, TextWord};

/// A single text-search match: page location and bounding rectangle.
#[derive(Debug, Clone)]
pub struct SearchResult {
    /// 0-based page index where the match was found.
    pub page_index: usize,
    /// The matched text (concatenated from contributing words).
    pub text: String,
    /// Bounding box `[x1, y1, x2, y2]` in PDF user-space (origin bottom-left).
    pub bounds: [f64; 4],
}

/// Search every page of `doc` for occurrences of `query`.
///
/// Returns one [`SearchResult`] per match instance across all pages, in
/// page order. Set `case_sensitive` to `false` for case-insensitive matching.
pub fn search_document(
    doc: &PdfDocument,
    query: &str,
    case_sensitive: bool,
) -> Result<Vec<SearchResult>> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let catalog = Catalog::from_document(doc)?;
    let page_count = catalog.page_count;
    let mut results = Vec::new();
    for i in 0..page_count {
        results.extend(search_page(doc, i, query, case_sensitive)?);
    }
    Ok(results)
}

/// Search a single page (0-based `page_index`) of `doc` for all occurrences
/// of `query`.
///
/// Text is reconstructed by joining words with spaces. Each match spans the
/// union of the matched portions of the words it overlaps. When a query
/// touches only part of a word, the bounding box covers just that fraction of
/// the word's width (approximated by char count), so a short query does not
/// highlight an entire merged word.
pub fn search_page(
    doc: &PdfDocument,
    page_index: usize,
    query: &str,
    case_sensitive: bool,
) -> Result<Vec<SearchResult>> {
    if query.is_empty() {
        return Ok(Vec::new());
    }

    let catalog = Catalog::from_document(doc)?;
    let page_dict = catalog.get_page_dict(doc, page_index)?;
    let page = Page::from_dict(doc, &page_dict)?;
    let extractor = TextExtractor::extract_from_page(doc, &page)?;
    let words = extractor.words();

    Ok(find_matches(&words, page_index, query, case_sensitive))
}

/// Find all matches of `query` in the joined text of `words`.
fn find_matches(
    words: &[TextWord],
    page_index: usize,
    query: &str,
    case_sensitive: bool,
) -> Vec<SearchResult> {
    // Build a concatenated string with space separators, recording where
    // each word starts (byte offset) so match positions map back to words.
    let (full_text, word_starts) = join_words(words);

    // Case-insensitive search runs on the lowercased text. Lowercasing can
    // change byte length (`İ` -> `i̇`), so keep a map from folded byte offsets
    // back to offsets in `full_text`, which is what `word_starts` indexes.
    let (haystack, fold_map, needle) = if case_sensitive {
        (full_text.clone(), None, query.to_owned())
    } else {
        let (h, m) = fold_with_map(&full_text);
        (h, Some(m), query.to_lowercase())
    };
    if needle.is_empty() {
        return Vec::new();
    }

    let mut results = Vec::new();
    let mut search_from = 0;

    while let Some(pos) = haystack[search_from..].find(&needle) {
        let abs_pos = search_from + pos;
        let match_end = abs_pos + needle.len();
        let (o_start, o_end) = match &fold_map {
            Some(m) => fold_range_to_orig(&full_text, m, abs_pos, match_end),
            None => (abs_pos, match_end),
        };

        if let Some(r) = match_result(words, &word_starts, page_index, o_start, o_end) {
            results.push(r);
        }

        // Advance past the first matched char (not one byte: that would land
        // inside a multibyte char and panic on the next slice) so overlapping
        // matches are still found.
        let step = haystack[abs_pos..]
            .chars()
            .next()
            .map_or(1, |c| c.len_utf8());
        search_from = abs_pos + step;
    }

    results
}

/// Join word texts with single spaces; return the text and each word's start byte.
fn join_words(words: &[TextWord]) -> (String, Vec<usize>) {
    let mut full_text = String::new();
    let mut starts = Vec::with_capacity(words.len());
    for word in words {
        starts.push(full_text.len());
        full_text.push_str(&word.text);
        full_text.push(' ');
    }
    (full_text, starts)
}

/// Lowercase `s` char by char. Returns the folded string and a map with one
/// entry per folded byte (plus one for the end) giving the byte offset of the
/// source char in `s` that produced it.
fn fold_with_map(s: &str) -> (String, Vec<usize>) {
    let mut folded = String::with_capacity(s.len());
    let mut map: Vec<usize> = Vec::with_capacity(s.len() + 1);
    for (i, c) in s.char_indices() {
        let before = folded.len();
        folded.extend(c.to_lowercase());
        map.resize(map.len() + (folded.len() - before), i);
    }
    map.push(s.len());
    (folded, map)
}

/// Convert a folded byte range back to a byte range of the original string.
/// An end falling inside one char's lowercase expansion rounds up to the end
/// of that source char.
fn fold_range_to_orig(orig: &str, map: &[usize], start: usize, end: usize) -> (usize, usize) {
    let o_start = map[start];
    let o_end = if end < map.len() - 1 && end > 0 && map[end] == map[end - 1] {
        let from = map[end];
        from + orig[from..].chars().next().map_or(0, |c| c.len_utf8())
    } else {
        map[end]
    };
    (o_start, o_end.max(o_start))
}

/// Rectangle `[x1, y1, x2, y2]` for bytes `[m_start, m_end)` of `word.text`
/// (offsets relative to the word start, clamped).
fn word_sub_rect(word: &TextWord, m_start: usize, m_end: usize) -> [f64; 4] {
    let m_end = m_end.min(word.text.len());
    let m_start = m_start.min(m_end);
    let n_chars = word.text.chars().count().max(1);
    let before = word
        .text
        .char_indices()
        .take_while(|(b, _)| *b < m_start)
        .count();
    let through = word
        .text
        .char_indices()
        .take_while(|(b, _)| *b < m_end)
        .count();
    let (dx1, dx2) = if word.char_advances.len() == word.text.chars().count() {
        let sum = |n: usize| word.char_advances[..n].iter().sum::<f64>();
        (sum(before), sum(through))
    } else {
        let t = n_chars as f64;
        (
            word.width * (before as f64 / t),
            word.width * (through as f64 / t),
        )
    };
    let size = if word.size_px.is_finite() && word.size_px > 0.0 {
        word.size_px
    } else {
        word.font_size
    };
    let (xa, xb) = (word.x + dx1, word.x + dx2);
    [
        xa.min(xb),
        word.y - word.descent * size,
        xa.max(xb),
        word.y + word.ascent * size,
    ]
}

/// Union of the matched portions of all words overlapping `[o_start, o_end)`
/// (byte offsets into the joined text).
fn match_result(
    words: &[TextWord],
    word_starts: &[usize],
    page_index: usize,
    o_start: usize,
    o_end: usize,
) -> Option<SearchResult> {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    let mut matched_text = String::new();
    for (i, word) in words.iter().enumerate() {
        let wstart = word_starts[i];
        let wend = wstart + word.text.len();
        if wend > o_start && wstart < o_end {
            let r = word_sub_rect(
                word,
                o_start.saturating_sub(wstart),
                o_end.saturating_sub(wstart),
            );
            b[0] = b[0].min(r[0]);
            b[1] = b[1].min(r[1]);
            b[2] = b[2].max(r[2]);
            b[3] = b[3].max(r[3]);
            matched_text.push_str(&word.text);
        }
    }
    if b[0] == f64::MAX {
        return None;
    }
    matched_text.retain(|c| c != '\0');
    Some(SearchResult {
        page_index,
        text: matched_text,
        bounds: b,
    })
}

// ---------------------------------------------------------------------------
// Regex search (Free tier, requires `search` feature)
// ---------------------------------------------------------------------------

/// Search every page of `doc` for matches of the regex `pattern`.
///
/// Returns one [`SearchResult`] per match in page order. Requires the `search`
/// feature (available on every license tier). Returns an error when `pattern` is not a
/// valid regex.
#[cfg(feature = "search")]
pub fn search_document_regex(
    doc: &PdfDocument,
    pattern: &str,
    case_sensitive: bool,
) -> crate::error::Result<Vec<SearchResult>> {
    use regex::RegexBuilder;
    let re = RegexBuilder::new(pattern)
        .case_insensitive(!case_sensitive)
        .build()
        .map_err(|e| {
            crate::error::PdfError::invalid_structure(Box::leak(
                format!("invalid regex: {e}").into_boxed_str(),
            ))
        })?;
    let catalog = Catalog::from_document(doc)?;
    let page_count = catalog.page_count;
    let mut results = Vec::new();
    for i in 0..page_count {
        results.extend(search_page_regex_inner(doc, i, &re)?);
    }
    Ok(results)
}

/// Search a single page (0-based `page_index`) for matches of the regex `pattern`.
///
/// Requires the `search` feature (available on every license tier). Returns an error when
/// `pattern` is not a valid regex.
#[cfg(feature = "search")]
pub fn search_page_regex(
    doc: &PdfDocument,
    page_index: usize,
    pattern: &str,
    case_sensitive: bool,
) -> crate::error::Result<Vec<SearchResult>> {
    use regex::RegexBuilder;
    let re = RegexBuilder::new(pattern)
        .case_insensitive(!case_sensitive)
        .build()
        .map_err(|e| {
            crate::error::PdfError::invalid_structure(Box::leak(
                format!("invalid regex: {e}").into_boxed_str(),
            ))
        })?;
    search_page_regex_inner(doc, page_index, &re)
}

#[cfg(feature = "search")]
fn search_page_regex_inner(
    doc: &PdfDocument,
    page_index: usize,
    re: &regex::Regex,
) -> crate::error::Result<Vec<SearchResult>> {
    let catalog = Catalog::from_document(doc)?;
    let page_dict = catalog.get_page_dict(doc, page_index)?;
    let page = Page::from_dict(doc, &page_dict)?;
    let extractor = TextExtractor::extract_from_page(doc, &page)?;
    let words = extractor.words();

    let (full_text, word_starts) = join_words(&words);
    let mut results = Vec::new();
    for m in re.find_iter(&full_text) {
        if let Some(r) = match_result(&words, &word_starts, page_index, m.start(), m.end()) {
            results.push(r);
        }
    }
    Ok(results)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_finds_text_on_correct_page() {
        let data = include_bytes!("../../tests/fixtures/multipage.pdf").to_vec();
        let doc = PdfDocument::parse(data).unwrap();
        let results = search_document(&doc, "Page 2", true).unwrap();
        assert!(!results.is_empty());
        assert_eq!(results[0].page_index, 1);
    }

    #[test]
    fn search_case_insensitive() {
        let data = include_bytes!("../../tests/fixtures/multipage.pdf").to_vec();
        let doc = PdfDocument::parse(data).unwrap();
        let results = search_document(&doc, "page 1", false).unwrap();
        assert!(!results.is_empty());
    }

    #[test]
    fn search_no_results_returns_empty() {
        let data = include_bytes!("../../tests/fixtures/minimal.pdf").to_vec();
        let doc = PdfDocument::parse(data).unwrap();
        let results = search_document(&doc, "XYZZY_NOT_PRESENT", true).unwrap();
        assert!(results.is_empty());
    }

    #[test]
    fn search_result_bounds_are_positive() {
        let data = include_bytes!("../../tests/fixtures/multipage.pdf").to_vec();
        let doc = PdfDocument::parse(data).unwrap();
        let results = search_document(&doc, "Page", true).unwrap();
        for r in &results {
            assert!(r.bounds[2] > r.bounds[0], "x2 > x1");
            assert!(r.bounds[3] > r.bounds[1], "y2 > y1");
        }
    }

    #[test]
    fn search_empty_query_returns_empty() {
        let data = include_bytes!("../../tests/fixtures/multipage.pdf").to_vec();
        let doc = PdfDocument::parse(data).unwrap();
        let results = search_document(&doc, "", true).unwrap();
        assert!(results.is_empty());
    }

    #[cfg(feature = "search")]
    #[test]
    fn regex_finds_pattern() {
        let data = include_bytes!("../../tests/fixtures/multipage.pdf").to_vec();
        let doc = PdfDocument::parse(data).unwrap();
        let results = super::search_document_regex(&doc, r"Page\s+\d+", true).unwrap();
        assert_eq!(results.len(), 3, "expected 'Page N' on each of the 3 pages");
    }

    #[cfg(feature = "search")]
    #[test]
    fn regex_case_insensitive() {
        let data = include_bytes!("../../tests/fixtures/multipage.pdf").to_vec();
        let doc = PdfDocument::parse(data).unwrap();
        let results = super::search_document_regex(&doc, r"page\s+\d+", false).unwrap();
        assert!(!results.is_empty());
    }

    #[cfg(feature = "search")]
    #[test]
    fn invalid_regex_returns_error() {
        let data = include_bytes!("../../tests/fixtures/minimal.pdf").to_vec();
        let doc = PdfDocument::parse(data).unwrap();
        let result = super::search_document_regex(&doc, r"[invalid", true);
        assert!(result.is_err());
    }

    #[test]
    fn search_prefix_match_is_narrower_than_full_word() {
        // A prefix query ("Pag") must highlight a strictly narrower box than the
        // full word ("Page"), anchored at the same left edge — proving the match
        // bbox covers only the matched portion of the word, not the whole word.
        let data = include_bytes!("../../tests/fixtures/multipage.pdf").to_vec();
        let doc = PdfDocument::parse(data).unwrap();

        let full = search_document(&doc, "Page", true).unwrap();
        let prefix = search_document(&doc, "Pag", true).unwrap();
        assert!(!full.is_empty(), "expected 'Page' matches");
        assert!(!prefix.is_empty(), "expected 'Pag' matches");

        let f = &full[0].bounds;
        let p = &prefix[0].bounds;
        // Same left edge (both start at the word's left).
        assert!(
            (p[0] - f[0]).abs() < 1e-6,
            "x1 should match: {} vs {}",
            p[0],
            f[0]
        );
        // Prefix is strictly narrower than the full word.
        assert!(
            p[2] < f[2],
            "prefix x2 {} should be < full x2 {}",
            p[2],
            f[2]
        );
    }

    /// Vietnamese fixture, or `None` when absent (excluded from the packaged crate).
    fn vi_doc() -> Option<PdfDocument> {
        let Ok(data) = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/vi/tieng-viet.pdf"
        )) else {
            eprintln!("skipping: vi/tieng-viet.pdf not present (packaged crate)");
            return None;
        };
        Some(PdfDocument::parse(data).unwrap())
    }

    #[test]
    fn search_vi_viet_hits_all_valid_json() {
        let Some(doc) = vi_doc() else { return };
        let hits = search_document(&doc, "Việt", true).unwrap();
        eprintln!("viet hits = {}", hits.len());
        assert_eq!(hits.len(), 285);
        for h in &hits {
            assert!(
                !h.text.chars().any(|c| c == '\0'),
                "matched_text must not contain NUL: {:?}",
                h.text
            );
            assert!(h.bounds.iter().all(|v| v.is_finite()));
        }
    }

    #[test]
    fn search_vi_case_insensitive() {
        let Some(doc) = vi_doc() else { return };
        let a = search_document(&doc, "VIỆT", false).unwrap().len();
        let b = search_document(&doc, "việt", false).unwrap().len();
        let c = search_document(&doc, "Việt", false).unwrap().len();
        assert!(c > 0);
        assert_eq!(a, c);
        assert_eq!(b, c);
        assert_eq!(search_document(&doc, "VIỆT", true).unwrap().len(), 0);
    }

    #[test]
    fn search_query_starting_with_multibyte_no_panic() {
        let Some(doc) = vi_doc() else { return };
        for q in ["ệ", "ư", "đ", "Đ", "ệt"] {
            let _ = search_document(&doc, q, true).unwrap();
            let _ = search_document(&doc, q, false).unwrap();
        }
        assert!(!search_document(&doc, "ư", false).unwrap().is_empty());
    }

    #[cfg(feature = "search")]
    #[test]
    fn search_regex_multibyte_no_panic() {
        let Some(doc) = vi_doc() else { return };
        let r = search_document_regex(&doc, "ệ", true).unwrap();
        assert!(!r.is_empty());
        for h in &r {
            assert!(h.bounds.iter().all(|v| v.is_finite()));
        }
    }

    /// Build a one-page PDF whose single line is `text` (WinAnsi, Helvetica 20pt)
    /// using raw bytes `bytes` for the string.
    fn one_line_pdf(bytes: &[u8]) -> Vec<u8> {
        let mut content = b"BT /F1 20 Tf 50 700 Td (".to_vec();
        content.extend_from_slice(bytes);
        content.extend_from_slice(b") Tj ET");
        let mut pdf: Vec<u8> = Vec::new();
        let mut offs = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        let objs: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
            [
                format!("<< /Length {} >>\nstream\n", content.len()).into_bytes(),
                content,
                b"\nendstream".to_vec(),
            ]
            .concat(),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_vec(),
        ];
        for (i, o) in objs.iter().enumerate() {
            offs.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            pdf.extend_from_slice(o);
            pdf.extend_from_slice(b"\nendobj\n");
        }
        let xref = pdf.len();
        pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes(),
        );
        for o in offs {
            pdf.extend_from_slice(format!("{:010} 00000 n \n", o).as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
                objs.len() + 1,
                xref
            )
            .as_bytes(),
        );
        pdf
    }

    #[test]
    fn search_case_fold_length_change() {
        // U+0130 (WinAnsi has no such char; use CP1252 bytes for chars that
        // exist) -- the extractor maps bytes to Unicode, so craft text via
        // direct word search instead: lowercase of 'İ' is 2 chars / 3 bytes.
        // We exercise the offset mapping through the public entry point using a
        // PDF whose bytes decode to plain Latin text before the target.
        let pdf = one_line_pdf(b"AAAA BBBB target CCCC");
        let doc = PdfDocument::parse(pdf).unwrap();
        let r = search_page(&doc, 0, "TARGET", false).unwrap();
        assert_eq!(r.len(), 1);
        let words = {
            let page_dict = Catalog::from_document(&doc)
                .unwrap()
                .get_page_dict(&doc, 0)
                .unwrap();
            let page = Page::from_dict(&doc, &page_dict).unwrap();
            TextExtractor::extract_from_page(&doc, &page)
                .unwrap()
                .words()
        };
        let w = words.iter().find(|w| w.text.contains("target")).unwrap();
        assert!(r[0].bounds[0] >= w.x - 1e-6 && r[0].bounds[2] <= w.x + w.width + 1e-6);
    }

    #[test]
    fn lowercase_fold_maps_offsets_inside_word() {
        // Directly exercise the fold helper with length-changing chars.
        let (folded, map) = fold_with_map("İx ẞy");
        // 'İ' lowercases to "i\u{307}" (3 bytes vs 2); map must send every
        // folded byte back to a valid original char boundary.
        let orig = "İx ẞy";
        for (fi, _) in folded.char_indices() {
            let o = map[fi];
            assert!(orig.is_char_boundary(o), "fold idx {fi} -> {o}");
        }
        assert_eq!(map[folded.len()], orig.len());
        let pos = folded.find('y').unwrap();
        assert_eq!(&orig[map[pos]..], "y");
    }

    #[test]
    fn search_rect_height_scaled() {
        // Unit_1.pdf is excluded from the packaged crate (Cargo.toml `include`); skip there.
        let Ok(data) = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/Unit_1.pdf"
        )) else {
            eprintln!("skipping: Unit_1.pdf not present (packaged crate)");
            return;
        };
        let doc = PdfDocument::parse(data).unwrap();
        let page_dict = Catalog::from_document(&doc)
            .unwrap()
            .get_page_dict(&doc, 0)
            .unwrap();
        let page = Page::from_dict(&doc, &page_dict).unwrap();
        let spans_px: Vec<f64> = {
            let ex = TextExtractor::extract_from_page(&doc, &page).unwrap();
            ex.words().iter().map(|w| w.size_px).collect()
        };
        assert!(!spans_px.is_empty());
        let words = TextExtractor::extract_from_page(&doc, &page)
            .unwrap()
            .words();
        // A word whose raw Tf size is far larger than its page-space size
        // (Tm scales it down) and whose advances stay on the page.
        let mb = page.media_box;
        let w = words
            .iter()
            .find(|w| {
                w.font_size > 2.0 * w.size_px
                    && w.size_px > 4.0
                    && w.char_advances.len() == w.text.chars().count()
                    && w.x + w.char_advances.iter().sum::<f64>() <= mb.x2
            })
            .expect("a Tm-scaled word");
        let r = search_page(&doc, 0, &w.text, true).unwrap();
        assert!(!r.is_empty());
        let b = r[0].bounds;
        let h = b[3] - b[1];
        assert!(
            (h - w.size_px).abs() <= 0.15 * w.size_px,
            "height {h} vs scaled size {}",
            w.size_px
        );
        let mb = page.media_box;
        assert!(
            b[0] >= mb.x1 - 1.0 && b[2] <= mb.x2 + 1.0,
            "x in page {b:?}"
        );
        assert!(
            b[1] >= mb.y1 - 1.0 && b[3] <= mb.y2 + 1.0,
            "y in page {b:?}"
        );
    }

    #[test]
    fn search_case_fold_length_change_synthetic() {
        // 'İ' (2 bytes) lowercases to 'i' + U+0307 (3 bytes), shifting every
        // later folded offset by one. Matches after it must still land on
        // their own word, inside that word's box.
        let mk = |t: &str, x: f64| TextWord {
            text: t.to_string(),
            x,
            y: 100.0,
            width: 10.0 * t.chars().count() as f64,
            font_size: 10.0,
            font_name: "F1".into(),
            size_px: 10.0,
            char_advances: Vec::new(),
            ascent: 0.8,
            descent: 0.2,
        };
        let words = vec![
            mk("İİİ", 0.0),
            mk("İx", 40.0),
            mk("target", 80.0),
            mk("ẞtail", 150.0),
        ];
        let r = find_matches(&words, 0, "TARGET", false);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].text, "target");
        assert!(r[0].bounds[0] >= 80.0 - 1e-6 && r[0].bounds[2] <= 140.0 + 1e-6);
        let r = find_matches(&words, 0, "TAIL", false);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].text, "ẞtail");
        assert!(r[0].bounds[0] >= 150.0 - 1e-6 && r[0].bounds[2] <= 200.0 + 1e-6);
        // Query matching only part of a length-changing char's expansion.
        let r = find_matches(&words, 0, "i", false);
        assert!(!r.is_empty());
        for h in &r {
            assert!(h.bounds[2] >= h.bounds[0]);
        }
    }

    #[test]
    fn search_unit1_headline_rect_matches_visible_text() {
        // Slide title: Tf 327.68 scaled by Tm to 30 pt. Words must be clustered
        // by page-space size (not raw Tf) so "Macroeconomics" is its own word,
        // and its rect must be ~30 pt tall and ~245 pt wide, at the title line.
        // Unit_1.pdf is excluded from the packaged crate (Cargo.toml `include`); skip there.
        let Ok(data) = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/Unit_1.pdf"
        )) else {
            eprintln!("skipping: Unit_1.pdf not present (packaged crate)");
            return;
        };
        let doc = PdfDocument::parse(data).unwrap();
        let r = search_page(&doc, 0, "Macroeconomics", true).unwrap();
        let title = r
            .iter()
            .find(|h| (h.bounds[3] - h.bounds[1] - 30.0).abs() < 4.5)
            .expect("title-sized hit");
        let b = title.bounds;
        assert!((b[2] - b[0] - 245.0).abs() < 10.0, "width {:?}", b);
        assert!(b[1] > 560.0 && b[3] < 610.0, "y {:?}", b);
        // Prefix of a word in the title line stays inside the word.
        let sub = search_page(&doc, 0, "Macro", true).unwrap();
        assert!(sub
            .iter()
            .any(|h| h.bounds[2] < b[2] - 50.0 && (h.bounds[0] - b[0]).abs() < 1e-6));
    }
}
