//! What crosses to the page, as plain objects with generated TypeScript
//! types. Offsets are UTF-16 code units into a Block's text.
use rich_text::{
    diff_lines, fixed_rgb, utf16_len, Alert, Align, Color, Detail, DiffLine, Kind, NodeId, Pending, Placed, Role, SectionKind, SurfaceItem,
    SurfaceKind, SurfaceVariant, Target, ToolKind, ToolStatus, Tree,
};
use serde::Serialize;
use tsify::Tsify;

/// An element to have on the page, in pre-order, `depth` deep. `node` is
/// there when it is new or changed.
#[derive(Debug, Serialize, Tsify)]
#[serde(rename_all = "camelCase")]
#[tsify(large_number_types_as_bigints)]
pub struct Element {
    pub key: u64,
    pub depth: u32,
    pub head: bool,
    pub foot: bool,
    pub held: bool,
    #[tsify(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<Node>,
}

#[derive(Debug, Serialize, Tsify)]
#[serde(tag = "kind", rename_all = "kebab-case", rename_all_fields = "camelCase")]
pub enum Node {
    Turn {
        /// `user`, `assistant` or `system`.
        role: &'static str,
        label: &'static str,
        #[tsify(optional)]
        #[serde(skip_serializing_if = "Option::is_none")]
        pending: Option<&'static str>,
    },
    /// A tool call, a run of them, reasoning, a subagent, or a message with
    /// a sender: it folds, by its header.
    Section {
        section: &'static str,
        header: Header,
        collapsed: bool,
    },
    List {
        ordered: bool,
    },
    Item {
        #[tsify(optional)]
        #[serde(skip_serializing_if = "Option::is_none")]
        number: Option<f64>,
        #[tsify(optional)]
        #[serde(skip_serializing_if = "Option::is_none")]
        done: Option<bool>,
    },
    Quote {
        #[tsify(optional)]
        #[serde(skip_serializing_if = "Option::is_none")]
        alert: Option<&'static str>,
    },
    Footnote {
        label: String,
    },
    /// Text in the HTML element `tag`: a paragraph, a heading, or lines that
    /// keep their spaces.
    Text {
        tag: &'static str,
        /// `paragraph`, `heading`, `code`, `log`, `input`, `divider`,
        /// `notice` or `embed`.
        block: &'static str,
        #[tsify(optional)]
        #[serde(skip_serializing_if = "String::is_empty")]
        language: String,
        runs: Vec<Run>,
    },
    Rule,
    Table {
        /// The header row first.
        rows: Vec<Vec<Cell>>,
    },
    /// A question's form.
    Form {
        items: Vec<Item>,
    },
}

#[derive(Debug, Serialize, Tsify)]
pub struct Header {
    pub label: String,
    pub detail: String,
    pub failed: String,
    /// `shell`, `edit`, `read`, `search`, `agent`, `web`, `mcp`, `other`, or
    /// empty.
    pub tool: &'static str,
    /// `pending`, `failed`, `cancelled`, `waiting`, or empty.
    pub status: &'static str,
    pub duration: String,
    /// A subagent's thread, which the host may open.
    pub thread: String,
}

#[derive(Debug, Serialize, Tsify)]
pub struct Cell {
    /// `left`, `center`, `right`, or empty.
    pub align: &'static str,
    pub runs: Vec<Run>,
}

/// Text all of one style.
#[derive(Debug, Default, PartialEq, Serialize, Tsify)]
pub struct Run {
    pub at: u32,
    pub text: String,
    /// The HTML elements it goes in, outermost first.
    #[tsify(optional)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<&'static str>,
    /// A URL that is safe to follow.
    #[tsify(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    /// A file only the host can open.
    #[tsify(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// `#rrggbb`, or the name of a theme's colour: `ansi-0` to `ansi-15`,
    /// `text` and `background`.
    #[tsify(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[tsify(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
}

/// A form's component, its children after it and one `depth` deeper.
#[derive(Debug, Serialize, Tsify)]
pub struct Item {
    pub id: String,
    /// `text`, `row`, `column`, `card`, `divider`, `button`, `picker`,
    /// `choice`, `text-field`, `check-box` or `unsupported`.
    pub kind: &'static str,
    pub depth: u32,
    /// `primary`, `borderless`, `caption`, `multiple`, `obscured`,
    /// `long-text`, `number`, or empty.
    pub variant: &'static str,
    pub text: String,
    pub label: String,
    pub detail: String,
    pub value: String,
    pub strong: bool,
    pub on: bool,
    pub enabled: bool,
}

/// A request for the page of items before `before`, a `seq`. A stream that
/// starts over can be numbered anew, so its `id` tells whose answer comes.
#[derive(Debug, Clone, Copy, Serialize, Tsify)]
pub struct EarlierRequest {
    pub id: u32,
    pub before: f64,
}

