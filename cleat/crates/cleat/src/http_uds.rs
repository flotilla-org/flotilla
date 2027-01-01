use std::io::{Error, ErrorKind, Read, Write};

use cleat_client::handshake::{refusal, ResponseHead, MAX_HEADER_BYTES, REMOTE_OUTPUT_CONTEXT};
use cleat_protocol::limit::Refusal;
use cleat_protocol::provider::{
    DirtyState, TerminalCellWidth, TerminalCursorStyle, TerminalGeometry, TerminalScrollbarState, TerminalSnapshot, TerminalViewportKind,
};
use http::{
    header::{CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, UPGRADE},
    HeaderName, HeaderValue, Method, Request, Response, StatusCode, Uri, Version,
};
use serde::{Deserialize, Serialize};

const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Marks a connection from a newer process of the same daemon.
pub(crate) const RELAY_HEADER: &str = "x-cleat-relay";
/// The hosting epoch a holder believes a session is at. Mutating requests
/// that carry it are refused when it is stale.
pub(crate) const HOSTING_EPOCH_HEADER: &str = "x-cleat-hosting-epoch";
/// Upgrade token of the daemon-to-daemon transfer connection.
pub(crate) const TRANSFER_UPGRADE: &str = "cleat-transfer/1";

pub(crate) type HttpRequest = Request<Vec<u8>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Route {
    Root,
    Health,
    Update,
    Supersede,
    HeldSessions,
    PacketConnect,
    Sessions,
    SessionCreate,
    SessionDelete { id: String },
    SessionAttach { id: String },
    SessionWatch { id: String },
    SessionDetach { id: String },
    SessionExpect { id: String },
    SessionInspect { id: String },
    SessionInput { id: String },
    SessionPasteWithMark { id: String },
    SessionKeys { id: String },
    SessionKeysWithMark { id: String },
    SessionMark { id: String },
    SessionRecord { id: String },
    SessionRecordDiscard { id: String },
    SessionResolveMarker { id: String },
    SessionResolveNextMarker { id: String },
    SessionResize { id: String },
    SessionScreen { id: String },
    SessionSignal { id: String },
    SessionSnapshot { id: String },
    SessionTags { id: String },
    SessionRecognizer { id: String },
    SessionWait { id: String },
    SessionTransfer { id: String },
    Transfer,
    EmbeddedTransfer,
    SessionAdopt { id: String },
    NotFound,
}

impl Route {
    /// The session a per-session route addresses.
    pub(crate) fn session_id(&self) -> Option<&str> {
        match self {
            Route::SessionDelete { id }
            | Route::SessionAttach { id }
            | Route::SessionWatch { id }
            | Route::SessionDetach { id }
            | Route::SessionExpect { id }
            | Route::SessionInspect { id }
            | Route::SessionInput { id }
            | Route::SessionPasteWithMark { id }
            | Route::SessionKeys { id }
            | Route::SessionKeysWithMark { id }
            | Route::SessionMark { id }
            | Route::SessionRecord { id }
            | Route::SessionRecordDiscard { id }
            | Route::SessionResolveMarker { id }
            | Route::SessionResolveNextMarker { id }
            | Route::SessionResize { id }
            | Route::SessionScreen { id }
            | Route::SessionSignal { id }
            | Route::SessionSnapshot { id }
            | Route::SessionTags { id }
            | Route::SessionRecognizer { id }
            | Route::SessionWait { id }
            | Route::SessionAdopt { id }
            | Route::SessionTransfer { id } => Some(id),
            Route::Root
            | Route::Health
            | Route::Update
            | Route::Supersede
            | Route::HeldSessions
            | Route::PacketConnect
            | Route::Sessions
            | Route::SessionCreate
            | Route::Transfer
            | Route::EmbeddedTransfer
            | Route::NotFound => None,
        }
    }

    /// Operations a stale holder must never perform (ruling 11): anything
    /// that reaches the PTY or changes the session's control state. The
    /// transfer freeze (`route_waits_for_transfer` in `session.rs`) is a
    /// different list on purpose: PTY input flows during a transfer. Review
    /// both when adding a route.
    pub(crate) fn mutates_session(&self) -> bool {
        matches!(
            self,
            Route::SessionDelete { .. }
                | Route::SessionDetach { .. }
                | Route::SessionInput { .. }
                | Route::SessionPasteWithMark { .. }
                | Route::SessionKeys { .. }
                | Route::SessionKeysWithMark { .. }
                | Route::SessionMark { .. }
                | Route::SessionRecord { .. }
                | Route::SessionRecordDiscard { .. }
                | Route::SessionResize { .. }
                | Route::SessionSignal { .. }
                | Route::SessionTags { .. }
                | Route::SessionRecognizer { .. }
                | Route::SessionAdopt { .. }
                | Route::SessionTransfer { .. }
        )
    }
}

