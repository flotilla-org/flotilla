//! Reading a theme file. A line that can't be read is reported and left out;
//! the rest is used.
use kdl::{KdlDocument, KdlNode, KdlValue};

use crate::background::{Background, Fill, Glow, Moving, Part, Sidebar};
use crate::color::{self, Rgba};
use crate::{Shape, Side, Tabs};

/// What a line of a theme file has wrong with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub line: usize,
    pub message: String,
}

#[derive(Clone, Copy)]
pub(crate) struct Start {
    pub panel: Rgba,
    pub text: Rgba,
    pub accent: Rgba,
}

pub(crate) struct Palette {
    /// The colors the rest follow from. Without them, `colors` is all it has.
    pub start: Option<Start>,
    pub colors: Vec<(String, Rgba)>,
    pub behind: Behind,
}

/// A theme's background and its parts, or a palette's, which goes first.
#[derive(Default)]
pub(crate) struct Behind {
    pub background: Option<Background>,
    /// By Part::ALL's order.
    pub parts: [Option<Fill>; Part::ALL.len()],
}

pub(crate) struct Theme {
    pub name: String,
    /// The line it starts on.
    pub at: usize,
    pub based_on: Option<String>,
    pub palettes: Vec<(Side, Palette)>,
    pub glass: Option<String>,
    pub sidebar: Option<Sidebar>,
    pub behind: Behind,
    ground: Option<bool>,
    strip_wide: Option<bool>,
    tabs: Option<Tabs>,
    /// By MEASURES' order.
    measures: [Option<f32>; MEASURES.len()],
}

/// What `shape` measures, with the most each may be.
const MEASURES: [(&str, f32); 7] =
    [("corner", 2.0), ("gap", 1.0), ("border", 4.0), ("rounding", 1.0), ("row-padding", 1.0), ("section-padding", 2.0), ("controls", 1.0)];

/// The first answer to each, from the theme to what it is based on.
pub(crate) fn shape(line: &[&Theme]) -> Shape {
    let measure = |n: usize| line.iter().find_map(|theme| theme.measures[n]).unwrap_or(0.0);
    Shape {
        ground: line.iter().find_map(|theme| theme.ground).unwrap_or(false),
        strip_wide: line.iter().find_map(|theme| theme.strip_wide).unwrap_or(false),
        corner: measure(0),
        gap: measure(1),
        border: measure(2),
        rounding: measure(3),
        row_padding: measure(4),
        section_padding: measure(5),
        controls: measure(6),
        tabs: line.iter().find_map(|theme| theme.tabs).unwrap_or(Tabs::Body),
    }
}

/// `shape`'s line, as the measures are read.
pub(crate) fn shape_line(shape: &Shape) -> String {
    let measures = [shape.corner, shape.gap, shape.border, shape.rounding, shape.row_padding, shape.section_padding, shape.controls];
    let measures = MEASURES.iter().zip(measures).map(|((name, most), value)| format!(" {name}={:?}", value.clamp(0.0, *most)));
    format!("shape ground={} strip-wide={}{}", shape.ground, shape.strip_wide, measures.collect::<String>())
}

const GLOW: [(&str, f32); 3] = [("x", 1.0), ("y", 1.0), ("size", 2.0)];
const THROUGH: [(&str, f32); 2] = [("tint", 1.0), ("blur", 8.0)];

/// `background`'s lines, as they are read.
fn background_lines(background: &Background, indent: &str) -> String {
    match background {
        Background::Wash(glows) => {
            let glow = |glow: &Glow| {
                format!("{indent}    glow \"#{:08x}\" x={:?} y={:?} size={:?}\n", color::rgba(glow.color), glow.x, glow.y, glow.size)
            };
            format!("{indent}background \"wash\" {{\n{}{indent}}}\n", glows.iter().map(glow).collect::<String>())
        }
        Background::Picture(name) => format!("{indent}background \"picture\" {}\n", quoted(name)),
        Background::Moving(moving) => format!("{indent}background \"moving\" \"{}\"\n", moving.name()),
    }
}

