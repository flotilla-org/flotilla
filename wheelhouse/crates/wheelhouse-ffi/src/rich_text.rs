//! Rich Text (#558). A host follows deltas as it does the sidebar's stream
//! (docs/design/change-stream.md), and drives a View per subscription.
//!
//! What a delta returns is borrowed from it until its release; a window is
//! borrowed from the handle until the next call on it. Byte offsets are into
//! the core's text: markdown with invalid UTF-8 has U+FFFD in place of its
//! bad bytes and LF for its CRLF and lone CR line endings, so hit-test
//! against the delta's text, not the host's bytes.
//!
//! Every call that can fail is guarded by `run`. The plain reads, of a
//! handle's generation and a delta's fields, can't panic and aren't guarded.
use super::*;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use ::rich_text::{
    copy_block, Alert, Align, Anchor, Attr, Color, CopyAction, Delta, Detail, FindOptions, FindStatus, Format, Input, Key, Line, ListOp,
    Match, Measure, Metrics, NodeContent, Op, Part, Pending, Point, Position, RichText, Role, SectionKind, SubscriptionId, SurfaceKind,
    SurfaceVariant, ToolKind, ToolStatus, Tree, View, Window, BACKFILL_BUDGET, MATCH_LIMIT, NO_STRING,
};
use conversation_events::STATUS_REQUIRES_ACTION;

/// A node's content, new or changed: read it with wheelhouse_rich_delta_node.
pub const WHEELHOUSE_RICH_OP_UPSERT: u32 = 0;
/// A node and its child list go; its descendants go by their own ops.
pub const WHEELHOUSE_RICH_OP_REMOVE: u32 = 1;
/// `key`'s child list changes by `list`, in order.
pub const WHEELHOUSE_RICH_OP_CHILDREN: u32 = 2;

pub const WHEELHOUSE_RICH_KIND_ROOT: u32 = 0;
pub const WHEELHOUSE_RICH_KIND_LIST: u32 = 1;
pub const WHEELHOUSE_RICH_KIND_LIST_ITEM: u32 = 2;
pub const WHEELHOUSE_RICH_KIND_QUOTE: u32 = 3;
/// A footnote's definition: a Container with a label.
pub const WHEELHOUSE_RICH_KIND_FOOTNOTE: u32 = 4;
/// A conversation's message: its role is the node's `role`.
pub const WHEELHOUSE_RICH_KIND_TURN: u32 = 5;
/// A tool call, reasoning, or a subagent's thread: the node's `section`,
/// `name`, `title`, `tool` and `status` give its header.
pub const WHEELHOUSE_RICH_KIND_SECTION: u32 = 6;
/// Two or more tool calls in a row, with no text between them: the node's
/// `summary` and `failed` give its header.
pub const WHEELHOUSE_RICH_KIND_TOOL_RUN: u32 = 7;
pub const WHEELHOUSE_RICH_KIND_PARAGRAPH: u32 = 16;
pub const WHEELHOUSE_RICH_KIND_HEADING: u32 = 17;
/// Front matter is a hidden Code Block.
pub const WHEELHOUSE_RICH_KIND_CODE: u32 = 18;
pub const WHEELHOUSE_RICH_KIND_RULE: u32 = 19;
/// A table's text is its cells as TSV.
pub const WHEELHOUSE_RICH_KIND_EMBED: u32 = 20;
/// Lines of tool output, with literal colours.
pub const WHEELHOUSE_RICH_KIND_LOG: u32 = 21;
/// A break in a conversation; its text says why (`compaction`, or a run's
/// outcome such as `cancelled`).
pub const WHEELHOUSE_RICH_KIND_DIVIDER: u32 = 22;
/// A note standing in for content, such as output that was cut.
pub const WHEELHOUSE_RICH_KIND_NOTICE: u32 = 23;
/// A tool call's input, first in its Section: its command, or its arguments
/// as compact JSON with long strings folded. Its `language` is `sh`, `json`,
/// or empty for arguments that aren't JSON yet.
pub const WHEELHOUSE_RICH_KIND_INPUT: u32 = 24;

pub const WHEELHOUSE_RICH_ATTR_EMPHASIS: u32 = 0;
pub const WHEELHOUSE_RICH_ATTR_STRONG: u32 = 1;
pub const WHEELHOUSE_RICH_ATTR_CODE: u32 = 2;
pub const WHEELHOUSE_RICH_ATTR_STRIKETHROUGH: u32 = 3;
/// Inline math, drawn as code until a math Embed exists.
pub const WHEELHOUSE_RICH_ATTR_MATH: u32 = 4;
pub const WHEELHOUSE_RICH_ATTR_DISPLAY_MATH: u32 = 5;
/// `value` indexes the URL in the node's strings; `reference` the label of
/// the reference definition it used, or WHEELHOUSE_NONE.
pub const WHEELHOUSE_RICH_ATTR_LINK: u32 = 6;
/// `value` indexes its label in the strings.
pub const WHEELHOUSE_RICH_ATTR_FOOTNOTE_REFERENCE: u32 = 7;
/// `value` indexes the theme's palette.
pub const WHEELHOUSE_RICH_ATTR_COLOR_PALETTE: u32 = 8;
/// `value` is 0xRRGGBB.
pub const WHEELHOUSE_RICH_ATTR_COLOR_RGB: u32 = 9;
/// U+FFFC standing for an inline object: `value` indexes the objects.
pub const WHEELHOUSE_RICH_ATTR_INLINE_OBJECT: u32 = 10;
/// A background colour: `value` as WHEELHOUSE_RICH_ATTR_COLOR_PALETTE's.
pub const WHEELHOUSE_RICH_ATTR_BACKGROUND_PALETTE: u32 = 11;
/// `value` is 0xRRGGBB.
pub const WHEELHOUSE_RICH_ATTR_BACKGROUND_RGB: u32 = 12;
pub const WHEELHOUSE_RICH_ATTR_UNDERLINE: u32 = 13;
/// The theme's default colour as the text's: `value` is
/// WHEELHOUSE_RICH_DEFAULT_*. Inverse video swaps the defaults in.
pub const WHEELHOUSE_RICH_ATTR_COLOR_DEFAULT: u32 = 14;
/// The theme's default colour as the background: `value` is
/// WHEELHOUSE_RICH_DEFAULT_*.
pub const WHEELHOUSE_RICH_ATTR_BACKGROUND_DEFAULT: u32 = 15;

pub const WHEELHOUSE_RICH_DEFAULT_FOREGROUND: u32 = 0;
pub const WHEELHOUSE_RICH_DEFAULT_BACKGROUND: u32 = 1;

/// A Turn's role; NONE for any other node.
pub const WHEELHOUSE_RICH_ROLE_NONE: u32 = 0;
pub const WHEELHOUSE_RICH_ROLE_USER: u32 = 1;
pub const WHEELHOUSE_RICH_ROLE_ASSISTANT: u32 = 2;
pub const WHEELHOUSE_RICH_ROLE_SYSTEM: u32 = 3;

/// What a Section is; NONE for any other node.
pub const WHEELHOUSE_RICH_SECTION_NONE: u32 = 0;
pub const WHEELHOUSE_RICH_SECTION_TOOL: u32 = 1;
pub const WHEELHOUSE_RICH_SECTION_REASONING: u32 = 2;
/// A subagent's thread, inside the tool call that started it; its title is
/// the thread's id.
pub const WHEELHOUSE_RICH_SECTION_SUBAGENT: u32 = 3;
/// A message whose sender isn't the session's user or agent: its name is
/// the sender's.
pub const WHEELHOUSE_RICH_SECTION_MESSAGE: u32 = 4;
/// A harness notice or task notification: its name is what sent it.
pub const WHEELHOUSE_RICH_SECTION_NOTICE: u32 = 5;
/// A slash command or skill the user ran: its title is the command line,
/// its expansion inside.
pub const WHEELHOUSE_RICH_SECTION_COMMAND: u32 = 6;

/// A Section's tool kind.
pub const WHEELHOUSE_RICH_TOOL_OTHER: u32 = 0;
pub const WHEELHOUSE_RICH_TOOL_SHELL: u32 = 1;
pub const WHEELHOUSE_RICH_TOOL_EDIT: u32 = 2;
pub const WHEELHOUSE_RICH_TOOL_READ: u32 = 3;
pub const WHEELHOUSE_RICH_TOOL_SEARCH: u32 = 4;
pub const WHEELHOUSE_RICH_TOOL_AGENT: u32 = 5;
pub const WHEELHOUSE_RICH_TOOL_WEB: u32 = 6;
pub const WHEELHOUSE_RICH_TOOL_MCP: u32 = 7;

/// A Section's status; NONE for any other node.
pub const WHEELHOUSE_RICH_STATUS_NONE: u32 = 0;
/// Started, with no result yet (or reasoning still streaming).
pub const WHEELHOUSE_RICH_STATUS_PENDING: u32 = 1;
pub const WHEELHOUSE_RICH_STATUS_OK: u32 = 2;
pub const WHEELHOUSE_RICH_STATUS_FAILED: u32 = 3;
pub const WHEELHOUSE_RICH_STATUS_CANCELLED: u32 = 4;
/// Named by an Interrupt that hasn't been answered, such as an approval.
pub const WHEELHOUSE_RICH_STATUS_WAITING: u32 = 5;
/// A pending prompt's (#864), sent into the running turn or behind it; one
/// sent as the producer chose is PENDING. Its title says which.
pub const WHEELHOUSE_RICH_STATUS_STEERING: u32 = 6;
pub const WHEELHOUSE_RICH_STATUS_QUEUED: u32 = 7;

/// How a prompt is sent, for wheelhouse_rich_text_pend_user_message: as the
/// producer chooses, or with its `steer` or `queue` mode (#864).
pub const WHEELHOUSE_RICH_PENDING_SENT: u32 = 0;
pub const WHEELHOUSE_RICH_PENDING_STEERING: u32 = 1;
pub const WHEELHOUSE_RICH_PENDING_QUEUED: u32 = 2;

