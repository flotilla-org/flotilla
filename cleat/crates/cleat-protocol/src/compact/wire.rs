//! The messages as they are written: `compact.cddl` describes the same.

use flotilla_cbor::Bytes;
use serde::{de::Error as _, Deserialize, Deserializer, Serialize, Serializer};

use super::cells::{Row, Style};
use crate::{
    build_info::BuildInfo,
    limit::{Refusal, Rights},
    packet::{self, ControllerHolder},
    protocol::AttachmentIdentity,
    provider::{
        TerminalCursorStyle, TerminalKeyAction, TerminalMouseButton, TerminalMouseEventKind, TerminalNamedKey, TerminalViewportKind,
        ViewStatus,
    },
    vt::{MouseReportFormat, MouseTrackingMode},
};

/// A value of `$type` written as one of a fixed set of names.
macro_rules! named {
    ($($name:ident($type:ty) { $($value:path => $text:literal,)* })*) => {$(
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct $name(pub $type);
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(match self.0 { $($value => $text,)* })
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                match String::deserialize(deserializer)?.as_str() {
                    $($text => Ok(Self($value)),)*
                    other => Err(D::Error::custom(format!("unknown {}: {other:?}", stringify!($name)))),
                }
            }
        }
    )*};
}

named! {
    Viewport(TerminalViewportKind) {
        TerminalViewportKind::LiveNormal => "live",
        TerminalViewportKind::LiveAlternate => "alternate",
        TerminalViewportKind::NormalScrollback => "history",
    }
    CursorStyle(TerminalCursorStyle) {
        TerminalCursorStyle::Bar => "bar",
        TerminalCursorStyle::Block => "block",
        TerminalCursorStyle::Underline => "underline",
        TerminalCursorStyle::BlockHollow => "hollow",
    }
    Status(ViewStatus) {
        ViewStatus::Live => "live",
        ViewStatus::History => "history",
        ViewStatus::Stale => "stale",
        ViewStatus::Unavailable => "unavailable",
    }
    Tracking(MouseTrackingMode) {
        MouseTrackingMode::None => "none",
        MouseTrackingMode::X10 => "x10",
        MouseTrackingMode::Normal => "normal",
        MouseTrackingMode::Button => "button",
        MouseTrackingMode::Any => "any",
    }
    Report(MouseReportFormat) {
        MouseReportFormat::Legacy => "legacy",
        MouseReportFormat::Sgr => "sgr",
        MouseReportFormat::SgrPixels => "sgr_pixels",
    }
    KeyAction(TerminalKeyAction) {
        TerminalKeyAction::Press => "press",
        TerminalKeyAction::Repeat => "repeat",
        TerminalKeyAction::Release => "release",
    }
    MouseKind(TerminalMouseEventKind) {
        TerminalMouseEventKind::Press => "press",
        TerminalMouseEventKind::Release => "release",
        TerminalMouseEventKind::Move => "move",
        TerminalMouseEventKind::Wheel => "wheel",
    }
    MouseButton(TerminalMouseButton) {
        TerminalMouseButton::Left => "left",
        TerminalMouseButton::Middle => "middle",
        TerminalMouseButton::Right => "right",
        TerminalMouseButton::Back => "back",
        TerminalMouseButton::Forward => "forward",
    }
    Holder(ControllerHolder) {
        ControllerHolder::Packet => "client",
        ControllerHolder::Stream => "stream",
    }
}

/// A key by its W3C name: the same names as the variants, and `F1` onwards.
#[derive(Clone, Copy, Debug)]
pub struct NamedKey(pub TerminalNamedKey);

const NAMED_KEYS: [(TerminalNamedKey, &str); 14] = [
    (TerminalNamedKey::Enter, "Enter"),
    (TerminalNamedKey::Escape, "Escape"),
    (TerminalNamedKey::Backspace, "Backspace"),
    (TerminalNamedKey::Tab, "Tab"),
    (TerminalNamedKey::Delete, "Delete"),
    (TerminalNamedKey::Insert, "Insert"),
    (TerminalNamedKey::Home, "Home"),
    (TerminalNamedKey::End, "End"),
    (TerminalNamedKey::PageUp, "PageUp"),
    (TerminalNamedKey::PageDown, "PageDown"),
    (TerminalNamedKey::ArrowUp, "ArrowUp"),
    (TerminalNamedKey::ArrowDown, "ArrowDown"),
    (TerminalNamedKey::ArrowLeft, "ArrowLeft"),
    (TerminalNamedKey::ArrowRight, "ArrowRight"),
];

impl Serialize for NamedKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let TerminalNamedKey::Function(number) = self.0 {
            return serializer.collect_str(&format_args!("F{number}"));
        }
        let (_, name) = NAMED_KEYS.iter().find(|(key, _)| *key == self.0).expect("every other key has a name");
        serializer.serialize_str(name)
    }
}

