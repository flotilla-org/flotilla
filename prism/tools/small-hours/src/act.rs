//! Acting. One yawn, performed by everybody at their own size and time.
//! Everything is a function of the clock, so any frame can be drawn first.

pub const SECONDS: f32 = 27.5;
/// Four performers. Eight worlds, so the film passes the sleeper once unseen.
const CAST: i32 = 4;
const WORLDS: i32 = 8;

/// How one performer yawns. Seconds from the start of the yawn.
#[derive(Clone, Copy)]
struct Yawn {
    start: f32,
    /// Lips part to a slit and dither there before giving in.
    part: f32,
    /// Fully open.
    full: f32,
    /// Starts to close.
    close: f32,
}

const fn yawn(start: f32, part: f32, full: f32, close: f32) -> Yawn {
    Yawn {
        start,
        part,
        full,
        close,
    }
}

// The sleeper yawns twice a loop: once small, at the start, and once a hundred
// million times the size, when we arrive outside.
const SHOW: [&[Yawn]; WORLDS as usize] = [
    &[yawn(2.1, 1.0, 2.7, 3.7), yawn(19.4, 0.6, 1.9, 4.8)],
    &[yawn(8.1, 2.5, 3.6, 8.4)],
    &[yawn(12.7, 0.8, 2.4, 6.0)],
    &[yawn(14.85, 0.95, 1.95, 5.65)],
    &[yawn(16.2, 0.6, 1.8, 5.4)],
    &[yawn(17.0, 0.6, 1.8, 5.4)],
    &[yawn(17.85, 0.6, 1.8, 5.4)],
    &[yawn(18.65, 0.6, 1.8, 5.4)],
];

pub fn ease(t: f32, a: f32, b: f32) -> f32 {
    let u = ((t - a) / (b - a)).clamp(0., 1.);
    u * u * (3. - 2. * u)
}
fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
/// Hold a drawing. Sleep is animated on slow frames, yawns on every frame.
fn held(t: f32, rate: f32) -> f32 {
    ((t * rate + 1e-3).floor()) / rate
}

