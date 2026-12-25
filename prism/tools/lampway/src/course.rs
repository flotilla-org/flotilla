//! The road as a function of distance. Metres, +Y up, +Z towards the sunset.
//! Positive curvature turns right. Positive lateral offsets lie to the right.
use glam::{vec3, Mat3, Vec3};

/// Heading change in degrees over a length, the grade at its end, how the
/// hillside stands (+1 rises on the right, -1 on the left, 0 falls away on
/// both sides), and what is built there.
struct Leg {
    length: f32,
    turn: f32,
    grade: f32,
    hill: f32,
    works: Works,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Works {
    Forest,
    Cliff,
    /// A roof on columns. Low sun comes between them in bars.
    Gallery,
    Viaduct,
    Terrace,
    Quay,
}

const fn leg(length: f32, turn: f32, grade: f32, hill: f32, works: Works) -> Leg {
    Leg {
        length,
        turn,
        grade,
        hill,
        works,
    }
}

use Works::*;
const LEGS: [Leg; 17] = [
    leg(60., 0., 0.075, 1., Forest),
    leg(64., 42., 0.085, 1., Forest),
    leg(74., -66., 0.095, 1., Forest),
    leg(50., 0., 0.10, 1., Forest),
    leg(74., 76., 0.105, 1., Cliff),
    leg(70., -60., 0.10, 1., Cliff),
    leg(50., 0., 0.095, 1., Cliff),
    leg(56., 62., 0.09, 1., Cliff),
    // Heads across the light, then turns to face it.
    leg(150., -54., 0.06, 1., Gallery),
    leg(26., 0., -0.07, 0., Viaduct),
    leg(120., 0., 0.15, 0., Viaduct),
    leg(78., 88., 0.10, -1., Terrace),
    leg(100., -138., 0.10, -1., Terrace),
    leg(76., 104., 0.105, 1., Terrace),
    leg(70., -84., 0.095, -1., Terrace),
    leg(80., 30., 0.055, -1., Terrace),
    leg(150., 0., 0.03, 0., Quay),
];

/// Half the paved width.
pub const HALF: f32 = 3.0;
/// The parapet or bank. The rider's centre cannot pass it.
pub const WALL: f32 = HALF + 0.55;
/// Lamps every this many metres.
pub const LAMP_STEP: f32 = 26.;
/// Extra length before the start and after the finish, so nothing ends in view.
pub const LEAD: f32 = 60.;
/// Horizontal direction of the sunset.
pub const SUN_YAW: f32 = 0.085;

#[derive(Clone, Copy, Debug)]
pub struct Station {
    pub position: Vec3,
    pub yaw: f32,
    pub curvature: f32,
    pub grade: f32,
    pub hill: f32,
    pub works: Works,
}

/// Lateral right, up and forward at a point on the road.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub position: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub forward: Vec3,
    pub curvature: f32,
    pub grade: f32,
    pub yaw: f32,
    pub hill: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Lamp {
    pub s: f32,
    pub d: f32,
    /// The burner.
    pub head: Vec3,
    pub foot: Vec3,
}

pub struct Course {
    stations: Vec<Station>,
    pub lamps: Vec<Lamp>,
    pub length: f32,
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

impl Default for Course {
    fn default() -> Self {
        Self::new()
    }
}

impl Course {
    /// One station per metre, integrated at a quarter of that.
    pub fn new() -> Self {
        let length: f32 = LEGS.iter().map(|l| l.length).sum();
        let mut stations = Vec::new();
        let mut p = Vec3::ZERO;
        let mut yaw = 0.0f32;
        let (mut index, mut start) = (0, 0.);
        let count = (length + 2. * LEAD) as usize;
        for i in 0..=count {
            let s = i as f32 - LEAD;
            while index + 1 < LEGS.len() && s >= start + LEGS[index].length {
                start += LEGS[index].length;
                index += 1;
            }
            let now = &LEGS[index];
            let before = &LEGS[index.saturating_sub(1)];
            let u = ((s - start) / now.length).clamp(0., 1.);
            // A held bend with easy entry and exit. The mean is one.
            let bend = |u: f32| smooth(u * 4.).min(smooth((1. - u) * 4.)) / 0.75;
            let curvature = if (0.0..length).contains(&s) {
                now.turn.to_radians() / now.length * bend(u)
            } else {
                0.
            };
            // The hump at the viaduct is short enough to leave the ground.
            let ease = if now.works == Viaduct && now.grade > 0.1 {
                6.
            } else {
                24.
            };
            let slope =
                |s: f32| before.grade + (now.grade - before.grade) * smooth((s - start) / ease);
            let grade = slope(s);
            let hill = before.hill + (now.hill - before.hill) * smooth((s - start + 8.) / 34.);
            stations.push(Station {
                position: p,
                yaw,
                curvature,
                grade,
                hill,
                works: now.works,
            });
            // The profile must agree with its own slope, or the runners skip.
            let fall = slope(s + 0.5);
            for _ in 0..4 {
                yaw += curvature * 0.125;
                p += vec3(yaw.sin(), -fall, yaw.cos()) * 0.25;
                yaw += curvature * 0.125;
            }
        }
        // Start of the ride at the origin of distance, lake level well below.
        let shift = stations[LEAD as usize].position;
        for s in &mut stations {
            s.position -= shift;
        }
        let mut course = Self {
            stations,
            lamps: Vec::new(),
            length,
        };
        let mut s = 30.;
        let mut side = 1.0f32;
        while s < length - 8. {
            // Lamps stand inside bends, where a good line passes anyway, and
            // change sides on straights so the line has to choose.
            let k = course.at(s + 4.).curvature;
            side = if k.abs() > 0.006 { k.signum() } else { -side };
            let f = course.at(s);
            let d = side * (HALF + 0.95);
            let foot = f.position + f.right * d;
            course.lamps.push(Lamp {
                s,
                d,
                foot,
                head: foot + Vec3::Y * 3.05 - f.right * side * 0.62,
            });
            s += LAMP_STEP;
        }
        course
    }

