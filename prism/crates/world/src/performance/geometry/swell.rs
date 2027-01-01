//! A moving strip of sea. The hull panels excite the same water sampled by both hulls.
mod launch;
use super::*;
pub use crate::performance::direction::fleet;
use crate::{Camera, Ground, Output, Pool, Probe, Recipe};

pub const SPEED: f32 = crate::rail::SWELL_SPEED;
pub static HULLS: crate::Module = crate::Module {
    produce: Some(crate::performance::direction::hulls),
    effect: Some(crate::performance::sheets::hulls),
    ..crate::Module::new("boats.hulls")
};
pub static COURSE: Recipe = Recipe {
    mirror_bank: false,
    horizon: 72,
    basin: false,
    speed: SPEED,
    modules: &[&HULLS, &crate::TOUCH],
};

/// Raise an eye outside a longitudinal rail until the line to the closest
/// subject clears the upper tangent of the rail's cylindrical envelope.
/// Eye and subject must be on opposite sides, outside the envelope.
fn over_rail(mut eye: Vec3, rail: Vec3, radius: f32, subject: Vec3) -> Vec3 {
    let dx = (subject.x - rail.x).abs();
    let dy = rail.y - subject.y;
    debug_assert!(dx > radius && (eye.x - rail.x) * (subject.x - rail.x) < 0.);
    let base = dx * dx - radius * radius;
    let slope = (dx * dy + radius * (base + dy * dy).sqrt()) / base;
    eye.y = eye.y.max(subject.y + (eye.x - subject.x).abs() * slope);
    eye
}

fn bank_camera() -> Camera {
    // The travelling shell fits a 0.98 m radius at unity. Frame the entire
    // contribution range once so a transient never pumps the camera.
    let rail = playhead(0, true);
    let radius = 0.98 * 1.84_f32.sqrt() + 0.01;
    // Stand aft to put the playhead cue post beside the forward cabin.
    // Include the trailer's lateral excursion and heel at the waterline.
    let eye = over_rail(
        v(rail.x - 2.05, 2.34, -3.80),
        rail,
        radius,
        v(-2.1, 0.30, 0.),
    );
    // The bank remains a diagonal foreground subject below the two hulls.
    Camera {
        eye,
        target: eye + v(3., -2.46, 1.22),
        fov_y: 0.96,
    }
}

pub fn camera(index: u8) -> Camera {
    let (eye, target, fov_y) = match index {
        // Leave room inside the near Matter bank for its moving outer shell.
        1 => (v(BANK - 1.5, 1.6, -4.1), v(0., 0.3, 0.45), 1.04),
        3 => return bank_camera(),
        2 => (v(0., 12., -4.), v(0., 0., 1.), 1.06),
        _ => (v(0., 2.1, -7.3), v(0., 0.48, 2.5), 0.96),
    };
    Camera { eye, target, fov_y }
}

// Exact periodic response of a lateral velocity relaxing towards the
// heading commanded by the course. No warm-up or draw-time accumulator.
struct Turn {
    centre: Vec3,
    velocity: Vec3,
    forward: Vec3,
    bank: f32,
    angular: Vec3,
}

impl Turn {
    fn velocity_at(&self, offset: Vec3) -> Vec3 {
        self.velocity + self.angular.cross(offset)
    }
}

const SPAN: f32 = 0.77;

/// One course observation shared by contact generation and hull placement.
#[derive(Clone, Copy)]
pub struct BoatDrive {
    pub seconds: f32,
    pub lead: f32,
}

fn track(drive: BoatDrive, side: usize) -> Turn {
    let lead = 0.54 * (drive.lead * std::f32::consts::PI).sin();
    let (width, rate, phase, z) = if side == 0 {
        (1.65, 0.91, 0., 2.15 + lead)
    } else {
        (1.96, 1.12, 1.6, -1.45 - lead)
    };
    let (sin, cos) = (drive.seconds * rate + phase).sin_cos();
    // One hull length of travel to shed slip. Solve x + tau * dx = target.
    let lag = rate * (2.45 / SPEED);
    let x = width * (sin - lag * cos) / (1. + lag * lag);
    let dx = width * rate * (cos + lag * sin) / (1. + lag * lag);
    let steer = width * rate * cos;
    let yaw_rate = -width * rate * rate * sin * SPEED / (SPEED * SPEED + steer * steer);
    let forward = v(steer, 0., SPEED).normalize();
    // The inside rail dips into a turn. Roll responds to lateral acceleration
    // over the time it takes to travel between the fore and aft supports.
    let roll_lag = rate * 2. * SPAN / SPEED;
    let slope = rate * rate * (x - roll_lag * dx / rate) / (9.81 * (1. + roll_lag * roll_lag));
    let slope_rate = rate * rate * (dx + roll_lag * rate * x) / (9.81 * (1. + roll_lag * roll_lag));
    Turn {
        centre: v(x, 0., z),
        velocity: v(dx, 0., SPEED),
        forward,
        bank: slope.atan(),
        angular: Vec3::Y * yaw_rate + forward * (slope_rate / (1. + slope * slope)),
    }
}

