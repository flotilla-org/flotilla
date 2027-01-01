//! Reconstruct both cars from the same bounded lead history on every draw.
use crate::{Camera, Coupe, CoupePose, Ground, Input, Output, Probe, RACE};
use glam::{vec3 as v, Mat3, Vec3};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy)]
pub struct RaceFrame {
    pub faders: Option<[f32; 2]>,
    /// Signed separation along the track in metres. Positive when B leads.
    pub gap: f32,
}

#[derive(Clone)]
struct Cars([Car; 2], [u8; 2]);
#[derive(Clone, Copy)]
pub(super) struct Tyres(pub usize);

impl crate::Publications {
    /// Wet wheel count per car, before transforming the road onto its route.
    pub fn submerged_wheels(&self) -> Option<[u8; 2]> {
        self.get::<Cars>().map(|cars| cars.1)
    }

    pub fn cars(&self) -> [Option<crate::VehiclePose>; 2] {
        self.get::<Cars>().map_or([None; 2], |cars| {
            cars.0.each_ref().map(|car| {
                Some(crate::VehiclePose {
                    cabin: car.origin + car.axes.y_axis * 0.87,
                    axes: car.axes,
                })
            })
        })
    }
}

impl Output {
    pub fn cars(&self) -> [Option<crate::VehiclePose>; 2] {
        self.published.cars()
    }
    pub fn race(&self) -> Option<RaceFrame> {
        self.published.get().copied()
    }
}

#[derive(Clone)]
pub(crate) struct Car {
    pub origin: Vec3,
    pub axes: Mat3,
    pub yaw: f32,
    pub steer: f32,
    pub spin: [f32; 4],
    pub tyres: [Probe; 4],
}

const DT: f32 = 1. / 60.;
use crate::geometry::coupe::{AXLE, HALF_TRACK};
#[cfg(test)]
use crate::geometry::coupe::{LINER_BASE, LINER_RISE, LINER_SPAN};

// A raised cosine leaves two ticks for velocity and acceleration. Pad a
// short replay with its first observation so a steady lead starts settled.
fn lead_motion(history: &VecDeque<(u64, f32)>) -> Vec3 {
    let mut samples = Vec3::ZERO;
    let initial = history[0].1;
    for i in 0..34 {
        let w = (std::f32::consts::PI * (i + 1) as f32 / 35.).sin().powi(2);
        let sample = |age: usize| {
            let index = history.len().saturating_sub(age + 1);
            history[index].1 - initial
        };
        samples += v(sample(i), sample(i + 1), sample(i + 2)) * w;
    }
    let [now, prev, before] = (samples / 17.5).to_array();
    v(
        (now + initial).clamp(-1., 1.),
        (now - prev) / DT,
        (now - 2. * prev + before) / (DT * DT),
    )
}

// Position, velocity and acceleration along the lateral axis.
fn sway(time: f32, rate: f32, phase: f32) -> Vec3 {
    let (s, c) = (time * rate + phase).sin_cos();
    v(s, rate * c, -rate * rate * s)
}

fn bend(time: f32) -> Vec3 {
    0.48 * sway(time, 1.43, 0.) + 0.17 * sway(time, 2.7, 0.)
}

pub fn chase(time: f32, lead: f32) -> Camera {
    let heave = 0.038 * (8.1 * time).sin() + 0.014 * (17. * time).sin();
    Camera {
        eye: v(bend(time - 0.22).x, 1.86 + heave, -8.3 - 0.22 * lead.abs()),
        target: v(bend(time + 0.19).x + 0.27 * lead, 0.92, 3.5),
        fov_y: 0.93,
    }
}