/// What a watched thread's input offers, the bits of
/// wheelhouse_rich_text_conversation_offers' mask: its `modes`, and
/// withdrawing a queued prompt before it starts.
pub const WHEELHOUSE_RICH_OFFERS_STEER: u32 = 1;
pub const WHEELHOUSE_RICH_OFFERS_QUEUE: u32 = 2;
pub const WHEELHOUSE_RICH_OFFERS_WITHDRAW: u32 = 4;

/// A Section's `duration_ms` when its call's start or end time isn't known:
/// compare against it before showing a duration.
pub const WHEELHOUSE_RICH_NO_DURATION: u64 = u64::MAX;

pub const WHEELHOUSE_RICH_TASK_NONE: u32 = 0;
pub const WHEELHOUSE_RICH_TASK_OPEN: u32 = 1;
pub const WHEELHOUSE_RICH_TASK_DONE: u32 = 2;

pub const WHEELHOUSE_RICH_ALERT_NONE: u32 = 0;
pub const WHEELHOUSE_RICH_ALERT_NOTE: u32 = 1;
pub const WHEELHOUSE_RICH_ALERT_TIP: u32 = 2;
pub const WHEELHOUSE_RICH_ALERT_IMPORTANT: u32 = 3;
pub const WHEELHOUSE_RICH_ALERT_WARNING: u32 = 4;
pub const WHEELHOUSE_RICH_ALERT_CAUTION: u32 = 5;

/// An A2UI surface Item's kind (surface's ItemKind).
pub const WHEELHOUSE_RICH_SURFACE_TEXT: u32 = 0;
pub const WHEELHOUSE_RICH_SURFACE_ROW: u32 = 1;
pub const WHEELHOUSE_RICH_SURFACE_COLUMN: u32 = 2;
pub const WHEELHOUSE_RICH_SURFACE_CARD: u32 = 3;
pub const WHEELHOUSE_RICH_SURFACE_DIVIDER: u32 = 4;
pub const WHEELHOUSE_RICH_SURFACE_BUTTON: u32 = 5;
/// A ChoicePicker; its Choices follow it.
pub const WHEELHOUSE_RICH_SURFACE_PICKER: u32 = 6;
pub const WHEELHOUSE_RICH_SURFACE_CHOICE: u32 = 7;
pub const WHEELHOUSE_RICH_SURFACE_TEXT_FIELD: u32 = 8;
pub const WHEELHOUSE_RICH_SURFACE_CHECK_BOX: u32 = 9;
pub const WHEELHOUSE_RICH_SURFACE_UNSUPPORTED: u32 = 10;

pub const WHEELHOUSE_RICH_SURFACE_VARIANT_DEFAULT: u32 = 0;
pub const WHEELHOUSE_RICH_SURFACE_VARIANT_PRIMARY: u32 = 1;
pub const WHEELHOUSE_RICH_SURFACE_VARIANT_BORDERLESS: u32 = 2;
pub const WHEELHOUSE_RICH_SURFACE_VARIANT_CAPTION: u32 = 3;
pub const WHEELHOUSE_RICH_SURFACE_VARIANT_MULTIPLE: u32 = 4;
pub const WHEELHOUSE_RICH_SURFACE_VARIANT_OBSCURED: u32 = 5;
pub const WHEELHOUSE_RICH_SURFACE_VARIANT_LONG_TEXT: u32 = 6;
pub const WHEELHOUSE_RICH_SURFACE_VARIANT_NUMBER: u32 = 7;

pub const WHEELHOUSE_RICH_ALIGN_NONE: u32 = 0;
pub const WHEELHOUSE_RICH_ALIGN_LEFT: u32 = 1;
pub const WHEELHOUSE_RICH_ALIGN_CENTER: u32 = 2;
pub const WHEELHOUSE_RICH_ALIGN_RIGHT: u32 = 3;

/// An entry: a Block, or a Container's header or footer row.
pub const WHEELHOUSE_RICH_PART_BLOCK: u32 = 0;
pub const WHEELHOUSE_RICH_PART_HEADER: u32 = 1;
pub const WHEELHOUSE_RICH_PART_FOOTER: u32 = 2;

/// The Scroll Anchor's place in its entry: a text position, or a fraction
/// of its height (an Embed's, or a row's).
pub const WHEELHOUSE_RICH_POSITION_TEXT: u32 = 0;
pub const WHEELHOUSE_RICH_POSITION_FRACTION: u32 = 1;

pub const WHEELHOUSE_RICH_COPY_PLAIN: u32 = 0;
pub const WHEELHOUSE_RICH_COPY_HTML: u32 = 1;
pub const WHEELHOUSE_RICH_COPY_MARKDOWN: u32 = 2;

/// What a Container's hover action does (wheelhouse#546), and the bits of
/// wheelhouse_rich_text_actions' mask.
/// A Turn's markdown as plain text, without reasoning or tool calls.
pub const WHEELHOUSE_RICH_ACTION_MESSAGE: u32 = 1;
/// A tool call's output, without its ANSI escapes.
pub const WHEELHOUSE_RICH_ACTION_TOOL_OUTPUT: u32 = 2;
/// A tool call's `command` argument.
pub const WHEELHOUSE_RICH_ACTION_COMMAND: u32 = 4;
/// Withdraws a queued prompt before it starts (#864): not a copy, see
/// wheelhouse_rich_text_removable.
pub const WHEELHOUSE_RICH_ACTION_REMOVE: u32 = 8;

pub const WHEELHOUSE_RICH_FIND_REGEX: u32 = 1;
pub const WHEELHOUSE_RICH_FIND_CASE_SENSITIVE: u32 = 2;

pub const WHEELHOUSE_RICH_ROOT_KEY: u64 = 0x5249_4348_5445_5854;
const _: () = assert!(WHEELHOUSE_RICH_ROOT_KEY == Key::ROOT.0);
// WheelhouseRichFindStatus says so.
const _: () = assert!(MATCH_LIMIT == 100_000);

/// Bytes `start` to `start + len` of a node's text.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichSpan {
    pub start: u32,
    pub len: u32,
    /// WHEELHOUSE_RICH_ATTR_*.
    pub attr: u32,
    /// What the attribute names (see each WHEELHOUSE_RICH_ATTR_*), else 0.
    pub value: u32,
    /// A link's reference label (in the strings), or WHEELHOUSE_NONE.
    pub reference: usize,
}

/// An object laid out inline as a box. Nothing makes one yet.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichObject {
    pub media_type: Text,
    pub source: Text,
    pub alt: Text,
    /// Size hints in the host's units, or 0.
    pub width: u32,
    pub height: u32,
}

/// Bytes `start` to `start + len` of its Embed's text.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichCell {
    pub start: u32,
    pub len: u32,
}

/// An A2UI surface's component (#695), resolved for drawing, in pre-order:
/// its children follow it one `depth` deeper.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichSurfaceItem {
    /// Its component's; a Choice's is its Picker's. Inputs name it.
    pub id: Text,
    /// WHEELHOUSE_RICH_SURFACE_*.
    pub kind: u32,
    pub depth: u32,
    /// WHEELHOUSE_RICH_SURFACE_VARIANT_*.
    pub variant: u32,
    /// A Text's, a Button's label, a Choice's label, a TextField's value.
    pub text: Text,
    /// A Picker's, a TextField's or a CheckBox's label.
    pub label: Text,
    /// A Choice's description, a TextField's placeholder.
    pub detail: Text,
    /// A Choice's value, which choosing it sends.
    pub value: Text,
    pub strong: u32,
    /// A chosen Choice, a checked CheckBox.
    pub on: u32,
    /// A Button whose checks pass.
    pub enabled: u32,
}

/// A node's content, without its children. An array with a count of 0 has a
/// pointer that is not NULL but must not be read.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichNode {
    pub key: u64,
    /// WHEELHOUSE_RICH_KIND_* (a Container below 16, a Block from 16).
    pub kind: u32,
    /// Changes whenever its content does: cache layout by (key, version).
    pub version: u64,
    pub level: u32,
    /// Front matter: kept, but not shown.
    pub hidden: u32,
    pub text: Text,
    pub spans: *const WheelhouseRichSpan,
    pub span_count: usize,
    pub strings: *const Text,
    pub string_count: usize,
    pub objects: *const WheelhouseRichObject,
    pub object_count: usize,
    /// A list's.
    pub ordered: u32,
    pub start: u64,
    pub tight: u32,
    /// A list item's WHEELHOUSE_RICH_TASK_*.
    pub task: u32,
    /// A quote's WHEELHOUSE_RICH_ALERT_*.
    pub alert: u32,
    /// A footnote's.
    pub label: Text,
    /// A code Block's info string's first word.
    pub language: Text,
    /// An Embed's.
    pub media_type: Text,
    /// A table's columns' WHEELHOUSE_RICH_ALIGN_*, and its cells row by row,
    /// the header row first.
    pub alignments: *const u32,
    pub column_count: usize,
    pub cells: *const WheelhouseRichCell,
    pub row_count: usize,
    /// An A2UI surface Embed's components.
    pub surface: *const WheelhouseRichSurfaceItem,
    pub surface_count: usize,
    /// A Turn's WHEELHOUSE_RICH_ROLE_*.
    pub role: u32,
    /// A Section's WHEELHOUSE_RICH_SECTION_*.
    pub section: u32,
    /// A Section's WHEELHOUSE_RICH_TOOL_*.
    pub tool: u32,
    /// A Section's WHEELHOUSE_RICH_STATUS_*.
    pub status: u32,
    /// A tool Section's tool name, such as `Bash`.
    pub name: Text,
    /// A tool Section's input summary; a subagent's thread id.
    pub title: Text,
    /// A tool Section's, from its start to its result, or
    /// WHEELHOUSE_RICH_NO_DURATION.
    pub duration_ms: u64,
    /// A Tool Run's calls by kind, such as "Ran 3 commands · edited 2 files ·
    /// 1 failed".
    pub summary: Text,
    /// How many of a Tool Run's calls failed or were cancelled.
    pub failed: u32,
    /// Where in `summary` its failures start: its length if none failed.
    pub failed_at: u32,
}

