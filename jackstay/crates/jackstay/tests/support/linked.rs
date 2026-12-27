//! What a linked source's tests use in place of a GPU: images in memory, a
//! ready signal that is a counter, and a release timeline the test moves.
#![allow(dead_code, reason = "each test crate uses a different subset")]

use std::{
    ffi::c_void,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use jackstay::{
    acquisition::arena::{ReleaseNotification, ReleaseTimeline},
    consumer::{Config, Linked, NativeFrame, Route, Session, State, Taken},
    frame::{ColorSpace, FrameInfo, PixelFormat, Readiness},
    linked::{Image, Images, Signal},
};
use jackstay_frame::linked::LinkedSource;

/// Handle kinds no system uses: `width * height` RGBA pixels, and a `u64`
/// counter. tests in C repeat them (src/native/c_linked_source.c).
pub const MEMORY_IMAGE: u32 = 0x7fff_0001;
pub const MEMORY_SIGNAL: u32 = 0x7fff_0002;

pub const TIMEOUT: Duration = Duration::from_secs(20);

/// Counts the images that exist.
#[derive(Clone, Default)]
pub struct Memory(pub Arc<AtomicUsize>);

impl Images for Memory {
    fn handle_kind(&self) -> u32 {
        MEMORY_IMAGE
    }
    fn device(&self) -> *mut c_void {
        std::ptr::null_mut()
    }
    fn queue(&self) -> *mut c_void {
        std::ptr::null_mut()
    }
    fn allocate(&self, width: u32, height: u32, _: PixelFormat) -> jackstay::Result<Box<dyn Image>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let pixels = Box::into_raw(vec![0_u8; width as usize * height as usize * 4].into_boxed_slice());
        Ok(Box::new(MemoryImage {
            pixels,
            ready: Box::new(AtomicU64::new(0)),
            live: self.0.clone(),
        }))
    }
}

struct MemoryImage {
    pixels: *mut [u8],
    ready: Box<AtomicU64>,
    live: Arc<AtomicUsize>,
}

// SAFETY: the hand-over decides who touches the pixels, as with a GPU's.
unsafe impl Send for MemoryImage {}
// SAFETY: as above.
unsafe impl Sync for MemoryImage {}

impl Image for MemoryImage {
    fn texture(&self) -> *mut c_void {
        self.pixels.cast()
    }
    fn ready(&self) -> Option<Signal> {
        let signal = std::ptr::from_ref(&*self.ready).cast_mut().cast();
        Some(Signal {
            kind: MEMORY_SIGNAL,
            object: signal,
            viewer: signal,
        })
    }
}

