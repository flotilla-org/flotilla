//! The default palette stays readable: each pair of series colours, and
//! each pair of level colours, stays apart under simulated colour vision
//! deficiency (Machado, Oliveira and Fernandes 2009, at full severity), and
//! each colour has the contrast the styling ruling accepted against its
//! background. Checked once over the shared table: a host that overrides
//! a colour owns its choice.

use binnacle_format::palette::{Level, Rgb, SERIES};

/// The least CIE76 distance two colours of one set keep, in every vision.
const SEPARATION: f64 = 12.0;

/// The least contrast on white.
const LIGHT_CONTRAST: f64 = 3.0;

/// The colours accepted under [`LIGHT_CONTRAST`] on white, for a 1.5 px
/// stroke, the legend and the tooltip naming each series (#475), and the
/// least they keep.
const LIGHT_SHORT: [&str; 4] = ["orange", "sky blue", "warn", "neutral"];
const LIGHT_SHORT_CONTRAST: f64 = 2.0;

/// The least contrast on a dark background, which the dark column was
/// lightened to reach.
const DARK_CONTRAST: f64 = 3.0;

const WHITE: Rgb = Rgb(0xFF, 0xFF, 0xFF);
const DARK: Rgb = Rgb(0x1E, 0x1E, 0x1E);

/// Normal vision, then protanopia, deuteranopia and tritanopia, as linear
/// RGB matrices.
const VISIONS: [(&str, [[f64; 3]; 3]); 4] = [
    (
        "normal",
        [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    ),
    (
        "protanopia",
        [
            [0.152286, 1.052583, -0.204868],
            [0.114503, 0.786281, 0.099216],
            [-0.003882, -0.048116, 1.051998],
        ],
    ),
    (
        "deuteranopia",
        [
            [0.367322, 0.860646, -0.227968],
            [0.280085, 0.672501, 0.047413],
            [-0.011820, 0.042940, 0.968881],
        ],
    ),
    (
        "tritanopia",
        [
            [1.255528, -0.076749, -0.178779],
            [-0.078411, 0.930809, 0.147602],
            [0.004733, 0.691367, 0.303900],
        ],
    ),
];

fn linear(c: Rgb) -> [f64; 3] {
    let channel = |v: u8| {
        let v = f64::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    [channel(c.0), channel(c.1), channel(c.2)]
}

fn simulate(c: Rgb, m: &[[f64; 3]; 3]) -> [f64; 3] {
    let l = linear(c);
    m.map(|row| (row[0] * l[0] + row[1] * l[1] + row[2] * l[2]).clamp(0.0, 1.0))
}

/// CIELAB under D65, from linear RGB.
fn lab(l: [f64; 3]) -> [f64; 3] {
    let x = 0.4124 * l[0] + 0.3576 * l[1] + 0.1805 * l[2];
    let y = 0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2];
    let z = 0.0193 * l[0] + 0.1192 * l[1] + 0.9505 * l[2];
    let f = |t: f64| {
        if t > 0.008856 {
            t.cbrt()
        } else {
            7.787 * t + 16.0 / 116.0
        }
    };
    let (fx, fy, fz) = (f(x / 0.95047), f(y), f(z / 1.08883));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d: f64 = (0..3).map(|i| (a[i] - b[i]).powi(2)).sum();
    d.sqrt()
}

fn luminance(c: Rgb) -> f64 {
    let l = linear(c);
    0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2]
}

fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The pairs of `set` closer than [`SEPARATION`] in some vision, named.
fn collapsing(set: &[(&str, Rgb)]) -> Vec<String> {
    let mut close = Vec::new();
    for (vision, m) in &VISIONS {
        for (i, (an, a)) in set.iter().enumerate() {
            for (bn, b) in &set[i + 1..] {
                let d = distance(lab(simulate(*a, m)), lab(simulate(*b, m)));
                if d < SEPARATION {
                    close.push(format!("{an} and {bn} in {vision}: {d:.1}"));
                }
            }
        }
    }
    close
}

const SERIES_NAMES: [&str; 6] = [
    "blue",
    "orange",
    "bluish green",
    "reddish purple",
    "vermilion",
    "sky blue",
];

fn series(dark: bool) -> Vec<(&'static str, Rgb)> {
    (SERIES_NAMES.iter().zip(SERIES))
        .map(|(&n, s)| (n, if dark { s.dark } else { s.light }))
        .collect()
}

fn levels(dark: bool) -> Vec<(&'static str, Rgb)> {
    (Level::ALL.iter())
        .map(|l| {
            let s = l.swatch();
            (l.name(), if dark { s.dark } else { s.light })
        })
        .collect()
}

#[test]
fn the_series_colours_stay_apart_in_every_simulated_vision() {
    assert_eq!(collapsing(&series(false)), Vec::<String>::new(), "light");
    assert_eq!(collapsing(&series(true)), Vec::<String>::new(), "dark");
}

#[test]
fn the_level_colours_stay_apart_in_every_simulated_vision() {
    assert_eq!(collapsing(&levels(false)), Vec::<String>::new(), "light");
    assert_eq!(collapsing(&levels(true)), Vec::<String>::new(), "dark");
}

#[test]
fn every_colour_has_its_contrast_against_its_background() {
    let all = |dark| series(dark).into_iter().chain(levels(dark));
    let light = |n: &str| match LIGHT_SHORT.contains(&n) {
        true => LIGHT_SHORT_CONTRAST,
        false => LIGHT_CONTRAST,
    };
    let short: Vec<String> = (all(false).map(|(n, c)| (n, contrast(c, WHITE), light(n))))
        .chain(all(true).map(|(n, c)| (n, contrast(c, DARK), DARK_CONTRAST)))
        .filter(|&(_, have, need)| have < need)
        .map(|(n, have, need)| format!("{n}: {have:.2} under {need}"))
        .collect();
    assert_eq!(short, Vec::<String>::new());
}

#[test]
fn a_colour_that_collapses_for_protanopia_is_caught() {
    // Bluish green turned brown: still apart from vermilion in normal
    // vision, not for protanopia.
    let mut set = series(false);
    set[2].1 = Rgb(0xC0, 0x78, 0x30);
    let close = collapsing(&set);
    assert!(close.iter().any(|c| c.contains("protanopia")), "{close:?}");
    assert!(!close.iter().any(|c| c.contains("normal")), "{close:?}");
}

#[test]
fn only_the_accepted_colours_fall_under_three_to_one_on_white() {
    let under: Vec<&str> = (series(false).into_iter().chain(levels(false)))
        .filter(|&(_, c)| contrast(c, WHITE) < LIGHT_CONTRAST)
        .map(|(n, _)| n)
        .collect();
    assert_eq!(under, LIGHT_SHORT);
}