impl<'de> Deserialize<'de> for NamedKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        if let Some((key, _)) = NAMED_KEYS.iter().find(|(_, known)| *known == name) {
            return Ok(Self(*key));
        }
        let function = name.strip_prefix('F').and_then(|number| number.parse().ok());
        function.map(|number| Self(TerminalNamedKey::Function(number))).ok_or_else(|| D::Error::custom(format!("unknown key {name:?}")))
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum FromDaemon {
    Hello(Hello),
    Directory {
        daemon: Option<Daemon>,
        sessions: Vec<Session>,
    },
    DirectoryChanged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        daemon: Option<Daemon>,
        changed: Vec<Session>,
        removed: Vec<String>,
    },
    Opened {
        channel: u32,
        epoch: u64,
    },
    Exited {
        channel: u32,
        exit_code: Option<i32>,
    },
    ChannelError {
        channel: u32,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<Refusal>,
    },
    ImageFile {
        channel: u32,
        image: u32,
        generation: u64,
        size: u64,
        path: String,
    },
    Image(Image),
    Render(Box<Render>),
    History(History),
    ViewState {
        channel: u32,
        view: u32,
        state: State,
    },
    Rights {
        channel: u32,
        view: u32,
        state: RightsState,
    },
    ViewRefused {
        channel: u32,
        view: u32,
    },
    Clipboard {
        channel: u32,
        session_epoch: Bytes,
        connection_epoch: u64,
        sequence: u64,
        destination: u32,
        text: Option<String>,
    },
    ClipboardLost {
        channel: u32,
        dropped: u64,
    },
    Observed {
        session: packet::SessionObservation,
    },
    ObservedExit {
        session: String,
        exit_code: Option<i32>,
    },
}

/// What a daemon says first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub version: u16,
    pub min_version: u16,
    /// A client that has nothing to say for this long says that it is there.
    pub alive_ms: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Daemon {
    pub build: BuildInfo,
    pub state: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Session {
    pub id: String,
    pub tags: Vec<String>,
    pub state: String,
    pub controllers: u32,
    pub watchers: u32,
    pub controller: Option<AttachmentIdentity>,
    pub recreatable: bool,
    pub size: (u16, u16),
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<u64>,
    pub protocol: u16,
    #[serde(default, skip_serializing_if = "is_default")]
    pub at_prompt: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Image {
    pub channel: u32,
    pub image: u32,
    pub generation: u64,
    pub size: u64,
    pub offset: u64,
    pub bytes: Bytes,
}

/// A part that is left out is as in the last render of the same stream.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Render {
    pub channel: u32,
    /// Left out for the attachment's live stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<u32>,
    pub generation: u64,
    pub size: (u16, u16),
    #[serde(default, skip_serializing_if = "is_default")]
    pub full: bool,
    /// `[from, to, count]`, before any row is replaced, one after the other.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved: Vec<(u16, u16, u16)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<Row>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub styles: Vec<Style>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped_styles: Vec<u32>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry: Option<(f32, f32, f32, f32, f32, f32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<ViewportState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modes: Option<Modes>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<Cursor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<HistoryPart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<ImageResource>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placements: Option<Vec<Placement>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub virtual_placements: Option<Vec<VirtualPlacement>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<ViewLink>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct State {
    /// Left out for a view that is live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

/// `[kind, rows scrolled back, kind of the scrollbar, all rows, rows shown, first row shown, at the bottom]`
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(super) struct ViewportState(pub Viewport, pub u64, pub Viewport, pub u64, pub u16, pub u64, pub bool);

/// `[bits, tracking, report]`
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(super) struct Modes(pub u8, pub Tracking, pub Report);

/// `[column, row, style, bits]`
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(super) struct Cursor(pub u16, pub u16, pub CursorStyle, pub u8);

/// `[id, first, end]`, or `false` where no rows can be asked for.
#[derive(Clone, Copy, Debug)]
pub(super) struct HistoryPart(pub Option<(u64, u64, u64)>);

impl Serialize for HistoryPart {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Some(extent) => extent.serialize(serializer),
            None => serializer.serialize_bool(false),
        }
    }
}

impl<'de> Deserialize<'de> for HistoryPart {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ExtentVisitor;
        impl<'de> serde::de::Visitor<'de> for ExtentVisitor {
            type Value = HistoryPart;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("the extent of a history, or false")
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<HistoryPart, E> {
                Ok(HistoryPart(None))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<HistoryPart, A::Error> {
                let mut number = || seq.next_element::<u64>()?.ok_or_else(|| A::Error::custom("an extent has three numbers"));
                Ok(HistoryPart(Some((number()?, number()?, number()?))))
            }
        }
        deserializer.deserialize_any(ExtentVisitor)
    }
}