/// As ListOpView, with a Rich Text key: INSERT reads `at` and `key`, REMOVE
/// `at`, MOVE `from` and `to`; the others are WHEELHOUSE_NONE and 0.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichListOp {
    pub kind: u32,
    pub at: usize,
    pub from: usize,
    pub to: usize,
    pub key: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichOp {
    /// WHEELHOUSE_RICH_OP_*.
    pub kind: u32,
    /// The node upserted or removed, or the parent whose children change.
    pub key: u64,
    /// A CHILDREN op's.
    pub list: *const WheelhouseRichListOp,
    pub list_count: usize,
}

#[derive(Default)]
struct NodeArrays {
    spans: (usize, usize),
    strings: (usize, usize),
    objects: (usize, usize),
    alignments: (usize, usize),
    cells: (usize, usize),
    surface: (usize, usize),
}

#[derive(Default)]
struct Buffers {
    spans: Vec<WheelhouseRichSpan>,
    strings: Vec<Text>,
    objects: Vec<WheelhouseRichObject>,
    alignments: Vec<u32>,
    cells: Vec<WheelhouseRichCell>,
    surface: Vec<WheelhouseRichSurfaceItem>,
}

fn surface_kind(kind: SurfaceKind) -> u32 {
    match kind {
        SurfaceKind::Text => WHEELHOUSE_RICH_SURFACE_TEXT,
        SurfaceKind::Row => WHEELHOUSE_RICH_SURFACE_ROW,
        SurfaceKind::Column => WHEELHOUSE_RICH_SURFACE_COLUMN,
        SurfaceKind::Card => WHEELHOUSE_RICH_SURFACE_CARD,
        SurfaceKind::Divider => WHEELHOUSE_RICH_SURFACE_DIVIDER,
        SurfaceKind::Button => WHEELHOUSE_RICH_SURFACE_BUTTON,
        SurfaceKind::Picker => WHEELHOUSE_RICH_SURFACE_PICKER,
        SurfaceKind::Choice => WHEELHOUSE_RICH_SURFACE_CHOICE,
        SurfaceKind::TextField => WHEELHOUSE_RICH_SURFACE_TEXT_FIELD,
        SurfaceKind::CheckBox => WHEELHOUSE_RICH_SURFACE_CHECK_BOX,
        SurfaceKind::Unsupported => WHEELHOUSE_RICH_SURFACE_UNSUPPORTED,
    }
}

fn surface_variant(variant: SurfaceVariant) -> u32 {
    match variant {
        SurfaceVariant::Default => WHEELHOUSE_RICH_SURFACE_VARIANT_DEFAULT,
        SurfaceVariant::Primary => WHEELHOUSE_RICH_SURFACE_VARIANT_PRIMARY,
        SurfaceVariant::Borderless => WHEELHOUSE_RICH_SURFACE_VARIANT_BORDERLESS,
        SurfaceVariant::Caption => WHEELHOUSE_RICH_SURFACE_VARIANT_CAPTION,
        SurfaceVariant::Multiple => WHEELHOUSE_RICH_SURFACE_VARIANT_MULTIPLE,
        SurfaceVariant::Obscured => WHEELHOUSE_RICH_SURFACE_VARIANT_OBSCURED,
        SurfaceVariant::LongText => WHEELHOUSE_RICH_SURFACE_VARIANT_LONG_TEXT,
        SurfaceVariant::Number => WHEELHOUSE_RICH_SURFACE_VARIANT_NUMBER,
    }
}

fn color_attr(color: Color, background: bool) -> u32 {
    match (color, background) {
        (Color::Palette(_), false) => WHEELHOUSE_RICH_ATTR_COLOR_PALETTE,
        (Color::Rgb(..), false) => WHEELHOUSE_RICH_ATTR_COLOR_RGB,
        (Color::Foreground | Color::Background, false) => WHEELHOUSE_RICH_ATTR_COLOR_DEFAULT,
        (Color::Palette(_), true) => WHEELHOUSE_RICH_ATTR_BACKGROUND_PALETTE,
        (Color::Rgb(..), true) => WHEELHOUSE_RICH_ATTR_BACKGROUND_RGB,
        (Color::Foreground | Color::Background, true) => WHEELHOUSE_RICH_ATTR_BACKGROUND_DEFAULT,
    }
}

fn color_value(color: Color) -> u32 {
    match color {
        Color::Palette(index) => u32::from(index),
        Color::Rgb(r, g, b) => (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
        Color::Foreground => WHEELHOUSE_RICH_DEFAULT_FOREGROUND,
        Color::Background => WHEELHOUSE_RICH_DEFAULT_BACKGROUND,
    }
}

/// A Container's role, kind and status, by Detail.
struct Header<'a> {
    role: u32,
    section: u32,
    tool: u32,
    status: u32,
    name: &'a str,
    title: &'a str,
    duration_ms: u64,
    summary: &'a str,
    failed: u32,
    failed_at: u32,
}

fn header(detail: &Detail) -> Header<'_> {
    let mut out = Header {
        role: WHEELHOUSE_RICH_ROLE_NONE,
        section: WHEELHOUSE_RICH_SECTION_NONE,
        tool: 0,
        status: WHEELHOUSE_RICH_STATUS_NONE,
        name: "",
        title: "",
        duration_ms: WHEELHOUSE_RICH_NO_DURATION,
        summary: "",
        failed: 0,
        failed_at: 0,
    };
    match detail {
        Detail::Turn { role, pending } => {
            out.role = match role {
                Role::User => WHEELHOUSE_RICH_ROLE_USER,
                Role::Assistant => WHEELHOUSE_RICH_ROLE_ASSISTANT,
                Role::System => WHEELHOUSE_RICH_ROLE_SYSTEM,
            };
            // A prompt not yet echoed reads as pending, as a running call does.
            (out.status, out.title) = match pending {
                None => (WHEELHOUSE_RICH_STATUS_NONE, ""),
                Some(Pending::Sent) => (WHEELHOUSE_RICH_STATUS_PENDING, ""),
                Some(Pending::Steering) => (WHEELHOUSE_RICH_STATUS_STEERING, "Steering"),
                Some(Pending::Queued) => (WHEELHOUSE_RICH_STATUS_QUEUED, "Queued"),
            };
        }
        Detail::Section { section, name, title, tool, status, duration_ms } => {
            out.section = match section {
                SectionKind::Tool => WHEELHOUSE_RICH_SECTION_TOOL,
                SectionKind::Reasoning => WHEELHOUSE_RICH_SECTION_REASONING,
                SectionKind::Subagent => WHEELHOUSE_RICH_SECTION_SUBAGENT,
                SectionKind::Message => WHEELHOUSE_RICH_SECTION_MESSAGE,
                SectionKind::Notice => WHEELHOUSE_RICH_SECTION_NOTICE,
                SectionKind::Command => WHEELHOUSE_RICH_SECTION_COMMAND,
            };
            out.tool = match tool {
                ToolKind::Other => WHEELHOUSE_RICH_TOOL_OTHER,
                ToolKind::Shell => WHEELHOUSE_RICH_TOOL_SHELL,
                ToolKind::Edit => WHEELHOUSE_RICH_TOOL_EDIT,
                ToolKind::Read => WHEELHOUSE_RICH_TOOL_READ,
                ToolKind::Search => WHEELHOUSE_RICH_TOOL_SEARCH,
                ToolKind::Agent => WHEELHOUSE_RICH_TOOL_AGENT,
                ToolKind::Web => WHEELHOUSE_RICH_TOOL_WEB,
                ToolKind::Mcp => WHEELHOUSE_RICH_TOOL_MCP,
            };
            out.status = match status {
                ToolStatus::Pending => WHEELHOUSE_RICH_STATUS_PENDING,
                ToolStatus::Ok => WHEELHOUSE_RICH_STATUS_OK,
                ToolStatus::Failed => WHEELHOUSE_RICH_STATUS_FAILED,
                ToolStatus::Cancelled => WHEELHOUSE_RICH_STATUS_CANCELLED,
                ToolStatus::Waiting => WHEELHOUSE_RICH_STATUS_WAITING,
            };
            (out.name, out.title) = (name, title);
            out.duration_ms = duration_ms.unwrap_or(WHEELHOUSE_RICH_NO_DURATION);
        }
        Detail::ToolRun(summary) => (out.summary, out.failed, out.failed_at) = (&summary.text, summary.failed, summary.failed_at),
        _ => {}
    }
    out
}

fn range<T>(items: &[T], (first, count): (usize, usize)) -> *const T {
    if count == 0 {
        // Non-NULL and aligned, as the header's empty arrays are.
        return ptr::NonNull::dangling().as_ptr();
    }
    items[first..first + count].as_ptr()
}

fn push<T>(vec: &mut Vec<T>, items: impl IntoIterator<Item = T>) -> (usize, usize) {
    let first = vec.len();
    vec.extend(items);
    (first, vec.len() - first)
}