/// Where the elements drawn go, once they are measured.
#[derive(Debug, Serialize, Tsify)]
#[serde(rename_all = "camelCase")]
#[tsify(large_number_types_as_bigints)]
pub struct Placement {
    /// The first element's top, and the viewport's, in a conversation
    /// `total` high.
    pub first: f64,
    pub top: f64,
    pub total: f64,
    pub at_end: bool,
    /// Items that came since the reader left the end.
    pub unread: u32,
    /// What is on the page changed what should be: place it again.
    pub again: bool,
    /// Ask for older items.
    #[tsify(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub earlier: Option<EarlierRequest>,
    /// The turn is running; `waiting` instead if it needs an answer.
    pub busy: bool,
    pub waiting: bool,
    /// The forms whose answers are on their way, which take no more input.
    pub sent: Vec<u64>,
    /// Every answer it waits for is on its way.
    pub answered: bool,
    /// The running tool's title.
    pub tool: String,
    pub matches: Vec<Match>,
}

/// A find's match in a Block on the page.
#[derive(Debug, Serialize, Tsify)]
#[tsify(large_number_types_as_bigints)]
pub struct Match {
    pub key: u64,
    pub start: u32,
    pub end: u32,
    pub current: bool,
}

#[derive(Debug, Serialize, Tsify)]
pub struct FindState {
    /// Such as `3 of 12`.
    pub label: String,
    pub done: bool,
}

#[derive(Debug, Serialize, Tsify)]
pub struct Copied {
    pub text: String,
    pub html: String,
}

#[derive(Debug, Serialize, Tsify)]
#[serde(rename_all = "camelCase")]
#[tsify(large_number_types_as_bigints)]
pub struct Selected {
    pub anchor: u64,
    pub anchor_at: u32,
    pub focus: u64,
    pub focus_at: u32,
}

/// UTF-16 offsets of bytes asked for in order, in one pass over the text.
struct Units<'a> {
    text: &'a str,
    byte: usize,
    units: u32,
}

impl Units<'_> {
    fn at(&mut self, byte: usize) -> u32 {
        self.units += utf16_len(&self.text[self.byte..byte]);
        self.byte = byte;
        self.units
    }
}

pub fn units_at(text: &str, byte: u32) -> u32 {
    let mut end = (byte as usize).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    utf16_len(&text[..end])
}

fn color(color: Color) -> String {
    match (fixed_rgb(color), color) {
        (Some((r, g, b)), _) => format!("#{r:02x}{g:02x}{b:02x}"),
        (None, Color::Palette(n)) => format!("ansi-{n}"),
        (None, Color::Background) => "background".into(),
        (None, _) => "text".into(),
    }
}

fn runs(doc: &Tree, id: NodeId, from: usize, to: usize, units: &mut Units) -> Vec<Run> {
    let make = |run: rich_text::Run, units: &mut Units| Run {
        at: units.at(run.start),
        text: run.text.to_owned(),
        tags: run.tags(),
        href: run.link.and_then(|t| if let Target::Url(url) = t { Some(url.to_owned()) } else { None }),
        path: run.link.and_then(|t| if let Target::Path(path) = t { Some(path.to_owned()) } else { None }),
        color: run.color.map(color),
        background: run.background.map(color),
    };
    doc.runs(id, from, to).into_iter().map(|run| make(run, units)).collect()
}

/// A diff's changed lines are its insertions and deletions.
fn diff_runs(text: &str) -> Vec<Run> {
    let mut units = Units { text, byte: 0, units: 0 };
    let mut out = vec![];
    let mut push = |from: usize, to: usize, tag: Option<&'static str>| {
        if from < to {
            out.push(Run { at: units.at(from), text: text[from..to].to_owned(), tags: tag.into_iter().collect(), ..Run::default() });
        }
    };
    let mut at = 0;
    for (line, kind) in diff_lines(text) {
        push(at, line.start, None);
        let tag = match kind {
            DiffLine::Added => "ins",
            DiffLine::Removed => "del",
            DiffLine::Hunk => "small",
        };
        push(line.start, line.end, Some(tag));
        at = line.end;
    }
    push(at, text.len(), None);
    out
}

fn section(kind: SectionKind) -> &'static str {
    match kind {
        SectionKind::Tool => "tool",
        SectionKind::Reasoning => "reasoning",
        SectionKind::Subagent => "subagent",
        SectionKind::Message => "message",
        SectionKind::Notice => "notice",
        SectionKind::Command => "command",
    }
}

fn header(doc: &Tree, id: NodeId) -> Header {
    let h = doc.header(id).expect("a Section or a Tool Run has a header");
    let tool = match h.tool {
        Some(ToolKind::Shell) => "shell",
        Some(ToolKind::Edit) => "edit",
        Some(ToolKind::Read) => "read",
        Some(ToolKind::Search) => "search",
        Some(ToolKind::Agent) => "agent",
        Some(ToolKind::Web) => "web",
        Some(ToolKind::Mcp) => "mcp",
        Some(ToolKind::Other) => "other",
        None => "",
    };
    let status = match h.status {
        Some(ToolStatus::Pending) => "pending",
        Some(ToolStatus::Failed) => "failed",
        Some(ToolStatus::Cancelled) => "cancelled",
        Some(ToolStatus::Waiting) => "waiting",
        Some(ToolStatus::Ok) | None => "",
    };
    Header {
        label: h.label.to_owned(),
        detail: h.detail.to_owned(),
        failed: h.failed.to_owned(),
        tool,
        status,
        duration: h.duration.unwrap_or_default(),
        thread: h.thread.unwrap_or_default().to_owned(),
    }
}

