//! Themes: how an interface looks, as KDL files, and the finished colors and
//! measures a client draws from. README.md has the format.
//!
//! A theme says how things look, never what they mean, and holds no rules for
//! drawing. A client asks [`Themes::resolve`] by name and draws what it gets.
mod background;
mod color;
mod file;

pub use background::{Background, Fill, Glow, Moving, Part, READABLE, Seen, Sidebar, contrast, tint};
pub use color::{Linear, Rgba, linear, luminance, parse, rgba};
pub use file::Problem;
use file::{Behind, Palette, Theme};

use std::array;

/// The themes that come with the crate. The first is the default: it answers
/// what another leaves out.
const BUILT_IN: &[(&str, &str)] = &[
    ("default.kdl", include_str!("../themes/default.kdl")),
    ("solarized.kdl", include_str!("../themes/solarized.kdl")),
    ("far-manager.kdl", include_str!("../themes/far-manager.kdl")),
];

/// The tags of the colors every other one is worked out from: a palette's
/// panel, text and accent.
pub const STARTS: [&str; 3] = ["background", "text", "focus border"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Dark,
    Light,
}

impl Side {
    fn label(self) -> &'static str {
        match self {
            Side::Dark => "Dark",
            Side::Light => "Light",
        }
    }
}

/// How the selected tab stands out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tabs {
    /// It opens into its panel.
    Body,
    /// An underline in the accent.
    Line,
    /// Raised, as a segmented control.
    Segmented,
    /// A soft fill.
    Pill,
}

impl Tabs {
    pub const ALL: [Tabs; 4] = [Tabs::Body, Tabs::Line, Tabs::Segmented, Tabs::Pill];
    pub fn name(self) -> &'static str {
        match self {
            Tabs::Body => "body",
            Tabs::Line => "line",
            Tabs::Segmented => "segmented",
            Tabs::Pill => "pill",
        }
    }
}

/// The window's shape. Lengths are in ems of the text, but for `border`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    /// Panels lie on a ground of their own color, with no line between.
    pub ground: bool,
    /// How far a panel's corners are rounded.
    pub corner: f32,
    pub gap: f32,
    /// In pixels.
    pub border: f32,
    /// How rounded small things are, from 0 to 1.
    pub rounding: f32,
    pub row_padding: f32,
    pub section_padding: f32,
    /// How strongly a small control beside something is drawn while the
    /// pointer is elsewhere, from 0, not at all, to 1.
    pub controls: f32,
    /// A strip of icons beside the work says what each is, until a person
    /// narrows it.
    pub strip_wide: bool,
    pub tabs: Tabs,
}

/// A color, and the tags of what it is for. What is drawn takes the color with
/// the most tags of its own, so a color for `background` is also `tab
/// background` where a theme has none for that.
#[derive(Clone, Debug, PartialEq)]
pub struct Color {
    /// With a space between them.
    pub tags: String,
    pub linear: Linear,
}

/// One side of a theme, finished.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    /// Of two with the same tags, the first counts.
    pub colors: Vec<Color>,
    pub shape: Shape,
    /// How floating surfaces are drawn; empty for the client's own choice.
    pub glass: String,
    pub sidebar: Sidebar,
    /// What is behind the window; None for the ground alone.
    pub background: Option<Background>,
    /// What each part is made of, by Part::ALL's order.
    pub parts: [Fill; Part::ALL.len()],
}

/// A theme's side, as a list names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    /// `Solarized (Light)`, or the theme's name alone where it has one side.
    pub label: String,
    /// `solarized_light`: what other programs and saved files call it.
    pub code: String,
    /// It comes with the crate, so every device has it.
    pub built_in: bool,
}

struct File {
    name: String,
    text: String,
    built_in: bool,
    themes: Vec<Theme>,
    problems: Vec<Problem>,
}

/// The themes there are: the built-in ones, then those of a person's files.
pub struct Themes {
    files: Vec<File>,
    generation: u64,
}

impl Default for Themes {
    fn default() -> Self {
        let files = BUILT_IN.iter().map(|(name, text)| File::read(name, text, true)).collect();
        Self { files, generation: 0 }
    }
}

impl File {
    fn read(name: &str, text: &str, built_in: bool) -> Self {
        let (themes, problems) = file::read(text);
        Self { name: name.to_owned(), text: text.to_owned(), built_in, themes, problems }
    }
}

