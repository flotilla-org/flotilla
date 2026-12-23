//! wh_image_decode against stb_image, which it replaced (#5114): the same
//! pixels for every PNG in the corpus, and for damaged ones nothing but a
//! clean refusal within the stated limits.
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    fs,
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    ptr, slice,
    sync::Once,
};

use hegel::generators as gs;
use wheelhouse_ffi::*;

/// What one call asked of the allocator, and the pixels it decoded.
#[derive(Default)]
struct Arena {
    requests: Vec<usize>,
    blocks: Vec<Vec<u8>>,
}

unsafe extern "C" fn arena_alloc(user: *mut c_void, size: usize, _align: usize) -> *mut c_void {
    let arena = &mut *(user as *mut Arena);
    arena.requests.push(size);
    arena.blocks.push(vec![0xa5; size]);
    arena.blocks.last_mut().unwrap().as_mut_ptr().cast()
}

/// The decoded size and pixels, or None for a refusal.
fn decode(data: &[u8], arena: &mut Arena) -> Option<(u32, u32, Vec<u8>)> {
    let mut out = WhImage { width: 0, height: 0, rgba: ptr::null_mut() };
    let alloc = WhImageAllocator { alloc: Some(arena_alloc), user: (arena as *mut Arena).cast() };
    let ok = unsafe { wh_image_decode(data.as_ptr(), data.len(), alloc, &mut out) };
    if ok == 0 {
        assert!(out.rgba.is_null(), "a refusal leaves out untouched");
        return None;
    }
    let size = out.width as usize * out.height as usize * 4;
    assert_eq!(arena.requests, [size], "one allocation, exactly the image");
    Some((out.width, out.height, unsafe { slice::from_raw_parts(out.rgba, size) }.to_vec()))
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3))
}

fn wheelhouse() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Each corpus file's PNGs, as stb_reference.c finds them: a .png file is
/// one PNG, damaged or not; any other file holds well-formed PNGs inside it.
fn corpus() -> Vec<(String, Vec<u8>)> {
    let list = fs::read_to_string(wheelhouse().join("crates/wheelhouse-ffi/tests/image/corpus.txt")).unwrap();
    let mut streams = vec![];
    for name in list.lines() {
        let data = fs::read(wheelhouse().join(name)).unwrap();
        if name.ends_with(".png") {
            streams.push((name.to_string(), data));
        } else {
            for (at, png) in embedded_pngs(&data) {
                streams.push((format!("{name}#{at}"), png.to_vec()));
            }
        }
    }
    streams
}

fn embedded_pngs(data: &[u8]) -> Vec<(usize, &[u8])> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    let mut found = vec![];
    let mut at = 0;
    while at + 8 <= data.len() {
        if &data[at..at + 8] != SIGNATURE {
            at += 1;
            continue;
        }
        let mut pos = at + 8;
        let end = loop {
            if pos + 12 > data.len() {
                break None;
            }
            let len = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
            let iend = &data[pos + 4..pos + 8] == b"IEND";
            if len + 12 > data.len() - pos {
                break None;
            }
            pos += 12 + len;
            if iend {
                break Some(pos);
            }
        };
        match end {
            Some(end) => {
                found.push((at, &data[at..end]));
                at = end;
            }
            None => at += 1,
        }
    }
    found
}

/// PngSuite's damaged files that stb decoded: it checks no CRC, and these
/// two have a wrong one. The Rust decoder refuses them.
const STB_IGNORED_CRC: [&str; 2] = ["xcsn0g01.png", "xhdn0g08.png"];

#[test]
fn every_corpus_png_decodes_to_the_bytes_stb_gave() {
    let reference = fs::read_to_string(wheelhouse().join("crates/wheelhouse-ffi/tests/image/stb-reference.txt")).unwrap();
    let reference: Vec<&str> = reference.lines().filter(|l| !l.starts_with('#')).collect();
    let streams = corpus();
    assert_eq!(streams.len(), reference.len(), "the corpus changed: regenerate stb-reference.txt (stb_reference.c says how)");
    let mut decoded = 0;
    for ((name, data), want) in streams.iter().zip(&reference) {
        let got = match decode(data, &mut Arena::default()) {
            Some((w, h, rgba)) => {
                decoded += 1;
                format!("{name} {w}x{h} {:016x}", fnv1a(&rgba))
            }
            None => format!("{name} refused"),
        };
        if STB_IGNORED_CRC.iter().any(|f| name.ends_with(f)) {
            assert_eq!(got, format!("{name} refused"));
            assert!(want.starts_with(name.as_str()) && !want.ends_with("refused"), "{want}");
            continue;
        }
        assert_eq!(&got, want);
    }
    // PngSuite, the icon, and every colour-emoji strike in Noto Color Emoji.
    assert!(decoded > 3800, "{decoded}");
}

