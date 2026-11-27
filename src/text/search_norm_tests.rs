//! Tests for NFC normalisation and diacritic-insensitive search (G2-1/G2-2).
#![cfg(feature = "search")]

use super::*;

const NFD_VIET: &str = "Vie\u{0323}\u{0302}t"; // V i e dot-below circumflex t
const NFC_VIET: &str = "Việt";

fn mk(t: &str, x: f64) -> TextWord {
    TextWord {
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
    }
}

fn exact() -> SearchOptions {
    SearchOptions::new(true)
}
fn loose() -> SearchOptions {
    SearchOptions::new(false).with_ignore_diacritics(true)
}

#[test]
fn nfd_query_matches_nfc_text_and_reverse() {
    let nfc_words = vec![mk("a", 0.0), mk(NFC_VIET, 20.0)];
    let nfd_words = vec![mk("a", 0.0), mk(NFD_VIET, 20.0)];
    for opts in [exact(), SearchOptions::new(false)] {
        assert_eq!(find_matches(&nfc_words, 0, NFD_VIET, &opts).len(), 1);
        assert_eq!(find_matches(&nfd_words, 0, NFC_VIET, &opts).len(), 1);
        assert_eq!(find_matches(&nfd_words, 0, NFD_VIET, &opts).len(), 1);
    }
}

#[test]
fn nfd_match_reports_original_text_and_full_rect() {
    let words = vec![mk(NFD_VIET, 20.0)];
    let r = find_matches(&words, 0, NFC_VIET, &exact());
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].text, NFD_VIET, "matched_text must be the original");
    assert!((r[0].bounds[0] - 20.0).abs() < 1e-9);
    assert!((r[0].bounds[2] - (20.0 + words[0].width)).abs() < 1e-9);
}

#[test]
fn ignore_diacritics_matches_all_case_forms() {
    let words = vec![
        mk("Việt", 0.0),
        mk("VIỆT", 50.0),
        mk("việt", 100.0),
        mk(NFD_VIET, 150.0),
    ];
    for q in ["Viet", "VIET", "viet", "Việt"] {
        assert_eq!(find_matches(&words, 0, q, &loose()).len(), 4, "query {q}");
    }
    // Case-sensitive + diacritics ignored keeps the case distinction.
    let cs = SearchOptions::new(true).with_ignore_diacritics(true);
    assert_eq!(find_matches(&words, 0, "Viet", &cs).len(), 2);
    assert_eq!(find_matches(&words, 0, "VIET", &cs).len(), 1);
}

#[test]
fn ignore_diacritics_maps_d_stroke_and_specials() {
    let words = vec![
        mk("đường", 0.0),
        mk("Đức", 60.0),
        mk("Łódź", 100.0),
        mk("Straße", 150.0),
    ];
    assert_eq!(find_matches(&words, 0, "duong", &loose()).len(), 1);
    assert_eq!(find_matches(&words, 0, "duc", &loose()).len(), 1);
    assert_eq!(find_matches(&words, 0, "lodz", &loose()).len(), 1);
    assert_eq!(find_matches(&words, 0, "strasse", &loose()).len(), 1);
    // The query may carry accents too.
    assert_eq!(find_matches(&words, 0, "đuong", &loose()).len(), 1);
}

#[test]
fn exact_mode_keeps_diacritics_significant() {
    let words = vec![mk("Việt", 0.0), mk("Viet", 50.0)];
    let r = find_matches(&words, 0, "Viet", &exact());
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].text, "Viet");
    assert!(find_matches(&words, 0, "duong", &exact()).is_empty());
    let words = vec![mk("đường", 0.0)];
    assert!(find_matches(&words, 0, "duong", &SearchOptions::new(false)).is_empty());
}

#[test]
fn diacritic_rect_spans_whole_original_word() {
    // Even split: 6 chars (NFD) => 10 each.
    let words = vec![mk(NFD_VIET, 0.0)];
    let loose_hit = find_matches(&words, 0, "Viet", &loose());
    let exact_hit = find_matches(&words, 0, NFD_VIET, &exact());
    assert_eq!(loose_hit.len(), 1);
    assert_eq!(loose_hit[0].bounds, exact_hit[0].bounds);
    assert_eq!(loose_hit[0].text, NFD_VIET);
    // "Vie" covers the whole 'e'+marks cluster (chars 0..5 => 50), never
    // splitting the base letter from its marks (which would give 30).
    let part = find_matches(&words, 0, "vie", &loose());
    assert_eq!(part.len(), 1);
    assert!(
        (part[0].bounds[2] - 50.0).abs() < 1e-9,
        "{:?}",
        part[0].bounds
    );
}

