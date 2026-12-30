use crate::instrument::Instrument;
use glam::{vec3, Vec3};
use std::f32::consts::TAU;
pub type Vertex = [[f32; 3]; 3];
pub(crate) const STREAM_BYTES: u64 = 1024 * 1024;

fn surface(
    v: &mut Vec<Vertex>,
    nu: usize,
    nv: usize,
    c: Vec3,
    sample: impl Fn(f32, f32) -> (Vec3, Vec3),
) {
    for i in 0..nu {
        for j in 0..nv {
            for (a, b) in [(0, 0), (1, 0), (1, 1), (0, 0), (1, 1), (0, 1)] {
                let (p, n) = sample((i + a) as f32 / nu as f32, (j + b) as f32 / nv as f32);
                v.push([p.to_array(), n.to_array(), c.to_array()]);
            }
        }
    }
}
fn ball(v: &mut Vec<Vertex>, p: Vec3, r: f32, c: Vec3) {
    surface(v, 28, 16, c, |u, t| {
        let (a, b) = (u * TAU).sin_cos();
        let (s, k) = ((t - 0.5) * TAU * 0.5).sin_cos();
        let n = vec3(a * k, s, b * k);
        (p + r * n, n)
    });
}
/// Board-space centres from the mesh emitted this step.
pub(crate) struct Rotor {
    pub hub: Vec3,
    pub red_bead: Vec3,
}

pub fn rotor(v: &mut Vec<Vertex>, s: &Instrument) -> Rotor {
    v.clear();
    let gold = vec3(1., 0.48, 0.088);
    let centre = vec3(0., 0.79, 0.);
    let energy = s.channel(2) + s.bands.z;
    ball(
        v,
        centre,
        0.32 + s.bands.x * 0.085,
        vec3(2.8, 0.52, 0.056) * (0.44 + energy),
    );
    // A central spindle runs through the bearing to the sun.
    surface(v, 24, 1, gold, |u, t| {
        let (x, z) = (u * TAU).sin_cos();
        let n = vec3(x, 0., z);
        (centre + n * 0.081 - Vec3::Y * (0.25 + t * 0.25), n)
    });
    let mut red_bead = Vec3::ZERO;
    for i in 0..3 {
        let f = i as f32;
        let angle = s.phase * (1. - 0.23 * f) + f * 2.094;
        let axis = vec3(angle.sin(), 0., angle.cos());
        let radius = 0.55 + f * 0.23;
        // The sum of adjacent bead radii must fit the 0.23 ring spacing.
        let bead = [0.10, 0.108, 0.116][i];
        // Scale the full control range into the available headroom above
        // the chapter ring, leaving a 0.012 running clearance at nadir.
        let limit = ((centre.y - 0.22 - bead - 0.012) / radius).asin();
        let drive = (s.channel(1) * 0.86 + 0.12) * (1. - s.bands.y) + 1.06 * s.bands.y;
        let tilt = drive * (1. - f * 0.27).min(limit / 1.06);
        let other = axis.cross(Vec3::Y) * tilt.cos() + Vec3::Y * tilt.sin();
        let radial = |a: f32| axis * a.cos() + other * a.sin();
        surface(v, 88, 8, gold, |u, t| {
            let r = radial(u * TAU);
            let n = r * (t * TAU).cos() + axis.cross(other) * (t * TAU).sin();
            (centre + radius * r + n * 0.023, n)
        });
        let pos = centre + radial(f * 2.1 + s.phase * 0.6) * radius;
        // Ferrules capture the bead on the orbit wire at both poles.
        let half_arc = bead / radius;
        for side in [-1., 1.] {
            surface(v, 4, 10, gold, |u, t| {
                let r = radial(
                    f * 2.1 + s.phase * 0.6 + side * (half_arc + (u - 0.5) * 0.069 / radius),
                );
                let n = r * (t * TAU).cos() + axis.cross(other) * (t * TAU).sin();
                let collar = [0.023, 0.058, 0.058, 0.033, 0.023][(u * 4.) as usize];
                (centre + radius * r + n * collar, n)
            });
        }
        if i == 0 {
            red_bead = pos;
        }
        ball(
            v,
            pos,
            bead,
            [
                vec3(1., 0.12, 0.025),
                vec3(0.02, 1.3, 0.99),
                vec3(1.8, 1.3, 0.65),
            ][i],
        );
    }
    Rotor {
        hub: centre,
        red_bead,
    }
}
