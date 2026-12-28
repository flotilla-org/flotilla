//! Round-ended pen strokes for a scale-independent chart and lettering.
use crate::{
    game::*,
    paint::{GOLD, MILK},
};
use glam::{vec2, Vec2};
use std::f32::consts::TAU;

const NAVY: u32 = 0x191833;
const TEAL: u32 = 0x61eed1;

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
pub struct Chart {
    pub lines: Vec<[u32; 8]>,
    pub pad: bool,
    pub paused: bool,
    pub hidden: bool,
}
impl Chart {
    fn line(&mut self, a: Vec2, b: Vec2, w: f32, c: u32) {
        self.lines.push([
            a.x.to_bits(),
            a.y.to_bits(),
            b.x.to_bits(),
            b.y.to_bits(),
            w.to_bits(),
            c,
            0,
            0,
        ]);
    }
    fn dot(&mut self, p: Vec2, r: f32, c: u32) {
        self.line(p, p, r, c)
    }
    fn circle(&mut self, p: Vec2, r: f32, w: f32, c: u32) {
        for j in 0..48 {
            let at = |i: f32| p + dir(i * TAU / 48.) * r;
            self.line(at(j as f32), at((j + 1) as f32), w, c);
        }
    }
    fn star(&mut self, p: Vec2, s: f32, c: u32) {
        for i in 0..4 {
            let v = dir(i as f32 * TAU / 4.) * s;
            self.line(p, p + v, s * 0.13, c);
            self.line(p, p + v * 0.64, s * 0.23, c);
            self.line(p, p + v * 0.27, s * 0.34, c);
        }
    }
    fn text(&mut self, x: f32, y: f32, k: f32, s: &str, w: f32, c: u32) {
        let mut x = x;
        for letter in s.chars() {
            if letter == ' ' {
                x += 4. * k;
                continue;
            }
            for path in strokes(letter).split_ascii_whitespace() {
                let mut prev = None;
                for pair in path.as_bytes().as_chunks::<2>().0 {
                    let p = vec2(
                        x + (pair[0] - b'0') as f32 * k,
                        y + (pair[1] - b'0') as f32 * k,
                    );
                    if let Some(a) = prev {
                        self.line(a, p, w, c);
                    }
                    prev = Some(p);
                }
            }
            x += 6.7 * k;
        }
    }
    fn width(k: f32, s: &str) -> f32 {
        (s.chars()
            .map(|c| if c == ' ' { 4. } else { 6.7 })
            .sum::<f32>()
            - 2.7)
            * k
    }
    fn label(&mut self, mid: Vec2, s: &str, k: f32, c: u32) {
        let half = Self::width(k, s) / 2.;
        let offset = Vec2::X * (half + 4.);
        self.line(mid - offset, mid + offset, k * 3. + 12., NAVY);
        self.text(mid.x - half, mid.y - 3. * k, k, s, k * 0.59, c);
    }
    fn compass(&mut self, g: &Game, ctr: Vec2) {
        self.dot(ctr, 72., NAVY);
        self.circle(ctr, 68., 1., MILK);
        for i in 0..16 {
            let d = dir(i as f32 * TAU / 16.);
            self.line(
                ctr + d * 66.,
                ctr + d * if i % 4 == 0 { 61. } else { 64. },
                1.,
                MILK,
            );
        }
        let forward = dir(g.pan);
        let mark = |v: Vec2| ctr + vec2(v.dot(forward.perp()), -v.dot(forward)) * 0.59;
        for (i, &(x, z, h)) in NOTES.iter().enumerate() {
            if g.notes & (1 << i) == 0 {
                self.dot(mark(vec2(x, z)), if h > 2. { 2.2 } else { 1.45 }, GOLD);
            }
        }
        for (i, &p) in PORTS.iter().enumerate() {
            let q = mark(p);
            let on = g.invited.contains(&i);
            let c = COLORS[i];
            self.line(q, mark(pier(i)), 1.45, c);
            self.dot(mark(pier(i)), 2., MILK);
            if i == HOME {
                self.line(q - vec2(4., 0.), q - vec2(0., 4.), 2., c);
                self.line(q - vec2(0., 4.), q + vec2(4., 0.), 2., c);
                self.line(q + vec2(-2., 3.), q + vec2(2., 3.), 2., c);
            } else {
                self.dot(q, 5.5, c);
                if on {
                    self.dot(q, 3., NAVY);
                }
            }
            if (!on && i != HOME) || (i == HOME && g.invited.len() == 3 && g.song.is_none()) {
                self.circle(q, 9. + 1.1 * (4. * g.time()).sin(), 0.84, c);
            }
        }
        if g.finale() > 2. {
            let whale = g.whale().0;
            self.star(mark(vec2(whale.x, whale.z)), 6., TEAL);
        }
        let p = mark(g.pos);
        for side in [-1., 1.] {
            self.line(p + vec2(side * 4., 4.), p - vec2(0., 5.), 3., NAVY);
        }
        for side in [-1., 1.] {
            self.line(p + vec2(side * 4., 4.), p - vec2(0., 5.), 1.9, TEAL);
        }
    }
    pub fn layout(&mut self, g: &Game, [w, h]: [u32; 2]) {
        self.lines.clear();
        if self.hidden && !self.paused {
            return;
        }
        let scale = (h as f32 / 720.).min(w as f32 / 1152.);
        let w = w as f32 / scale;
        let h = h as f32 / scale;
        let mid = w * 0.5;
        let t = g.time();
        let controls = if self.pad {
            "STICK  ROW / TURN     RB  JUMP     LB  BELL"
        } else {
            "WASD  ROW / TURN     SPACE  JUMP     E  BELL"
        };
        if self.paused {
            self.label(vec2(mid, h * 0.4), "PAUSED", 5., MILK);
            self.label(vec2(mid, h * 0.5), controls, 2.5, MILK);
            self.label(
                vec2(mid, h * 0.59),
                "P  RESUME    R  RESTART    H  HIDE CHART    M  MUTE",
                2.1,
                GOLD,
            );
            return;
        }
        self.compass(g, vec2(w - 99., 99.));
        if !g.moved {
            for (width, c) in [(9., NAVY), (4.6, MILK)] {
                self.text(44., 48., 7.2, "BELLWAKE", width, c);
            }
            self.star(vec2(424., 48. + (t * 2.).sin() * 3.), 14., NAVY);
            self.star(vec2(424., 48. + (t * 2.).sin() * 3.), 10., GOLD);
            self.label(vec2(228., 134.), "RING FOR THREE FRIENDS", 2.38, MILK);
            self.label(vec2(mid, h - 40.), controls, 2.36, MILK);
            return;
        }
        let count = g.invited.len();
        let task = if g.answer.is_some() {
            "DUET!"
        } else if g.song.is_some() {
            "SKY SONG"
        } else if count == 3 {
            "RING AT HOME"
        } else {
            "FIND FRIENDS"
        };
        let badge = vec2(45., 48.);
        self.line(badge, badge + Vec2::X * 260., 23., NAVY);
        self.text(42., 41., 2.23, task, 1.32, MILK);
        for (i, &c) in COLORS.iter().take(3).enumerate() {
            let q = vec2(234. + i as f32 * 31., 48.);
            self.circle(q, 8.5, 1.6, c);
            if g.invited.contains(&i) {
                self.dot(q, 6., c);
            }
        }
        let p = vec2(44., 99.);
        self.line(p, p + Vec2::X * 109., 18., NAVY);
        self.star(p, 9., GOLD);
        self.text(
            66.,
            92.,
            2.08,
            &format!("{:02} / 16", g.notes.count_ones()),
            1.25,
            MILK,
        );

        let mut message = None;
        if let Some((tick, i, repeat)) = g.chat {
            if g.age(tick) < 3.45 {
                let words = match (i, repeat) {
                    (HOME, _) if g.song.is_some() => "THE WHALE IS AWAKE!",
                    (HOME, _) => "THREE VOICES WILL WAKE THE WHALE.",
                    (0, false) => "I KEPT A SPARK FOR YOU!",
                    (1, false) => "HEAR THAT? SHE IS DREAMING.",
                    (2, false) => "I CAN DO THE LOW NOTES!",
                    (0, true) => "THE HIGH STARS NEED A LONG JUMP.",
                    (1, true) => "TRY MY LUCKY WIND AT HOME!",
                    _ => "SING IT AGAIN!",
                };
                message = Some((format!("{}   /   {words}", NAMES[i]), COLORS[i]));
            }
        }
        let talking = message.is_some();
        if let Some((s, c)) = message {
            self.label(vec2(mid, 154.), &s, 2.38, c);
        }
        let ringing = g.near().filter(|&i| {
            !talking
                && (i != HOME || (count == 3 && g.song.is_none()))
                && (!g.invited.contains(&i) || g.velocity.length() < 4.)
        });
        let jump = if self.pad { "RB" } else { "SPACE" };
        let bell = if self.pad { "LB" } else { "E" };
        let prompt = if g.can_sing() && g.answer.is_none() {
            format!("{bell}   SING WITH HER")
        } else if g.answer.is_some_and(|(tick, _)| g.age(tick) < 3.5) {
            "YOU KNOW HER SONG!".into()
        } else if g.pos.length() > 88. {
            "TURN BACK AT THE RED BUOYS".into()
        } else if g.finale() > 0.45 && g.answer.is_none() && g.height < 4. {
            format!("TURN TO THE WHALE    HOLD {jump} TO FLY")
        } else if let Some(i) = ringing {
            if i == HOME {
                format!("{bell}   RING THE HOME BELL")
            } else {
                format!("{bell}   RING FOR {}", NAMES[i])
            }
        } else if !talking
            && g.near().is_none()
            && g.velocity.length() < 4.
            && PORTS.iter().any(|p| p.distance(g.pos) < 16.)
        {
            "FOLLOW THE SHORE TO THE LANTERN".into()
        } else if g.finale() > 8. && g.answer.is_none() {
            "FLY NEAR THE WHALE AND RING".into()
        } else if g.tick < 810 && !talking {
            controls.into()
        } else {
            return;
        };
        self.label(
            vec2(mid, h - 40.),
            &prompt,
            2.28,
            if g.song.is_some() { TEAL } else { MILK },
        );
    }
}
