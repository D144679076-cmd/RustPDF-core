//! Bounding-box estimate for text-showing operators, used by the redaction
//! rewriter to decide whether a text op falls inside a redaction zone.

use crate::content::graphics_state::Matrix;
use crate::fonts::types::DEFAULT_DESCENT_EM;

/// Estimate a text span bounding box from the current text/CTM matrices.
///
/// Sizes are taken in **page space** (`Tf` size x the scale of `tm * ctm`), not
/// the raw `Tf` operand, so scaled pages (`cm 0.24 ...`, `Tf 1` under a 24x
/// `Tm`) get a box matching the text (G1-1). Vertically the box spans
/// [`DEFAULT_DESCENT_EM`] below the baseline to a full em above it (generous
/// on top to cover accents); the width is a conservative `0.6 em` per
/// character. The font's real ascent/descent is not resolved here: the
/// rewriter has no font resources, and over-redacting is the safe direction.
pub(super) fn text_bbox(
    text_matrix: &Matrix,
    ctm: &Matrix,
    font_size: f64,
    n_chars: usize,
) -> [f64; 4] {
    let combined = text_matrix.concat(ctm);
    let (tx, ty) = (combined.e, combined.f);
    let fs = font_size.abs();
    let size_y = fs * combined.c.hypot(combined.d);
    let size_x = fs * combined.a.hypot(combined.b);
    let width = size_x * 0.6 * (n_chars.max(1) as f64);
    let (below, above) = (DEFAULT_DESCENT_EM * size_y, size_y);
    if combined.d < 0.0 {
        // Flipped y axis (e.g. a page-level `1 0 0 -1 0 H cm`): "up" is -y.
        [tx, ty - above, tx + width, ty + below]
    } else {
        [tx, ty - below, tx + width, ty + above]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unscaled_box_spans_descent_to_one_em() {
        let b = text_bbox(&Matrix::identity(), &Matrix::identity(), 10.0, 5);
        assert_eq!(b, [0.0, -2.0, 30.0, 10.0]);
    }

    #[test]
    fn box_uses_page_space_size_not_raw_tf() {
        // `Tf 1` under a 12x text matrix is a 12 pt run.
        let tm = Matrix {
            a: 12.0,
            b: 0.0,
            c: 0.0,
            d: 12.0,
            e: 100.0,
            f: 200.0,
        };
        let b = text_bbox(&tm, &Matrix::identity(), 1.0, 1);
        assert!((b[1] - (200.0 - 2.4)).abs() < 1e-9, "{b:?}");
        assert!((b[3] - 212.0).abs() < 1e-9, "{b:?}");
        assert!((b[2] - (100.0 + 7.2)).abs() < 1e-9, "{b:?}");
        // A shrinking page-level `cm` shrinks the box with it (no over-cover).
        let cm = Matrix {
            a: 0.5,
            b: 0.0,
            c: 0.0,
            d: 0.5,
            e: 0.0,
            f: 0.0,
        };
        let b = text_bbox(&Matrix::identity(), &cm, 10.0, 1);
        assert!((b[3] - 5.0).abs() < 1e-9, "{b:?}");
    }

    #[test]
    fn flipped_y_axis_points_the_box_downwards() {
        let flip = Matrix {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: -1.0,
            e: 0.0,
            f: 100.0,
        };
        let b = text_bbox(&Matrix::identity(), &flip, 10.0, 1);
        assert_eq!(b[1], 90.0);
        assert!((b[3] - 102.0).abs() < 1e-9, "{b:?}");
    }
}
