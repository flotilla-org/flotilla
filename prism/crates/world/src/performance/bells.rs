//! A tide instrument. Opposite bells share a cam.
//! Stroke, contact and the visible hammer all use the same kinematic pose.
use super::*;
use std::f32::consts::TAU;
use std::sync::LazyLock;

// Lathe around an arbitrary axis. End radii also permit cones and capsules.
fn rod(m: &mut Mesh, a: Vec3, b: Vec3, r: f32, s: f32, c: Vec3, glow: f32) {
    let length = a.distance(b);
    let axis = (b - a) / length;
    let slope = (r - s) / length;
    let u = axis.any_orthonormal_vector();
    let v = axis.cross(u);
    let base = m.geometry.vertices.len() as u32;
    static CIRCLE: LazyLock<[(f32, f32); 21]> =
        LazyLock::new(|| std::array::from_fn(|j| (j as f32 * TAU / 20.).sin_cos()));
    for (j, &(y, x)) in CIRCLE.iter().enumerate() {
        let d = x * u + y * v;
        let n = (d + axis * slope).normalize();
        m.vertex(a + r * d, n, c, 0.22, glow, 0.);
        m.vertex(b + s * d, n, c, 0.22, glow, 0.);
        if j > 0 {
            let k = base + j as u32 * 2;
            m.geometry
                .indices
                .extend([k - 2, k - 1, k, k, k - 1, k + 1]);
        }
    }
}

