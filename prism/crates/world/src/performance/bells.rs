//! A tide instrument. Opposite bells share a cam.
//! Stroke, contact and the visible hammer all use the same kinematic pose.
use super::*;
use std::f32::consts::TAU;

// Lathe around an arbitrary axis. End radii also permit cones and capsules.
fn rod(m: &mut Mesh, a: Vec3, b: Vec3, r: f32, s: f32, c: Vec3, glow: f32) {
    let axis = (b - a).normalize();
    let u = axis.any_orthonormal_vector();
    let v = axis.cross(u);
    let base = m.vertices.len() as u32;
    for j in 0..=20 {
        let (y, x) = (j as f32 * TAU / 20.).sin_cos();
        let d = x * u + y * v;
        let n = (d + axis * ((r - s) / a.distance(b))).normalize();
        m.vertex(a + r * d, n, c, 0.22, glow, 0.);
        m.vertex(b + s * d, n, c, 0.22, glow, 0.);
        if j > 0 {
            let k = base + j * 2;
            m.indices.extend([k - 2, k - 1, k, k, k - 1, k + 1]);
        }
    }
}
/// One observation of the instrument, independent of camera and signal source.
#[derive(Clone, Copy)]
pub(super) struct BellDrive {
    pub seconds: f32,
    /// Common downward bias, saturated to 0..1.
    pub accent: f32,
    /// Cam lift and meter level for each bell, starting at +Z toward +X.
    pub levels: [f32; 12],
}

#[derive(Clone, Copy)]
struct Hammer {
    angle: f32,
    phase: f32,
    stroke: f32,
    foot: Vec3,
    level: f32,
}

#[derive(Clone)]
struct Hammers([Hammer; 12]);

impl BellDrive {
    /// Publish the unclipped poses before the solver resolves penetration.
    pub fn advance(self, out: &mut Output) {
        let accent = self.accent.clamp(0., 1.) * 0.2;
        let poses = std::array::from_fn(|j| {
            let angle = j as f32 * TAU / 12.;
            let (s, c) = angle.sin_cos();
            let level = self.levels[j];
            let phase = self.seconds * 4.8 + angle * 2.;
            let stroke = 0.94 + level * 0.45;
            let base = stroke * (1. + phase.sin()) - 0.24 - accent;
            let foot = Vec3::new(s, 0., c) * 3.2 + Vec3::Y * base;
            Hammer {
                angle,
                phase,
                stroke,
                foot,
                level,
            }
        });
        // Keep velocity separate from lift. Combining sin and cos changes
        // rounding on macOS and can alter the contact history.
        for &Hammer {
            phase,
            stroke,
            foot,
            ..
        } in &poses
        {
            out.contacts.push(Probe {
                sole: foot,
                velocity: Vec3::Y * (stroke * 4.8 * phase.cos()),
                age: 0.,
            });
        }
        out.published.publish(Hammers(poses));
    }
}

pub(super) fn draw(_: &Input, source: &Publications, m: &mut Mesh) {
    let Some(Hammers(poses)) = source.get::<Hammers>() else {
        return;
    };
    let brass = Vec3::new(0.83, 0.41, 0.102);
    let gold = Vec3::new(1., 0.69, 0.29);
    let dark = Vec3::new(0.06, 0.045, 0.115);
    for &Hammer {
        angle: a,
        foot,
        level,
        ..
    } in poses
    {
        let p = Vec3::new(foot.x, 0., foot.z);
        let q = Vec3::new((a + TAU / 12.).sin(), 0., (a + TAU / 12.).cos()) * 3.2;
        let top = 3.65 * Vec3::Y;
        let tint = Vec3::new(0.09, 0.85, 1.).lerp(Vec3::new(1., 0.1, 0.4), 0.5 + 0.5 * a.cos());
        rod(m, p + top, q + top, 0.095, 0.095, brass, 0.);
        rod(m, p + top * 1.04, q + top * 1.04, 0.03, 0.03, tint, 2.);
        let at = |y| foot + Vec3::Y * y;
        let light = 0.45 + 3. * ((0.45 - foot.y) / 0.7).clamp(0., 1.);
        let spindle = |y| p + top + Vec3::Y * y;
        rod(m, at(0.78), spindle(0.45), 0.035, 0.035, gold, 0.);
        // Bronze skirt, rolled lip, glowing throat and stepped crown.
        for (bottom, y, r, next, color, glow) in [
            (0., 0.04, 0.23, 0.32, dark, 0.),
            (0.04, 0.09, 0.32, 0.36, gold, 0.),
            (0.09, 0.14, 0.36, 0.35, brass, 0.),
            (0.14, 0.18, 0.35, 0.32, tint, light),
            (0.18, 0.25, 0.32, 0.24, brass, 0.),
            (0.25, 0.38, 0.24, 0.19, brass, 0.),
            (0.38, 0.52, 0.19, 0.175, dark, 0.),
            (0.52, 0.55, 0.175, 0.185, gold, 0.),
            (0.55, 0.60, 0.185, 0.16, tint, light),
            (0.60, 0.68, 0.16, 0.085, brass, 0.),
            (0.68, 0.78, 0.085, 0.035, gold, 0.),
        ] {
            rod(m, at(bottom), at(y), r, next, color, glow);
        }
        let meter = 0.48 + level * 1.15;
        rod(m, spindle(-0.23), spindle(-0.15), 0.045, 0.155, gold, 0.);
        rod(m, spindle(-0.15), spindle(0.17), 0.155, 0.155, dark, 0.);
        rod(m, spindle(0.17), spindle(0.24), 0.155, 0.12, gold, 0.);
        rod(m, spindle(0.24), spindle(meter), 0.095, 0.075, tint, 1.2);
        rod(
            m,
            spindle(meter),
            spindle(meter + 0.13),
            0.075,
            0.,
            gold,
            0.,
        );
    }
}