/// What other programs, saved files and a theme's own file call it by.
pub fn code_of(label: &str) -> String {
    let words = label.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty());
    words.map(str::to_lowercase).collect::<Vec<_>>().join("_")
}

/// The name of the file a theme called `name` is saved in.
pub fn file_of(name: &str) -> String {
    format!("{}.kdl", code_of(name))
}

impl Themes {
    /// Reads a person's files, each by its name, in place of those there were.
    /// False where they are the same ones. A theme can't have the name of one
    /// before it, so none replaces a built-in one.
    pub fn set_files(&mut self, files: &[(&str, &str)]) -> bool {
        let own = || self.files.iter().filter(|file| !file.built_in);
        if own().map(|file| (file.name.as_str(), file.text.as_str())).eq(files.iter().copied()) {
            return false;
        }
        self.files.retain(|file| file.built_in);
        for (name, text) in files {
            let mut file = File::read(name, text, false);
            let mut taken: Vec<String> = self.themes().map(|(_, theme)| code_of(&theme.name)).collect();
            file.themes.retain(|theme| {
                let code = code_of(&theme.name);
                let free = !taken.contains(&code);
                if free {
                    taken.push(code);
                } else {
                    file.problems.push(Problem { line: theme.at, message: format!("There is already a theme \"{}\".", theme.name) });
                }
                free
            });
            self.files.push(file);
        }
        self.generation += 1;
        true
    }

