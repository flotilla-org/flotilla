//! The ride. Fixed 120 Hz steps over the road's own coordinates, so a run is
//! exactly its inputs. Every view reads the same [Pose].
use crate::course::{Course, HALF, WALL};
use glam::{vec2, vec3, Vec2, Vec3};
use std::sync::Arc;

pub const HZ: u32 = 120;
pub const DT: f32 = 1. / HZ as f32;
const G: f32 = 9.81;
/// Metres a second at the first frame.
const START: f32 = 15.;
/// Slopes pull harder than they should. A real pass would take minutes.
const PULL: f32 = 2.6;
/// How far to the side the pole reaches a burner.
pub const REACH: f32 = 3.1;
/// A burner takes the flame this far ahead, so the rider sees it catch.
const STRETCH: f32 = 5.;
pub const TAIL: usize = 12;
/// Share of the grip that full lock asks for.
const GRIP: f32 = 1.35;
/// Radians a second at full lock, however slow the sled.
const LOCK: f32 = 0.7;
/// Share of a bend that rolling runners take by themselves.
const FOLLOW: f32 = 0.8;
/// How fast an open hand lets the sled line up with the road.
const STRAIGHTEN: f32 = 3.;
const TAIL_GAP: f32 = 0.135;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Input {
    /// -100 left to 100 right.
    pub steer: i8,
    pub tuck: bool,
    /// Boot heels on the road.
    pub brake: bool,
    /// Break the runners loose.
    pub slide: bool,
}

impl Input {
    pub fn flags(self) -> String {
        let s: String = [(self.tuck, 't'), (self.brake, 'b'), (self.slide, 's')]
            .iter()
            .filter_map(|&(on, c)| on.then_some(c))
            .collect();
        if s.is_empty() {
            "-".into()
        } else {
            s
        }
    }
}

/// Run-length text. One `ticks steer flags` line per held input.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Take(pub Vec<Input>);

impl Take {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut out = Vec::new();
        for (n, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap().trim();
            if line.is_empty() {
                continue;
            }
            let bad = || format!("line {}: expected TICKS STEER FLAGS", n + 1);
            let mut words = line.split_whitespace();
            let ticks: usize = words.next().and_then(|w| w.parse().ok()).ok_or_else(bad)?;
            let steer: i8 = words.next().and_then(|w| w.parse().ok()).ok_or_else(bad)?;
            let flags = words.next().ok_or_else(bad)?;
            if ticks > 1_000_000 || !(-100..=100).contains(&steer) {
                return Err(bad());
            }
            let has = |c| flags.contains(c);
            let input = Input {
                steer,
                tuck: has('t'),
                brake: has('b'),
                slide: has('s'),
            };
            out.extend(std::iter::repeat_n(input, ticks));
        }
        Ok(Self(out))
    }

    pub fn write(&self) -> String {
        let mut out = String::from("# ticks at 120 Hz, steer -100..100, t tuck b brake s slide\n");
        for run in self.0.chunk_by(|a, b| a == b) {
            out += &format!("{} {} {}\n", run.len(), run[0].steer, run[0].flags());
        }
        out
    }

    /// Hold nothing after the end.
    pub fn at(&self, tick: usize) -> Input {
        self.0.get(tick).copied().unwrap_or_default()
    }
}

/// Everything a view needs at one instant. Blends linearly between ticks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub seconds: f32,
    pub s: f32,
    pub d: f32,
    /// Height of the runners above the road.
    pub air: f32,
    pub position: Vec3,
    pub velocity: Vec3,
    /// Heading of the sled, not of its travel.
    pub yaw: f32,
    pub pitch: f32,
    pub bank: f32,
    /// Body, relative to the sled. Positive leans right.
    pub lean: f32,
    pub crouch: f32,
    pub steer: f32,
    /// 0 rolling to 1 fully broken loose.
    pub slip: f32,
    /// Signed angle between travel and heading.
    pub drift: f32,
    pub brake: f32,
    pub stumble: f32,
    pub bob: f32,
    /// Pole tip relative to the shoulders, right, up, forward.
    pub pole: Vec3,
    pub look: f32,
    pub tail: [Vec3; TAIL],
    pub eye: Vec3,
    pub aim: Vec3,
    pub fov: f32,
    pub roll: f32,
}

impl Pose {
    /// `u` may leave 0..1 a little to look back over the shutter.
    pub fn blend(&self, to: &Pose, u: f32) -> Pose {
        let f = |a: f32, b: f32| a + (b - a) * u;
        let v = |a: Vec3, b: Vec3| a + (b - a) * u;
        Pose {
            seconds: f(self.seconds, to.seconds),
            s: f(self.s, to.s),
            d: f(self.d, to.d),
            air: f(self.air, to.air),
            position: v(self.position, to.position),
            velocity: v(self.velocity, to.velocity),
            yaw: f(self.yaw, to.yaw),
            pitch: f(self.pitch, to.pitch),
            bank: f(self.bank, to.bank),
            lean: f(self.lean, to.lean),
            crouch: f(self.crouch, to.crouch),
            steer: f(self.steer, to.steer),
            slip: f(self.slip, to.slip),
            drift: f(self.drift, to.drift),
            brake: f(self.brake, to.brake),
            stumble: f(self.stumble, to.stumble),
            bob: f(self.bob, to.bob),
            pole: v(self.pole, to.pole),
            look: f(self.look, to.look),
            tail: std::array::from_fn(|i| v(self.tail[i], to.tail[i])),
            eye: v(self.eye, to.eye),
            aim: v(self.aim, to.aim),
            fov: f(self.fov, to.fov),
            roll: f(self.roll, to.roll),
        }
    }
}

