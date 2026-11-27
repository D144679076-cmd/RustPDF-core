//! Text folding for search: Unicode normalisation, case folding and
//! diacritic stripping, with a byte-offset map back to the original text.
//!
//! The source text is split into *clusters* (a starter character plus the
//! combining marks that follow it). Each cluster is folded independently and
//! every folded byte remembers the byte range of the cluster it came from, so
//! a match always maps back to whole original clusters: a base letter is
//! never separated from its marks, and a match that ends inside the expansion
//! of one cluster (`ß` -> `ss`) rounds up to the end of that cluster.
//!
//! # Folding rules
//! * Default (`strip == false`): each cluster is normalised to NFC, so
//!   `e` + U+0323 + U+0302 and the precomposed `ệ` compare equal.
//! * `strip == true` (diacritic-insensitive): each cluster is decomposed
//!   (NFD), all combining marks (General Category Mn/Mc/Me) are dropped, and
//!   letters that have no canonical decomposition are mapped explicitly, see
//!   [`strip_special`].
//! * `lower == true` lowercases the result (Unicode `to_lowercase`).
//!
//! Without the `search` feature the `unicode-normalization` tables are not
//! compiled in: clusters are single chars, NFC is the identity and `strip`
//! has no effect (case folding still works).

/// How a string is folded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FoldOpts {
    /// Lowercase the text (case-insensitive matching).
    pub lower: bool,
    /// Remove diacritics (diacritic-insensitive matching).
    pub strip: bool,
}

#[cfg(feature = "search")]
mod imp {
    use unicode_normalization::char::{canonical_combining_class, is_combining_mark};
    use unicode_normalization::UnicodeNormalization;

    /// True for combining characters that attach to the preceding starter.
    pub fn is_mark(c: char) -> bool {
        canonical_combining_class(c) != 0 || is_combining_mark(c)
    }

    pub fn push_nfc(cluster: &str, out: &mut String) {
        out.extend(cluster.nfc());
    }

    pub fn push_stripped(cluster: &str, out: &mut String) {
        for c in cluster.nfd() {
            if is_combining_mark(c) {
                continue;
            }
            if !super::strip_special(c, out) {
                out.push(c);
            }
        }
    }
}

#[cfg(not(feature = "search"))]
mod imp {
    pub fn is_mark(_c: char) -> bool {
        false
    }
    pub fn push_nfc(cluster: &str, out: &mut String) {
        out.push_str(cluster);
    }
    pub fn push_stripped(cluster: &str, out: &mut String) {
        out.push_str(cluster);
    }
}

/// Map letters that do not decompose canonically to their base letters,
/// pushing the replacement onto `out`. Returns `false` if `c` is not special.
///
/// `đ/Đ` (Vietnamese), `ð/Ð`, `ø/Ø`, `ł/Ł`, `ı` (dotless i), `æ/Æ`, `œ/Œ`
/// and `ß` (-> `ss`). Case is preserved (`Æ` -> `AE`).
#[cfg(feature = "search")]
fn strip_special(c: char, out: &mut String) -> bool {
    let r = match c {
        'đ' | 'ð' => "d",
        'Đ' | 'Ð' => "D",
        'ø' => "o",
        'Ø' => "O",
        'ł' => "l",
        'Ł' => "L",
        'ı' => "i",
        'æ' => "ae",
        'Æ' => "AE",
        'œ' => "oe",
        'Œ' => "OE",
        'ß' => "ss",
        _ => return false,
    };
    out.push_str(r);
    true
}

/// Fold one cluster into `out`.
fn fold_cluster(cluster: &str, opts: FoldOpts, out: &mut String) {
    let mut buf = String::with_capacity(cluster.len());
    if opts.strip {
        imp::push_stripped(cluster, &mut buf);
    } else {
        imp::push_nfc(cluster, &mut buf);
    }
    if opts.lower {
        for c in buf.chars() {
            out.extend(c.to_lowercase());
        }
    } else {
        out.push_str(&buf);
    }
}

/// Iterate `(byte_start, cluster)` over `s`.
fn clusters(s: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut idx = 0;
    std::iter::from_fn(move || {
        if idx >= s.len() {
            return None;
        }
        let start = idx;
        let mut it = s[idx..].char_indices();
        let (_, first) = it.next()?;
        let mut end = start + first.len_utf8();
        for (i, c) in it {
            if !imp::is_mark(c) {
                break;
            }
            end = start + i + c.len_utf8();
        }
        idx = end;
        Some((start, &s[start..end]))
    })
}

/// A folded string plus the map from folded bytes to original byte ranges.
#[derive(Debug, Clone)]
pub struct Folded {
    /// The folded text.
    pub text: String,
    /// Per folded byte: start byte of the originating cluster.
    start: Vec<usize>,
    /// Per folded byte: end byte (exclusive) of the originating cluster.
    end: Vec<usize>,
}

