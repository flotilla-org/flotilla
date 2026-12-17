//! Colour conversion between the 8-bit RGB a CPU publication carries and the
//! planar Y'CbCr a software video codec takes, in BT.709 studio (limited)
//! range. Fixed point with 16 fractional bits; one pass, no allocation.
//!
//! 4:2:0 chroma is taken from the average of each 2x2 block; 4:4:4 keeps every
//! sample. Decoding upsamples 4:2:0 by repetition.

use jackstay::model::PixelFormat;

/// The order of the colour bytes in a 4-byte pixel. Alpha is ignored on the
/// way in and written opaque on the way out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rgb {
    Bgra,
    Rgba,
}

impl Rgb {
    /// The byte order of a descriptor's pixel format, if it is one of ours.
    #[must_use]
    pub fn from_pixel_format(format: u32) -> Option<Self> {
        match format {
            f if f == PixelFormat::Bgra8Unorm as u32 => Some(Self::Bgra),
            f if f == PixelFormat::Rgba8Unorm as u32 => Some(Self::Rgba),
            _ => None,
        }
    }

    fn offsets(self) -> (usize, usize, usize) {
        match self {
            Self::Bgra => (2, 1, 0),
            Self::Rgba => (0, 1, 2),
        }
    }
}

/// Three writable planes with their strides in bytes.
pub struct PlanesMut<'a> {
    pub y: &'a mut [u8],
    pub u: &'a mut [u8],
    pub v: &'a mut [u8],
    pub strides: [usize; 3],
    /// True for 4:2:0, false for 4:4:4.
    pub subsampled: bool,
}

/// Three readable planes with their strides in bytes.
pub struct Planes<'a> {
    pub y: &'a [u8],
    pub u: &'a [u8],
    pub v: &'a [u8],
    pub strides: [usize; 3],
    pub subsampled: bool,
    pub full_range: bool,
}

const SHIFT: u32 = 16;
const HALF: i32 = 1 << (SHIFT - 1);
const KR: f64 = 0.2126;
const KB: f64 = 0.0722;

fn fixed(v: f64) -> i32 {
    (v * f64::from(1u32 << SHIFT)).round() as i32
}

struct Forward {
    y: [i32; 3],
    cb: [i32; 3],
    cr: [i32; 3],
}

fn forward() -> Forward {
    let kg = 1.0 - KR - KB;
    let ys = 219.0 / 255.0;
    let cs = 224.0 / 255.0;
    Forward {
        y: [fixed(KR * ys), fixed(kg * ys), fixed(KB * ys)],
        cb: [
            fixed(-KR / (2.0 * (1.0 - KB)) * cs),
            fixed(-kg / (2.0 * (1.0 - KB)) * cs),
            fixed(0.5 * cs),
        ],
        cr: [
            fixed(0.5 * cs),
            fixed(-kg / (2.0 * (1.0 - KR)) * cs),
            fixed(-KB / (2.0 * (1.0 - KR)) * cs),
        ],
    }
}

fn clamp8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// Converts `width` x `height` pixels at `stride` bytes per row into `out`.
///
/// # Panics
/// If a buffer is shorter than its dimensions and stride need.
pub fn rgb_to_yuv(pixels: &[u8], stride: usize, width: usize, height: usize, order: Rgb, out: &mut PlanesMut<'_>) {
    let f = forward();
    let (ro, go, bo) = order.offsets();
    let luma = |r: i32, g: i32, b: i32| clamp8(((f.y[0] * r + f.y[1] * g + f.y[2] * b + HALF) >> SHIFT) + 16);
    let chroma = |c: &[i32; 3], r: i32, g: i32, b: i32| clamp8(((c[0] * r + c[1] * g + c[2] * b + HALF) >> SHIFT) + 128);
    for row in 0..height {
        let src = &pixels[row * stride..row * stride + width * 4];
        let dst = &mut out.y[row * out.strides[0]..row * out.strides[0] + width];
        for (x, px) in src.as_chunks::<4>().0.iter().enumerate() {
            dst[x] = luma(i32::from(px[ro]), i32::from(px[go]), i32::from(px[bo]));
        }
    }
    if out.subsampled {
        for cy in 0..height.div_ceil(2) {
            for cx in 0..width.div_ceil(2) {
                let (mut r, mut g, mut b, mut n) = (0, 0, 0, 0);
                for y in (cy * 2)..(cy * 2 + 2).min(height) {
                    for x in (cx * 2)..(cx * 2 + 2).min(width) {
                        let px = &pixels[y * stride + x * 4..y * stride + x * 4 + 4];
                        r += i32::from(px[ro]);
                        g += i32::from(px[go]);
                        b += i32::from(px[bo]);
                        n += 1;
                    }
                }
                let (r, g, b) = ((r + n / 2) / n, (g + n / 2) / n, (b + n / 2) / n);
                out.u[cy * out.strides[1] + cx] = chroma(&f.cb, r, g, b);
                out.v[cy * out.strides[2] + cx] = chroma(&f.cr, r, g, b);
            }
        }
    } else {
        for row in 0..height {
            let src = &pixels[row * stride..row * stride + width * 4];
            for (x, px) in src.as_chunks::<4>().0.iter().enumerate() {
                let (r, g, b) = (i32::from(px[ro]), i32::from(px[go]), i32::from(px[bo]));
                out.u[row * out.strides[1] + x] = chroma(&f.cb, r, g, b);
                out.v[row * out.strides[2] + x] = chroma(&f.cr, r, g, b);
            }
        }
    }
}