/// A burst of sparks or water thrown at one tick.
#[derive(Clone, Copy, Debug)]
pub struct Burst {
    pub(crate) seed: u32,
    pub seconds: f32,
    pub position: Vec3,
    pub velocity: Vec3,
    pub power: f32,
    pub sparks: bool,
}

/// Where both runners touched, for the marks they leave.
#[derive(Clone, Copy, Debug)]
pub struct Trace {
    pub at: [Vec3; 2],
    pub side: Vec3,
    pub slip: f32,
    pub down: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Lit { lamp: usize, gap: f32 },
    Missed { lamp: usize, gap: f32 },
    Struck { speed: f32 },
    Landed { speed: f32 },
    Finished,
}

#[derive(Clone, Copy, Default, Debug)]
struct Spring {
    x: f32,
    v: f32,
}

impl Spring {
    fn step(&mut self, target: f32, w: f32, z: f32) -> f32 {
        self.v += (w * w * (target - self.x) - 2. * z * w * self.v) * DT;
        self.x += self.v * DT;
        self.x
    }
}

#[derive(Clone)]
pub struct Ride {
    pub course: Arc<Course>,
    pub tick: u64,
    pub now: Pose,
    pub before: Pose,
    /// Time each lamp was lit, negative while dark.
    pub lit: Vec<f32>,
    pub bursts: Vec<Burst>,
    next_burst: u32,
    pub traces: Vec<Trace>,
    pub events: Vec<(f32, Event)>,
    pub finished: Option<f32>,
    pub best: f32,
    s: f32,
    d: f32,
    /// Velocity along the road and to its right.
    v: Vec2,
    /// Heading relative to the road, and turn rate in the world.
    theta: f32,
    turn: f32,
    y: f32,
    vy: f32,
    loose: bool,
    steer: f32,
    slip: f32,
    /// Followed closely. The raw angle trembles while the sled rubs a wall.
    drift: f32,
    brake: f32,
    stumble: f32,
    lean: Spring,
    crouch: Spring,
    bob: Spring,
    pole: [Spring; 3],
    look: Spring,
    tail: [Vec3; TAIL],
    tail_v: [Vec3; TAIL],
    chase: [Spring; 3],
    view: Spring,
    roll: Spring,
    fov: Spring,
    joint: i32,
    passed: usize,
}

impl Ride {
    pub fn new(course: Arc<Course>) -> Self {
        let zero = Pose {
            seconds: 0.,
            s: 0.,
            d: 0.,
            air: 0.,
            position: Vec3::ZERO,
            velocity: Vec3::ZERO,
            yaw: 0.,
            pitch: 0.,
            bank: 0.,
            lean: 0.,
            crouch: 0.,
            steer: 0.,
            slip: 0.,
            drift: 0.,
            brake: 0.,
            stumble: 0.,
            bob: 0.,
            pole: vec3(0.9, 0.5, 0.2),
            look: 0.,
            tail: [Vec3::ZERO; TAIL],
            eye: Vec3::ZERO,
            aim: Vec3::Z,
            fov: 1.,
            roll: 0.,
        };
        let shoulders = course.point(0., 0., 1.4);
        let back = -course.at(0.).forward;
        let mut ride = Self {
            lit: vec![-1.; course.lamps.len()],
            tick: 0,
            now: zero,
            before: zero,
            bursts: Vec::new(),
            next_burst: 0,
            traces: Vec::new(),
            events: Vec::new(),
            finished: None,
            best: 0.,
            s: 0.,
            d: 0.,
            v: vec2(START, 0.),
            theta: 0.,
            turn: 0.,
            y: course.at(0.).position.y,
            vy: -course.at(0.).grade * START,
            loose: false,
            steer: 0.,
            slip: 0.,
            drift: 0.,
            brake: 0.,
            stumble: 0.,
            lean: Spring::default(),
            crouch: Spring::default(),
            bob: Spring::default(),
            pole: [0.9, 0.5, 0.2].map(|x| Spring { x, v: 0. }),
            look: Spring::default(),
            tail: std::array::from_fn(|i| shoulders + back * TAIL_GAP * i as f32),
            tail_v: [Vec3::ZERO; TAIL],
            chase: [Spring::default(); 3],
            view: Spring::default(),
            roll: Spring::default(),
            fov: Spring { x: 1.02, v: 0. },
            joint: 0,
            passed: 0,
            course,
        };
        ride.now = ride.pose(0.);
        ride.before = ride.now;
        ride
    }

    pub fn seconds(&self) -> f32 {
        self.tick as f32 * DT
    }

    pub fn speed(&self) -> f32 {
        self.v.length()
    }

    pub fn lateral(&self) -> f32 {
        self.d
    }

    pub fn distance(&self) -> f32 {
        self.s
    }

    /// Heading relative to the road, for drivers.
    pub fn heading(&self) -> f32 {
        self.theta
    }

    pub fn velocity(&self) -> Vec2 {
        self.v
    }