impl Buffers {
    /// The node's strings must outlive the buffers.
    fn add(&mut self, content: &NodeContent) -> NodeArrays {
        let spans = push(
            &mut self.spans,
            content.spans.iter().map(|span| {
                let (attr, value, reference) = match span.attr {
                    Attr::Emphasis => (WHEELHOUSE_RICH_ATTR_EMPHASIS, 0, NONE),
                    Attr::Strong => (WHEELHOUSE_RICH_ATTR_STRONG, 0, NONE),
                    Attr::Code => (WHEELHOUSE_RICH_ATTR_CODE, 0, NONE),
                    Attr::Strikethrough => (WHEELHOUSE_RICH_ATTR_STRIKETHROUGH, 0, NONE),
                    Attr::Math => (WHEELHOUSE_RICH_ATTR_MATH, 0, NONE),
                    Attr::DisplayMath => (WHEELHOUSE_RICH_ATTR_DISPLAY_MATH, 0, NONE),
                    Attr::Link { target, reference } => {
                        (WHEELHOUSE_RICH_ATTR_LINK, target, if reference == NO_STRING { NONE } else { reference as usize })
                    }
                    Attr::FootnoteReference { label } => (WHEELHOUSE_RICH_ATTR_FOOTNOTE_REFERENCE, label, NONE),
                    Attr::Color(color) => (color_attr(color, false), color_value(color), NONE),
                    Attr::Background(color) => (color_attr(color, true), color_value(color), NONE),
                    Attr::Underline => (WHEELHOUSE_RICH_ATTR_UNDERLINE, 0, NONE),
                    Attr::InlineObject { object } => (WHEELHOUSE_RICH_ATTR_INLINE_OBJECT, object, NONE),
                };
                WheelhouseRichSpan { start: span.start, len: span.len, attr, value, reference }
            }),
        );
        let strings = push(&mut self.strings, content.strings.iter().map(|s| Text::borrowed(s)));
        let objects = push(
            &mut self.objects,
            content.objects.iter().map(|o| WheelhouseRichObject {
                media_type: Text::borrowed(&o.media_type),
                source: Text::borrowed(&o.source),
                alt: Text::borrowed(&o.alt),
                width: o.width,
                height: o.height,
            }),
        );
        let (alignments, cells) = match &content.detail {
            Detail::Embed { table: Some(table), .. } => {
                let columns = table.alignments.len();
                let alignments = push(
                    &mut self.alignments,
                    table.alignments.iter().map(|a| match a {
                        Align::None => WHEELHOUSE_RICH_ALIGN_NONE,
                        Align::Left => WHEELHOUSE_RICH_ALIGN_LEFT,
                        Align::Center => WHEELHOUSE_RICH_ALIGN_CENTER,
                        Align::Right => WHEELHOUSE_RICH_ALIGN_RIGHT,
                    }),
                );
                let cells = push(
                    &mut self.cells,
                    table.rows.iter().flat_map(|row| {
                        (0..columns).map(|c| {
                            row.get(c).map_or(WheelhouseRichCell { start: 0, len: 0 }, |cell| WheelhouseRichCell {
                                start: cell.start,
                                len: cell.len,
                            })
                        })
                    }),
                );
                (alignments, cells)
            }
            _ => ((0, 0), (0, 0)),
        };
        let surface = match &content.detail {
            Detail::Embed { surface: Some(items), .. } => push(
                &mut self.surface,
                items.iter().map(|i| WheelhouseRichSurfaceItem {
                    id: Text::borrowed(&i.id),
                    kind: surface_kind(i.kind),
                    depth: i.depth,
                    variant: surface_variant(i.variant),
                    text: Text::borrowed(&i.text),
                    label: Text::borrowed(&i.label),
                    detail: Text::borrowed(&i.detail),
                    value: Text::borrowed(&i.value),
                    strong: u32::from(i.strong),
                    on: u32::from(i.on),
                    enabled: u32::from(i.enabled),
                }),
            ),
            _ => (0, 0),
        };
        NodeArrays { spans, strings, objects, alignments, cells, surface }
    }

    fn view(&self, content: &NodeContent, arrays: &NodeArrays) -> WheelhouseRichNode {
        let (ordered, start, tight) = match &content.detail {
            Detail::List { ordered, start, tight } => (u32::from(*ordered), *start, u32::from(*tight)),
            _ => (0, 0, 0),
        };
        let task = match &content.detail {
            Detail::Item { task: Some(true) } => WHEELHOUSE_RICH_TASK_DONE,
            Detail::Item { task: Some(false) } => WHEELHOUSE_RICH_TASK_OPEN,
            _ => WHEELHOUSE_RICH_TASK_NONE,
        };
        let alert = match &content.detail {
            Detail::Quote { alert: Some(alert) } => match alert {
                Alert::Note => WHEELHOUSE_RICH_ALERT_NOTE,
                Alert::Tip => WHEELHOUSE_RICH_ALERT_TIP,
                Alert::Important => WHEELHOUSE_RICH_ALERT_IMPORTANT,
                Alert::Warning => WHEELHOUSE_RICH_ALERT_WARNING,
                Alert::Caution => WHEELHOUSE_RICH_ALERT_CAUTION,
            },
            _ => WHEELHOUSE_RICH_ALERT_NONE,
        };
        let text_of = |detail: &Detail, pick: fn(&Detail) -> Option<&str>| Text::borrowed(pick(detail).unwrap_or(""));
        let head = header(&content.detail);
        WheelhouseRichNode {
            key: content.key.0,
            kind: content.kind as u32,
            version: content.version,
            level: u32::from(content.level),
            hidden: u32::from(content.hidden),
            text: Text::borrowed(&content.text),
            spans: range(&self.spans, arrays.spans),
            span_count: arrays.spans.1,
            strings: range(&self.strings, arrays.strings),
            string_count: arrays.strings.1,
            objects: range(&self.objects, arrays.objects),
            object_count: arrays.objects.1,
            ordered,
            start,
            tight,
            task,
            alert,
            label: text_of(&content.detail, |d| match d {
                Detail::Footnote { label } => Some(label),
                _ => None,
            }),
            language: text_of(&content.detail, |d| match d {
                Detail::Code { language } => Some(language),
                _ => None,
            }),
            media_type: text_of(&content.detail, |d| match d {
                Detail::Embed { media_type, .. } => Some(media_type),
                _ => None,
            }),
            alignments: range(&self.alignments, arrays.alignments),
            column_count: arrays.alignments.1,
            cells: range(&self.cells, arrays.cells),
            row_count: arrays.cells.1.checked_div(arrays.alignments.1).unwrap_or(0),
            surface: range(&self.surface, arrays.surface),
            surface_count: arrays.surface.1,
            role: head.role,
            section: head.section,
            tool: head.tool,
            status: head.status,
            name: Text::borrowed(head.name),
            title: Text::borrowed(head.title),
            duration_ms: head.duration_ms,
            summary: Text::borrowed(head.summary),
            failed: head.failed,
            failed_at: head.failed_at,
        }
    }
}

struct OpData {
    kind: u32,
    key: u64,
    /// An upsert's content and arrays.
    node: Option<(usize, NodeArrays)>,
    list: (usize, usize),
}

pub struct WheelhouseRichDelta {
    generation: u64,
    snapshot: bool,
    ops: Vec<OpData>,
    contents: Vec<NodeContent>,
    buffers: Buffers,
    lists: Vec<WheelhouseRichListOp>,
}

impl WheelhouseRichDelta {
    fn of(delta: Delta) -> Self {
        let mut out = Self {
            generation: delta.generation,
            snapshot: delta.snapshot,
            ops: vec![],
            contents: vec![],
            buffers: Buffers::default(),
            lists: vec![],
        };
        for op in delta.ops {
            let data = match op {
                Op::Upsert(content) => {
                    let key = content.key.0;
                    out.contents.push(*content);
                    let index = out.contents.len() - 1;
                    // The strings stay where they are: contents never grows
                    // past this loop's pushes, and a String's bytes don't move
                    // with it.
                    let arrays = out.buffers.add(&out.contents[index]);
                    OpData { kind: WHEELHOUSE_RICH_OP_UPSERT, key, node: Some((index, arrays)), list: (0, 0) }
                }
                Op::Remove(key) => OpData { kind: WHEELHOUSE_RICH_OP_REMOVE, key: key.0, node: None, list: (0, 0) },
                Op::Children { parent, ops } => {
                    let list = push(
                        &mut out.lists,
                        ops.iter().map(|op| match *op {
                            ListOp::Insert { at, key } => {
                                WheelhouseRichListOp { kind: WHEELHOUSE_LIST_INSERT, at, from: NONE, to: NONE, key: key.0 }
                            }
                            ListOp::Remove { at } => {
                                WheelhouseRichListOp { kind: WHEELHOUSE_LIST_REMOVE, at, from: NONE, to: NONE, key: 0 }
                            }
                            ListOp::Move { from, to } => WheelhouseRichListOp { kind: WHEELHOUSE_LIST_MOVE, at: NONE, from, to, key: 0 },
                        }),
                    );
                    OpData { kind: WHEELHOUSE_RICH_OP_CHILDREN, key: parent.0, node: None, list }
                }
            };
            out.ops.push(data);
        }
        // From here a delta is only read (its accessors take it by const
        // pointer), so the views they build into its vectors stay valid.
        out
    }
}

/// A markdown document and its subscribers. Calls on one are serialised by
/// the host.
pub struct WheelhouseRichText {
    pub(crate) rich: RichText,
    poisoned: bool,
    /// What the last window points into.
    window: Vec<WheelhouseRichWindowEntry>,
    /// The last Window read, kept for its entries' buffer.
    read: Window,
    /// The last lines the host gave wheelhouse_rich_text_place.
    lines: Vec<Line>,
}

impl WheelhouseRichText {
    pub(crate) fn new(rich: RichText) -> WheelhouseRichText {
        let read = Window { top: 0.0, viewport: 0.0, total: 0.0, at_end: false, new: 0, entries: vec![] };
        WheelhouseRichText { rich, poisoned: false, window: vec![], read, lines: vec![] }
    }
}

impl Handle for WheelhouseRichText {
    const NAME: &'static str = "rich text";
    fn poisoned(&mut self) -> &mut bool {
        &mut self.poisoned
    }
}

