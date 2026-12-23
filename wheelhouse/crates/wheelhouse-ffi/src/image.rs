//! PNG decoding for the native side: Kitty images, colour-emoji strikes and
//! the application icon (#5114).
use super::*;
use png::{ColorType, Decoder, Transformations};
use std::{ffi::c_void, io::Cursor, slice};

/// The widest or tallest image wh_image_decode accepts, in pixels.
pub const WH_IMAGE_MAX_DIMENSION: u32 = 16384;
/// The most pixels wh_image_decode accepts: 2^26, or 256 MiB of RGBA.
pub const WH_IMAGE_MAX_PIXELS: u64 = 1 << 26;

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];

/// alloc returns size bytes aligned to align, or NULL. The library never
/// frees them. alloc must not call back into the library.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WhImageAllocator {
    pub alloc: Option<unsafe extern "C" fn(user: *mut c_void, size: usize, align: usize) -> *mut c_void>,
    pub user: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WhImage {
    pub width: u32,
    pub height: u32,
    /// width*height*4 bytes from the allocator: straight-alpha RGBA8, rows
    /// top to bottom with no padding.
    pub rgba: *mut u8,
}

/// Decodes a PNG to 8-bit RGBA as stb_image, which this replaced, did:
/// 16-bit samples keep their high byte, gamma and colour profiles are
/// ignored, and an animated PNG gives its default image. Returns 1 and fills
/// out on success. Returns 0, leaving out untouched, for anything else: data
/// that is not a PNG, or is malformed or truncated, or whose header names an
/// image wider or taller than WH_IMAGE_MAX_DIMENSION or larger than
/// WH_IMAGE_MAX_PIXELS. An image over the limits is refused before anything
/// is allocated for it; one that fails while decoding leaves its allocation
/// unfreed.
#[no_mangle]
pub unsafe extern "C" fn wh_image_decode(data: *const u8, len: usize, alloc: WhImageAllocator, out: *mut WhImage) -> u32 {
    let Some(alloc_fn) = alloc.alloc else { return 0 };
    if out.is_null() || (data.is_null() && len != 0) {
        return 0;
    }
    let data = if len == 0 { &[][..] } else { slice::from_raw_parts(data, len) };
    let decoded = catch_unwind(AssertUnwindSafe(|| {
        decode(data, |size| {
            let pixels = alloc_fn(alloc.user, size, 1).cast::<u8>();
            (!pixels.is_null()).then(|| slice::from_raw_parts_mut(pixels, size))
        })
    }));
    match decoded {
        Ok(Some(image)) => {
            *out = image;
            1
        }
        _ => 0,
    }
}

fn decode<'a>(data: &[u8], alloc: impl FnOnce(usize) -> Option<&'a mut [u8]>) -> Option<WhImage> {
    let (width, height) = header_size(data)?;
    if width == 0 || height == 0 || width > WH_IMAGE_MAX_DIMENSION || height > WH_IMAGE_MAX_DIMENSION {
        return None;
    }
    let pixels = u64::from(width) * u64::from(height);
    if pixels > WH_IMAGE_MAX_PIXELS || !palettes_whole(data) {
        return None;
    }
    let mut decoder = Decoder::new(Cursor::new(data));
    // stb skips these chunks; reading them would only spend memory.
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    // ALPHA gives gray-alpha or RGBA, so every pixel is two or four bytes.
    decoder.set_transformations(Transformations::EXPAND | Transformations::ALPHA | Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let pixels = usize::try_from(pixels).ok()?;
    let rgba = alloc(pixels * 4)?;
    // The decoder refuses a default frame of another size than IHDR's.
    let frame = reader.next_frame(rgba).ok()?;
    if frame.color_type == ColorType::GrayscaleAlpha {
        // From the end, so each pixel's source is read before it is written over.
        for i in (0..pixels).rev() {
            let (gray, alpha) = (rgba[i * 2], rgba[i * 2 + 1]);
            rgba[i * 4..i * 4 + 4].copy_from_slice(&[gray, gray, gray, alpha]);
        }
    }
    Some(WhImage { width, height, rgba: rgba.as_mut_ptr() })
}

/// The size IHDR gives, read before the decoder allocates anything.
fn header_size(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 24 || data[..8] != SIGNATURE || &data[12..16] != b"IHDR" {
        return None;
    }
    let be32 = |at: usize| u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    Some((be32(16), be32(20)))
}

/// Whether every whole PLTE chunk holds whole entries. png 0.18.1 panics
/// expanding one that does not; stb refused it.
fn palettes_whole(data: &[u8]) -> bool {
    let mut pos = 8;
    while let Some(head) = data.get(pos..pos + 8) {
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        match &head[4..8] {
            b"PLTE" if !len.is_multiple_of(3) => return false,
            b"IEND" => break,
            _ => {}
        }
        pos = pos.saturating_add(12).saturating_add(len);
    }
    true
}
