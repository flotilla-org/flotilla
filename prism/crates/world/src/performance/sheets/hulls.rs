//! Ejection from wetted chines. Keep the incident waterline with each
//! probe because its vertical coordinate encodes pressure for the solver.
use super::{join, Edge};
use crate::{Mesh, Spray, SurfaceFrame};
use glam::Vec3;

pub(crate) fn hulls(frame: &SurfaceFrame, mesh: &mut Mesh) {
    let (history, tick, pool) = (frame.history, frame.tick, frame.pool);
    let mut older = [None; 8];
    let mut last = [None; 8];
    for (birth, points, jets) in history.iter().rev().take(30).rev() {
        let age = (tick - birth) as f32 / 60.;
        for k in 0..8 {
            let prev = older[k].take();
            if let Some((id, level)) = jets
                .notes(frame.scope)
                .get::<super::Jets>()
                .and_then(|j| j.0[k])
            {
                let probe = points[id];
                let speed = probe.velocity.length();
                let power = (speed * 0.1).min(1.4) * (-probe.sole.y / 0.12).clamp(0., 1.);
                let side = if k % 2 == 0 { -1. } else { 1. };
                let outward = Vec3::Y.cross(probe.velocity).normalize_or_zero() * side;
                let source = probe.sole.with_y(level) - Vec3::Z * (age * frame.speed);
                let current = probe.velocity * 0.13;
                let phase = (birth % 4096) as f32 * 1.51 + k as f32 * 2.38;
                let (a, b) = phase.sin_cos();
                let launch = (outward * (4.6 + a) + Vec3::Y * (3.45 + b)) * power + current;
                let foot = source + (current + outward * power * 1.65) * age;
                let root = foot.with_y(pool.height(foot.x, foot.z) - 0.009);
                let mut lip = flight(source, launch, 3.1, age).0;
                lip.y += (root.y - level).max(0.) * (1. - age * 5.).max(0.);
                if age < 0.25 && lip.y > root.y && power > 0. {
                    older[k] = Some(Edge {
                        root_age: root.extend(age).to_array(),
                        lip_density: lip.extend(power * (1. - age * 4.).sqrt()).to_array(),
                    });
                }
                for j in 0..20 {
                    let (a, b) = (phase * 3.75 + j as f32 * 2.4).sin_cos();
                    let fraction = (j as f32 + 0.5) / 20.;
                    let t = age + fraction / 60.;
                    let mist = j % 4 == 0;
                    let launch =
                        (outward * (4.8 + 1.85 * a) + Vec3::Y * (3.9 + 1.85 * b)) * power + current;
                    let (p, v) = flight(
                        source - probe.velocity * (fraction / 60.),
                        launch,
                        if mist { 6. } else { 3.8 },
                        t,
                    );
                    if p.y <= pool.height(p.x, p.z) {
                        continue;
                    }
                    let (r, d) = if mist {
                        let r = 0.07 + t * (0.51 + 0.17 * a);
                        (r, 0.3 * (0.1 / r).powi(2))
                    } else {
                        (0.009 + 0.005 * a, 2.7)
                    };
                    let fade = ((0.5 - t) / 0.21).min(1.);
                    mesh.spray.push(Spray {
                        center_radius: p.extend(r).to_array(),
                        velocity_density: v.extend(d * power * fade).to_array(),
                    });
                }
            }
            join(&mut mesh.sheets, &mut last[k], prev, older[k]);
        }
    }
}

// Position and shutter velocity under linear drag and gravity.
fn flight(source: Vec3, launch: Vec3, drag: f32, t: f32) -> (Vec3, Vec3) {
    let terminal = -Vec3::Y * (9.81 / drag);
    let decay = (-drag * t).exp();
    let delta = launch - terminal;
    (
        source + delta * ((1. - decay) / drag) + terminal * t,
        terminal + delta * decay,
    )
}

#[test]
fn hidden_ticks_restore_both_fans_with_intermittent_extra_contacts() {
    use crate::{swell, Ground, Input, Probe, World};
    let mut live = World::default();
    let mut replay = World::default();
    let extra = [Probe {
        sole: Vec3::Y,
        velocity: Vec3::ZERO,
        age: 0.,
    }];
    let mut slots = [false; 8];
    let mut dry = false;
    for tick in 0..72 {
        let t = tick as f32 / 60.;
        let sea = std::array::from_fn(|j| [(t * 9. + j as f32 * 0.4).sin().max(0.), 0., 0.]);
        let input = Input {
            ground: Ground::sea(&[0.; 256], &sea),
            state: [t, 0., 0., 0., 0., 0., 15., 0.],
            fingers: [None; 2],
        };
        live.extract(&swell::COURSE, &input);
        let jets = &live.history.back().unwrap().2.root;
        for (k, seen) in slots.iter_mut().enumerate() {
            let wet = jets.get::<super::Jets>().is_some_and(|j| j.0[k].is_some());
            *seen |= wet;
            dry |= !wet;
        }
        let contacts = if tick % 2 == 0 { &extra[..] } else { &[] };
        if tick < 71 {
            replay.advance_hidden(&swell::COURSE, &input, contacts, &[], false);
        } else {
            replay.extract_with(&swell::COURSE, &input, contacts, &[]);
        }
    }
    assert!(dry && slots.into_iter().all(|s| s), "{dry} {slots:?}");
    let mesh = &live.output.mesh;
    assert!(!mesh.sheets.is_empty() && !mesh.spray.is_empty());
    assert_eq!(live.fluid, replay.fluid);
    assert_eq!(mesh.sheets, replay.output.mesh.sheets);
    assert_eq!(mesh.spray, replay.output.mesh.spray);
}
