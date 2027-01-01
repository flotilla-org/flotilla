//! Keep the loaded contact patch fixed to the road while the carcass turns.
//! Mirrored in world.slang for instanced wheels. Dimensions are metres.
use glam::Vec3;

// The original unpainted tread keeps its tag after baking.
pub const RUBBER: f32 = 22.;
const BULGE: f32 = 2.5;

pub fn axial_margin(x: f32) -> f32 {
    // Keep a millimetre of clearance beyond maximum lift.
    x.abs() * BULGE * (RADIUS - LOADED + 0.001)
}

pub const RADIUS: f32 = 0.355;
pub const LOADED: f32 = 0.342;

pub fn flatten(p: &mut Vec3, n: &mut Vec3, axle: Vec3, x: f32) {
    if p.y >= -0.27 {
        return;
    }
    let radial = *p - axle * x;
    let r = radial.length();
    let down = -radial.y / r;
    let lift = RADIUS * down - LOADED;
    if lift <= 0. {
        return;
    }
    // Equal lift across a tread section preserves the rain channels.
    // Fade it out before the bead. Widen the sidewall at the bottom.
    let flex = ((r - 0.269) / 0.060).clamp(0., 1.);
    p.y += lift * flex;
    *p += axle * (x * BULGE * lift * flex);
    let tangent = Vec3::Y + radial * (down / r);
    *n = (*n + tangent * (n.y * flex * RADIUS / r)).normalize();
}

#[cfg(feature = "performance")]
#[test]
fn rolling_tread_supports_both_ends_of_a_flat_footprint() {
    use crate::{Ground, Input, World, RACE};
    let mut world = World::default();
    for tick in 0..16 {
        world.extract(
            &RACE,
            &Input {
                ground: Ground::road(&[1.; 256]),
                state: [tick as f32 * 0.013, 0., 0., 0., 0., 0., 6., 0.],
                fingers: [None; 2],
            },
        );
        let sole = world.output.contacts[7].sole;
        world.output.mesh.bake_rigid();
        let mut ends = [false; 2];
        for v in &world.output.mesh.geometry.vertices {
            if v.position[3] != RUBBER {
                continue;
            }
            let delta = Vec3::from_slice(&v.position) - sole;
            assert!(delta.y >= -0.00001, "penetration {delta:?}");
            if delta.length() < 0.16 && delta.y < 0.00001 && delta.z.abs() > 0.06 {
                ends[usize::from(delta.z > 0.)] = true;
            }
        }
        assert_eq!(ends, [true, true], "lost tread at {tick}");
    }
}