fn item(item: &SurfaceItem) -> Item {
    let kind = match item.kind {
        SurfaceKind::Text => "text",
        SurfaceKind::Row => "row",
        SurfaceKind::Column => "column",
        SurfaceKind::Card => "card",
        SurfaceKind::Divider => "divider",
        SurfaceKind::Button => "button",
        SurfaceKind::Picker => "picker",
        SurfaceKind::Choice => "choice",
        SurfaceKind::TextField => "text-field",
        SurfaceKind::CheckBox => "check-box",
        SurfaceKind::Unsupported => "unsupported",
    };
    let variant = match item.variant {
        SurfaceVariant::Default => "",
        SurfaceVariant::Primary => "primary",
        SurfaceVariant::Borderless => "borderless",
        SurfaceVariant::Caption => "caption",
        SurfaceVariant::Multiple => "multiple",
        SurfaceVariant::Obscured => "obscured",
        SurfaceVariant::LongText => "long-text",
        SurfaceVariant::Number => "number",
    };
    let SurfaceItem { id, depth, text, label, detail, value, strong, on, enabled, .. } = item.clone();
    Item { id, kind, depth, variant, text, label, detail, value, strong, on, enabled }
}

impl Element {
    pub fn new(doc: &Tree, placed: &Placed) -> Element {
        let Placed { key, id, depth, head, foot, held, collapsed, fresh } = *placed;
        Element { key: key.0, depth, head, foot, held, node: fresh.then(|| Node::new(doc, id, collapsed)) }
    }
}

const HEADINGS: [&str; 6] = ["h1", "h2", "h3", "h4", "h5", "h6"];

impl Node {
    fn new(doc: &Tree, id: NodeId, collapsed: bool) -> Node {
        let text = doc.text(id);
        let whole = || runs(doc, id, 0, text.len(), &mut Units { text, byte: 0, units: 0 });
        let block = |tag, block| Node::Text { tag, block, language: String::new(), runs: whole() };
        match (doc.kind(id), doc.detail(id)) {
            (_, Detail::Turn { role, pending }) => {
                let (role, label) = match role {
                    Role::User => ("user", "You"),
                    Role::Assistant => ("assistant", "Assistant"),
                    Role::System => ("system", "System"),
                };
                let pending = pending.map(|p| match p {
                    Pending::Sent => "Sending",
                    Pending::Steering => "Steering",
                    Pending::Queued => "Queued",
                });
                Node::Turn { role, label, pending }
            }
            (_, Detail::Section { section: kind, .. }) => Node::Section { section: section(*kind), header: header(doc, id), collapsed },
            (_, Detail::ToolRun(_)) => Node::Section { section: "run", header: header(doc, id), collapsed },
            (_, Detail::List { ordered, .. }) => Node::List { ordered: *ordered },
            (_, Detail::Item { task }) => Node::Item { number: doc.item_number(id).map(|n| n as f64), done: *task },
            (_, Detail::Quote { alert }) => {
                let alert = alert.map(|a| match a {
                    Alert::Note => "note",
                    Alert::Tip => "tip",
                    Alert::Important => "important",
                    Alert::Warning => "warning",
                    Alert::Caution => "caution",
                });
                Node::Quote { alert }
            }
            (_, Detail::Footnote { label }) => Node::Footnote { label: label.clone() },
            (_, Detail::Embed { table: Some(table), .. }) => {
                let mut units = Units { text, byte: 0, units: 0 };
                let align = |column: usize| match table.alignments.get(column) {
                    Some(Align::Left) => "left",
                    Some(Align::Center) => "center",
                    Some(Align::Right) => "right",
                    _ => "",
                };
                let mut cell = |column, c: &rich_text::Cell| Cell {
                    align: align(column),
                    runs: runs(doc, id, c.start as usize, (c.start + c.len) as usize, &mut units),
                };
                Node::Table { rows: table.rows.iter().map(|row| row.iter().enumerate().map(|(i, c)| cell(i, c)).collect()).collect() }
            }
            (_, Detail::Embed { surface: Some(items), .. }) => Node::Form { items: items.iter().map(item).collect() },
            (Kind::Input, Detail::Code { language }) => {
                Node::Text { tag: "pre", block: "input", language: language.clone(), runs: whole() }
            }
            (_, Detail::Code { language }) => {
                let runs = if language.eq_ignore_ascii_case("diff") { diff_runs(text) } else { whole() };
                Node::Text { tag: "pre", block: "code", language: language.clone(), runs }
            }
            (Kind::Heading, _) => block(HEADINGS[usize::from(doc.level(id).clamp(1, 6)) - 1], "heading"),
            (Kind::Rule, _) => Node::Rule,
            (Kind::Log, _) => block("pre", "log"),
            (Kind::Divider, _) => block("p", "divider"),
            (Kind::Notice, _) => block("p", "notice"),
            (Kind::Embed, _) => block("p", "embed"),
            _ => block("p", "paragraph"),
        }
    }
}
