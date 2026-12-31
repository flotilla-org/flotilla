//! Colors as a theme file writes them (sRGB, 8 bits a channel) and as they
//! are drawn (linear light).

/// `0xrrggbbaa`.
pub type Rgba = u32;
/// Linear light, with straight alpha.
pub type Linear = [f32; 4];

const BLACK: Linear = [0.0, 0.0, 0.0, 1.0];

/// `#rrggbb` or `#rrggbbaa`.
pub fn parse(text: &str) -> Option<Rgba> {
    let digits = text.strip_prefix('#')?;
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        6 => Some(value << 8 | 0xff),
        8 => Some(value),
        _ => None,
    }
}

pub fn linear(color: Rgba) -> Linear {
    let channel = |shift: u32| (color >> shift & 0xff) as f32 / 255.0;
    let light = |c: f32| if c < 0.040_448_237 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    [light(channel(24)), light(channel(16)), light(channel(8)), channel(0)]
}

fn seen(color: Linear) -> Linear {
    let back = |c: f32| if (0.0..0.003_130_668_5).contains(&c) { c * 12.92 } else { 1.05 * c.powf(1.0 / 2.4) - 0.055 };
    [back(color[0]), back(color[1]), back(color[2]), color[3]]
}

/// The nearest color a theme file can write.
pub fn rgba(color: Linear) -> Rgba {
    // Not `seen`, which is a little dark for light colors: its mixes are
    // drawn as they are.
    let back = |c: f32| if c < 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u32;
    [back(color[0]), back(color[1]), back(color[2]), color[3]].iter().fold(0, |value, c| value << 8 | byte(*c))
}

/// Relative luminance, as WCAG measures it.
pub fn luminance(color: Linear) -> f32 {
    0.2126 * color[0] + 0.7152 * color[1] + 0.0722 * color[2]
}

/// `share` of the way from `a` to `b` as the eye sees it: in linear light a
/// share of black barely moves a light color.
pub(crate) fn mix(a: Linear, b: Linear, share: f32) -> Linear {
    let (a, b) = (seen(a), seen(b));
    let light = |c: f32| if c < 0.040_448_237 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    let at = |n: usize| a[n] + (b[n] - a[n]) * share;
    [light(at(0)), light(at(1)), light(at(2)), at(3)]
}

/// What panels lie on in a theme that doesn't say: a step darker than a panel,
/// or lighter where that is too near black to go darker.
pub(crate) fn ground(panel: Linear, text: Linear) -> Linear {
    let light = luminance(panel);
    match light {
        _ if light < 0.004 => mix(panel, text, 0.1),
        _ => mix(panel, BLACK, if light < 0.2 { 0.35 } else { 0.07 }),
    }
}

/// What follows from a palette's starting colors, as the tags it is for.
pub(crate) fn follow(panel: Linear, text: Linear, accent: Linear) -> Vec<(&'static str, Linear)> {
    let toward = |share| mix(panel, text, share);
    let tinted = |share| mix(panel, accent, share);
    let clear = |color: Linear, alpha| [color[0], color[1], color[2], alpha];
    vec![
        ("background", panel),
        ("alt background", toward(0.02)),
        ("tab recessed", mix(panel, BLACK, 0.2)),
        ("pop background", tinted(0.3)),
        ("fresh background", tinted(0.15)),
        ("match background", tinted(0.1)),
        ("border", toward(0.17)),
        ("text", text),
        ("weak text", toward(0.65)),
        ("hover", text),
        ("focus overlay", clear(accent, 0.08)),
        ("focus border", accent),
        ("cursor", accent),
        ("selection", clear(accent, 0.2)),
        ("floating background", clear(mix(panel, BLACK, 0.12), 0.69)),
        ("floating background alt", clear(BLACK, 0.37)),
        ("floating background fresh", clear(tinted(0.15), 0.37)),
        ("floating border", clear(text, 0.12)),
        ("floating scroll_bar background", clear(toward(0.14), 0.37)),
        ("floating scroll_bar border", clear(toward(0.32), 0.37)),
        ("scroll_bar background", toward(0.06)),
        ("scroll_bar border", toward(0.16)),
        ("hollow border", clear(text, 0.12)),
        ("tab background", toward(0.1)),
        ("tab border", accent),
        ("tab inactive border", toward(0.18)),
        ("tab auto background", tinted(0.35)),
        ("tab auto inactive background", clear(tinted(0.35), 0.22)),
        ("drop_site background", clear(text, 0.02)),
        ("drop_site border", clear(text, 0.06)),
        ("code_default", text),
    ]
}
