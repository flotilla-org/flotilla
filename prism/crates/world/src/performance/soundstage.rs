//! A single strip of deck A runs around the mixer. The sample at
//! the playhead (index 60) strikes the pool beneath it.
use super::*;
use glam::vec3;
use std::f32::consts::TAU;

pub fn waveform(i: &Input, m: &mut Mesh) {
    let first = m.geometry.vertices.len() as u32;
    for (j, &energy) in i.ground.wave.iter().enumerate() {
        let a = (j as f32 - 60.) * TAU / 256.;
        let radial = vec3(a.sin(), 0., -a.cos());
        let p = radial * 4.64;
        let [low, mid, high] = i.ground.bands[j];
        let spectrum = vec3(low, 1.32 * mid, 2.35 * high);
        let tilt = spectrum / spectrum.max_element().max(0.001);
        let c = vec3(0.015, 0.06, 0.14) + tilt * tilt * vec3(1., 0.68, 0.92);
        let peak = 0.045 + energy * (0.46 + 0.34 * radial.z);
        for n in 0..8 {
            let (y, r) = (n as f32 * TAU / 8.).sin_cos();
            let width = 0.038 + 0.12 * high;
            let normal = (radial * (r * peak) + Vec3::Y * (y * width)).normalize();
            let pos = p + radial * (width * r) + Vec3::Y * (peak * (1. + y) + 0.07);
            let (paint, glow) = if j == 60 {
                (Vec3::ONE, 3.)
            } else {
                (c, 0.3 + 1.3 * y.max(0.))
            };
            m.vertex(pos, normal, paint, 0.18, glow, 4.);
            if j > 0 {
                let k = first + j as u32 * 8;
                let (u, v) = (k + n, k + (n + 1) % 8);
                m.geometry.indices.extend([u - 8, v - 8, u, u, v - 8, v]);
            }
        }
    }
}

pub fn strike(i: &Input, out: &mut Output) {
    let hit = (i.ground.wave[60] - i.ground.wave[58]).max(0.) + i.state[5];
    if hit > 0.08 {
        out.contacts.push(Probe {
            sole: vec3(0., -0.14, -4.54),
            velocity: Vec3::NEG_Y * (hit * 16.),
            age: 0.,
        });
    }
}
pub fn lens(index: u8) -> Camera {
    let (eye, target, fov_y) = match index {
        1 => (vec3(-3.6, 3.85, -3.3), vec3(-1.87, 1., 0.), 0.77),
        2 => (vec3(0., 12., -0.1), Vec3::ZERO, 0.87),
        _ => (vec3(-1.6, 6.7, -7.6), vec3(0., 0.5, 0.), 0.97),
    };
    Camera { eye, target, fov_y }
}
