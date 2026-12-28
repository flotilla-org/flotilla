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
        }
    }
    pub fn read(&mut self, frame: usize) -> Option<(Stamp, Sample)> {
        let mut next = None;
        self.updates.adopt(&mut next);
        select(&mut self.latest, next, frame)
    }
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
