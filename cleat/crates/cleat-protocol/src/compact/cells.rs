//! Rows as runs of cells, and the table of styles that the runs refer to.

use std::{collections::HashMap, fmt};

use flotilla_cbor::Bytes;
use serde::{
    de::{Error as _, SeqAccess, Visitor},
    ser::SerializeSeq,
    Deserialize, Deserializer, Serialize, Serializer,
};

use crate::provider::{
    TerminalCellFlags, TerminalCellWidth, TerminalRenderCell, TerminalRenderRow, TerminalRenderStyle, TerminalRgb, TerminalStyleColor,
    TerminalStyleColorTag,
};

/// How many styles beyond those of the message being written the table keeps.
const SPARE_STYLES: usize = 512;

/// `[row, bits, semantic prompt, runs]`
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Row(u16, u8, u32, Vec<Run>);

/// `[style, cells, ? width]`
#[derive(Clone, Debug, PartialEq)]
struct Run {
    style: u32,
    cells: Cells,
    width: Width,
}

#[derive(Clone, Debug, PartialEq)]
enum Cells {
    /// So many cells with nothing in them.
    Empty(u32),
    /// A cell for each scalar.
    Text(String),
    Clusters(Vec<Cluster>),
}

/// What one cell holds.
#[derive(Clone, Debug, PartialEq)]
enum Cluster {
    Text(String),
    /// Numbers that are not all Unicode scalars.
    Raw(Vec<u32>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Width {
    Narrow = 0,
    /// Each a wide cell and the empty one it covers.
    Pairs = 1,
    Wide = 2,
    SpacerTail = 3,
    SpacerHead = 4,
}

impl Width {
    fn of(width: TerminalCellWidth) -> Self {
        match width {
            TerminalCellWidth::Narrow => Self::Narrow,
            TerminalCellWidth::Wide => Self::Wide,
            TerminalCellWidth::SpacerTail => Self::SpacerTail,
            TerminalCellWidth::SpacerHead => Self::SpacerHead,
        }
    }

    fn cell(self) -> TerminalCellWidth {
        match self {
            Self::Narrow => TerminalCellWidth::Narrow,
            Self::Pairs | Self::Wide => TerminalCellWidth::Wide,
            Self::SpacerTail => TerminalCellWidth::SpacerTail,
            Self::SpacerHead => TerminalCellWidth::SpacerHead,
        }
    }

    fn read(number: u8) -> Option<Self> {
        [Self::Narrow, Self::Pairs, Self::Wide, Self::SpacerTail, Self::SpacerHead].into_iter().find(|width| *width as u8 == number)
    }
}

/// `[number, flags, foreground, background, underline, underline colour,
/// shown foreground, shown background, bits, semantic, content, ? link]`
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Style(
    u32,
    u32,
    Colour,
    Colour,
    u32,
    Colour,
    u32,
    u32,
    u8,
    u32,
    u32,
    #[serde(default, skip_serializing_if = "Option::is_none")] Option<Link>,
);

/// `[cell says it is a link, id, address]`
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Link(bool, u64, Bytes);

const PROTECTED: u8 = 1;
const STYLED: u8 = 2;
/// The cell's own word on whether it has text is not whether anything is in it.
const TEXT_DIFFERS: u8 = 4;

/// The first number for a colour that is not one of the palette's.
const RGB: u32 = 1 << 24;

/// Nothing, a palette index, `0x1rrggbb`, or `[index, 0xrrggbb]` for a palette
/// colour that came with its value.
#[derive(Clone, Debug)]
struct Colour(TerminalStyleColor);

fn rgb_number(rgb: TerminalRgb) -> u32 {
    u32::from(rgb.r) << 16 | u32::from(rgb.g) << 8 | u32::from(rgb.b)
}

fn rgb_of(number: u32) -> TerminalRgb {
    TerminalRgb { r: (number >> 16) as u8, g: (number >> 8) as u8, b: number as u8 }
}

impl Serialize for Colour {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let index = u32::from(self.0.palette_index);
        match (self.0.tag, self.0.rgb) {
            (TerminalStyleColorTag::None, _) => serializer.serialize_none(),
            (TerminalStyleColorTag::Palette, None) => serializer.serialize_u32(index),
            (TerminalStyleColorTag::Palette, Some(rgb)) => (index, rgb_number(rgb)).serialize(serializer),
            (TerminalStyleColorTag::Rgb, rgb) => serializer.serialize_u32(RGB | rgb_number(rgb.unwrap_or_default())),
        }
    }
}

impl<'de> Deserialize<'de> for Colour {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ColourVisitor;
        impl<'de> Visitor<'de> for ColourVisitor {
            type Value = Colour;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a colour")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Colour, E> {
                Ok(Colour(TerminalStyleColor::default()))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Colour, E> {
                self.visit_unit()
            }
            fn visit_u64<E: serde::de::Error>(self, number: u64) -> Result<Colour, E> {
                match u32::try_from(number) {
                    Ok(index @ 0..=255) => Ok(Colour(TerminalStyleColor::palette(index as u8))),
                    Ok(rgb) if rgb >> 24 == 1 => Ok(Colour(TerminalStyleColor::rgb(rgb_of(rgb)))),
                    _ => Err(E::custom("not a colour")),
                }
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Colour, A::Error> {
                let index = seq.next_element::<u8>()?.ok_or_else(|| A::Error::custom("a colour without its index"))?;
                let rgb = seq.next_element::<u32>()?.ok_or_else(|| A::Error::custom("a colour without its value"))?;
                Ok(Colour(TerminalStyleColor { rgb: Some(rgb_of(rgb)), ..TerminalStyleColor::palette(index) }))
            }
        }
        deserializer.deserialize_any(ColourVisitor)
    }
}

impl Serialize for Cluster {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Text(text) => serializer.serialize_str(text),
            Self::Raw(numbers) => numbers.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Cluster {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ClusterVisitor;
        impl<'de> Visitor<'de> for ClusterVisitor {
            type Value = Cluster;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("what one cell holds")
            }
            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Cluster, E> {
                Ok(Cluster::Text(text.into()))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Cluster, A::Error> {
                let mut numbers = Vec::new();
                while let Some(number) = seq.next_element()? {
                    numbers.push(number);
                }
                Ok(Cluster::Raw(numbers))
            }
        }
        deserializer.deserialize_any(ClusterVisitor)
    }
}

impl Serialize for Cells {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Empty(count) => serializer.serialize_u32(*count),
            Self::Text(text) => serializer.serialize_str(text),
            Self::Clusters(clusters) => clusters.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Cells {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct CellsVisitor;
        impl<'de> Visitor<'de> for CellsVisitor {
            type Value = Cells;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("the cells of a run")
            }
            fn visit_u64<E: serde::de::Error>(self, count: u64) -> Result<Cells, E> {
                u32::try_from(count).map(Cells::Empty).map_err(E::custom)
            }
            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Cells, E> {
                Ok(Cells::Text(text.into()))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Cells, A::Error> {
                let mut clusters = Vec::new();
                while let Some(cluster) = seq.next_element()? {
                    clusters.push(cluster);
                }
                Ok(Cells::Clusters(clusters))
            }
        }
        deserializer.deserialize_any(CellsVisitor)
    }
}

impl Serialize for Run {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let narrow = self.width == Width::Narrow;
        let mut seq = serializer.serialize_seq(Some(if narrow { 2 } else { 3 }))?;
        seq.serialize_element(&self.style)?;
        seq.serialize_element(&self.cells)?;
        if !narrow {
            seq.serialize_element(&(self.width as u8))?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for Run {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RunVisitor;
        impl<'de> Visitor<'de> for RunVisitor {
            type Value = Run;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a run of cells")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Run, A::Error> {
                let style = seq.next_element()?.ok_or_else(|| A::Error::custom("a run without a style"))?;
                let cells = seq.next_element()?.ok_or_else(|| A::Error::custom("a run without cells"))?;
                let width = Width::read(seq.next_element()?.unwrap_or(0)).ok_or_else(|| A::Error::custom("an unknown width"))?;
                Ok(Run { style, cells, width })
            }
        }
        deserializer.deserialize_seq(RunVisitor)
    }
}

const ROW_BITS: [fn(&mut TerminalRenderRow) -> &mut bool; 6] = [
    |row| &mut row.wrap,
    |row| &mut row.wrap_continuation,
    |row| &mut row.has_graphemes,
    |row| &mut row.has_styling,
    |row| &mut row.has_hyperlink,
    |row| &mut row.has_kitty_virtual_placeholder,
];

impl Cells {
    fn add(&mut self, graphemes: &[u32]) -> bool {
        match (self, graphemes) {
            (Self::Empty(count), []) => *count += 1,
            (Self::Empty(_), _) | (_, []) => return false,
            (Self::Text(text), &[scalar]) if char::from_u32(scalar).is_some() => text.extend(char::from_u32(scalar)),
            (Self::Text(_), _) => return false,
            (Self::Clusters(clusters), _) => clusters.push(Cluster::new(graphemes)),
        }
        true
    }

