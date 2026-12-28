//! Local control coordinates shared by the live and film hosts.
use glam::{Mat3, Vec3};
use prism_panels::{
    study::{self, Port},
    Frame, Reading,
};
pub(crate) const MM: f32 = 0.0016;
#[derive(Clone, Copy)]
pub(crate) struct Mount {
    pub(crate) at: Vec3,
    pub(crate) axes: Mat3,
}

impl Mount {
    pub(crate) fn point(&self, mm: [f32; 3]) -> Vec3 {
        self.at + self.axes * Vec3::from(mm) * MM
    }
}

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Sample {
    pub(crate) faders: [f32; 6],
    pub(crate) pads: [f32; 15],
}

impl Sample {
    pub(crate) fn playback(&self) -> Frame {
        study::instrument().observe(|port| {
            Reading::linked(Some(match *port {
                Port::Fader(i) => self.faders[i],
                Port::Pad(i) => self.pads[i],
            }))
        })
    }
}
pub(crate) fn signal(tick: u64) -> Sample {
    let t = tick as f32 / 60.;
    Sample {
        faders: std::array::from_fn(|i| 0.5 + 0.43 * (t * 3. + i as f32 * 1.22).sin()),
        pads: std::array::from_fn(|i| {
            if (i + tick as usize / 8).is_multiple_of(4) {
                1.
            } else {
                0.04
            }
        }),
    }
}