    /// Moves when a file does.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn themes(&self) -> impl Iterator<Item = (&File, &Theme)> {
        self.files.iter().flat_map(|file| file.themes.iter().map(move |theme| (file, theme)))
    }

    /// Every side of every theme, in the order lists show them.
    pub fn names(&self) -> impl Iterator<Item = Name> {
        self.themes().flat_map(|(file, theme)| {
            let sides = self.sides(theme).into_iter();
            sides.map(|(label, ..)| Name { code: code_of(&label), label, built_in: file.built_in })
        })
    }

    /// The name of the side that `name`, its label or its code, is for.
    pub fn named(&self, name: &str) -> Option<Name> {
        self.names().find(|known| known.label == name || known.code == name)
    }

    /// The default theme on the side a name says, for one no theme has.
    pub fn instead_of(&self, name: &str) -> Name {
        let light = code_of(name).ends_with("_light");
        let mut sides = self.names();
        let (dark, other) = (sides.next(), sides.next());
        let pick = if light { other } else { dark };
        pick.expect("the default theme has two sides")
    }

    /// A theme, then those it is based on; and whether it is based on itself.
    fn line<'a>(&'a self, theme: &'a Theme) -> (Vec<&'a Theme>, bool) {
        let mut line = vec![theme];
        let mut round = false;
        while let Some(base) = line.last().and_then(|theme| self.based_on(theme)) {
            round = line.iter().any(|seen| std::ptr::eq(*seen, base));
            if round {
                break;
            }
            line.push(base);
        }
        (line, round)
    }

    /// The same, and then the default theme, which answers what they don't.
    fn full_line<'a>(&'a self, theme: &'a Theme) -> Vec<&'a Theme> {
        let (mut line, _) = self.line(theme);
        let default = self.default_theme();
        if !line.iter().any(|seen| std::ptr::eq(*seen, default)) {
            line.push(default);
        }
        line
    }

    fn based_on(&self, theme: &Theme) -> Option<&Theme> {
        let base = theme.based_on.as_deref()?;
        self.themes().map(|(_, theme)| theme).find(|theme| theme.name == base)
    }

    fn default_theme(&self) -> &Theme {
        &self.files[0].themes[0]
    }

    /// A theme's sides, each with its label: its own palettes, else those of
    /// what it is based on.
    fn sides<'a>(&'a self, theme: &'a Theme) -> Vec<(String, Side, &'a Palette)> {
        let from = self.full_line(theme).into_iter().find(|theme| !theme.palettes.is_empty());
        let palettes = from.map(|theme| theme.palettes.as_slice()).unwrap_or_default();
        let label = |side: Side| if palettes.len() == 1 { theme.name.clone() } else { format!("{} ({})", theme.name, side.label()) };
        palettes.iter().map(|(side, palette)| (label(*side), *side, palette)).collect()
    }

    /// A theme's side by its label or its code, with a person's own `colors`
    /// over it. None where there is no such theme.
    pub fn resolve(&self, name: &str, colors: &[(&str, Rgba)]) -> Option<Resolved> {
        let label = self.named(name)?.label;
        let (theme, side, palette) = self.themes().find_map(|(_, theme)| {
            let mut sides = self.sides(theme).into_iter();
            sides.find(|(own, ..)| *own == label).map(|(_, side, palette)| (theme, side, palette))
        })?;

        let mut found: Vec<Color> = Vec::new();
        let mut add = |tags: &str, linear: Linear| {
            found.push(Color { tags: tags.to_owned(), linear });
        };
        colors.iter().for_each(|(tags, value)| add(tags, linear(*value)));
        let starts = palette.starts();
        let own = with_own(starts, colors);
        if palette.start.is_none() {
            // Its colors are a list, of which those that follow from one a
            // person changed follow it.
            let (was, now) = (follow(starts), follow(own));
            was.iter().zip(&now).filter(|(was, now)| was != now).for_each(|(_, (tags, color))| add(tags, *color));
        }
        palette.colors.iter().for_each(|(tags, value)| add(tags, linear(*value)));
        if palette.start.is_some() {
            let has = |tags: &str| palette.colors.iter().any(|(own, _)| same_tags(own, tags));
            let follow = follow(own);
            follow.iter().filter(|(tags, _)| !has(tags)).for_each(|(tags, color)| add(tags, *color));
            // Nothing of its own follows for the rest: those of its side of
            // the default theme, whose tags mean the same.
            let default = &self.default_theme().palettes;
            let default = default.iter().find(|(of, _)| *of == side).map(|(_, palette)| &palette.colors);
            let rest = default.into_iter().flatten();
            let rest = rest.filter(|(tags, _)| !has(tags) && !follow.iter().any(|(own, _)| same_tags(own, tags)));
            rest.for_each(|(tags, value)| add(tags, linear(*value)));
        }

        let of = |tags: &str| found.iter().find(|color| color.tags == tags).map(|color| color.linear);
        let given = of("ground background");
        let made = || Some(color::ground(of("background")?, of("text").unwrap_or([0.0; 4])));
        // The title bar is on the ground too, whatever else it has for itself.
        if let Some(ground) = given.or_else(made) {
            if given.is_none() {
                found.push(Color { tags: "ground background".to_owned(), linear: ground });
            }
            found.push(Color { tags: "ground menu_bar background".to_owned(), linear: ground });
        }

        let line = self.full_line(theme);
        let glass = line.iter().find_map(|theme| theme.glass.clone()).unwrap_or_default();
        // Not the default's where it isn't named: a theme written before there
        // were backgrounds keeps its look.
        let (named, _) = self.line(theme);
        let behind: Vec<&Behind> = named.iter().flat_map(|theme| theme.behind(side)).collect();
        let part = |n: usize| behind.iter().find_map(|behind| behind.parts[n].clone()).unwrap_or_default();
        Some(Resolved {
            colors: found,
            shape: file::shape(&line),
            glass,
            sidebar: named.iter().find_map(|theme| theme.sidebar).unwrap_or_default(),
            background: behind.iter().find_map(|behind| behind.background.clone()),
            parts: array::from_fn(part),
        })
    }

    /// Whether a new theme can be called `name`: no theme is, nor the file it
    /// would be saved in ([`file_of`]), whatever that holds.
    pub fn is_free(&self, name: &str) -> bool {
        let (code, file) = (code_of(name), file_of(name));
        // A Mac or Windows takes names that differ only in case as one.
        let has_file = self.files.iter().any(|own| !own.built_in && own.name.to_lowercase() == file);
        !code.is_empty() && !has_file && !self.themes().any(|(_, theme)| code_of(&theme.name) == code)
    }

    /// A file with one theme, `new`: the side `name` with a person's own
    /// `colors` over it, in `shape`. None where there is no such side.
    pub fn write(&self, new: &str, name: &str, colors: &[(&str, Rgba)], shape: &Shape) -> Option<String> {
        let label = self.named(name)?.label;
        let (side, palette) = self.themes().find_map(|(_, theme)| {
            let mut sides = self.sides(theme).into_iter();
            sides.find(|(own, ..)| *own == label).map(|(_, side, palette)| (side, palette))
        })?;
        let resolved = self.resolve(name, colors)?;
        let mut text = format!("theme {} {{\n    palette \"{}\" {{\n", file::quoted(new), side.label().to_lowercase());
        let is_start = |tags: &str| palette.start.is_some() && STARTS.iter().any(|start| same_tags(start, tags));
        if palette.start.is_some() {
            let starts = with_own(palette.starts(), colors);
            for (word, value) in ["panel", "text", "accent"].into_iter().zip(starts) {
                text.push_str(&format!("        {word} \"#{value:08x}\"\n"));
            }
        }
        let own = colors.iter().map(|(tags, value)| (*tags, *value));
        let listed: Vec<(&str, Rgba)> = match palette.start {
            // The rest follow from the start again.
            Some(_) => own.chain(palette.colors.iter().map(|(tags, value)| (tags.as_str(), *value))).collect(),
            // What the panels lie on is worked out again, unless it is given.
            None => {
                let given = |tags: &str| {
                    palette.colors.iter().map(|(tags, _)| tags.as_str()).chain(own.clone().map(|(tags, _)| tags)).any(|own| own == tags)
                };
                let made = |tags: &str| tags == "ground menu_bar background" || (tags == "ground background" && !given(tags));
                resolved
                    .colors
                    .iter()
                    .filter(|color| !made(&color.tags))
                    .map(|color| (color.tags.as_str(), color::rgba(color.linear)))
                    .collect()
            }
        };
        for (n, (tags, value)) in listed.iter().enumerate() {
            if !is_start(tags) && !listed[..n].iter().any(|(earlier, _)| same_tags(earlier, tags)) {
                text.push_str(&format!("        color {} \"#{value:08x}\"\n", file::quoted(tags)));
            }
        }
        text.push_str(&format!("    }}\n    {}\n    tabs \"{}\"\n", file::shape_line(shape), shape.tabs.name()));
        if !resolved.glass.is_empty() {
            text.push_str(&format!("    glass {}\n", file::quoted(&resolved.glass)));
        }
        text.push_str(&file::behind_lines(resolved.sidebar, resolved.background.as_ref(), &resolved.parts));
        text.push_str("}\n");
        Some(text)
    }

    /// What is wrong in a person's files, each with its file's name.
    pub fn problems(&self) -> impl Iterator<Item = (&str, Problem)> {
        self.files.iter().flat_map(move |file| {
            let bases = file.themes.iter().filter_map(move |theme| {
                let base = theme.based_on.as_deref()?;
                let message = match self.based_on(theme) {
                    None => format!("\"{}\" is based on \"{base}\", which is no theme.", theme.name),
                    Some(_) if self.line(theme).1 => format!("\"{}\" is based on itself, by way of \"{base}\".", theme.name),
                    Some(_) => return None,
                };
                Some(Problem { line: theme.at, message })
            });
            file.problems.iter().cloned().chain(bases).map(|problem| (file.name.as_str(), problem))
        })
    }
}