impl Drop for MemoryImage {
    fn drop(&mut self) {
        // SAFETY: from Box::into_raw above, freed once.
        drop(unsafe { Box::from_raw(self.pixels) });
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Fill a source's image with one byte and raise its signal.
pub fn fill(image: &jackstay_frame::linked::Image, width: u32, height: u32, shade: u8) {
    assert_eq!(image.handle_kind(), MEMORY_IMAGE);
    // SAFETY: the source has this image to itself, at the size asked for.
    unsafe { std::ptr::write_bytes(image.texture().cast::<u8>(), shade, width as usize * height as usize * 4) };
    let (kind, signal, value) = image.ready().expect("a signal of its own");
    assert_eq!(kind, MEMORY_SIGNAL);
    // SAFETY: a memory image's signal is a live counter.
    unsafe { &*signal.cast::<AtomicU64>() }.store(value, Ordering::Release);
}

/// The viewer's release timeline, which the test signals as its GPU would.
#[derive(Debug, Default)]
pub struct Reads(Mutex<(u64, Vec<(u64, ReleaseNotification)>)>);

impl Reads {
    pub fn finish(&self, value: u64) {
        let due: Vec<_> = {
            let mut state = self.0.lock().unwrap();
            state.0 = value;
            let (due, waiting) = std::mem::take(&mut state.1).into_iter().partition(|(at, _)| *at <= value);
            state.1 = waiting;
            due
        };
        for (_, notification) in due {
            notification.notify().unwrap();
        }
    }
}

impl ReleaseTimeline for Reads {
    fn completed_value(&self) -> jackstay::Result<u64> {
        Ok(self.0.lock().unwrap().0)
    }
    fn notify_at(&self, value: u64, notification: ReleaseNotification) -> jackstay::Result<()> {
        let mut state = self.0.lock().unwrap();
        if state.0 < value {
            state.1.push((value, notification));
            return Ok(());
        }
        drop(state);
        let _ = notification.notify();
        Ok(())
    }
}

/// A frame as the viewer keeps it: what it was told, and what it reads.
pub enum Shown {
    Copied(FrameInfo, Vec<u8>),
    Held(NativeFrame),
}

impl Shown {
    pub fn info(&self) -> FrameInfo {
        match self {
            Self::Copied(info, _) => *info,
            Self::Held(frame) => frame.info,
        }
    }

    pub fn pixels(&self) -> Vec<u8> {
        match self {
            Self::Copied(_, pixels) => pixels.clone(),
            Self::Held(frame) => {
                assert_eq!(frame.handle_kind, MEMORY_IMAGE);
                if let Readiness::Signal(value) = frame.info.readiness {
                    // SAFETY: the frame borrows its live counter.
                    let ready = unsafe { &*frame.readiness.cast::<AtomicU64>() };
                    assert!(ready.load(Ordering::Acquire) >= value, "published before it was drawn");
                }
                let len = frame.info.width as usize * frame.info.height as usize * 4;
                // SAFETY: the held image has this size and no writer.
                unsafe { std::slice::from_raw_parts(frame.texture.cast::<u8>(), len) }.to_vec()
            }
        }
    }
}

/// A viewer. Nothing in it knows which form of source it shows.
pub struct Viewer {
    pub session: Session,
    pub wakes: mpsc::Receiver<()>,
}

impl Viewer {
    pub fn open(media: String, route: Route) -> Self {
        let (tx, wakes) = mpsc::channel();
        let session = Session::start(Config {
            media,
            input: String::new(),
            route,
            native: None,
            wake: Some(Box::new(move || {
                let _ = tx.send(());
            })),
        })
        .unwrap();
        session.connect(false);
        Self { session, wakes }
    }

    pub fn linked(source: LinkedSource, images: Memory, reads: Arc<Reads>, capacity: usize) -> Self {
        let linked = Linked::new(
            source,
            Box::new(images),
            capacity.try_into().unwrap(),
            PixelFormat::Rgba8Unorm,
            ColorSpace::Srgb,
            Some(reads),
        );
        Self::open(String::new(), Route::Linked(linked))
    }

    /// Wait until the state is as wanted, taking no frame.
    pub fn until(&self, what: &str, wanted: impl Fn(&State) -> bool) -> State {
        let mut state = State::default();
        loop {
            self.session.snapshot(&mut state, false, 0);
            if wanted(&state) {
                return state;
            }
            self.wakes
                .recv_timeout(TIMEOUT)
                .unwrap_or_else(|_| panic!("no {what}: {} / {}", state.media_status.as_str(), state.path_status.as_str()));
        }
    }

    pub fn poll(&self) -> Option<Shown> {
        match self.session.snapshot(&mut State::default(), true, 0) {
            Taken::None => None,
            Taken::Cpu(frame) => Some(Shown::Copied(frame.info, frame.pixels.as_slice().to_vec())),
            Taken::Native(frame) => Some(Shown::Held(frame)),
        }
    }

    pub fn next(&self) -> Shown {
        loop {
            if let Some(shown) = self.poll() {
                return shown;
            }
            self.wakes.recv_timeout(TIMEOUT).expect("a frame");
        }
    }

    /// Done with a frame, all of whose reading `value` covers.
    pub fn release(&self, shown: Shown, value: u64) {
        if let Shown::Held(frame) = shown {
            self.session.release(frame.frame, frame.incarnation, value);
        }
    }
}