    pub fn stations(&self) -> &[Station] {
        &self.stations
    }

    /// Where the first leg of this kind begins.
    pub fn first(&self, works: Works) -> f32 {
        self.stations.iter().position(|s| s.works == works).unwrap() as f32 - LEAD
    }

    pub fn works(&self, s: f32) -> Works {
        self.stations[((s + LEAD).max(0.) as usize).min(self.stations.len() - 1)].works
    }

    pub fn at(&self, s: f32) -> Frame {
        let x = (s + LEAD).clamp(0., self.stations.len() as f32 - 1.001);
        let i = x as usize;
        let u = x - i as f32;
        let (a, b) = (&self.stations[i], &self.stations[i + 1]);
        let mix = |a: f32, b: f32| a + (b - a) * u;
        let yaw = mix(a.yaw, b.yaw);
        let grade = mix(a.grade, b.grade);
        let curvature = mix(a.curvature, b.curvature);
        // Cubic through both tangents. A straight chord would show at speed.
        let t = |s: &Station| vec3(s.yaw.sin(), -s.grade, s.yaw.cos());
        let (u2, u3) = (u * u, u * u * u);
        let position = a.position * (2. * u3 - 3. * u2 + 1.)
            + b.position * (3. * u2 - 2. * u3)
            + t(a) * (u3 - 2. * u2 + u)
            + t(b) * (u3 - u2);
        let forward = vec3(yaw.sin(), -grade, yaw.cos()).normalize();
        let level = vec3(yaw.cos(), 0., -yaw.sin());
        // Banked into the bend by up to six degrees.
        let bank = (curvature * 4.2).clamp(-0.105, 0.105);
        let up = forward.cross(level).normalize();
        let right = (level - up * bank).normalize();
        Frame {
            position,
            right,
            up: forward.cross(right),
            forward,
            curvature,
            grade,
            yaw,
            hill: mix(a.hill, b.hill),
        }
    }

    /// A point `d` to the right of the crown and `h` above the road.
    pub fn point(&self, s: f32, d: f32, h: f32) -> Vec3 {
        let f = self.at(s);
        f.position + f.right * d + f.up * h
    }

    /// Nearest distance along the road to a world position, near a guess.
    pub fn nearest(&self, p: Vec3) -> (f32, f32) {
        let mut best = (f32::MAX, 0);
        for (i, s) in self.stations.iter().enumerate() {
            let d = (s.position - p).with_y(0.).length_squared();
            if d < best.0 {
                best = (d, i);
            }
        }
        (best.1 as f32 - LEAD, best.0.sqrt())
    }

    pub fn axes(&self, s: f32) -> Mat3 {
        let f = self.at(s);
        Mat3::from_cols(f.right, f.up, f.forward)
    }
}

#[test]
fn the_road_descends_without_crossing_itself() {
    let c = Course::new();
    let st = c.stations();
    for (i, a) in st.iter().enumerate() {
        for b in &st[(i + 60).min(st.len())..] {
            assert!((a.position - b.position).with_y(0.).length() > 26.);
        }
        assert!(a.curvature.abs() < 1. / 24., "tighter than 24 m: {a:?}");
    }
    assert!(st[0].position.y - st.last().unwrap().position.y > 90.);
}

#[test]
fn frames_are_left_handed_continuous_and_banked_into_the_bend() {
    let c = Course::new();
    let mut last = c.at(0.);
    for i in 1..14_000 {
        let f = c.at(i as f32 * 0.1);
        assert!((f.position - last.position).length() < 0.13);
        assert!(f.forward.angle_between(last.forward) < 0.02);
        // Right, up, forward follow the renderer's left-handed view.
        assert!((f.up.cross(f.forward) - f.right).length() < 1e-4);
        assert!(f.up.y > 0.9);
        if f.curvature > 0.02 {
            assert!(f.right.y < 0., "a right bend lowers the right edge");
        }
        last = f;
    }
}