/// Latest yawn of this level and the seconds since it began.
fn current(level: i32, t: f32) -> (Yawn, f32) {
    let clock = t - (level.div_euclid(WORLDS)) as f32 * SECONDS;
    SHOW[level.rem_euclid(WORLDS) as usize]
        .iter()
        .map(|y| (*y, (clock - y.start).rem_euclid(SECONDS)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .expect("everyone yawns")
}

fn open(y: Yawn, s: f32) -> f32 {
    let slit = 0.11 * ease(s, 0.45, y.part);
    let wide = ease(s, y.part - 0.1, y.full);
    let shiver = 0.012 * (s * 41.).sin() * ease(s, y.full, y.full + 0.2);
    let gape = slit + (0.89 + shiver) * wide * wide.sqrt();
    let shut = 1. - ease(s, y.close, y.close + 0.5).powf(1.4);
    // Two smacks of the lips to finish.
    let smack = |at: f32| 0.075 * (1. - ((s - y.close - at) / 0.13).powi(2)).max(0.);
    gape * shut + smack(1.05) + smack(1.5)
}

fn spring(t: f32, rate: f32, decay: f32) -> f32 {
    if t < 0. {
        0.
    } else {
        (t * rate).sin() * (-t * decay).exp()
    }
}

/// Twenty floats after the placement. See Level in hours.slang.
pub fn level(n: i32, t: f32) -> [f32; 20] {
    let kind = n.rem_euclid(CAST);
    let (y, s) = current(n, t);
    let awake = s < y.close + 1.9 || (y.start > 10. && kind == 0 && s < y.close + 3.4);
    // Sleep holds each drawing for a twelfth of a second.
    let s = if awake { s } else { held(s, 12.) };
    let o = open(y, s).max(0.);
    let (py, ps) = current(n - 1, t);
    let (cy, cs) = current(n + 1, t);
    let dawn = ease(open(cy, cs), 0.05, 0.12) * f32::from(u8::from(cs < cy.close));

    // Drowsing: the head sinks for two seconds and catches itself.
    let nap = ease(s, y.close + 2., y.close + 3.);
    let phase = (t * 10. / SECONDS + n.rem_euclid(WORLDS) as f32 * 0.37 + 0.35).fract();
    let phase = held(phase * 2.9, 12.) / 2.9;
    let sink = ease(phase, 0., 0.72) - ease(phase, 0.78, 0.86);
    let startle = dawn * (1. - ease(s, 0., 0.3) * f32::from(u8::from(s < y.close + 0.7)));

    // He has just swallowed seven people. One of them is still yawning.
    let hic = if n.rem_euclid(WORLDS) == 0 && y.start > 10. {
        s - y.close - 2.15
    } else {
        -1.
    };
    let startle = startle.max(ease(hic, 0., 0.08) - ease(hic, 0.55, 0.95));

    let gather = ease(s, 0., 0.5) - ease(s, 0.6, 1.2);
    let up = ease(s, 0.8, y.full) - ease(s, y.close, y.close + 0.3);
    let land = spring(s - y.close - 0.18, 13., 3.6);
    let stretch =
        1. - 0.09 * gather + 0.20 * up - 0.13 * land - 0.045 * sink * nap * (1. - startle)
            + 0.05 * startle
            + 0.12 * spring(hic, 15., 5.);
    let arms = ease(s, 0.9, y.full - 0.1) - ease(s, y.close + 0.05, y.close + 0.55);

    // The slit opens first, then the hole grows. The jaw follows.
    let hole = ease(o, 0.02, 0.75);
    let grow = 7.7 * o.powf(1.25);
    let round = 1. - hole * 1.05 - (o * 0.9).min(0.10);

    // The nightcap drags behind the paws, then the pompom swings back.
    let cap = |s: f32| {
        let s = if kind == 0 { s - 0.14 } else { s };
        ease(s, 1.0, y.full + 0.1) - ease(s, y.close + 0.05, y.close + 0.7)
            + 0.22 * spring(s - y.full - 0.06, 9., 2.4)
            - 0.30 * spring(s - y.close - 0.5, 8., 2.2)
    };
    let breath = {
        let inhale = ease(ps, 0.4, 1.4) - ease(ps, py.full, py.full + 0.6);
        let exhale = ease(ps, py.full + 0.4, py.close) - ease(ps, py.close + 0.2, py.close + 1.6);
        -0.55 * inhale + 0.8 * exhale
    };
    let squeeze = f32::from(u8::from(s > 0.4 && s < y.close + 0.75));
    let lid = mix(0.52 + 0.46 * sink * nap, 0., startle);
    let clock = held(t.rem_euclid(SECONDS), 12.);
    [
        // mouth
        round,
        grow,
        mix(-0.16, 0.02, hole),
        1. + 1.6 * ease(o, 0.1, 0.8),
        // body
        stretch,
        1. - 0.45 * (stretch - 1.),
        0.05 * (sink * nap - 0.3) * (1. - startle) * if kind % 2 == 0 { 1. } else { -1. },
        arms,
        // face
        lid,
        squeeze,
        startle,
        mix(-0.5, 0.35, startle),
        // beat
        clock,
        ps - 3.3,
        breath,
        s,
        // cap
        cap(s).max(0.12 * startle) + 0.35 * spring(hic, 9., 4.),
        spring(s - y.full, 8., 1.5) + spring(s - y.close - 0.4, 7., 1.3),
        0.6 * ease(s, 0.3, 0.5) * (1. - hole),
        kind as f32,
    ]
}

/// Roll between one world and the next. The nest coils as it gathers speed.
pub fn lean(t: f32) -> f32 {
    let t = t.rem_euclid(SECONDS);
    0.29 * (ease(t, 16.4, 19.5) - ease(t, 20.5, 23.1))
}

/// A speaker and the times of its mouth movements in the loop.
pub struct VoiceCue {
    pub level: usize,
    pub start: f32,
    /// Times below are relative to the start of this yawn.
    pub part: f32,
    pub full: f32,
    pub close: f32,
}

/// The outer sleeper appears again after crossing all eight worlds.
pub fn voices() -> impl Iterator<Item = VoiceCue> {
    SHOW.iter().enumerate().flat_map(|(world, script)| {
        script.iter().enumerate().map(move |(turn, y)| VoiceCue {
            level: world + turn * SHOW.len(),
            start: y.start,
            part: y.part,
            full: y.full,
            close: y.close,
        })
    })
}

/// Scale of the picture, in levels. Whole numbers frame one performer.
pub fn zoom(t: f32) -> f32 {
    // Spend half a second from the opening hold on the last three
    // crossings. Give the harbour the longest view before the final climb.
    const KEYS: [(f32, f32); 18] = [
        (0., 0.),
        (1.9, 0.),
        (4.9, -0.035),
        (7.5, 0.),
        (10.9, 0.),
        (11.5, 0.03),
        (13.6, 1.),
        (14.6, 1.045),
        (16.4, 2.),
        (16.8, 2.06),
        (18.1, 3.),
        (19.0, 4.),
        (19.8, 5.),
        (20.7, 6.),
        (21.58, 7.),
        (23., 8.),
        (24., 8.),
        (SECONDS, 8.),
    ];
    let t = t.rem_euclid(SECONDS);
    let i = KEYS
        .windows(2)
        .position(|w| t < w[1].0)
        .unwrap_or(KEYS.len() - 2);
    let slope = |i: usize| {
        if i == 0 || i == KEYS.len() - 1 {
            return 0.;
        }
        let rise = |i: usize| (KEYS[i + 1].1 - KEYS[i].1) / (KEYS[i + 1].0 - KEYS[i].0);
        let (a, b) = (rise(i - 1), rise(i));
        // Harmonic mean: never overshoots a key.
        if a * b <= 0. {
            0.
        } else {
            2. * a * b / (a + b)
        }
    };
    let ((a, x), (b, y)) = (KEYS[i], KEYS[i + 1]);
    let h = b - a;
    let u = (t - a) / h;
    let (u2, u3) = (u * u, u * u * u);
    (2. * u3 - 3. * u2 + 1.) * x
        + (u3 - 2. * u2 + u) * h * slope(i)
        + (3. * u2 - 2. * u3) * y
        + (u3 - u2) * h * slope(i + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times() -> impl Iterator<Item = f32> {
        (0..=(SECONDS * 60.) as i32).map(|f| f as f32 / 60.)
    }

    #[test]
    fn the_last_frame_leads_into_the_first() {
        // A whole loop later the same performer stands eight worlds further out.
        for n in -2..=3 {
            let (a, b) = (level(n, 0.), level(n + WORLDS, SECONDS - 1e-4));
            for (i, (a, b)) in a.iter().zip(b).enumerate() {
                // The boil clock and the seconds since a yawn may differ.
                if ![12, 13, 15].contains(&i) {
                    assert!((a - b).abs() < 0.01, "level {n}, float {i}: {a} and {b}");
                }
            }
        }
        assert_eq!(zoom(0.), 0.);
        assert!((zoom(SECONDS - 1e-4) - WORLDS as f32).abs() < 1e-3);
    }

    #[test]
    fn the_nest_only_runs_outwards_once_it_starts() {
        let run = times().filter(|t| (12. ..=24.).contains(t)).map(zoom);
        let run: Vec<f32> = run.collect();
        assert!(run.windows(2).all(|w| w[1] >= w[0] - 1e-5));
    }

    #[test]
    fn harbour_stays_in_frame_on_the_return() {
        let harbour = times().filter(|&t| (zoom(t) - 6.).abs() <= 0.25);
        assert!(harbour.count() >= 26);
    }

    #[test]
    fn every_mouth_is_open_when_we_leave_it() {
        for t in times() {
            let z = zoom(t);
            let n = z.ceil();
            // The lips cross the lens a little under halfway between worlds.
            if (0.3..0.75).contains(&(n - z)) {
                let (y, s) = current(n as i32, t);
                assert!(open(y, s) > 0.5, "world {n} is shut at {t}");
            }
        }
    }
}