/// Byte offsets are 32-bit, so a document is under 4 GiB.
/// Checked after decoding: each invalid byte's U+FFFD takes three.
unsafe fn markdown(text: Text) -> Result<String, String> {
    let source = String::from_utf8_lossy(slice(text.data, text.len)?).into_owned();
    if u32::try_from(source.len()).is_err() {
        return Err("markdown of 4 GiB or more".into());
    }
    Ok(source)
}

/// Open UTF-8 markdown under 4 GiB; free it with wheelhouse_rich_text_free.
/// NULL with an error on invalid input (a NULL pointer with a length, or 4
/// GiB or more) or if parsing panicked.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_open(markdown_text: Text, error_out: *mut *mut c_char) -> *mut WheelhouseRichText {
    pure(error_out, || {
        let rich = RichText::open(&markdown(markdown_text)?);
        Ok(Box::into_raw(Box::new(WheelhouseRichText::new(rich))))
    })
    .unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_free(h: *mut WheelhouseRichText) {
    if !h.is_null() {
        // A panic must not unwind into C, even from a poisoned handle's drop.
        let _ = catch_unwind(AssertUnwindSafe(|| drop(Box::from_raw(h))));
    }
}

/// Parse the whole document again (under 4 GiB): unchanged nodes keep their
/// versions. Deltas already polled stay valid. `changed_out` (if not NULL)
/// gets 1 if anything changed, and 0 otherwise or on an error.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_reload(
    h: *mut WheelhouseRichText,
    markdown_text: Text,
    changed_out: *mut u32,
    error_out: *mut *mut c_char,
) -> u32 {
    if let Some(out) = changed_out.as_mut() {
        *out = 0;
    }
    run(h, error_out, |h| {
        let source = markdown(markdown_text)?;
        let changed = h.rich.reload(&source);
        if let Some(out) = changed_out.as_mut() {
            *out = u32::from(changed);
        }
        Ok(())
    })
    .is_some() as u32
}

/// Open a conversation from contract JSON Lines (wheelhouse#548): its
/// newest items are ingested now, and wheelhouse_rich_text_backfill fills in
/// the rest. A last line without its newline counts if it is a whole JSON
/// object. Lines that aren't events are skipped. Free it with
/// wheelhouse_rich_text_free. NULL with an error on invalid input.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_open_conversation(jsonl: Text, error_out: *mut *mut c_char) -> *mut WheelhouseRichText {
    pure(error_out, || {
        let rich = RichText::open_conversation(slice(jsonl.data, jsonl.len)?);
        Ok(Box::into_raw(Box::new(WheelhouseRichText::new(rich))))
    })
    .unwrap_or(ptr::null_mut())
}

/// One thread of a conversation (`thread`, a subagent's) at the root: what a
/// View of that thread alone shows. Otherwise as
/// wheelhouse_rich_text_open_conversation.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_open_thread(
    jsonl: Text,
    thread: Text,
    error_out: *mut *mut c_char,
) -> *mut WheelhouseRichText {
    pure(error_out, || {
        let rich = RichText::open_thread(slice(jsonl.data, jsonl.len)?, &thread.read()?);
        Ok(Box::into_raw(Box::new(WheelhouseRichText::new(rich))))
    })
    .unwrap_or(ptr::null_mut())
}

/// Bytes appended to a conversation's file, in any pieces: a line waits for
/// its newline. `changed_out` (if not NULL) gets 1 if anything changed. An
/// error for a markdown document.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_append(
    h: *mut WheelhouseRichText,
    bytes: Text,
    changed_out: *mut u32,
    error_out: *mut *mut c_char,
) -> u32 {
    if let Some(out) = changed_out.as_mut() {
        *out = 0;
    }
    run(h, error_out, |h| {
        if !h.rich.is_conversation() {
            return Err("not a conversation".into());
        }
        let changed = h.rich.append(slice(bytes.data, bytes.len)?);
        if let Some(out) = changed_out.as_mut() {
            *out = u32::from(changed);
        }
        Ok(())
    })
    .is_some() as u32
}

/// Ingest a conversation's earlier lines for about `budget_us`
/// microseconds (0 for the default, about 2 ms), inserting them at the
/// front: call it once per poll until `remaining_out` (if not NULL) gets 0,
/// the bytes left to read. Each View's anchor keeps it still. A markdown
/// document has none left.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_backfill(
    h: *mut WheelhouseRichText,
    budget_us: u64,
    remaining_out: *mut u64,
    error_out: *mut *mut c_char,
) -> u32 {
    if let Some(out) = remaining_out.as_mut() {
        *out = 0;
    }
    run(h, error_out, |h| {
        let budget = if budget_us == 0 { BACKFILL_BUDGET } else { Duration::from_micros(budget_us) };
        let started = Instant::now();
        let left = h.rich.backfill(budget, || started.elapsed());
        if let Some(out) = remaining_out.as_mut() {
            *out = left as u64;
        }
        Ok(())
    })
    .is_some() as u32
}

/// A node's Container role, kind and status, and a Tool Run's summary, as a
/// delta's node has them.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichContainer {
    /// WHEELHOUSE_RICH_KIND_*.
    pub kind: u32,
    pub role: u32,
    pub section: u32,
    pub tool: u32,
    pub status: u32,
    pub name: Text,
    pub title: Text,
    pub duration_ms: u64,
    pub summary: Text,
    pub failed: u32,
    pub failed_at: u32,
}

/// The node `key`'s Container fields, borrowed from the handle until the
/// next call that changes it. An error for a key not in the tree.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_container(
    h: *mut WheelhouseRichText,
    key: u64,
    out: *mut WheelhouseRichContainer,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let out = out.as_mut().ok_or("null output")?;
        let doc = h.rich.doc();
        let id = doc.get(Key(key)).ok_or("no such node")?;
        let head = header(doc.detail(id));
        *out = WheelhouseRichContainer {
            kind: doc.kind(id) as u32,
            role: head.role,
            section: head.section,
            tool: head.tool,
            status: head.status,
            name: Text::borrowed(head.name),
            title: Text::borrowed(head.title),
            duration_ms: head.duration_ms,
            summary: Text::borrowed(head.summary),
            failed: head.failed,
            failed_at: head.failed_at,
        };
        Ok(())
    })
    .is_some() as u32
}

/// It rises with each reload that changes something. 0 for NULL.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_generation(h: *mut WheelhouseRichText) -> u64 {
    h.as_ref().map_or(0, |h| h.rich.generation())
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_subscribe(h: *mut WheelhouseRichText, out: *mut u64, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| {
        let out = out.as_mut().ok_or("null output")?;
        *out = h.rich.subscribe().0;
        Ok(())
    })
    .is_some() as u32
}

/// 0 (no error) for a subscription that doesn't exist.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_unsubscribe(
    h: *mut WheelhouseRichText,
    subscription: u64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| Ok(h.rich.unsubscribe(SubscriptionId(subscription)))).unwrap_or(false) as u32
}

/// 1 if a poll has something to deliver; 0 with an error for an unknown
/// subscription.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_changed_since(
    h: *mut WheelhouseRichText,
    subscription: u64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| h.rich.changed_since(SubscriptionId(subscription)).map_err(|e| e.to_string())).unwrap_or(false) as u32
}

/// What changed since this subscription's last delta: a snapshot for its
/// first, and for one that fell off the change ring's end. NULL with no
/// error when nothing changed. Release it with wheelhouse_rich_delta_release.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_poll(
    h: *mut WheelhouseRichText,
    subscription: u64,
    error_out: *mut *mut c_char,
) -> *mut WheelhouseRichDelta {
    run(h, error_out, |h| {
        let delta = h.rich.poll(SubscriptionId(subscription)).map_err(|e| e.to_string())?;
        Ok(delta.map(|delta| Box::into_raw(Box::new(WheelhouseRichDelta::of(delta)))))
    })
    .flatten()
    .unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_delta_generation(delta: *const WheelhouseRichDelta) -> u64 {
    delta.as_ref().map_or(0, |d| d.generation)
}

/// 1 for a snapshot: clear the model before applying it.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_delta_is_snapshot(delta: *const WheelhouseRichDelta) -> u32 {
    delta.as_ref().map_or(0, |d| u32::from(d.snapshot))
}

/// Removes come first, then upserts in document order, then child lists.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_delta_op_count(delta: *const WheelhouseRichDelta) -> usize {
    delta.as_ref().map_or(0, |d| d.ops.len())
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_delta_op(delta: *const WheelhouseRichDelta, index: usize, out: *mut WheelhouseRichOp) -> u32 {
    let (Some(d), Some(out)) = (delta.as_ref(), out.as_mut()) else { return 0 };
    let Some(op) = d.ops.get(index) else { return 0 };
    *out = WheelhouseRichOp { kind: op.kind, key: op.key, list: range(&d.lists, op.list), list_count: op.list.1 };
    1
}

/// An UPSERT op's node; 0 for another op.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_delta_node(delta: *const WheelhouseRichDelta, index: usize, out: *mut WheelhouseRichNode) -> u32 {
    let (Some(d), Some(out)) = (delta.as_ref(), out.as_mut()) else { return 0 };
    let Some((content, arrays)) = d.ops.get(index).and_then(|op| op.node.as_ref()) else { return 0 };
    *out = d.buffers.view(&d.contents[*content], arrays);
    1
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_delta_release(delta: *mut WheelhouseRichDelta) {
    if !delta.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| drop(Box::from_raw(delta))));
    }
}

fn part(part: u32) -> Result<Part, String> {
    match part {
        WHEELHOUSE_RICH_PART_BLOCK => Ok(Part::Block),
        WHEELHOUSE_RICH_PART_HEADER => Ok(Part::Header),
        WHEELHOUSE_RICH_PART_FOOTER => Ok(Part::Footer),
        _ => Err(format!("unknown part {part}")),
    }
}

