//! HarfBuzz-class text shaping for complex-script rendering (GSUB glyph
//! substitution + GPOS positioning) via the `rustybuzz` port of HarfBuzz.
//!
//! Hooked into [`super::page_renderer`] `draw_text_span`: spans whose text
//! contains complex-script codepoints (Arabic, Hebrew, Indic, SEA scripts…)
//! are shaped against the resolved TrueType face and drawn glyph-by-glyph
//! with shaped advances/offsets. CID (Type0) spans are skipped — their
//! streams already carry producer-shaped glyph IDs.
//!
//! Plain-Latin spans stay on the existing per-character path, so their
//! rendering is byte-for-byte unchanged.

/// One shaped glyph (HarfBuzz output, font units).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapedGlyph {
    /// Glyph ID in the font (HarfBuzz output).
    pub gid: u16,
    /// Index of the original character this glyph belongs to (cluster).
    pub cluster: usize,
    /// Horizontal advance in font units.
    pub x_advance: f32,
    /// Horizontal offset from the pen position in font units.
    pub x_offset: f32,
    /// Vertical offset from the baseline in font units (up = positive).
    pub y_offset: f32,
}

/// A shaped text run: glyphs plus the face's units-per-em scale.
#[derive(Debug, Clone)]
pub struct ShapedRun {
    pub glyphs: Vec<ShapedGlyph>,
    /// `units_per_em` of the shaped face (advances/offsets divide by this).
    pub upem: f32,
}

/// Codepoints whose scripts require GSUB/GPOS shaping (contextual forms,
/// reordering, mark attachment). Presentation forms (U+FB50–U+FEFF) are
/// already shaped and stay on the plain path.
pub fn needs_shaping(text: &str) -> bool {
    text.chars().any(|c| {
        // Arabic (incl. supplement + extended), Hebrew — no joining forms,
        // but RTL visual order matters — Syriac, Thaana, N'Ko, Samaritan,
        // Mandaic, Indic, South-East Asian, Adlam.
        matches!(
            c,
            '\u{0600}'..='\u{06FF}'
                | '\u{0590}'..='\u{05FF}'
                | '\u{0750}'..='\u{077F}'
                | '\u{08A0}'..='\u{08FF}'
                | '\u{0700}'..='\u{074F}'
                | '\u{0780}'..='\u{07BF}'
                | '\u{0900}'..='\u{097F}'
                | '\u{0980}'..='\u{09FF}'
                | '\u{0A00}'..='\u{0A7F}'
                | '\u{0A80}'..='\u{0AFF}'
                | '\u{0B00}'..='\u{0B7F}'
                | '\u{0B80}'..='\u{0BFF}'
                | '\u{0C00}'..='\u{0C7F}'
                | '\u{0C80}'..='\u{0CFF}'
                | '\u{0D00}'..='\u{0D7F}'
                | '\u{0D80}'..='\u{0DFF}'
                | '\u{0E00}'..='\u{0EFF}'
                | '\u{1780}'..='\u{17FF}'
                | '\u{1000}'..='\u{109F}'
                | '\u{1E900}'..='\u{1E95F}'
        )
    })
}

/// True when the run's first strong-bidi character is RTL (HarfBuzz only
/// produces visual order when shaped with an RTL direction).
fn is_rtl(text: &str) -> bool {
    for c in text.chars() {
        if matches!(
            c,
            '\u{0590}'..='\u{05FF}'  // Hebrew
            | '\u{0600}'..='\u{06FF}' | '\u{0750}'..='\u{077F}' | '\u{08A0}'..='\u{08FF}'
            | '\u{0700}'..='\u{074F}' | '\u{0780}'..='\u{07BF}' // Syriac, Thaana
            | '\u{1E900}'..='\u{1E95F}' // Adlam
        ) {
            return true;
        }
        // First strong LTR character ends the search (UBA rule P2/P3).
        if c.is_alphabetic() && !matches!(c, '\u{0590}'..='\u{08FF}') {
            return false;
        }
    }
    false
}

