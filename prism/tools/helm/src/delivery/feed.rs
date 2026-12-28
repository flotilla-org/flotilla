//! Sample once per viewer turn. A publisher retry must not read a newer input.
use super::{
    observation::{Input, Stamp},
    Sample, Take,
};
use std::time::Instant;

pub(super) enum Feed {
    Recorded(Take),
    Live {
        input: Input,
        origin: Option<Instant>,
        prior: Option<Option<Stamp>>,
        trace: bool,
    },
}

#[derive(Clone, Copy)]
pub(super) struct Reading {
    pub frame: u64,
    pub seconds: f32,
    pub sample: Sample,
    pub stamp: Option<Stamp>,
}

impl Reading {
    // A newer sample from the same source may arrive while the last
    // picture is still useful. A new generation retires it immediately.
    pub fn accepts(self, old: Option<Stamp>) -> bool {
        match (self.stamp, old) {
            (Some(now), Some(old)) => {
                now.generation == old.generation && self.frame < old.until as u64
            }
            (None, None) => true,
            _ => false,
        }
    }
}

impl Feed {
    pub fn open(take: Option<Take>, path: Option<std::path::PathBuf>) -> Self {
        if let Some(path) = path {
            Self::Live {
                input: Input::open(path),
                origin: None,
                prior: None,
                trace: std::env::var_os("HELM_OBSERVATION_TRACE").is_some(),
            }
        } else {
            Self::Recorded(take.expect("missing take"))
        }
    }

    pub fn trace(&self, frame: u64, shown: Option<Reading>) {
        if matches!(self, Self::Live { trace: true, .. }) {
            let owner = shown.and_then(|r| r.stamp);
            eprintln!(
                "turn {frame} {} {} {}",
                shown.map_or(-1., |r| r.seconds),
                owner.map_or(0, |s| s.generation),
                owner.map_or(0, |s| s.sequence)
            );
        }
    }

    pub fn read(&mut self, request: u64, export: Option<f32>) -> Reading {
        match self {
            Self::Recorded(take) => {
                let count = take.frames.len() as u64;
                let frame = export.map_or(request % count, tick);
                Reading {
                    frame,
                    seconds: export.unwrap_or(frame as f32 / 60.),
                    sample: take.frames[(frame % count) as usize].input,
                    stamp: None,
                }
            }
            Self::Live {
                input,
                origin,
                prior,
                trace,
            } => {
                // Tick independently of display cadence, queue stalls and clip wrap.
                let seconds = origin
                    .get_or_insert_with(Instant::now)
                    .elapsed()
                    .as_secs_f32();
                // The observation protocol uses 60 ticks/s. Only discretise the
                // sample lookup. The camera needs the full exposure time.
                let (frame, reading) = input.read(tick(seconds) as usize);
                let (stamp, sample) = reading.map_or(
                    (
                        None,
                        Sample {
                            faders: [0.; 6],
                            pads: [0.; 15],
                        },
                    ),
                    |(stamp, sample)| (Some(stamp), sample),
                );
                if *trace && *prior != Some(stamp) {
                    eprintln!(
                        "observation {}",
                        serde_json::json!({"tick":frame,"stamp":stamp,"input":sample})
                    );
                    *prior = Some(stamp);
                }
                Reading {
                    frame: frame as u64,
                    seconds,
                    sample,
                    stamp,
                }
            }
        }
    }
}

fn tick(seconds: f32) -> u64 {
    (seconds as f64 * 60. + 1e-5).floor() as u64
}