/// NaN or infinity would stay in the height index's sums for good.
fn finite(values: &[f64]) -> Result<(), String> {
    match values.iter().all(|v| v.is_finite()) {
        true => Ok(()),
        false => Err("not a finite number".into()),
    }
}

unsafe fn view<T>(
    h: *mut WheelhouseRichText,
    subscription: u64,
    error_out: *mut *mut c_char,
    f: impl FnOnce(&Tree, &mut View) -> Result<T, String>,
) -> Option<T> {
    run(h, error_out, |h| {
        let (doc, view) = h.rich.view_mut(SubscriptionId(subscription)).map_err(|e| e.to_string())?;
        f(doc, view)
    })
}

/// In the host's units.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_set_viewport(
    h: *mut WheelhouseRichText,
    subscription: u64,
    height: f64,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |_, view| {
        finite(&[height])?;
        view.set_viewport(height);
        Ok(())
    })
    .is_some() as u32
}

/// For estimating unmeasured heights. On a width change every measured
/// height becomes an estimate scaled by the width ratio, until measured
/// again.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_set_metrics(
    h: *mut WheelhouseRichText,
    subscription: u64,
    width: f32,
    line_height: f32,
    chars_per_line: f32,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |doc, view| {
        finite(&[width.into(), line_height.into(), chars_per_line.into()])?;
        view.set_metrics(doc, Metrics { width, line_height, chars_per_line });
        Ok(())
    })
    .is_some() as u32
}

/// The host measured an entry (WHEELHOUSE_RICH_PART_*) `height` high at
/// `width`.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_set_height(
    h: *mut WheelhouseRichText,
    subscription: u64,
    key: u64,
    entry_part: u32,
    height: f32,
    width: f32,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |doc, view| {
        finite(&[height.into(), width.into()])?;
        view.set_height(doc, Key(key), part(entry_part)?, height, width)
    })
    .is_some() as u32
}

/// Scrolling up breaks follow-tail, and reaching the bottom re-arms it.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_scroll_by(
    h: *mut WheelhouseRichText,
    subscription: u64,
    delta: f64,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |doc, view| {
        finite(&[delta])?;
        view.scroll_by(doc, delta);
        Ok(())
    })
    .is_some() as u32
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_scroll_to_end(
    h: *mut WheelhouseRichText,
    subscription: u64,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |_, view| {
        view.scroll_to_end();
        Ok(())
    })
    .is_some() as u32
}

/// Scrolling is worked out from the Scroll Anchor, so heights changing above
/// it never move what is shown.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichAnchor {
    pub key: u64,
    /// WHEELHOUSE_RICH_PART_*.
    pub part: u32,
    /// WHEELHOUSE_RICH_POSITION_*.
    pub position: u32,
    /// TEXT: where the anchored line starts, and how far into it the anchor
    /// point is.
    pub byte: u32,
    pub line_offset: f32,
    /// FRACTION: from 0 to 1.
    pub fraction: f32,
    /// How far below the viewport's top the anchor point sits.
    pub viewport_offset: f64,
}

/// Breaks follow-tail.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_scroll_to(
    h: *mut WheelhouseRichText,
    subscription: u64,
    anchor: *const WheelhouseRichAnchor,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |doc, view| {
        let a = anchor.as_ref().ok_or("null anchor")?;
        let position = match a.position {
            WHEELHOUSE_RICH_POSITION_TEXT => Position::Text { byte: a.byte, line_offset: a.line_offset },
            WHEELHOUSE_RICH_POSITION_FRACTION => Position::Fraction(a.fraction),
            other => return Err(format!("unknown position {other}")),
        };
        let used = match position {
            Position::Text { line_offset, .. } => line_offset,
            Position::Fraction(fraction) => fraction,
        };
        finite(&[used.into(), a.viewport_offset])?;
        view.scroll_to(doc, Anchor { key: Key(a.key), part: part(a.part)?, position, viewport_offset: a.viewport_offset })
    })
    .is_some() as u32
}

/// 0 (no error) at the document's top, with no anchor.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_anchor(
    h: *mut WheelhouseRichText,
    subscription: u64,
    out: *mut WheelhouseRichAnchor,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |_, view| {
        let out = out.as_mut().ok_or("null output")?;
        let Some(anchor) = view.anchor() else { return Ok(false) };
        let (position, byte, line_offset, fraction) = match anchor.position {
            Position::Text { byte, line_offset } => (WHEELHOUSE_RICH_POSITION_TEXT, byte, line_offset, 0.0),
            Position::Fraction(f) => (WHEELHOUSE_RICH_POSITION_FRACTION, 0, 0.0, f),
        };
        *out = WheelhouseRichAnchor {
            key: anchor.key.0,
            part: anchor.part as u32,
            position,
            byte,
            line_offset,
            fraction,
            viewport_offset: anchor.viewport_offset,
        };
        Ok(true)
    })
    .unwrap_or(false) as u32
}

/// The host found where the viewport's top falls in the anchor's Block: in
/// the line starting at `byte`, whose top is `line_top` into the Block.
/// Nothing moves.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_set_anchor_text(
    h: *mut WheelhouseRichText,
    subscription: u64,
    byte: u32,
    line_top: f32,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |_, view| {
        finite(&[line_top.into()])?;
        view.set_anchor_text(byte, line_top);
        Ok(())
    })
    .is_some() as u32
}

/// The anchor's Block was laid out again (a new width), and the line the
/// anchor names now starts `line_top` into it: keep that line in place.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_relayout_anchor(
    h: *mut WheelhouseRichText,
    subscription: u64,
    line_top: f32,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |_, view| {
        finite(&[line_top.into()])?;
        view.relayout_anchor(line_top);
        Ok(())
    })
    .is_some() as u32
}

/// A collapsed Container's rows after its header count as zero, and
/// selections don't copy them.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_set_collapsed(
    h: *mut WheelhouseRichText,
    subscription: u64,
    key: u64,
    collapsed: u32,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |doc, view| view.set_collapsed(doc, Key(key), collapsed != 0)).is_some() as u32
}

/// `out` gets 1 if this subscription's View has the Container `key`
/// collapsed: by wheelhouse_rich_text_set_collapsed, until it is expanded
/// again or a reveal expands it.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_collapsed(
    h: *mut WheelhouseRichText,
    subscription: u64,
    key: u64,
    out: *mut u32,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |_, view| {
        let out = out.as_mut().ok_or("null output")?;
        *out = u32::from(view.is_collapsed(Key(key)));
        Ok(())
    })
    .is_some() as u32
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichWindowEntry {
    pub key: u64,
    /// WHEELHOUSE_RICH_PART_*.
    pub part: u32,
    /// 1 if its height is as measured at the current width.
    pub measured: u32,
    pub top: f64,
    pub height: f32,
}

/// The entries in the viewport plus half a viewport on each side, hidden
/// ones left out.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichWindow {
    pub top: f64,
    pub viewport: f64,
    /// Estimates included.
    pub total: f64,
    /// 1 while following the end.
    pub at_end: u32,
    /// Items after the last one there was when follow-tail broke, for a
    /// "↓ N new" control; 0 while following.
    pub new_count: u32,
    pub entries: *const WheelhouseRichWindowEntry,
    pub entry_count: usize,
}

/// Its entries are borrowed from the handle until the next call on it.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_window(
    h: *mut WheelhouseRichText,
    subscription: u64,
    out: *mut WheelhouseRichWindow,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let out = out.as_mut().ok_or("null output")?;
        let WheelhouseRichText { rich, window, read, .. } = h;
        rich.view(SubscriptionId(subscription)).map_err(|e| e.to_string())?.window_into(rich.doc(), read);
        *out = window_out(window, read);
        Ok(())
    })
    .is_some() as u32
}

/// `read`'s entries into `entries`, reused, and the Window over them.
fn window_out(entries: &mut Vec<WheelhouseRichWindowEntry>, read: &Window) -> WheelhouseRichWindow {
    entries.clear();
    entries.extend(read.entries.iter().map(|e| WheelhouseRichWindowEntry {
        key: e.key.0,
        part: e.part as u32,
        measured: u32::from(e.measured),
        top: e.top,
        height: e.height,
    }));
    WheelhouseRichWindow {
        top: read.top,
        viewport: read.viewport,
        total: read.total,
        at_end: u32::from(read.at_end),
        new_count: read.new,
        entries: range(entries, (0, entries.len())),
        entry_count: entries.len(),
    }
}

/// A line of a Block as the host laid it out: the byte it starts at, and
/// its top from the Block's top.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichLine {
    pub start: u32,
    pub top: f32,
}

/// The host's measures, which wheelhouse_rich_text_place calls during the
/// call only, with user.
#[repr(C)]
pub struct WheelhouseRichMeasure {
    pub user: *mut c_void,
    /// The heights of the count entries at the current width into
    /// heights[0..count], once a pass for the whole Window; a non-finite
    /// one, for an entry the host can't lay out, leaves it as it is.
    pub heights:
        Option<unsafe extern "C" fn(user: *mut c_void, entries: *const WheelhouseRichWindowEntry, count: usize, heights: *mut f32)>,
    /// The Block's lines in order into *lines and *count, borrowed until
    /// the next call to either, and a stamp in *stamp that changes whenever
    /// the Block is laid out anew: 1, or 0 while it has none.
    pub lines: Option<
        unsafe extern "C" fn(user: *mut c_void, key: u64, lines: *mut *const WheelhouseRichLine, count: *mut usize, stamp: *mut u64) -> u32,
    >,
}

struct HostMeasure<'a> {
    host: &'a WheelhouseRichMeasure,
    heights: unsafe extern "C" fn(*mut c_void, *const WheelhouseRichWindowEntry, usize, *mut f32),
    lines_of: unsafe extern "C" fn(*mut c_void, u64, *mut *const WheelhouseRichLine, *mut usize, *mut u64) -> u32,
    /// The entries as the host reads them.
    entries: &'a mut Vec<WheelhouseRichWindowEntry>,
    lines: &'a mut Vec<Line>,
}