impl Folded {
    /// Convert a folded byte range `[f_start, f_end)` to the byte range of
    /// the original text, widened to whole clusters. An empty or out-of-range
    /// request yields an empty range.
    pub fn orig_range(&self, f_start: usize, f_end: usize) -> (usize, usize) {
        if f_start >= f_end || f_end > self.start.len() {
            let p = self.start.get(f_start).copied().unwrap_or(0);
            return (p, p);
        }
        (self.start[f_start], self.end[f_end - 1])
    }
}

/// Fold `s` according to `opts`, keeping the offset map.
pub fn fold(s: &str, opts: FoldOpts) -> Folded {
    let mut text = String::with_capacity(s.len());
    let mut start = Vec::with_capacity(s.len());
    let mut end = Vec::with_capacity(s.len());
    for (i, cl) in clusters(s) {
        let before = text.len();
        fold_cluster(cl, opts, &mut text);
        let n = text.len() - before;
        start.resize(start.len() + n, i);
        end.resize(end.len() + n, i + cl.len());
    }
    Folded { text, start, end }
}

/// Fold `s` without an offset map (for queries and regex patterns).
pub fn fold_str(s: &str, opts: FoldOpts) -> String {
    let mut out = String::with_capacity(s.len());
    for (_, cl) in clusters(s) {
        fold_cluster(cl, opts, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOWER: FoldOpts = FoldOpts {
        lower: true,
        strip: false,
    };
    const STRIP: FoldOpts = FoldOpts {
        lower: false,
        strip: true,
    };
    const BOTH: FoldOpts = FoldOpts {
        lower: true,
        strip: true,
    };
    const NONE: FoldOpts = FoldOpts {
        lower: false,
        strip: false,
    };

    #[test]
    fn lower_only_maps_length_changing_chars() {
        let orig = "İx ẞy";
        let f = fold(orig, LOWER);
        for (fi, _) in f.text.char_indices() {
            assert!(orig.is_char_boundary(f.orig_range(fi, fi + 1).0));
        }
        let pos = f.text.find('y').unwrap();
        assert_eq!(&orig[f.orig_range(pos, pos + 1).0..], "y");
        // A match ending inside the expansion of 'İ' widens to the whole char.
        assert_eq!(f.orig_range(0, 1), (0, 'İ'.len_utf8()));
    }

    #[test]
    fn empty_and_degenerate_ranges_do_not_panic() {
        let f = fold("abc", NONE);
        assert_eq!(f.orig_range(1, 1), (1, 1));
        assert_eq!(f.orig_range(2, 99).0, 2);
        assert_eq!(fold("", BOTH).text, "");
        assert_eq!(f.orig_range(50, 60), (0, 0));
    }

    #[cfg(feature = "search")]
    mod norm {
        use super::*;

        #[test]
        fn nfd_composes_to_nfc() {
            let nfd = "Vie\u{0323}\u{0302}t"; // e + dot below + circumflex
            let f = fold(nfd, NONE);
            assert_eq!(f.text, "Việt");
            // The whole 3-char cluster maps back; nothing is split.
            let s = f.text.find('ệ').unwrap();
            let (a, b) = f.orig_range(s, s + 'ệ'.len_utf8());
            assert_eq!(&nfd[a..b], "e\u{0323}\u{0302}");
            // Different mark order (canonical reordering) also composes.
            assert_eq!(fold_str("e\u{0302}\u{0323}", NONE), "ệ");
        }

        #[test]
        fn strip_removes_marks_and_maps_specials() {
            assert_eq!(fold_str("Việt đường Đ", STRIP), "Viet duong D");
            assert_eq!(fold_str("VIỆT", BOTH), "viet");
            assert_eq!(fold_str("Việt", BOTH), "viet");
            assert_eq!(
                fold_str("Łódź Øre Æon œuf Straße ı", BOTH),
                "lodz ore aeon oeuf strasse i"
            );
            assert_eq!(fold_str("Æ", STRIP), "AE");
        }

        #[test]
        fn strip_range_covers_whole_original_cluster() {
            let orig = "Việt";
            let f = fold(orig, BOTH);
            assert_eq!(f.text, "viet");
            // folded "e" (byte 2) maps to the entire 'ệ'.
            let (a, b) = f.orig_range(2, 3);
            assert_eq!(&orig[a..b], "ệ");
            // 'ß' -> "ss": matching just the first 's' widens to 'ß'.
            let g = fold("Straße", BOTH);
            let p = g.text.find("ss").unwrap();
            let (a, b) = g.orig_range(p, p + 1);
            assert_eq!(&"Straße"[a..b], "ß");
        }

        #[test]
        fn combining_mark_only_input_folds_to_empty_under_strip() {
            assert_eq!(fold_str("\u{0323}\u{0302}", STRIP), "");
            // Exact mode keeps the lone marks (no panic).
            assert_eq!(fold_str("\u{0323}", NONE), "\u{0323}");
        }
    }

    #[cfg(not(feature = "search"))]
    #[test]
    fn without_feature_strip_is_a_noop() {
        assert_eq!(fold_str("Việt", STRIP), "Việt");
    }
}