/// The lines of a side's sidebar, parts and background.
pub(crate) fn behind_lines(sidebar: Sidebar, background: Option<&Background>, parts: &[Fill; Part::ALL.len()]) -> String {
    let mut text = format!("    sidebar \"{}\"\n", sidebar.name());
    for (part, fill) in Part::ALL.iter().zip(parts) {
        let name = part.name();
        match fill {
            Fill::Solid => {}
            Fill::Through { tint, blur } => text.push_str(&format!("    part \"{name}\" \"through\" tint={tint:?} blur={blur:?}\n")),
            Fill::Own(own) => text.push_str(&format!("    part \"{name}\" \"own\" {{\n{}    }}\n", background_lines(own, "        "))),
        }
    }
    text.extend(background.map(|background| background_lines(background, "    ")));
    text
}

/// `text` as KDL writes it.
pub(crate) fn quoted(text: &str) -> String {
    KdlValue::String(text.to_owned()).to_string()
}

struct Reader<'a> {
    text: &'a str,
    problems: Vec<Problem>,
}

pub(crate) fn read(text: &str) -> (Vec<Theme>, Vec<Problem>) {
    let mut reader = Reader { text, problems: Vec::new() };
    let document: KdlDocument = match text.parse() {
        Ok(document) => document,
        Err(error) => {
            let error: kdl::KdlError = error;
            reader.problem(error.span.offset(), format!("This isn't a theme file: {}.", error.kind));
            return (Vec::new(), reader.problems);
        }
    };
    let themes = document.nodes().iter().filter_map(|node| reader.theme(node)).collect();
    (themes, reader.problems)
}

fn first_text(node: &KdlNode) -> Option<&str> {
    node.entries().iter().find(|entry| entry.name().is_none())?.value().as_string()
}

fn number(value: &KdlValue) -> Option<f32> {
    let number = value.as_f64().or_else(|| value.as_i64().map(|n| n as f64))?;
    number.is_finite().then_some(number as f32)
}