    pub fn sliding(&self) -> bool {
        self.loose
    }

    pub fn lamps_lit(&self) -> usize {
        self.lit.iter().filter(|t| **t >= 0.).count()
    }

    pub fn step(&mut self, input: Input) {
        self.tick += 1;
        let time = self.seconds();
        let over = self.s >= self.course.length;
        let input = if over {
            Input {
                steer: input.steer,
                brake: true,
                ..Default::default()
            }
        } else {
            input
        };
        let f = self.course.at(self.s);
        let k = f.curvature;
        let want = f32::from(input.steer) / 100. * (1. - 0.6 * self.stumble);
        self.steer += (want - self.steer) * (1. - (-DT * 11.).exp());
        let ease = |x: &mut f32, to: bool, rate: f32| {
            *x += (f32::from(u8::from(to)) - *x) * (1. - (-DT * rate).exp());
        };
        ease(&mut self.brake, input.brake, 9.);
        self.stumble = (self.stumble - DT * 0.95).max(0.);

        // Skimming a crest still grips. Only daylight under the runners doesn't.
        let grounded = self.y <= f.position.y + 0.03;
        let (sn, cs) = self.theta.sin_cos();
        let (ahead, side) = (vec2(cs, sn), vec2(-sn, cs));
        let along = self.v.dot(ahead);
        let across = self.v.dot(side);
        let speed = self.v.length().max(0.01);
        let alpha = across.atan2(along.abs().max(0.6));
        let verge = self.d.abs() > HALF - 0.28;
        let mut force = Vec2::ZERO;
        let mut lateral = 0.;
        if grounded {
            // Runners roll until asked, or pushed, past what they can hold.
            if (input.slide && speed > 5.) || alpha.abs() > 0.30 {
                self.loose = true;
            } else if alpha.abs() < 0.20 && !input.slide {
                self.loose = false;
            }
            // A slide bites across the sled, so its angle both turns and slows
            // it. It gives up little grip, or it could only ever run wide.
            let (mu, stiff) = if self.loose { (1.5, 5.0) } else { (1.62, 11.) };
            let mu = mu * if verge { 0.72 } else { 1. };
            // Neither grip nor drag may do more in a tick than stop the sled, or
            // it would shiver at a standstill.
            let most = across.abs() / DT;
            lateral = (-mu * G * (stiff * alpha / mu).tanh()).clamp(-most, most);
            // A banked road carries some of the bend by itself.
            let banked = -f.right.y * G * 1.2;
            force += side * lateral + vec2(0., banked);
            let drag = 0.18
                + speed * speed * (0.0047 - 0.0023 * self.crouch.x.clamp(0., 1.))
                + self.brake * 5.4
                + if verge {
                    3.2 * (speed / 9.).min(1.)
                } else {
                    0.
                };
            force -= self.v / speed * drag.min(self.v.length() / DT);
            force += vec2(f.grade * G * PULL, 0.);
            // Too slow to climb or to leave the verge: kick along with a boot.
            if !over {
                force += ahead * 5. * (1. - speed / 7.).max(0.) * (1. - self.brake);
            }
        }
        // The road turns under the rider.
        let rate = self.v.x / (1. - k * self.d).max(0.3);
        self.v += (force + vec2(self.v.y, -self.v.x) * (k * rate)) * DT;
        if self.v.x < 0.6 {
            self.v.x = if over { self.v.x.max(0.) } else { 0.6 };
        }
        // Parked. The slope would otherwise win a centimetre a second.
        if over && self.v.length() < 0.1 {
            self.v = Vec2::ZERO;
        }

        // Steering asks for a turn that the runners could hold.
        // Letting go of a slide lines the sled up with where it is going, so
        // a tap tightens the line and only a hold scrubs speed.
        let held = self.loose && input.slide;
        let hold = if held { 2.7 } else { 1.0 };
        let limit = (GRIP * G / speed.max(5.)).min(LOCK) * hold * (speed / 1.5).min(1.);
        let follow = k * rate * if self.loose { 0.62 } else { FOLLOW };
        let settle = alpha
            * if held {
                0.9
            } else if self.loose {
                5.5
            } else {
                1.8
            };
        // Open hands let the runners find the way of the road.
        let ease = if self.loose {
            0.
        } else {
            -self.theta * STRAIGHTEN * (1. - self.steer.abs()).max(0.)
        };
        let target = self.steer * limit + follow + settle + ease;
        let quick = if grounded { 13. } else { 0.4 };
        self.turn += (target - self.turn) * (1. - (-DT * quick).exp());
        self.theta += (self.turn - k * rate) * DT;
        // A sled this long does not come all the way round.
        let course = self.v.y.atan2(self.v.x.max(0.6));
        let most = 0.98;
        let off = self.theta - course;
        if off.abs() > most {
            self.theta = course + most * off.signum();
            self.turn *= 0.9;
        }

        self.s += rate * DT;
        self.d += self.v.y * DT;
        self.slip += ((if self.loose {
            (alpha.abs() * 2.6).min(1.)
        } else {
            0.
        }) - self.slip)
            * (1. - (-DT * 14.).exp());
        let drift = self.theta - self.v.y.atan2(self.v.x.max(0.6));
        self.drift += (drift - self.drift) * (1. - (-DT * 30.).exp());

        // Bank or parapet. It costs speed and balance and never ends the run.
        if self.d.abs() > WALL {
            let out = self.d.signum();
            let hit = self.v.y * out;
            self.d = WALL * out;
            if hit > 0. {
                // A blow bounces and knocks the sled straight. Leaning on the wall
                // only rubs, or it would chatter for as long as it is held there.
                let blow = ((hit - 0.15) / 0.45).clamp(0., 1.);
                self.v.y = -(hit * 0.32 + 0.5) * out * blow;
                self.v.x *= 1. - (hit * 0.075).min(0.42);
                self.theta += (self.theta * 0.25 - 0.05 * out - self.theta) * blow;
                self.turn *= 1. - blow;
                // The wall turns a sled that rubs along it back out.
                self.theta += (-0.06 * out - self.theta) * (1. - (-DT * 5.).exp());
                self.loose = false;
                if hit > 0.6 {
                    self.stumble = (self.stumble + 0.25 + hit * 0.16).min(1.);
                    self.events.push((time, Event::Struck { speed: hit }));
                    let side = f.right * out;
                    for i in 0..8 {
                        self.throw(time, 1.2 + i as f32 * 0.12, side * -2.6, true);
                    }
                }
            }
        }

        // The road falls away faster than the sled over the hump.
        let next = self.course.at(self.s);
        let ground = next.position.y;
        let climb = -next.grade * self.v.x;
        self.vy -= G * DT;
        self.y += self.vy * DT;
        if self.y <= ground {
            let drop = climb - self.vy;
            if drop > 1.2 {
                self.events.push((time, Event::Landed { speed: drop }));
                self.bob.v -= drop * 0.75;
                self.throw(time, drop * 0.7, Vec3::Y, true);
            }
            self.y = ground;
            self.vy = climb;
        }

        // Expansion joints in the paving, felt through the runners.
        let joint = (self.s / 4.).floor() as i32;
        if joint != self.joint {
            self.joint = joint;
            if grounded {
                self.bob.v -= 0.0075 * speed;
            }
        }
        if verge && grounded {
            self.bob.v += (self.s * 9.).sin() * 0.055 * speed * DT * 60.;
        }

        while self.passed < self.lit.len() && self.course.lamps[self.passed].s <= self.s + STRETCH {
            let i = self.passed;
            let gap = (self.course.lamps[i].d - self.d).abs();
            if gap <= REACH && self.stumble < 0.5 {
                self.lit[i] = time;
                self.events.push((time, Event::Lit { lamp: i, gap }));
            } else {
                self.events.push((time, Event::Missed { lamp: i, gap }));
            }
            self.passed += 1;
        }
        if over && self.finished.is_none() {
            self.finished = Some(time);
            self.events.push((time, Event::Finished));
        }
        self.best = self.best.max(speed);
        self.body(input, lateral, alpha, speed, grounded);
        self.before = self.now;
        self.now = self.pose(time);
        self.leave(time, grounded, speed);
    }