fn drive(g: &Ground, time: f32, side: f32, motion: Vec3) -> Car {
    let [z, surge, acceleration] = (motion * (2. * side)).to_array();
    let speed = RACE.speed + surge;
    let [offset, lateral, corner] = (bend(time) + 0.24 * sway(time, 2.12, side)).to_array();
    let x = offset + side * 1.84;
    // A parallel lane travels farther on the outside of a bend. Centreline
    // speed stays tied to transport. Steering uses a bicycle wheelbase.
    let route = g.course.route;
    let curvature = route.map_or(0., |r| r.curvature(z));
    let lane_speed = speed * (1. - curvature * x);
    let corner = corner + lane_speed * speed * curvature;
    let turn_rate = corner / lane_speed.max(6.);
    let steer = (2. * AXLE * turn_rate / lane_speed.max(6.)).atan();
    let slip = (corner * 0.018 * (1. + surge.abs() / RACE.speed)).clamp(-0.1, 0.1);
    let yaw = lateral.atan2(lane_speed) + slip + route.map_or(0., |r| r.yaw(z) - steer * 0.5);
    let local = v(x, 0., z);
    let center = route.map_or(local, |r| r.point(local));
    let heading = Mat3::from_rotation_y(yaw);
    let tyres = [
        (-HALF_TRACK, -AXLE),
        (HALF_TRACK, -AXLE),
        (-HALF_TRACK, AXLE),
        (HALF_TRACK, AXLE),
    ]
    .map(|(dx, dz)| {
        let arm = heading * v(dx, 0., dz);
        let p = route.map_or(center + arm, |r| r.inverse(center + arm));
        let radius = route.map_or(arm, |r| Mat3::from_rotation_y(-r.yaw(p.z)) * arm);
        Probe {
            sole: p.with_y(g.height(p.x, p.z)),
            velocity: v(lateral, 0., lane_speed) + Vec3::Y.cross(radius) * turn_rate,
            age: 0.,
        }
    });

    // Reconstruct spring travel from the road just traversed. The four
    // unsprung wheels stay on the sampled road as the body settles.
    let mut contact = Vec3::ZERO;
    let mut ride = Vec3::ZERO;
    let mut velocity = Vec3::ZERO;
    for age in (0..=20).rev() {
        let [a, b, c, d] = tyres.map(|p| g.height(p.sole.x, p.sole.z - age as f32 * DT * speed));
        let equilibrium = v(
            (a + b + c + d) * 0.25,
            (a + b - c - d) / (4. * AXLE),
            (b + d - a - c) / (4. * HALF_TRACK),
        );
        if age == 0 {
            contact = equilibrium;
        }
        if age == 20 {
            ride = equilibrium;
        }
        velocity += ((equilibrium - ride) * 324. - velocity * 24.) * DT;
        ride += velocity * DT;
    }
    // Work in the current contact plane. Bank and grade belong to the
    // road. Only spring lag and load transfer consume suspension travel.
    ride.y -= 0.038 * (acceleration / 22.).tanh();
    ride.z += 0.016 * corner;
    let delta = ride - contact;
    let [a, b, c, d] = tyres.map(|p| p.sole.y);
    // A twisted road cannot be fitted by a single rigid plane. Reserve
    // the residual diagonal displacement before adding pitch and roll.
    let twist = ((a - b) - (c - d)).abs() * 0.25;
    // Leave 13 mm of the 73 mm static gap for the shoulder under tilt.
    let available = (0.060 - twist).max(0.);
    let stroke = delta.abs().dot(v(1., AXLE, HALF_TRACK));
    // Progressive stops over the last half of the stroke, preserving
    // the proportions of the three motions and the small-signal response.
    let knee = available * 0.5;
    if stroke > knee {
        let limited = knee * (2. - knee / stroke);
        ride = contact + delta * (limited / stroke);
    }
    let pitch = ride.y.atan();
    let roll = (ride.z * pitch.cos()).atan();
    Car {
        origin: center.with_y(ride.x),
        axes: heading * Mat3::from_rotation_x(pitch) * Mat3::from_rotation_z(roll),
        yaw,
        steer,
        // For a path parallel to the centreline, ds_lane = ds - x d(yaw).
        // Use the nominal lane through bends, so lateral weave cannot
        // teleport the wheel phase. The axle also follows local steering.
        spin: std::array::from_fn(|i| {
            let dx = if i % 2 == 0 { -HALF_TRACK } else { HALF_TRACK };
            let lane = side * 1.84 * route.map_or(0., |r| r.yaw(z));
            (time * RACE.speed + z - lane - dx * yaw) / crate::tyre::RADIUS
        }),
        tyres,
    }
}

#[derive(Clone, Default)]
struct Leads(VecDeque<(u64, f32)>);

/// One observation from any motion source. Camera choice is independent.
#[derive(Clone, Copy)]
pub struct RaceDrive {
    pub seconds: f32,
    pub lead: f32,
}