/// `POST /update`: bring what older processes of this daemon still host here,
/// and answer when each of their sessions has moved or failed to.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct UpdateRequest {
    #[serde(default)]
    pub drop_incompatible: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct UpdateReport {
    pub moved: Vec<cleat_protocol::protocol::TransferResult>,
    pub stayed: Vec<StayedSession>,
    /// Problems importing the numbered layout, tried again next time.
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StayedSession {
    pub session_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct SessionTransferRequest {
    /// Runtime root of the target daemon.
    pub runtime_root: String,
    pub daemon: String,
    /// Read only by the previous release, whose viewers could not all follow.
    #[serde(default)]
    pub drop_incompatible: bool,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum InputRequest {
    #[serde(alias = "guarded_send", alias = "keyed_send")]
    Send {
        text: String,
        submit: bool,
        no_enter: bool,
        /// Paste-encode without Enter; requires `no_enter`, so an older daemon
        /// that drops the field still writes no Enter.
        #[serde(default, skip_serializing_if = "is_false")]
        paste: bool,
        controller_idle_ms: Option<u64>,
        #[serde(default, rename = "if", skip_serializing_if = "Option::is_none")]
        selector: Option<String>,
        marker_name: Option<String>,
        #[serde(default, skip_serializing_if = "is_false")]
        acknowledge: bool,
        /// Caller-chosen idempotency key: a repeat writes nothing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
    /// Delete exactly the observed composer draft, only while it still matches
    /// and controller input has been quiet (#393). Older daemons reject the kind.
    GuardedClear {
        draft: String,
        controller_idle_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        marker_name: Option<String>,
    },
    /// A guarded clear that keeps the draft with the session until it is
    /// restored or the program ends. Its own kind, so an older daemon rejects
    /// it rather than clearing without keeping.
    SetDraftAside {
        draft: String,
        controller_idle_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        marker_name: Option<String>,
    },
    /// Type the set-aside drafts into the empty composer, without Enter.
    RestoreDrafts {
        controller_idle_ms: u64,
    },
    AcknowledgeProgramStatus,
    Text {
        text: String,
    },
    Paste {
        text: String,
    },
    Key {
        key: KeyRequest,
    },
    RawBytes {
        bytes: Vec<u8>,
    },
    Resize {
        cols: u16,
        rows: u16,
    },
}

fn is_false(value: &bool) -> bool {
    !value
}

impl InputRequest {
    /// Older daemons ignore new fields on `send`; a new kind forces rejection
    /// before any write instead of silently dropping a selector guard.
    pub(crate) fn transaction_body(&self) -> Result<serde_json::Value, String> {
        let mut body = serde_json::to_value(self).map_err(|e| e.to_string())?;
        match self {
            Self::Send { key: Some(_), .. } => body["kind"] = "keyed_send".into(),
            Self::Send { selector: Some(_), .. } => body["kind"] = "guarded_send".into(),
            _ => {}
        }
        Ok(body)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct SendResponse {
    pub marker_offset: Option<u64>,
    /// Unix milliseconds of the key's first acceptance; set only when a keyed
    /// send repeated that key and wrote nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub already_submitted_at: Option<u64>,
}

impl From<crate::host::submission::SendOutcome> for SendResponse {
    fn from(outcome: crate::host::submission::SendOutcome) -> Self {
        Self { marker_offset: outcome.marker_offset, already_submitted_at: outcome.already_submitted_at }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum KeyRequest {
    UnicodeScalar { codepoint: u32 },
    Named { key: NamedKey },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NamedKey {
    Enter,
    Escape,
    Backspace,
    Tab,
    Delete,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct AttachRequest {
    pub cols: u16,
    pub rows: u16,
    pub capabilities: AttachCapabilitiesRequest,
    #[serde(default)]
    pub identity: cleat_protocol::protocol::AttachmentIdentity,
    #[serde(default)]
    pub take: bool,
    #[serde(default)]
    pub strict: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct AttachCapabilitiesRequest {
    pub color_level: AttachColorLevelRequest,
    pub kitty_keyboard: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AttachColorLevelRequest {
    Sixteen,
    Ansi256,
    TrueColor,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct KeysRequest {
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct KeysWithMarkRequest {
    pub bytes: Vec<u8>,
    pub marker_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct PasteWithMarkRequest {
    pub text: String,
    pub marker_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ResizeRequest {
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct RecordRequest {
    pub enable: bool,
    /// Leave a recording that was paused or discarded as it is.
    #[serde(default)]
    pub only_if_off: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct RecordDiscardRequest {
    /// Record again at once.
    #[serde(default)]
    pub restart: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct RecordDiscardResponse {
    pub discarded_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct MarkRequest {
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct MarkResponse {
    pub offset: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct RecognizerRequest {
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct TagRequest {
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct TagResponse {
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ResolveMarkerRequest {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ResolveNextMarkerRequest {
    pub after: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ResolveNextMarkerResponse {
    pub offset: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct WaitRequest {
    #[serde(default)]
    pub conditions: Vec<WaitConditionRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub select: Option<String>,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum WaitConditionRequest {
    ProgramState { states: Vec<cleat_protocol::program_status::ProgramState> },
    OutputIdle { quiet_ms: u64 },
    TextMatch { text: String },
    ScreenStable { stable_ms: u64 },
    Select { select: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ExpectRequest {
    pub text: String,
    pub since_offset: u64,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct WaitResultResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<WaitConditionRequest>,
    pub status: WaitStatusResponse,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WaitStatusResponse {
    Ready,
    Timeout,
    SessionGone,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ScreenResponse {
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct SignalRequest {
    pub signal: i32,
    pub target: SignalTargetRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct SessionListResponse {
    pub sessions: Vec<cleat_protocol::protocol::InspectResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct CreateSessionResponse {
    pub session: crate::runtime::SessionMetadata,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SignalTargetRequest {
    Foreground,
    Leader,
    Tree,
}

#[derive(Debug, Clone, Serialize, PartialEq, Deserialize)]
pub(crate) struct SnapshotResponse {
    pub cols: u16,
    pub rows: u16,
    pub geometry: GeometryResponse,
    pub viewport_kind: String,
    pub scrollback_offset_rows: u64,
    pub scrollbar: ScrollbarResponse,
    pub terminal_modes: TerminalModeResponse,
    pub cells: Vec<CellResponse>,
    pub cursor: CursorResponse,
    pub dirty: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Deserialize)]
pub(crate) struct TerminalModeResponse {
    pub active_alternate_screen: bool,
    pub application_cursor_keys: bool,
    pub alternate_scroll: bool,
    pub mouse_tracking: bool,
    pub mouse_tracking_mode: String,
    pub mouse_report_format: String,
    pub mouse_sgr: bool,
    pub mouse_sgr_pixels: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Deserialize)]
pub(crate) struct ScrollbarResponse {
    pub viewport_kind: String,
    pub total_rows: u64,
    pub viewport_rows: u16,
    pub viewport_top_row: u64,
    pub at_bottom: bool,
}

impl From<TerminalScrollbarState> for ScrollbarResponse {
    fn from(value: TerminalScrollbarState) -> Self {
        Self {
            viewport_kind: viewport_kind_name(value.viewport_kind).to_string(),
            total_rows: value.total_rows,
            viewport_rows: value.viewport_rows,
            viewport_top_row: value.viewport_top_row,
            at_bottom: value.at_bottom,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Deserialize)]
pub(crate) struct GeometryResponse {
    pub cell_width_px: f32,
    pub cell_height_px: f32,
    pub content_x_px: f32,
    pub content_y_px: f32,
    pub content_width_px: f32,
    pub content_height_px: f32,
}

impl From<TerminalGeometry> for GeometryResponse {
    fn from(value: TerminalGeometry) -> Self {
        Self {
            cell_width_px: value.cell_width_px,
            cell_height_px: value.cell_height_px,
            content_x_px: value.content_x_px,
            content_y_px: value.content_y_px,
            content_width_px: value.content_width_px,
            content_height_px: value.content_height_px,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Deserialize)]
pub(crate) struct CellResponse {
    pub graphemes: Vec<u32>,
    pub fg: RgbResponse,
    pub bg: RgbResponse,
    pub flags: u32,
    pub width: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct RgbResponse {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct CursorResponse {
    pub col: u16,
    pub row: u16,
    pub visible: bool,
    pub style: String,
    #[serde(default)]
    pub blink: bool,
    pub wide_tail: bool,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub(crate) struct ErrorResponse<'a> {
    pub error: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HttpResponse {
    pub status: StatusCode,
    pub body: Vec<u8>,
    pub output_warning: Option<String>,
}

impl HttpResponse {
    pub(crate) fn write_output_warning(&self, writer: &mut impl Write) -> std::io::Result<()> {
        if self.status == StatusCode::SWITCHING_PROTOCOLS {
            if let Some(warning) = &self.output_warning {
                writeln!(writer, "cleat: warning: {warning}")?;
            }
        }
        Ok(())
    }
}

pub(crate) fn looks_like_http_prefix(prefix: &[u8]) -> bool {
    prefix.starts_with(b"GET ")
        || prefix.starts_with(b"POST ")
        || prefix.starts_with(b"PUT ")
        || prefix.starts_with(b"DELET")
        || prefix.starts_with(b"PATCH")
        || prefix.starts_with(b"HEAD ")
        || prefix.starts_with(b"OPTIO")
}

#[cfg(test)]
pub(crate) fn read_request_with_prefix(reader: &mut impl Read, prefix: &[u8]) -> std::io::Result<HttpRequest> {
    let mut bytes = prefix.to_vec();
    loop {
        if let Some(request) = try_parse_request(&bytes)? {
            return Ok(request);
        }
        let mut buf = [0; 1024];
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Err(Error::new(ErrorKind::UnexpectedEof, "connection closed before HTTP request completed"));
        }
        bytes.extend_from_slice(&buf[..n]);
    }
}

pub(crate) fn try_parse_request(bytes: &[u8]) -> std::io::Result<Option<HttpRequest>> {
    let Some(header_end) = header_end_index(bytes) else {
        if bytes.len() >= MAX_HEADER_BYTES {
            return Err(Error::new(ErrorKind::InvalidData, "HTTP request headers exceeded maximum size"));
        }
        return Ok(None);
    };

    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut parsed = httparse::Request::new(&mut headers);
    let status = parsed.parse(&bytes[..header_end + 4]).map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
    if status.is_partial() {
        return Err(Error::new(ErrorKind::UnexpectedEof, "partial HTTP request headers"));
    }
    let method = parsed.method.ok_or_else(|| Error::new(ErrorKind::InvalidData, "missing HTTP method"))?;
    let path = parsed.path.ok_or_else(|| Error::new(ErrorKind::InvalidData, "missing HTTP path"))?;
    let version = parsed.version.ok_or_else(|| Error::new(ErrorKind::InvalidData, "missing HTTP version"))?;
    let content_length = content_length(parsed.headers)?;
    if content_length > MAX_BODY_BYTES {
        return Err(Error::new(ErrorKind::InvalidData, "HTTP request body exceeded maximum size"));
    }

    let body_start = header_end + 4;
    if bytes.len().saturating_sub(body_start) < content_length {
        return Ok(None);
    }
    let body = bytes[body_start..body_start + content_length].to_vec();

    let mut builder = Request::builder()
        .method(Method::from_bytes(method.as_bytes()).map_err(|err| Error::new(ErrorKind::InvalidData, err))?)
        .uri(Uri::try_from(path).map_err(|err| Error::new(ErrorKind::InvalidData, err))?)
        .version(match version {
            0 => Version::HTTP_10,
            1 => Version::HTTP_11,
            _ => return Err(Error::new(ErrorKind::InvalidData, "unsupported HTTP version")),
        });
    for header in parsed.headers.iter() {
        builder = builder.header(
            HeaderName::from_bytes(header.name.as_bytes()).map_err(|err| Error::new(ErrorKind::InvalidData, err))?,
            HeaderValue::from_bytes(header.value).map_err(|err| Error::new(ErrorKind::InvalidData, err))?,
        );
    }
    builder.body(body).map(Some).map_err(Error::other)
}

pub(crate) fn write_request(writer: &mut impl Write, method: Method, path: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        writer,
        "{method} {path} HTTP/1.1\r\nHost: cleat\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    writer.write_all(body)
}

/// A request that states the holder's hosting epoch, when it knows one.
pub(crate) fn write_request_with_epoch(
    writer: &mut impl Write,
    method: Method,
    path: &str,
    body: &[u8],
    hosting_epoch: Option<u64>,
) -> std::io::Result<()> {
    let Some(epoch) = hosting_epoch else {
        return write_request(writer, method, path, body);
    };
    write!(
        writer,
        "{method} {path} HTTP/1.1\r\nHost: cleat\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{HOSTING_EPOCH_HEADER}: {epoch}\r\n\r\n",
        body.len()
    )?;
    writer.write_all(body)
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn write_transfer_upgrade_request(writer: &mut impl Write) -> std::io::Result<()> {
    write!(
        writer,
        "POST /transfer HTTP/1.1\r\nHost: cleat\r\nContent-Length: 0\r\nConnection: Upgrade\r\nUpgrade: {TRANSFER_UPGRADE}\r\n\r\n"
    )
}

/// Whether this request comes from a newer process of the same daemon.
pub(crate) fn is_relayed(request: &HttpRequest) -> bool {
    request.headers().contains_key(RELAY_HEADER)
}

/// The holder epoch a request states, if any. A malformed value is an error,
/// never silently treated as absent.
pub(crate) fn request_hosting_epoch(request: &HttpRequest) -> Result<Option<u64>, String> {
    let Some(value) = request.headers().get(HOSTING_EPOCH_HEADER) else {
        return Ok(None);
    };
    value
        .to_str()
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|epoch| *epoch > 0)
        .map(Some)
        .ok_or_else(|| format!("invalid {HOSTING_EPOCH_HEADER} header"))
}

pub(crate) fn write_attach_upgrade_request(writer: &mut impl Write, path: &str, body: &[u8]) -> std::io::Result<()> {
    let output_context = crate::output_admission::client_header().map_err(std::io::Error::other)?;
    write!(
        writer,
        "POST {path} HTTP/1.1\r\nHost: cleat\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: Upgrade\r\nUpgrade: cleat-attach/1\r\nx-cleat-output-context: {output_context}\r\n\r\n",
        body.len()
    )?;
    writer.write_all(body)
}

pub(crate) fn read_response(reader: &mut impl Read) -> std::io::Result<HttpResponse> {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    let header_end = header_end_index(&bytes)
        .ok_or_else(|| Error::new(ErrorKind::UnexpectedEof, "connection closed before HTTP response headers completed"))?;
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut parsed = httparse::Response::new(&mut headers);
    let status = parsed.parse(&bytes[..header_end + 4]).map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
    if status.is_partial() {
        return Err(Error::new(ErrorKind::UnexpectedEof, "partial HTTP response headers"));
    }
    let code = parsed.code.ok_or_else(|| Error::new(ErrorKind::InvalidData, "missing HTTP response status"))?;
    let content_length = content_length(parsed.headers)?;
    let body_start = header_end + 4;
    if bytes.len().saturating_sub(body_start) < content_length {
        return Err(Error::new(ErrorKind::UnexpectedEof, "HTTP response body shorter than content-length"));
    }
    let mut body = bytes[body_start..].to_vec();
    body.truncate(content_length);
    Ok(HttpResponse {
        status: StatusCode::from_u16(code).map_err(|err| Error::new(ErrorKind::InvalidData, err))?,
        body,
        output_warning: None,
    })
}

/// Pass a client's request on to another process of the same daemon.
pub(crate) fn write_relayed_request(writer: &mut impl Write, request: &HttpRequest) -> std::io::Result<()> {
    let mut head = format!("{} {} HTTP/1.1\r\n", request.method(), request.uri());
    for (name, value) in request.headers() {
        // The client was admitted at its own hop.
        if name.as_str() != crate::output_admission::HEADER {
            head.push_str(&format!("{name}: {}\r\n", value.to_str().map_err(Error::other)?));
        }
    }
    let context = REMOTE_OUTPUT_CONTEXT;
    head.push_str(&format!("{}: {context}\r\n{RELAY_HEADER}: 1\r\n\r\n", crate::output_admission::HEADER));
    writer.write_all(head.as_bytes())?;
    writer.write_all(request.body())
}

/// The response head as sent, with its blank line, and nothing after it: what
/// follows belongs to the stream that an upgrade opened.
pub(crate) fn read_raw_head(reader: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_HEADER_BYTES {
            return Err(Error::new(ErrorKind::InvalidData, "HTTP response headers exceeded maximum size"));
        }
        let mut byte = [0; 1];
        match reader.read(&mut byte) {
            Ok(0) => return Err(Error::new(ErrorKind::UnexpectedEof, "connection closed before HTTP response headers completed")),
            Ok(_) => head.push(byte[0]),
            // A process that was stopped and continued, on a socket with a timeout.
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(head)
}

/// How often another daemon process is asked when its connection is cut or its time
/// runs out. Either follows from a pause of one daemon, so another try, made as
/// soon as the last one has ended, meets it running again.
pub(crate) const TRIES: u32 = 3;

/// Whether the other end closed the connection instead of answering.
pub(crate) fn was_cut(err: &Error) -> bool {
    matches!(err.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe | ErrorKind::UnexpectedEof)
}

pub(crate) fn raw_status(head: &[u8]) -> std::io::Result<StatusCode> {
    let code = head.split(|byte| *byte == b' ').nth(1).ok_or_else(|| Error::new(ErrorKind::InvalidData, "missing HTTP response status"))?;
    StatusCode::from_bytes(code).map_err(|err| Error::new(ErrorKind::InvalidData, err))
}

/// Whether a process answered that a newer one serves in its place. The
/// previous release says so in words, and only to a request for a session.
pub(crate) fn is_superseded(status: StatusCode, body: &[u8]) -> bool {
    status == StatusCode::MISDIRECTED_REQUEST
        || status == StatusCode::CONFLICT && String::from_utf8_lossy(body).contains(" is draining; create sessions on ")
}

pub(crate) fn upgrade_error(reader: &mut impl Read, status: StatusCode) -> String {
    let mut body = Vec::new();
    let _ = reader.take(65536).read_to_end(&mut body);
    refusal(status, &body)
}

pub(crate) fn read_response_head(reader: &mut impl Read) -> std::io::Result<HttpResponse> {
    read_response_head_for(reader, true)
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn read_transfer_response_head(reader: &mut impl Read) -> std::io::Result<HttpResponse> {
    read_response_head_for(reader, false)
}

fn read_response_head_for(reader: &mut impl Read, requires_output_admission: bool) -> std::io::Result<HttpResponse> {
    let invalid = |err: String| Error::new(ErrorKind::InvalidData, err);
    let head = ResponseHead::parse(&read_raw_head(reader)?).map_err(invalid)?;
    if requires_output_admission {
        head.require_admission().map_err(invalid)?;
    }
    Ok(HttpResponse {
        status: StatusCode::from_u16(head.status).map_err(|err| Error::new(ErrorKind::InvalidData, err))?,
        body: Vec::new(),
        output_warning: head.output_warning,
    })
}

pub(crate) fn route(request: &HttpRequest) -> Route {
    let path = request.uri().path();
    match (request.method(), path) {
        (&Method::GET, "/") => Route::Root,
        (&Method::GET, "/healthz") => Route::Health,
        (&Method::POST, "/update") => Route::Update,
        (&Method::POST, "/supersede") => Route::Supersede,
        (&Method::POST, "/held-sessions") => Route::HeldSessions,
        (&Method::POST, "/connect") => Route::PacketConnect,
        (&Method::GET, "/sessions") => Route::Sessions,
        (&Method::POST, "/sessions") => Route::SessionCreate,
        (&Method::POST, "/transfer") => Route::Transfer,
        (&Method::POST, "/transfer/embedded") => Route::EmbeddedTransfer,
        _ => {
            let Some(rest) = path.strip_prefix("/sessions/") else {
                return Route::NotFound;
            };
            let mut segments = rest.split('/');
            let Some(id) = segments.next().filter(|value| !value.is_empty()).and_then(crate::session_name::name_from_path_segment) else {
                return Route::NotFound;
            };
            let id = id.as_str();
            match (request.method(), segments.next(), segments.next()) {
                (&Method::GET, None, None) => Route::SessionInspect { id: id.to_string() },
                (&Method::DELETE, None, None) => Route::SessionDelete { id: id.to_string() },
                (&Method::POST, Some("attach"), None) => Route::SessionAttach { id: id.to_string() },
                (&Method::POST, Some("watch"), None) => Route::SessionWatch { id: id.to_string() },
                (&Method::POST, Some("detach"), None) => Route::SessionDetach { id: id.to_string() },
                (&Method::POST, Some("expect"), None) => Route::SessionExpect { id: id.to_string() },
                (&Method::POST, Some("input"), None) => Route::SessionInput { id: id.to_string() },
                (&Method::POST, Some("paste-with-mark"), None) => Route::SessionPasteWithMark { id: id.to_string() },
                (&Method::POST, Some("keys"), None) => Route::SessionKeys { id: id.to_string() },
                (&Method::POST, Some("keys-with-mark"), None) => Route::SessionKeysWithMark { id: id.to_string() },
                (&Method::POST, Some("mark"), None) => Route::SessionMark { id: id.to_string() },
                (&Method::POST, Some("record"), None) => Route::SessionRecord { id: id.to_string() },
                (&Method::POST, Some("record"), Some("discard")) => Route::SessionRecordDiscard { id: id.to_string() },
                (&Method::POST, Some("resolve-marker"), None) => Route::SessionResolveMarker { id: id.to_string() },
                (&Method::POST, Some("resolve-next-marker"), None) => Route::SessionResolveNextMarker { id: id.to_string() },
                (&Method::POST, Some("resize"), None) => Route::SessionResize { id: id.to_string() },
                (&Method::GET, Some("screen"), None) => Route::SessionScreen { id: id.to_string() },
                (&Method::POST, Some("signal"), None) => Route::SessionSignal { id: id.to_string() },
                (&Method::GET, Some("snapshot"), None) => Route::SessionSnapshot { id: id.to_string() },
                (&Method::POST, Some("tags"), None) => Route::SessionTags { id: id.to_string() },
                (&Method::POST, Some("recognizer"), None) => Route::SessionRecognizer { id: id.to_string() },
                (&Method::POST, Some("wait"), None) => Route::SessionWait { id: id.to_string() },
                (&Method::POST, Some("adopt"), None) => Route::SessionAdopt { id: id.to_string() },
                (&Method::POST, Some("transfer"), None) => Route::SessionTransfer { id: id.to_string() },
                _ => Route::NotFound,
            }
        }
    }
}

pub(crate) fn write_json<T: Serialize>(writer: &mut impl Write, status: StatusCode, value: &T) -> std::io::Result<()> {
    let body = serde_json::to_vec(value).map_err(Error::other)?;
    write_response(writer, response(status, "application/json", body)?)
}

pub(crate) fn write_no_content(writer: &mut impl Write) -> std::io::Result<()> {
    let response = Response::builder()
        .status(StatusCode::NO_CONTENT)
        .header(CONTENT_LENGTH, 0)
        .header(CONNECTION, "close")
        .body(Vec::new())
        .map_err(Error::other)?;
    write_response(writer, response)
}

pub(crate) fn write_switching_protocols(writer: &mut impl Write, context: &crate::output_admission::OutputContext) -> std::io::Result<()> {
    write_switching_protocols_for(writer, "cleat-attach/1", context)
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn write_transfer_switching_protocols(writer: &mut impl Write) -> std::io::Result<()> {
    write!(writer, "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: {TRANSFER_UPGRADE}\r\n\r\n")
}

pub(crate) fn write_packet_switching_protocols(
    writer: &mut impl Write,
    upgrade: &str,
    context: &crate::output_admission::OutputContext,
) -> std::io::Result<()> {
    write_switching_protocols_for(writer, upgrade, context)
}

fn write_switching_protocols_for(
    writer: &mut impl Write,
    upgrade: &str,
    context: &crate::output_admission::OutputContext,
) -> std::io::Result<()> {
    write!(writer, "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: {upgrade}\r\nx-cleat-output-admission: 1\r\n")?;
    if let Some(warning) = context.warning() {
        write!(writer, "x-cleat-output-warning: {warning}\r\n")?;
    }
    write!(writer, "\r\n")
}

pub(crate) fn request_has_upgrade_token(request: &HttpRequest, token: &str) -> bool {
    request.headers().get(UPGRADE).and_then(|value| value.to_str().ok()).is_some_and(|value| value.eq_ignore_ascii_case(token))
}

pub(crate) fn write_error(writer: &mut impl Write, status: StatusCode, message: &str) -> std::io::Result<()> {
    write_json(writer, status, &ErrorResponse { error: message })
}

/// An error with a reason that a client can word itself.
pub(crate) fn write_refusal(writer: &mut impl Write, status: StatusCode, reason: Refusal, message: &str) -> std::io::Result<()> {
    write_json(writer, status, &serde_json::json!({ "error": message, "reason": reason.as_str() }))
}

pub(crate) fn snapshot_response(snapshot: TerminalSnapshot) -> SnapshotResponse {
    SnapshotResponse {
        cols: snapshot.cols,
        rows: snapshot.rows,
        geometry: snapshot.geometry.into(),
        viewport_kind: viewport_kind_name(snapshot.viewport_kind).to_string(),
        scrollback_offset_rows: snapshot.scrollback_offset_rows,
        scrollbar: snapshot.scrollbar.into(),
        terminal_modes: terminal_modes_response(snapshot.terminal_modes),
        cells: snapshot
            .cells
            .into_iter()
            .map(|cell| CellResponse {
                graphemes: cell.graphemes,
                fg: RgbResponse { r: cell.fg.r, g: cell.fg.g, b: cell.fg.b },
                bg: RgbResponse { r: cell.bg.r, g: cell.bg.g, b: cell.bg.b },
                flags: cell.flags.bits(),
                width: cell_width_name(cell.width).to_string(),
            })
            .collect(),
        cursor: CursorResponse {
            col: snapshot.cursor.col,
            row: snapshot.cursor.row,
            visible: snapshot.cursor.visible,
            style: cursor_style_name(snapshot.cursor.style).to_string(),
            blink: snapshot.cursor.blink,
            wide_tail: snapshot.cursor.wide_tail,
        },
        dirty: dirty_name(snapshot.dirty).to_string(),
    }
}

fn terminal_modes_response(modes: cleat_protocol::vt::TerminalModeState) -> TerminalModeResponse {
    TerminalModeResponse {
        active_alternate_screen: modes.active_alternate_screen,
        application_cursor_keys: modes.application_cursor_keys,
        alternate_scroll: modes.alternate_scroll,
        mouse_tracking: modes.mouse_tracking,
        mouse_tracking_mode: mouse_tracking_mode_name(modes.mouse_tracking_mode).to_string(),
        mouse_report_format: mouse_report_format_name(modes.mouse_report_format).to_string(),
        mouse_sgr: modes.mouse_sgr,
        mouse_sgr_pixels: modes.mouse_sgr_pixels,
    }
}

fn response(status: StatusCode, content_type: &'static str, body: Vec<u8>) -> std::io::Result<Response<Vec<u8>>> {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .header(CONTENT_LENGTH, body.len())
        .header(CONNECTION, "close")
        .body(body)
        .map_err(Error::other)
}

fn write_response(writer: &mut impl Write, response: Response<Vec<u8>>) -> std::io::Result<()> {
    let status = response.status();
    let reason = status.canonical_reason().unwrap_or("");
    write!(writer, "HTTP/1.1 {} {}\r\n", status.as_u16(), reason)?;
    for (name, value) in response.headers() {
        writer.write_all(name.as_str().as_bytes())?;
        writer.write_all(b": ")?;
        writer.write_all(value.as_bytes())?;
        writer.write_all(b"\r\n")?;
    }
    writer.write_all(b"\r\n")?;
    writer.write_all(response.body())
}

fn content_length(headers: &[httparse::Header<'_>]) -> std::io::Result<usize> {
    for header in headers {
        if header.name.eq_ignore_ascii_case("content-length") {
            let value = std::str::from_utf8(header.value).map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
            return value.trim().parse().map_err(|err| Error::new(ErrorKind::InvalidData, format!("invalid content-length: {err}")));
        }
    }
    Ok(0)
}

fn header_end_index(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

#[cfg(test)]
pub(crate) fn read_http_request_for_test(stream: &mut impl Read) -> String {
    let mut bytes = Vec::new();
    loop {
        let mut buf = [0; 1024];
        let n = stream.read(&mut buf).expect("read request");
        assert_ne!(n, 0, "connection closed before request completed");
        bytes.extend_from_slice(&buf[..n]);
        if http_request_complete_for_test(&bytes) {
            return String::from_utf8(bytes).expect("request utf8");
        }
    }
}

#[cfg(test)]
fn http_request_complete_for_test(bytes: &[u8]) -> bool {
    let Some(header_end) = header_end_index(bytes) else {
        return false;
    };
    let header = String::from_utf8_lossy(&bytes[..header_end + 4]);
    let content_length = header
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().expect("content length"))
        })
        .unwrap_or(0);
    bytes.len() >= header_end + 4 + content_length
}

fn dirty_name(dirty: DirtyState) -> &'static str {
    match dirty {
        DirtyState::Clean => "clean",
        DirtyState::Partial => "partial",
        DirtyState::Full => "full",
    }
}

fn cell_width_name(width: TerminalCellWidth) -> &'static str {
    match width {
        TerminalCellWidth::Narrow => "narrow",
        TerminalCellWidth::Wide => "wide",
        TerminalCellWidth::SpacerTail => "spacer_tail",
        TerminalCellWidth::SpacerHead => "spacer_head",
    }
}

fn cursor_style_name(style: TerminalCursorStyle) -> &'static str {
    match style {
        TerminalCursorStyle::Bar => "bar",
        TerminalCursorStyle::Block => "block",
        TerminalCursorStyle::Underline => "underline",
        TerminalCursorStyle::BlockHollow => "block_hollow",
    }
}

fn viewport_kind_name(kind: TerminalViewportKind) -> &'static str {
    match kind {
        TerminalViewportKind::LiveNormal => "live_normal",
        TerminalViewportKind::LiveAlternate => "live_alternate",
        TerminalViewportKind::NormalScrollback => "normal_scrollback",
    }
}

fn mouse_tracking_mode_name(mode: cleat_protocol::vt::MouseTrackingMode) -> &'static str {
    match mode {
        cleat_protocol::vt::MouseTrackingMode::None => "none",
        cleat_protocol::vt::MouseTrackingMode::X10 => "x10",
        cleat_protocol::vt::MouseTrackingMode::Normal => "normal",
        cleat_protocol::vt::MouseTrackingMode::Button => "button",
        cleat_protocol::vt::MouseTrackingMode::Any => "any",
    }
}

fn mouse_report_format_name(format: cleat_protocol::vt::MouseReportFormat) -> &'static str {
    match format {
        cleat_protocol::vt::MouseReportFormat::Legacy => "legacy",
        cleat_protocol::vt::MouseReportFormat::Sgr => "sgr",
        cleat_protocol::vt::MouseReportFormat::SgrPixels => "sgr_pixels",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_upgrade_does_not_claim_output_admission() {
        let mut bytes = Vec::new();
        write_transfer_switching_protocols(&mut bytes).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("x-cleat-output-admission"));
        bytes.extend_from_slice(b"transfer bytes");
        let mut input = bytes.as_slice();
        assert_eq!(read_transfer_response_head(&mut input).unwrap().status, StatusCode::SWITCHING_PROTOCOLS);
        assert_eq!(input, b"transfer bytes");
        assert!(read_response_head(&mut bytes.as_slice()).is_err());
    }

    #[test]
    fn output_upgrade_requires_daemon_admission_acknowledgement() {
        let legacy = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: cleat-attach/1\r\n\r\n";
        assert!(read_response_head(&mut &legacy[..]).unwrap_err().to_string().contains("upgrade/restart"));
        let mut current = Vec::new();
        write_packet_switching_protocols(&mut current, "cleat-packet/1", &crate::output_admission::OutputContext::External).unwrap();
        current.extend_from_slice(b"unread packet bytes");
        let mut input = current.as_slice();
        assert_eq!(read_response_head(&mut input).unwrap().status, StatusCode::SWITCHING_PROTOCOLS);
        assert_eq!(input, b"unread packet bytes");
    }

    #[test]
    fn remote_upgrade_warning_reaches_client_diagnostics_without_consuming_frames() {
        let mut bytes = Vec::new();
        write_packet_switching_protocols(&mut bytes, "cleat-packet/1", &crate::output_admission::OutputContext::Remote).unwrap();
        bytes.extend_from_slice(b"packet bytes");
        let mut input = bytes.as_slice();
        let response = read_response_head(&mut input).unwrap();
        let mut diagnostic = Vec::new();
        response.write_output_warning(&mut diagnostic).unwrap();
        assert_eq!(diagnostic, b"cleat: warning: cycle protection does not cover remote relationships\n");
        assert_eq!(input, b"packet bytes");
    }

    #[test]
    fn reads_http_request_with_body_split_after_prefix() {
        let mut reader = b"T /sessions/alpha/keys HTTP/1.1\r\nHost: cleat\r\nContent-Length: 17\r\n\r\n{\"bytes\":[1,2,3]}".as_slice();

        let request = read_request_with_prefix(&mut reader, b"POS").expect("request");

        assert_eq!(request.method(), Method::POST);
        assert_eq!(request.uri(), "/sessions/alpha/keys");
        assert_eq!(request.body(), br#"{"bytes":[1,2,3]}"#);
    }

    #[test]
    fn detects_http_methods_from_five_byte_prefix() {
        for prefix in [b"GET /".as_slice(), b"POST ", b"PUT /", b"DELET", b"PATCH", b"HEAD ", b"OPTIO"] {
            assert!(looks_like_http_prefix(prefix));
        }
        assert!(!looks_like_http_prefix(b"\0\0\0\0\0"));
    }

    #[test]
    fn routes_provider_critical_session_endpoints() {
        let cases = [
            ("GET", "/healthz", Route::Health),
            ("POST", "/connect", Route::PacketConnect),
            ("GET", "/sessions", Route::Sessions),
            ("POST", "/sessions", Route::SessionCreate),
            ("GET", "/sessions/alpha", Route::SessionInspect { id: "alpha".to_string() }),
            ("GET", "/sessions/work%2312%2Fcoder", Route::SessionInspect { id: "work#12/coder".to_string() }),
            (
                "POST",
                "/sessions/project%3Ak%2Fconvoy%3Agovernor/attach",
                Route::SessionAttach { id: "project:k/convoy:governor".to_string() },
            ),
            ("DELETE", "/sessions/alpha", Route::SessionDelete { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/attach", Route::SessionAttach { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/watch", Route::SessionWatch { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/detach", Route::SessionDetach { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/expect", Route::SessionExpect { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/input", Route::SessionInput { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/paste-with-mark", Route::SessionPasteWithMark { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/keys", Route::SessionKeys { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/keys-with-mark", Route::SessionKeysWithMark { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/mark", Route::SessionMark { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/record", Route::SessionRecord { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/record/discard", Route::SessionRecordDiscard { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/resolve-marker", Route::SessionResolveMarker { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/resolve-next-marker", Route::SessionResolveNextMarker { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/resize", Route::SessionResize { id: "alpha".to_string() }),
            ("GET", "/sessions/alpha/screen", Route::SessionScreen { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/signal", Route::SessionSignal { id: "alpha".to_string() }),
            ("GET", "/sessions/alpha/snapshot", Route::SessionSnapshot { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/tags", Route::SessionTags { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/recognizer", Route::SessionRecognizer { id: "alpha".to_string() }),
            ("POST", "/sessions/alpha/wait", Route::SessionWait { id: "alpha".to_string() }),
        ];

        for (method, path, expected) in cases {
            let request = Request::builder().method(method).uri(path).body(Vec::new()).expect("request");
            assert_eq!(route(&request), expected);
        }
    }

    #[test]
    fn writes_json_with_content_length() {
        let mut response = Vec::new();

        write_json(&mut response, StatusCode::OK, &ErrorResponse { error: "nope" }).expect("write");
        let response = String::from_utf8(response).expect("utf8");

        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(response.contains("content-type: application/json\r\n"));
        assert!(response.ends_with("{\"error\":\"nope\"}"));
    }

    #[test]
    fn no_content_response_omits_content_type() {
        let mut response = Vec::new();

        write_no_content(&mut response).expect("write");
        let response = String::from_utf8(response).expect("utf8");

        assert!(response.starts_with("HTTP/1.1 204 No Content\r\n"));
        assert!(response.contains("content-length: 0\r\n"));
        assert!(!response.contains("content-type:"));
    }
}

#[cfg(test)]
mod guarded_send_compatibility {
    use super::*;

    // The old daemon's tag dispatch rejects guarded writes and clears even though it
    // would ignore unknown fields on a normal send. Unguarded wire requests stay compatible.
    #[test]
    fn guarded_send_uses_a_kind_older_daemons_cannot_execute() {
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        enum LegacyInput {
            Send { text: String },
        }
        for selector in [None, Some("screen".to_string()), Some("composer[value='']".to_string())] {
            let request = InputRequest::Send {
                text: "message".into(),
                submit: true,
                no_enter: false,
                paste: false,
                controller_idle_ms: None,
                selector: selector.clone(),
                marker_name: None,
                acknowledge: false,
                key: None,
            };
            let body = request.transaction_body().unwrap();
            assert_eq!(serde_json::from_value::<InputRequest>(body.clone()).unwrap(), request);
            let old = serde_json::from_value::<LegacyInput>(body);
            if selector.is_some() {
                assert!(old.is_err());
            } else {
                assert!(matches!(old, Ok(LegacyInput::Send { text }) if text == "message"));
            }
        }
        // A key must never be dropped by an older daemon: its kind is unknown there too.
        let keyed = InputRequest::Send {
            text: "message".into(),
            submit: true,
            no_enter: false,
            paste: false,
            controller_idle_ms: None,
            selector: Some("screen".into()),
            marker_name: None,
            acknowledge: false,
            key: Some("k".into()),
        };
        let body = keyed.transaction_body().unwrap();
        assert_eq!(body["kind"], "keyed_send");
        assert_eq!(serde_json::from_value::<InputRequest>(body.clone()).unwrap(), keyed);
        assert!(serde_json::from_value::<LegacyInput>(body).is_err());
        // A guarded clear is likewise known-unsent on a daemon without it (#393).
        let clear = InputRequest::GuardedClear { draft: "draft".into(), controller_idle_ms: 2000, marker_name: None };
        let body = clear.transaction_body().unwrap();
        assert_eq!(serde_json::from_value::<InputRequest>(body.clone()).unwrap(), clear);
        assert!(serde_json::from_value::<LegacyInput>(body).is_err());
    }
}