    /// Weight, hands, scarf and lens. None of it feeds back into the run.
    fn body(&mut self, input: Input, lateral: f32, alpha: f32, speed: f32, grounded: bool) {
        let f = self.course.at(self.s);
        // Lean before the bend arrives, then with the force of it.
        let ahead = self.course.at(self.s + speed * 0.45).curvature * speed * speed;
        let felt = lateral * 0.75 + ahead * 0.35 + self.steer * 3.5;
        let shake = self.stumble * (self.seconds() * 23.).sin() * 0.5;
        let lean = (felt / 13.).clamp(-0.95, 0.95) + shake;
        self.lean.step(lean, 8.5, 0.62);
        let crouch = if input.tuck {
            1.
        } else {
            0.16 + 0.42 * self.slip + 0.25 * self.brake + 0.3 * self.stumble
        };
        self.crouch
            .step(if grounded { crouch } else { 0.55 }, 9., 0.8);
        self.bob.step(0., 24., 0.24);

        // Reach for the next burner. Otherwise carry the pole across for balance.
        let mut hand = vec3(
            -self.lean.x.signum() * 0.95,
            0.35 + 0.3 * self.lean.x.abs(),
            0.25,
        );
        let held = self
            .passed
            .checked_sub(1)
            .filter(|i| self.course.lamps[*i].s > self.s - 1.);
        if let Some(lamp) = self.course.lamps.get(held.unwrap_or(self.passed)) {
            let time = (lamp.s - self.s) / speed.max(3.);
            let near = (1. - (time - 0.16).abs() / 0.62).clamp(0., 1.);
            if (lamp.d - self.d).abs() < REACH + 0.7 {
                let near = near * near * (3. - 2. * near);
                hand = hand.lerp(vec3(lamp.d.signum() * 1.25, 1.35, 0.95), near);
            }
        }
        for (spring, to) in self.pole.iter_mut().zip(hand.to_array()) {
            spring.step(to, 11., 0.7);
        }
        let bend =
            (self.course.at(self.s + 9. + speed * 0.7).yaw - f.yaw - self.theta).clamp(-0.9, 0.9);
        self.look.step(bend, 6., 0.9);

        // Scarf. Nodes hang from the neck and feel the air they move through.
        let root =
            self.now.position + f.up * (1.38 - 0.45 * self.crouch.x) + f.right * self.lean.x * 0.42;
        let mut anchor = root;
        let time = self.seconds();
        let wind = f.forward * -speed;
        for i in 0..TAIL {
            let n = i as f32;
            let gust = vec3(
                (time * 17. - n * 0.95).sin(),
                (time * 21. - n * 1.2 + 1.).sin(),
                0.,
            ) * (0.035 * speed * (0.3 + n / TAIL as f32));
            let flow = wind * 0.9 + f.right * gust.x + Vec3::Y * (gust.y - 2.2);
            // Velocity relative to the rider. The air drags it towards the flow.
            let v = &mut self.tail_v[i];
            *v += (flow - *v) * (1. - (-DT * 13.).exp());
            let p = self.tail[i] + f.forward * speed * DT + *v * DT;
            let q = if i == 0 {
                anchor
            } else {
                anchor + (p - anchor).normalize_or(-f.forward) * TAIL_GAP
            };
            *v = (q - self.tail[i]) / DT - f.forward * speed;
            *v = v.clamp_length_max(speed + 12.);
            self.tail[i] = q;
            anchor = q;
        }

        // Lens. It lags the sled, looks through the bend and leans with it.
        let quick = ((speed - 9.) / 17.).clamp(0., 1.);
        self.chase[0].step(self.d * 0.78 - self.lean.x * 0.25, 5.5, 0.95);
        // A slide drops it to the runners and brings it close.
        let low = (self.slip * 1.5).min(1.);
        self.chase[1].step(
            1.62 - 0.34 * quick - 0.22 * self.crouch.x + 0.25 * self.brake - 0.62 * low,
            5.,
            1.,
        );
        self.chase[2].step(3.45 + 0.35 * quick - 0.75 * low - 0.3 * self.brake, 4.5, 1.);
        self.view.step(
            0.42 * self.theta * f32::from(u8::from(self.loose)) + 0.1 * alpha,
            5.,
            1.,
        );
        self.roll
            .step(self.lean.x * 0.085 + f.right.y * -0.35, 5., 0.9);
        self.fov
            .step(0.98 + 0.30 * quick * quick + 0.05 * self.crouch.x, 3.5, 1.);
    }