// Quarter-elliptic ribs carry the rail at three points between the moving
// hammers. The section follows the curve so the gold arrises remain continuous.
fn suspension(m: &mut Mesh, a: Vec3, b: Vec3, brass: Vec3, gold: Vec3) {
    let saddle = (a + b) * 0.5;
    let along = (b - a).normalize();
    let radial = (saddle - Vec3::Y * saddle.y).normalize();
    let bronze = Vec3::new(0.23, 0.103, 0.058);
    let enamel = Vec3::new(0.034, 0.095, 0.136);
    // Seat the flange entirely on the flat stone terrace outside the trim.
    let radius = 5.90;
    let base = radial * radius + Vec3::Y * Ground::basin().height(radius, 0.);
    let socket = |h: f32| base + Vec3::Y * h;
    for (lo, hi, r, s, material) in [
        (0., 0.045, 0.246, 0.246, enamel),
        (0.045, 0.08, 0.246, 0.231, brass),
        (0.08, 0.10, 0.231, 0.16, gold),
        (0.10, 0.17, 0.16, 0.124, bronze),
        (0.17, 0.38, 0.124, 0.11, enamel),
        (0.38, 0.41, 0.11, 0.118, brass),
        (0.41, 0.45, 0.118, 0.118, gold),
        (0.45, 0.464, 0.118, 0., bronze),
    ] {
        rod(m, socket(lo), socket(hi), r, s, material, 0.);
    }
    let foot = socket(0.42);
    let reach = foot.dot(radial) - saddle.dot(radial);
    let rise = saddle.y - foot.y;
    const STEPS: u32 = 24;
    const SIDES: u32 = 12;
    let section: [(_, _, _); SIDES as usize] = std::array::from_fn(|j| {
        let (y, x) = (TAU * j as f32 / SIDES as f32).sin_cos();
        (x, y, j % 3 == 0)
    });
    for i in 0..=STEPS {
        let t = i as f32 / STEPS as f32;
        let (s, c) = (TAU * 0.25 * t).sin_cos();
        let center = foot - radial * (reach * (1. - c)) + Vec3::Y * (rise * s);
        let outward = (radial * (rise * c) + Vec3::Y * (reach * s)).normalize();
        let width = 0.064 + 0.032 * (2. * t - 1.).powi(2);
        for (j, &(x, y, inlay)) in section.iter().enumerate() {
            let n = outward * x + along * y;
            let k = m.vertex(
                center + n * width,
                n,
                if inlay { brass } else { enamel },
                if inlay { 0.18 } else { 0.3 },
                0.,
                0.,
            );
            if i > 0 {
                let prev = if j == 0 { k + SIDES - 1 } else { k - 1 };
                m.geometry
                    .indices
                    .extend([prev - SIDES, prev, k - SIDES, k - SIDES, prev, k]);
            }
        }
    }
    let rail = |d: f32| saddle + along * d;
    for (lo, hi, r, s, material) in [
        (-0.22, -0.18, 0.095, 0.141, gold),
        (-0.18, -0.14, 0.141, 0.141, brass),
        (-0.14, 0.14, 0.141, 0.141, enamel),
        (0.14, 0.18, 0.141, 0.141, brass),
        (0.18, 0.22, 0.141, 0.095, gold),
    ] {
        rod(m, rail(lo), rail(hi), r, s, material, 0.);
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
            let level = self.levels[j];
            let phase = self.seconds * 4.8 + angle * 2.;
            let stroke = 0.94 + level * 0.45;
            let base = stroke * (1. + phase.sin()) - 0.24 - accent;
            let foot = mount(angle) + Vec3::Y * base;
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

const TOP: Vec3 = Vec3::new(0., 3.65, 0.);
const BRASS: Vec3 = Vec3::new(0.83, 0.41, 0.102);
const GOLD: Vec3 = Vec3::new(1., 0.69, 0.29);
const DARK: Vec3 = Vec3::new(0.06, 0.045, 0.115);

fn mount(a: f32) -> Vec3 {
    let (s, c) = a.sin_cos();
    Vec3::new(s, 0., c) * 3.2
}
fn hue(a: f32) -> Vec3 {
    Vec3::new(0.09, 0.85, 1.).lerp(Vec3::new(1., 0.1, 0.4), 0.5 + 0.5 * a.cos())
}

// One stationary kit for the entire supporting structure. Observer changes
// and cam phases affect neither the geometry nor its GPU allocation.
static FRAME: LazyLock<Mesh> = LazyLock::new(|| {
    let mut frame = Mesh::default();
    let m = &mut frame;
    for j in 0..12 {
        let a = j as f32 * TAU / 12.;
        let p = mount(a);
        let q = mount(a + TAU / 12.);
        let tint = hue(a);
        let spindle = |y: f32| p + TOP + Vec3::Y * y;
        if j % 4 == 1 {
            suspension(m, p + TOP, q + TOP, BRASS, GOLD);
        }
        rod(m, p + TOP, q + TOP, 0.095, 0.095, BRASS, 0.);
        rod(m, p + TOP * 1.04, q + TOP * 1.04, 0.03, 0.03, tint, 2.);
        rod(m, spindle(-0.27), spindle(-0.25), 0.035, 0.066, DARK, 0.);
        rod(m, spindle(-0.25), spindle(-0.21), 0.066, 0.074, BRASS, 0.);
        rod(m, spindle(-0.21), spindle(-0.15), 0.074, 0.155, GOLD, 0.);
        rod(m, spindle(-0.15), spindle(-0.11), 0.155, 0.155, BRASS, 0.);
        rod(m, spindle(-0.11), spindle(0.12), 0.155, 0.155, DARK, 0.);
        rod(m, spindle(0.12), spindle(0.17), 0.155, 0.155, BRASS, 0.);
        rod(m, spindle(0.17), spindle(0.24), 0.155, 0.095, GOLD, 0.);
    }
    frame
});

pub(super) fn draw(_: &Input, source: &Publications, m: &mut Mesh) {
    let Some(Hammers(poses)) = source.get::<Hammers>() else {
        return;
    };
    m.place_rigid(&FRAME, Vec3::ZERO, glam::Mat3::IDENTITY);
    for &Hammer {
        angle: a,
        foot,
        level,
        ..
    } in poses
    {
        let p = Vec3::new(foot.x, 0., foot.z);
        let tint = hue(a);
        let at = |y| foot + Vec3::Y * y;
        let light = 0.45 + 3. * ((0.45 - foot.y) / 0.7).clamp(0., 1.);
        let spindle = |y| p + TOP + Vec3::Y * y;
        // Hard chrome ram, bronze wiper and moving locknut. Even at full
        // lift the nut clears the wiper by 40 mm (3.38 - 2.54 - 0.80).
        let chrome = Vec3::new(0.66, 0.73, 0.82);
        rod(m, at(0.80), spindle(-0.24), 0.035, 0.035, chrome, 0.);
        // Bronze skirt, rolled lip, glowing throat and stepped crown.
        for (bottom, y, r, next, color, glow) in [
            (0., 0.04, 0.23, 0.32, DARK, 0.),
            (0.04, 0.09, 0.32, 0.36, GOLD, 0.),
            (0.09, 0.14, 0.36, 0.35, BRASS, 0.),
            (0.14, 0.18, 0.35, 0.32, tint, light),
            (0.18, 0.205, 0.32, 0.29, GOLD, 0.),
            (0.205, 0.228, 0.29, 0.26, DARK, 0.),
            (0.228, 0.25, 0.26, 0.24, GOLD, 0.),
            (0.25, 0.38, 0.24, 0.19, BRASS, 0.),
            (0.38, 0.52, 0.19, 0.175, DARK, 0.),
            (0.52, 0.55, 0.175, 0.185, GOLD, 0.),
            (0.55, 0.60, 0.185, 0.16, tint, light),
            (0.60, 0.68, 0.16, 0.085, BRASS, 0.),
            (0.68, 0.71, 0.085, 0.067, GOLD, 0.),
            (0.71, 0.734, 0.067, 0.067, DARK, 0.),
            (0.734, 0.785, 0.067, 0.067, BRASS, 0.),
            (0.785, 0.80, 0.067, 0.035, GOLD, 0.),
        ] {
            rod(m, at(bottom), at(y), r, next, color, glow);
        }
        let meter = 0.48 + level * 1.15;
        rod(m, spindle(0.24), spindle(meter), 0.095, 0.075, tint, 1.2);
        rod(
            m,
            spindle(meter),
            spindle(meter + 0.13),
            0.075,
            0.,
            GOLD,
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
    fn frame_seats_on_terrace_and_clears_full_stroke() {
        let mut seated = [false; 3];
        let mut deck = Output::default();
        BellDrive {
            seconds: TAU / (4. * 4.8),
            accent: 0.,
            levels: [1.; 12],
        }
        .advance(&mut deck);
        let highest_nut = deck.contacts[0].sole.y + 0.80;
        let floor = Ground::basin();
        for v in &FRAME.geometry.vertices {
            let [x, y, z, _] = v.position;
            let height = y - floor.height(x, z);
            assert!(height >= -1e-5);
            if height.abs() < 1e-5 {
                assert!((5.61..6.27).contains(&x.hypot(z)));
                let sector = (x.atan2(z).rem_euclid(TAU) * 3. / TAU) as usize;
                seated[sector] = true;
            }
            for probe in &deck.contacts {
                if (x - probe.sole.x).hypot(z - probe.sole.z) < 0.36 {
                    assert!(y - highest_nut > 0.0399);
                }
            }
        }
        assert!(seated.into_iter().all(|touch| touch));
        assert!(FRAME
            .geometry
            .indices
            .iter()
            .all(|&i| (i as usize) < FRAME.geometry.vertices.len()));
    }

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
        assert!(deck.mesh.geometry.vertices.is_empty());
        let mut replay = Mesh::default();
        let draw = CHIMES.geometry.unwrap();
        draw(&input, &deck.published, &mut deck.mesh);
        let other = Input {
            ground: Ground::road(&[0.; 256]),
            state: [0.; 8],
            fingers: [None; 2],
        };
        draw(&other, &deck.published, &mut replay);
        assert!(!replay.geometry.vertices.is_empty());
        assert!(replay == deck.mesh);
    }
}
