//! Numerals, meters and verdicts, drawn as round pen strokes over the picture.
use crate::{duel::*, scene::View, shape::*};
use glam::{vec2, Vec2, Vec3};
use prism_world::{Camera, ClipRange};
use std::f32::consts::TAU;

pub fn clip() -> ClipRange {
    ClipRange::new(0.08, 160.).expect("ordered planes")
}
pub const HIGH: f32 = 720.;

// Polylines in a four by six em. A space lifts the pen.
fn strokes(ch: char) -> &'static str {
    match ch {
        'A' => "062046 1434",
        'B' => "06003041423303 3344453606",
        'C' => "4110000105163645",
        'D' => "06002041452606",
        'E' => "40000646 0333",
        'F' => "400006 0333",
        'G' => "41301001051636454323",
        'H' => "0006 4046 0343",
        'I' => "0040 2026 0646",
        'J' => "104045361605",
        'K' => "0006 400346",
        'L' => "000646",
        'M' => "0600234046",
        'N' => "06004640",
        'O' => "103041453616050110",
        'P' => "06003041423303",
        'Q' => "103041453616050110 2446",
        'R' => "06003041423303 2346",
        'S' => "413010010213334445361605",
        'T' => "0040 2026",
        'U' => "000516364540",
        'V' => "002640",
        'W' => "0006234640",
        'X' => "0046 4006",
        'Y' => "002340 2326",
        'Z' => "00400646",
        '0' => "103041453616050110 0541",
        '1' => "022026 0646",
        '2' => "011030414243030646",
        '3' => "003041423313 3344453606",
        '4' => "300444 3632",
        '5' => "4000033344453606",
        '6' => "30100105163645443303",
        '7' => "004016",
        '8' => "103041423313020110 1304051636454433",
        '9' => "4333130201103041453616",
        '/' => "0640",
        '!' => "2023 2626",
        '?' => "01103041422324 2626",
        '-' => "0343",
        '.' => "2626",
        '+' => "0343 2125",
        _ => "",
    }
}

#[derive(Default)]
pub struct Marks {
    pub lines: Vec<[u32; 8]>,
    /// Which duellist is a person, for the wording. None names both sides.
    pub you: Option<usize>,
    pub paused: bool,
    /// Name controller buttons, not keys.
    pub pad: bool,
    /// Say what to do, as it comes up.
    pub hints: bool,
    /// Holding the first round until somebody is ready.
    pub waiting: bool,
    wide: f32,
}
impl Marks {
    fn line(&mut self, a: Vec2, b: Vec2, w: f32, c: u32) {
        let f = f32::to_bits;
        self.lines
            .push([f(a.x), f(a.y), f(b.x), f(b.y), f(w), c, 0, 0]);
    }
    fn arc(&mut self, p: Vec2, r: f32, part: f32, w: f32, c: u32) {
        let at = |i: f32| p + Vec2::from_angle(i * part * TAU / 32. - TAU / 4.) * r;
        for j in 0..32 {
            self.line(at(j as f32), at(j as f32 + 1.), w, c);
        }
    }
    fn width(k: f32, s: &str) -> f32 {
        s.chars()
            .map(|c| if c == ' ' { 4. } else { 6.7 })
            .sum::<f32>()
            * k
            - 2.7 * k
    }
    /// Centred on `at`, with a soot edge so it reads over chalk or pigs.
    fn text(&mut self, at: Vec2, k: f32, s: &str, c: u32) {
        let start = at - vec2(Self::width(k, s) / 2., 3. * k);
        for (w, c) in [(k * 1.05, SOOT), (k * 0.5, c)] {
            let mut x = start.x;
            for letter in s.chars() {
                for path in strokes(letter).split_ascii_whitespace() {
                    let mut prev = None;
                    for pair in path.as_bytes().as_chunks::<2>().0 {
                        let p = vec2((pair[0] - b'0') as f32, (pair[1] - b'0') as f32) * k
                            + vec2(x, start.y);
                        if let Some(a) = prev {
                            self.line(a, p, w, c);
                        }
                        prev = Some(p);
                    }
                }
                x += if letter == ' ' { 4. } else { 6.7 } * k;
            }
        }
    }
    fn project(&self, camera: Camera, p: Vec3) -> Option<Vec2> {
        let q = clip().matrix(camera, self.wide / HIGH, 0., false) * p.extend(1.);
        (q.w > 0.1).then(|| vec2(q.x / q.w + 1., 1. - q.y / q.w) * vec2(self.wide, HIGH) / 2.)
    }