impl Measure for HostMeasure<'_> {
    fn heights(&mut self, _: &View, window: &Window, heights: &mut [f32]) {
        window_out(self.entries, window);
        // SAFETY: the caller of wheelhouse_rich_text_place's contract; the
        // buffers are as long as count says.
        unsafe { (self.heights)(self.host.user, range(self.entries, (0, self.entries.len())), self.entries.len(), heights.as_mut_ptr()) }
    }

    fn lines(&mut self, key: Key) -> Option<(u64, &[Line])> {
        let (mut data, mut count, mut stamp) = (ptr::null(), 0, 0);
        // SAFETY: the caller of wheelhouse_rich_text_place's contract.
        if unsafe { (self.lines_of)(self.host.user, key.0, &mut data, &mut count, &mut stamp) } == 0 {
            return None;
        }
        // SAFETY: as the callback's contract says, until the next callback.
        let given: &[WheelhouseRichLine] = unsafe { slice(data, count) }.ok()?;
        self.lines.clear();
        self.lines.extend(given.iter().map(|l| Line { start: l.start, top: l.top }));
        Some((stamp, self.lines))
    }
}

/// The View's Window placed for a host width wide, in one call a frame
/// (flotilla#5059): measures what the Window holds through measure until
/// the heights agree with the host's layouts, at most 8 times, then keeps
/// the Scroll Anchor on its line. out's entries are borrowed from the
/// handle until the next call on it.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_place(
    h: *mut WheelhouseRichText,
    subscription: u64,
    width: f32,
    measure: *const WheelhouseRichMeasure,
    out: *mut WheelhouseRichWindow,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let out = out.as_mut().ok_or("null output")?;
        let host = measure.as_ref().ok_or("null measure")?;
        let heights = host.heights.ok_or("no heights to measure with")?;
        let lines_of = host.lines.ok_or("no lines to hold the anchor with")?;
        finite(&[width.into()])?;
        let WheelhouseRichText { rich, window, read, lines, .. } = h;
        let (doc, view) = rich.view_mut(SubscriptionId(subscription)).map_err(|e| e.to_string())?;
        view.place(doc, width, &mut HostMeasure { host, heights, lines_of, entries: window, lines }, read)?;
        *out = window_out(window, read);
        Ok(())
    })
    .is_some() as u32
}

/// Fractions of the document's height.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichThumb {
    pub start: f64,
    pub size: f64,
    pub estimated: f64,
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_thumb(
    h: *mut WheelhouseRichText,
    subscription: u64,
    out: *mut WheelhouseRichThumb,
    error_out: *mut *mut c_char,
) -> u32 {
    let unloaded = h.as_ref().map_or(0, |h| h.rich.conversation_earlier().0);
    view(h, subscription, error_out, |doc, view| {
        let out = out.as_mut().ok_or("null output")?;
        let thumb = view.thumb(doc, unloaded);
        *out = WheelhouseRichThumb { start: thumb.start, size: thumb.size, estimated: thumb.estimated };
        Ok(())
    })
    .is_some() as u32
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichSelection {
    pub anchor_key: u64,
    pub anchor_byte: u32,
    pub focus_key: u64,
    pub focus_byte: u32,
}

/// Points move onto character boundaries; an Embed is selected whole.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_select(
    h: *mut WheelhouseRichText,
    subscription: u64,
    anchor_key: u64,
    anchor_byte: u32,
    focus_key: u64,
    focus_byte: u32,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |doc, view| {
        view.select(doc, Point { key: Key(anchor_key), byte: anchor_byte }, Point { key: Key(focus_key), byte: focus_byte })
    })
    .is_some() as u32
}

/// Move the focus, keeping the anchor.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_extend(
    h: *mut WheelhouseRichText,
    subscription: u64,
    focus_key: u64,
    focus_byte: u32,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |doc, view| view.extend(doc, Point { key: Key(focus_key), byte: focus_byte })).is_some() as u32
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_select_block(
    h: *mut WheelhouseRichText,
    subscription: u64,
    key: u64,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |doc, view| view.select_block(doc, Key(key))).is_some() as u32
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_select_all(
    h: *mut WheelhouseRichText,
    subscription: u64,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |doc, view| {
        view.select_all(doc);
        Ok(())
    })
    .is_some() as u32
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_clear_selection(
    h: *mut WheelhouseRichText,
    subscription: u64,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |_, view| {
        view.clear_selection();
        Ok(())
    })
    .is_some() as u32
}

/// 0 (no error) when there is none.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_selection(
    h: *mut WheelhouseRichText,
    subscription: u64,
    out: *mut WheelhouseRichSelection,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |_, view| {
        let out = out.as_mut().ok_or("null output")?;
        let Some(s) = view.selection() else { return Ok(false) };
        *out = WheelhouseRichSelection {
            anchor_key: s.anchor.key.0,
            anchor_byte: s.anchor.byte,
            focus_key: s.focus.key.0,
            focus_byte: s.focus.byte,
        };
        Ok(true)
    })
    .unwrap_or(false) as u32
}

fn format(format: u32) -> Result<Format, String> {
    match format {
        WHEELHOUSE_RICH_COPY_PLAIN => Ok(Format::Plain),
        WHEELHOUSE_RICH_COPY_HTML => Ok(Format::Html),
        WHEELHOUSE_RICH_COPY_MARKDOWN => Ok(Format::Markdown),
        _ => Err(format!("unknown copy format {format}")),
    }
}

/// As WHEELHOUSE_RICH_COPY_*: empty if nothing is selected. Free the bytes
/// with wheelhouse_bytes_free.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_copy(
    h: *mut WheelhouseRichText,
    subscription: u64,
    copy_format: u32,
    out: *mut Bytes,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |doc, view| {
        let text = view.copy(doc, format(copy_format)?).unwrap_or_default();
        write_bytes(out, text.into_bytes())
    })
    .is_some() as u32
}

/// Whether a watched thread takes input, as its hello says: its View shows
/// a composer only then.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_conversation_takes_input(h: *mut WheelhouseRichText, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| Ok(h.rich.conversation_takes_input())).unwrap_or(false) as u32
}

/// An input to an A2UI surface component (#695): pressing a Button,
/// choosing a Picker's option by value, checking a CheckBox ("1" or "0"), or
/// setting a TextField's text.
pub const WHEELHOUSE_RICH_INPUT_PRESS: u32 = 0;
pub const WHEELHOUSE_RICH_INPUT_CHOOSE: u32 = 1;
pub const WHEELHOUSE_RICH_INPUT_CHECK: u32 = 2;
pub const WHEELHOUSE_RICH_INPUT_TEXT: u32 = 3;

/// Applies a WHEELHOUSE_RICH_INPUT_* to the component `component` of the
/// open Interrupt surface Embed `key`. Returns 1 when it completes an
/// answer, with the RunAgentInput to post to the producer's `/run` written
/// to `out`; else 0, the surface changed or not.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_conversation_surface_input(
    h: *mut WheelhouseRichText,
    key: u64,
    component: Text,
    input: u32,
    value: Text,
    out: *mut Bytes,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let value = value.read()?;
        let input = match input {
            WHEELHOUSE_RICH_INPUT_PRESS => Input::Press,
            WHEELHOUSE_RICH_INPUT_CHOOSE => Input::Choose(&value),
            WHEELHOUSE_RICH_INPUT_CHECK => Input::Check(value == "1"),
            WHEELHOUSE_RICH_INPUT_TEXT => Input::Text(&value),
            _ => return Err("unknown input".into()),
        };
        match h.rich.conversation_surface_input(Key(key), &component.read()?, input) {
            Some(body) => write_bytes(out, body.into_bytes()).map(|()| 1),
            None => Ok(0),
        }
    })
    .unwrap_or(0)
}

/// Tool call `id` of the thread shown: 1 with the key of its card, once it
/// is loaded, else 0.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_conversation_tool_call(
    h: *mut WheelhouseRichText,
    id: Text,
    key_out: *mut u64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let Some(key) = h.rich.conversation_tool_call(&id.read()?) else { return Ok(0) };
        *key_out.as_mut().ok_or("null key")? = key.0;
        Ok(1)
    })
    .unwrap_or(0)
}

/// The first open Interrupt of a watched thread: 1 with the key of the item
/// it shows in and its reason (such as `approval`), else 0.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_conversation_open_interrupt(
    h: *mut WheelhouseRichText,
    key_out: *mut u64,
    reason_out: *mut Bytes,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let Some((key, reason)) = h.rich.conversation_open_interrupt() else { return Ok(0) };
        *key_out.as_mut().ok_or("null key")? = key.0;
        write_bytes(reason_out, reason.into_bytes())?;
        Ok(1)
    })
    .unwrap_or(0)
}

/// Whether a watched thread waits on an answer (its `status` document says
/// `requires_action`).
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_conversation_waiting(h: *mut WheelhouseRichText, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| Ok(h.rich.conversation_status() == Some(STATUS_REQUIRES_ACTION))).unwrap_or(false) as u32
}

/// Whether a conversation is busy: its `status` document says so, or
/// without one, its top-level run is open. While it is, the title of its
/// running tool goes to `tool_out` (empty when no tool is running), and
/// when it started, in milliseconds since the Unix epoch, to `started_out`
/// (0 when its producer didn't say): its run's start, or its turn's when an
/// Interrupt cut the turn into runs.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_conversation_running(
    h: *mut WheelhouseRichText,
    tool_out: *mut Bytes,
    started_out: *mut u64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let (running, tool) = h.rich.conversation_activity();
        if running {
            write_bytes(tool_out, tool.unwrap_or_default().as_bytes().to_vec())?;
            *started_out.as_mut().ok_or("null started")? = h.rich.conversation_run_started().unwrap_or(0);
        }
        Ok(running)
    })
    .unwrap_or(false) as u32
}