/// Rewrites IHDR's size, with a CRC that matches, so only the limits stand
/// between the header and an allocation.
fn with_size(png: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut png = png.to_vec();
    png[16..20].copy_from_slice(&width.to_be_bytes());
    png[20..24].copy_from_slice(&height.to_be_bytes());
    let crc = crc32(&png[12..29]);
    png[29..33].copy_from_slice(&crc.to_be_bytes());
    png
}

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |mut c, &b| {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb88320 ^ (c >> 1) } else { c >> 1 };
        }
        c
    })
}

fn small_png() -> Vec<u8> {
    fs::read(wheelhouse().join("crates/wheelhouse-ffi/tests/image/pngsuite/basn6a08.png")).unwrap()
}

#[test]
fn an_image_over_the_limits_is_refused_before_it_is_allocated() {
    let png = small_png();
    let max = WH_IMAGE_MAX_DIMENSION;
    let square = (WH_IMAGE_MAX_PIXELS as f64).sqrt() as u32;
    for (w, h) in [(max + 1, 1), (1, max + 1), (u32::MAX, u32::MAX), (max, max), (square + 1, square), (0, 32), (32, 0)] {
        let mut arena = Arena::default();
        assert!(decode(&with_size(&png, w, h), &mut arena).is_none(), "{w}x{h}");
        assert!(arena.requests.is_empty(), "{w}x{h} allocated {:?}", arena.requests);
    }
    // At the limit the header is believed, and the short data then refused.
    let mut arena = Arena::default();
    assert!(decode(&with_size(&png, max, WH_IMAGE_MAX_PIXELS as u32 / max), &mut arena).is_none());
    assert_eq!(arena.requests, [WH_IMAGE_MAX_PIXELS as usize * 4]);
}

#[test]
fn bad_arguments_are_refused() {
    let png = small_png();
    let mut out = WhImage { width: 0, height: 0, rgba: ptr::null_mut() };
    let mut arena = Arena::default();
    let alloc = WhImageAllocator { alloc: Some(arena_alloc), user: (&mut arena as *mut Arena).cast() };
    unsafe {
        assert_eq!(wh_image_decode(png.as_ptr(), png.len(), WhImageAllocator { alloc: None, user: ptr::null_mut() }, &mut out), 0);
        assert_eq!(wh_image_decode(png.as_ptr(), png.len(), alloc, ptr::null_mut()), 0);
        assert_eq!(wh_image_decode(ptr::null(), 0, alloc, &mut out), 0);
        assert_eq!(wh_image_decode(ptr::null(), 8, alloc, &mut out), 0);
    }
    assert!(arena.requests.is_empty());
    unsafe extern "C" fn no_memory(_: *mut c_void, _: usize, _: usize) -> *mut c_void {
        ptr::null_mut()
    }
    let alloc = WhImageAllocator { alloc: Some(no_memory), user: ptr::null_mut() };
    assert_eq!(unsafe { wh_image_decode(png.as_ptr(), png.len(), alloc, &mut out) }, 0);
}

thread_local! {
    static PANICS: Cell<u64> = const { Cell::new(0) };
}

/// Panics on this thread so far, counted by a hook installed once; the
/// decoder's own catch_unwind would otherwise hide them.
fn panics() -> u64 {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let default = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            PANICS.with(|n| n.set(n.get() + 1));
            default(info)
        }));
    });
    PANICS.with(Cell::get)
}

thread_local! {
    static SEEDS: RefCell<Vec<Vec<u8>>> = RefCell::new(
        corpus().into_iter().filter(|(name, _)| name.contains("pngsuite/") && !name.contains("/x")).map(|(_, png)| png).collect(),
    );
}