    fn new(graphemes: &[u32]) -> Self {
        match graphemes {
            [] => Self::Empty(1),
            &[scalar] => match char::from_u32(scalar) {
                Some(scalar) => Self::Text(scalar.into()),
                None => Self::Clusters(vec![Cluster::new(graphemes)]),
            },
            _ => Self::Clusters(vec![Cluster::new(graphemes)]),
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Empty(count) => *count as usize,
            Self::Text(text) => text.chars().count(),
            Self::Clusters(clusters) => clusters.len(),
        }
    }

    fn into_graphemes(self) -> Box<dyn Iterator<Item = Vec<u32>>> {
        match self {
            Self::Empty(count) => Box::new((0..count).map(|_| Vec::new())),
            Self::Text(text) => Box::new(text.chars().map(|scalar| vec![u32::from(scalar)]).collect::<Vec<_>>().into_iter()),
            Self::Clusters(clusters) => Box::new(clusters.into_iter().map(|cluster| match cluster {
                Cluster::Text(text) => text.chars().map(u32::from).collect(),
                Cluster::Raw(numbers) => numbers,
            })),
        }
    }
}

impl Cluster {
    fn new(graphemes: &[u32]) -> Self {
        match graphemes.iter().map(|scalar| char::from_u32(*scalar)).collect() {
            Some(text) => Self::Text(text),
            None => Self::Raw(graphemes.to_vec()),
        }
    }
}

/// Whether two cells can share a run, whatever they hold and however wide.
fn alike(a: &TerminalRenderCell, b: &TerminalRenderCell) -> bool {
    let differs = |cell: &TerminalRenderCell| cell.style.has_text == cell.graphemes.is_empty();
    let (left, right) = (&a.style, &b.style);
    differs(a) == differs(b)
        && left.flags == right.flags
        && left.resolved_fg == right.resolved_fg
        && left.resolved_bg == right.resolved_bg
        && left.fg_color == right.fg_color
        && left.bg_color == right.bg_color
        && left.underline_style == right.underline_style
        && left.underline_color == right.underline_color
        && left.protected == right.protected
        && left.semantic == right.semantic
        && left.has_hyperlink == right.has_hyperlink
        && left.hyperlink_id == right.hyperlink_id
        && left.hyperlink_uri == right.hyperlink_uri
        && left.content_tag == right.content_tag
        && left.has_styling == right.has_styling
}

/// The part of a cell's style that the table holds. `style_id` is the
/// terminal's own number for it, which means nothing elsewhere.
fn entry(cell: &TerminalRenderCell) -> TerminalRenderStyle {
    let differs = cell.style.has_text == cell.graphemes.is_empty();
    TerminalRenderStyle { width: TerminalCellWidth::Narrow, has_text: differs, style_id: 0, ..cell.style.clone() }
}

/// The styles a writer has told its reader of.
#[derive(Debug, Default)]
pub(super) struct StyleTable {
    numbers: HashMap<TerminalRenderStyle, (u32, u64)>,
    next: u32,
    free: Vec<u32>,
    message: u64,
    new: Vec<Style>,
}

impl StyleTable {
    pub fn rows<'a>(&mut self, rows: impl IntoIterator<Item = &'a TerminalRenderRow>) -> Vec<Row> {
        self.message += 1;
        rows.into_iter().map(|row| self.row(row)).collect()
    }

