//! Surface selection changes only the world pass, never geometry or shadow ownership.
use super::*;

/// A guarantee covering all geometry in a submission, including retained children.
/// Unknown producers require the full shader.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SurfaceRequirements {
    #[default]
    Full,
    /// Translation only, ordinary dielectric or metal (tags 0 and 3),
    /// unpacked normals, no secondary materials, animation or special passes.
    Rigid,
}

impl SurfaceRequirements {
    pub fn including(self, child: Self) -> Self {
        match (self, child) {
            (Self::Rigid, Self::Rigid) => Self::Rigid,
            _ => Self::Full,
        }
    }
}

impl Renderer {
    /// Declare requirements after submitting geometry and before drawing lenses.
    /// Each new submission defaults to full. No vertex scan or upload on a switch.
    pub fn select_surface(&mut self, required: SurfaceRequirements) -> SurfaceRequirements {
        use SurfaceRequirements::*;
        let active = required == Rigid
            && self.rigid.is_some()
            && self.prepared.is_some_and(|f| {
                !f.needs_water
                    && f.shallow.is_none()
                    && f.study.is_none()
                    && f.posed[0] == f.posed[1]
                    && f.guide_indices == 0
                    && f.sun.bend == crate::Bend::default()
                    && f.sun.speed == 0.
                    && f.sun.shaft == [0.; 4]
                    && f.scene_lighting.sky == 0
                    && f.scene_lighting.strips == 0
                    && f.scene_lighting.vehicles == 0
            });
        if active != self.rigid_active {
            self.rigid_active = active;
            self.invalidate_resolves();
        }
        if active {
            Rigid
        } else {
            Full
        }
    }
}
