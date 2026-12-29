//! A local opponent. It presses the same buttons as you and sees you late.
use crate::{
    duel::*,
    herd::{rand, RIM},
};
use glam::{vec2, Vec2};
use std::collections::VecDeque;

/// Habits, as odds from zero to one.
#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub name: &'static str,
    /// Ticks before it notices anything you do.
    pub react: usize,
    /// Answers a count with a whistle, with a stick, or by walking out.
    pub spoil: f32,
    pub punish: f32,
    /// How it opens: count for real, count as a bluff, throw, whistle.
    pub count: f32,
    pub feint: f32,
    pub cast: f32,
    pub whistle: f32,
    /// Metres it misjudges the ledge by.
    pub slip: f32,
    /// Mean ticks between openings.
    pub pace: f32,
    /// Odds of getting out of the way of a stick it could dodge.
    pub dodge: f32,
    /// Share of full walking speed.
    pub stroll: f32,
    /// How many numbers past three it will hold a count for, at most.
    pub nerve: usize,
}
const BASE: Style = Style {
    name: "even",
    react: 26,
    spoil: 0.4,
    punish: 0.45,
    count: 0.45,
    feint: 0.2,
    cast: 0.3,
    whistle: 0.05,
    slip: 3.8,
    pace: 90.,
    dodge: 0.85,
    stroll: 1.,
    nerve: 4,
};
/// Somebody's first match: slow, seldom aims, and forgets the whistle. Not an opponent.
pub const BEGINNER: Style = Style {
    name: "beginner",
    react: 60,
    spoil: 0.03,
    punish: 0.1,
    count: 0.5,
    feint: 0.,
    cast: 0.4,
    whistle: 0.1,
    slip: 7.,
    pace: 70.,
    dodge: 0.15,
    stroll: 0.7,
    nerve: 1,
};
pub const LEVELS: [Style; 3] = [
    Style {
        name: "gentle",
        react: 54,
        spoil: 0.05,
        punish: 0.08,
        feint: 0.1,
        cast: 0.2,
        slip: 7.5,
        pace: 260.,
        dodge: 0.3,
        stroll: 0.5,
        nerve: 2,
        ..BASE
    },
    BASE,
    Style {
        name: "sharp",
        react: 20,
        spoil: 0.5,
        punish: 0.6,
        slip: 2.2,
        pace: 60.,
        dodge: 1.,
        ..BASE
    },
];
/// One-trick players at the same reaction speed, to look for a trick that
/// always wins.
pub const HABITS: [Style; 7] = [
    BASE,
    Style {
        name: "counter",
        count: 1.,
        feint: 0.,
        cast: 0.,
        whistle: 0.,
        spoil: 0.,
        punish: 0.,
        ..BASE
    },
    Style {
        name: "thrower",
        count: 0.,
        feint: 0.,
        cast: 1.,
        whistle: 0.,
        spoil: 0.,
        punish: 1.,
        ..BASE
    },
    Style {
        name: "whistler",
        count: 0.,
        feint: 0.,
        cast: 0.3,
        whistle: 0.7,
        spoil: 1.,
        punish: 0.,
        ..BASE
    },
    Style {
        name: "bluffer",
        count: 0.1,
        feint: 0.7,
        cast: 0.2,
        whistle: 0.,
        ..BASE
    },
    Style {
        name: "patient",
        count: 0.1,
        feint: 0.,
        cast: 0.,
        whistle: 0.,
        spoil: 0.5,
        punish: 0.5,
        pace: 260.,
        ..BASE
    },
    Style {
        name: "walker",
        count: 0.,
        feint: 0.,
        cast: 0.,
        whistle: 0.,
        spoil: 0.,
        punish: 0.,
        ..BASE
    },
];

#[derive(Clone)]
struct Seen {
    who: Duellist,
    sticks: Vec<Stick>,
    shots: Vec<Shot>,
}
pub struct Rival {
    pub style: Style,
    me: usize,
    dice: u32,
    seen: VecDeque<Seen>,
    round: u32,
    wait: u32,
    drift: f32,
    turn: u32,
    /// Tick to let a count go at, chosen as it opens.
    until: u32,
    hold: bool,
    bluff: bool,
    /// Whether it means to throw at the charge it can see.
    punish: Option<bool>,
    /// Whether it means to whistle back the shot it can see.
    spoil: Option<bool>,
    slip: Option<f32>,
    /// Whether it means to dodge the stick now coming.
    nimble: Option<bool>,
}

impl Rival {
    pub fn new(me: usize, seed: u32, style: Style) -> Self {
        Self {
            style,
            me,
            dice: seed ^ 0x5bd1,
            seen: VecDeque::new(),
            round: 0,
            wait: 60,
            drift: 1.,
            turn: 0,
            until: 0,
            hold: false,
            bluff: false,
            punish: None,
            spoil: None,
            slip: None,
            nimble: None,
        }
    }
    fn roll(&mut self) -> f32 {
        self.dice = self.dice.wrapping_add(0x9e37_79b9);
        rand(self.dice)
    }