    /// The styles that the rows just written were the first to use, and the
    /// numbers that mean nothing once these rows are read.
    pub fn changes(&mut self) -> (Vec<Style>, Vec<u32>) {
        let mut dropped = Vec::new();
        let used = self.numbers.values().filter(|(_, message)| *message == self.message).count();
        let excess = self.numbers.len().saturating_sub(used + SPARE_STYLES);
        if excess > 0 {
            let mut unused: Vec<_> = self
                .numbers
                .values()
                .filter(|(_, message)| *message != self.message)
                .map(|(number, message)| (*message, *number))
                .collect();
            unused.sort_unstable();
            dropped.extend(unused.iter().take(excess).map(|(_, number)| *number));
            let gone: std::collections::HashSet<_> = dropped.iter().copied().collect();
            self.numbers.retain(|_, (number, _)| !gone.contains(number));
            self.free.extend(&dropped);
        }
        (std::mem::take(&mut self.new), dropped)
    }

    /// The styles of the last message never reached the reader: tell all of them again.
    pub fn start_over(&mut self) {
        // The numbers go on, so that none means two things to the reader.
        *self = Self { next: self.next, message: self.message, ..Self::default() };
    }

    fn number(&mut self, cell: &TerminalRenderCell) -> u32 {
        let style = entry(cell);
        if let Some((number, message)) = self.numbers.get_mut(&style) {
            *message = self.message;
            return *number;
        }
        let number = self.free.pop().unwrap_or_else(|| {
            self.next += 1;
            self.next - 1
        });
        self.new.push(Style::new(number, &style));
        self.numbers.insert(style, (number, self.message));
        number
    }

