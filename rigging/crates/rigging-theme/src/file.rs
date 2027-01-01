//! Reading a theme file. A line that can't be read is reported and left out;
//! the rest is used.
use kdl::{KdlDocument, KdlNode, KdlValue};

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
}

pub(crate) struct Theme {
    pub name: String,
    /// The line it starts on.
    pub at: usize,
    pub based_on: Option<String>,
    pub palettes: Vec<(Side, Palette)>,
    pub glass: Option<String>,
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
            ground: None,
            strip_wide: None,
            tabs: None,
            measures: [None; MEASURES.len()],
        };
        for line in node.children().map(KdlDocument::nodes).unwrap_or_default() {
            match line.name().value() {
                "palette" => self.palette(line, &mut theme),
                "shape" => self.shape(line, &mut theme),
                "tabs" => {
                    let style = first_text(line).unwrap_or_default();
                    theme.tabs = Tabs::ALL.into_iter().find(|tabs| tabs.name() == style).or(theme.tabs);
                    if theme.tabs.is_none_or(|tabs| tabs.name() != style) {
                        let known = Tabs::ALL.map(Tabs::name).join(", ");
                        self.problem(Self::at(line), format!("\"{style}\" is no way to draw tabs: use one of {known}."));
                    }
                }
                "glass" => theme.glass = first_text(line).map(str::to_owned),
                _ => self.not_known(line, "in a theme"),
            }
        }
        Some(theme)
    }

    fn palette(&mut self, node: &KdlNode, theme: &mut Theme) {
        let side = match first_text(node) {
            Some("dark") => Side::Dark,
            Some("light") => Side::Light,
            _ => return self.problem(Self::at(node), "A palette is \"dark\" or \"light\".".to_owned()),
        };
        let (mut panel, mut text, mut accent, mut colors) = (None, None, None, Vec::new());
        for line in node.children().map(KdlDocument::nodes).unwrap_or_default() {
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
        theme.palettes.push((side, Palette { start, colors }));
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