    pub fn play(&mut self, d: &Duel) -> Input {
        if d.round != self.round {
            self.round = d.round;
            self.seen.clear();
            self.wait = 40;
        }
        self.seen.push_back(Seen {
            who: d.who[1 - self.me].clone(),
            sticks: d.sticks.clone(),
            shots: d.shots.clone(),
        });
        if self.seen.len() > self.style.react {
            self.seen.pop_front();
        }
        if !matches!(d.phase, Phase::Fight(_)) {
            return Input::default();
        }
        let old = self.seen[0].clone();
        let me = d.who[self.me].clone();
        let foe = &old.who;
        // Extrapolate what it last saw, as a person would.
        let ahead = self.seen.len() as f32 / HZ as f32;
        let guess = (foe.at + foe.run * ahead * 0.8).clamp_length_max(RIM - 0.45);
        let mut out = Input::default();
        let mut go = Vec2::ZERO;

        if !matches!(foe.act, Act::Count { .. }) {
            self.punish = None;
        } else if self.punish.is_none() {
            self.punish = Some(self.roll() < self.style.punish);
        }
        // A shot coming down on it, and the ticks left.
        let lag = self.seen.len() as f32;
        let incoming = old
            .shots
            .iter()
            .find(|s| s.owner != self.me && s.to.distance(me.at) < s.radius() + 0.7)
            .map(|s| (s.to, s.all as f32 - s.t as f32 - lag));
        if incoming.is_none() {
            self.spoil = None;
        } else if self.spoil.is_none() {
            self.spoil = Some(self.roll() < self.style.spoil);
        }
        let flee = incoming.map(|i| i.0);
        let thrown = old
            .sticks
            .iter()
            .find(|s| s.owner != self.me)
            .map(|s| (s.dir, s.at + s.dir * CAST_SPEED * ahead));

        // Ticks until a throw arrives, read from the windup or the stick itself.
        let late = self.seen.len() as f32;
        let gap = me.at.distance(foe.at) / CAST_SPEED * HZ as f32;
        let lands = match (thrown, foe.act) {
            (Some((dir, at)), _) => {
                let to = me.at - at;
                let miss = (to - dir * to.dot(dir)).length();
                (to.dot(dir) > -0.3 && miss < 0.8).then(|| to.dot(dir) / CAST_SPEED * HZ as f32)
            }
            (None, Act::Cast { t }) if t < CAST_WINDUP + 4 => {
                Some(CAST_WINDUP as f32 - t as f32 + gap - late)
            }
            _ => None,
        };
        if lands.is_none() {
            self.nimble = None;
        } else if self.nimble.is_none() {
            self.nimble = Some(self.roll() < self.style.dodge);
        }
        let nimble = self.nimble == Some(true);
        match me.act {
            Act::Fall { whistled, .. } => {
                let slip = match self.slip {
                    Some(s) => s,
                    None => {
                        let s = (self.roll() + self.roll() - 1.) * self.style.slip;
                        self.slip = Some(s);
                        s
                    }
                };
                out.whistle = whistled.is_none() && me.y < LEDGE + 0.2 + slip;
                return out;
            }
            Act::Count { t, .. } => {
                go = self.walk(d, &me, guess, flee) * self.style.stroll;
                let danger = nimble && lands.is_some_and(|n| n < 17.);
                out.count = t < self.until;
                if (danger || self.bluff && t >= self.until) && me.dodge_rest == 0 {
                    let side = (foe.at - me.at).perp().normalize_or(Vec2::X);
                    go = side * self.drift;
                    out.dodge = true;
                }
            }
            Act::Whistle { .. } => out.whistle = self.hold,
            Act::Cast { .. } => go = foe.run,
            Act::Free => {
                self.slip = None;
                go = self.walk(d, &me, guess, flee) * self.style.stroll;
                self.wait = self.wait.saturating_sub(1);
                let rooted = matches!(
                    foe.act,
                    Act::Count { .. } | Act::Whistle { .. } | Act::Cast { .. }
                );
                if let Some(n) = lands {
                    if nimble && n < 17. && me.dodge_rest == 0 {
                        let side = (foe.at - me.at).perp().normalize_or(Vec2::X);
                        go = side * if self.drift > 0. { 1. } else { -1. };
                        out.dodge = true;
                    }
                } else if let (Some((_, left)), Some(true), 0) =
                    (incoming, self.spoil, me.whistle_rest)
                {
                    self.hold = false;
                    out.whistle = left < 20.;
                    go = Vec2::ZERO;
                } else if self.punish == Some(true) && me.cast_rest == 0 {
                    out.cast = true;
                } else if self.wait == 0 {
                    let r = self.roll();
                    let mut s = self.style;
                    if s.count > 0. && foe.cast_rest > 170 {
                        // Their stick is still out. Count in peace.
                        s.count += s.cast;
                        s.cast = 0.;
                    }
                    self.wait = (s.pace * (0.5 + self.roll())) as u32;
                    if r < s.count {
                        let most = s.nerve as f32 - 0.01;
                        self.until = TALLY[1 + (self.roll() * most) as usize].1;
                        self.bluff = false;
                        out.count = me.count_rest == 0;
                    } else if r < s.count + s.feint {
                        self.until = 20 + (self.roll() * 34.) as u32;
                        self.bluff = true;
                        out.count = me.count_rest == 0;
                        self.wait = 8;
                    } else if r < s.count + s.feint + s.cast {
                        // Wait for a root rather than throw at a walker.
                        out.cast = me.cast_rest == 0 && (rooted || self.roll() < 0.35);
                        self.wait = if out.cast { self.wait } else { 12 };
                    } else if r < s.count + s.feint + s.cast + s.whistle {
                        out.whistle = me.whistle_rest == 0;
                        self.hold = true;
                    }
                }
            }
            _ => {}
        }
        let go = go.clamp_length_max(1.);
        let right = vec2(me.face.y, -me.face.x);
        out.x = (go.dot(right) * 100.).round() as i8;
        out.z = (go.dot(me.face) * 100.).round() as i8;
        out
    }

