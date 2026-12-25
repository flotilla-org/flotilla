//! One shared scale for a primary lens and its companion, held for the whole tick.
//! Keep camera projection, simulation, UI and output at their requested sizes.
use crate::meter::GpuMeter;
use wgpu::*;

pub(super) struct Adaptive {
    meter: GpuMeter,
    sealed: bool,
    // Camera motion can open several timing groups on one geometry snapshot.
    first_view: bool,
    policy: Policy,
    limit: u32,
    trace: bool,
    meter_only: Option<crate::MeterScope>,
    latest: Option<(u64, f32, u32)>,
}

const NATIVE: u32 = 8;
const RECOVERY: f32 = 0.84;

struct Policy {
    eighths: u32,
    target: f32,
    samples: [f32; 5],
    used: usize,
    cool: usize,
    headroom: usize,
    before_step: Option<f32>,
    retry_below: f32,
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
            before_step: None,
            retry_below: RECOVERY,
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
        // Below native, try a single step after two quiet windows. Remember
        // the actual extra time it cost if we have to retreat. This leaves
        // fixed layer work out of the price of the extra pixels.
        let limit = if old > NATIVE { 0.78 } else { 0.92 };
        if ratio > limit {
            self.headroom = 0;
            let next = (old as f32 * (RECOVERY / ratio).sqrt()).ceil() as u32;
            self.eighths = next.min(old - 1).max(4);
            if self.eighths != old {
                self.retry_below = match self.before_step.take() {
                    // Reserve the measured increment. A 10% drop in the
                    // baseline warrants a fresh probe even after a spike.
                    Some(base) if self.eighths == old - 1 => {
                        (RECOVERY - (ratio - base)).max(base * 0.90)
                    }
                    _ => RECOVERY,
                };
            }
        } else {
            let (ready, windows) = if old < NATIVE {
                (ratio < self.retry_below, 2)
            } else {
                // Keep supersampling conservative.
                let growth = (old + 1) as f32 / old as f32;
                (old < 10 && ratio * growth * growth < 0.70, 4)
            };
            self.headroom = if ready { self.headroom + 1 } else { 0 };
            if self.headroom >= windows {
                self.before_step = Some(ratio);
                self.retry_below = RECOVERY;
                self.eighths = (old + 1).min(10);
                self.headroom = 0;
            }
        }
        if old != self.eighths {
            self.cool = 5;
        }
    }
}

impl Adaptive {
    pub(super) fn new(
        d: &Device,
        q: &Queue,
        hz: u32,
        meter_only: Option<crate::MeterScope>,
        trace: bool,
    ) -> Option<Self> {
        Some(Self {
            sealed: false,
            first_view: false,
            meter: GpuMeter::for_render(d, q)?,
            policy: Policy::new(hz),
            limit: d.limits().max_texture_dimension_2d,
            latest: None,
            meter_only,
            trace,
        })
    }

    pub(super) fn begin(&mut self, d: &Device, e: &mut CommandEncoder) {
        if let Some(ms) = self.meter.poll(d) {
            if self.meter_only.is_none() {
                self.policy
                    .observe(ms + self.meter.last_external().as_secs_f32() * 1000.);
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
        self.first_view = true;
        self.meter.begin(e);
    }

    /// A held snapshot still renders its lenses. Only the full diagnostic
    /// meter samples it. Keep resolution feedback on simulation ticks.
    pub(super) fn begin_held(&mut self, d: &Device, e: &mut CommandEncoder) {
        if self.meter_only == Some(crate::MeterScope::All) {
            self.begin_if_sealed(d, e);
        }
    }

    pub(super) fn begin_if_sealed(&mut self, d: &Device, e: &mut CommandEncoder) {
        if self.sealed {
            self.begin(d, e);
        }
    }

    pub(super) fn completed(&self) -> &[crate::meter::GpuSpan] {
        self.meter.completed()
    }

    pub(super) fn expired(&self) -> &[(crate::meter::GpuSpan, std::time::Duration)] {
        self.meter.expired()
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

    pub(super) fn set_external(&mut self, elapsed: std::time::Duration) {
        if !self.sealed {
            self.meter.set_external(elapsed);
        }
    }

    pub(super) fn seal(&mut self) {
        self.sealed = true;
    }

    pub(super) fn finish_view(&mut self) {
        self.first_view = false;
    }

    pub(super) fn mark(&mut self, label: &str) -> Option<RenderPassTimestampWrites<'_>> {
        if label == "Prism composite" && self.meter_only != Some(crate::MeterScope::All) {
            return None;
        }
        if self.sealed
            || match self.meter_only {
                Some(crate::MeterScope::Gravel) => label != "Prism gravel",
                Some(crate::MeterScope::Primary) => !self.first_view,
                Some(crate::MeterScope::Reflection) => {
                    !self.first_view || label != "Prism reflection"
                }
                Some(crate::MeterScope::World) => !self.first_view || label != "Prism world",
                _ => false,
            }
        {
            return None;
        }
        self.meter.mark()
    }

    #[cfg(test)]
    pub(super) fn simulate_overload(&mut self) {
        for _ in 0..self.policy.samples.len() {
            self.policy.observe(self.policy.target * 4.);
        }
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

#[cfg(test)]
fn workload(p: &mut Policy, fixed: f32, pixels: f32, frames: usize) -> Vec<u32> {
    (0..frames)
        .map(|i| {
            let area = (p.eighths as f32 / NATIVE as f32).powi(2);
            let noise = [0.98, 1.01, 1.0, 1.03, 0.99, 1.02, 0.97][i % 7];
            p.observe((fixed + pixels * area) * noise);
            p.eighths
        })
        .collect()
}

#[test]
fn whales_recover_after_shoal() {
    let mut p = Policy::new(60);
    workload(&mut p, 11., 20., 90);
    assert_eq!(p.eighths, 4);
    // 8.6 ms at half resolution, 13.7 ms at native.
    let scales = workload(&mut p, 6.9, 6.8, 90);
    assert!(scales.is_sorted(), "{scales:?}");
    assert_eq!(p.eighths, NATIVE);
    assert_eq!(workload(&mut p, 6.9, 6.8, 300), [NATIVE; 300]);
}

#[test]
fn costly_step_is_not_retried_until_load_falls() {
    let mut p = Policy::new(60);
    workload(&mut p, 11., 20., 90);
    // Half-resolution fits, but 5/8 exceeds the budget.
    workload(&mut p, 0., 44., 120);
    assert_eq!(workload(&mut p, 0., 44., 300), [4; 300]);
    workload(&mut p, 6.9, 6.8, 90);
    assert_eq!(p.eighths, NATIVE);
}

#[test]
fn near_threshold_jitter_does_not_restart_a_failed_step() {
    let mut p = Policy::new(60);
    workload(&mut p, 11., 20., 90);
    // At 5/8, 15.31 ms straddles the retreat threshold with jitter.
    workload(&mut p, 7.5, 20., 120);
    assert_eq!(workload(&mut p, 7.5, 20., 300), [4; 300]);
}