    fn pose(&self, seconds: f32) -> Pose {
        let f = self.course.at(self.s);
        let ground = self.course.point(self.s, self.d, 0.);
        let air = (self.y - f.position.y).max(0.);
        let position = ground + Vec3::Y * air;
        let velocity =
            f.forward * self.v.x + f.right * self.v.y + Vec3::Y * (self.vy + f.grade * self.v.x);
        let speed = self.speed();
        // The lens rides the road behind, not a boom on the sled, so it
        // enters each bend after the rider does.
        let back = self.course.at(self.s - self.chase[2].x.max(2.4));
        let jolt = self.bob.x * 0.35 + self.stumble * 0.05 * (seconds * 41.).sin();
        let eye = back.position
            + back.right * self.chase[0].x
            + back.up * (self.chase[1].x.max(0.9) + jolt)
            + Vec3::Y * air * 0.55;
        let far = self.course.at(self.s + 7. + speed * 0.62);
        let near = position + f.up * 1.02;
        let aim = near.lerp(
            far.position + far.right * self.d * 0.35 + far.up * 0.9,
            0.46,
        ) + f.right * self.view.x * 3.;
        Pose {
            seconds,
            s: self.s,
            d: self.d,
            air,
            position,
            velocity,
            yaw: f.yaw + self.theta,
            pitch: if air > 0.02 {
                (self.vy / speed.max(1.)).atan()
            } else {
                -f.grade.atan()
            },
            bank: -f.right.y,
            lean: self.lean.x,
            crouch: self.crouch.x,
            steer: self.steer,
            slip: self.slip,
            drift: self.drift,
            brake: self.brake,
            stumble: self.stumble,
            bob: self.bob.x,
            pole: vec3(self.pole[0].x, self.pole[1].x, self.pole[2].x),
            look: self.look.x,
            tail: self.tail,
            eye,
            aim,
            fov: self.fov.x,
            roll: self.roll.x,
        }
    }

    fn emit(&mut self, burst: Burst) {
        self.bursts.push(burst);
        self.next_burst = self.next_burst.wrapping_add(1);
    }

    fn throw(&mut self, seconds: f32, power: f32, velocity: Vec3, sparks: bool) {
        self.emit(Burst {
            seed: self.next_burst,
            seconds,
            position: self.now.position,
            velocity: self.now.velocity * 0.55 + velocity,
            power,
            sparks,
        });
    }

