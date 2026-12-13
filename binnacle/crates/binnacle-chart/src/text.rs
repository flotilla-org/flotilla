//! Measuring text the Grid's way: an estimate first, then the host's
//! measure, asked for once per text and style and cached.

use std::collections::{HashMap, HashSet};

use unicode_width::UnicodeWidthStr;

/// How the chart learns how wide its texts are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextMeasure {
    /// A terminal: one line high, each text as wide as its display width
    /// in cells, measured in the core.
    Terminal,
    /// A host that measures: texts are estimated at `char_width` a
    /// character until the host answers a `MeasureText` Effect.
    Host { line_height: f32, char_width: f32 },
}

/// What a text is, so the host measures (and draws) it in its style.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextStyle {
    /// An axis tick label.
    Tick,
    /// A legend entry's label.
    Legend,
    /// A stat's or a gauge's value, drawn large where the host can.
    Value,
    /// What a stat or a gauge shows: its title or its label; a band's
    /// label down a state timeline's left.
    Label,
    /// A label on a mark: a run's state, or a critical one's `!`.
    Mark,
}

/// Texts measured are kept up to this many; past it the cache starts over.
const CACHE: usize = 4096;

pub(crate) struct Measurer {
    mode: TextMeasure,
    cache: HashMap<(TextStyle, String), f32>,
    asked: HashSet<(TextStyle, String)>,
    wanted: Vec<(String, TextStyle)>,
}

impl Measurer {
    pub fn new(mode: TextMeasure) -> Self {
        Measurer {
            mode,
            cache: HashMap::new(),
            asked: HashSet::new(),
            wanted: Vec::new(),
        }
    }

    pub fn set_mode(&mut self, mode: TextMeasure) -> bool {
        if mode == self.mode {
            return false;
        }
        *self = Measurer::new(mode);
        true
    }

    /// Whether texts sit on a grid of whole cells.
    pub fn cells(&self) -> bool {
        self.mode == TextMeasure::Terminal
    }

    pub fn line_height(&self) -> f32 {
        match self.mode {
            TextMeasure::Terminal => 1.0,
            TextMeasure::Host { line_height, .. } => line_height,
        }
    }

    pub fn char_width(&self) -> f32 {
        match self.mode {
            TextMeasure::Terminal => 1.0,
            TextMeasure::Host { char_width, .. } => char_width,
        }
    }

    /// The width of `text` in `style`: measured, or estimated and asked
    /// for once.
    pub fn width(&mut self, text: &str, style: TextStyle) -> f32 {
        let TextMeasure::Host { char_width, .. } = self.mode else {
            return text.width() as f32;
        };
        let key = (style, text.to_owned());
        if let Some(&width) = self.cache.get(&key) {
            return width;
        }
        if self.asked.insert(key) {
            self.wanted.push((text.to_owned(), style));
        }
        text.chars().count() as f32 * char_width
    }

    /// The texts to ask the host to measure, each once.
    pub fn take_wanted(&mut self) -> Vec<(String, TextStyle)> {
        std::mem::take(&mut self.wanted)
    }

    /// Whether the host's answer changed a width the layout used.
    pub fn answer(&mut self, text: &str, style: TextStyle, width: f32) -> bool {
        if !(width.is_finite() && width >= 0.0) || self.mode == TextMeasure::Terminal {
            return false;
        }
        if self.cache.len() >= CACHE {
            self.cache.clear();
        }
        let key = (style, text.to_owned());
        self.asked.remove(&key);
        self.cache.insert(key, width) != Some(width)
    }
}