    fn row(&mut self, row: &TerminalRenderRow) -> Row {
        let mut runs: Vec<Run> = Vec::new();
        let mut last: Option<&TerminalRenderCell> = None;
        let mut cells = row.cells.iter().peekable();
        while let Some(cell) = cells.next() {
            let mut width = Width::of(cell.style.width);
            let covers = |next: &&TerminalRenderCell| {
                next.style.width == TerminalCellWidth::SpacerTail && next.graphemes.is_empty() && alike(cell, next)
            };
            if width == Width::Wide && !cell.graphemes.is_empty() && cells.next_if(covers).is_some() {
                width = Width::Pairs;
            }
            let same = last.is_some_and(|last| alike(last, cell));
            let joined = same && runs.last_mut().is_some_and(|run| run.width == width && run.cells.add(&cell.graphemes));
            if !joined {
                let style = if same { runs[runs.len() - 1].style } else { self.number(cell) };
                runs.push(Run { style, cells: Cells::new(&cell.graphemes), width });
            }
            last = Some(cell);
        }
        let mut flags = TerminalRenderRow { cells: Default::default(), ..row.clone() };
        let bits = ROW_BITS.iter().enumerate().fold(0, |bits, (bit, flag)| bits | u8::from(*flag(&mut flags)) << bit);
        Row(row.row, bits, row.semantic_prompt, runs)
    }
}

