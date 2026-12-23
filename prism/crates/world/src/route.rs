//! Periodic centreline, parameterised by metres of travel. Only the origin
//! moves with the convoy. A given gate keeps its heading as it approaches.
use glam::{vec2, Vec2, Vec3};
use std::sync::OnceLock;

const PERIOD: usize = 144;
const RATE: f32 = std::f32::consts::TAU / PERIOD as f32;
const SWING: f32 = 0.54;
const HALF: f32 = 0.5;

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Route {
    phase: f32,
    amount: f32,
    origin: Vec2,
}

fn heading(s: f32) -> f32 {
    SWING * (s * RATE).sin()
}

fn tangent(angle: f32) -> Vec2 {
    let (s, c) = angle.sin_cos();
    vec2(s, c)
}

// Integrate unit tangents once at metre intervals. A partial lap includes
// the forward displacement of every completed lap, including before zero.
fn station(s: f32) -> Vec2 {
    static PATH: OnceLock<[Vec2; PERIOD + 1]> = OnceLock::new();
    let table = PATH.get_or_init(|| {
        let mut points = [Vec2::ZERO; PERIOD + 1];
        for i in 0..PERIOD {
            points[i + 1] = points[i] + tangent(heading(i as f32 + HALF));
        }
        points
    });
    let lap = (s / PERIOD as f32).floor();
    let u = (s - lap * PERIOD as f32).clamp(0., PERIOD as f32);
    let i = (u as usize).min(PERIOD - 1);
    table[i].lerp(table[i + 1], u - i as f32) + lap * table[PERIOD]
}

impl Route {
    pub fn new(time: f32, amount: f32) -> Self {
        let phase = (time * crate::rail::WAKE_SPEED).rem_euclid(PERIOD as f32);
        Self {
            phase,
            amount,
            origin: station(phase),
        }
    }

    pub fn yaw(self, z: f32) -> f32 {
        self.amount * heading(self.phase + z)
    }

    pub fn curvature(self, z: f32) -> f32 {
        self.amount * SWING * RATE * ((self.phase + z) * RATE).cos()
    }

    fn center(self, z: f32) -> Vec2 {
        vec2(0., z).lerp(station(self.phase + z) - self.origin, self.amount)
    }

    pub fn point(self, p: Vec3) -> Vec3 {
        let t = tangent(self.yaw(p.z));
        let q = self.center(p.z) + p.x * vec2(t.y, -t.x);
        Vec3::new(q.x, p.y, q.y)
    }

    pub fn inverse(self, p: Vec3) -> Vec3 {
        // Project onto the local normal. The course is monotone in world Z.
        let q = vec2(p.x, p.z);
        let mut z = p.z;
        for _ in 0..6 {
            let t = tangent(self.yaw(z));
            let delta = q - self.center(z);
            let x = delta.dot(vec2(t.y, -t.x));
            let step = delta.dot(t) / (1. - self.curvature(z) * x).max(0.5);
            if step.abs() < 0.0001 {
                break;
            }
            z += step;
        }
        let t = tangent(self.yaw(z));
        let x = (q - self.center(z)).dot(vec2(t.y, -t.x));
        Vec3::new(x, p.y, z)
    }

    pub fn samples(self) -> [[f32; 4]; 64] {
        std::array::from_fn(|i| {
            let z = i as f32 - 16.;
            let p = self.center(z);
            let t = tangent(self.yaw(z));
            [p.x, p.y, t.x, t.y]
        })
    }
}

#[test]
fn gates_hold_their_pose_and_contacts_round_trip_across_laps() {
    for tick in -60..600 {
        let time = tick as f32 / 60.;
        let next = Route::new(time + 1. / crate::rail::WAKE_SPEED, 1.);
        for amount in [0.2, 0.5, 1.] {
            let route = Route::new(time, amount);
            for x in [-6., 0., 6.] {
                for z in [-12., -1.25, 0., 2.75, 34., 39.] {
                    let p = Vec3::new(x, 0., z);
                    let at = route.point(p);
                    assert!(route.inverse(at).distance(p) < 0.001);
                    if amount == 1. {
                        let later = next.point(p - Vec3::Z);
                        assert!((at - later).distance(route.point(Vec3::Z)) < 0.001);
                    }
                }
            }
        }
    }
}