/// A damaged PNG never panics the decoder, never allocates more than the
/// image its header names, and never yields an image over the limits.
#[hegel::test(test_cases = 400)]
fn a_damaged_png_is_decoded_or_refused_cleanly(tc: hegel::TestCase) {
    let seeds = SEEDS.with(|s| s.borrow().clone());
    let mut png = seeds[tc.draw(gs::integers::<usize>().max_value(seeds.len() - 1))].clone();
    for _ in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(8)) {
        match tc.draw(gs::integers::<u8>().max_value(4)) {
            0 => {
                let at = tc.draw(gs::integers::<usize>().max_value(png.len() - 1));
                png[at] = tc.draw(gs::integers::<u8>());
            }
            1 => {
                let len = tc.draw(gs::integers::<usize>().max_value(png.len()));
                png.truncate(len.max(1));
            }
            2 => {
                let at = tc.draw(gs::integers::<usize>().max_value(png.len()));
                let bytes = tc.draw(gs::vecs(gs::integers::<u8>()).max_size(64));
                png.splice(at..at, bytes);
            }
            3 if png.len() >= 33 => {
                let w = tc.draw(gs::integers::<u32>().max_value(1 << 20));
                let h = tc.draw(gs::integers::<u32>().max_value(1 << 20));
                png = with_size(&png, w, h);
            }
            _ => {
                let at = tc.draw(gs::integers::<usize>().max_value(png.len() - 1));
                let len = tc.draw(gs::integers::<usize>().max_value(png.len() - at));
                png.drain(at..at + len);
                if png.is_empty() {
                    png.push(0);
                }
            }
        }
    }
    let before = panics();
    let mut arena = Arena::default();
    let result = panic::catch_unwind(AssertUnwindSafe(|| decode(&png, &mut arena)));
    assert_eq!(panics(), before, "the decoder panicked");
    let result = result.unwrap();
    assert!(arena.requests.len() <= 1);
    if let Some(&size) = arena.requests.first() {
        assert!(size as u64 <= WH_IMAGE_MAX_PIXELS * 4);
        assert!(png.len() >= 24);
        let (w, h) = (u32::from_be_bytes(png[16..20].try_into().unwrap()), u32::from_be_bytes(png[20..24].try_into().unwrap()));
        assert_eq!(size as u64, u64::from(w) * u64::from(h) * 4, "the allocation is the header's image");
    }
    if let Some((w, h, _)) = result {
        assert!(w <= WH_IMAGE_MAX_DIMENSION && h <= WH_IMAGE_MAX_DIMENSION);
    }
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
    chunk.extend_from_slice(kind);
    chunk.extend_from_slice(data);
    chunk.extend_from_slice(&crc32(&chunk[4..]).to_be_bytes());
    chunk
}

/// An animated PNG whose default image is a frame smaller than the header
/// says: the spec forbids it, and the decoder must not hand over a buffer
/// only partly written.
#[test]
fn a_default_frame_smaller_than_the_header_is_refused() {
    let png = small_png();
    let idat = png.windows(4).position(|w| w == b"IDAT").unwrap() - 4;
    let mut fctl = 0u32.to_be_bytes().to_vec();
    for v in [16u32, 16, 0, 0] {
        fctl.extend_from_slice(&v.to_be_bytes());
    }
    fctl.extend_from_slice(&[0, 1, 0, 1, 0, 0]);
    let mut apng = png[..idat].to_vec();
    apng.extend(chunk(b"acTL", &[0, 0, 0, 1, 0, 0, 0, 0]));
    apng.extend(chunk(b"fcTL", &fctl));
    apng.extend_from_slice(&png[idat..]);
    assert!(decode(&apng, &mut Arena::default()).is_none());
}

/// A palette of part entries, which panicked png 0.18.1 (found by fuzzing
/// against stb, which refused it).
#[test]
fn a_palette_of_part_entries_is_refused() {
    let png = fs::read(wheelhouse().join("crates/wheelhouse-ffi/tests/image/pngsuite/basn3p02.png")).unwrap();
    let plte = png.windows(4).position(|w| w == b"PLTE").unwrap() - 4;
    let len = u32::from_be_bytes(png[plte..plte + 4].try_into().unwrap()) as usize;
    for extra in [1u8, 2] {
        let mut body = png[plte + 8..plte + 8 + len].to_vec();
        body.extend(std::iter::repeat_n(0x40, extra as usize));
        let mut bad = png[..plte].to_vec();
        bad.extend(chunk(b"PLTE", &body));
        bad.extend_from_slice(&png[plte + 12 + len..]);
        let before = panics();
        let result = decode(&bad, &mut Arena::default());
        assert_eq!(panics(), before, "the decoder panicked");
        assert!(result.is_none());
    }
}