/// Converts planes into tightly packed 4-byte pixels (`width * 4` per row).
///
/// # Panics
/// If a buffer is shorter than its dimensions and stride need.
pub fn yuv_to_rgb(planes: &Planes<'_>, width: usize, height: usize, order: Rgb, out: &mut [u8]) {
    let (ro, go, bo) = order.offsets();
    let (ys, cs, y0) = if planes.full_range {
        (1.0, 1.0, 0)
    } else {
        (255.0 / 219.0, 255.0 / 224.0, 16)
    };
    let kg = 1.0 - KR - KB;
    let y_mul = fixed(ys);
    let r_cr = fixed(2.0 * (1.0 - KR) * cs);
    let g_cb = fixed(-2.0 * (1.0 - KB) * KB / kg * cs);
    let g_cr = fixed(-2.0 * (1.0 - KR) * KR / kg * cs);
    let b_cb = fixed(2.0 * (1.0 - KB) * cs);
    let shift = usize::from(planes.subsampled);
    for row in 0..height {
        let crow = row >> shift;
        let dst = &mut out[row * width * 4..(row + 1) * width * 4];
        for (x, px) in dst.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let cx = x >> shift;
            let y = (i32::from(planes.y[row * planes.strides[0] + x]) - y0) * y_mul;
            let cb = i32::from(planes.u[crow * planes.strides[1] + cx]) - 128;
            let cr = i32::from(planes.v[crow * planes.strides[2] + cx]) - 128;
            px[ro] = clamp8((y + r_cr * cr + HALF) >> SHIFT);
            px[go] = clamp8((y + g_cb * cb + g_cr * cr + HALF) >> SHIFT);
            px[bo] = clamp8((y + b_cb * cb + HALF) >> SHIFT);
            px[3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(subsampled: bool, order: Rgb, pixels: &[u8], width: usize, height: usize) -> Vec<u8> {
        let cw = if subsampled { width.div_ceil(2) } else { width };
        let ch = if subsampled { height.div_ceil(2) } else { height };
        let (mut y, mut u, mut v) = (vec![0; width * height], vec![0; cw * ch], vec![0; cw * ch]);
        rgb_to_yuv(
            pixels,
            width * 4,
            width,
            height,
            order,
            &mut PlanesMut {
                y: &mut y,
                u: &mut u,
                v: &mut v,
                strides: [width, cw, cw],
                subsampled,
            },
        );
        let mut out = vec![0; width * height * 4];
        yuv_to_rgb(
            &Planes {
                y: &y,
                u: &u,
                v: &v,
                strides: [width, cw, cw],
                subsampled,
                full_range: false,
            },
            width,
            height,
            order,
            &mut out,
        );
        out
    }

    #[test]
    fn primaries_map_to_bt709_studio_values() {
        // BT.709 limited range: white 235/128/128, black 16/128/128, red Y=63.
        let px = [255, 255, 255, 255, 0, 0, 0, 255, 255, 0, 0, 255];
        let (mut y, mut u, mut v) = ([0u8; 3], [0u8; 3], [0u8; 3]);
        rgb_to_yuv(
            &px,
            12,
            3,
            1,
            Rgb::Rgba,
            &mut PlanesMut {
                y: &mut y,
                u: &mut u,
                v: &mut v,
                strides: [3, 3, 3],
                subsampled: false,
            },
        );
        assert_eq!((y[0], u[0], v[0]), (235, 128, 128));
        assert_eq!((y[1], u[1], v[1]), (16, 128, 128));
        assert_eq!((y[2], u[2], v[2]), (63, 102, 240));
    }

    #[test]
    fn full_chroma_round_trips_within_two_levels() {
        let (w, h) = (7, 5);
        let pixels: Vec<u8> = (0..w * h)
            .flat_map(|i| [(i * 37) as u8, (i * 91) as u8, (i * 13) as u8, 255])
            .collect();
        for order in [Rgb::Bgra, Rgb::Rgba] {
            let out = round_trip(false, order, &pixels, w, h);
            for (a, b) in pixels.iter().zip(&out) {
                assert!((i32::from(*a) - i32::from(*b)).abs() <= 2, "{a} vs {b}");
            }
        }
    }

    #[test]
    fn subsampled_flat_blocks_round_trip_and_odd_edges_are_covered() {
        // Flat 2x2 blocks survive 4:2:0 exactly enough; the odd last row and
        // column take their chroma from a partial block.
        let (w, h) = (5, 3);
        let colour = |x: usize, y: usize| -> [u8; 4] {
            match (x / 2 + y / 2) % 3 {
                0 => [200, 30, 40, 255],
                1 => [20, 180, 60, 255],
                _ => [90, 90, 220, 255],
            }
        };
        let pixels: Vec<u8> = (0..h).flat_map(|y| (0..w).flat_map(move |x| colour(x, y))).collect();
        let out = round_trip(true, Rgb::Rgba, &pixels, w, h);
        for (a, b) in pixels.iter().zip(&out) {
            assert!((i32::from(*a) - i32::from(*b)).abs() <= 2, "{a} vs {b}");
        }
    }
}