/// Shape a Unicode run against a TrueType/OpenType face.
///
/// Returns `None` when the face can't be parsed or produces no glyphs.
/// RTL runs are shaped with an RTL direction so glyphs come back in
/// visual (left-to-right draw) order.
pub fn shape(face_bytes: &[u8], text: &str) -> Option<ShapedRun> {
    let face = rustybuzz::Face::from_slice(face_bytes, 0)?;
    let upem = face.units_per_em();
    if upem <= 0 {
        return None;
    }
    let mut buf = rustybuzz::UnicodeBuffer::new();
    if is_rtl(text) {
        buf.set_direction(rustybuzz::Direction::RightToLeft);
    }
    buf.push_str(text);
    let out = rustybuzz::shape(&face, &[], buf);
    let glyphs: Vec<ShapedGlyph> = out
        .glyph_infos()
        .iter()
        .zip(out.glyph_positions())
        .map(|(g, p)| ShapedGlyph {
            gid: g.glyph_id as u16,
            cluster: g.cluster as usize,
            x_advance: p.x_advance as f32,
            x_offset: p.x_offset as f32,
            y_offset: p.y_offset as f32,
        })
        .collect();
    if glyphs.is_empty() {
        return None;
    }
    Some(ShapedRun {
        glyphs,
        upem: upem as f32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTO_NASKH: &[u8] = include_bytes!(
        "../../../commercial-fonts/noto/NotoNaskhArabic-hinted/NotoNaskhArabic-Regular.ttf"
    );

    #[test]
    fn needs_shaping_scripts() {
        assert!(needs_shaping("سلام"));
        assert!(needs_shaping("שלום"));
        assert!(needs_shaping("नमस्ते"));
        assert!(!needs_shaping("Hello, World!"));
        assert!(!needs_shaping(""));
    }

    #[test]
    fn arabic_shape_produces_contextual_forms() {
        // "سلام" (4 codepoints) shapes into joined contextual forms — the
        // glyph IDs must differ from the raw cmap lookup of each codepoint,
        // and the glyph count may differ (lam-alef ligature).
        let run = shape(NOTO_NASKH, "سلام").expect("shape");
        assert!(run.upem > 0.0);
        assert!(!run.glyphs.is_empty());
        // Not all glyphs can equal the isolated cmap forms of the 4 chars:
        // joining forces contextual substitutions.
        let isolated: Vec<u16> = "سلام"
            .chars()
            .filter_map(|c| {
                rustybuzz::Face::from_slice(NOTO_NASKH, 0)?
                    .tables()
                    .cmap?
                    .subtables
                    .get(0)
                    .and_then(|s| s.glyph_index(c as u32).map(|g| g.0))
            })
            .collect();
        let shaped_gids: Vec<u16> = run.glyphs.iter().map(|g| g.gid).collect();
        assert_ne!(
            shaped_gids, isolated,
            "shaped run must substitute contextual forms"
        );
    }

    #[test]
    fn rtl_direction_reverses_cluster_order() {
        // RTL shaping emits glyphs in visual order: the first output glyph
        // must belong to the LAST cluster (the first logical character sits
        // visually rightmost for Arabic).
        let run = shape(NOTO_NASKH, "سلام").expect("shape");
        let first = run.glyphs[0].cluster;
        let last = run.glyphs.last().unwrap().cluster;
        assert!(
            first >= last,
            "first glyph cluster {first} must not precede last {last} for RTL"
        );
    }

    #[test]
    fn latin_shape_is_identity_passthrough() {
        // Latin text shaped with no GSUB hits yields one glyph per char with
        // cmap-matching IDs — safe baseline if shaping is ever enabled there.
        let run = shape(NOTO_NASKH, "abc").expect("shape");
        assert_eq!(run.glyphs.len(), 3);
        assert_eq!(
            run.glyphs.iter().map(|g| g.cluster).collect::<Vec<_>>(),
            [0, 1, 2]
        );
    }

    #[test]
    fn invalid_face_errors() {
        assert!(shape(&[0u8; 8], "سلام").is_none());
    }
}