fn hull_contacts(drive: BoatDrive, ground: &Ground, o: &mut Output, side: usize) {
    let turn = track(drive, side);
    // Fit to the incident wave before solving. Feeding last draw's pool back
    // here would give a different wake after a seek or skipped draw.
    let sea = |x, z| ground.swell(x, z);
    let (origin, axes) = fit(&turn, sea);
    // During a crest crossing the water rises against the moving hull.
    // Use the rise across the full support span, from the aft sample
    // to the bow sample. A falling surface unloads the panels instead.
    let ahead = turn.centre + turn.forward * SPAN;
    let behind = turn.centre - turn.forward * SPAN;
    let rise = sea(ahead.x, ahead.z) - sea(behind.x, behind.z);
    for (index, panel) in launch::PANELS.iter().enumerate() {
        let [a, b] = panel.map(|q| {
            let world = origin + axes * q;
            (world, world.y - sea(world.x, world.z))
        });
        let ((low, bottom), (high, top)) = if a.1 <= b.1 { (a, b) } else { (b, a) };
        if bottom >= 0. {
            continue;
        }
        let edge = if top <= 0. {
            high
        } else {
            low.lerp(high, -bottom / (top - bottom))
        };
        // Keep the emitter at the edge but use the mean submerged depth
        // so a deep keel doesn't pin the whole stern at maximum power.
        let depth = rise - (bottom + top.min(0.)) * 0.5;
        if depth <= 0. {
            continue;
        }
        // The compact probe list loses panel identity whenever a chine lifts.
        let jets = &mut o.annotations.edit::<crate::performance::sheets::Jets>().0;
        jets[side * launch::PANELS.len() + index] = Some((o.contacts.len(), sea(edge.x, edge.z)));
        o.contacts.push(Probe {
            sole: edge.with_y(-depth),
            velocity: turn.velocity_at(edge - origin),
            age: 0.,
        });
    }
}

impl BoatDrive {
    /// Excite the incident sea before the water solve.
    pub fn advance(self, ground: &Ground, out: &mut Output) {
        for side in 0..2 {
            hull_contacts(self, ground, out, side);
        }
    }
}

fn pose(pool: &Pool, drive: BoatDrive, side: usize) -> (Vec3, Mat3) {
    fit(&track(drive, side), |x, z| pool.height(x, z))
}

fn fit(turn: &Turn, height: impl Fn(f32, f32) -> f32) -> (Vec3, Mat3) {
    let p = turn.centre;
    let f = turn.forward;
    let r = Vec3::Y.cross(f);
    let sample = |x, z| {
        let q: Vec3 = p + r * x + f * z;
        height(q.x, q.z)
    };
    let [a, b, c, d] = [
        sample(-0.41, -SPAN),
        sample(0.41, -SPAN),
        sample(-0.41, SPAN),
        sample(0.41, SPAN),
    ];
    let forward = f.with_y(0.048 + (c + d - a - b) / (4. * SPAN)).normalize();
    let up = forward.cross(r.with_y((b + d - a - c) / 1.64)).normalize();
    (
        p.with_y((a + b + c + d) * 0.25),
        Mat3::from_cols(up.cross(forward), up, forward) * Mat3::from_rotation_z(turn.bank),
    )
}

impl BoatDrive {
    /// Place the hulls on the solved surface, including their shared wake.
    pub fn fleet(self, pool: &Pool, mesh: &mut Mesh) -> [crate::VehiclePose; 2] {
        let poses = [0, 1].map(|side| pose(pool, self, side));
        let axis = (poses[1].0 - poses[0].0).with_y(0.);
        mesh.environment.sky = crate::Sky::Sea;
        let mut pair = crate::FacingPair::default();
        pair.rigid[0] = mesh.rigid.len();
        pair.lateral = axis.normalize().extend(-1.).to_array();
        // The Pursuit bounds fit a 1.55 m sphere around each capture centre.
        // Fade the facing view before a triangle can straddle the bisector.
        let blend = ((axis.length() - 3.1) / 0.25).clamp(0., 1.);
        let fleet = std::array::from_fn(|side| {
            let (origin, axes) = poses[side];
            pair.centers[side] = (origin + Vec3::Y * 0.26).extend(blend).to_array();
            launch::place(mesh, origin, axes, side);
            crate::VehiclePose {
                cabin: origin + axes * v(0., 0.53, -0.2),
                axes,
            }
        });
        pair.rigid[1] = mesh.rigid.len();
        mesh.pairs.push(pair);
        fleet
    }
}

