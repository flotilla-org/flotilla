//! A synthetic CPU publication for the link tests.
#![allow(dead_code)]

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use jackstay::{
    acquisition::arena::{ArenaConfig, FrameDescriptor},
    input::{Config, Event, Operation, Outcome, Work},
    local::{Endpoint, Scope, Transport},
    model::PixelFormat,
};
use jackstay_producer::{Builder, Frame, Producer, Source};

/// Starts a synthetic publication of `width` x `height` BGRA frames at about
/// 60 frames a second, on a Local Endpoint unique to this process and `name`.
pub fn start(name: &str, width: u32, height: u32) -> (Source, Endpoint) {
    start_with(
        name,
        Synthetic {
            width,
            height,
            next: 0,
            last: None,
            resize: None,
            text: Arc::default(),
            published: Arc::default(),
        },
    )
}

/// Starts `synthetic` as a publication; the arena fits its larger size.
pub fn start_with(name: &str, synthetic: Synthetic) -> (Source, Endpoint) {
    let (width, height) = match synthetic.resize {
        Some((_, w, h)) => (synthetic.width.max(w), synthetic.height.max(h)),
        None => (synthetic.width, synthetic.height),
    };
    let endpoint = endpoint(name);
    let source = Builder::new(
        endpoint.clone(),
        ArenaConfig {
            resource_capacity: 6,
            retained_history: 2,
            producer_reserve: 1,
            payload_capacity: (width * height * 4) as usize,
            memory_budget: 256 << 20,
            max_incarnations: 4,
            drain_timeout: Duration::from_secs(5),
        },
        Config::default(),
        synthetic,
    )
    .start()
    .unwrap();
    (source, endpoint)
}

/// A Jackstay endpoint for this user, unique to this process and `name`.
pub fn endpoint(name: &str) -> Endpoint {
    Endpoint::new(Scope::User, &format!("jsn-{name}-{}", std::process::id()), Transport::LocalStream).unwrap()
}

/// A connected pair of link sockets.
pub fn link_pair() -> (jackstay_net::link::Socket, jackstay_net::link::Socket) {
    let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
    (a.into(), b.into())
}

/// Colour bars with a white block whose column follows the sequence.
pub fn pattern(width: u32, height: u32, sequence: u64) -> Vec<u8> {
    let block_x = (sequence as u32 * 16) % (width - 32);
    let mut px = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let bar = (x * 4 / width) as u8;
            let block = (block_x..block_x + 32).contains(&x) && (32..64).contains(&y);
            let (r, g, b) = if block {
                (250, 250, 250)
            } else {
                (bar * 60, 200 - bar * 40, 40 + bar * 50)
            };
            px.extend_from_slice(&[b, g, r, 255]);
        }
    }
    px
}

pub struct Synthetic {
    pub width: u32,
    pub height: u32,
    pub next: u64,
    pub last: Option<Instant>,
    /// From this sequence on, frames have this size.
    pub resize: Option<(u64, u32, u32)>,
    /// Text input events executed, in order.
    pub text: Arc<Mutex<Vec<String>>>,
    /// The newest sequence handed to the source.
    pub published: Arc<AtomicU64>,
}

impl Synthetic {
    /// The size of frame `sequence`.
    #[must_use]
    pub fn size(&self, sequence: u64) -> (u32, u32) {
        match self.resize {
            Some((from, w, h)) if sequence >= from => (w, h),
            _ => (self.width, self.height),
        }
    }
}

impl Producer for Synthetic {
    fn frame(&mut self) -> Option<Frame> {
        if self.last.is_some_and(|t| t.elapsed() < Duration::from_millis(16)) {
            return None;
        }
        self.last = Some(Instant::now());
        self.next += 1;
        self.published.store(self.next, Ordering::Release);
        let (width, height) = self.size(self.next);
        Some(Frame {
            descriptor: FrameDescriptor {
                sequence: self.next,
                width,
                height,
                stride: width * 4,
                pixel_format: PixelFormat::Bgra8Unorm as u32,
                ..Default::default()
            },
            bytes: pattern(width, height, self.next),
        })
    }
    fn execute(&mut self, work: Work) -> Outcome {
        match work.operation {
            Operation::Cleanup { .. } => Outcome::Executed,
            Operation::Event(Event::Text(text)) => {
                self.text.lock().unwrap().push(text);
                Outcome::Executed
            }
            Operation::Event(_) => Outcome::Unsupported,
        }
    }
}

pub fn mean_abs_diff(a: &[u8], b: &[u8]) -> f64 {
    let sum: u64 = a.iter().zip(b).map(|(x, y)| u64::from(x.abs_diff(*y))).sum();
    sum as f64 / a.len() as f64
}
