//! The default chart palette: the colours a host's theme starts from for
//! each semantic Paint, so a series is the same hue in every adapter. The
//! chart core never sees a colour; a host copies these into its theme,
//! where they can be overridden.
//!
//! Series and category colours are Okabe-Ito with yellow and black left
//! out, the dark column lightened to reach 3:1 on a dark background; level
//! colours differ in lightness as well as hue. From the styling research
//! (`docs/research/06-charts-styling.md` on `research/charts-styling`).

/// An sRGB colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// `#rrggbb`, upper case.
    pub fn hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.0, self.1, self.2)
    }

    /// A colour written `#rrggbb` (either case); `None` for anything else.
    pub fn parse(text: &str) -> Option<Rgb> {
        let hex = text.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        Some(Rgb(byte(0)?, byte(2)?, byte(4)?))
    }
}

/// A colour a schema or a Chart Spec declares, for light and dark themes:
/// a domain's own colour (a label's, a provider's brand), which reaches
/// hosts as it is rather than as a semantic Paint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color {
    pub light: Rgb,
    pub dark: Rgb,
}

impl Color {
    /// One colour in both themes.
    pub fn both(rgb: Rgb) -> Color {
        Color {
            light: rgb,
            dark: rgb,
        }
    }

    /// `#rrggbb`, the same in both themes; `None` for anything else.
    pub fn parse(text: &str) -> Option<Color> {
        Rgb::parse(text).map(Color::both)
    }

    /// A light and a dark `#rrggbb`; `None` unless both are colours.
    pub fn pair(light: &str, dark: &str) -> Option<Color> {
        Some(Color {
            light: Rgb::parse(light)?,
            dark: Rgb::parse(dark)?,
        })
    }
}

/// One of the 16 ANSI colours, for a terminal without RGB. Chosen by hand
/// for each swatch, as the nearest RGB match would merge chart colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ansi16 {
    Black,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    Gray,
    DarkGray,
    LightRed,
    LightGreen,
    LightYellow,
    LightBlue,
    LightMagenta,
    LightCyan,
    White,
}

/// A colour in each of the three forms a host draws in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Swatch {
    pub light: Rgb,
    pub dark: Rgb,
    pub ansi: Ansi16,
}

/// The series and category colours, by index modulo six: blue, orange,
/// bluish green, reddish purple, vermilion and sky blue.
pub const SERIES: [Swatch; 6] = [
    Swatch {
        light: Rgb(0x00, 0x72, 0xB2),
        dark: Rgb(0x3D, 0x8F, 0xD1),
        ansi: Ansi16::Blue,
    },
    Swatch {
        light: Rgb(0xE6, 0x9F, 0x00),
        dark: Rgb(0xE6, 0x9F, 0x00),
        ansi: Ansi16::Yellow,
    },
    Swatch {
        light: Rgb(0x00, 0x9E, 0x73),
        dark: Rgb(0x1A, 0xAF, 0x84),
        ansi: Ansi16::Green,
    },
    Swatch {
        light: Rgb(0xCC, 0x79, 0xA7),
        dark: Rgb(0xD9, 0x8C, 0xB8),
        ansi: Ansi16::Magenta,
    },
    Swatch {
        light: Rgb(0xD5, 0x5E, 0x00),
        dark: Rgb(0xE8, 0x74, 0x3B),
        ansi: Ansi16::Red,
    },
    Swatch {
        light: Rgb(0x56, 0xB4, 0xE9),
        dark: Rgb(0x8C, 0xCB, 0xF2),
        ansi: Ansi16::Cyan,
    },
];

/// The colour of series or category `index`: the six cycle.
pub fn series(index: usize) -> Swatch {
    SERIES[index % SERIES.len()]
}

/// A semantic level, as thresholds and categories name one: never a
/// colour until a host's theme makes it one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Level {
    Ok,
    Warn,
    Critical,
    Neutral,
}

impl Level {
    pub const ALL: [Level; 4] = [Level::Ok, Level::Warn, Level::Critical, Level::Neutral];

    /// The level a schema names: `ok`, `warn`, `critical` or `neutral`.
    pub fn from_name(name: &str) -> Option<Level> {
        Level::ALL.into_iter().find(|l| l.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Critical => "critical",
            Level::Neutral => "neutral",
        }
    }

    /// The level's default colour.
    pub fn swatch(self) -> Swatch {
        match self {
            Level::Ok => Swatch {
                light: Rgb(0x00, 0x87, 0x6C),
                dark: Rgb(0x2D, 0xBE, 0x8C),
                ansi: Ansi16::Green,
            },
            Level::Warn => Swatch {
                light: Rgb(0xE8, 0xA3, 0x17),
                dark: Rgb(0xF2, 0xC1, 0x4E),
                ansi: Ansi16::Yellow,
            },
            Level::Critical => Swatch {
                light: Rgb(0xD9, 0x3A, 0x2B),
                dark: Rgb(0xFF, 0x6B, 0x5B),
                ansi: Ansi16::Red,
            },
            Level::Neutral => Swatch {
                light: Rgb(0x98, 0xA2, 0xB3),
                dark: Rgb(0x7F, 0x87, 0x96),
                ansi: Ansi16::DarkGray,
            },
        }
    }
}