pub const BANK: f32 = crate::performance::BANK;

const BASELINE: f32 = 0.05;

pub fn playhead(side: usize, matter: bool) -> Vec3 {
    let y = if matter { 1.05 } else { BASELINE };
    v(if side == 0 { -BANK } else { BANK }, y, 0.)
}

pub fn trail(mesh: &mut Mesh, side: usize, fade: f32, point: impl Fn(f32) -> Vec3) {
    let dye = if side == 0 { v(1., 0.35, 0.012) } else { PINK };
    let mut m = Model {
        mesh,
        origin: Vec3::ZERO,
        axes: Mat3::IDENTITY,
    };
    for i in 0..32 {
        let lag = i as f32 / 32.;
        let a = point(lag * 0.42);
        let b = point((lag + 1. / 32.) * 0.42);
        if a == b && i != 0 {
            break;
        }
        let r = fade * (1. - lag) * if i == 0 { 0.16 } else { 0.085 };
        m.block(a, Vec3::splat(r), Shading::Plain.finish(dye, 0.16, 3.8));
    }
}

pub fn ribbons(mesh: &mut Mesh, banks: [&[[f32; 3]; 256]; 2], sizes: [f32; 2]) {
    // The two ribbons carry the three band peaks past z=0, the playhead.
    for ((side, bands), size) in [-1., 1.].into_iter().zip(banks).zip(sizes) {
        let mut m = Model {
            mesh,
            origin: Vec3::ZERO,
            axes: Mat3::IDENTITY,
        };
        let mut last = None;
        for (j, &[low, mid, high]) in bands.iter().enumerate() {
            let energy = low + mid * 0.7 + high * 0.5;
            let h = 0.12 + size * 4.5 * energy / (1. + 1.9 * energy);
            let z = (j as f32 - 60.) * 0.2;
            let x = BANK * side;
            let color = v(0.015, 0.025, 0.065) + v(low * 2.7, mid * 3.5, high * 6.);
            let profile = |y: f32, w: f32| {
                [
                    v(x - w, y - 0.036, z),
                    v(x + w, y - 0.036, z),
                    v(x + w, y, z),
                    v(x - w, y, z),
                ]
            };
            let top = profile(h, 0.043);
            let line = profile(BASELINE, 0.066);
            if let Some((prev, base)) = last {
                m.loft(prev, top, [Shading::Plain.finish(color, 0.21, 1.65); 4]);
                m.loft(
                    base,
                    line,
                    [Shading::Plain.finish(v(0.04, 0.3, 0.55), 0.22, 1.); 4],
                );
                let a = prev[2].with_x(x);
                let b = top[2].with_x(x);
                m.face(
                    [a, b, b.with_y(-0.14), a.with_y(-0.14)],
                    Shading::Plain.finish(color * 0.44, 0.37, 0.23),
                );
            }
            last = Some((top, line));
        }
    }
}