    /// Sparks, spray and marks. Old ones are forgotten once out of sight.
    fn leave(&mut self, time: f32, grounded: bool, speed: f32) {
        let p = self.now;
        let (sn, cs) = p.yaw.sin_cos();
        let (ahead, side) = (
            vec3(cs * 0. + sn, -p.pitch.sin().abs(), cs),
            vec3(cs, 0., -sn),
        );
        let heel = |sign: f32| p.position + side * 0.27 * sign - ahead * 0.62;
        if grounded && self.tick.is_multiple_of(2) {
            let outward = side * -p.drift.signum();
            if speed > 1. && (self.slip > 0.16 || self.brake > 0.5) {
                let power = (self.slip + 0.35 * self.brake) * (speed / 18.).min(1.4);
                self.emit(Burst {
                    seed: self.next_burst,
                    seconds: time,
                    position: heel(-p.drift.signum()),
                    velocity: p.velocity * 0.72 + outward * 1.6 * self.slip,
                    power,
                    sparks: true,
                });
            }
            self.emit(Burst {
                seed: self.next_burst,
                seconds: time,
                position: heel(if self.tick.is_multiple_of(4) { 1. } else { -1. }),
                velocity: p.velocity * 0.42 + outward * 2.4 * self.slip,
                power: (speed / 24.).powi(2) * (0.35 + self.slip),
                sparks: false,
            });
            self.bursts.retain(|b| time - b.seconds < 1.1);
        }
        if self.tick.is_multiple_of(3) {
            self.traces.push(Trace {
                at: [heel(-1.), heel(1.)],
                side,
                slip: self.slip.max(self.brake * 0.7),
                down: grounded,
            });
            let extra = self.traces.len().saturating_sub(360);
            self.traces.drain(..extra);
        }
    }
}

/// A rider that looks ahead and steers for a line. It writes takes. It never
/// drives a film or the window's own run directly.
pub struct Driver {
    /// Metres to the inside of each bend.
    pub inside: f32,
    /// Go for lamps.
    pub lamps: bool,
    pub tuck: bool,
    /// Fraction of what the runners hold before sliding.
    pub nerve: f32,
}

impl Driver {
    pub fn input(&self, r: &Ride) -> Input {
        let v = r.speed();
        let s = r.distance();
        let c = &r.course;
        let ahead = s + 3. + v * 0.42;
        let bend = c.at(ahead + v * 0.25).curvature;
        let mut line = self.inside * (bend * 55.).clamp(-1., 1.);
        if self.lamps {
            if let Some(lamp) = c.lamps.iter().find(|l| l.s > s + 1.) {
                if (lamp.s - s) / v < 1.35 {
                    line = lamp.d.signum() * 1.75;
                    // Not towards the outside of a bend that is already hard.
                    if bend.abs() * v * v > 7.5 && line * bend < 0. {
                        line = -0.5 * bend.signum();
                    }
                }
            }
        }
        // Set up on the outside of a hard bend, whatever is there to light.
        let soon = c.at(s + v).curvature;
        if soon.abs() * v * v > 12. && bend.abs() < soon.abs() * 0.5 {
            line = -0.8 * soon.signum();
        }
        // Turn needed to reach the line, less what following the road gives.
        let k = c.at(s + v * 0.18).curvature;
        let error = line - r.lateral();
        let drift = r.velocity().y;
        let follow = if r.sliding() { 0.62 } else { FOLLOW };
        let want = k * v * (1.04 - follow) + (error * 6.5 - drift * 4.6) / v.max(6.);
        let limit = (GRIP * G / v.max(5.)).min(LOCK);
        // Holding the bar gives up some of the straightening. Allow for that.
        let ease = if r.sliding() {
            0.
        } else {
            r.heading() * STRAIGHTEN
        };
        let want = want + ease;
        let steer = (want / (limit + ease * want.signum()).max(0.2)).clamp(-1., 1.);
        // The tightest road within braking distance decides the speed.
        let mut brake = false;
        let mut slide = false;
        // Where it will be by the time that letting go of a slide has worked.
        let inward = (r.lateral() + drift * 0.38) * k.signum();
        // What heels and air take off, less what the slope puts back.
        let slow = 6.4 - c.at(s + 10.).grade * G * PULL;
        for i in 0..22 {
            let x = i as f32 * 4.;
            let k = c.at(s + x).curvature.abs().max(1e-4);
            let hold = (13.5 * self.nerve / k).sqrt();
            // A slide takes care of a bend that is only a little too fast.
            if v * v - 2. * slow * x > hold * hold * 0.84 {
                brake = true;
            }
        }
        let k = c.at(s + v * 0.3).curvature;
        // Slide into the bend, never out of it, and brake first if a slide
        // could not hold it either.
        let g = k.abs() * v * v;
        if g > 10.8 * self.nerve
            && g < 18.
            && error * k.signum() > -0.7
            && r.lateral().abs() < 2.4
            && inward < 1.7
        {
            slide = true;
        }
        Input {
            steer: (steer * 20.).round() as i8 * 5,
            tuck: self.tuck && !brake && !slide && k.abs() * v * v < 7.,
            brake: brake && !slide,
            slide,
        }
    }

    /// Drive until the rider has stopped past the finish.
    pub fn run(&self, course: Arc<Course>, edit: impl Fn(&Ride, Input) -> Input) -> (Take, Ride) {
        let mut ride = Ride::new(course);
        let mut take = Take::default();
        for _ in 0..HZ * 150 {
            let input = edit(&ride, self.input(&ride));
            ride.step(input);
            take.0.push(input);
            if ride.finished.is_some_and(|t| ride.seconds() > t + 4.) {
                break;
            }
        }
        (take, ride)
    }
}

