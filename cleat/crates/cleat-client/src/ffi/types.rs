//! The C interface's types and constants, and how the client's values become
//! them. `include/cleat_client.h` declares the same.
use std::{ffi::c_void, ptr};

use cleat_protocol::{
    provider::{
        DirtyState, RowCells, TerminalCellWidth, TerminalCursor, TerminalCursorStyle, TerminalGeometry, TerminalImagePlacement,
        TerminalImageResource, TerminalRenderUpdate, TerminalRenderUpdateOpKind, TerminalRgb, TerminalScrollbackExtent,
        TerminalScrollbarState, TerminalStyleColor, TerminalStyleColorTag, TerminalViewportKind, TerminalVirtualPlacement, ViewportCommand,
        ViewportCommandOutcome, TERMINAL_IMAGE_PLACEMENT_VIRTUAL,
    },
    vt::{MouseReportFormat, MouseTrackingMode, TerminalModeState},
};

pub const CLEAT_PROVIDER_ABI_VERSION: u32 = 14;
pub const CLEAT_TRANSPORT_UNIX_SOCKET: u32 = 1;
pub const CLEAT_TRANSPORT_COMMAND: u32 = 2;
pub const CLEAT_SESSION_CONNECTING: u32 = 0;
pub const CLEAT_SESSION_STREAMING: u32 = 1;
pub const CLEAT_SESSION_DISCONNECTED: u32 = 2;
pub const CLEAT_SESSION_CLOSED: u32 = 3;
pub const CLEAT_PROGRAM_UNKNOWN: u32 = 0;
pub const CLEAT_PROGRAM_RUNNING: u32 = 1;
pub const CLEAT_PROGRAM_EXITED: u32 = 2;
pub const CLEAT_PROGRAM_EXITED_STATUS_UNKNOWN: u32 = 3;
pub const CLEAT_ROLE_UNKNOWN: u32 = 0;
pub const CLEAT_ROLE_WATCHER: u32 = 1;
pub const CLEAT_ROLE_CONTROLLER: u32 = 2;
/// To attach with no default view (see `cleat_session_open_view`).
pub const CLEAT_ROLE_NO_VIEW: u32 = 3;
/// To ask for control without a say in the terminal's size.
pub const CLEAT_ROLE_TYPIST: u32 = 4;
pub const CLEAT_SIZE_VOTE_NONE: u32 = 0;
pub const CLEAT_SIZE_VOTE_COUNTED: u32 = 1;
pub const CLEAT_SIZE_VOTE_LAPSED: u32 = 2;
pub const CLEAT_LIMIT_ALL_SESSIONS: u32 = 1;
pub const CLEAT_LIMIT_NAMED_SESSIONS: u32 = 2;
pub const CLEAT_LIMIT_TAGGED_SESSIONS: u32 = 3;
pub const CLEAT_REFUSAL_NONE: u32 = 0;
pub const CLEAT_REFUSAL_CLIENT_TOO_OLD: u32 = 1;
pub const CLEAT_REFUSAL_DAEMON_TOO_OLD: u32 = 2;
pub const CLEAT_REFUSAL_INVALID_LIMIT: u32 = 3;
pub const CLEAT_REFUSAL_NOT_ALLOWED: u32 = 4;
pub const CLEAT_REFUSAL_STALE_HOLDER: u32 = 5;
pub const CLEAT_ATTACHMENT_PRINCIPAL: u32 = 0;
pub const CLEAT_ATTACHMENT_SUPERVISOR: u32 = 1;
pub const CLEAT_ATTACHMENT_TOOL: u32 = 2;
pub const CLEAT_INPUT_KEY: u32 = 1;
pub const CLEAT_INPUT_TEXT: u32 = 2;
pub const CLEAT_INPUT_MOUSE: u32 = 3;
pub const CLEAT_INPUT_FOCUS: u32 = 4;
pub const CLEAT_INPUT_PASTE: u32 = 5;
pub const CLEAT_INPUT_RESIZE: u32 = 6;
pub const CLEAT_KEY_UNICODE_SCALAR: u32 = 1;
pub const CLEAT_KEY_NAMED: u32 = 2;
/// Extended W3C functional key name supplied in text/text_len.
pub const CLEAT_KEY_CODE: u32 = 3;
pub const CLEAT_KEY_ENTER: u32 = 1;
pub const CLEAT_KEY_ESCAPE: u32 = 2;
pub const CLEAT_KEY_BACKSPACE: u32 = 3;
pub const CLEAT_KEY_TAB: u32 = 4;
pub const CLEAT_KEY_DELETE: u32 = 5;
pub const CLEAT_KEY_INSERT: u32 = 6;
pub const CLEAT_KEY_HOME: u32 = 7;
pub const CLEAT_KEY_END: u32 = 8;
pub const CLEAT_KEY_PAGE_UP: u32 = 9;
pub const CLEAT_KEY_PAGE_DOWN: u32 = 10;
pub const CLEAT_KEY_ARROW_UP: u32 = 12;
pub const CLEAT_KEY_ARROW_DOWN: u32 = 13;
pub const CLEAT_KEY_ARROW_LEFT: u32 = 14;
pub const CLEAT_KEY_ARROW_RIGHT: u32 = 15;
pub const CLEAT_KEY_FUNCTION_BASE: u32 = 100;
pub const CLEAT_KEY_F1: u32 = 101;
pub const CLEAT_KEY_F2: u32 = 102;
pub const CLEAT_KEY_F3: u32 = 103;
pub const CLEAT_KEY_F4: u32 = 104;
pub const CLEAT_KEY_F5: u32 = 105;
pub const CLEAT_KEY_F6: u32 = 106;
pub const CLEAT_KEY_F7: u32 = 107;
pub const CLEAT_KEY_F8: u32 = 108;
pub const CLEAT_KEY_F9: u32 = 109;
pub const CLEAT_KEY_F10: u32 = 110;
pub const CLEAT_KEY_F11: u32 = 111;
pub const CLEAT_KEY_F12: u32 = 112;
pub const CLEAT_KEY_ACTION_PRESS: u32 = 1;
pub const CLEAT_KEY_ACTION_REPEAT: u32 = 2;
pub const CLEAT_KEY_ACTION_RELEASE: u32 = 3;
pub const CLEAT_MOD_SHIFT: u16 = 1;
pub const CLEAT_MOD_CTRL: u16 = 2;
pub const CLEAT_MOD_ALT: u16 = 4;
pub const CLEAT_MOD_SUPER: u16 = 8;
pub const CLEAT_MOD_CAPS_LOCK: u16 = 16;
pub const CLEAT_MOD_NUM_LOCK: u16 = 32;
pub const CLEAT_MOUSE_PRESS: u32 = 1;
pub const CLEAT_MOUSE_RELEASE: u32 = 2;
pub const CLEAT_MOUSE_MOVE: u32 = 3;
pub const CLEAT_MOUSE_WHEEL: u32 = 4;
pub const CLEAT_MOUSE_BUTTON_NONE: u32 = 0;
pub const CLEAT_MOUSE_BUTTON_LEFT: u32 = 1;
pub const CLEAT_MOUSE_BUTTON_MIDDLE: u32 = 2;
pub const CLEAT_MOUSE_BUTTON_RIGHT: u32 = 3;
pub const CLEAT_MOUSE_BUTTON_BACK: u32 = 4;
pub const CLEAT_MOUSE_BUTTON_FORWARD: u32 = 5;
pub const CLEAT_MOUSE_BUTTON_FLAG_LEFT: u16 = 1;
pub const CLEAT_MOUSE_BUTTON_FLAG_MIDDLE: u16 = 2;
pub const CLEAT_MOUSE_BUTTON_FLAG_RIGHT: u16 = 4;
pub const CLEAT_MOUSE_BUTTON_FLAG_BACK: u16 = 8;
pub const CLEAT_MOUSE_BUTTON_FLAG_FORWARD: u16 = 16;
pub const CLEAT_MOUSE_TRACKING_NONE: u32 = 0;
pub const CLEAT_MOUSE_TRACKING_X10: u32 = 1;
pub const CLEAT_MOUSE_TRACKING_NORMAL: u32 = 2;
pub const CLEAT_MOUSE_TRACKING_BUTTON: u32 = 3;
pub const CLEAT_MOUSE_TRACKING_ANY: u32 = 4;
pub const CLEAT_MOUSE_FORMAT_LEGACY: u32 = 0;
pub const CLEAT_MOUSE_FORMAT_SGR: u32 = 1;
pub const CLEAT_MOUSE_FORMAT_SGR_PIXELS: u32 = 2;
pub const CLEAT_CELL_WIDTH_NARROW: u32 = 0;
pub const CLEAT_CELL_WIDTH_WIDE: u32 = 1;
pub const CLEAT_CELL_WIDTH_SPACER_TAIL: u32 = 2;
pub const CLEAT_CELL_WIDTH_SPACER_HEAD: u32 = 3;
pub const CLEAT_CURSOR_STYLE_BAR: u32 = 0;
pub const CLEAT_CURSOR_STYLE_BLOCK: u32 = 1;
pub const CLEAT_CURSOR_STYLE_UNDERLINE: u32 = 2;
pub const CLEAT_CURSOR_STYLE_BLOCK_HOLLOW: u32 = 3;
pub const CLEAT_VIEWPORT_LIVE_NORMAL: u32 = 1;
pub const CLEAT_VIEWPORT_LIVE_ALTERNATE: u32 = 2;
pub const CLEAT_VIEWPORT_NORMAL_SCROLLBACK: u32 = 3;
pub const CLEAT_VIEWPORT_COMMAND_TOP: u32 = 1;
pub const CLEAT_VIEWPORT_COMMAND_BOTTOM: u32 = 2;
pub const CLEAT_VIEWPORT_COMMAND_DELTA_ROWS: u32 = 3;
pub const CLEAT_VIEWPORT_OUTCOME_MOVED: u32 = 1;
pub const CLEAT_VIEWPORT_OUTCOME_NO_OP: u32 = 2;
pub const CLEAT_VIEWPORT_OUTCOME_UNSUPPORTED: u32 = 3;
pub const CLEAT_RENDER_UPDATE_VERSION: u32 = 1;
pub const CLEAT_RENDER_OP_FULL_VISIBLE_REPLACE: u32 = 1;
pub const CLEAT_RENDER_OP_ROW_REPLACE: u32 = 2;
pub const CLEAT_RENDER_OP_SCROLL_COPY: u32 = 3;
pub const CLEAT_STYLE_COLOR_NONE: u32 = 0;
pub const CLEAT_STYLE_COLOR_PALETTE: u32 = 1;
pub const CLEAT_STYLE_COLOR_RGB: u32 = 2;
pub const CLEAT_IMAGE_FORMAT_RGB: u32 = 0;
pub const CLEAT_IMAGE_FORMAT_RGBA: u32 = 1;
pub const CLEAT_IMAGE_FORMAT_PNG: u32 = 2;
pub const CLEAT_IMAGE_FORMAT_GRAY_ALPHA: u32 = 3;
pub const CLEAT_IMAGE_FORMAT_GRAY: u32 = 4;
pub const CLEAT_IMAGE_COMPRESSION_NONE: u32 = 0;
pub const CLEAT_IMAGE_COMPRESSION_ZLIB_DEFLATE: u32 = 1;
pub const CLEAT_IMAGE_PLACEMENT_VIRTUAL: u32 = TERMINAL_IMAGE_PLACEMENT_VIRTUAL;
/// Additive ABI-11 export; no existing structure grows.
pub const CLEAT_VIRTUAL_PLACEMENT_VERSION: u32 = 1;
pub const CLEAT_IMAGE_BACKING_FILE: u32 = 1;
pub const CLEAT_IMAGE_BACKING_SHM: u32 = 2;