/// A single deck spans the course. With two decks each side ends at centre.
/// Keep the opening clear of the boats and the low tracking cameras.
pub fn gates(mesh: &mut Mesh, offsets: &[f32], second: Option<&[f32]>) {
    for (sign, cues, dye) in [
        (-1., offsets, v(1., 0.42, 0.018)),
        (
            1.,
            second.unwrap_or(offsets),
            if second.is_some() {
                CYAN
            } else {
                v(1., 0.42, 0.018)
            },
        ),
    ] {
        let gold = Shading::Plain.finish(dye, 0.24, 3.2);
        for &offset in cues {
            let z = offset * SPEED;
            if !(-12.0..=39.0).contains(&z) {
                continue;
            }
            let mut m = Model {
                mesh,
                origin: v(0., 0., z),
                axes: Mat3::IDENTITY,
            };
            let x = sign * 4.55;
            m.block(v(x, 1.46, 0.), v(0.14, 3.42, 0.18), CARBON);
            m.block(v(x - sign * 0.085, 1.58, 0.), v(0.06, 3.16, 0.19), gold);
            for y in [0.65, 2.85] {
                m.block(v(x, y, 0.), v(0.28, 0.10, 0.20), gold);
            }
            m.block(v(sign * 2.31, 3.18, 0.), v(4.62, 0.08, 0.12), gold);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::performance::direction::boat_drive;
    use crate::{Input, World};

    #[test]
    fn bank_sightlines_clear_the_shell_and_playhead_post() {
        let lens = camera(3);
        let rail = playhead(0, true);
        let matrix = lens.matrix(16. / 9.);
        for x in [-2.1, 2.1] {
            for z in [-2.3, 2.6] {
                for y in [0.30, 0.86] {
                    let cabin = v(x, y, z);
                    let ray = cabin - lens.eye;
                    let projected = matrix.project_point3(cabin);
                    assert!(projected.x.abs() < 0.9 && projected.y.abs() < 0.9);
                    let clearance = ray.with_z(0.).normalize().cross(rail - lens.eye).z.abs();
                    assert!(clearance > 0.98 * 1.84_f32.sqrt());
                    // Nearest cue upright spans x=-4.55 ± 0.14, z=0 ± 0.10.
                    let at_edge = lens.eye + ray * ((-4.41 - lens.eye.x) / ray.x);
                    assert!(at_edge.z < -0.10);
                }
            }
        }
    }

    #[test]
    fn both_hulls_carry_speed_through_steering_reversals_and_lean_inward() {
        for side in 0..2 {
            let sample = |seconds| track(BoatDrive { seconds, lead: 0. }, side);
            let dt = 1. / 60.;
            let mut sliding = [false; 2];
            let mut leaning = [false; 2];
            for tick in 1..480 {
                let t = tick as f32 * dt;
                let turn = sample(t);
                let prev = sample(t - dt);
                let next = sample(t + dt);
                let measured = (next.centre.x - prev.centre.x) / (2. * dt);
                assert!((turn.velocity.x - measured).abs() < 0.001);
                let acceleration = (next.velocity.x - prev.velocity.x) / (2. * dt);
                let (_, axes) = fit(&turn, |_, _| 0.);
                if acceleration.abs() > 1. {
                    assert!(axes.x_axis.y * acceleration < 0.);
                    leaning[usize::from(acceleration > 0.)] = true;
                }
                if turn.forward.x * measured < 0. && measured.abs() > 0.1 {
                    sliding[usize::from(measured > 0.)] = true;
                }
            }
            assert_eq!(sliding, [true; 2]);
            assert_eq!(leaning, [true; 2]);
        }
    }

    #[test]
    fn a_passing_crest_loads_zero_one_or_both_bow_panels() {
        let mut out = Output::default();
        let mut seen = [false; 3];
        for crest in 56..86 {
            let mut bands = [[0.; 3]; 256];
            bands[crest][0] = 1.;
            let drive = BoatDrive {
                seconds: 0.,
                lead: 0.,
            };
            let ground = Ground::sea(&[0.; 256], &bands);
            out.contacts.clear();
            hull_contacts(drive, &ground, &mut out, 0);
            let turn = track(drive, 0);
            let mut bow = 0;
            for probe in &out.contacts {
                assert!(probe.sole.is_finite() && probe.sole.y < 0.);
                if (probe.sole - turn.centre).dot(turn.forward) > 0. {
                    bow += 1;
                }
            }
            seen[bow] = true;
        }
        assert!(seen.iter().all(|s| *s), "{seen:?}");
    }

    #[test]
    fn removing_leader_changes_the_trailing_hull_on_silent_water() {
        fn solo(i: &Input, o: &mut Output) {
            hull_contacts(boat_drive(i.state), &i.ground, o, 1);
        }
        static SOLO: Recipe = Recipe {
            modules: &[&crate::Module {
                produce: Some(solo),
                ..HULLS
            }],
            ..COURSE
        };
        let mut together = World::default();
        let mut single = World::default();
        let mut lift = 0_f32;
        let mut roll = 0_f32;
        for n in 0..100 {
            let mut state = [0.; 8];
            state[0] = n as f32 / 60.;
            let input = Input {
                ground: Ground::sea(&[0.; 256], &[[0.; 3]; 256]),
                state,
                fingers: [None; 2],
            };
            together.extract(&COURSE, &input);
            single.extract(&SOLO, &input);
            let (a, axes) = pose(together.pool.as_ref().unwrap(), boat_drive(state), 1);
            let (b, other) = pose(single.pool.as_ref().unwrap(), boat_drive(state), 1);
            assert_eq!(a.x, b.x);
            assert_eq!(a.z, b.z);
            lift = lift.max((a.y - b.y).abs());
            roll = roll.max((axes.x_axis.y - other.x_axis.y).abs());
        }
        println!("leader wake, peak difference: {lift:.4} m, lateral slope {roll:.4}");
        assert!(lift > 0.005 && roll > 0.01);
    }
}