    /// Circle at a middling distance and keep to ground that will hold.
    fn walk(&mut self, d: &Duel, me: &Duellist, foe: Vec2, flee: Option<Vec2>) -> Vec2 {
        self.turn = self.turn.saturating_sub(1);
        if self.turn == 0 {
            self.turn = 50 + (self.roll() * 130.) as u32;
            self.drift = if self.roll() < 0.5 { -1. } else { 1. };
        }
        let to = foe - me.at;
        let gap = to.length().max(0.1);
        let side = to.perp() / gap * self.drift;
        let mut want = side + to / gap * ((gap - 5.6) * 0.5).clamp(-1., 1.);
        if let Some(at) = flee {
            want = (me.at - at).normalize_or(side) * 2.;
        }
        let mut best = (f32::MIN, Vec2::ZERO);
        for i in 0..17 {
            let dir = if i == 16 {
                Vec2::ZERO
            } else {
                Vec2::from_angle(i as f32 * std::f32::consts::TAU / 16.)
            };
            let mut score = dir.dot(want);
            for reach in [0.45, 0.9, 1.5] {
                let p = me.at + dir * reach;
                if d.herd.support(p) < 4 {
                    score -= 3.;
                }
                score -= (p.length() - (RIM - 1.2)).max(0.) * 2.;
                for h in &d.herd.hollows {
                    let into = h.edge() + 0.9 - p.distance(h.at);
                    score -= into.max(0.) * 2.;
                }
            }
            if score > best.0 {
                best = (score, dir);
            }
        }
        best.1
    }
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Tally {
    pub wins: [u32; 2],
    pub rounds: u32,
    pub draws: u32,
    pub ticks: u64,
    pub struck: u32,
    pub fell: u32,
    pub spoiled: u32,
    pub thin: u32,
    pub walked: u32,
    pub caught: u32,
    pub falls: u32,
    pub longest: u32,
}
impl Tally {
    fn add(&mut self, o: Self) {
        for i in 0..2 {
            self.wins[i] += o.wins[i];
        }
        self.rounds += o.rounds;
        self.draws += o.draws;
        self.ticks += o.ticks;
        self.struck += o.struck;
        self.fell += o.fell;
        self.spoiled += o.spoiled;
        self.thin += o.thin;
        self.walked += o.walked;
        self.caught += o.caught;
        self.falls += o.falls;
        self.longest = self.longest.max(o.longest);
    }
}
/// Play rounds without drawing anything.
pub fn bout(seed: u32, a: Style, b: Style, rounds: u32) -> Tally {
    let mut d = Duel::new(seed);
    let mut who = [Rival::new(0, seed, a), Rival::new(1, seed + 99, b)];
    let mut n = Tally::default();
    let mut fight = 0;
    while n.rounds < rounds {
        let keys = [who[0].play(&d), who[1].play(&d)];
        d.step(keys);
        fight += 1;
        for c in &d.cues {
            match c {
                Cue::Fall(_) => n.falls += 1,
                Cue::Caught(_) => n.caught += 1,
                _ => {}
            }
        }
        let done = match d.phase {
            Phase::Point { loser, why, .. } => Some((loser, Some(why))),
            Phase::Over { loser, why, .. } => Some((Some(loser), Some(why))),
            Phase::Fight(t) if t > HZ * 45 => Some((None, None)),
            _ => None,
        };
        if let Some((loser, why)) = done {
            n.rounds += 1;
            n.ticks += fight as u64;
            n.longest = n.longest.max(fight);
            match loser {
                Some(l) => n.wins[1 - l] += 1,
                None => n.draws += 1,
            }
            match why {
                Some(Verdict::Struck(_)) => n.struck += 1,
                Some(Verdict::Fell(c, _)) => {
                    n.fell += 1;
                    match c {
                        Cause::Spoiled(_) => n.spoiled += 1,
                        Cause::Thin => n.thin += 1,
                        Cause::Walked => n.walked += 1,
                        Cause::Counted(_) => {}
                    }
                }
                None => {}
            }
            d = Duel::new(seed.wrapping_add(n.rounds * 101));
            for (i, w) in who.iter_mut().enumerate() {
                *w = Rival::new(i, seed + n.rounds * 13 + i as u32 * 7, w.style);
            }
            fight = 0;
        }
    }
    n
}

/// Play the near side of a tape again, against a fresh opponent each time.
pub fn rematch(tape: &crate::tape::Tape, style: Style, times: u32) {
    let (mut wins, mut why) = ([0; 2], [0; 3]);
    let mut points = vec![];
    for n in 0..times {
        let seed = 500 + n * 31;
        let (mut d, mut r) = (Duel::new(seed), Rival::new(1, seed, style));
        let mut won = 0;
        for k in &tape.keys {
            let far = r.play(&d);
            d.step([k[0], far]);
            for c in &d.cues {
                match c {
                    Cue::Round(Some(l)) => {
                        wins[1 - l] += 1;
                        won += usize::from(*l == 1);
                    }
                    Cue::Loose(0, _) => why[0] += 1,
                    Cue::Cast(0) => why[1] += 1,
                    Cue::Caught(0) => why[2] += 1,
                    _ => {}
                }
            }
        }
        points.push(won);
    }
    println!(
        "against {}: rounds {} won, {} lost; without a point {} of {times}; shots fired {}, throws {}, saves {}",
        style.name, wins[0], wins[1],
        points.iter().filter(|p| **p == 0).count(), why[0], why[1], why[2]
    );
}

/// Every habit against every other, half the rounds from each side.
pub fn tournament(styles: &[Style], rounds: u32) {
    let n = styles.len();
    let mut jobs = vec![];
    for i in 0..n {
        for j in i + 1..n {
            jobs.extend((0..rounds).map(|k| (i, j, k)));
        }
    }
    jobs.extend((0..rounds * 2).map(|k| (0, 0, k)));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = std::sync::Mutex::new((vec![[0u32; 2]; n * n], Tally::default()));
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| loop {
                let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(&(i, j, k)) = jobs.get(at) else {
                    break;
                };
                let flip = k % 2 == 1;
                let (a, b) = if flip { (j, i) } else { (i, j) };
                let t = bout(1000 + at as u32 * 977, styles[a], styles[b], 1);
                let mut done = done.lock().unwrap();
                if i == j {
                    done.1.add(t);
                    continue;
                }
                let won = [t.wins[usize::from(flip)], t.wins[usize::from(!flip)]];
                for (cell, w) in [(i * n + j, won), (j * n + i, [won[1], won[0]])] {
                    done.0[cell][0] += w[0];
                    done.0[cell][1] += w[1];
                }
            });
        }
    });
    let (cells, e) = done.into_inner().unwrap();
    println!("Row's share of decided rounds against each column, and how many were decided.");
    print!("{:>9}", "");
    for s in styles {
        print!("{:>9}", s.name);
    }
    println!("{:>9}", "mean");
    for i in 0..n {
        print!("{:>9}", styles[i].name);
        let mut sum = 0.;
        for j in 0..n {
            let [won, lost] = cells[i * n + j];
            if i == j || won + lost == 0 {
                print!("{:>9}", "-");
                sum += 0.5;
                continue;
            }
            let share = won as f32 / (won + lost) as f32;
            sum += share;
            print!("{:>9}", format!("{share:.2}/{}", won + lost));
        }
        println!("{:>9.2}", sum / n as f32);
    }
    println!(
        "{0} v {0}: {1} rounds, mean {2:.1} s, longest {3:.1} s, undecided or drawn {4}, near side won {5}",
        styles[0].name,
        e.rounds,
        e.ticks as f32 / e.rounds as f32 / HZ as f32,
        e.longest as f32 / HZ as f32,
        e.draws,
        e.wins[0]
    );
    println!(
        "  lost to a stick {}, to a fall {} (spoiled {}, thin ground {}, walked in {}), caught {} of {} falls",
        e.struck, e.fell, e.spoiled, e.thin, e.walked, e.caught, e.falls
    );
}
