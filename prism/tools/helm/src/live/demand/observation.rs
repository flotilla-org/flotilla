//! A trusted, latest-value rehearsal input. The show frame is monotonic even
//! when a deck seeks. A producer restart advances generation, independently
//! of the transport epoch. No interpolation or extrapolation across loss.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stamp {
    pub generation: u64,
    pub sequence: u64,
    pub frame: usize,
    pub until: usize,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    stamp: Stamp,
    sample: Sample,
}

pub(super) struct Input {
    updates: Rehearsal<Packet>,
    latest: Option<Packet>,
    origin_ns: Option<u64>,
    trace: bool,
}

fn decode(text: &str) -> Result<Packet, String> {
    let p: Packet = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if p.stamp.frame >= p.stamp.until
        || !p
            .sample
            .faders
            .iter()
            .chain(&p.sample.pads)
            .all(|x| (0.0..=1.0).contains(x))
    {
        return Err("invalid interval or panel reading".into());
    }
    Ok(p)
}

impl Input {
    pub fn open(path: PathBuf) -> Self {
        Self {
            updates: Rehearsal::watch(path, decode).expect("observation input unavailable"),
            latest: None,
            trace: std::env::var_os("HELM_SOURCE_TRACE").is_some(),
            origin_ns: std::env::var("HELM_SOURCE_ORIGIN_NS").ok().map(|v| {
                v.parse()
                    .expect("expected same-host monotonic origin in ns")
            }),
        }
    }
    // Keep exposure, score and presentation on their own clocks. Only
    // observation validity uses the shared publisher time domain.
    pub fn read(&mut self, local: usize) -> (usize, Option<(Stamp, Sample)>) {
        let frame = self.origin_ns.map_or(local, source_frame);
        if self.trace {
            eprintln!("observed {local} {frame}");
        }
        let mut next = None;
        self.updates.adopt(&mut next);
        (frame, select(&mut self.latest, next, frame))
    }
}

#[cfg(target_os = "macos")]
fn source_frame(origin: u64) -> usize {
    let now = prism_native_surface::receipts::now_ns();
    let elapsed = now.checked_sub(origin).expect("source origin in future");
    (u128::from(elapsed) * 60 / 1_000_000_000) as usize
}

#[cfg(not(target_os = "macos"))]
fn source_frame(_: u64) -> usize {
    panic!("no shared host clock configured")
}

fn select(
    latest: &mut Option<Packet>,
    next: Option<Packet>,
    frame: usize,
) -> Option<(Stamp, Sample)> {
    if let Some(new) = next {
        let n = new.stamp;
        if n.frame <= frame
            && latest.is_none_or(|p| {
                let s = p.stamp;
                n.generation > s.generation
                    || (n.generation == s.generation
                        && n.sequence > s.sequence
                        && n.frame >= s.frame)
            })
        {
            *latest = Some(new);
        }
    }
    // Keep the watermark after expiry. A delayed packet cannot resurrect a
    // retired generation, even if its declared expiry lies in the future.
    latest
        .filter(|p| frame < p.stamp.until)
        .map(|p| (p.stamp, p.sample))
}

#[test]
fn lease_expires_even_while_an_old_process_keeps_sending() {
    let packet = |generation, sequence, frame, until| {
        Some(Packet {
            stamp: Stamp {
                generation,
                sequence,
                frame,
                until,
            },
            sample: signal(2),
        })
    };
    let mut v = None;
    assert!(select(&mut v, packet(1, 8, 2, 7), 2).is_some());
    assert!(select(&mut v, packet(1, 7, 3, 10), 7).is_none());
    assert!(select(&mut v, packet(2, 1, 7, 9), 7).is_some());
    assert!(select(&mut v, packet(1, 99, 8, 12), 9).is_none());
    assert!(select(&mut v, packet(2, 1, 7, 12), 9).is_none());
    assert!(select(&mut v, packet(2, 2, 10, 12), 9).is_none());
}