impl Theme {
    /// What it says is behind things on `side`: its palette's first.
    fn behind(&self, side: Side) -> impl Iterator<Item = &Behind> {
        let palette = self.palettes.iter().find(|(of, _)| *of == side).map(|(_, palette)| &palette.behind);
        palette.into_iter().chain([&self.behind])
    }
}

impl Palette {
    /// The colors by STARTS: what the rest follow from, or in a list of
    /// colors those that would have been it.
    fn starts(&self) -> [Rgba; 3] {
        if let Some(start) = self.start {
            return [start.panel, start.text, start.accent];
        }
        STARTS.map(|start| self.colors.iter().find(|(tags, _)| same_tags(tags, start)).map_or(0xff, |(_, value)| *value))
    }
}

/// `starts`, with those of a person's own `colors` in place of them.
fn with_own(mut starts: [Rgba; 3], colors: &[(&str, Rgba)]) -> [Rgba; 3] {
    for (tags, start) in STARTS.iter().zip(&mut starts) {
        *start = colors.iter().find(|(own, _)| same_tags(own, tags)).map_or(*start, |(_, value)| *value);
    }
    starts
}

fn follow(starts: [Rgba; 3]) -> Vec<(&'static str, Linear)> {
    let [panel, text, accent] = starts.map(linear);
    color::follow(panel, text, accent)
}

/// Whether two colors are for the same things, in whatever order they say so.
pub fn same_tags(a: &str, b: &str) -> bool {
    let sorted = |tags: &str| {
        let mut tags: Vec<_> = tags.split_whitespace().map(str::to_owned).collect();
        tags.sort_unstable();
        tags
    };
    a == b || sorted(a) == sorted(b)
}
