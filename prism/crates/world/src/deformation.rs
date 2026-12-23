//! Local rigid sources carry a material plus an optional deformation in a
//! single float. Resolve both before placement adds the world-space offset.
use crate::tyre;
use glam::Vec3;

#[derive(Clone, Copy)]
pub(crate) enum Deformation {
    Rigid,
    LoadedTyre,
}

const LOAD: f32 = 64.;

impl Deformation {
    #[cfg(any(feature = "boats", feature = "coupe"))]
    pub(crate) fn encode(self, material: f32) -> f32 {
        match self {
            Self::Rigid => material,
            Self::LoadedTyre if material == 0. => tyre::RUBBER,
            Self::LoadedTyre => LOAD + material,
        }
    }

    pub(crate) fn decode(tag: f32) -> (Self, f32) {
        if tag >= LOAD {
            (Self::LoadedTyre, tag - LOAD)
        } else if tag == tyre::RUBBER {
            (Self::LoadedTyre, tag)
        } else {
            (Self::Rigid, tag)
        }
    }

    pub(crate) fn apply(self, p: &mut Vec3, n: &mut Vec3, axle: Vec3, x: f32) {
        match self {
            Self::Rigid => {}
            Self::LoadedTyre => tyre::flatten(p, n, axle, x),
        }
    }

    pub(crate) fn axial_margin(self, x: f32) -> f32 {
        match self {
            Self::Rigid => 0.,
            Self::LoadedTyre => tyre::axial_margin(x),
        }
    }
}
