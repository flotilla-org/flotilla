//! Y-up camera math. A reflected Z axis changes yaw direction and projection,
//! while drag direction, optical zoom and clip-space depth stay consistent.
use glam::{
    camera::{lh, rh},
    Mat4, Vec3,
};

#[derive(Clone, Copy)]
pub enum Space {
    Left,
    Right,
}

impl Space {
    pub fn matrix(self, eye: Vec3, target: Vec3, fov: f32, aspect: f32, clip: [f32; 2]) -> Mat4 {
        let [near, far] = clip;
        match self {
            Self::Right => {
                rh::proj::directx::perspective(fov, aspect, near, far)
                    * rh::view::look_at_mat4(eye, target, Vec3::Y)
            }
            Self::Left => {
                lh::proj::directx::perspective(fov, aspect, near, far)
                    * lh::view::look_at_mat4(eye, target, Vec3::Y)
            }
        }
    }

    pub fn orbit(self, offset: Vec3, radius: f32, yaw: f32, pitch: f32) -> Vec3 {
        let theta = offset.x.atan2(offset.z)
            + match self {
                Self::Right => yaw,
                Self::Left => -yaw,
            };
        let a = (offset.normalize().y.asin() + pitch).clamp(-1.54, 1.54);
        radius * Vec3::new(theta.sin() * a.cos(), a.sin(), theta.cos() * a.cos())
    }
}

/// Relative to an authored shot. Zoom is the cumulative pinch ratio, so
/// the eye never travels through the equipment. Fit can exceed input limits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Inspection {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
}

impl Default for Inspection {
    fn default() -> Self {
        Self {
            yaw: 0.,
            pitch: 0.,
            zoom: 1.,
        }
    }
}

impl Inspection {
    pub fn gesture(turn: f64, tilt: f64, pinch: f64) -> Self {
        if !(turn.is_finite() && tilt.is_finite() && pinch.is_finite()) {
            return Self::default();
        }
        Self {
            yaw: (turn.clamp(0., 1.) as f32 - 0.5) * std::f32::consts::TAU,
            pitch: tilt.clamp(-0.8, 0.8) as f32,
            zoom: pinch.clamp(0.6, 4.) as f32,
        }
    }

    pub fn tilt(self, offset: Vec3) -> f32 {
        let elevation = offset.normalize().y.asin();
        (elevation + self.pitch).clamp(0.18, 1.53) - elevation
    }

    pub fn fov(self, base: f32) -> f32 {
        2. * ((base * 0.5).tan() / self.zoom).atan()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reflected_world_matches_drag_and_screen_coordinates() {
        let reflect = Vec3::new(1., 1., -1.);
        let v = Vec3::new(-1., 6., 8.);
        let input = Inspection::gesture(0.35, 0.17, 1.4);
        let eye =
            |space: Space, offset| space.orbit(offset, v.length(), input.yaw, input.tilt(offset));
        let right = eye(Space::Right, v);
        let left = eye(Space::Left, v * reflect);
        assert!(left.abs_diff_eq(right * reflect, 0.00001));
        let screen = |space: Space, eye, p| {
            space
                .matrix(eye, Vec3::ZERO, input.fov(0.82), 1.6, [0.04, 180.])
                .project_point3(p)
        };
        let point = Vec3::new(1., 0., 0.7);
        assert!(screen(Space::Left, left, point * reflect)
            .abs_diff_eq(screen(Space::Right, right, point), 0.00001));
    }

    #[test]
    fn gesture_bounds_and_optical_zoom() {
        assert_eq!(Inspection::gesture(0.5, 0., 1.), Inspection::default());
        assert_eq!(Inspection::gesture(f64::NAN, 0., 1.), Inspection::default());
        assert_eq!(Inspection::gesture(0.5, -1., 0.).zoom, 0.6);
        let input = Inspection::gesture(0.75, 1., 7.);
        assert_eq!(input.pitch, 0.8);
        assert_eq!(input.zoom, 4.);
        assert!(((input.fov(0.9) / 2.).tan() * 4. - 0.45_f32.tan()).abs() < 1e-6);
    }
}