impl Default for Driver {
    fn default() -> Self {
        Self {
            inside: 1.3,
            lamps: true,
            tuck: true,
            nerve: 0.93,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn course() -> Arc<Course> {
        Arc::new(Course::new())
    }

    fn hits(r: &Ride) -> usize {
        r.events
            .iter()
            .filter(|(_, e)| matches!(e, Event::Struck { .. }))
            .count()
    }

    #[test]
    fn a_take_replays_exactly_and_survives_its_text_form() {
        let (take, ride) = Driver::default().run(course(), |_, i| i);
        let read = Take::parse(&take.write()).unwrap();
        assert_eq!(read, take);
        let mut again = Ride::new(course());
        for t in 0..take.0.len() {
            again.step(read.at(t));
        }
        assert_eq!(again.now, ride.now);
        assert_eq!(again.lit, ride.lit);
    }

    #[test]
    fn the_driver_reaches_the_quay_with_most_lamps_lit() {
        let (_, r) = Driver::default().run(course(), |_, i| i);
        let t = r.finished.expect("reaches the quay");
        eprintln!(
            "{t:.1} s, {} of {} lamps, best {:.1} m/s, {} hits, events {:?}",
            r.lamps_lit(),
            r.lit.len(),
            r.best,
            hits(&r),
            r.events
                .iter()
                .filter(|(_, e)| !matches!(e, Event::Lit { .. }))
                .collect::<Vec<_>>()
        );
        assert!((45. ..100.).contains(&t));
        assert!(r.lamps_lit() * 10 > r.lit.len() * 7);
        assert!(hits(&r) <= 2);
        assert!(r.best > 20.);
    }

    #[test]
    fn a_tap_tightens_the_line_and_lets_go() {
        // Offset to the inside after a second, with the slide held for `n` ticks.
        let run = |n: u32| {
            let mut r = Ride::new(course());
            r.s = 392.;
            r.y = r.course.at(392.).position.y;
            r.v = vec2(21., 0.);
            r.d = 1.5;
            for i in 0..HZ {
                r.step(Input {
                    steer: -100,
                    slide: i < n,
                    ..Default::default()
                });
            }
            assert!(!r.loose || n >= HZ, "still sliding {n}");
            (r.d, r.speed())
        };
        let (none, tap, hold) = (run(0), run(36), run(HZ));
        eprintln!("line after a second: grip {none:?} tap {tap:?} hold {hold:?}");
        assert!(tap.0 < none.0 - 0.3, "tighter");
        assert!(hold.1 < tap.1 - 1., "holding is what slows");
    }

    #[test]
    fn grip_and_slide_differ_through_the_same_bend() {
        // Same entry, same steering. Only the slide key changes.
        let run = |slide: bool| {
            let mut r = Ride::new(course());
            r.s = 392.;
            r.y = r.course.at(392.).position.y;
            r.v = vec2(19., 0.);
            let mut most = 0.0f32;
            for _ in 0..HZ {
                r.step(Input {
                    steer: -70,
                    slide,
                    ..Default::default()
                });
                most = most.max(r.now.drift.abs());
            }
            (most, r.speed(), r.slip)
        };
        let (grip, slide) = (run(false), run(true));
        eprintln!("grip {grip:?} slide {slide:?}");
        assert!(slide.0 > grip.0 + 0.18, "the sled comes round");
        assert!(slide.1 < grip.1 - 1., "and it costs speed");
    }

    #[test]
    fn a_wrong_turn_into_the_wall_can_be_ridden_out() {
        let bad = |r: &Ride, i: Input| {
            if (150.0..176.).contains(&r.distance()) {
                Input {
                    steer: 100,
                    tuck: true,
                    ..Default::default()
                }
            } else {
                i
            }
        };
        let (_, r) = Driver::default().run(course(), bad);
        let (at, _) = r
            .events
            .iter()
            .find(|(_, e)| matches!(e, Event::Struck { .. }))
            .expect("it hits");
        assert!(r.finished.is_some());
        let next = r
            .events
            .iter()
            .find(|(t, e)| t > at && matches!(e, Event::Lit { .. }))
            .unwrap();
        eprintln!("struck at {at:.1}, next lamp lit at {:.1}", next.0);
        assert!(next.0 - at < 7.);
    }

    #[test]
    fn the_hump_lifts_a_fast_sled_only() {
        let hop = |v: f32| {
            let mut r = Ride::new(course());
            r.s = r.course.first(crate::course::Works::Viaduct) + 12.;
            r.y = r.course.at(r.s).position.y;
            r.v = vec2(v, 0.);
            let mut most = 0.0f32;
            for _ in 0..HZ * 3 {
                r.step(Input {
                    tuck: true,
                    ..Default::default()
                });
                most = most.max(r.now.air);
            }
            most
        };
        let (slow, fast) = (hop(9.), hop(24.));
        eprintln!("air at 9 m/s {slow:.3}, at 24 m/s {fast:.3}");
        assert!(slow < 0.03 && fast > 0.12 && fast < 1.6);
    }

    #[test]
    fn steering_right_goes_right() {
        let mut r = Ride::new(course());
        for _ in 0..HZ * 6 / 10 {
            r.step(Input {
                steer: 60,
                ..Default::default()
            });
        }
        assert!(r.lateral() > 0.3 && r.heading() > 0.05);
    }
}

/// The sled once shook its head on every tick after the finish.
#[cfg(test)]
mod steadiness {
    use super::*;

    /// Ticks at which heading, drift or lens turned back on themselves twice
    /// in a row, which no hand or bump does.
    fn shivers(ride: &mut Ride, ticks: u32, mut input: impl FnMut(&Ride) -> Input) -> u32 {
        let (mut count, mut last, mut turned) = (0, [0.0f32; 4], [false; 4]);
        for _ in 0..ticks {
            let i = input(ride);
            ride.step(i);
            let (a, b) = (&ride.before, &ride.now);
            let step = [
                b.yaw - a.yaw,
                b.drift - a.drift,
                (b.eye - a.eye).y,
                ((b.aim - b.eye).normalize() - (a.aim - a.eye).normalize()).x,
            ];
            for k in 0..4 {
                let turn = step[k] * last[k] < 0. && step[k].abs().min(last[k].abs()) > 0.01;
                count += u32::from(turn && turned[k]);
                turned[k] = turn;
            }
            last = step;
        }
        count
    }

    #[test]
    fn a_stopped_sled_stands_still_whatever_is_held() {
        let course = Arc::new(Course::new());
        let (take, _) = Driver::default().run(course.clone(), |_, i| i);
        let mut r = Ride::new(course.clone());
        assert_eq!(
            shivers(&mut r, take.0.len() as u32, |r| take.at(r.tick as usize)),
            0
        );
        assert!(r.finished.is_some());
        for steer in [0, 60, -100] {
            let input = Input {
                steer,
                slide: steer < 0,
                ..Default::default()
            };
            assert_eq!(shivers(&mut r, 600, |_| input), 0, "{steer}");
            assert_eq!(r.speed(), 0.);
            let end = r.course.stations().len() as f32 - crate::course::LEAD;
            assert!(r.distance() < end - 5., "{} of {end}", r.distance());
        }
        // Heels down all the way, then full lock against the wall.
        let mut r = Ride::new(course);
        assert_eq!(
            shivers(&mut r, 2400, |_| Input {
                brake: true,
                ..Default::default()
            }),
            0
        );
        assert_eq!(
            shivers(&mut r, 1200, |_| Input {
                brake: true,
                steer: 100,
                ..Default::default()
            }),
            0
        );
    }

    #[test]
    fn wild_hands_do_not_make_it_shiver() {
        let course = Arc::new(Course::new());
        for seed in 0..300u32 {
            let mut r = Ride::new(course.clone());
            let count = shivers(&mut r, 4800, |r| {
                let n = seed * 7919 + (r.tick / 40) as u32 * 13;
                let h = |k: u32| crate::land::hash(n + k);
                Input {
                    steer: ((h(0) * 2. - 1.) * 25.) as i8 * 4,
                    tuck: h(1) < 0.4,
                    brake: h(2) < 0.35,
                    slide: h(3) < 0.4,
                }
            });
            // One jolt of the lens from a blow may land like that. A shiver repeats.
            assert!(count <= 1, "{seed}: {count}");
        }
    }
}

/// People do not steer like [Driver]. They see late and use full lock or none.
#[cfg(test)]
mod hands {
    use super::*;

    struct Run {
        hits: usize,
        time: f32,
        /// Seconds on the rough edge, and slower than a walk.
        verge: f32,
        crawl: f32,
        lamps: usize,
    }

    /// `late` ticks behind, `lead` seconds of looking ahead, and `slack`
    /// metres off the crown before it bothers.
    fn ride(late: usize, lead: f32, slack: f32, tucks: bool) -> Run {
        let mut r = Ride::new(Arc::new(Course::new()));
        let mut seen = std::collections::VecDeque::from(vec![0.; late + 1]);
        let mut run = Run {
            hits: 0,
            time: 0.,
            verge: 0.,
            crawl: 0.,
            lamps: 0,
        };
        while r.finished.is_none() && r.seconds() < 300. {
            seen.push_back(r.lateral() + r.velocity().y * lead);
            let off = seen.pop_front().unwrap();
            let bend = r.course.at(r.distance() + 25.).curvature.abs();
            r.step(Input {
                steer: if off.abs() > slack {
                    -100 * off.signum() as i8
                } else {
                    0
                },
                tuck: tucks && bend < 0.004,
                ..Default::default()
            });
            run.verge += f32::from(u8::from(r.lateral().abs() > HALF - 0.28)) * DT;
            run.crawl += f32::from(u8::from(r.speed() < 2.)) * DT;
        }
        run.hits = r
            .events
            .iter()
            .filter(|(_, e)| matches!(e, Event::Struck { .. }))
            .count();
        run.time = r.seconds();
        run.lamps = r.lamps_lit();
        run
    }

    #[test]
    fn untrained_hands_get_down() {
        // A first ride by a person once stuck to the bank for eighty seconds.
        for (name, late, lead, slack, tucks, most, hits) in [
            ("quick", 18, 0.5, 0.7, false, 95., 3),
            ("slow", 34, 0.5, 0.7, false, 125., 11),
            ("slow, tucks", 34, 0.4, 0.8, true, 125., 12),
            ("dull", 44, 0.3, 1.2, true, 140., 15),
            ("no hands", 0, 0., 99., false, 200., 6),
        ] {
            let r = ride(late, lead, slack, tucks);
            eprintln!(
                "{name:12} {:3} hits {:5.1} s, {:5.1} on the edge, {:5.1} crawling, {} lamps",
                r.hits, r.time, r.verge, r.crawl, r.lamps
            );
            assert!(r.time < most && r.hits <= hits && r.crawl < 1., "{name}");
        }
    }
}
