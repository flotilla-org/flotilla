//! Fire, sparks, wisps and the light they throw. The duel's cues start each
//! effect. The shader then moves every particle from the clock, so nothing
//! here is stepped but the two bodies and a list of what is still burning.
use crate::{body::Body, duel::*, herd::*, shape::*};
use glam::{vec2, vec3, Vec2, Vec3};
use std::f32::consts::TAU;

/// Matches `burn` in the shader.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// Flat on the ground: a shock front.
    Wave,
    /// Flat: thirteen strokes round a mark, lit as a charge climbs.
    Tally,
    /// Flat: one plain ring.
    Ring,
    Smoke,
    /// A simulated fire burst, one billboard per particle.
    Burst,
    /// A simulated flame that loops.
    Flame,
    /// A line of light from `at` to `at + dir`.
    Beam,
    /// Thrown, dragged and falling.
    Spark,
    /// Rising on hot air.
    Ember,
    /// Pig-light, winding round and up the axis.
    Wisp,
    /// Ejected from the torn edge. Leave the falling player visible.
    Ejecta,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Emitter {
    pub at: [f32; 3],
    /// Seconds. A looping emitter is born at zero and never expires.
    pub born: f32,
    pub dir: [f32; 3],
    pub kind: u32,
    pub colour: [f32; 3],
    pub size: f32,
    /// How far from `at` particles start, or turn, in metres.
    pub spread: f32,
    pub speed: f32,
    pub life: f32,
    /// Zero for once, one to loop.
    pub again: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Lamp {
    pub at: [f32; 3],
    pub reach: f32,
    pub colour: [f32; 3],
    pub spare: f32,
}

#[derive(Clone, Copy)]
struct Flash {
    at: Vec3,
    born: f32,
    life: f32,
    reach: f32,
    colour: Vec3,
}

pub const EMITTERS: usize = 1024;
pub const PARTICLES: usize = 24_000;
pub const LAMPS: usize = 14;
const COUNT_BITS: u32 = 12;

pub const FIRE: Vec3 = vec3(1., 0.36, 0.07);
pub const HOT: Vec3 = vec3(1., 0.72, 0.32);
/// Pigs that answer a whistle carry the light of the hill they came from.
pub const FAIRY: Vec3 = vec3(0.10, 1., 0.30);
const SMOKE: Vec3 = vec3(0.10, 0.075, 0.08);

pub fn ink(c: u32) -> Vec3 {
    let f = |s: u32| ((c >> s & 255) as f32 / 255.).powi(2);
    vec3(f(16), f(8), f(0))
}

/// Fire baskets on the bank, where they frame both views.
pub fn baskets() -> impl Iterator<Item = Vec3> {
    (0..6).map(|i| {
        let a = (i as f32 + 0.5) * TAU / 6.;
        vec3(a.sin() * 11.4, 0.3, a.cos() * 11.4)
    })
}

#[derive(Default)]
pub struct Show {
    pub bodies: [Body; 2],
    tick: Option<u32>,
    lit: Vec<(Emitter, u32)>,
    flashes: Vec<Flash>,
    jolt: f32,
    /// Everything alight this frame, and one word per particle.
    pub emitters: Vec<Emitter>,
    pub particles: Vec<u32>,
    pub lamps: Vec<Lamp>,
}

fn emitter(kind: Kind, at: Vec3, colour: Vec3) -> Emitter {
    Emitter {
        at: at.into(),
        born: 0.,
        dir: [0., 1., 0.],
        kind: kind as u32,
        colour: colour.into(),
        size: 1.,
        spread: 0.,
        speed: 1.,
        life: 1.,
        again: 0.,
    }
}

impl Show {
    /// Follow the duel by one tick. A jump in time starts from a clean stage.
    pub fn see(&mut self, d: &Duel) {
        if self.tick == Some(d.tick) {
            return;
        }
        if self.tick.is_none_or(|t| t + 1 != d.tick) {
            *self = Self::default();
            for i in 0..2 {
                for _ in 0..60 {
                    self.bodies[i].tick(d, i);
                }
            }
        }
        self.tick = Some(d.tick);
        let now = d.time();
        for i in 0..2 {
            self.bodies[i].tick(d, i);
        }
        self.lit.retain(|(e, _)| now < e.born + e.life * 1.5);
        self.flashes.retain(|f| now < f.born + f.life);
        self.jolt *= 0.955;
        // Duel::fly appends one hollow per bolt in cue order, even on a simultaneous hit.
        let hits = d.cues.iter().filter(|c| matches!(c, Cue::Bolt(..))).count();
        let first = d.herd.hollows.len().saturating_sub(hits);
        let mut impacts = d.herd.hollows[first..].iter();
        for cue in &d.cues {
            self.cue(d, *cue, now, &mut impacts);
        }
        self.trails(d, now);
    }

    fn add(&mut self, now: f32, count: u32, e: Emitter) {
        if self.lit.len() < EMITTERS - 200 {
            self.lit.push((Emitter { born: now, ..e }, count));
        }
    }
    fn flash(&mut self, at: Vec3, born: f32, life: f32, reach: f32, colour: Vec3) {
        self.flashes.push(Flash {
            at,
            born,
            life,
            reach,
            colour,
        });
    }

    /// The ground goes. `k` is one for the largest count.
    fn blast(&mut self, at: Vec3, r: f32, k: f32, side: Vec3, now: f32) {
        self.add(
            now,
            1,
            Emitter {
                size: r * 3.4 + 1.2,
                life: 0.55,
                ..emitter(Kind::Wave, at + Vec3::Y * 0.25, FIRE.lerp(HOT, 0.3) * 1.6)
            },
        );
        self.add(
            now,
            2 + (3. * k) as u32,
            Emitter {
                size: 1.45 + 1.15 * k,
                spread: r * 0.85,
                speed: 1.4,
                life: 0.68,
                ..emitter(Kind::Burst, at - Vec3::Y * 0.95, FIRE * 0.95)
            },
        );
        self.add(
            now + 0.12,
            3 + (4. * k) as u32,
            Emitter {
                size: 1.6 + 1.2 * k,
                spread: r,
                speed: 2.4,
                life: 2.6,
                ..emitter(Kind::Smoke, at + Vec3::Y * 0.6, SMOKE)
            },
        );
        self.add(
            now,
            140 + (300. * k) as u32,
            Emitter {
                dir: [0., 0.55, 0.],
                size: 0.017,
                spread: r,
                speed: 7. + 6. * k,
                life: 1.7,
                ..emitter(Kind::Ejecta, at, FIRE.lerp(HOT, 0.35) * 7.)
            },
        );
        self.add(
            now,
            60 + (90. * k) as u32,
            Emitter {
                size: 0.022,
                spread: r,
                speed: 5. + 5. * k,
                life: 1.3,
                ..emitter(Kind::Ejecta, at, side * 8.)
            },
        );
        self.add(
            now,
            160,
            Emitter {
                size: 0.022,
                spread: r,
                speed: 2.4,
                life: 4.,
                ..emitter(Kind::Ember, at, FIRE * 9.)
            },
        );
        self.flash(
            at + Vec3::Y * 1.3,
            now,
            0.9,
            7. + 5. * k,
            FIRE.lerp(HOT, 0.4) * (5. + 6. * k),
        );
        self.jolt = self.jolt.max(0.35 + 0.65 * k);
    }

    /// Pigs answering. Green light winds up round the caller.
    fn answer(&mut self, at: Vec3, tall: f32, count: u32, now: f32) {
        self.add(
            now,
            count,
            Emitter {
                dir: [0., tall, 0.],
                size: 0.036,
                spread: 1.7,
                speed: 1.5,
                life: 1.3,
                ..emitter(Kind::Wisp, at, FAIRY * 5.)
            },
        );
        self.flash(at + Vec3::Y, now, 0.8, 5., FAIRY * 2.4);
    }

    fn cue(&mut self, d: &Duel, cue: Cue, now: f32, impacts: &mut std::slice::Iter<'_, Hollow>) {
        match cue {
            Cue::Tally(i, n) => {
                // A charge steps up at the spear, not on the ground.
                let me = &d.who[i];
                let at = me.pos() + Vec3::Y * 2.2;
                let side = ink(SIDES[i]);
                self.add(
                    now,
                    16 + n * 8,
                    Emitter {
                        size: 0.018,
                        spread: 0.2,
                        speed: 2.2 + 0.3 * n as f32,
                        life: 0.7,
                        ..emitter(Kind::Spark, at, side.lerp(HOT, 0.3) * 10.)
                    },
                );
                self.add(
                    now,
                    1,
                    Emitter {
                        size: 1.2 + 0.16 * n as f32,
                        life: 0.35,
                        ..emitter(Kind::Wave, me.pos() + Vec3::Y * 0.2, side * 1.3)
                    },
                );
                self.flash(at, now, 0.35, 4., side * (2. + 0.5 * n as f32));
            }
            Cue::Bolt(i, n) => {
                let Some(h) = impacts.next() else {
                    return;
                };
                let k = TALLY.iter().position(|t| t.0 == n).unwrap_or(1) as f32 / 4.;
                let at = vec3(h.at.x, 0., h.at.y);
                self.blast(at, h.radius, k, ink(SIDES[i]), now);
            }
            Cue::Loose(i, n) => {
                // The charge leaves the spear.
                let me = &d.who[i];
                let to = vec3(me.face.x, 0., me.face.y);
                let hand = me.pos() + to * 0.9 + Vec3::Y * 1.7;
                self.add(
                    now,
                    40 + n * 12,
                    Emitter {
                        dir: (to * 1.4 + Vec3::Y * 0.2).into(),
                        size: 0.02,
                        spread: 0.15,
                        speed: 5. + 0.3 * n as f32,
                        life: 0.7,
                        ..emitter(Kind::Spark, hand, ink(SIDES[i]).lerp(HOT, 0.4) * 12.)
                    },
                );
                self.flash(hand, now, 0.3, 5., HOT * (3. + 0.4 * n as f32));
                self.jolt = self.jolt.max(0.1 + 0.02 * n as f32);
            }
            Cue::Spoil(i, _) => {
                // Turned back in the whistler's face.
                let at = d.who[1 - i].pos();
                self.answer(at, 3.2, 90, now);
                self.add(
                    now,
                    1,
                    Emitter {
                        dir: (d.who[i].pos() - at).into(),
                        size: 0.12,
                        life: 0.4,
                        ..emitter(Kind::Beam, at + Vec3::Y * 1.2, FAIRY * 6.)
                    },
                );
                self.add(
                    now,
                    1,
                    Emitter {
                        size: 5.5,
                        life: 0.6,
                        ..emitter(Kind::Wave, at + Vec3::Y * 0.3, FAIRY * 2.)
                    },
                );
                self.add(
                    now,
                    200,
                    Emitter {
                        size: 0.02,
                        spread: 0.3,
                        speed: 7.,
                        life: 0.9,
                        ..emitter(Kind::Spark, at + Vec3::Y * 1.2, FAIRY * 9.)
                    },
                );
                self.flash(at + Vec3::Y * 1.3, now, 0.5, 8., FAIRY * 7.);
                self.jolt = self.jolt.max(0.5);
            }
            Cue::Whistle(i) => {
                let at = d.who[i].pos();
                self.add(
                    now,
                    1,
                    Emitter {
                        size: 4.4,
                        life: 0.7,
                        ..emitter(Kind::Wave, at + Vec3::Y * 0.2, FAIRY * 0.9)
                    },
                );
                self.answer(at, 1.4, 48, now);
            }
            Cue::Cast(i) => {
                let me = &d.who[i];
                let hand = me.pos() + vec3(me.face.x, 0., me.face.y) * 0.5 + Vec3::Y * 1.4;
                self.add(
                    now,
                    60,
                    Emitter {
                        dir: [me.face.x * 1.2, 0.3, me.face.y * 1.2],
                        size: 0.018,
                        spread: 0.1,
                        speed: 5.,
                        life: 0.6,
                        ..emitter(Kind::Spark, hand, ink(SIDES[i]) * 12.)
                    },
                );
                self.flash(hand, now, 0.25, 4., ink(SIDES[i]) * 4.);
            }
            Cue::Block(i) => {
                let me = d.who[i].pos();
                let foe = d.who[1 - i].pos();
                let at = me + (foe - me).normalize_or(Vec3::Z) * 0.9 + Vec3::Y * 0.9;
                self.add(
                    now,
                    260,
                    Emitter {
                        size: 0.02,
                        spread: 0.3,
                        speed: 8.,
                        life: 0.9,
                        ..emitter(Kind::Spark, at, FAIRY.lerp(HOT, 0.4) * 10.)
                    },
                );
                self.add(
                    now,
                    2,
                    Emitter {
                        size: 2.4,
                        spread: 0.3,
                        life: 0.9,
                        ..emitter(Kind::Burst, at - Vec3::Y, FAIRY * 3.)
                    },
                );
                self.flash(at, now, 0.5, 7., FAIRY * 6.);
                self.jolt = self.jolt.max(0.5);
            }
            Cue::Fall(i) => {
                let at = d.who[i].pos();
                self.add(
                    now,
                    80,
                    Emitter {
                        size: 0.02,
                        spread: 0.8,
                        speed: 4.,
                        life: 1.2,
                        ..emitter(Kind::Ejecta, at, FIRE * 6.)
                    },
                );
                self.jolt = self.jolt.max(0.3);
            }
            Cue::Caught(i) => {
                let at = d.who[i].pos();
                self.answer(at - Vec3::Y * 0.5, 8., 420, now);
                self.add(
                    now,
                    1,
                    Emitter {
                        size: 6.5,
                        life: 0.6,
                        ..emitter(Kind::Wave, at, FAIRY * 1.2)
                    },
                );
                self.flash(at, now, 1.1, 9., FAIRY * 6.);
                self.jolt = self.jolt.max(0.4);
            }
            Cue::Missed(i) => {
                self.answer(d.who[i].pos(), 1., 24, now);
            }
            Cue::Round(loser) => {
                let Some(l) = loser else { return };
                let foe = &d.who[l];
                let win = d.who[1 - l].pos();
                let side = ink(SIDES[1 - l]);
                if foe.y > -1. {
                    // Struck where they stood.
                    self.blast(foe.pos() + Vec3::Y * 0.4, 0.7, 0.35, side, now);
                } else {
                    // The pit answers from the bottom.
                    let at = vec3(foe.at.x, DEEP + 3., foe.at.y);
                    self.blast(at, 2.4, 1., HOT, now);
                    let hole = d
                        .herd
                        .hollows
                        .iter()
                        .max_by(|a, b| a.radius.total_cmp(&b.radius))
                        .map_or(foe.at, |h| h.at);
                    self.blast(vec3(hole.x, -0.4, hole.y), 1.3, 0.7, HOT, now + 0.35);
                }
                for k in 0..5 {
                    let a = Vec2::from_angle(k as f32 * TAU / 5. + 0.4) * 2.4;
                    self.add(
                        now + 0.7 + k as f32 * 0.22,
                        170,
                        Emitter {
                            size: 0.026,
                            spread: 0.15,
                            speed: 9.,
                            life: 1.9,
                            ..emitter(Kind::Spark, win + vec3(a.x, 0.2, a.y), side * 12.)
                        },
                    );
                }
                self.flash(win + Vec3::Y * 2., now + 0.6, 2.2, 8., side * 3.5);
            }
        }
    }

    /// Things that shed light as they move.
    fn trails(&mut self, d: &Duel, now: f32) {
        for s in &d.shots {
            let k = s.stage as f32 / 4.;
            let hue = if s.turned { FAIRY } else { ink(SIDES[s.owner]) };
            self.add(
                now,
                6 + (7. * k) as u32,
                Emitter {
                    size: 0.02,
                    spread: 0.09 + 0.13 * k,
                    speed: 1.5,
                    life: 0.33,
                    ..emitter(Kind::Spark, s.pos(), hue.lerp(HOT, 0.15) * 6.)
                },
            );
            if d.tick.is_multiple_of(3) {
                self.add(
                    now,
                    1,
                    Emitter {
                        size: 0.9 + 0.8 * k,
                        spread: 0.05,
                        speed: 0.1,
                        life: 0.24,
                        ..emitter(
                            Kind::Burst,
                            s.pos() - Vec3::Y * (0.5 + 0.35 * k),
                            hue.lerp(FIRE, 0.1) * 1.3,
                        )
                    },
                );
            }
        }
        for s in &d.sticks {
            let at = vec3(s.at.x, 1.15, s.at.y);
            let back = vec3(s.dir.x, 0., s.dir.y);
            self.add(
                now,
                7,
                Emitter {
                    dir: (back * 0.25).into(),
                    size: 0.02,
                    spread: 0.07,
                    speed: 1.6,
                    life: 0.55,
                    ..emitter(Kind::Spark, at - back * 0.6, HOT * 8.)
                },
            );
            if d.tick.is_multiple_of(3) {
                self.add(
                    now,
                    1,
                    Emitter {
                        size: 0.85,
                        spread: 0.05,
                        speed: 0.2,
                        life: 0.42,
                        ..emitter(
                            Kind::Burst,
                            at - Vec3::Y * 0.35,
                            ink(SIDES[s.owner]).lerp(FIRE, 0.4) * 4.,
                        )
                    },
                );
            }
        }
        for (i, me) in d.who.iter().enumerate() {
            match me.act {
                Act::Fall { .. } if me.y > DEEP * 2. && d.tick.is_multiple_of(3) => {
                    self.add(
                        now,
                        5,
                        Emitter {
                            size: 0.03,
                            spread: 0.6,
                            speed: 1.4,
                            life: 1.1,
                            ..emitter(Kind::Ember, me.pos() + Vec3::Y, ink(SIDES[i]) * 9.)
                        },
                    );
                }
                Act::Rise { .. } if d.tick.is_multiple_of(4) => {
                    self.answer(me.pos() - Vec3::Y * 0.8, 1.6, 10, now)
                }
                _ => {}
            }
        }
    }

    /// Lay out this frame's particles and lamps for an eye at `eye`.
    pub fn light(&mut self, d: &Duel, eye: Vec3, hollows: &[Hollow], hands: [Vec3; 2]) {
        let now = d.time();
        let mut all: Vec<(Emitter, u32)> = self
            .lit
            .iter()
            .copied()
            .filter(|(e, _)| e.born <= now && now < e.born + e.life * 1.5)
            .collect();
        let looping = |e: Emitter| Emitter { again: 1., ..e };
        self.lamps.clear();
        let mut lamps: Vec<(f32, Lamp)> = vec![];
        let mut lamp = |at: Vec3, reach: f32, colour: Vec3| {
            let worth = colour.element_sum() * reach / (4. + eye.distance(at));
            lamps.push((
                worth,
                Lamp {
                    at: at.into(),
                    reach,
                    colour: colour.into(),
                    spare: 0.,
                },
            ));
        };
        let flicker =
            |n: f32| 0.82 + 0.1 * (now * 11. + n * 7.).sin() + 0.08 * (now * 23.7 + n * 3.).sin();
        // Hot air rises through the herd all the time, and pours from a hole.
        all.push((
            looping(Emitter {
                size: 0.016,
                spread: RIM - 0.4,
                speed: 1.5,
                life: 4.5,
                ..emitter(Kind::Ember, vec3(0., -0.8, 0.), FIRE * 7.)
            }),
            700,
        ));
        all.push((
            looping(Emitter {
                size: 0.035,
                spread: RIM - 1.5,
                speed: 5.5,
                life: 5.,
                ..emitter(Kind::Ember, vec3(0., -27., 0.), HOT * 7.)
            }),
            500,
        ));
        for (n, h) in hollows.iter().enumerate() {
            let r = h.edge();
            if r < 0.15 {
                continue;
            }
            let at = vec3(h.at.x, -1.2, h.at.y);
            all.push((
                looping(Emitter {
                    size: 0.02,
                    spread: r * 0.85,
                    speed: 2.6,
                    life: 2.4,
                    ..emitter(Kind::Ember, at, FIRE.lerp(HOT, 0.4) * 9.)
                }),
                (90. * r) as u32,
            ));
            lamp(
                at + Vec3::Y * 0.5,
                2.5 + 3.4 * r,
                FIRE.lerp(HOT, 0.2) * (2.2 * r * flicker(n as f32)),
            );
        }
        for (n, at) in baskets().enumerate() {
            let top = at + Vec3::Y * 1.22;
            all.push((
                looping(Emitter {
                    size: 2.3,
                    spread: n as f32,
                    life: 2.,
                    ..emitter(Kind::Flame, top, FIRE * 2.)
                }),
                1,
            ));
            all.push((
                looping(Emitter {
                    size: 0.018,
                    spread: 0.2,
                    speed: 1.7,
                    life: 2.6,
                    ..emitter(Kind::Ember, top, FIRE * 8.)
                }),
                24,
            ));
            lamp(
                top + Vec3::Y * 0.3,
                6.5,
                FIRE.lerp(HOT, 0.3) * (3.4 * flicker(n as f32 + 9.)),
            );
        }
        for (i, me) in d.who.iter().enumerate() {
            let side = ink(SIDES[i]);
            if let Act::Count { t, at } = me.act {
                let load = (t as f32 / TALLY[4].1 as f32).min(1.);
                let stage = me.tally().unwrap_or(0);
                let tip = hands[i];
                // Fire gathers at the spear, and grows a step at every number.
                let big = 1.12 + 0.48 * stage as f32 + 0.32 * load;
                all.push((
                    looping(Emitter {
                        size: big,
                        spread: i as f32 * 3.,
                        life: 1.3,
                        ..emitter(
                            Kind::Flame,
                            tip - Vec3::Y * (big * 0.16),
                            side.lerp(FIRE, 0.1) * (3. + 2. * load),
                        )
                    }),
                    3,
                ));
                all.push((
                    looping(Emitter {
                        dir: [0., 0.7, 0.],
                        size: 0.03 + 0.02 * load,
                        spread: 0.28 + 0.36 * load,
                        speed: 2.5 + 2. * load,
                        life: 0.6,
                        ..emitter(Kind::Wisp, tip - Vec3::Y * 0.35, side * (2. + 3. * load))
                    }),
                    12 + (26. * load) as u32,
                ));
                lamp(
                    tip,
                    3.5 + 3. * load,
                    side.lerp(HOT, 0.3) * (1.6 + 5. * load) * flicker(i as f32),
                );
                // What it would take if it landed now.
                let c = vec3(at.x, 0.2, at.y);
                all.push((
                    looping(Emitter {
                        dir: [0., t as f32 / HZ as f32, 0.],
                        size: TALLY[stage].2,
                        speed: TALLY[stage].0 as f32,
                        ..emitter(Kind::Tally, c, side * 0.8)
                    }),
                    1,
                ));
            }
            if let Act::Whistle { t, held } = me.act {
                let k = if t <= SPOIL { 1. } else { 0.4 };
                all.push((
                    looping(Emitter {
                        dir: [0., 0.95, 0.],
                        size: 0.034,
                        spread: PATCH,
                        speed: 1.7,
                        life: 1.,
                        ..emitter(Kind::Wisp, me.pos(), FAIRY * (2. + 4. * k))
                    }),
                    if held { 64 } else { 20 },
                ));
                // White while the whistle can turn a shot, green while the herd still answers.
                let mark = if t <= SPOIL {
                    vec3(0.6, 1., 0.8) * 2.4
                } else {
                    FAIRY * 0.9
                };
                all.push((
                    looping(Emitter {
                        size: PATCH,
                        ..emitter(Kind::Ring, me.pos() + Vec3::Y * 0.24, mark)
                    }),
                    1,
                ));
                lamp(me.pos() + Vec3::Y * 0.9, 4., FAIRY * (1.2 + 1.6 * k));
            }
        }
        for s in &d.shots {
            let k = s.stage as f32 / 4.;
            let hue = if s.turned { FAIRY } else { ink(SIDES[s.owner]) };
            lamp(s.pos(), 4. + 3. * k, hue.lerp(HOT, 0.15) * (4. + 4. * k));
            // A short bright stroke ends at the live head, ahead of the lingering fire.
            if s.t > 0 {
                let tail = Shot {
                    t: s.t.saturating_sub(8),
                    ..*s
                }
                .pos();
                all.push((
                    looping(Emitter {
                        dir: (s.pos() - tail).into(),
                        size: 0.09 + 0.05 * k,
                        ..emitter(Kind::Beam, tail, hue * 5.)
                    }),
                    1,
                ));
            }
            // Where it comes down, with a ring that closes as it does.
            let c = vec3(s.to.x, 0.2, s.to.y);
            // The mark goes white when a whistle would turn it.
            let (mark, glow) = if s.ripe() {
                (Vec3::ONE, 1.6)
            } else {
                (hue, 1.1)
            };
            for (size, bright) in [
                (s.radius(), glow),
                (s.radius() * (1. + 1.1 * (1. - s.part())), 0.45),
            ] {
                all.push((
                    looping(Emitter {
                        size,
                        ..emitter(Kind::Ring, c, mark * bright)
                    }),
                    1,
                ));
            }
        }
        for s in &d.sticks {
            lamp(vec3(s.at.x, 1.2, s.at.y), 4., HOT * 4.);
        }
        for f in &self.flashes {
            let k = 1. - (now - f.born) / f.life;
            if now >= f.born && k > 0. {
                lamp(f.at, f.reach, f.colour * k * k);
            }
        }
        lamps.sort_by(|a, b| b.0.total_cmp(&a.0));
        let least = lamps.first().map_or(0., |l| l.0 * 0.02);
        let seen = lamps.iter().take_while(|l| l.0 > least);
        self.lamps.extend(seen.take(LAMPS).map(|l| l.1));

        // Dark smoke first and thin sparks last. Within a kind, far to near.
        all.sort_by(|(a, _), (b, _)| {
            let far = |e: &Emitter| eye.distance_squared(Vec3::from(e.at));
            a.kind.cmp(&b.kind).then(far(b).total_cmp(&far(a)))
        });
        self.emitters.clear();
        self.particles.clear();
        for (n, (e, count)) in all.iter().take(EMITTERS).enumerate() {
            self.emitters.push(*e);
            let room = PARTICLES - self.particles.len();
            let count = (*count).min(room as u32).min((1 << COUNT_BITS) - 1);
            self.particles
                .extend((0..count).map(|k| (n as u32) << COUNT_BITS | k));
        }
    }

    /// Where the lens is thrown by a blast, in metres.
    pub fn shake(&self, d: &Duel) -> Vec3 {
        let t = d.time();
        let a = vec2(
            (t * 71.).sin() + (t * 43.).sin(),
            (t * 59.).sin() + (t * 37.).cos(),
        );
        vec3(a.x, a.y, 0.) * self.jolt * self.jolt * 0.06
    }
}

#[test]
fn simultaneous_bolts_light_their_own_craters() {
    let mut d = Duel::new(1);
    d.herd.bolt(Vec2::ZERO, 1., 100);
    d.herd.bolt(vec2(-3., 0.), 0.7, 360);
    d.herd.bolt(vec2(3., 0.), 1.9, 360);
    d.cues.extend([Cue::Bolt(0, 3), Cue::Bolt(1, 13)]);
    let mut show = Show::default();
    show.see(&d);
    let flashes: Vec<_> = show.flashes.iter().map(|f| f.at.x).collect();
    assert_eq!(flashes, [-3., 3.]);
}