    pub fn lay(&mut self, d: &Duel, view: View, camera: Camera, size: [u32; 2]) {
        self.lines.clear();
        self.wide = HIGH * size[0] as f32 / size[1] as f32;
        let mid = self.wide / 2.;
        for (i, who) in d.who.iter().enumerate() {
            // Rounds won.
            let side = if i == 0 { -1. } else { 1. };
            for n in 0..WINS {
                let p = vec2(mid + side * (54. + 34. * n as f32), 38.);
                self.arc(p, 10., 1., 2.4, SOOT);
                self.arc(p, 10., 1., 1.2, SIDES[i]);
                if n < who.wins {
                    self.line(p, p, 7., SIDES[i]);
                }
            }
            // The number a charge has reached stands over whoever holds it.
            if let (Act::Count { t, .. }, Some(s)) = (who.act, who.tally()) {
                if let Some(p) = self.project(camera, who.pos() + Vec3::Y * 3.) {
                    let (n, when, _) = TALLY[s];
                    let pop = 1. + 0.5 * (1. - (t - when) as f32 / 14.).max(0.);
                    // Your own stands aside, so it doesn't cover the rival's.
                    let p = p - vec2(if self.you == Some(i) { 90. } else { 0. }, 0.);
                    self.text(p, (4. + 1.3 * s as f32) * pop, &n.to_string(), SIDES[i]);
                }
            }
            // The ledge closes in as a ring. Whistle when it meets the still one.
            if let Act::Fall { whistled, .. } = who.act {
                if self.you == Some(i) && who.y > DEEP * 0.9 {
                    if let Some(p) = self.project(camera, who.pos() + Vec3::Y * 0.8) {
                        let off = who.y - LEDGE;
                        let good = off.abs() <= who.catch();
                        let c = match (whistled, good) {
                            (Some(_), _) if !who.breath() => 0xd8432f,
                            (_, true) => 0xffffff,
                            _ => CHALK,
                        };
                        self.arc(p, 58., 1., 6., SOOT);
                        self.arc(p, 58., 1., 3., c);
                        if whistled.is_none() || who.breath() {
                            let r = (58. + off * 22.).max(0.);
                            self.arc(p, r, 1., 7., SOOT);
                            self.arc(p, r, 1., if good { 5. } else { 3. }, c);
                        }
                    }
                }
            }
        }
        // What you can press, beside where you are looking.
        if let (Some(i), View::Near(_), Phase::Fight(_)) = (self.you, view, d.phase) {
            let me = &d.who[i];
            let [charge, whistle, cast, dodge] = if self.pad {
                ["X", "Y", "B", "A"]
            } else {
                ["J", "K", "L", "SPACE"]
            };
            if self.hints {
                let foe = &d.who[1 - i];
                let under = |s: &Shot| s.owner != i && s.to.distance(me.at) < s.radius() + 0.6;
                let hint = match me.act {
                    Act::Fall { .. } if (me.y - LEDGE).abs() <= me.catch() && me.breath() => {
                        format!("{whistle} NOW")
                    }
                    Act::Fall { .. } if me.y > LEDGE => {
                        format!("{whistle} WHEN THE RINGS MEET")
                    }
                    Act::Fall { .. } | Act::Rise { .. } | Act::Down => String::new(),
                    _ if d.shots.iter().any(|s| under(s) && s.ripe()) && me.whistle_rest == 0 => {
                        format!("{whistle} NOW - SEND IT BACK")
                    }
                    _ if d.shots.iter().any(under) => "INCOMING - RUN".into(),
                    _ if d.sticks.iter().any(|s| s.owner != i)
                        || matches!(foe.act, Act::Cast { t } if t < CAST_WINDUP) =>
                    {
                        format!("SPEAR - {dodge} TO DODGE")
                    }
                    Act::Count { t, .. } if t >= TALLY[4].1 => "FULL - LET GO".into(),
                    Act::Count { .. } => "CHARGING - LET GO TO FIRE".into(),
                    _ => String::new(),
                };
                self.text(vec2(mid, HIGH - 122.), 3., &hint, CHALK);
            }
            for (k, (name, does, rest, all)) in [
                (charge, "CHARGE", me.count_rest, COUNT_REST),
                (whistle, "WHISTLE", me.whistle_rest, WHISTLE_REST),
                (cast, "SPEAR", me.cast_rest, CAST_REST),
                (dodge, "DODGE", me.dodge_rest, DODGE_REST),
            ]
            .into_iter()
            .enumerate()
            {
                let mut p = vec2(mid + (k as f32 - 1.5) * 116., HIGH - 40.);
                let ready = rest == 0;
                self.text(
                    p - vec2(0., 38.),
                    1.7,
                    does,
                    if ready { CHALK } else { STONE },
                );
                if me.pressed(k) && !ready {
                    // Pressed too soon. Shake its head.
                    p.x += (d.tick as f32 * 1.1).sin() * 6.;
                    self.arc(p, 27., 1., 4., 0xd8432f);
                }
                self.line(p, p, 25., SOOT);
                if let (0, Act::Count { t, .. }) = (k, me.act) {
                    let full = (t as f32 / TALLY[4].1 as f32).min(1.);
                    self.arc(p, 28., full, 6., SIDES[i]);
                }
                self.arc(
                    p,
                    22.,
                    1. - rest as f32 / all as f32,
                    2.,
                    if ready { SIDES[i] } else { STONE },
                );
                self.text(
                    p,
                    if name.len() > 1 { 0.95 } else { 2.6 },
                    name,
                    if ready { CHALK } else { STONE },
                );
            }
        }
        let name = |i: usize| match self.you {
            Some(y) if y == i => "YOU",
            Some(_) => "RIVAL",
            None => ["SAFFRON", "WOAD"][i],
        };
        match d.phase {
            _ if self.waiting => {
                self.text(vec2(mid, 170.), 7., "MISCOUNT", CHALK);
                self.text(vec2(mid, 250.), 3., "ANY BUTTON TO START", CHALK);
            }
            _ if self.paused => {
                self.text(vec2(mid, 250.), 7., "PAUSED", CHALK);
            }
            Phase::Ready(t) if t < READY => {
                let s = format!("ROUND {}", d.round + 1);
                self.text(vec2(mid, 170.), 7., &s, CHALK);
            }
            Phase::Point { loser, why, t } if t > 20 => {
                let head = match loser {
                    Some(l) => format!("{} TOOK THE ROUND", name(1 - l)),
                    None => "BOTH LOST".into(),
                };
                self.verdict(mid, &head, loser, why, name(loser.unwrap_or(0)));
            }
            Phase::Over { loser, why, t } if t > 20 => {
                let head = format!("{} WON THE MATCH", name(1 - loser));
                self.verdict(mid, &head, Some(loser), why, name(loser));
                if t > 150 {
                    self.text(vec2(mid, 262.), 2.6, "ANY BUTTON TO GO AGAIN", CHALK);
                }
            }
            _ => {}
        }
        if self.paused
            || self.waiting
            || (d.round == 0 && matches!(d.phase, Phase::Ready(_)) && self.you.is_some())
        {
            let help = if self.pad {
                [
                    "LEFT STICK MOVE    A DODGE",
                    "HOLD X TO CHARGE - LET GO TO FIRE AT THEIR GROUND",
                    "Y WHISTLE - SENDS A SHOT BACK - SAVES A FALL",
                    "B THROW SPEAR",
                ]
            } else {
                [
                    "WASD MOVE    SPACE DODGE",
                    "HOLD J TO CHARGE - LET GO TO FIRE AT THEIR GROUND",
                    "K WHISTLE - SENDS A SHOT BACK - SAVES A FALL",
                    "L THROW SPEAR",
                ]
            };
            for (n, s) in help.iter().enumerate() {
                self.text(vec2(mid, 500. + 32. * n as f32), 2.6, s, CHALK);
            }
        }
    }
    fn verdict(&mut self, mid: f32, head: &str, loser: Option<usize>, why: Verdict, who: &str) {
        let c = loser.map_or(CHALK, |l| SIDES[1 - l]);
        self.text(vec2(mid, 130.), 7., head, c);
        let was = if who == "YOU" {
            "YOU WERE".into()
        } else {
            format!("{who} WAS")
        };
        let (a, b) = match why {
            Verdict::Struck(doing) => (format!("{was} HIT WHILE {doing}"), ""),
            Verdict::Fell(cause, how) => (
                match cause {
                    Cause::Counted(n) => format!("{who} WENT DOWN TO A {n}"),
                    Cause::Spoiled(n) => format!("{was} HIT BY A RETURNED {n}"),
                    Cause::Walked => format!("{who} WALKED OFF THE HERD"),
                    Cause::Thin => format!("{who} FELL WHERE THE HERD WAS THIN"),
                },
                how,
            ),
        };
        self.text(vec2(mid, 188.), 3.6, &a, CHALK);
        self.text(vec2(mid, 222.), 2.8, b, CHALK);
    }
}