/// An independent instrument floating inside the hammers. No access to
/// their phases or poses. Two points on each vane follow the solved pool.
pub fn crown(pool: &Pool, mesh: &mut Mesh) {
    for j in 0..32 {
        let angle = j as f32 * TAU / 32.;
        let direction = Vec3::new(angle.sin(), 0., angle.cos());
        let point = |r: f32| {
            let mut p = direction * r;
            p.y = pool.height(p.x, p.z);
            p
        };
        let tip = point(2.65);
        let root = point(2.22);
        let slope = (tip.y - root.y) / 0.43;
        let up = (Vec3::Y - direction * slope).normalize();
        let shine = (slope.abs() * 4.).min(1.);
        let signal = if slope > 0. {
            Vec3::new(1., 0.28, 0.04)
        } else {
            Vec3::new(0.15, 0.88, 1.)
        };
        let color = Vec3::new(0.01, 0.16, 0.26).lerp(signal, shine);
        let hub = tip + up * 0.12;
        rod(
            mesh,
            root + up * 0.025,
            root + up * 0.115,
            0.065,
            0.,
            color,
            0.65 + shine,
        );
        rod(mesh, root, tip, 0.04, 0.11, color, 0.7);
        rod(
            mesh,
            tip - up * 0.04,
            hub,
            0.11,
            0.075,
            Vec3::new(0.8, 0.44, 0.12),
            0.,
        );
        rod(
            mesh,
            hub,
            hub + up * (0.08 + shine * 0.59),
            0.075,
            0.002,
            color,
            1. + 4. * shine,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hammer_contacts_and_geometry_use_the_published_levels() {
        let levels: [f32; 12] = std::array::from_fn(|j| j as f32 / 12.);
        let mut wave = [0.; 256];
        for (j, level) in levels.into_iter().enumerate() {
            wave[60 + j * 7] = level;
        }
        let input = Input {
            ground: Ground::road(&wave),
            state: [0.5, 0., 0., 0., 0., 1.8, 0., 0.],
            fingers: [None; 2],
        };
        let mut deck = Output::default();
        CHIMES.produce.unwrap()(&input, &mut deck);
        assert_eq!(deck.contacts.len(), 12);
        let poses = &deck.published.get::<Hammers>().unwrap().0;
        for (j, hammer) in poses.iter().enumerate() {
            assert_eq!(hammer.level, levels[j]);
            assert_eq!(hammer.foot, deck.contacts[j].sole);
        }
        // Hammer zero has no level input and the accent saturates at one.
        let height = 0.94 * (1. + 2.4_f32.sin()) - 0.24 - 0.2;
        assert!((deck.contacts[0].sole.y - height).abs() < 1e-5);
        assert!(deck.mesh.vertices.is_empty());
        let mut replay = Mesh::default();
        let draw = CHIMES.geometry.unwrap();
        draw(&input, &deck.published, &mut deck.mesh);
        let other = Input {
            ground: Ground::road(&[0.; 256]),
            state: [0.; 8],
            fingers: [None; 2],
        };
        draw(&other, &deck.published, &mut replay);
        assert!(!replay.vertices.is_empty());
        assert!(replay == deck.mesh);
    }
}