impl Style {
    fn new(number: u32, style: &TerminalRenderStyle) -> Self {
        let bit = |set: bool, bit: u8| if set { bit } else { 0 };
        let link = style.has_hyperlink || style.hyperlink_id != 0 || !style.hyperlink_uri.is_empty();
        Self(
            number,
            style.flags.bits(),
            Colour(style.fg_color.clone()),
            Colour(style.bg_color.clone()),
            style.underline_style,
            Colour(style.underline_color.clone()),
            rgb_number(style.resolved_fg),
            rgb_number(style.resolved_bg),
            bit(style.protected, PROTECTED) | bit(style.has_styling, STYLED) | bit(style.has_text, TEXT_DIFFERS),
            style.semantic,
            style.content_tag,
            link.then(|| Link(style.has_hyperlink, style.hyperlink_id, Bytes(style.hyperlink_uri.clone()))),
        )
    }

    fn into_style(self) -> TerminalRenderStyle {
        let Self(_, flags, fg_color, bg_color, underline_style, underline_color, fg, bg, bits, semantic, content_tag, link) = self;
        let (has_hyperlink, hyperlink_id, hyperlink_uri) = link.map(|Link(has, id, uri)| (has, id, uri.0)).unwrap_or_default();
        TerminalRenderStyle {
            flags: TerminalCellFlags::from_bits_retain(flags),
            width: TerminalCellWidth::Narrow,
            resolved_fg: rgb_of(fg),
            resolved_bg: rgb_of(bg),
            fg_color: fg_color.0,
            bg_color: bg_color.0,
            underline_style,
            underline_color: underline_color.0,
            protected: bits & PROTECTED != 0,
            semantic,
            has_hyperlink,
            hyperlink_id,
            hyperlink_uri,
            content_tag,
            has_text: bits & TEXT_DIFFERS != 0,
            has_styling: bits & STYLED != 0,
            style_id: 0,
        }
    }
}

/// The styles a reader has been told of.
#[derive(Debug, Default)]
pub(super) struct KnownStyles(HashMap<u32, TerminalRenderStyle>);

impl KnownStyles {
    pub fn learn(&mut self, styles: Vec<Style>) {
        self.0.extend(styles.into_iter().map(|style| (style.0, style.into_style())));
    }

    pub fn forget(&mut self, dropped: &[u32]) {
        for number in dropped {
            self.0.remove(number);
        }
    }

    pub fn row(&self, row: Row, cols: u16) -> Result<TerminalRenderRow, String> {
        let Row(row, bits, semantic_prompt, runs) = row;
        let mut cells = Vec::with_capacity(usize::from(cols));
        for Run { style, cells: held, width } in runs {
            let style = self.0.get(&style).ok_or_else(|| format!("no style has the number {style}"))?;
            let covered = usize::from(width == Width::Pairs) + 1;
            // Checked before any cell is made: a count is a few bytes.
            if held.len().saturating_mul(covered) > usize::from(cols) - cells.len() {
                return Err(format!("row {row} is longer than its {cols} columns"));
            }
            for graphemes in held.into_graphemes() {
                let empty = graphemes.is_empty();
                cells.push(TerminalRenderCell {
                    style: TerminalRenderStyle { width: width.cell(), has_text: style.has_text == empty, ..style.clone() },
                    graphemes,
                });
                if width == Width::Pairs {
                    cells.push(TerminalRenderCell {
                        graphemes: Vec::new(),
                        style: TerminalRenderStyle { width: TerminalCellWidth::SpacerTail, has_text: style.has_text, ..style.clone() },
                    });
                }
            }
        }
        if cells.len() != usize::from(cols) {
            return Err(format!("row {row} has {} of its {cols} columns", cells.len()));
        }
        let mut read =
            TerminalRenderRow { row, col_count: cols, cells: cells.into(), semantic_prompt, dirty: true, ..TerminalRenderRow::default() };
        for (bit, flag) in ROW_BITS.iter().enumerate() {
            *flag(&mut read) = bits & 1 << bit != 0;
        }
        Ok(read)
    }
}
