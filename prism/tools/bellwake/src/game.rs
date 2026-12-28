//! Positions on the chart are X,Z. Zero bearing points north (-Z).
use glam::{vec2, vec3, Vec2, Vec3};
use std::collections::VecDeque;

pub const HZ: u32 = 120;
pub const DT: f32 = 1. / HZ as f32;
pub const RIM: f32 = 98.;
pub const HOME: usize = 3;
pub const PORTS: [Vec2; 4] = [
    vec2(-51., -6.),
    vec2(0., -65.),
    vec2(53., -9.),
    vec2(0., 66.),
];
pub const NAMES: [&str; 4] = ["RUE", "PIP", "MOSS", "HOME"];
pub const COLORS: [u32; 4] = [0xff6956, 0xffbd39, 0x49efba, 0xffebaf];
// High notes need a jump. Each arm points back to a different landing.
pub const NOTES: [(f32, f32, f32); 16] = [
    (0., 36., 1.),
    (0., 22., 1.),
    (0., 8., 3.),
    (0., -7., 1.),
    (1., -22., 1.),
    (0., -36., 3.),
    (-18., -35., 1.),
    (-34., -27., 3.),
    (-26., -5., 1.),
    (-17., 9., 1.),
    (-18., 26., 3.),
    (19., 31., 1.),
    (30., 15., 3.),
    (24., -5., 1.),
    (34., -28., 3.),
    (19., -37., 1.),
];