pub type CleatImageResourceDataFn = Option<unsafe extern "C" fn(user_data: *mut c_void, data: *const u8, data_len: usize) -> bool>;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CleatDirtyState {
    #[default]
    Clean = 0,
    Partial = 1,
    Full = 2,
}

impl From<DirtyState> for CleatDirtyState {
    fn from(value: DirtyState) -> Self {
        match value {
            DirtyState::Clean => Self::Clean,
            DirtyState::Partial => Self::Partial,
            DirtyState::Full => Self::Full,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CleatStr {
    pub ptr: *const u8,
    pub len: usize,
}

/// The most a connection may do. `size` is `sizeof(cleat_limit)`; later
/// versions may append fields.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CleatLimit {
    pub size: usize,
    /// `CLEAT_LIMIT_*_SESSIONS`.
    pub sessions: u32,
    /// `CLEAT_ROLE_WATCHER`, `CLEAT_ROLE_TYPIST` or `CLEAT_ROLE_CONTROLLER`.
    pub role: u32,
    /// The ids of the sessions, or the tags that each of them has.
    pub names: *const CleatStr,
    pub name_count: usize,
}

/// How a daemon provider reaches a daemon it does not manage. `size` is
/// `sizeof(cleat_provider_transport)`; later versions may append fields.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CleatProviderTransport {
    pub size: usize,
    pub kind: u32,
    /// `CLEAT_TRANSPORT_UNIX_SOCKET`: the daemon socket (UTF-8 path).
    pub socket_path: *const u8,
    pub socket_path_len: usize,
    /// `CLEAT_TRANSPORT_COMMAND`: the program and its arguments.
    pub argv: *const CleatStr,
    pub argc: usize,
}

impl Default for CleatProviderTransport {
    fn default() -> Self {
        Self { size: std::mem::size_of::<Self>(), kind: 0, socket_path: ptr::null(), socket_path_len: 0, argv: ptr::null(), argc: 0 }
    }
}

/// A daemon provider's transport state, filled by
/// `cleat_provider_transport_state`. The caller sets `size` and lends the
/// `error` and `warning` buffers; each `*_len` comes back as the text's length,
/// cut at a character boundary to fit its buffer (0 when absent).
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CleatTransportState {
    pub size: usize,
    pub connected: bool,
    /// False once a command transport has failed: it is not respawned.
    pub retrying: bool,
    /// Why the transport is down (a command's own last stderr line).
    pub error: *mut u8,
    pub error_capacity: usize,
    pub error_len: usize,
    /// The daemon's output-admission warning; never part of rendered content.
    pub warning: *mut u8,
    pub warning_capacity: usize,
    pub warning_len: usize,
}

impl Default for CleatTransportState {
    fn default() -> Self {
        Self {
            size: std::mem::size_of::<Self>(),
            connected: false,
            retrying: false,
            error: ptr::null_mut(),
            error_capacity: 0,
            error_len: 0,
            warning: ptr::null_mut(),
            warning_capacity: 0,
            warning_len: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CleatRgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatCursor {
    pub col: u16,
    pub row: u16,
    pub visible: bool,
    pub style: u32,
    pub blink: bool,
    pub wide_tail: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatTerminalGeometry {
    pub cell_width_px: f32,
    pub cell_height_px: f32,
    pub content_x_px: f32,
    pub content_y_px: f32,
    pub content_width_px: f32,
    pub content_height_px: f32,
}

impl From<CleatTerminalGeometry> for TerminalGeometry {
    fn from(value: CleatTerminalGeometry) -> Self {
        TerminalGeometry {
            cell_width_px: value.cell_width_px,
            cell_height_px: value.cell_height_px,
            content_x_px: value.content_x_px,
            content_y_px: value.content_y_px,
            content_width_px: value.content_width_px,
            content_height_px: value.content_height_px,
        }
        .sanitized()
    }
}

impl From<TerminalGeometry> for CleatTerminalGeometry {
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

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatTerminalModeState {
    pub mouse_tracking: bool,
    pub mouse_tracking_mode: u32,
    pub mouse_report_format: u32,
    pub mouse_sgr: bool,
    pub mouse_sgr_pixels: bool,
    pub active_alternate_screen: bool,
    pub application_cursor_keys: bool,
    pub alternate_scroll: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatStyleColor {
    pub size: usize,
    pub tag: u32,
    pub palette_index: u8,
    pub rgb: CleatRgb,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatRenderStyle {
    pub size: usize,
    pub flags: u32,
    pub width: u32,
    pub fg: CleatRgb,
    pub bg: CleatRgb,
    pub fg_color: CleatStyleColor,
    pub bg_color: CleatStyleColor,
    pub underline_style: u32,
    pub underline_color: CleatStyleColor,
    pub protected_cell: bool,
    pub has_hyperlink: bool,
    pub semantic: u32,
    pub hyperlink_id: u64,
    pub hyperlink_uri: CleatStr,
    pub content_tag: u32,
    pub has_text: bool,
    pub has_styling: bool,
    pub style_id: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatRenderCell {
    pub size: usize,
    pub graphemes: *const u32,
    pub grapheme_count: usize,
    pub style: CleatRenderStyle,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatRenderRow {
    pub size: usize,
    pub row: u16,
    pub col_count: u16,
    pub cells: *const CleatRenderCell,
    pub cell_count: usize,
    pub wrap: bool,
    pub wrap_continuation: bool,
    pub has_graphemes: bool,
    pub has_styling: bool,
    pub has_hyperlink: bool,
    pub semantic_prompt: u32,
    pub has_kitty_virtual_placeholder: bool,
    pub dirty: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatVirtualPlacement {
    pub size: usize,
    pub version: u32,
    pub handle: u64,
    pub creation_order: u64,
    pub image_id: u32,
    pub generation: u64,
    pub placement_id: u32,
    pub placement_id_explicit: bool,
    pub columns: u32,
    pub rows: u32,
    pub z: i32,
    pub source_x: u32,
    pub source_y: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub x_offset_px: u32,
    pub y_offset_px: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatRenderUpdateOp {
    pub size: usize,
    pub kind: u32,
    pub first_row: u16,
    pub row_count: u16,
    pub col_count: u16,
    pub rows: *const CleatRenderRow,
    pub row_desc_count: usize,
    pub cells: *const CleatRenderCell,
    pub cell_count: usize,
    pub src_row: u16,
    pub dst_row: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatImageResource {
    pub size: usize,
    pub image_id: u32,
    pub generation: u64,
    pub width_px: u32,
    pub height_px: u32,
    pub format: u32,
    pub compression: u32,
    pub data_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CleatImageBacking {
    pub size: usize,
    pub kind: u32,
    pub name: *const u8,
    pub name_len: usize,
    pub width_px: u32,
    pub height_px: u32,
    pub format: u32,
    pub compression: u32,
    pub data_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatImagePlacement {
    pub size: usize,
    pub image_id: u32,
    pub generation: u64,
    pub placement_id: u32,
    pub z: i32,
    pub viewport_col: i32,
    pub viewport_row: i32,
    pub grid_cols: u32,
    pub grid_rows: u32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub source_x: u32,
    pub source_y: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub x_offset_px: u32,
    pub y_offset_px: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatRenderUpdate {
    pub size: usize,
    pub version: u32,
    pub cols: u16,
    pub rows: u16,
    pub geometry: CleatTerminalGeometry,
    pub viewport_kind: u32,
    pub scrollback_offset_rows: u64,
    pub scrollbar: CleatTerminalScrollbarState,
    pub terminal_modes: CleatTerminalModeState,
    pub render_generation: u64,
    pub cursor: CleatCursor,
    pub dirty: CleatDirtyState,
    pub ops: *const CleatRenderUpdateOp,
    pub op_count: usize,
    pub image_resources: *const CleatImageResource,
    pub image_resource_count: usize,
    pub image_placements: *const CleatImagePlacement,
    pub image_placement_count: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatInputEvent {
    pub kind: u32,
    pub modifiers: u16,
    pub consumed_modifiers: u16,
    pub focused: bool,
    pub key_action: u32,
    pub key_kind: u32,
    pub key_code: u32,
    pub text: *const u8,
    pub text_len: usize,
    pub generated_text: *const u8,
    pub generated_text_len: usize,
    pub platform_keycode: u32,
    pub physical_key: *const u8,
    pub physical_key_len: usize,
    pub mouse_kind: u32,
    pub mouse_button: u32,
    pub mouse_buttons: u16,
    pub cell_col: u16,
    pub cell_row: u16,
    pub x_px: f32,
    pub y_px: f32,
    pub wheel_delta_x: f32,
    pub wheel_delta_y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CleatInputResult {
    pub first_sequence: u64,
    pub count: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CleatScrollbackExtent {
    pub normal_scrollback_rows: u64,
    pub live_rows: u16,
    pub alternate_screen: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CleatTerminalScrollbarState {
    pub viewport_kind: u32,
    pub total_rows: u64,
    pub viewport_rows: u16,
    pub viewport_top_row: u64,
    pub at_bottom: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CleatViewportCommand {
    pub kind: u32,
    pub delta_rows: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CleatViewportCommandResult {
    pub outcome: u32,
}

/// How to open a connection. `CleatProviderTransport` says where to.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CleatConnectionDesc {
    pub abi_version: u32,
    pub directory_selectors: *const CleatStr,
    pub directory_selector_count: usize,
}

/// Which session to attach to, and as whom. A size of zero cells is one cell.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatAttachDesc {
    pub id: *const u8,
    pub id_len: usize,
    pub cols: u16,
    pub rows: u16,
    pub cell_width_px: f32,
    pub cell_height_px: f32,
    /// CLEAT_ROLE_UNKNOWN / CLEAT_ROLE_CONTROLLER request control (the daemon
    /// may grant watcher if another controller holds exclusive control);
    /// CLEAT_ROLE_WATCHER attaches read-only; CLEAT_ROLE_NO_VIEW attaches with
    /// no default view.
    pub role: u32,
    /// UTF-8 name used in seat status and watcher banners.
    pub attachment_name: *const u8,
    pub attachment_name_len: usize,
    /// CLEAT_ATTACHMENT_PRINCIPAL / SUPERVISOR / TOOL.
    pub attachment_kind: u32,
}

pub type CleatWakeFn = Option<unsafe extern "C" fn(*mut c_void)>;

pub(super) struct OwnedRenderUpdate {
    pub(super) update: CleatRenderUpdate,
    ops: Vec<CleatRenderUpdateOp>,
    rows: Vec<CleatRenderRow>,
    cells: Vec<CleatRenderCell>,
    image_resources: Vec<CleatImageResource>,
    image_placements: Vec<CleatImagePlacement>,
    pub(super) virtual_placements: Vec<CleatVirtualPlacement>,
    /// What the cells' text and hyperlinks point into.
    _text: Vec<RowCells>,
}

impl OwnedRenderUpdate {
    pub(super) fn from_update(update: TerminalRenderUpdate) -> Box<Self> {
        let mut text = Vec::new();
        let mut cells = Vec::new();
        let mut rows = Vec::new();
        let mut ops = Vec::new();
        for op in update.ops {
            let first_row = rows.len();
            let first_cell = cells.len();
            for row in op.rows {
                let row_first_cell = cells.len();
                for cell in &row.cells {
                    let uri = &cell.style.hyperlink_uri;
                    cells.push(CleatRenderCell {
                        size: std::mem::size_of::<CleatRenderCell>(),
                        graphemes: if cell.graphemes.is_empty() { ptr::null() } else { cell.graphemes.as_ptr() },
                        grapheme_count: cell.graphemes.len(),
                        style: CleatRenderStyle {
                            size: std::mem::size_of::<CleatRenderStyle>(),
                            flags: cell.style.flags.bits(),
                            width: cell_width_tag(cell.style.width),
                            fg: rgb_to_ffi(cell.style.resolved_fg),
                            bg: rgb_to_ffi(cell.style.resolved_bg),
                            fg_color: style_color_to_ffi(&cell.style.fg_color),
                            bg_color: style_color_to_ffi(&cell.style.bg_color),
                            underline_style: cell.style.underline_style,
                            underline_color: style_color_to_ffi(&cell.style.underline_color),
                            protected_cell: cell.style.protected,
                            has_hyperlink: cell.style.has_hyperlink,
                            semantic: cell.style.semantic,
                            hyperlink_id: cell.style.hyperlink_id,
                            hyperlink_uri: CleatStr { ptr: uri.as_ptr(), len: uri.len() },
                            content_tag: cell.style.content_tag,
                            has_text: cell.style.has_text,
                            has_styling: cell.style.has_styling,
                            style_id: cell.style.style_id,
                        },
                    });
                }
                rows.push(CleatRenderRow {
                    size: std::mem::size_of::<CleatRenderRow>(),
                    row: row.row,
                    col_count: row.col_count,
                    cells: ptr::null(),
                    cell_count: cells.len() - row_first_cell,
                    wrap: row.wrap,
                    wrap_continuation: row.wrap_continuation,
                    has_graphemes: row.has_graphemes,
                    has_styling: row.has_styling,
                    has_hyperlink: row.has_hyperlink,
                    semantic_prompt: row.semantic_prompt,
                    has_kitty_virtual_placeholder: row.has_kitty_virtual_placeholder,
                    dirty: row.dirty,
                });
                text.push(row.cells);
            }
            let cell_count = cells.len() - first_cell;
            ops.push(CleatRenderUpdateOp {
                size: std::mem::size_of::<CleatRenderUpdateOp>(),
                kind: render_update_op_kind_to_ffi(op.kind),
                first_row: op.first_row,
                row_count: op.row_count,
                col_count: op.col_count,
                rows: ptr::null(),
                row_desc_count: rows.len() - first_row,
                cells: ptr::null(),
                cell_count,
                src_row: op.src_row,
                dst_row: op.dst_row,
            });
        }
        let image_resources: Vec<CleatImageResource> = update.image_resources.iter().map(image_resource_to_ffi).collect();
        let image_placements: Vec<CleatImagePlacement> = update.image_placements.iter().map(image_placement_to_ffi).collect();
        let mut owned = Box::new(Self {
            update: CleatRenderUpdate {
                size: std::mem::size_of::<CleatRenderUpdate>(),
                version: CLEAT_RENDER_UPDATE_VERSION,
                cols: update.cols,
                rows: update.rows,
                geometry: update.geometry.into(),
                viewport_kind: viewport_kind_to_ffi(update.viewport_kind),
                scrollback_offset_rows: update.scrollback_offset_rows,
                scrollbar: scrollbar_to_ffi(update.scrollbar),
                terminal_modes: terminal_modes_to_ffi(update.terminal_modes),
                render_generation: update.render_generation,
                cursor: cursor_to_ffi(update.cursor),
                dirty: update.dirty.into(),
                ops: ptr::null(),
                op_count: ops.len(),
                image_resources: ptr::null(),
                image_resource_count: image_resources.len(),
                image_placements: ptr::null(),
                image_placement_count: image_placements.len(),
            },
            ops,
            rows,
            cells,
            image_resources,
            image_placements,
            virtual_placements: update.virtual_placements.iter().map(virtual_placement_to_ffi).collect(),
            _text: text,
        });
        let mut first_cell = 0usize;
        for row in &mut owned.rows {
            row.cells = if row.cell_count == 0 { ptr::null() } else { owned.cells[first_cell..].as_ptr() };
            first_cell += row.cell_count;
        }
        first_cell = 0;
        let mut first_row = 0usize;
        let mut row_ranges = Vec::new();
        for (op_idx, op) in owned.ops.iter_mut().enumerate() {
            op.cells = if op.cell_count == 0 { ptr::null() } else { owned.cells[first_cell..].as_ptr() };
            row_ranges.push((op_idx, first_row, op.row_desc_count));
            first_row += op.row_desc_count;
            first_cell += op.cell_count;
        }
        for (op_idx, first_row, row_desc_count) in row_ranges {
            owned.ops[op_idx].rows = if row_desc_count == 0 { ptr::null() } else { owned.rows[first_row..].as_ptr() };
            owned.ops[op_idx].row_desc_count = row_desc_count;
        }
        owned.update.ops = if owned.ops.is_empty() { ptr::null() } else { owned.ops.as_ptr() };
        owned.update.image_resources = if owned.image_resources.is_empty() { ptr::null() } else { owned.image_resources.as_ptr() };
        owned.update.image_placements = if owned.image_placements.is_empty() { ptr::null() } else { owned.image_placements.as_ptr() };
        owned
    }
}

pub fn virtual_placement_to_ffi(declaration: &TerminalVirtualPlacement) -> CleatVirtualPlacement {
    CleatVirtualPlacement {
        size: std::mem::size_of::<CleatVirtualPlacement>(),
        version: CLEAT_VIRTUAL_PLACEMENT_VERSION,
        handle: declaration.handle,
        creation_order: declaration.creation_order,
        image_id: declaration.image_id,
        generation: declaration.generation,
        placement_id: declaration.placement_id,
        placement_id_explicit: declaration.placement_id_explicit,
        columns: declaration.columns,
        rows: declaration.rows,
        z: declaration.z,
        source_x: declaration.source_x,
        source_y: declaration.source_y,
        source_width: declaration.source_width,
        source_height: declaration.source_height,
        x_offset_px: declaration.x_offset_px,
        y_offset_px: declaration.y_offset_px,
    }
}

fn image_resource_to_ffi(resource: &TerminalImageResource) -> CleatImageResource {
    CleatImageResource {
        size: std::mem::size_of::<CleatImageResource>(),
        image_id: resource.image_id,
        generation: resource.generation,
        width_px: resource.width_px,
        height_px: resource.height_px,
        format: resource.format,
        compression: resource.compression,
        data_len: resource.data_len,
    }
}

fn image_placement_to_ffi(placement: &TerminalImagePlacement) -> CleatImagePlacement {
    CleatImagePlacement {
        size: std::mem::size_of::<CleatImagePlacement>(),
        image_id: placement.image_id,
        generation: placement.generation,
        placement_id: placement.placement_id,
        z: placement.z,
        viewport_col: placement.viewport_col,
        viewport_row: placement.viewport_row,
        grid_cols: placement.grid_cols,
        grid_rows: placement.grid_rows,
        pixel_width: placement.pixel_width,
        pixel_height: placement.pixel_height,
        source_x: placement.source_x,
        source_y: placement.source_y,
        source_width: placement.source_width,
        source_height: placement.source_height,
        x_offset_px: placement.x_offset_px,
        y_offset_px: placement.y_offset_px,
        flags: placement.flags,
    }
}

pub fn terminal_modes_to_ffi(modes: TerminalModeState) -> CleatTerminalModeState {
    CleatTerminalModeState {
        mouse_tracking: modes.mouse_tracking,
        mouse_tracking_mode: match modes.mouse_tracking_mode {
            MouseTrackingMode::None => CLEAT_MOUSE_TRACKING_NONE,
            MouseTrackingMode::X10 => CLEAT_MOUSE_TRACKING_X10,
            MouseTrackingMode::Normal => CLEAT_MOUSE_TRACKING_NORMAL,
            MouseTrackingMode::Button => CLEAT_MOUSE_TRACKING_BUTTON,
            MouseTrackingMode::Any => CLEAT_MOUSE_TRACKING_ANY,
        },
        mouse_report_format: match modes.mouse_report_format {
            MouseReportFormat::Legacy => CLEAT_MOUSE_FORMAT_LEGACY,
            MouseReportFormat::Sgr => CLEAT_MOUSE_FORMAT_SGR,
            MouseReportFormat::SgrPixels => CLEAT_MOUSE_FORMAT_SGR_PIXELS,
        },
        mouse_sgr: modes.mouse_sgr,
        mouse_sgr_pixels: modes.mouse_sgr_pixels,
        active_alternate_screen: modes.active_alternate_screen,
        application_cursor_keys: modes.application_cursor_keys,
        alternate_scroll: modes.alternate_scroll,
    }
}

fn render_update_op_kind_to_ffi(kind: TerminalRenderUpdateOpKind) -> u32 {
    match kind {
        TerminalRenderUpdateOpKind::FullVisibleReplace => CLEAT_RENDER_OP_FULL_VISIBLE_REPLACE,
        TerminalRenderUpdateOpKind::RowReplace => CLEAT_RENDER_OP_ROW_REPLACE,
        TerminalRenderUpdateOpKind::ScrollCopy => CLEAT_RENDER_OP_SCROLL_COPY,
    }
}

fn rgb_to_ffi(rgb: TerminalRgb) -> CleatRgb {
    CleatRgb { r: rgb.r, g: rgb.g, b: rgb.b }
}

fn style_color_to_ffi(color: &TerminalStyleColor) -> CleatStyleColor {
    CleatStyleColor {
        size: std::mem::size_of::<CleatStyleColor>(),
        tag: match color.tag {
            TerminalStyleColorTag::None => CLEAT_STYLE_COLOR_NONE,
            TerminalStyleColorTag::Palette => CLEAT_STYLE_COLOR_PALETTE,
            TerminalStyleColorTag::Rgb => CLEAT_STYLE_COLOR_RGB,
        },
        palette_index: color.palette_index,
        rgb: color.rgb.map(rgb_to_ffi).unwrap_or_default(),
    }
}

pub fn viewport_kind_to_ffi(kind: TerminalViewportKind) -> u32 {
    match kind {
        TerminalViewportKind::LiveNormal => CLEAT_VIEWPORT_LIVE_NORMAL,
        TerminalViewportKind::LiveAlternate => CLEAT_VIEWPORT_LIVE_ALTERNATE,
        TerminalViewportKind::NormalScrollback => CLEAT_VIEWPORT_NORMAL_SCROLLBACK,
    }
}

pub fn scrollbar_to_ffi(scrollbar: TerminalScrollbarState) -> CleatTerminalScrollbarState {
    CleatTerminalScrollbarState {
        viewport_kind: viewport_kind_to_ffi(scrollbar.viewport_kind),
        total_rows: scrollbar.total_rows,
        viewport_rows: scrollbar.viewport_rows,
        viewport_top_row: scrollbar.viewport_top_row,
        at_bottom: scrollbar.at_bottom,
    }
}

pub(super) fn viewport_command_from_ffi(command: CleatViewportCommand) -> Option<ViewportCommand> {
    match command.kind {
        CLEAT_VIEWPORT_COMMAND_TOP => Some(ViewportCommand::Top),
        CLEAT_VIEWPORT_COMMAND_BOTTOM => Some(ViewportCommand::Bottom),
        CLEAT_VIEWPORT_COMMAND_DELTA_ROWS => Some(ViewportCommand::DeltaRows(command.delta_rows)),
        _ => None,
    }
}

pub(super) fn viewport_command_outcome_to_ffi(outcome: ViewportCommandOutcome) -> u32 {
    match outcome {
        ViewportCommandOutcome::Moved => CLEAT_VIEWPORT_OUTCOME_MOVED,
        ViewportCommandOutcome::NoOp => CLEAT_VIEWPORT_OUTCOME_NO_OP,
        ViewportCommandOutcome::Unsupported => CLEAT_VIEWPORT_OUTCOME_UNSUPPORTED,
    }
}

pub fn geometry_cell_size_to_backend(geometry: TerminalGeometry) -> (u32, u32) {
    (cell_px_to_backend(geometry.cell_width_px), cell_px_to_backend(geometry.cell_height_px))
}

fn cell_px_to_backend(value: f32) -> u32 {
    if value.is_finite() && value > 0.0 {
        value.round().max(1.0).min(u32::MAX as f32) as u32
    } else {
        1
    }
}

pub fn cursor_to_ffi(cursor: TerminalCursor) -> CleatCursor {
    CleatCursor {
        col: cursor.col,
        row: cursor.row,
        visible: cursor.visible,
        style: match cursor.style {
            TerminalCursorStyle::Bar => CLEAT_CURSOR_STYLE_BAR,
            TerminalCursorStyle::Block => CLEAT_CURSOR_STYLE_BLOCK,
            TerminalCursorStyle::Underline => CLEAT_CURSOR_STYLE_UNDERLINE,
            TerminalCursorStyle::BlockHollow => CLEAT_CURSOR_STYLE_BLOCK_HOLLOW,
        },
        blink: cursor.blink,
        wide_tail: cursor.wide_tail,
    }
}

pub fn cell_width_tag(width: TerminalCellWidth) -> u32 {
    match width {
        TerminalCellWidth::Narrow => CLEAT_CELL_WIDTH_NARROW,
        TerminalCellWidth::Wide => CLEAT_CELL_WIDTH_WIDE,
        TerminalCellWidth::SpacerTail => CLEAT_CELL_WIDTH_SPACER_TAIL,
        TerminalCellWidth::SpacerHead => CLEAT_CELL_WIDTH_SPACER_HEAD,
    }
}

pub(super) fn scrollback_extent_to_ffi(extent: TerminalScrollbackExtent) -> CleatScrollbackExtent {
    CleatScrollbackExtent {
        normal_scrollback_rows: extent.normal_scrollback_rows,
        live_rows: extent.live_rows,
        alternate_screen: extent.alternate_screen,
    }
}

#[cfg(test)]
mod tests {
    use std::slice;

    use cleat_protocol::provider::{
        TerminalCellFlags, TerminalImagePlacement, TerminalImageResource, TerminalRenderCell, TerminalRenderRow, TerminalRenderStyle,
        TerminalRenderUpdateOp,
    };

    use super::*;

    #[test]
    fn owned_render_update_maps_extended_style_fields() {
        let update = TerminalRenderUpdate {
            cols: 1,
            rows: 1,
            render_generation: 7,
            dirty: DirtyState::Full,
            image_resources: vec![TerminalImageResource {
                image_id: 11,
                generation: 99,
                width_px: 3,
                height_px: 4,
                format: CLEAT_IMAGE_FORMAT_RGB,
                compression: CLEAT_IMAGE_COMPRESSION_NONE,
                data_len: 36,
            }],
            image_placements: vec![TerminalImagePlacement {
                image_id: 11,
                generation: 99,
                placement_id: 2,
                z: -1,
                viewport_col: 5,
                viewport_row: -1,
                grid_cols: 3,
                grid_rows: 2,
                pixel_width: 30,
                pixel_height: 20,
                source_x: 1,
                source_y: 2,
                source_width: 3,
                source_height: 4,
                x_offset_px: 6,
                y_offset_px: 7,
                flags: TERMINAL_IMAGE_PLACEMENT_VIRTUAL,
            }],
            ops: vec![TerminalRenderUpdateOp {
                kind: TerminalRenderUpdateOpKind::FullVisibleReplace,
                first_row: 0,
                row_count: 1,
                col_count: 1,
                rows: vec![TerminalRenderRow {
                    row: 0,
                    col_count: 1,
                    cells: vec![TerminalRenderCell {
                        graphemes: vec!['x' as u32],
                        style: TerminalRenderStyle {
                            resolved_fg: TerminalRgb { r: 1, g: 2, b: 3 },
                            resolved_bg: TerminalRgb { r: 4, g: 5, b: 6 },
                            fg_color: TerminalStyleColor::palette(2),
                            bg_color: TerminalStyleColor::rgb(TerminalRgb { r: 4, g: 5, b: 6 }),
                            underline_color: TerminalStyleColor::rgb(TerminalRgb { r: 7, g: 8, b: 9 }),
                            flags: TerminalCellFlags::BOLD | TerminalCellFlags::UNDERLINE,
                            underline_style: 5,
                            width: TerminalCellWidth::Wide,
                            protected: true,
                            semantic: 2,
                            has_hyperlink: true,
                            hyperlink_id: 42,
                            hyperlink_uri: b"https://example.com/destination".to_vec(),
                            content_tag: 1,
                            has_text: true,
                            has_styling: true,
                            style_id: 9,
                        },
                    }]
                    .into(),
                    wrap: true,
                    has_graphemes: true,
                    has_styling: true,
                    has_hyperlink: true,
                    semantic_prompt: 1,
                    dirty: true,
                    ..TerminalRenderRow::default()
                }],
                src_row: 0,
                dst_row: 0,
            }],
            ..TerminalRenderUpdate::default()
        };

        let owned = OwnedRenderUpdate::from_update(update);
        let ops = unsafe { slice::from_raw_parts(owned.update.ops, owned.update.op_count) };
        assert_eq!(ops[0].row_desc_count, 1);
        let rows = unsafe { slice::from_raw_parts(ops[0].rows, ops[0].row_desc_count) };
        assert_eq!(rows[0].row, 0);
        assert_eq!(rows[0].col_count, 1);
        assert_eq!(rows[0].cell_count, 1);
        assert!(rows[0].wrap);
        assert!(rows[0].has_graphemes);
        assert!(rows[0].has_styling);
        assert!(rows[0].has_hyperlink);
        assert_eq!(rows[0].semantic_prompt, 1);
        assert!(rows[0].dirty);
        let cells = unsafe { slice::from_raw_parts(ops[0].cells, ops[0].cell_count) };
        let style = cells[0].style;
        assert_eq!(style.size, std::mem::size_of::<CleatRenderStyle>());
        assert_eq!(style.flags, (TerminalCellFlags::BOLD | TerminalCellFlags::UNDERLINE).bits());
        assert_eq!(style.width, CLEAT_CELL_WIDTH_WIDE);
        assert_eq!(style.fg, CleatRgb { r: 1, g: 2, b: 3 });
        assert_eq!(style.bg, CleatRgb { r: 4, g: 5, b: 6 });
        assert_eq!(style.fg_color.tag, CLEAT_STYLE_COLOR_PALETTE);
        assert_eq!(style.fg_color.palette_index, 2);
        assert_eq!(style.bg_color.tag, CLEAT_STYLE_COLOR_RGB);
        assert_eq!(style.underline_style, 5);
        assert_eq!(style.underline_color.tag, CLEAT_STYLE_COLOR_RGB);
        assert_eq!(style.underline_color.rgb, CleatRgb { r: 7, g: 8, b: 9 });
        assert!(style.protected_cell);
        assert!(style.has_hyperlink);
        assert_eq!(style.semantic, 2);
        assert_eq!(style.hyperlink_id, 42);
        assert_eq!(unsafe { slice::from_raw_parts(style.hyperlink_uri.ptr, style.hyperlink_uri.len) }, b"https://example.com/destination");
        assert_eq!(style.content_tag, 1);
        assert!(style.has_text);
        assert!(style.has_styling);
        assert_eq!(style.style_id, 9);

        assert_eq!(owned.update.image_resource_count, 1);
        let resources = unsafe { slice::from_raw_parts(owned.update.image_resources, owned.update.image_resource_count) };
        assert_eq!(resources[0].size, std::mem::size_of::<CleatImageResource>());
        assert_eq!(resources[0].image_id, 11);
        assert_eq!(resources[0].generation, 99);
        assert_eq!(resources[0].width_px, 3);
        assert_eq!(resources[0].height_px, 4);
        assert_eq!(resources[0].format, CLEAT_IMAGE_FORMAT_RGB);
        assert_eq!(resources[0].compression, CLEAT_IMAGE_COMPRESSION_NONE);
        assert_eq!(resources[0].data_len, 36);

        assert_eq!(owned.update.image_placement_count, 1);
        let placements = unsafe { slice::from_raw_parts(owned.update.image_placements, owned.update.image_placement_count) };
        assert_eq!(placements[0].size, std::mem::size_of::<CleatImagePlacement>());
        assert_eq!(placements[0].image_id, 11);
        assert_eq!(placements[0].generation, 99);
        assert_eq!(placements[0].placement_id, 2);
        assert_eq!(placements[0].z, -1);
        assert_eq!(placements[0].viewport_col, 5);
        assert_eq!(placements[0].viewport_row, -1);
        assert_eq!(placements[0].grid_cols, 3);
        assert_eq!(placements[0].grid_rows, 2);
        assert_eq!(placements[0].pixel_width, 30);
        assert_eq!(placements[0].pixel_height, 20);
        assert_eq!(placements[0].source_x, 1);
        assert_eq!(placements[0].source_y, 2);
        assert_eq!(placements[0].source_width, 3);
        assert_eq!(placements[0].source_height, 4);
        assert_eq!(placements[0].x_offset_px, 6);
        assert_eq!(placements[0].y_offset_px, 7);
        assert_eq!(placements[0].flags, CLEAT_IMAGE_PLACEMENT_VIRTUAL);
    }
}