#[test]
fn degenerate_queries_do_not_panic() {
    let words = vec![mk(NFC_VIET, 0.0), mk(NFD_VIET, 50.0)];
    for opts in [exact(), loose(), SearchOptions::default()] {
        assert!(find_matches(&words, 0, "", &opts).is_empty());
        let _ = find_matches(&words, 0, "\u{0323}", &opts);
        let _ = find_matches(&words, 0, "\u{0323}\u{0302}", &opts);
        let _ = find_matches(&words, 0, "\u{0302}e", &opts);
    }
    // Folds to empty -> no matches.
    assert!(find_matches(&words, 0, "\u{0323}\u{0302}", &loose()).is_empty());
}

#[test]
fn regex_matches_across_normalisation_forms() {
    // Same pipeline as `search_page_regex_inner`: fold (NFC [+strip]) then map back.
    let words = vec![mk(NFD_VIET, 0.0)];
    let (full, starts) = join_words(&words);
    let run = |pat: &str, opts: SearchOptions| -> Option<SearchResult> {
        let re = build_regex(pat, &opts).unwrap();
        let f = fold(
            &full,
            FoldOpts {
                lower: false,
                strip: opts.ignore_diacritics,
            },
        );
        let m = re.find(&f.text)?;
        let (a, b) = f.orig_range(m.start(), m.end());
        match_result(&words, &starts, 0, a, b)
    };
    assert!(run(NFC_VIET, exact()).is_some());
    assert!(run(NFD_VIET, exact()).is_some());
    assert!(run("Viet", exact()).is_none());
    let hit = run("viet", loose()).unwrap();
    assert_eq!(hit.text, NFD_VIET);
    assert!((hit.bounds[2] - hit.bounds[0] - words[0].width).abs() < 1e-9);
    assert!(build_regex("[invalid", &exact()).is_err());
}

fn vi_doc() -> Option<PdfDocument> {
    let data = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/vi/tieng-viet.pdf"
    ))
    .ok()?;
    Some(PdfDocument::parse(data).unwrap())
}

#[test]
fn vi_fixture_ignore_diacritics_counts() {
    let Some(doc) = vi_doc() else { return };
    let cs_viet = search_document_with(&doc, "Việt", &exact()).unwrap().len();
    assert_eq!(cs_viet, 285);
    // Default exact mode unchanged: plain-ASCII "Viet" only.
    let plain = search_document_with(&doc, "Viet", &exact()).unwrap();
    assert_eq!(
        plain.len(),
        search_document(&doc, "Viet", true).unwrap().len()
    );
    assert!(plain.iter().all(|h| h.text.contains("Viet")));
    // Diacritics ignored: a superset including every "Việt" hit.
    let cs_loose = SearchOptions::new(true).with_ignore_diacritics(true);
    let hits = search_document_with(&doc, "Viet", &cs_loose).unwrap();
    eprintln!(
        "exact Viet={} ignore-diacritics Viet={}",
        plain.len(),
        hits.len()
    );
    assert_eq!(hits.len(), cs_viet + plain.len()); // 285 + 65 = 350
                                                   // matched_text keeps accents.
    assert!(hits.iter().any(|h| h.text.contains("Việt")));
    // Case-insensitive + diacritics: VIET == viet == Việt(loose).
    let a = search_document_with(&doc, "VIET", &loose()).unwrap().len();
    let c = search_document_with(&doc, "Việt", &loose()).unwrap().len();
    assert!(a >= hits.len());
    assert_eq!(a, c);
    // duong matches đường.
    let d = search_document_with(&doc, "duong", &loose()).unwrap();
    assert!(!d.is_empty());
    assert!(d.iter().any(|h| h.text.to_lowercase().contains("đường")));
    assert!(
        search_document_with(&doc, "duong", &SearchOptions::new(false))
            .unwrap()
            .is_empty()
    );
    // Rect of a diacritic-insensitive hit equals the exact hit rect of the same word.
    let ex = search_page_with(&doc, 0, "Việt", &exact()).unwrap();
    if let Some(e) = ex.first() {
        let lo = search_page_with(&doc, 0, "Viet", &cs_loose).unwrap();
        assert!(lo.iter().any(|h| h.bounds == e.bounds && h.text == e.text));
    }
    // Degenerate queries.
    for q in ["", "\u{0323}", "\u{0323}\u{0302}"] {
        let _ = search_page_with(&doc, 0, q, &loose()).unwrap();
        let _ = search_page_with(&doc, 0, q, &exact()).unwrap();
    }
}

#[test]
fn vi_fixture_regex_ignore_diacritics() {
    let Some(doc) = vi_doc() else { return };
    let r_exact = search_document_regex_with(&doc, "Việt", &exact())
        .unwrap()
        .len();
    assert!(r_exact > 0);
    let r = search_document_regex_with(&doc, "viet", &loose())
        .unwrap()
        .len();
    assert!(r >= r_exact);
    assert_eq!(
        search_document_regex_with(&doc, "Viet", &exact())
            .unwrap()
            .len(),
        search_document_regex(&doc, "Viet", true).unwrap().len()
    );
}
