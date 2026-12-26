//! A removable instrument on a pair of sprung, instrumented bearers.
//! Solve once in deck space. The Swell pose carries the whole assembly.
use super::{block, vec3, Mat3, Mesh, Mount, Vec3, MM};
use prism_dynamics::{Pose, Simulation};
use std::sync::OnceLock;

const THICKNESS: f32 = 17. * MM;
const PANEL: Vec3 = Vec3::new(360. * MM, THICKNESS, 216. * MM);
const PAD: Vec3 = Vec3::new(0.072, 0.036, 0.39);
const HZ: usize = 240;
const STRIDE: usize = HZ / 60;
const MASS: f32 = 2.;

struct Frame {
    panel: Pose,
    pads: [Pose; 2],
    load: [f32; 2],
}

fn recording() -> Vec<Frame> {
    let mut sim = Simulation::new(HZ as u32, Vec3::ZERO);
    let centre = -Vec3::Y * (THICKNESS * 0.5);
    let panel = sim.cuboid(centre, PANEL, MASS);
    let rest = [-0.20, 0.20].map(|x| vec3(x, -THICKNESS - PAD.y * 0.5, 0.));
    let pads = rest.map(|p| sim.cuboid(p, PAD, 1.));
    let mut frames = Vec::new();
    // One second of settling before tick zero. A prescribed deck-local
    // shock unloads the pads, then the case lands on them separately.
    for tick in -60..=240 {
        if tick == 108 {
            sim.impulse(
                panel,
                sim.pose(panel).position + Vec3::X * 0.045,
                Vec3::Y * 2.,
            );
        }
        let mut load = [0.; 2];
        #[cfg(test)]
        let before = sim.point(panel, Vec3::ZERO).1;
        for _ in 0..STRIDE {
            sim.force(panel, sim.pose(panel).position, -Vec3::Y * (MASS * 9.81));
            for (pad, home) in pads.into_iter().zip(rest) {
                for x in [-0.5, 0.5] {
                    for z in [-0.5, 0.5] {
                        let corner = vec3(x, 0., z) * PAD;
                        let (p, v) = sim.point(pad, corner);
                        sim.force(pad, p, (home + corner - p) * 500. - v * 20.);
                    }
                }
            }
            sim.step();
            for contact in sim.contacts(panel) {
                for (i, pad) in pads.iter().enumerate() {
                    if contact.other == *pad {
                        load[i] += contact.impulse.y * (HZ / STRIDE) as f32;
                    }
                }
            }
        }
        #[cfg(test)]
        {
            let expected = MASS * (9.81 + 60. * (sim.point(panel, Vec3::ZERO).1.y - before.y));
            assert!(
                (load.iter().sum::<f32>() - expected).abs() < 0.001,
                "tick {tick}: {load:?}, expected {expected}"
            );
        }
        if tick >= 0 {
            frames.push(Frame {
                panel: sim.pose(panel),
                pads: pads.map(|p| sim.pose(p)),
                load,
            });
        }
    }
    frames
}

fn mount(base: Mount, pose: Pose) -> Mount {
    Mount {
        at: base.at + base.axes * pose.position,
        axes: base.axes * Mat3::from_quat(pose.orientation),
    }
}

pub(super) fn sample(mesh: &mut Mesh, base: Mount, tick: u64) -> Mount {
    static REPLAY: OnceLock<Vec<Frame>> = OnceLock::new();
    let frames = REPLAY.get_or_init(recording);
    let frame = &frames[tick.min((frames.len() - 1) as u64) as usize];
    // Fixed posts carry the compliant shoes. The top edge of the light
    // stays visible from above even when the panel has settled.
    let start = mesh.vertices.len();
    for x in [-0.20, 0.20] {
        block(
            mesh,
            vec3(x, -0.14, 0.),
            vec3(0.022, 0.067, 0.12),
            1.,
            vec3(0.055, 0.068, 0.08),
            0.,
        );
    }
    base.transform(mesh, start);
    for (pad, load) in frame.pads.into_iter().zip(frame.load) {
        let start = mesh.vertices.len();
        block(mesh, Vec3::ZERO, PAD * 0.5, 1., vec3(0.03, 0.045, 0.06), 0.);
        let color = vec3(1., 0.29, 0.025);
        let level = (load / (MASS * 9.81)).clamp(0., 1.);
        block(
            mesh,
            vec3(0., PAD.y * 0.5 - 0.004, -PAD.z * 0.5 + 0.006),
            vec3(0.028, 0.005, 0.007),
            1.,
            color * (0.02 + level),
            level * 4.,
        );
        mount(base, pad).transform(mesh, start);
    }
    let mut deck = mount(base, frame.panel);
    deck.at += deck.axes.y_axis * (THICKNESS * 0.5);
    deck
}

#[test]
fn shock_unloads_and_redistributes_the_panel() {
    let frames = recording();
    // The off-centre impulse lifts the right edge. The left edge
    // has already landed by tick 114, well before the right.
    assert_eq!(frames[109].load, [0.; 2]);
    assert!(frames[114].load[0] > 0.);
    assert_eq!(frames[114].load[1], 0.);
    assert!(frames[114].panel.position.y > 0.02);
    assert!(frames[120..126].iter().any(|f| f.load[1] > MASS * 9.81));
    // Average over the last second rather than one solver interval.
    let settled = frames[181..]
        .iter()
        .map(|f| f.load.iter().sum::<f32>())
        .sum::<f32>()
        / 60.;
    assert!((settled - MASS * 9.81).abs() < 0.1, "{settled}");
}