/// Whether a user message with this id has arrived: a sent prompt's echo.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_has_user_message(h: *mut WheelhouseRichText, id: Text, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| Ok(h.rich.has_user_message(&id.read()?))).unwrap_or(false) as u32
}

/// Shows a prompt sent as user message `id` at the conversation's end,
/// pending, until the producer's message with that id replaces it; `how`
/// is a WHEELHOUSE_RICH_PENDING_*.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_pend_user_message(
    h: *mut WheelhouseRichText,
    id: Text,
    text: Text,
    how: u32,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let how = match how {
            WHEELHOUSE_RICH_PENDING_SENT => Pending::Sent,
            WHEELHOUSE_RICH_PENDING_STEERING => Pending::Steering,
            WHEELHOUSE_RICH_PENDING_QUEUED => Pending::Queued,
            _ => return Err(format!("unknown pending {how}")),
        };
        h.rich.pend_user_message(&id.read()?, &text.read()?, how);
        Ok(())
    })
    .is_some() as u32
}

/// The WHEELHOUSE_RICH_OFFERS_* bits of a watched thread; 0 for markdown and
/// for a thread whose hello offers none.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_conversation_offers(h: *mut WheelhouseRichText, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| {
        let modes = h.rich.conversation_modes();
        let offers = [("steer", WHEELHOUSE_RICH_OFFERS_STEER), ("queue", WHEELHOUSE_RICH_OFFERS_QUEUE)]
            .into_iter()
            .filter(|(mode, _)| modes.iter().any(|m| m == mode))
            .fold(0, |mask, (_, bit)| mask | bit);
        Ok(offers | if h.rich.conversation_withdraws() { WHEELHOUSE_RICH_OFFERS_WITHDRAW } else { 0 })
    })
    .unwrap_or(0)
}

/// Whether the Container `key` is a queued prompt that can be withdrawn
/// (its WHEELHOUSE_RICH_ACTION_REMOVE), and if so its message id, for the
/// `withdraw` control's `messageId`. Free the bytes with
/// wheelhouse_bytes_free.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_removable(
    h: *mut WheelhouseRichText,
    key: u64,
    id_out: *mut Bytes,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let Some(id) = h.rich.removable(Key(key)) else { return Ok(false) };
        write_bytes(id_out, id.as_bytes().to_vec())?;
        Ok(true)
    })
    .unwrap_or(false) as u32
}

/// Takes out a pending prompt that won't arrive, such as one that failed
/// to send.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_withdraw_user_message(
    h: *mut WheelhouseRichText,
    id: Text,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.rich.withdraw_user_message(&id.read()?);
        Ok(())
    })
    .is_some() as u32
}

/// A whole Block, collapsed or not.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_copy_block(
    h: *mut WheelhouseRichText,
    key: u64,
    copy_format: u32,
    out: *mut Bytes,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let text = copy_block(h.rich.doc(), Key(key), format(copy_format)?).ok_or("no such Block")?;
        write_bytes(out, text.into_bytes())
    })
    .is_some() as u32
}

fn action_bit(action: CopyAction) -> u32 {
    match action {
        CopyAction::Message => WHEELHOUSE_RICH_ACTION_MESSAGE,
        CopyAction::ToolOutput => WHEELHOUSE_RICH_ACTION_TOOL_OUTPUT,
        CopyAction::Command => WHEELHOUSE_RICH_ACTION_COMMAND,
    }
}

/// The WHEELHOUSE_RICH_ACTION_* bits the Container `key` offers: what of it
/// can be copied, and Remove; 0 for none, and for markdown.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_actions(
    h: *mut WheelhouseRichText,
    key: u64,
    out: *mut u32,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let out = out.as_mut().ok_or("null output")?;
        let copies = CopyAction::ALL.into_iter().filter(|&a| h.rich.can_copy(Key(key), a)).map(action_bit).fold(0, |m, b| m | b);
        *out = copies | if h.rich.removable(Key(key)).is_some() { WHEELHOUSE_RICH_ACTION_REMOVE } else { 0 };
        Ok(())
    })
    .is_some() as u32
}

/// What one WHEELHOUSE_RICH_ACTION_* copies of the Container `key`,
/// collapsed or not; an error if it doesn't apply. Free the bytes with
/// wheelhouse_bytes_free.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_copy_action(
    h: *mut WheelhouseRichText,
    key: u64,
    action: u32,
    out: *mut Bytes,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let action =
            CopyAction::ALL.into_iter().find(|&a| action_bit(a) == action).ok_or_else(|| format!("unknown copy action {action}"))?;
        let text = h.rich.copy_action(Key(key), action).ok_or("nothing to copy")?;
        write_bytes(out, text.into_bytes())
    })
    .is_some() as u32
}

/// A conversation's whole transcript as markdown, backfilling what is left
/// first. An error for markdown. Free the bytes with wheelhouse_bytes_free.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_copy_all(h: *mut WheelhouseRichText, out: *mut Bytes, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| {
        let text = h.rich.copy_all().ok_or("not a conversation")?;
        write_bytes(out, text.into_bytes())
    })
    .is_some() as u32
}

const GENERATE_MAX_LINES: usize = 1_000_000;

/// Synthetic markdown of at least `lines` lines (at most a million), the
/// same for the same seed: the document the scale tests and the native
/// View's timing test read. Free the bytes with wheelhouse_bytes_free.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_generate(seed: u64, lines: usize, out: *mut Bytes, error_out: *mut *mut c_char) -> u32 {
    pure(error_out, || {
        let lines = lines.min(GENERATE_MAX_LINES);
        let markdown = ::rich_text::generate::render(&::rich_text::generate::large(seed, lines));
        write_bytes(out, markdown.into_bytes())
    })
    .is_some() as u32
}

const GENERATE_MAX_BYTES: usize = 256 << 20;

/// A synthetic conversation's contract JSON Lines of at least `bytes` bytes
/// (at most 256 MiB), the same for the same seed. Free the bytes with
/// wheelhouse_bytes_free.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_generate_conversation(
    seed: u64,
    bytes: usize,
    out: *mut Bytes,
    error_out: *mut *mut c_char,
) -> u32 {
    pure(error_out, || write_bytes(out, ::rich_text::generate::conversation::large(seed, bytes.min(GENERATE_MAX_BYTES)))).is_some() as u32
}

/// Show "N of count+" until the scan is done, and after, if `capped`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichFindStatus {
    pub count: usize,
    pub done: u32,
    /// 1 if the scan stopped at 100 000 matches.
    pub capped: u32,
    /// The match last moved to, or WHEELHOUSE_NONE.
    pub current: usize,
}

/// Bytes `start` to `end` of a Block's text.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseRichMatch {
    pub key: u64,
    pub start: u32,
    pub end: u32,
}

fn status(status: FindStatus) -> WheelhouseRichFindStatus {
    WheelhouseRichFindStatus {
        count: status.count,
        done: u32::from(status.done),
        capped: u32::from(status.capped),
        current: status.current.unwrap_or(NONE),
    }
}

fn found(m: Match) -> WheelhouseRichMatch {
    WheelhouseRichMatch { key: m.key.0, start: m.start, end: m.end }
}

/// Over every Block, collapsed or not: literal and case-insensitive unless
/// `flags` has WHEELHOUSE_RICH_FIND_*. Scan with
/// wheelhouse_rich_text_find_step.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_find(
    h: *mut WheelhouseRichText,
    subscription: u64,
    query: Text,
    flags: u32,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |_, view| {
        let query = query.read()?;
        let options = FindOptions {
            regex: flags & WHEELHOUSE_RICH_FIND_REGEX != 0,
            case_sensitive: flags & WHEELHOUSE_RICH_FIND_CASE_SENSITIVE != 0,
        };
        view.find(&query, options)
    })
    .is_some() as u32
}

/// Scan about `budget` bytes more (at least one Block). A reload starts the
/// scan again.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_find_step(
    h: *mut WheelhouseRichText,
    subscription: u64,
    budget: usize,
    out: *mut WheelhouseRichFindStatus,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |doc, view| {
        let out = out.as_mut().ok_or("null output")?;
        *out = status(view.find_step(doc, budget).ok_or("not finding")?);
        Ok(())
    })
    .is_some() as u32
}

/// 0 with an error past the count.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_find_match(
    h: *mut WheelhouseRichText,
    subscription: u64,
    index: usize,
    out: *mut WheelhouseRichMatch,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |_, view| {
        let out = out.as_mut().ok_or("null output")?;
        *out = found(*view.find_state().ok_or("not finding")?.matches().get(index).ok_or("no such match")?);
        Ok(())
    })
    .is_some() as u32
}

/// Select and reveal the next match (`forward` 1) or the previous one. 0
/// (no error) when there are none yet.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_find_next(
    h: *mut WheelhouseRichText,
    subscription: u64,
    forward: u32,
    out: *mut WheelhouseRichMatch,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |doc, view| {
        let Some(m) = view.find_next(doc, forward != 0) else { return Ok(false) };
        if let Some(out) = out.as_mut() {
            *out = found(m);
        }
        Ok(true)
    })
    .unwrap_or(false) as u32
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_find_end(h: *mut WheelhouseRichText, subscription: u64, error_out: *mut *mut c_char) -> u32 {
    view(h, subscription, error_out, |_, view| {
        view.end_find();
        Ok(())
    })
    .is_some() as u32
}

/// Expand any collapsed Container holding it, and anchor it a third of the
/// way down the viewport. Breaks follow-tail.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_rich_text_reveal(
    h: *mut WheelhouseRichText,
    subscription: u64,
    key: u64,
    byte: u32,
    error_out: *mut *mut c_char,
) -> u32 {
    view(h, subscription, error_out, |doc, view| view.reveal(doc, Key(key), byte)).is_some() as u32
}
