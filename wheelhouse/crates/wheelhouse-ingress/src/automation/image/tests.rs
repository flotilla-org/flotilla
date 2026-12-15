use std::io::Cursor;

use hegel::generators as gs;
use hegel::TestCase;
use image_webp::WebPDecoder;
use png::Decoder;
use wheelhouse_core::automation::Bounds;

use super::{encode, plan, to_image, Format, Pixels, MAX_SIDE};

/// `bounds` in an image back in logical pixels: the inverse of `to_image`.
fn to_logical(bounds: Bounds, origin: (i64, i64), scale: f64) -> Bounds {
    let back = |v: i64, o: i64| (v as f64 / scale).round() as i64 + o;
    let (x0, y0) = (back(bounds.x, origin.0), back(bounds.y, origin.1));
    let (x1, y1) = (back(bounds.x + bounds.width, origin.0), back(bounds.y + bounds.height, origin.1));
    Bounds { x: x0, y: y0, width: x1 - x0, height: y1 - y0 }
}

fn bounds(tc: &TestCase, within: i64) -> Bounds {
    let x = tc.draw(gs::integers::<i64>().min_value(-within).max_value(within));
    let y = tc.draw(gs::integers::<i64>().min_value(-within).max_value(within));
    let width = tc.draw(gs::integers::<i64>().min_value(0).max_value(within));
    let height = tc.draw(gs::integers::<i64>().min_value(0).max_value(within));
    Bounds { x, y, width, height }
}

#[hegel::test(test_cases = 500)]
fn a_plan_keeps_the_aspect_within_max_and_never_finer_than_its_source(tc: TestCase) {
    let width = tc.draw(gs::integers::<i64>().min_value(1).max_value(20_000));
    let height = tc.draw(gs::integers::<i64>().min_value(1).max_value(20_000));
    let finest = f64::from(tc.draw(gs::integers::<u8>().min_value(1).max_value(4)));
    let max = tc.draw(gs::integers::<u32>().min_value(1).max_value(MAX_SIDE * 2));
    let p = plan(width, height, finest, max);
    let max = max.min(MAX_SIDE);
    assert!(p.width.max(p.height) <= max && p.width >= 1 && p.height >= 1, "{p:?}");
    assert!(p.scale <= finest);
    // Unless the source runs out of pixels first, the longer side is max.
    if p.scale < finest {
        assert_eq!(p.width.max(p.height), max, "{p:?}");
    }
    // Each side is its logical length at the scale, to a pixel.
    for (side, logical) in [(p.width, width), (p.height, height)] {
        assert!((f64::from(side) - logical as f64 * p.scale).abs() <= 1.0 || side == 1, "{p:?}");
    }
}

#[hegel::test(test_cases = 500)]
fn bounds_map_into_an_image_and_back(tc: TestCase) {
    let b = bounds(&tc, 10_000);
    let origin = (
        tc.draw(gs::integers::<i64>().min_value(-10_000).max_value(10_000)),
        tc.draw(gs::integers::<i64>().min_value(-10_000).max_value(10_000)),
    );
    // Downscaled, each image pixel spans 1/scale logical ones: back to within
    // that.
    let scale = f64::from(tc.draw(gs::integers::<u32>().min_value(1).max_value(400))) / 100.0;
    let image = to_image(b, origin, scale);
    let back = to_logical(image, origin, scale);
    let slack = (1.0 / scale).ceil() as i64;
    for (a, z) in [(back.x, b.x), (back.y, b.y), (back.x + back.width, b.x + b.width), (back.y + back.height, b.y + b.height)] {
        assert!((a - z).abs() <= slack, "{b:?} -> {image:?} -> {back:?}");
    }
    // At a whole scale up, exactly.
    let whole = f64::from(tc.draw(gs::integers::<u8>().min_value(1).max_value(3)));
    assert_eq!(to_logical(to_image(b, origin, whole), origin, whole), b);
    // The origin is the image's top left.
    assert_eq!(to_image(Bounds { x: origin.0, y: origin.1, width: 0, height: 0 }, origin, scale).x, 0);
}

// Encoding appends: what the buffer held stays, the image after it.
#[test]
fn encoding_appends_to_its_buffer() {
    let pixels = Pixels { width: 2, height: 1, data: vec![1, 2, 3, 255, 4, 5, 6, 255] };
    for (format, magic) in [(Format::Png, &b"\x89PNG"[..]), (Format::Webp, &b"RIFF"[..])] {
        let mut out = b"kept".to_vec();
        encode(&pixels, format, &mut out).unwrap();
        assert_eq!(&out[..4], b"kept");
        assert_eq!(&out[4..8], magic);
    }
}

#[test]
fn each_encoding_decodes_to_its_pixels() {
    // Opaque: WebP keeps no colour under a transparent pixel.
    let data = [[10, 20, 30, 255], [40, 50, 60, 255], [70, 80, 90, 255], [100, 110, 120, 255]].concat();
    let pixels = Pixels { width: 2, height: 2, data };
    let mut out = Vec::new();
    encode(&pixels, Format::Png, &mut out).unwrap();
    let mut reader = Decoder::new(Cursor::new(&out)).read_info().unwrap();
    let mut decoded = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut decoded).unwrap();
    assert_eq!(decoded, pixels.data);
    out.clear();
    encode(&pixels, Format::Webp, &mut out).unwrap();
    let mut decoder = WebPDecoder::new(Cursor::new(&out)).unwrap();
    let mut decoded = vec![0; decoder.output_buffer_size().unwrap()];
    decoder.read_image(&mut decoded).unwrap();
    assert_eq!(decoded, pixels.data);
}

// Content no node places is blanked under the deepest node holding its
// centre, else the fallback; one the image doesn't show isn't.