impl Leads {
    fn sample(&mut self, tick: u64, value: f32) -> Vec3 {
        let leads = &mut self.0;
        if leads.back().is_some_and(|&(last, _)| last > tick) {
            leads.clear();
        }
        if let Some(&(last, lead)) = leads.back() {
            if last == tick {
                leads.pop_back();
            }
            for t in last.saturating_add(1).max(tick.saturating_sub(35))..tick {
                leads.push_back((t, lead));
            }
        }
        leads.push_back((tick, value));
        while leads.len() > 36 {
            leads.pop_front();
        }
        lead_motion(leads)
    }
}

impl RaceDrive {
    pub fn advance(self, ground: &Ground, out: &mut Output) {
        let tick = (self.seconds * 60.).round() as u64;
        let motion = out.memory.edit::<Leads>().sample(tick, self.lead);
        self.place(ground, out, motion);
    }

    pub(super) fn place(self, ground: &Ground, out: &mut Output, motion: Vec3) {
        let faders = ground.twin.and_then(|t| t.faders);
        out.annotations.publish(Tyres(out.contacts.len()));
        out.published.publish(crate::RaceFrame {
            faders,
            gap: 4. * motion.x,
        });
        let mut wet = [0; 2];
        let cars = [0, 1].map(|lane| {
            let side = [-1., 1.][lane];
            let mut car = drive(ground, self.seconds, side, motion);
            wet[lane] = car.tyres.iter().filter(|p| p.sole.y < 0.).count() as u8;
            out.contacts.extend(car.tyres);
            if let Some(route) = ground.course.route {
                for wheel in &mut car.tyres {
                    wheel.sole = route.point(wheel.sole);
                }
            }
            car
        });
        out.published.publish(Cars(cars, wet));
    }
}