/// `[image, generation, width, height, format, compression, bytes]`
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct ImageResource(pub u32, pub u64, pub u32, pub u32, pub u32, pub u32, pub u64);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Placement {
    pub image: u32,
    pub generation: u64,
    pub id: u32,
    pub z: i32,
    /// `[column, row]` on the screen shown.
    pub at: (i32, i32),
    /// `[columns, rows]`
    pub grid: (u32, u32),
    /// `[width, height]` in pixels.
    pub pixels: (u32, u32),
    /// `[x, y, width, height]` of the image.
    pub source: (u32, u32, u32, u32),
    pub offset: (u32, u32),
    pub flags: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct VirtualPlacement {
    pub handle: u64,
    pub order: u64,
    pub image: u32,
    pub generation: u64,
    pub id: u32,
    pub id_explicit: bool,
    pub grid: (u32, u32),
    pub z: i32,
    pub source: (u32, u32, u32, u32),
    pub offset: (u32, u32),
}

/// `[column, row, address]`
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct ViewLink(pub u16, pub u16, pub Bytes);

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct History {
    pub channel: u32,
    /// `[id, first, end]`, as in a render.
    pub history: (u64, u64, u64),
    pub first: u64,
    pub cols: u16,
    pub rows: Vec<Row>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictured: Vec<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub styles: Vec<Style>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped_styles: Vec<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct RightsState {
    pub rights: Rights,
    /// The daemon does not count the view's size while its client is silent.
    #[serde(default, skip_serializing_if = "is_default")]
    pub silent: bool,
    #[serde(default, skip_serializing_if = "is_default")]
    pub limited: bool,
    /// Who has the control that was asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_by: Option<Holder>,
    pub clipboard_writes: bool,
    pub controller: Option<AttachmentIdentity>,
    pub participants: Vec<Participant>,
    pub exclusive: Option<AttachmentIdentity>,
    pub fixed_size: Option<(u16, u16)>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Participant {
    pub connection: u64,
    pub channel: u32,
    pub identity: AttachmentIdentity,
    pub controls: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum FromClient {
    /// Without `rights` the attachment opens with no view.
    Open {
        channel: u32,
        session: String,
        identity: AttachmentIdentity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rights: Option<Rights>,
        #[serde(default, skip_serializing_if = "is_default")]
        take: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<u64>,
    },
    Close {
        channel: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    OpenView {
        channel: u32,
        view: u32,
        rights: Rights,
        #[serde(default, skip_serializing_if = "is_default")]
        take: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<u64>,
    },
    CloseView {
        channel: u32,
        view: u32,
    },
    Rights {
        channel: u32,
        view: u32,
        rights: Rights,
        #[serde(default, skip_serializing_if = "is_default")]
        take: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<u64>,
    },
    Input {
        channel: u32,
        view: u32,
        event: Event,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<u64>,
    },
    Resize {
        channel: u32,
        view: u32,
        size: (u16, u16),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<u64>,
    },
    FixSize {
        channel: u32,
        size: Option<(u16, u16)>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<u64>,
    },
    Scroll {
        channel: u32,
        view: u32,
        to: Scroll,
    },
    /// Without `view`, the attachment's live stream.
    Shown {
        channel: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<u32>,
        generation: u64,
    },
    ImageFile {
        channel: u32,
        image: u32,
        generation: u64,
        acquired: bool,
    },
    History {
        channel: u32,
        id: u64,
        first: u64,
        count: u32,
    },
    Alive {},
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Scroll {
    Top,
    Live,
    By(i64),
    /// `[history id, row]`
    At(u64, u64),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Event {
    Text(String),
    Paste(String),
    Bytes(Bytes),
    Focus(bool),
    /// `[columns, rows, cell width, cell height]`, cells in pixels.
    Size(u16, u16, f32, f32),
    Key {
        action: KeyAction,
        key: Key,
        #[serde(default, skip_serializing_if = "is_default")]
        modifiers: u16,
        #[serde(default, skip_serializing_if = "is_default")]
        consumed: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        #[serde(default, skip_serializing_if = "is_default")]
        platform: u32,
    },
    Mouse {
        kind: MouseKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        button: Option<MouseButton>,
        #[serde(default, skip_serializing_if = "is_default")]
        buttons: u16,
        #[serde(default, skip_serializing_if = "is_default")]
        modifiers: u16,
        cell: (u16, u16),
        pixel: (f32, f32),
        #[serde(default, skip_serializing_if = "is_default")]
        wheel: (f32, f32),
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Key {
    Scalar(u32),
    Named(NamedKey),
    Code(String),
}
