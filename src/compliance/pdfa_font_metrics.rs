//! Descriptor metrics read straight from a TrueType font program.
//!
//! The PDF/A font embedder needs `FontBBox`, `Ascent`, `Descent`, `CapHeight`,
//! `ItalicAngle` and pitch information for a `/FontDescriptor`. Those live in the
//! `head`, `hhea`, `OS/2` and `post` tables, which [`crate::fonts::truetype`]
//! does not expose, so this module reads just those few fields. Everything is
//! bounds-checked and returns `None` instead of panicking (R1).

/// Metrics scaled to the PDF 1000-unit glyph space.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FontProgramMetrics {
    /// `[llx, lly, urx, ury]` from `head`.
    pub bbox: [i64; 4],
    /// Typographic ascent from `hhea`.
    pub ascent: i64,
    /// Typographic descent from `hhea` (negative below baseline).
    pub descent: i64,
    /// Cap height from `OS/2` v2+, else estimated from the ascent.
    pub cap_height: i64,
    /// Italic angle in degrees (counter-clockwise from vertical) from `post`.
    pub italic_angle: f64,
    /// `post.isFixedPitch` is non-zero.
    pub fixed_pitch: bool,
    /// `OS/2.usWeightClass` (400 when `OS/2` is absent).
    pub weight_class: u16,
}

fn u16_at(d: &[u8], off: usize) -> Option<u16> {
    let b = d.get(off..off.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

fn i16_at(d: &[u8], off: usize) -> Option<i16> {
    u16_at(d, off).map(|v| v as i16)
}

fn u32_at(d: &[u8], off: usize) -> Option<u32> {
    let b = d.get(off..off.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Locate a table by tag and return its bytes.
fn table<'a>(data: &'a [u8], tag: &[u8; 4]) -> Option<&'a [u8]> {
    let num = u16_at(data, 4)? as usize;
    for i in 0..num {
        let rec = 12usize.checked_add(i.checked_mul(16)?)?;
        if data.get(rec..rec.checked_add(4)?)? == tag {
            let off = u32_at(data, rec + 8)? as usize;
            let len = u32_at(data, rec + 12)? as usize;
            return data.get(off..off.checked_add(len)?);
        }
    }
    None
}

/// Read descriptor metrics from TrueType bytes, or `None` if `head`/`hhea` are
/// missing or truncated.
pub(crate) fn read_metrics(data: &[u8]) -> Option<FontProgramMetrics> {
    let head = table(data, b"head")?;
    let hhea = table(data, b"hhea")?;
    let upm = u16_at(head, 18)?.max(1) as f64;
    let scale = |v: i16| (v as f64 * 1000.0 / upm).round() as i64;

    let bbox = [
        scale(i16_at(head, 36)?),
        scale(i16_at(head, 38)?),
        scale(i16_at(head, 40)?),
        scale(i16_at(head, 42)?),
    ];
    let ascent = scale(i16_at(hhea, 4)?);
    let descent = scale(i16_at(hhea, 6)?);

    let os2 = table(data, b"OS/2");
    let weight_class = os2.and_then(|t| u16_at(t, 4)).unwrap_or(400);
    let cap_height = os2
        .filter(|t| u16_at(t, 0).is_some_and(|v| v >= 2))
        .and_then(|t| i16_at(t, 88))
        .map(scale)
        .filter(|&c| c > 0)
        .unwrap_or_else(|| (ascent as f64 * 0.8).round() as i64);

    let post = table(data, b"post");
    let italic_angle = post
        .and_then(|t| u32_at(t, 4))
        .map(|v| (v as i32) as f64 / 65536.0)
        .unwrap_or(0.0);
    let fixed_pitch = post.and_then(|t| u32_at(t, 12)).is_some_and(|v| v != 0);

    Some(FontProgramMetrics {
        bbox,
        ascent,
        descent,
        cap_height,
        italic_angle,
        fixed_pitch,
        weight_class,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_input_returns_none() {
        assert!(read_metrics(&[]).is_none());
        assert!(read_metrics(&[0, 1, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0]).is_none());
    }

    #[test]
    fn bundled_sans_has_sane_metrics() {
        let bytes = crate::fonts::font_resolver::resolve_strict("Helvetica").unwrap();
        let m = read_metrics(&bytes).unwrap();
        assert!(m.ascent > 0 && m.descent < 0);
        assert!(m.bbox[2] > m.bbox[0] && m.bbox[3] > m.bbox[1]);
        assert!(m.cap_height > 500 && m.cap_height < 900);
        assert!(!m.fixed_pitch);
    }

    #[test]
    fn bundled_mono_is_fixed_pitch_and_italic_has_angle() {
        let mono = crate::fonts::font_resolver::resolve_strict("Courier").unwrap();
        assert!(read_metrics(&mono).unwrap().fixed_pitch);
        let it = crate::fonts::font_resolver::resolve_strict("Helvetica-Oblique").unwrap();
        assert!(read_metrics(&it).unwrap().italic_angle < 0.0);
    }
}
