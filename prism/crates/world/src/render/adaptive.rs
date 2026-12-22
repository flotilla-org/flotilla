//! One shared scale for a primary lens and its companion, held for the whole tick.
//! Keep camera projection, simulation, UI and output at their requested sizes.
use crate::meter::GpuMeter;
use wgpu::*;

pub(super) struct Adaptive {
    meter: GpuMeter,
    sealed: bool,
    policy: Policy,
    limit: u32,
    trace: bool,
    meter_only: Option<String>,
    latest: Option<(u64, f32, u32)>,
}

const NATIVE: u32 = 8;
struct Policy {
    eighths: u32,
    target: f32,
    samples: [f32; 5],
    used: usize,
    cool: usize,
    headroom: usize,
}

impl Policy {
    fn new(hz: u32) -> Self {
        Self {
            eighths: NATIVE,
            target: 1000. / hz as f32,
            samples: [0.; 5],
            used: 0,
            cool: 0,
            headroom: 0,
        }
    }

    fn observe(&mut self, ms: f32) {
        if !ms.is_finite() || ms <= 0. {
            return;
        }
        if self.cool > 0 {
            self.cool -= 1;
            return;
        }
        self.samples[self.used] = ms;
        self.used += 1;
        if self.used < self.samples.len() {
            return;
        }
        self.used = 0;
        self.samples.sort_unstable_by(f32::total_cmp);
        let ratio = self.samples[2] / self.target;
        let old = self.eighths;
        if ratio > 0.78 {
            self.headroom = 0;
            let next = (old as f32 * (0.74 / ratio).sqrt()).floor() as u32;
            self.eighths = next.clamp(4, old);
        } else {
            // Reserve enough time for the next area and require sustained slack.
            let growth = (old + 1) as f32 / old as f32;
            if ratio * growth * growth < 0.70 {
                self.headroom += 1;
                if self.headroom >= 4 {
                    self.eighths = (old + 1).min(10);
                    self.headroom = 0;
                }
            } else {
                self.headroom = 0;
            }
        }
        if old != self.eighths {
            self.cool = 5;
        }
    }
}

impl Adaptive {
    pub(super) fn new(d: &Device, q: &Queue, hz: u32) -> Option<Self> {
        Some(Self {
            sealed: false,
            meter: GpuMeter::new(d, q)?,
            policy: Policy::new(hz),
            limit: d.limits().max_texture_dimension_2d,
            latest: None,
            meter_only: std::env::var("ORBIT_PRISM_METER_ONLY").ok().filter(|s| {
                matches!(
                    s.as_str(),
                    "1" | "primary" | "world" | "reflection" | "gravel"
                )
            }),
            trace: std::env::var_os("ORBIT_PRISM_BUDGET_TRACE").is_some(),
        })
    }

    pub(super) fn begin(&mut self, d: &Device, e: &mut CommandEncoder) {
        if let Some(ms) = self.meter.poll(d) {
            if self.meter_only.is_none() {
                self.policy.observe(ms);
            }
            let sample = self.latest.map_or(1, |(n, _, _)| n + 1);
            self.latest = Some((sample, ms, self.policy.eighths));
            if self.trace {
                eprintln!(
                    "prism-budget gpu_ms={ms:.3} eighths={}",
                    self.policy.eighths
                );
            }
        }
        self.sealed = false;
        self.meter.begin(e);
    }

    /// A held snapshot still renders its lenses. Only the full diagnostic
    /// meter samples it. Keep resolution feedback on simulation ticks.
    pub(super) fn begin_held(&mut self, d: &Device, e: &mut CommandEncoder) {
        if self.sealed && self.meter_only.as_deref() == Some("1") {
            self.begin(d, e);
        }
    }

    pub(super) fn reading(&self) -> Option<(u64, f32, u32)> {
        self.latest
    }

    pub(super) fn tag(&mut self, draw: u64) -> u64 {
        // Redrawing a held snapshot must not relabel its pending queries.
        if !self.sealed {
            self.meter.tag(draw);
        }
        self.meter.last_origin()
    }

    pub(super) fn seal(&mut self) {
        self.sealed = true;
    }

    pub(super) fn mark(
        &mut self,
        label: &str,
        secondary: bool,
    ) -> Option<RenderPassTimestampWrites<'_>> {
        if label == "Prism composite" && self.meter_only.as_deref() != Some("1") {
            return None;
        }
        if self.sealed
            || match self.meter_only.as_deref() {
                Some("gravel") => label != "Prism gravel",
                Some("primary") => secondary,
                Some("reflection") => secondary || label != "Prism reflection",
                Some("world") => secondary || label != "Prism world",
                _ => false,
            }
        {
            return None;
        }
        self.meter.mark()
    }

    pub(super) fn extent(&self, size: [u32; 2]) -> [u32; 2] {
        let scale = self.policy.eighths;
        let extent = size.map(|n| ((n * scale + 4) / NATIVE).max(1));
        if extent.iter().any(|&n| n > self.limit) {
            size
        } else {
            extent
        }
    }
}

#[test]
fn scale_tracks_sustained_load() {
    let mut p = Policy::new(60);
    for _ in 0..10 {
        for sample in [12., 12., 90., 12., 12.] {
            p.observe(sample);
        }
    }
    assert_eq!(p.eighths, NATIVE);
    for _ in 0..60 {
        p.observe(65.);
    }
    assert_eq!(p.eighths, 4);
    for _ in 0..50 {
        p.observe(f32::NAN);
        p.observe(0.);
    }
    assert_eq!(p.eighths, 4);
    for _ in 0..200 {
        p.observe(5.);
    }
    assert_eq!(p.eighths, 10);
}
