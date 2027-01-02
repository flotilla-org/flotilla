//! A theme's picture, decoded away from the UI's thread into what the native
//! side draws (docs/design/theme-backgrounds.md).
use super::*;
use ::image::{DynamicImage, ImageReader, Limits};
use std::fs::File;
use std::io::BufReader;
use std::panic::catch_unwind;
use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};
use std::thread;
use wheelhouse_core::settings::theme::{linear, luminance};

/// The longest side it is kept at: more is scaled down.
const LONGEST: u32 = 2048;
/// What decoding one may take, which no picture for a window needs more than.
const MOST_BYTES: u64 = 1 << 29;

pub const WHEELHOUSE_PICTURE_WAITING: u32 = 0;
pub const WHEELHOUSE_PICTURE_READY: u32 = 1;
pub const WHEELHOUSE_PICTURE_FAILED: u32 = 2;

struct Pixels {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    seen: (f32, f32),
}

pub struct WheelhousePicture {
    coming: Receiver<Option<Pixels>>,
    pixels: Option<Pixels>,
}

/// A decoded picture: width*height*4 bytes, sRGB with straight alpha, rows
/// top to bottom with no padding. It lives as long as its handle.
#[repr(C)]
pub struct WheelhousePictureView {
    pub width: u32,
    pub height: u32,
    pub rgba: *const u8,
    /// The luminance of its darkest and brightest pixel.
    pub darkest: f32,
    pub brightest: f32,
}

/// Starts decoding the PNG, JPEG or WebP at `path`, and calls `wake` from its
/// own thread once there is something other than WAITING to poll for. Free it
/// with wheelhouse_picture_free, which doesn't wait for it.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picture_open(path: Text, wake: Option<extern "C" fn()>) -> *mut WheelhousePicture {
    let path = path.borrow().unwrap_or("").to_owned();
    let (send, coming) = sync_channel(1);
    // Where no thread starts, the channel closes: it failed.
    let _ = thread::Builder::new().name("wheelhouse-picture".into()).spawn(move || {
        // A decoder that panics is a picture that can't be read, and says so.
        let pixels = catch_unwind(|| read(&path)).unwrap_or(None);
        if let (Ok(()), Some(wake)) = (send.send(pixels), wake) {
            wake();
        }
    });
    Box::into_raw(Box::new(WheelhousePicture { coming, pixels: None }))
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picture_free(h: *mut WheelhousePicture) {
    if !h.is_null() {
        drop(Box::from_raw(h));
    }
}

/// WHEELHOUSE_PICTURE_WAITING to _FAILED; `out` is set when it is ready.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picture_poll(h: *mut WheelhousePicture, out: *mut WheelhousePictureView) -> u32 {
    let h = &mut *h;
    if h.pixels.is_none() {
        match h.coming.try_recv() {
            Ok(pixels) => h.pixels = pixels,
            Err(TryRecvError::Empty) => return WHEELHOUSE_PICTURE_WAITING,
            Err(TryRecvError::Disconnected) => {}
        }
    }
    let Some(pixels) = &h.pixels else { return WHEELHOUSE_PICTURE_FAILED };
    let (darkest, brightest) = pixels.seen;
    *out = WheelhousePictureView { width: pixels.width, height: pixels.height, rgba: pixels.rgba.as_ptr(), darkest, brightest };
    WHEELHOUSE_PICTURE_READY
}

fn read(path: &str) -> Option<Pixels> {
    let mut reader = ImageReader::new(BufReader::new(File::open(path).ok()?)).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MOST_BYTES);
    reader.limits(limits);
    Some(pixels(reader.decode().ok()?))
}

fn pixels(image: DynamicImage) -> Pixels {
    let image = if image.width().max(image.height()) > LONGEST { image.thumbnail(LONGEST, LONGEST) } else { image }.into_rgba8();
    let light: Vec<f32> = (0..=255).map(|byte| linear(byte << 24)[0]).collect();
    let (width, height) = image.dimensions();
    let mut seen = (1.0f32, 0.0f32);
    for pixel in image.pixels() {
        let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(|byte| light[byte as usize]);
        let brightness = luminance([r, g, b, 1.0]);
        seen = (seen.0.min(brightness), seen.1.max(brightness));
    }
    Pixels { width, height, rgba: image.into_raw(), seen }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::image::{ImageFormat, Rgba, RgbaImage};
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;

    static POLLS: Mutex<()> = Mutex::new(());
    static WOKEN: Condvar = Condvar::new();

    extern "C" fn wake() {
        let _polls = POLLS.lock().unwrap();
        WOKEN.notify_all();
    }

    /// What it comes to, asked again only when woken.
    fn poll(h: *mut WheelhousePicture, view: &mut WheelhousePictureView) -> u32 {
        let mut polls = POLLS.lock().unwrap();
        loop {
            let found = unsafe { wheelhouse_picture_poll(h, view) };
            if found != WHEELHOUSE_PICTURE_WAITING {
                return found;
            }
            let (woken, waited) = WOKEN.wait_timeout(polls, Duration::from_secs(20)).unwrap();
            assert!(!waited.timed_out(), "it never woke");
            polls = woken;
        }
    }

    #[test]
    fn a_picture_comes_with_its_darkest_and_brightest() {
        let folder = tempfile::tempdir().unwrap();
        let image = RgbaImage::from_fn(2, 1, |x, _| if x == 0 { Rgba([0, 0, 0, 255]) } else { Rgba([188, 188, 188, 255]) });
        for (name, format) in [("a.png", ImageFormat::Png), ("a.webp", ImageFormat::WebP), ("a.jpg", ImageFormat::Jpeg)] {
            let path = folder.path().join(name);
            let of = DynamicImage::ImageRgba8(image.clone());
            if format == ImageFormat::Jpeg { of.to_rgb8().save_with_format(&path, format) } else { of.save_with_format(&path, format) }
                .unwrap();
            let mut view = WheelhousePictureView { width: 0, height: 0, rgba: std::ptr::null(), darkest: 0.0, brightest: 0.0 };
            unsafe {
                let h = wheelhouse_picture_open(Text::borrowed(path.to_str().unwrap()), Some(wake));
                assert_eq!(poll(h, &mut view), WHEELHOUSE_PICTURE_READY, "{name}");
                assert_eq!((view.width, view.height), (2, 1));
                let rgba = slice(view.rgba, 8).unwrap();
                assert!(rgba[4].abs_diff(188) < 3 && rgba[3] == 255, "{name}: {rgba:?}");
                assert!(view.darkest < 0.01 && (view.brightest - 0.503).abs() < 0.02, "{name}");
                wheelhouse_picture_free(h);
            }
        }
    }

    #[test]
    fn a_large_picture_is_scaled_and_what_is_none_fails() {
        let large = pixels(DynamicImage::ImageRgba8(RgbaImage::new(LONGEST * 2, 8)));
        assert_eq!((large.width, large.height, large.rgba.len()), (LONGEST, 4, LONGEST as usize * 16));
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("words.png");
        std::fs::write(&path, "words").unwrap();
        for path in [path.to_str().unwrap(), "/nowhere/at/all.png"] {
            let mut view = WheelhousePictureView { width: 0, height: 0, rgba: std::ptr::null(), darkest: 0.0, brightest: 0.0 };
            unsafe {
                let h = wheelhouse_picture_open(Text::borrowed(path), Some(wake));
                assert_eq!(poll(h, &mut view), WHEELHOUSE_PICTURE_FAILED);
                wheelhouse_picture_free(h);
            }
        }
    }
}
