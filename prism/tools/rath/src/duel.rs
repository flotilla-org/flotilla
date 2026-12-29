//! The rules. One call to `step` is one tick, whoever is watching.
//!
//! Positions are X,Z in metres with Y up, in Prism's left-handed frame.
//! A stick is relative to its duellist: forward is towards the rival.
use crate::herd::{Herd, DT, RIM};
use glam::{vec2, vec3, Vec2, Vec3};

pub const HZ: u32 = 120;
pub const WALK: f32 = 4.2;
/// How fast you can walk while charging, and how fast the aim follows a rival.
pub const LADEN: f32 = 2.;
pub const GAZE: f32 = 6.;
/// The numbers the hunters gave, the ticks a charge takes to reach them, and
/// how much ground bolts where the shot lands.
pub const TALLY: [(u32, u32, f32); 5] = [
    (3, 0, 0.7),
    (7, 36, 0.95),
    (9, 66, 1.25),
    (11, 100, 1.55),
    (13, 140, 1.9),
];
/// The shortest a shot can take to leave the spear, so a tap still shows.
pub const LEAST: u32 = 8;
pub const LOOSE: u32 = 16;
pub const COUNT_REST: u32 = 54;
pub const SHOT_SPEED: f32 = 10.;
/// How near a landing shot has to be for a whistle to turn it back.
pub const PATCH: f32 = 1.5;
/// A whistle turns a shot only in its first moments.
pub const SPOIL: u32 = 40;
pub const WHISTLE_REST: u32 = 170;
pub const CAST_WINDUP: u32 = 22;
pub const CAST_END: u32 = 66;
/// Long enough that a miss gives your rival a count without fear of a stick.
pub const CAST_REST: u32 = 270;
pub const CAST_SPEED: f32 = 17.;
pub const DODGE: u32 = 28;
pub const DODGE_REST: u32 = 84;
pub const WALL: usize = 42;
/// The ledge on the way down, where a whistle can still be answered.
pub const LEDGE: f32 = -7.;
/// How far from the ledge a whistle still works. The herd tires of saving you.
pub const CATCH: [f32; 4] = [2.8, 1.9, 1.1, 0.6];
/// How far you fall after whistling too early before you can try again.
pub const BREATH: f32 = 1.8;
pub const DEEP: f32 = -16.;
const GRAVITY: f32 = 11.;
const RISE: u32 = 84;
pub const WINS: u8 = 3;
pub const READY: u32 = 150;
pub const POINT: u32 = 330;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Input {
    /// Hundredths, right and forward.
    pub x: i8,
    pub z: i8,
    pub count: bool,
    pub whistle: bool,
    pub cast: bool,
    pub dodge: bool,
}
impl Input {
    fn stick(self) -> Vec2 {
        (vec2(self.x as f32, self.z as f32) / 100.).clamp_length_max(1.)
    }
    pub fn any(self) -> bool {
        self.count || self.whistle || self.cast || self.dodge
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Free,
    Count {
        t: u32,
        at: Vec2,
    },
    Whistle {
        t: u32,
        held: bool,
    },
    Cast {
        t: u32,
    },
    Dodge {
        t: u32,
        dir: Vec2,
    },
    /// The herd laughed. Rooted while the ground goes.
    Fall {
        t: u32,
        whistled: Option<f32>,
    },
    Rise {
        t: u32,
        from: Vec3,
        to: Vec2,
    },
    Down,
    /// Following through after a shot.
    Loose {
        t: u32,
    },
}
impl Act {
    pub fn doing(&self) -> &'static str {
        match self {
            Act::Free => "WALKING",
            Act::Count { .. } | Act::Loose { .. } => "CHARGING",
            Act::Whistle { .. } => "WHISTLING",
            Act::Cast { .. } => "CASTING",
            Act::Dodge { .. } => "LANDING",
            _ => "FALLING",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Duellist {
    pub at: Vec2,
    pub y: f32,
    pub fall: f32,
    pub run: Vec2,
    /// Unit vector towards the rival, turned at a limited rate.
    pub face: Vec2,
    pub act: Act,
    pub count_rest: u32,
    pub whistle_rest: u32,
    pub cast_rest: u32,
    pub dodge_rest: u32,
    pub loose: u32,
    pub guard: u32,
    pub saves: usize,
    pub wins: u8,
    /// What put this duellist in the air, for the verdict.
    pub cause: Cause,
    last: Input,
    /// Ticks for which an early press still counts: count, whistle, cast, dodge.
    queued: [u8; 4],
}
impl Duellist {
    fn new(side: f32) -> Self {
        Self {
            at: vec2(0., -3.6 * side),
            y: 0.,
            fall: 0.,
            run: Vec2::ZERO,
            face: vec2(0., side),
            act: Act::Free,
            count_rest: 0,
            whistle_rest: 0,
            cast_rest: 0,
            dodge_rest: 0,
            loose: 0,
            guard: 0,
            saves: 0,
            wins: 0,
            cause: Cause::Thin,
            last: Input::default(),
            queued: [0; 4],
        }
    }
    /// The stick turned into the world.
    pub fn world(&self, stick: Vec2) -> Vec2 {
        vec2(self.face.y, -self.face.x) * stick.x + self.face * stick.y
    }
    pub fn pos(&self) -> Vec3 {
        vec3(self.at.x, self.y, self.at.y)
    }
    /// Whether a falling duellist can whistle now. Too early costs a breath, not the round.
    pub fn breath(&self) -> bool {
        match self.act {
            Act::Fall { whistled, .. } => {
                whistled.is_none_or(|y| y > LEDGE + self.catch() && y - self.y > BREATH)
            }
            _ => false,
        }
    }
    /// Pressed something that isn't ready yet.
    pub fn refused(&self) -> bool {
        let rest = [
            self.count_rest,
            self.whistle_rest,
            self.cast_rest,
            self.dodge_rest,
        ];
        self.act == Act::Free && (0..4).any(|k| self.pressed(k) && rest[k] > 0)
    }
    /// Pressed just now: count, whistle, cast, dodge.
    pub fn pressed(&self, k: usize) -> bool {
        self.queued[k] > 0
    }
    pub fn catch(&self) -> f32 {
        CATCH[self.saves.min(CATCH.len() - 1)]
    }
    pub fn grounded(&self) -> bool {
        !matches!(self.act, Act::Fall { .. } | Act::Rise { .. } | Act::Down)
    }
    pub fn tally(&self) -> Option<usize> {
        match self.act {
            Act::Count { t, .. } => TALLY.iter().rposition(|&(_, at, _)| t >= at),
            _ => None,
        }
    }
}

/// Why the ground went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Thin,
    Counted(u32),
    Spoiled(u32),
    Walked,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Struck(&'static str),
    Fell(Cause, &'static str),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stick {
    pub owner: usize,
    pub at: Vec2,
    pub dir: Vec2,
    pub t: u32,
}

/// A charge let go. It flies to a spot, and the ground there bolts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    pub owner: usize,
    pub from: Vec2,
    pub to: Vec2,
    pub t: u32,
    pub all: u32,
    /// Index into the tally.
    pub stage: usize,
    /// Sent back by a whistle.
    pub turned: bool,
}
impl Shot {
    fn new(owner: usize, from: Vec2, to: Vec2, stage: usize, turned: bool) -> Self {
        let all = (from.distance(to) / SHOT_SPEED * HZ as f32) as u32;
        Self {
            owner,
            from,
            to,
            t: 0,
            all: all.max(24),
            stage,
            turned,
        }
    }
    pub fn radius(&self) -> f32 {
        TALLY[self.stage].2
    }
    /// A whistle now would turn it.
    pub fn ripe(&self) -> bool {
        self.all - self.t < SPOIL - 4
    }
    pub fn part(&self) -> f32 {
        self.t as f32 / self.all as f32
    }
    pub fn pos(&self) -> Vec3 {
        let k = self.part();
        let p = self.from.lerp(self.to, k);
        let high = 1.7 * (1. - k) + (k * std::f32::consts::PI).sin() * 0.9;
        vec3(p.x, high + 0.1, p.y)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cue {
    /// A charge reached a number.
    Tally(usize, u32),
    /// A charge left the spear.
    Loose(usize, u32),
    /// A shot landed and the ground went.
    Bolt(usize, u32),
    /// This duellist's shot was whistled back at them.
    Spoil(usize, u32),
    Whistle(usize),
    Cast(usize),
    Block(usize),
    Fall(usize),
    Caught(usize),
    Missed(usize),
    Round(Option<usize>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Ready(u32),
    Fight(u32),
    /// The loser, or None if both went on the same tick.
    Point {
        t: u32,
        loser: Option<usize>,
        why: Verdict,
    },
    Over {
        t: u32,
        loser: usize,
        why: Verdict,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Duel {
    pub seed: u32,
    pub tick: u32,
    pub round: u32,
    pub phase: Phase,
    pub who: [Duellist; 2],
    pub herd: Herd,
    pub sticks: Vec<Stick>,
    pub shots: Vec<Shot>,
    pub cues: Vec<Cue>,
}

impl Duel {
    pub fn new(seed: u32) -> Self {
        Self {
            seed,
            tick: 0,
            round: 0,
            phase: Phase::Ready(0),
            who: [Duellist::new(1.), Duellist::new(-1.)],
            herd: Herd::new(seed),
            sticks: vec![],
            shots: vec![],
            cues: vec![],
        }
    }
    pub fn time(&self) -> f32 {
        self.tick as f32 * DT
    }
    fn reset(&mut self, wins: [u8; 2]) {
        self.round += 1;
        self.who = [Duellist::new(1.), Duellist::new(-1.)];
        for i in 0..2 {
            self.who[i].wins = wins[i];
        }
        self.herd = Herd::new(self.seed.wrapping_add(self.round * 7919));
        self.sticks.clear();
        self.shots.clear();
        self.phase = Phase::Ready(0);
    }
    /// Ground stays empty for longer as a round drags on.
    fn memory(&self) -> u32 {
        let Phase::Fight(t) = self.phase else {
            return 360;
        };
        360 + t / 8
    }

    pub fn step(&mut self, input: [Input; 2]) {
        self.tick += 1;
        self.cues.clear();
        let fresh = |s: &Self, i: usize| input[i].any() && !s.who[i].last.any();
        let skip = fresh(self, 0) || fresh(self, 1);
        let mut fight = false;
        match &mut self.phase {
            Phase::Ready(t) => {
                *t += 1;
                if *t >= READY {
                    self.phase = Phase::Fight(0);
                }
            }
            Phase::Fight(t) => {
                *t += 1;
                fight = true;
            }
            Phase::Point { t, .. } => {
                *t += 1;
                if *t >= POINT || (*t > 100 && skip) {
                    let wins = [self.who[0].wins, self.who[1].wins];
                    self.reset(wins);
                }
            }
            Phase::Over { t, .. } => {
                *t += 1;
                if *t > 150 && skip {
                    self.reset([0, 0]);
                }
            }
        }
        // Both read the same instant, so neither side answers first.
        let was = [self.who[0].at, self.who[1].at];
        let ran = [self.who[0].run, self.who[1].run];
        for i in 0..2 {
            let keys = if fight { input[i] } else { Input::default() };
            self.act(i, keys, was[1 - i], ran[1 - i]);
        }
        // Both have acted. Land shots against whistles, then thrown sticks.
        self.land();
        if fight {
            self.reckon(input);
        } else {
            for w in &mut self.who {
                if matches!(w.act, Act::Count { .. }) {
                    w.act = Act::Free;
                }
            }
        }
        let mut lost: [Option<Verdict>; 2] = [None; 2];
        self.fly(&mut lost);
        let feet = [0, 1].map(|i| {
            matches!(self.who[i].act, Act::Whistle { held: true, .. }).then_some(self.who[i].at)
        });
        self.herd.notice([0, 1].map(|i| match self.who[i].act {
            Act::Count { at, .. } => Some((at, PATCH)),
            _ => None,
        }));
        self.herd.step(feet);
        for i in 0..2 {
            self.stand(i, fight, &mut lost);
            self.who[i].last = input[i];
        }
        if fight && lost.iter().any(|v| v.is_some()) {
            let loser = match lost {
                [Some(_), Some(_)] => None,
                [Some(_), None] => Some(0),
                _ => Some(1),
            };
            let why = lost[0].or(lost[1]).unwrap();
            self.cues.push(Cue::Round(loser));
            self.phase = Phase::Point { t: 0, loser, why };
            if let Some(l) = loser {
                self.who[1 - l].wins += 1;
                if self.who[1 - l].wins == WINS {
                    self.phase = Phase::Over {
                        t: 0,
                        loser: l,
                        why,
                    };
                }
            }
        }
    }

    fn act(&mut self, i: usize, keys: Input, rival: Vec2, lead: Vec2) {
        let me = &mut self.who[i];
        me.count_rest = me.count_rest.saturating_sub(1);
        me.whistle_rest = me.whistle_rest.saturating_sub(1);
        me.cast_rest = me.cast_rest.saturating_sub(1);
        me.dodge_rest = me.dodge_rest.saturating_sub(1);
        me.guard = me.guard.saturating_sub(1);
        let to = rival - me.at;
        if to.length() > 0.4 && !matches!(me.act, Act::Fall { .. }) {
            let turn = me.face.angle_to(to.normalize()).clamp(-6. * DT, 6. * DT);
            me.face = Vec2::from_angle(turn).rotate(me.face).normalize();
        }
        let stick = me.world(keys.stick());
        let hit = |now: bool, was: bool| now && !was;
        let now = [keys.count, keys.whistle, keys.cast, keys.dodge];
        let was = [me.last.count, me.last.whistle, me.last.cast, me.last.dodge];
        for k in 0..4 {
            me.queued[k] = if hit(now[k], was[k]) {
                14
            } else {
                me.queued[k].saturating_sub(1)
            };
        }
        let queued = me.queued.map(|q| q > 0);
        let mut want = Vec2::ZERO;
        let mut grip = 0.16;
        match me.act {
            Act::Free => {
                want = stick * WALK;
                if queued[3] && me.dodge_rest == 0 {
                    me.queued = [0; 4];
                    let dir = if stick.length() > 0.2 {
                        stick.normalize()
                    } else {
                        -me.face
                    };
                    me.act = Act::Dodge { t: 0, dir };
                    me.dodge_rest = DODGE_REST;
                } else if queued[2] && me.cast_rest == 0 {
                    me.queued = [0; 4];
                    me.act = Act::Cast { t: 0 };
                    me.cast_rest = CAST_REST;
                } else if queued[1] && me.whistle_rest == 0 {
                    me.queued = [0; 4];
                    me.act = Act::Whistle { t: 0, held: true };
                    me.whistle_rest = WHISTLE_REST;
                    self.cues.push(Cue::Whistle(i));
                    let at = me.at;
                    self.herd.call(i, at, 3.5, 40);
                } else if queued[0] && me.count_rest == 0 {
                    me.queued = [0; 4];
                    me.act = Act::Count { t: 0, at: rival };
                }
            }
            Act::Count { .. } if queued[3] && me.dodge_rest == 0 => {
                // The only way out of a count early. It is also the bluff.
                me.queued = [0; 4];
                let dir = if stick.length() > 0.2 {
                    stick.normalize()
                } else {
                    -me.face
                };
                me.act = Act::Dodge { t: 0, dir };
                me.dodge_rest = DODGE_REST;
            }
            Act::Count { t, at } => {
                // Heavy feet, and the aim keeps itself on the rival.
                want = stick * LADEN;
                let ahead = rival + lead * (rival.distance(me.at) / SHOT_SPEED * 0.45);
                let aim = at + (ahead - at).clamp_length_max(GAZE * DT);
                me.act = Act::Count {
                    t: t + 1,
                    at: aim.clamp_length_max(RIM),
                };
            }
            Act::Loose { t } => {
                want = stick * LADEN;
                me.act = if t >= LOOSE {
                    Act::Free
                } else {
                    Act::Loose { t: t + 1 }
                };
            }
            Act::Whistle { t, held } => {
                let held = held && keys.whistle && t < 200 || t < 44;
                me.act = Act::Whistle { t: t + 1, held };
                if held && t % 12 == 0 {
                    let at = me.at;
                    self.herd.call(i, at, 3.5, 40);
                }
                if !held {
                    me.whistle_rest = WHISTLE_REST;
                    me.act = Act::Free;
                }
            }
            Act::Cast { t } => {
                me.act = Act::Cast { t: t + 1 };
                if t + 1 == CAST_WINDUP {
                    // Sideways on the stick leads a walking target.
                    let side = me.world(vec2(keys.x as f32 / 100., 0.));
                    let dir = (rival + side * 1.5 - me.at).normalize_or(me.face);
                    self.sticks.push(Stick {
                        owner: i,
                        at: me.at + dir * 0.6,
                        dir,
                        t: 0,
                    });
                    self.cues.push(Cue::Cast(i));
                }
                if t >= CAST_END {
                    me.act = Act::Free;
                }
            }
            Act::Dodge { t, dir } => {
                want = dir * 11.5;
                grip = 0.5;
                me.act = Act::Dodge { t: t + 1, dir };
                if t >= DODGE {
                    me.act = Act::Free;
                }
            }
            Act::Fall { t, whistled } => {
                want = stick * 1.6;
                grip = 0.05;
                let mut tried = whistled;
                if hit(keys.whistle, me.last.whistle) && me.breath() {
                    tried = Some(me.y);
                    self.cues.push(Cue::Whistle(i));
                }
                me.act = Act::Fall {
                    t: t + 1,
                    whistled: tried,
                };
            }
            Act::Rise { .. } | Act::Down => {}
        }
        let me = &mut self.who[i];
        me.run += (want - me.run) * grip;
        me.at = (me.at + me.run * DT).clamp_length_max(RIM - 0.45);
    }

    /// Let go of charges.
    fn reckon(&mut self, input: [Input; 2]) {
        for i in 0..2 {
            let Act::Count { t, at } = self.who[i].act else {
                continue;
            };
            if let Some(&(n, _, _)) = TALLY.iter().find(|&&(_, when, _)| when == t) {
                self.cues.push(Cue::Tally(i, n));
            }
            if !input[i].count && t >= LEAST {
                let stage = self.who[i].tally().unwrap_or(0);
                let from = self.who[i].at;
                self.shots.push(Shot::new(i, from, at, stage, false));
                self.who[i].act = Act::Loose { t: 0 };
                self.who[i].count_rest = COUNT_REST;
                self.cues.push(Cue::Loose(i, TALLY[stage].0));
            }
        }
    }

    /// Move shots, and drop the ground where they come down.
    fn land(&mut self) {
        for mut s in std::mem::take(&mut self.shots) {
            s.t += 1;
            if s.t < s.all {
                self.shots.push(s);
                continue;
            }
            let (n, _, r) = TALLY[s.stage];
            let j = 1 - s.owner;
            let rival = &self.who[j];
            if matches!(rival.act, Act::Whistle { t, .. } if t <= SPOIL)
                && rival.at.distance(s.to) < PATCH + 0.3
            {
                // "That pig is an extra one." It goes back to whoever sent it.
                let (from, to) = (rival.at, self.who[s.owner].at);
                self.who[j].whistle_rest = 20;
                self.shots.push(Shot::new(j, from, to, s.stage, true));
                self.cues.push(Cue::Spoil(s.owner, n));
                continue;
            }
            self.herd.bolt(s.to, r, self.memory());
            self.cues.push(Cue::Bolt(s.owner, n));
            for w in &mut self.who {
                if w.at.distance(s.to) < r + 0.3 {
                    w.cause = if s.turned {
                        Cause::Spoiled(n)
                    } else {
                        Cause::Counted(n)
                    };
                }
            }
        }
    }

    fn fly(&mut self, lost: &mut [Option<Verdict>; 2]) {
        for mut s in std::mem::take(&mut self.sticks) {
            s.t += 1;
            s.at += s.dir * CAST_SPEED * DT;
            let j = 1 - s.owner;
            let rival = &self.who[j];
            let near = s.at.distance(rival.at);
            let wall = self.herd.wall(j, rival.at);
            if near < 1. && wall >= WALL {
                self.herd.vanish(s.at, 1.1, 40);
                self.cues.push(Cue::Block(j));
                continue;
            }
            let ducks = matches!(rival.act, Act::Dodge { .. }) || rival.guard > 0;
            if near < 0.5 && rival.grounded() && !ducks {
                lost[j] = Some(Verdict::Struck(rival.act.doing()));
                self.who[j].act = Act::Down;
                continue;
            }
            self.herd.vanish(s.at, 0.2, 2);
            if s.at.length() < RIM {
                self.sticks.push(s);
            }
        }
    }

    fn stand(&mut self, i: usize, fight: bool, lost: &mut [Option<Verdict>; 2]) {
        let support = self.herd.support(self.who[i].at);
        let hollow = self
            .herd
            .hollows
            .iter()
            .any(|h| h.at.distance(self.who[i].at) < h.radius + 0.2 && h.left > 40);
        let me = &mut self.who[i];
        match me.act {
            Act::Fall { t, whistled } => {
                me.fall += GRAVITY * DT;
                me.y -= me.fall * DT;
                if whistled == Some(me.y + me.fall * DT) {
                    // Whistled this tick. Either the ledge is beside you or it isn't.
                    if (me.y - LEDGE).abs() <= me.catch() {
                        me.saves += 1;
                        self.cues.push(Cue::Caught(i));
                        let from = me.pos();
                        let to = self.landing(self.who[i].at);
                        self.who[i].act = Act::Rise { t: 0, from, to };
                        return;
                    }
                    self.cues.push(Cue::Missed(i));
                }
                if me.y < DEEP && fight && lost[i].is_none() {
                    let how = match whistled {
                        None => "NO WHISTLE",
                        Some(y) if y > LEDGE => "WHISTLED EARLY",
                        Some(_) => "WHISTLED LATE",
                    };
                    lost[i] = Some(Verdict::Fell(me.cause, how));
                }
                if me.y < DEEP * 3. {
                    me.act = Act::Down;
                }
                let _ = t;
            }
            Act::Rise { t, from, to } => {
                let k = (t + 1) as f32 / RISE as f32;
                let ease = k * k * (3. - 2. * k);
                me.at = vec2(from.x, from.z).lerp(to, ease);
                me.y = from.y * (1. - ease) + (k * std::f32::consts::PI).sin() * 1.6 * k;
                me.fall = 0.;
                me.run = Vec2::ZERO;
                me.act = Act::Rise { t: t + 1, from, to };
                if t + 1 >= RISE {
                    me.y = 0.;
                    me.act = Act::Free;
                    me.guard = 40;
                    me.whistle_rest = me.whistle_rest.max(60);
                }
            }
            Act::Down => {}
            Act::Dodge { .. } => me.loose = 0,
            _ => {
                if support >= 3 {
                    me.loose = 0;
                    if !hollow {
                        me.cause = Cause::Thin;
                    }
                } else {
                    me.loose += 1;
                }
                if me.loose > 11 {
                    if me.cause == Cause::Thin && hollow {
                        me.cause = Cause::Walked;
                    }
                    me.act = Act::Fall {
                        t: 0,
                        whistled: None,
                    };
                    me.fall = 0.;
                    me.loose = 0;
                    self.cues.push(Cue::Fall(i));
                }
            }
        }
    }

    /// The nearest firm ground, for pigs carrying somebody back up.
    fn landing(&self, p: Vec2) -> Vec2 {
        let mut best = (f32::MAX, Vec2::ZERO);
        for i in 0..240 {
            let q =
                Vec2::from_angle(i as f32 * 2.399_963) * ((i as f32 / 240.).sqrt() * (RIM - 1.));
            let clear = self
                .herd
                .hollows
                .iter()
                .all(|h| h.at.distance(q) > h.radius + 0.8);
            let d = q.distance(p);
            if clear && d < best.0 && self.herd.support(q) >= 5 {
                best = (d, q);
            }
        }
        best.1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fight(seed: u32) -> Duel {
        let mut d = Duel::new(seed);
        for _ in 0..READY {
            d.step(Default::default());
        }
        assert_eq!(d.phase, Phase::Fight(0));
        d
    }
    const COUNT: Input = Input {
        x: 0,
        z: 0,
        count: true,
        whistle: false,
        cast: false,
        dodge: false,
    };
    const WHISTLE: Input = Input {
        count: false,
        whistle: true,
        ..COUNT
    };
    const CAST: Input = Input {
        count: false,
        cast: true,
        ..COUNT
    };
    const REST: Input = Input {
        count: false,
        ..COUNT
    };
    fn run(d: &mut Duel, n: u32, a: Input, b: Input) -> Vec<Cue> {
        (0..n)
            .flat_map(|_| {
                d.step([a, b]);
                d.cues.clone()
            })
            .collect()
    }

    #[test]
    fn standing_still_to_be_counted_loses() {
        let mut d = fight(1);
        run(&mut d, 160, COUNT, REST);
        let cues = run(&mut d, 330, REST, REST);
        assert!(cues.contains(&Cue::Bolt(0, 13)));
        assert!(cues.contains(&Cue::Round(Some(1))));
        assert!(matches!(
            d.phase,
            Phase::Point {
                why: Verdict::Fell(Cause::Counted(13), "NO WHISTLE"),
                ..
            }
        ));
    }

    #[test]
    fn a_tap_fires_and_a_dodge_calls_it_off() {
        let mut d = fight(1);
        run(&mut d, 1, COUNT, REST);
        let cues = run(&mut d, 120, REST, REST);
        assert!(cues.contains(&Cue::Loose(0, 3)));
        assert!(cues.contains(&Cue::Bolt(0, 3)));

        let mut d = fight(1);
        run(&mut d, 60, COUNT, REST);
        let off = Input {
            dodge: true,
            ..REST
        };
        run(&mut d, 1, off, REST);
        let cues = run(&mut d, 160, REST, REST);
        assert!(!cues.iter().any(|c| matches!(c, Cue::Loose(..))));
    }

    #[test]
    fn a_timely_whistle_sends_a_shot_back_and_an_early_one_does_not() {
        let mut d = fight(1);
        run(&mut d, 40, COUNT, REST);
        run(&mut d, 70, REST, REST);
        let cues = run(&mut d, 160, REST, WHISTLE);
        assert!(cues.contains(&Cue::Spoil(0, 7)), "{cues:?}");
        assert!(cues.contains(&Cue::Bolt(1, 7)));
        assert!(cues.contains(&Cue::Fall(0)));
        assert!(!cues.contains(&Cue::Fall(1)));

        let mut d = fight(1);
        run(&mut d, 40, COUNT, REST);
        let cues = run(&mut d, 160, REST, WHISTLE);
        assert!(!cues.iter().any(|c| matches!(c, Cue::Spoil(..))));
    }

    #[test]
    fn an_early_whistle_in_a_fall_is_not_the_end() {
        let mut d = fight(1);
        run(&mut d, 60, COUNT, REST);
        while !matches!(d.who[1].act, Act::Fall { .. }) {
            d.step([REST, REST]);
        }
        run(&mut d, 20, REST, WHISTLE);
        while d.who[1].y > LEDGE {
            d.step([REST, REST]);
        }
        assert!(run(&mut d, 2, REST, WHISTLE).contains(&Cue::Caught(1)));
    }

    #[test]
    fn a_stick_finds_the_rooted_and_misses_the_walker() {
        let mut d = fight(1);
        run(&mut d, 1, CAST, REST);
        let cues = run(&mut d, 120, REST, COUNT);
        assert!(cues.contains(&Cue::Round(Some(1))));

        let mut d = fight(1);
        let side = Input { x: 100, ..REST };
        run(&mut d, 1, CAST, side);
        let cues = run(&mut d, 120, REST, side);
        assert!(!cues.iter().any(|c| matches!(c, Cue::Round(_))));
    }

    #[test]
    fn a_held_whistle_builds_a_wall() {
        let mut d = fight(1);
        run(&mut d, 80, REST, WHISTLE);
        run(&mut d, 1, CAST, WHISTLE);
        let cues = run(&mut d, 80, REST, WHISTLE);
        assert!(cues.contains(&Cue::Block(1)), "{cues:?}");
    }

    #[test]
    fn the_ledge_answers_a_whistle_as_you_pass_it() {
        for (y, saved) in [(-3., false), (-7., true), (-10., false)] {
            let mut d = fight(1);
            run(&mut d, 60, COUNT, REST);
            while !matches!(d.who[1].act, Act::Fall { .. }) {
                d.step([REST, REST]);
            }
            while d.who[1].y > y {
                d.step([REST, REST]);
            }
            let cues = run(&mut d, 300, REST, WHISTLE);
            assert_eq!(cues.contains(&Cue::Caught(1)), saved, "{y}");
            assert_eq!(cues.contains(&Cue::Round(Some(1))), !saved, "{y}");
        }
    }

    #[test]
    fn neither_side_has_an_edge() {
        // Mirrored players and mirrored inputs stay mirrored in the rules.
        let mut d = fight(9);
        let a = Input {
            x: 70,
            z: 100,
            ..REST
        };
        run(&mut d, 90, a, a);
        assert!((d.who[0].at + d.who[1].at).length() < 1e-3);
    }
}
