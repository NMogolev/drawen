//! NV12 to RGBA conversion shared by every hardware backend.
//!
//! The math mirrors `paleo-h264`'s converter: integer fixed-point,
//! limited-range BT.601 below 720 lines and BT.709 at or above, so a hardware
//! picture and a software picture of the same frame agree.

/// Fixed-point coefficients scaled by 1024, limited range.
struct Coefficients {
    luma: i32,
    r_v: i32,
    g_u: i32,
    g_v: i32,
    b_u: i32,
}

impl Coefficients {
    const BT_601: Self = Self {
        luma: 1192,
        r_v: 1634,
        g_u: 400,
        g_v: 833,
        b_u: 2066,
    };

    const BT_709: Self = Self {
        luma: 1192,
        r_v: 1836,
        g_u: 218,
        g_v: 546,
        b_u: 2163,
    };
}

/// Converts a semi-planar 4:2:0 picture into tightly packed RGBA.
///
/// `y` holds `y_stride` bytes per luma row and `uv` holds `uv_stride` bytes per
/// interleaved chroma row (U first, then V). `out` is resized to
/// `width * height * 4` bytes and fully overwritten. Degenerate sizes clear
/// `out` instead of panicking, matching the software converter.
pub(crate) fn nv12_to_rgba(
    width: usize,
    height: usize,
    y: &[u8],
    y_stride: usize,
    uv: &[u8],
    uv_stride: usize,
    out: &mut Vec<u8>,
) {
    out.clear();
    let Some(pixels) = width
        .checked_mul(height)
        .filter(|_| width > 0 && height > 0)
    else {
        return;
    };
    out.resize(pixels * 4, 0);

    let coefficients = if height >= 720 {
        Coefficients::BT_709
    } else {
        Coefficients::BT_601
    };
    let chroma_width = width / 2;

    for row in 0..height {
        let chroma_row = row / 2;
        let Some(y_row) = y.get(row * y_stride..row * y_stride + width) else {
            out.clear();
            return;
        };
        let Some(uv_row) =
            uv.get(chroma_row * uv_stride..chroma_row * uv_stride + chroma_width * 2)
        else {
            out.clear();
            return;
        };
        let Some(out_row) = out.get_mut(row * width * 4..(row + 1) * width * 4) else {
            out.clear();
            return;
        };

        for x in 0..width {
            let chroma_column = x / 2;
            let Some(&u) = uv_row.get(chroma_column * 2) else {
                out.clear();
                return;
            };
            let Some(&v) = uv_row.get(chroma_column * 2 + 1) else {
                out.clear();
                return;
            };
            let luma = i32::from(y_row[x]) - 16;
            let u = i32::from(u) - 128;
            let v = i32::from(v) - 128;
            let scaled_luma = coefficients.luma * luma;

            let pixel = &mut out_row[x * 4..x * 4 + 4];
            pixel[0] = clamp8((scaled_luma + coefficients.r_v * v + 512) >> 10);
            pixel[1] =
                clamp8((scaled_luma - coefficients.g_u * u - coefficients.g_v * v + 512) >> 10);
            pixel[2] = clamp8((scaled_luma + coefficients.b_u * u + 512) >> 10);
            pixel[3] = 255;
        }
    }
}

fn clamp8(value: i32) -> u8 {
    u8::try_from(value.clamp(0, 255)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nv12(width: usize, height: usize, y: u8, u: u8, v: u8) -> (Vec<u8>, Vec<u8>) {
        let y_plane = vec![y; width * height];
        let mut uv_plane = Vec::new();
        for _ in 0..(width / 2) * (height / 2) {
            uv_plane.push(u);
            uv_plane.push(v);
        }
        (y_plane, uv_plane)
    }

    #[test]
    fn converts_neutral_grey() {
        let (y, uv) = nv12(4, 2, 126, 128, 128);
        let mut out = Vec::new();
        nv12_to_rgba(4, 2, &y, 4, &uv, 4, &mut out);
        assert_eq!(out.len(), 4 * 2 * 4);
        for pixel in out.as_chunks::<4>().0 {
            assert!(pixel[0].abs_diff(128) <= 1, "{pixel:?}");
            assert_eq!(pixel[0], pixel[1]);
            assert_eq!(pixel[1], pixel[2]);
            assert_eq!(pixel[3], 255);
        }
    }

    #[test]
    fn clamps_out_of_range_samples() {
        // Maximum luma with no blue and maximum red (BT.601 below 720 lines).
        let (y, uv) = nv12(2, 2, 255, 0, 255);
        let mut out = Vec::new();
        nv12_to_rgba(2, 2, &y, 2, &uv, 2, &mut out);
        for pixel in out.as_chunks::<4>().0 {
            assert_eq!(pixel[0], 255);
            assert_eq!(pixel[1], 225);
            assert_eq!(pixel[2], 20);
            assert_eq!(pixel[3], 255);
        }

        // Blue pushes red below zero and blue above 255.
        let (y, uv) = nv12(2, 2, 16, 255, 0);
        nv12_to_rgba(2, 2, &y, 2, &uv, 2, &mut out);
        for pixel in out.as_chunks::<4>().0 {
            assert_eq!(pixel[0], 0);
            assert_eq!(pixel[2], 255);
        }
    }

    #[test]
    fn honors_strides_wider_than_the_picture() {
        let width = 4;
        let height = 2;
        let y_stride = 8;
        let uv_stride = 8;
        let mut y = vec![0; y_stride * height];
        let mut uv = vec![128; uv_stride * (height / 2)];
        for row in 0..height {
            for x in 0..width {
                y[row * y_stride + x] = 126;
            }
        }
        for row in 0..height / 2 {
            for x in 0..width / 2 {
                uv[row * uv_stride + x * 2] = 128;
                uv[row * uv_stride + x * 2 + 1] = 128;
            }
        }
        let mut out = Vec::new();
        nv12_to_rgba(width, height, &y, y_stride, &uv, uv_stride, &mut out);
        for pixel in out.as_chunks::<4>().0 {
            assert!(pixel[0].abs_diff(128) <= 1, "{pixel:?}");
        }
    }

    #[test]
    fn ignores_degenerate_frames() {
        let mut out = vec![7; 8];
        nv12_to_rgba(0, 0, &[], 0, &[], 0, &mut out);
        assert_eq!(out, []);
    }
}
