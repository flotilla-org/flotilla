//! What a frontend draws that the Tree only implies: a Block's text cut into
//! runs of one style, where a link may lead, and what a header says.
use std::ops::Range;

use super::tree::{Attr, Color, Detail, NodeId, SectionKind, ToolKind, ToolStatus, Tree, NO_STRING};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Marks {
    pub emphasis: bool,
    pub strong: bool,
    pub code: bool,
    pub strikethrough: bool,
    pub underline: bool,
    pub math: bool,
}

/// Where a link leads, if it may be followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target<'a> {
    /// http, https or mailto.
    Url(&'a str),
    /// A file of the conversation's own machine: only the host knows how to
    /// open it.
    Path(&'a str),
}

pub(crate) const WEB_SCHEMES: [&str; 3] = ["http", "https", "mailto"];

/// A URL's scheme in lower case, or None for a relative one. Browsers drop
/// whitespace and control characters from a URL before reading its scheme, so
/// this does too.
pub(crate) fn scheme(url: &str) -> Option<String> {
    let url: String = url.chars().filter(|c| !c.is_ascii_whitespace() && !c.is_ascii_control()).collect();
    let end = url.find(|c: char| !c.is_ascii_alphanumeric() && !"+-.".contains(c))?;
    url[end..].starts_with(':').then(|| url[..end].to_ascii_lowercase())
}

/// None for a scheme that isn't safe to follow from a document that can come
/// from anywhere, and for a place within the document.
pub fn target(url: &str) -> Option<Target<'_>> {
    match scheme(url).as_deref() {
        Some(scheme) if WEB_SCHEMES.contains(&scheme) => Some(Target::Url(url)),
        Some("file") => Some(Target::Path(url)),
        None if !url.trim().is_empty() && !url.trim_start().starts_with('#') => Some(Target::Path(url)),
        _ => None,
    }
}

/// Text all of one style. Runs cover their Block's text in order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Run<'a> {
    pub start: usize,
    pub text: &'a str,
    pub marks: Marks,
    pub link: Option<Target<'a>>,
    pub footnote: bool,
    pub color: Option<Color>,
    pub background: Option<Color>,
}

impl Run<'_> {
    /// The HTML elements its marks are, outermost first.
    pub fn tags(&self) -> Vec<&'static str> {
        let marks = self.marks;
        let tags = [
            (self.footnote, "sup"),
            (marks.strong, "strong"),
            (marks.emphasis, "em"),
            (marks.strikethrough, "s"),
            (marks.underline, "u"),
            (marks.code || marks.math, "code"),
        ];
        tags.into_iter().filter_map(|(on, tag)| on.then_some(tag)).collect()
    }
}

