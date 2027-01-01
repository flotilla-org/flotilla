//! What is behind a window's parts, which of them let it show, and how much
//! they may. README.md has the lines.
use crate::color::{Linear, luminance};

/// A soft light on the theme's ground: full at its middle, and nothing `size`
/// away, where `a = clamp(1 - d²)²` is what there is of it in between. Lights
/// are blended in order, in linear light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glow {
    pub color: Linear,
    /// Its middle, from 0 to 1 across what it is behind.
    pub x: f32,
    pub y: f32,
    /// As a share of the longer side.
    pub size: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moving {
    Garden,
    Eddy,
    Spool,
    Vesper,
    Copper,
}

impl Moving {
    pub const ALL: [Moving; 5] = [Moving::Garden, Moving::Eddy, Moving::Spool, Moving::Vesper, Moving::Copper];
    pub fn name(self) -> &'static str {
        match self {
            Moving::Garden => "garden",
            Moving::Eddy => "eddy",
            Moving::Spool => "spool",
            Moving::Vesper => "vesper",
            Moving::Copper => "copper",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Background {
    Wash(Vec<Glow>),
    /// The name of a file beside the theme's.
    Picture(String),
    Moving(Moving),
}

impl Background {
    /// The darkest and brightest it gets on `ground`. None where only the
    /// client, which draws it, can tell.
    pub fn seen(&self, ground: Linear) -> Option<Seen> {
        let Background::Wash(glows) = self else { return None };
        // Each light is a blend toward its color, so no point is past them all.
        Some(Seen::of(glows.iter().map(|glow| glow.color).chain([ground])))
    }
}

/// The parts of a window a theme can treat each in its own way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Sidebar,
    ToolStrip,
    Panel,
    Card,
    MessageBox,
    EmptyPanel,
}

impl Part {
    pub const ALL: [Part; 6] = [Part::Sidebar, Part::ToolStrip, Part::Panel, Part::Card, Part::MessageBox, Part::EmptyPanel];
    pub fn name(self) -> &'static str {
        match self {
            Part::Sidebar => "sidebar",
            Part::ToolStrip => "tool strip",
            Part::Panel => "panel",
            Part::Card => "card",
            Part::MessageBox => "message box",
            Part::EmptyPanel => "empty panel",
        }
    }
}

/// What a part is made of.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Fill {
    /// It hides what is behind it.
    #[default]
    Solid,
    /// The window's background shows, blurred by `blur` ems, under `tint` of
    /// the part's own color: what the theme asks for, which [`tint`] may raise.
    Through { tint: f32, blur: f32 },
    /// It has one of its own.
    Own(Background),
}

/// Where the sidebar has boxes, edges and shadows. What they are made of is
/// its [`Fill`], and their corners and gaps are the shape's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sidebar {
    /// Lines between its sections.
    #[default]
    Flat,
    /// No box: its rows are on the background.
    Background,
    /// Each section is a panel.
    Cards,
    /// One pane, with an edge and a shadow.
    Floating,
}

impl Sidebar {
    pub const ALL: [Sidebar; 4] = [Sidebar::Flat, Sidebar::Background, Sidebar::Cards, Sidebar::Floating];
    pub fn name(self) -> &'static str {
        match self {
            Sidebar::Flat => "flat",
            Sidebar::Background => "background",
            Sidebar::Cards => "cards",
            Sidebar::Floating => "floating",
        }
    }
}

/// The luminance of the darkest and the brightest of what is behind a part.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seen {
    pub darkest: f32,
    pub brightest: f32,
}

impl Seen {
    /// For a picture nobody has measured.
    pub const ANYTHING: Seen = Seen { darkest: 0.0, brightest: 1.0 };

    pub fn of(colors: impl Iterator<Item = Linear>) -> Seen {
        let nothing = Seen { darkest: 1.0, brightest: 0.0 };
        colors.map(luminance).fold(nothing, |seen, light| Seen { darkest: seen.darkest.min(light), brightest: seen.brightest.max(light) })
    }
}

/// The least contrast text may have, as WCAG measures it.
pub const READABLE: f32 = 4.5;

pub fn contrast(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// How much of a part's own color, `over`, has to lie over what is behind it:
/// `asked`, or as much more as keeps each of `texts` readable over both ends of
/// `behind`. Text that isn't even on `over` alone is to lose nothing.
pub fn tint(asked: f32, over: Linear, texts: &[Linear], behind: Seen) -> f32 {
    let own = luminance(over);
    let least = texts.iter().map(|text| {
        let text = luminance(*text);
        let goal = contrast(text, own).min(READABLE);
        // The luminance a light text needs its background to stay under, or a
        // dark one over. A blend's is a straight line from one end to the other.
        let (end, limit) = match text > own {
            true => (behind.brightest, (text + 0.05) / goal - 0.05),
            false => (behind.darkest, (text + 0.05) * goal - 0.05),
        };
        let past = if text > own { end > limit } else { end < limit };
        if past { ((end - limit) / (end - own)).clamp(0.0, 1.0) } else { 0.0 }
    });
    least.fold(asked.clamp(0.0, 1.0), f32::max)
}