impl Reader<'_> {
    fn line(&self, offset: usize) -> usize {
        self.text.as_bytes().iter().take(offset).filter(|byte| **byte == b'\n').count() + 1
    }

    fn problem(&mut self, offset: usize, message: String) {
        let line = self.line(offset);
        self.problems.push(Problem { line, message });
    }

    fn at(node: &KdlNode) -> usize {
        // A node's span takes in the space and comments before it.
        node.name().span().offset()
    }

    fn not_known(&mut self, node: &KdlNode, what: &str) {
        self.problem(Self::at(node), format!("This version has no \"{}\" {what}.", node.name().value()));
    }

    fn theme(&mut self, node: &KdlNode) -> Option<Theme> {
        if node.name().value() != "theme" {
            self.not_known(node, "outside a theme");
            return None;
        }
        let Some(name) = first_text(node).filter(|name| !name.trim().is_empty()) else {
            self.problem(Self::at(node), "A theme needs a name.".to_owned());
            return None;
        };
        let mut theme = Theme {
            name: name.to_owned(),
            at: self.line(Self::at(node)),
            based_on: node.get("based-on").and_then(|entry| entry.value().as_string()).map(str::to_owned),
            palettes: Vec::new(),
            glass: None,
            sidebar: None,
            behind: Behind::default(),
            ground: None,
            strip_wide: None,
            tabs: None,
            measures: [None; MEASURES.len()],
        };
        for line in node.children().map(KdlDocument::nodes).unwrap_or_default() {
            match line.name().value() {
                "palette" => self.palette(line, &mut theme),
                "shape" => self.shape(line, &mut theme),
                "tabs" => theme.tabs = self.one_of(line, &Tabs::ALL.map(|of| (of.name(), of)), "way to draw tabs").or(theme.tabs),
                "sidebar" => theme.sidebar = self.one_of(line, &Sidebar::ALL.map(|of| (of.name(), of)), "sidebar").or(theme.sidebar),
                "glass" => theme.glass = first_text(line).map(str::to_owned),
                _ if self.behind(line, &mut theme.behind) => {}
                _ => self.not_known(line, "in a theme"),
            }
        }
        Some(theme)
    }

    /// What a line's text names, of those there are. None, and reported as no
    /// `what`, for another.
    fn one_of<T: Copy>(&mut self, node: &KdlNode, known: &[(&str, T)], what: &str) -> Option<T> {
        let name = first_text(node).unwrap_or_default();
        let found = known.iter().find(|(known, _)| *known == name).map(|(_, of)| *of);
        if found.is_none() {
            let known: Vec<_> = known.iter().map(|(name, _)| *name).collect();
            self.problem(Self::at(node), format!("\"{name}\" is no {what}: use one of {}.", known.join(", ")));
        }
        found
    }

    /// The numbers of a line by `known`, each with the most it may be.
    fn numbers<const N: usize>(&mut self, node: &KdlNode, known: [(&str, f32); N]) -> [Option<f32>; N] {
        let mut found = [None; N];
        for entry in node.entries() {
            let Some(name) = entry.name().map(|name| name.value()) else { continue };
            let Some(n) = known.iter().position(|(known, _)| *known == name) else {
                self.problem(entry.span().offset(), format!("This version has no \"{name}\" in a {}.", node.name().value()));
                continue;
            };
            let most = known[n].1;
            found[n] = number(entry.value()).filter(|value| (0.0..=most).contains(value));
            if found[n].is_none() {
                self.problem(entry.span().offset(), format!("\"{name}\" is a number from 0 to {most}."));
            }
        }
        found
    }

    /// Reads a line about what is behind things. False for another.
    fn behind(&mut self, node: &KdlNode, behind: &mut Behind) -> bool {
        match node.name().value() {
            "background" => behind.background = self.background(node).or(behind.background.take()),
            "part" => self.part(node, behind),
            _ => return false,
        }
        true
    }

    fn background(&mut self, node: &KdlNode) -> Option<Background> {
        let texts: Vec<&str> = node.entries().iter().filter_map(|entry| entry.value().as_string()).collect();
        let name = texts.get(1).copied().unwrap_or_default();
        match self.one_of(node, &["wash", "picture", "moving"].map(|kind| (kind, kind)), "background")? {
            "wash" => {
                let lines = node.children().map(KdlDocument::nodes).unwrap_or_default();
                let glows: Vec<Glow> = lines.iter().filter_map(|line| self.glow(line)).collect();
                if glows.is_empty() {
                    self.problem(Self::at(node), "A wash needs a glow.".to_owned());
                }
                (!glows.is_empty()).then_some(Background::Wash(glows))
            }
            "picture" => {
                // Nothing of a theme's reaches outside the folder it is in.
                let beside = !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\', ':']);
                if !beside {
                    self.problem(Self::at(node), "A picture is the name of a file beside the theme's.".to_owned());
                }
                beside.then(|| Background::Picture(name.to_owned()))
            }
            _ => {
                let found = Moving::ALL.into_iter().find(|moving| moving.name() == name);
                if found.is_none() {
                    let known = Moving::ALL.map(Moving::name).join(", ");
                    self.problem(Self::at(node), format!("\"{name}\" is no moving background: use one of {known}."));
                }
                found.map(Background::Moving)
            }
        }
    }

    fn glow(&mut self, node: &KdlNode) -> Option<Glow> {
        if node.name().value() != "glow" {
            self.not_known(node, "in a wash");
            return None;
        }
        let Some(color) = first_text(node).and_then(color::parse) else {
            self.problem(Self::at(node), "\"glow\" needs a color, as \"#rrggbb\" or \"#rrggbbaa\".".to_owned());
            return None;
        };
        let [x, y, size] = self.numbers(node, GLOW);
        Some(Glow { color: color::linear(color), x: x.unwrap_or(0.5), y: y.unwrap_or(0.5), size: size.unwrap_or(0.5) })
    }

    fn part(&mut self, node: &KdlNode, behind: &mut Behind) {
        let Some(part) = self.one_of(node, &Part::ALL.map(|of| (of.name(), of)), "part") else { return };
        let texts: Vec<&str> = node.entries().iter().filter_map(|entry| entry.value().as_string()).collect();
        let lines = node.children().map(KdlDocument::nodes).unwrap_or_default();
        let fill = match texts.get(1).copied().unwrap_or_default() {
            "solid" => Fill::Solid,
            "through" => {
                let [tint, blur] = self.numbers(node, THROUGH);
                Fill::Through { tint: tint.unwrap_or(0.0), blur: blur.unwrap_or(0.0) }
            }
            "own" => {
                let mut own = Behind::default();
                for line in lines {
                    if line.name().value() != "background" {
                        self.not_known(line, "in a part");
                        continue;
                    }
                    self.behind(line, &mut own);
                }
                let Some(background) = own.background else {
                    return self.problem(Self::at(node), format!("A \"{}\" of its own needs a background.", part.name()));
                };
                Fill::Own(background)
            }
            other => return self.problem(Self::at(node), format!("A part is solid, through or own, not \"{other}\".")),
        };
        behind.parts[part as usize] = Some(fill);
    }

    fn palette(&mut self, node: &KdlNode, theme: &mut Theme) {
        let side = match first_text(node) {
            Some("dark") => Side::Dark,
            Some("light") => Side::Light,
            _ => return self.problem(Self::at(node), "A palette is \"dark\" or \"light\".".to_owned()),
        };
        let (mut panel, mut text, mut accent, mut colors) = (None, None, None, Vec::new());
        let mut behind = Behind::default();
        for line in node.children().map(KdlDocument::nodes).unwrap_or_default() {
            if self.behind(line, &mut behind) {
                continue;
            }
            let name = line.name().value();
            let texts: Vec<&str> = line.entries().iter().filter_map(|entry| entry.value().as_string()).collect();
            let value = texts.last().and_then(|text| color::parse(text));
            let slot = match name {
                "panel" => &mut panel,
                "text" => &mut text,
                "accent" => &mut accent,
                "ground" | "color" => &mut None,
                _ => {
                    self.not_known(line, "in a palette");
                    continue;
                }
            };
            let Some(value) = value else {
                self.problem(Self::at(line), format!("\"{name}\" needs a color, as \"#rrggbb\" or \"#rrggbbaa\"."));
                continue;
            };
            *slot = Some(value);
            match (name, texts.as_slice()) {
                ("ground", _) => colors.push(("ground background".to_owned(), value)),
                ("color", [tags, _]) => colors.push(((*tags).to_owned(), value)),
                ("color", _) => self.problem(Self::at(line), "\"color\" needs what it is for, then the color.".to_owned()),
                _ => {}
            }
        }
        let start = match (panel, text, accent) {
            (Some(panel), Some(text), Some(accent)) => Some(Start { panel, text, accent }),
            (None, None, None) if colors.iter().any(|(tags, _)| tags == "background") => None,
            _ => return self.problem(Self::at(node), "A palette needs a panel, a text and an accent color.".to_owned()),
        };
        theme.palettes.retain(|(of, _)| *of != side);
        theme.palettes.push((side, Palette { start, colors, behind }));
    }

    fn shape(&mut self, node: &KdlNode, theme: &mut Theme) {
        for entry in node.entries() {
            let name = entry.name().map(|name| name.value()).unwrap_or_default();
            let switch = match name {
                "ground" => Some(&mut theme.ground),
                "strip-wide" => Some(&mut theme.strip_wide),
                _ => None,
            };
            if let Some(switch) = switch {
                match entry.value().as_bool() {
                    Some(on) => *switch = Some(on),
                    None => self.problem(entry.span().offset(), format!("\"{name}\" is true or false.")),
                }
                continue;
            }
            let Some(n) = MEASURES.iter().position(|(known, _)| *known == name) else {
                self.problem(entry.span().offset(), format!("This version has no \"{name}\" in a shape."));
                continue;
            };
            let most = MEASURES[n].1;
            match number(entry.value()).filter(|value| (0.0..=most).contains(value)) {
                Some(value) => theme.measures[n] = Some(value),
                None => self.problem(entry.span().offset(), format!("\"{name}\" is a number from 0 to {most}.")),
            }
        }
    }
}