impl Tree {
    /// `from..to` of a Block's text as runs; the later of two spans wins
    /// where they disagree.
    pub fn runs(&self, id: NodeId, from: usize, to: usize) -> Vec<Run<'_>> {
        let (text, spans, strings) = (self.text(id), self.spans(id), self.strings(id));
        let to = to.min(text.len());
        let mut cuts: Vec<usize> =
            spans.iter().flat_map(|s| [s.start as usize, s.end() as usize]).filter(|&c| c > from && c < to).collect();
        cuts.push(to);
        cuts.sort_unstable();
        cuts.dedup();
        let mut order: Vec<usize> = (0..spans.len()).collect();
        order.sort_by_key(|&i| spans[i].start);
        let mut waiting = order.into_iter().peekable();
        let mut open: Vec<usize> = vec![];
        let mut out = vec![];
        let mut at = from;
        for cut in cuts {
            if cut <= at {
                continue;
            }
            while let Some(i) = waiting.next_if(|&i| spans[i].start as usize <= at) {
                open.push(i);
            }
            open.retain(|&i| spans[i].end() as usize > at);
            open.sort_unstable();
            let mut run = Run {
                start: at,
                text: &text[at..cut],
                marks: Marks::default(),
                link: None,
                footnote: false,
                color: None,
                background: None,
            };
            for &i in &open {
                match spans[i].attr {
                    Attr::Emphasis => run.marks.emphasis = true,
                    Attr::Strong => run.marks.strong = true,
                    Attr::Code => run.marks.code = true,
                    Attr::Strikethrough => run.marks.strikethrough = true,
                    Attr::Underline => run.marks.underline = true,
                    Attr::Math | Attr::DisplayMath => run.marks.math = true,
                    Attr::Link { target: t, .. } if t != NO_STRING => run.link = target(&strings[t as usize]),
                    Attr::Link { .. } | Attr::InlineObject { .. } => {}
                    Attr::FootnoteReference { .. } => run.footnote = true,
                    Attr::Color(color) => run.color = Some(color),
                    Attr::Background(color) => run.background = Some(color),
                }
            }
            out.push(run);
            at = cut;
        }
        out
    }

    /// The number an ordered list shows on `item`.
    pub fn item_number(&self, item: NodeId) -> Option<u64> {
        let list = self.parent(item)?;
        let Detail::List { ordered: true, start, .. } = self.detail(list) else { return None };
        Some(start + self.children(list).position(|c| c == item)? as u64)
    }

    /// None for a Container that shows no header row.
    pub fn header(&self, id: NodeId) -> Option<Header<'_>> {
        match self.detail(id) {
            Detail::ToolRun(summary) => {
                let (label, failed) = summary.text.split_at(summary.failed_at as usize);
                Some(Header { label, detail: "", failed, tool: None, status: None, duration: None, thread: None })
            }
            Detail::Section { section, name, title, tool, status, duration_ms } => {
                let named = if title.is_empty() { name } else { title };
                let (label, detail) = match section {
                    SectionKind::Reasoning => ("Thinking", ""),
                    SectionKind::Subagent => ("Subagent", title.as_str()),
                    _ => (named.as_str(), ""),
                };
                Some(Header {
                    label,
                    detail,
                    failed: "",
                    tool: (*section == SectionKind::Tool).then_some(*tool),
                    status: Some(*status),
                    duration: duration_ms.map(duration),
                    thread: (*section == SectionKind::Subagent).then_some(title.as_str()),
                })
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header<'a> {
    pub label: &'a str,
    /// Weaker, after the label.
    pub detail: &'a str,
    /// A Tool Run's failures, after its label.
    pub failed: &'a str,
    pub tool: Option<ToolKind>,
    pub status: Option<ToolStatus>,
    pub duration: Option<String>,
    /// The subagent's thread, which a host may open as a View of its own.
    pub thread: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLine {
    Added,
    Removed,
    Hunk,
}

/// A diff's marked lines, without their newlines; its file headers and
/// context aren't marked.
pub fn diff_lines(text: &str) -> impl Iterator<Item = (Range<usize>, DiffLine)> + '_ {
    let mut after_header = false;
    let mut at = 0;
    text.split('\n').filter_map(move |line| {
        let start = at;
        at += line.len() + 1;
        let next = text.get(at..).unwrap_or("");
        let old = line.starts_with("--- ") && next.starts_with("+++ ");
        let header = old || (after_header && line.starts_with("+++ "));
        after_header = old;
        let kind = match line.as_bytes() {
            _ if header => return None,
            [b'+', ..] => DiffLine::Added,
            [b'-', ..] => DiffLine::Removed,
            [b'@', b'@', ..] => DiffLine::Hunk,
            _ => return None,
        };
        Some((start..start + line.len(), kind))
    })
}

/// Such as `240ms`, `4.2s`, `3m 05s` and `1h 02m`.
pub fn duration(ms: u64) -> String {
    match ms {
        0..1_000 => format!("{ms}ms"),
        1_000..60_000 => format!("{:.1}s", ms as f64 / 1000.0),
        60_000..3_600_000 => format!("{}m {:02}s", ms / 60_000, ms / 1000 % 60),
        _ => format!("{}h {:02}m", ms / 3_600_000, ms / 60_000 % 60),
    }
}

/// The RGB of a colour no theme names: the terminal palette's colour cube
/// and greys, from 16 up.
pub fn fixed_rgb(color: Color) -> Option<(u8, u8, u8)> {
    match color {
        Color::Rgb(r, g, b) => Some((r, g, b)),
        Color::Palette(n @ 232..) => {
            let grey = 8 + 10 * (n - 232);
            Some((grey, grey, grey))
        }
        Color::Palette(n @ 16..) => {
            let level = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
            let n = n - 16;
            Some((level(n / 36), level(n / 6 % 6), level(n % 6)))
        }
        Color::Palette(_) | Color::Foreground | Color::Background => None,
    }
}

/// UTF-16 code units in `text`: how a browser, Swift and Kotlin count.
pub fn utf16_len(text: &str) -> u32 {
    text.chars().map(|c| c.len_utf16() as u32).sum()
}

/// The byte `units` UTF-16 code units into `text`, or its end.
pub fn byte_at_utf16(text: &str, units: u32) -> u32 {
    let mut left = units;
    for (at, c) in text.char_indices() {
        if left < c.len_utf16() as u32 {
            return at as u32;
        }
        left -= c.len_utf16() as u32;
    }
    text.len() as u32
}