pub fn dir(a: f32) -> Vec2 {
    vec2(a.sin(), -a.cos())
}
pub fn point(p: Vec2, h: f32) -> Vec3 {
    vec3(p.x, h, p.y)
}
pub fn pier(i: usize) -> Vec2 {
    PORTS[i] - PORTS[i].normalize() * 13.5
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Input {
    pub rudder: i8,
    pub power: i8,
    pub jump: bool,
    pub ring: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cue {
    Bell,
    Hello(usize),
    Note(u32),
    Leap,
    Splash,
    Dawn,
    All,
    Answer,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Game {
    pub tick: u32,
    pub pos: Vec2,
    pub velocity: Vec2,
    pub yaw: f32,
    pub pan: f32,
    pub turn: f32,
    pub height: f32,
    pub lift: f32,
    pub stroke: f32,
    pub boost: f32,
    pub landed: f32,
    pub night: f32,
    pub invited: Vec<usize>,
    pub notes: u16,
    pub song: Option<u32>,
    pub answer: Option<(u32, Vec3)>,
    pub echo: Option<(u32, Vec2, f32)>,
    pub chat: Option<(u32, usize, bool)>,
    pub sparkle: Option<(u32, Vec3)>,
    pub history: VecDeque<(Vec2, f32, f32)>,
    pub moved: bool,
    pub cues: Vec<Cue>,
    last: Input,
    buffer: u32,
    approach: Option<(u32, usize)>,
}
impl Default for Game {
    fn default() -> Self {
        Self {
            tick: 0,
            pos: vec2(0., 47.),
            velocity: Vec2::ZERO,
            yaw: 0.,
            pan: 0.,
            turn: 0.,
            height: 0.,
            lift: 0.,
            stroke: 0.,
            boost: 0.,
            landed: 1.,
            night: 0.,
            invited: vec![],
            notes: 0,
            song: None,
            answer: None,
            echo: None,
            chat: None,
            sparkle: None,
            history: VecDeque::new(),
            moved: false,
            cues: vec![],
            last: Input::default(),
            buffer: 0,
            approach: None,
        }
    }
}
impl Game {
    pub fn time(&self) -> f32 {
        self.tick as f32 * DT
    }
    pub fn age(&self, t: u32) -> f32 {
        (self.tick - t) as f32 * DT
    }
    pub fn finale(&self) -> f32 {
        self.song.map_or(-1., |t| self.age(t))
    }
    pub fn can_sing(&self) -> bool {
        self.finale() > 3.
            && self.height > 5.
            && self.whale().0.distance(point(self.pos, self.height)) < 32.
    }
    pub fn whale(&self) -> (Vec3, f32) {
        let age = self.finale();
        let a = (age - 4.4) * 0.32;
        let climb = (age * 0.35 - 0.42).clamp(0., 1.);
        let y = -12. + climb * climb * (3. - 2. * climb) * (27. + (a * 2.4).sin() * 4.);
        (vec3(23. * a.sin(), y, 18. * a.cos() - 18.), a)
    }
    pub fn near(&self) -> Option<usize> {
        self.approach
            .filter(|&(tick, _)| self.age(tick) < 0.75)
            .map(|(_, i)| i)
    }
    fn landing(&self) -> Option<usize> {
        let reach = 10. + (self.velocity.length() * 0.42).min(8.);
        (0..4).find(|&i| self.pos.distance(pier(i)) < reach && self.height < 7.)
    }
    pub fn step(&mut self, keys: Input) {
        self.tick += 1;
        self.cues.clear();
        self.moved |= keys != Input::default();
        let gas = keys.power as f32 / 100.;
        let steer = keys.rudder as f32 / 100.;
        self.turn += (steer - self.turn) * 0.118;
        let speed = self.velocity.length();
        self.yaw += self.turn * DT * (2.85 - 0.97 * (speed / 16.).min(1.));
        self.pan += (self.yaw - self.pan) * 0.063;
        let f = dir(self.yaw);
        let forward = self.velocity.dot(f);
        // A little leeway, especially when skipping over the surface.
        let drift = self.velocity - f * forward;
        self.boost = (self.boost - DT).max(0.);
        self.velocity -= drift * DT * if self.height > 0. { 4.8 } else { 8. };
        let top = if gas < 0. {
            7.
        } else {
            15.5 + 8. * self.boost.min(1.)
        };
        let drag = if gas == 0. {
            0.94
        } else if gas * forward < 0. {
            4.8
        } else {
            1.95
        };
        self.velocity += f * ((gas * top - forward) * drag * DT);
        self.stroke += DT * (2. + speed * 0.55);
        if keys.jump && !self.last.jump {
            self.buffer = 17;
        }
        if self.buffer > 0 && self.height == 0. {
            self.lift = 10.5;
            self.velocity += f * 3.3;
            self.buffer = 0;
            self.cues.push(Cue::Leap);
        }
        self.buffer = self.buffer.saturating_sub(1);
        self.landed += DT;
        if self.height > 0. || self.lift > 0. {
            let gravity = if keys.jump { 16.5 } else { 33. };
            self.lift -= gravity * DT;
            if self.song.is_some() && keys.jump {
                // The choir gives paper wings. Hold to climb, let go to dive.
                self.lift += (((17. - self.height) * 1.55).clamp(-10., 11.) - self.lift) * 0.06;
            }
            self.height += self.lift * DT;
            if self.height <= 0. {
                self.height = 0.;
                self.lift = 0.;
                self.landed = 0.;
                self.cues.push(Cue::Splash);
            }
        }
        self.pos += self.velocity * DT;
        // Rounded stops leave a boat length between the bow and a friend.
        for i in 0..4 {
            let delta = self.pos - pier(i);
            if delta.length() < 4.7 {
                let n = delta.normalize_or_zero();
                self.pos = pier(i) + n * 4.7;
                self.velocity -= n * self.velocity.dot(n).min(0.) * 1.16;
            }
        }
        for center in PORTS {
            let delta = self.pos - center;
            if delta.length() < 11.8 {
                let n = delta.normalize_or_zero();
                self.pos = center + n * 11.8;
                self.velocity -= n * self.velocity.dot(n).min(0.) * 1.12;
            }
        }
        if self.pos.length() > RIM {
            let n = self.pos.normalize();
            self.pos = n * RIM;
            self.velocity -= n * self.velocity.dot(n).max(0.) * 1.4;
        }
        if self.tick.is_multiple_of(3) {
            self.history.push_front((self.pos, self.height, self.yaw));
            self.history.truncate(100);
        }
        for (i, &(x, z, y)) in NOTES.iter().enumerate() {
            if self.notes & (1 << i) == 0
                && self.pos.distance(vec2(x, z)) < 2.45
                && (self.height + 0.9 - y).abs() < 1.72
            {
                self.notes |= 1 << i;
                self.boost = 1.38;
                self.sparkle = Some((self.tick, vec3(x, y, z)));
                self.cues.push(Cue::Note(self.notes.count_ones()));
                if self.notes == u16::MAX {
                    self.cues.push(Cue::All);
                }
            }
        }
        if let Some(i) = self.landing() {
            self.approach = Some((self.tick, i));
        }
        if keys.ring && !self.last.ring {
            self.echo = Some((self.tick, self.pos, self.pan));
            self.cues.push(Cue::Bell);
            if self.can_sing() {
                self.answer = Some((self.tick, self.whale().0));
                self.cues.push(Cue::Answer);
            } else if let Some(i) = self.near() {
                let repeat = self.invited.contains(&i);
                self.chat = Some((self.tick, i, repeat));
                if i == HOME {
                    if self.invited.len() == 3 && self.song.is_none() {
                        self.song = Some(self.tick);
                        self.cues.push(Cue::Dawn);
                    }
                } else {
                    if !repeat {
                        self.invited.push(i);
                    }
                    self.cues.push(Cue::Hello(i));
                }
            }
        }
        let dusk = self.invited.len() as f32 * 0.29 + if self.song.is_some() { 0.13 } else { 0. };
        self.night += (dusk - self.night) * DT * 0.8;
        self.last = keys;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heading_controls_work_at_rest_and_reverse_under_power() {
        let mut g = Game::default();
        let p = g.pos;
        for _ in 0..60 {
            g.step(Input {
                rudder: 100,
                ..Input::default()
            });
        }
        assert_eq!(g.pos, p);
        assert!(g.yaw > 1.);
        for _ in 0..120 {
            g.step(Input {
                power: -100,
                ..Input::default()
            });
        }
        assert!((g.pos - p).dot(dir(g.yaw)) < -3.);
    }

    #[test]
    fn braking_does_not_steal_a_greeting() {
        let mut g = Game {
            pos: pier(1) + Vec2::Y * 17.,
            velocity: Vec2::NEG_Y * 20.,
            ..Game::default()
        };
        g.step(Input::default());
        assert_eq!(g.near(), Some(1));
        for _ in 0..30 {
            g.step(Input {
                power: -100,
                ..Input::default()
            });
        }
        assert_eq!(g.landing(), None);
        let bell = Input {
            ring: true,
            ..Input::default()
        };
        g.step(bell);
        assert_eq!(g.invited, [1]);
        g.step(bell);
        assert!(g.cues.is_empty());
        for _ in 0..HZ {
            g.step(Input::default());
        }
        assert_eq!(g.near(), None);
    }

    #[test]
    fn two_routes_have_distinct_choirs_and_neither_can_skip_home() {
        for route in [[0, 2, 1], [2, 1, 0]] {
            let mut g = Game::default();
            let visit = |g: &mut Game, i: usize| {
                g.pos = pier(i) - PORTS[i].normalize() * 7.;
                g.step(Input::default());
                g.step(Input {
                    ring: true,
                    ..Input::default()
                });
            };
            visit(&mut g, HOME);
            assert!(g.song.is_none());
            for i in route {
                visit(&mut g, i);
            }
            visit(&mut g, route[0]);
            assert_eq!(g.invited, route);
            assert!(g.chat.unwrap().2);
            assert!(g.song.is_none());
            visit(&mut g, HOME);
            assert!(g.song.is_some());
            assert_eq!(g.notes, 0);
        }
    }
    #[test]
    fn a_short_tap_a_hold_and_a_buffered_second_leap() {
        fn peak(hold: u32) -> f32 {
            let mut g = Game::default();
            let mut y = 0f32;
            for tick in 0..180 {
                g.step(Input {
                    jump: tick < hold,
                    ..Input::default()
                });
                y = y.max(g.height);
            }
            assert_eq!(g.height, 0.);
            y
        }
        assert!(peak(1) < 1.8 && peak(HZ) > 3.);
        let mut g = Game::default();
        let mut count = 0;
        for i in 0..100 {
            g.step(Input {
                jump: i == 0 || i == 70,
                ..Input::default()
            });
            count += u32::from(g.cues.contains(&Cue::Leap));
        }
        assert_eq!(count, 2);
    }
    #[test]
    fn each_note_can_be_played_once() {
        let mut g = Game::default();
        for (i, &(x, z, y)) in NOTES.iter().enumerate() {
            g.pos = vec2(x, z);
            g.height = y - 1.;
            g.step(Input::default());
            assert_eq!(g.notes.count_ones(), i as u32 + 1);
            assert_eq!(g.cues.contains(&Cue::All), i == 15);
            g.step(Input::default());
            assert!(g.cues.is_empty());
        }
    }
}