pub(super) fn draw(input: &Input, source: &crate::Publications, mesh: &mut crate::Mesh) {
    let Some(cars) = source.get::<Cars>() else {
        return;
    };
    let faders = source.get::<RaceFrame>().and_then(|r| r.faders);
    let poses = cars.0.each_ref().map(|car| CoupePose {
        origin: car.origin,
        axes: car.axes,
        yaw: car.yaw,
        steer: car.steer,
        spin: car.spin,
        soles: car.tyres.map(|t| t.sole),
    });
    if mesh.environment.sky == crate::Sky::Clear {
        mesh.environment.sky = crate::Sky::Canyon;
    }
    use crate::geometry::coupe::Space;
    // Sampled circuits already resolved the vehicle poses along the route.
    let space = if input.ground.course.route.is_some() {
        Space::World
    } else {
        Space::Course
    };
    Coupe::append_pair(mesh, &poses, faders, space);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn travel_stays_inside_the_arch_during_circuit_handoffs() {
        let mut lo = f32::INFINITY;
        let mut hi = -lo;
        for tick in 0..720 {
            let t = tick as f32 * DT;
            let bend = crate::Bend::circuit(t, 1.);
            let route = bend.route.unwrap();
            let ground = Ground::road(&[0.5; 256]).with_course(bend);
            for side in [-1., 1.] {
                for accel in [-30., 0., 30.] {
                    let car = drive(&ground, t, side, v(0., 0., accel));
                    for wheel in car.tyres {
                        let hub = route.point(wheel.sole) + Vec3::Y * crate::tyre::LOADED;
                        let travel = car.axes.y_axis.dot(hub - car.origin) - crate::tyre::LOADED;
                        lo = lo.min(travel);
                        hi = hi.max(travel);
                    }
                }
            }
        }
        eprintln!("Circuit travel {lo:.5}..{hi:.5} m");
        let gap = LINER_BASE + LINER_RISE - crate::tyre::LOADED - crate::tyre::RADIUS;
        assert!(hi < gap && lo > -gap);
        assert!(hi > 0.01 && lo < -0.01);
    }

    #[test]
    fn loaded_tyre_shoulders_clear_the_liner_on_banked_crests() {
        let mut clearance = f32::INFINITY;
        for tick in 0..720 {
            let t = tick as f32 * DT;
            let bend = crate::Bend::circuit(t, 1.);
            let route = bend.route.unwrap();
            let bands = std::array::from_fn(|i| {
                let phase = (i as f32 * 0.20 + t * RACE.speed) * 0.86;
                [0.25 + 0.18 * phase.sin(), 0.1, 0.22 + 0.2 * phase.cos()]
            });
            let lane = (&[0.5; 256], &bands);
            let twin = crate::TwinRoad::new([lane, lane]);
            let ground = Ground::road(lane.0)
                .with_twin(Some(&twin))
                .with_course(bend);
            for side in [-1., 1.] {
                let car = drive(&ground, t, side, v(0., 0., 25. * (t * 3.).cos()));
                for (i, wheel) in car.tyres.iter().enumerate() {
                    let hub = route.point(wheel.sole) + Vec3::Y * crate::tyre::LOADED;
                    let yaw = car.yaw + if i >= 2 { car.steer } else { 0. };
                    let axle = Mat3::from_rotation_y(yaw);
                    for j in 0..=16 {
                        let (sn, cs) = (j as f32 * std::f32::consts::PI / 16.).sin_cos();
                        for x in [-0.114, 0.114] {
                            let shoulder = axle * v(x, 0.351 * sn, 0.351 * cs);
                            let p = car.axes.transpose() * (hub - car.origin + shoulder);
                            let z = (p.z.abs() - AXLE) / LINER_SPAN;
                            let crown = LINER_BASE + LINER_RISE * (1. - z * z).max(0.).sqrt();
                            clearance = clearance.min(crown - p.y);
                        }
                    }
                }
            }
        }
        eprintln!("Banked shoulder clearance {clearance:.5} m");
        assert!(clearance > 0.);
    }

    #[test]
    fn wheel_travel_accounts_for_both_turn_directions_and_the_lap_join() {
        let sample = |t| {
            let course = crate::Bend::circuit(t, 1.);
            let g = Ground::road(&[0.5; 256]).with_course(course);
            drive(&g, t, 1., Vec3::ZERO)
        };
        let lap = 144. / RACE.speed;
        for (t, sign) in [(lap, 1.), (lap * 0.5, -1.)] {
            let a = sample(t - 0.1);
            let b = sample(t + 0.1);
            let left = (b.spin[0] - a.spin[0]) * crate::tyre::RADIUS;
            let right = (b.spin[1] - a.spin[1]) * crate::tyre::RADIUS;
            assert!((left - right) * sign > 0.);
            assert!((left - right - 2. * HALF_TRACK * (b.yaw - a.yaw)).abs() < 0.0001);
            assert!((left - 0.2 * RACE.speed).abs() < 0.5);
        }
    }

    #[test]
    fn side_lens_clears_gantry_and_frames_both_cabins() {
        let lens = crate::viewpoint(1, [0., 0., 0., 0., 0., 0., 6., 0.]);
        let eye = lens.eye;
        assert!(eye.x.abs() < 5. && eye.y < 4.4 && eye.x.abs() + eye.y < 8.3);
        let wave = std::array::from_fn(|i| (i as f32 * 0.13).sin().abs());
        let mut bounds = Vec3::ZERO;
        for tick in 0..1200 {
            let t = tick as f32 * 0.05;
            let g = Ground::road(&wave).with_course(crate::Bend::circuit(t, 1.));
            let matrix = g.course.camera(lens).matrix(16. / 9.);
            for lead in [-1., -0.5, 0., 0.5, 1.] {
                for side in [-1., 1.] {
                    let car = drive(&g, t, side, Vec3::X * lead);
                    for x in [-0.62, 0.62] {
                        for y in [0.83, 1.35] {
                            for z in [-0.7, 0.7] {
                                let point = car.origin + car.axes * v(x, y, z);
                                let clip = matrix * point.extend(1.);
                                assert!(clip.w > 0.);
                                bounds = bounds.max((clip.truncate() / clip.w).abs());
                            }
                        }
                    }
                }
            }
        }
        assert!(bounds.x < 1. && bounds.y < 1., "{bounds:?}");
    }

    #[test]
    fn facing_views_keep_each_shell_on_one_side_of_the_atlas() {
        // A triangle that straddles the lane separator would stretch
        // across both tiles. Check the body envelope through lead changes.
        let wave = std::array::from_fn(|i| (i as f32 * 0.13).sin().abs());
        let mut worst = f32::MAX;
        for tick in 0..1200 {
            let t = tick as f32 * 0.05;
            let g = Ground::road(&wave).with_course(crate::Bend::circuit(t, 1.));
            for lead in [-1., -0.5, 0., 0.5, 1.] {
                let cars = [-1., 1.].map(|side| drive(&g, t, side, Vec3::X * lead));
                let right = (cars[0].axes.x_axis + cars[1].axes.x_axis)
                    .with_y(0.)
                    .normalize();
                let span = (cars[1].origin - cars[0].origin).dot(right) * 0.5;
                for car in cars {
                    let local = car.axes.transpose() * right;
                    worst = worst.min(span - local.abs().dot(v(1.15, 0.74, 2.12)));
                }
            }
        }
        assert!(worst > 0., "crossed lane separator by {} m", -worst);
    }

    #[test]
    fn lead_reversal_drives_tyres_without_teleporting() {
        let mut world = crate::World::default();
        let mut previous = None;
        let mut passing = false;
        for t in 0..40 {
            world.extract(
                &crate::RACE,
                &crate::Input {
                    ground: Ground::road(&[0.; 256]),
                    state: [
                        t as f32 / 60.,
                        0.,
                        0.,
                        if t == 0 { -1. } else { 1. },
                        0.,
                        0.,
                        0.,
                        0.,
                    ],
                    fingers: [None; 2],
                },
            );
            let wet = world.output.published.submerged_wheels().unwrap();
            for (n, probes) in wet
                .into_iter()
                .zip(world.output.contacts.as_chunks::<4>().0)
            {
                assert_eq!(n as usize, probes.iter().filter(|p| p.sole.y < 0.).count());
            }
            let tyre = world.output.contacts[4];
            if let Some(z) = previous {
                assert!(f32::abs(tyre.sole.z - z) < 0.30);
            }
            previous = Some(tyre.sole.z);
            passing |= tyre.velocity.z > crate::RACE.speed + 3. && tyre.velocity.x.abs() > 0.1;
        }
        assert!(passing);
    }

    #[test]
    fn varying_lead_replays_after_motion_and_wake_windows() {
        let replay = |start| {
            let mut world = crate::World::default();
            for tick in start..=90 {
                let t = tick as f32 * DT;
                world.extract(
                    &RACE,
                    &Input {
                        ground: Ground::road(&[0.; 256]),
                        state: [t, 0., 0., (t * 9.).sin(), 0., 0., 6., 0.],
                        fingers: [None; 2],
                    },
                );
            }
            world
        };
        let full = replay(0);
        let seek = replay(20);
        assert_eq!(full.fluid, seek.fluid);
        assert!(full.output.mesh == seek.output.mesh);
    }

    #[test]
    fn suspension_lags_a_road_step_and_load_shifts_under_acceleration() {
        let flat = Ground::road(&[0.; 256]);
        let wave = std::array::from_fn(|i| if i >= 64 { 1. } else { 0. });
        let step = Ground::road(&wave);
        let before = drive(&flat, 0., 1., Vec3::ZERO);
        let climbing = drive(&step, 0., 1., Vec3::ZERO);
        let settled = drive(&Ground::road(&[1.; 256]), 0., 1., Vec3::ZERO);
        assert!(climbing.origin.y > before.origin.y && climbing.origin.y < settled.origin.y);
        for tyre in climbing.tyres {
            assert_eq!(tyre.sole.y, step.height(tyre.sole.x, tyre.sole.z));
        }
        assert!(climbing.axes.z_axis.y > 0.);
        assert!(drive(&flat, 0., 1., Vec3::Z * 10.).axes.z_axis.y > 0.);
        assert!(drive(&flat, 0., 1., -Vec3::Z * 10.).axes.z_axis.y < 0.);
        assert!(before.steer.abs() > 0. && before.axes.x_axis.y.abs() > 0.);
    }

    #[test]
    fn chase_frames_both_cars_across_the_course() {
        let g = Ground::road(&[0.; 256]);
        for tick in 0..600 {
            let time = tick as f32 * DT;
            for lead in [-1., 0., 1.] {
                let lens = chase(time, lead).matrix(16. / 9.);
                for side in [-1., 1.] {
                    let car = drive(&g, time, side, Vec3::X * lead);
                    for x in [-1., 1.] {
                        for y in [0., 1.35] {
                            for z in [-2.15, 2.] {
                                let projected =
                                    lens.project_point3(car.origin + car.axes * v(x, y, z));
                                assert!(
                                    projected.x.abs() < 1. && projected.y.abs() < 1.,
                                    "{projected:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn seeking_discards_future_lead_and_duplicate_ticks_replace() {
    let mut history = Leads::default();
    history.sample(100, -1.);
    history.sample(101, 1.);
    assert_eq!(history.sample(2, 0.3), v(0.3, 0., 0.));
    assert_eq!(history.sample(2, 0.5), v(0.5, 0., 0.));
    assert_eq!(history.sample(1000, 0.5), v(0.5, 0., 0.));
}
