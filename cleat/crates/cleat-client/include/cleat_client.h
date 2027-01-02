#ifndef CLEAT_CLIENT_H
#define CLEAT_CLIENT_H

/*
 * A client of a Cleat daemon: its connection, its directory, and attachments
 * with their views. cleat_host.h adds starting and ending sessions and running
 * terminals in this process, to the same handles.
 */

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define CLEAT_PROVIDER_ABI_VERSION 14u
/* Explicit daemon transports (cleat_provider_transport.kind). */
#define CLEAT_TRANSPORT_UNIX_SOCKET 1u
#define CLEAT_TRANSPORT_COMMAND 2u

/* Transport state of a session (cleat_session_connection_state). */
#define CLEAT_SESSION_CONNECTING 0u
#define CLEAT_SESSION_STREAMING 1u
#define CLEAT_SESSION_DISCONNECTED 2u
#define CLEAT_SESSION_CLOSED 3u
/* Program state of a session (cleat_session_program_state). */
#define CLEAT_PROGRAM_UNKNOWN 0u
#define CLEAT_PROGRAM_RUNNING 1u
#define CLEAT_PROGRAM_EXITED 2u
#define CLEAT_PROGRAM_EXITED_STATUS_UNKNOWN 3u
/* Attachment role (cleat_session_role / cleat_attach_desc.role). */
#define CLEAT_ROLE_UNKNOWN 0u
#define CLEAT_ROLE_WATCHER 1u
#define CLEAT_ROLE_CONTROLLER 2u
/* cleat_attach_desc.role only: attach with no default view. */
#define CLEAT_ROLE_NO_VIEW 3u
/* To ask for (or limit to) control without a say in the terminal's size. What
 * is granted is then CLEAT_ROLE_CONTROLLER with CLEAT_SIZE_VOTE_NONE. */
#define CLEAT_ROLE_TYPIST 4u
/* A view's say in the terminal's size (cleat_session_size_vote). */
#define CLEAT_SIZE_VOTE_NONE 0u
#define CLEAT_SIZE_VOTE_COUNTED 1u
/* The daemon did not hear this client for a while. It counts again once heard. */
#define CLEAT_SIZE_VOTE_LAPSED 2u
/* The sessions a connection is limited to (cleat_limit.sessions). */
#define CLEAT_LIMIT_ALL_SESSIONS 1u
#define CLEAT_LIMIT_NAMED_SESSIONS 2u
/* Those with every one of the tags. */
#define CLEAT_LIMIT_TAGGED_SESSIONS 3u
/* Why a daemon refused (cleat_provider_refusal, cleat_session_refusal). */
#define CLEAT_REFUSAL_NONE 0u
#define CLEAT_REFUSAL_CLIENT_TOO_OLD 1u
#define CLEAT_REFUSAL_DAEMON_TOO_OLD 2u
/* The daemon does not know how to keep the limit that was asked for. */
#define CLEAT_REFUSAL_INVALID_LIMIT 3u
/* The session is outside the connection's limit. */
#define CLEAT_REFUSAL_NOT_ALLOWED 4u
/* The session moved to another host. The client finds it there by itself. */
#define CLEAT_REFUSAL_STALE_HOLDER 5u
#define CLEAT_ATTACHMENT_PRINCIPAL 0u
#define CLEAT_ATTACHMENT_SUPERVISOR 1u
#define CLEAT_ATTACHMENT_TOOL 2u
#define CLEAT_INPUT_KEY 1u
#define CLEAT_INPUT_TEXT 2u
#define CLEAT_INPUT_MOUSE 3u
#define CLEAT_INPUT_FOCUS 4u
#define CLEAT_INPUT_PASTE 5u
#define CLEAT_INPUT_RESIZE 6u
#define CLEAT_KEY_UNICODE_SCALAR 1u
#define CLEAT_KEY_NAMED 2u
/* Functional W3C code in text/text_len, e.g. NumpadEnter or ShiftLeft. */
#define CLEAT_KEY_CODE 3u
#define CLEAT_KEY_ENTER 1u
#define CLEAT_KEY_ESCAPE 2u
#define CLEAT_KEY_BACKSPACE 3u
#define CLEAT_KEY_TAB 4u
#define CLEAT_KEY_DELETE 5u
#define CLEAT_KEY_INSERT 6u
#define CLEAT_KEY_HOME 7u
#define CLEAT_KEY_END 8u
#define CLEAT_KEY_PAGE_UP 9u
#define CLEAT_KEY_PAGE_DOWN 10u
#define CLEAT_KEY_ARROW_UP 12u
#define CLEAT_KEY_ARROW_DOWN 13u
#define CLEAT_KEY_ARROW_LEFT 14u
#define CLEAT_KEY_ARROW_RIGHT 15u
#define CLEAT_KEY_FUNCTION_BASE 100u
#define CLEAT_KEY_F1 101u
#define CLEAT_KEY_F2 102u
#define CLEAT_KEY_F3 103u
#define CLEAT_KEY_F4 104u
#define CLEAT_KEY_F5 105u
#define CLEAT_KEY_F6 106u
#define CLEAT_KEY_F7 107u
#define CLEAT_KEY_F8 108u
#define CLEAT_KEY_F9 109u
#define CLEAT_KEY_F10 110u
#define CLEAT_KEY_F11 111u
#define CLEAT_KEY_F12 112u
#define CLEAT_KEY_ACTION_PRESS 1u
#define CLEAT_KEY_ACTION_REPEAT 2u
#define CLEAT_KEY_ACTION_RELEASE 3u
#define CLEAT_MOD_SHIFT 1u
#define CLEAT_MOD_CTRL 2u
#define CLEAT_MOD_ALT 4u
#define CLEAT_MOD_SUPER 8u
#define CLEAT_MOD_CAPS_LOCK 16u
#define CLEAT_MOD_NUM_LOCK 32u
#define CLEAT_MOUSE_PRESS 1u
#define CLEAT_MOUSE_RELEASE 2u
#define CLEAT_MOUSE_MOVE 3u
#define CLEAT_MOUSE_WHEEL 4u
#define CLEAT_MOUSE_BUTTON_NONE 0u
#define CLEAT_MOUSE_BUTTON_LEFT 1u
#define CLEAT_MOUSE_BUTTON_MIDDLE 2u
#define CLEAT_MOUSE_BUTTON_RIGHT 3u
#define CLEAT_MOUSE_BUTTON_BACK 4u
#define CLEAT_MOUSE_BUTTON_FORWARD 5u
#define CLEAT_MOUSE_BUTTON_FLAG_LEFT 1u
#define CLEAT_MOUSE_BUTTON_FLAG_MIDDLE 2u
#define CLEAT_MOUSE_BUTTON_FLAG_RIGHT 4u
#define CLEAT_MOUSE_BUTTON_FLAG_BACK 8u
#define CLEAT_MOUSE_BUTTON_FLAG_FORWARD 16u
/* Reported mouse tracking level (cleat_terminal_mode_state.mouse_tracking_mode). */
#define CLEAT_MOUSE_TRACKING_NONE 0u
#define CLEAT_MOUSE_TRACKING_X10 1u
#define CLEAT_MOUSE_TRACKING_NORMAL 2u
#define CLEAT_MOUSE_TRACKING_BUTTON 3u
#define CLEAT_MOUSE_TRACKING_ANY 4u
/* Reported mouse report format (cleat_terminal_mode_state.mouse_report_format). */
#define CLEAT_MOUSE_FORMAT_LEGACY 0u
#define CLEAT_MOUSE_FORMAT_SGR 1u
#define CLEAT_MOUSE_FORMAT_SGR_PIXELS 2u
#define CLEAT_CELL_WIDTH_NARROW 0u
#define CLEAT_CELL_WIDTH_WIDE 1u
#define CLEAT_CELL_WIDTH_SPACER_TAIL 2u
#define CLEAT_CELL_WIDTH_SPACER_HEAD 3u
#define CLEAT_CURSOR_STYLE_BAR 0u
#define CLEAT_CURSOR_STYLE_BLOCK 1u
#define CLEAT_CURSOR_STYLE_UNDERLINE 2u
#define CLEAT_CURSOR_STYLE_BLOCK_HOLLOW 3u
#define CLEAT_VIEWPORT_LIVE_NORMAL 1u
#define CLEAT_VIEWPORT_LIVE_ALTERNATE 2u
#define CLEAT_VIEWPORT_NORMAL_SCROLLBACK 3u
#define CLEAT_VIEWPORT_COMMAND_TOP 1u
#define CLEAT_VIEWPORT_COMMAND_BOTTOM 2u
#define CLEAT_VIEWPORT_COMMAND_DELTA_ROWS 3u
#define CLEAT_VIEWPORT_OUTCOME_MOVED 1u
#define CLEAT_VIEWPORT_OUTCOME_NO_OP 2u
#define CLEAT_VIEWPORT_OUTCOME_UNSUPPORTED 3u
#define CLEAT_PROVIDER_FEATURE_CELL_SNAPSHOTS (1u << 0)
#define CLEAT_PROVIDER_FEATURE_DAMAGE_ROWS (1u << 1)
#define CLEAT_PROVIDER_FEATURE_STRUCTURED_MOUSE_INPUT (1u << 2)
#define CLEAT_PROVIDER_FEATURE_IMAGE_STATE (1u << 3)
#define CLEAT_PROVIDER_FEATURE_REMOTE_TARGETS (1u << 4)
#define CLEAT_PROVIDER_FEATURE_RENDER_UPDATES (1u << 5)
#define CLEAT_RENDER_UPDATE_VERSION 1u
#define CLEAT_RENDER_OP_FULL_VISIBLE_REPLACE 1u
#define CLEAT_RENDER_OP_ROW_REPLACE 2u
#define CLEAT_RENDER_OP_SCROLL_COPY 3u
#define CLEAT_STYLE_COLOR_NONE 0u
#define CLEAT_STYLE_COLOR_PALETTE 1u
#define CLEAT_STYLE_COLOR_RGB 2u
#define CLEAT_IMAGE_FORMAT_RGB 0u
#define CLEAT_IMAGE_FORMAT_RGBA 1u
#define CLEAT_IMAGE_FORMAT_PNG 2u
#define CLEAT_IMAGE_FORMAT_GRAY_ALPHA 3u
#define CLEAT_IMAGE_FORMAT_GRAY 4u
#define CLEAT_IMAGE_COMPRESSION_NONE 0u
#define CLEAT_IMAGE_COMPRESSION_ZLIB_DEFLATE 1u
#define CLEAT_IMAGE_PLACEMENT_VIRTUAL (1u << 0)

typedef struct CleatProvider cleat_provider;
typedef struct CleatSession cleat_session;
typedef void cleat_wake_fn(void *user_data);
typedef bool cleat_image_resource_data_fn(void *user_data, const uint8_t *data, size_t data_len);

typedef enum cleat_dirty_state {
    CLEAT_DIRTY_CLEAN = 0,
    CLEAT_DIRTY_PARTIAL = 1,
    CLEAT_DIRTY_FULL = 2,
} cleat_dirty_state;

/* Borrowed, non-NUL-terminated UTF-8 slice. */
typedef struct cleat_str {
    const uint8_t *ptr;
    size_t len;
} cleat_str;

/* Set abi_version to CLEAT_PROVIDER_ABI_VERSION. */
typedef struct cleat_connection_desc {
    uint32_t abi_version;
    /*
     * Optional directory subscription tag selectors. AND-only exact match
     * against opaque session tags; empty subscribes to every session on the
     * daemon.
     */
    const cleat_str *directory_selectors;
    size_t directory_selector_count;
} cleat_connection_desc;

/*
 * How a daemon provider reaches a daemon it does not manage. Set size to
 * sizeof(cleat_provider_transport); later versions may append fields.
 */
typedef struct cleat_provider_transport {
    size_t size;
    uint32_t kind;
    /* CLEAT_TRANSPORT_UNIX_SOCKET: the daemon socket path (UTF-8). */
    const uint8_t *socket_path;
    size_t socket_path_len;
    /*
     * CLEAT_TRANSPORT_COMMAND: program and arguments whose stdin/stdout carry
     * the packet stream, e.g. {"ssh", "host", "cleat", "proxy", "--daemon", "work"}.
     */
    const cleat_str *argv;
    size_t argc;
} cleat_provider_transport;

/*
 * The most a connection may do, which the daemon holds it to on every attach
 * and role request. Set size to sizeof(cleat_limit).
 */
typedef struct cleat_limit {
    size_t size;
    /* CLEAT_LIMIT_*_SESSIONS. */
    uint32_t sessions;
    /* CLEAT_ROLE_WATCHER, CLEAT_ROLE_TYPIST or CLEAT_ROLE_CONTROLLER. */
    uint32_t role;
    /* The ids of the sessions, or the tags. */
    const cleat_str *names;
    size_t name_count;
} cleat_limit;

/*
 * A daemon provider's transport state (cleat_provider_transport_state). Set
 * size to sizeof(cleat_transport_state) and lend the error and warning
 * buffers; each *_len comes back as its text's length, cut at a character
 * boundary to fit (0 when absent).
 */
typedef struct cleat_transport_state {
    size_t size;
    bool connected;
    /* False once a command transport has failed: it is not respawned. One that
     * ended without an error, as an update of its daemon makes it, is. */
    bool retrying;
    /* Why the transport is down (a command's own last stderr line). */
    uint8_t *error;
    size_t error_capacity;
    size_t error_len;
    /* The daemon's output-admission warning; never part of rendered content. */
    uint8_t *warning;
    size_t warning_capacity;
    size_t warning_len;
} cleat_transport_state;

/* Which session to attach to, and as whom. */
typedef struct cleat_attach_desc {
    /* The daemon's session id (UTF-8, not NUL-terminated). */
    const uint8_t *id;
    size_t id_len;
    /* The default view's window. */
    uint16_t cols;
    uint16_t rows;
    float cell_width_px;
    float cell_height_px;
    /*
     * CLEAT_ROLE_UNKNOWN and CLEAT_ROLE_CONTROLLER request control (the daemon
     * may grant watcher if another controller holds exclusive control);
     * CLEAT_ROLE_TYPIST does too, without a say in the terminal's size;
     * CLEAT_ROLE_WATCHER attaches read-only. The granted role is reported by
     * cleat_session_role.
     * CLEAT_ROLE_NO_VIEW attaches with no default view: nothing renders and
     * nothing votes until cleat_session_open_view, and the session handle's
     * per-view calls fail as after cleat_session_close_default_view. It never
     * falls back to a default view: against a daemon already known to predate
     * views (protocol 16) the attach returns NULL; one not yet connected
     * closes the attachment when it connects, so its views report CLOSED with
     * the reason (cleat_view_close_reason) and later cleat_session_open_view
     * calls return NULL.
     */
    uint32_t role;
    /* UTF-8 name shown to others attached, "provider" when absent. */
    const uint8_t *attachment_name;
    size_t attachment_name_len;
    /* CLEAT_ATTACHMENT_*. */
    uint32_t attachment_kind;
} cleat_attach_desc;

/*
 * One entry of the daemon directory subscription. All cleat_str pointers
 * borrow from the live directory and stay valid until
 * cleat_provider_directory_release.
 */
typedef struct cleat_directory_entry {
    cleat_str session_id;
    cleat_str state;
    const cleat_str *tags;
    size_t tag_count;
    uint32_t controller_count;
    uint32_t watcher_count;
    bool recreatable;
    uint16_t cols;
    uint16_t rows;
} cleat_directory_entry;

typedef struct cleat_directory {
    uint64_t generation;
    const cleat_directory_entry *entries;
    size_t entry_count;
} cleat_directory;

typedef struct cleat_rgb {
    uint8_t r;
    uint8_t g;
    uint8_t b;
} cleat_rgb;

typedef struct cleat_cursor {
    uint16_t col;
    uint16_t row;
    bool visible;
    uint32_t style;
    bool blink;
    bool wide_tail;
} cleat_cursor;

typedef struct cleat_terminal_geometry {
    float cell_width_px;
    float cell_height_px;
    float content_x_px;
    float content_y_px;
    float content_width_px;
    float content_height_px;
} cleat_terminal_geometry;

typedef struct cleat_terminal_scrollbar_state {
    uint32_t viewport_kind;
    uint64_t total_rows;
    uint16_t viewport_rows;
    uint64_t viewport_top_row;
    bool at_bottom;
} cleat_terminal_scrollbar_state;

typedef struct cleat_terminal_mode_state {
    bool mouse_tracking;
    uint32_t mouse_tracking_mode;
    uint32_t mouse_report_format;
    bool mouse_sgr;
    bool mouse_sgr_pixels;
    bool active_alternate_screen;
    bool application_cursor_keys;
    bool alternate_scroll;
} cleat_terminal_mode_state;

typedef struct cleat_style_color {
    size_t size;
    uint32_t tag;
    uint8_t palette_index;
    cleat_rgb rgb;
} cleat_style_color;

typedef struct cleat_render_style {
    size_t size;
    uint32_t flags;
    uint32_t width;
    cleat_rgb fg;
    cleat_rgb bg;
    cleat_style_color fg_color;
    cleat_style_color bg_color;
    uint32_t underline_style;
    cleat_style_color underline_color;
    bool protected_cell;
    bool has_hyperlink;
    uint32_t semantic;
    uint64_t hyperlink_id;
    // Frame-owned bytes; valid until release, the next render pull, or session destruction.
    // Copy with the cell when retaining a frame. IDs/flags are not URI lookup keys.
    cleat_str hyperlink_uri;
    uint32_t content_tag;
    bool has_text;
    bool has_styling;
    uint16_t style_id;
} cleat_render_style;

typedef struct cleat_render_cell {
    size_t size;
    const uint32_t *graphemes;
    size_t grapheme_count;
    cleat_render_style style;
} cleat_render_cell;

typedef struct cleat_render_row {
    size_t size;
    uint16_t row;
    uint16_t col_count;
    const cleat_render_cell *cells;
    size_t cell_count;
    bool wrap;
    bool wrap_continuation;
    bool has_graphemes;
    bool has_styling;
    bool has_hyperlink;
    uint32_t semantic_prompt;
    bool has_kitty_virtual_placeholder;
    bool dirty;
} cleat_render_row;

typedef struct cleat_render_update_op {
    size_t size;
    uint32_t kind;
    uint16_t first_row;
    uint16_t row_count;
    uint16_t col_count;
    const cleat_render_row *rows;
    size_t row_desc_count;
    const cleat_render_cell *cells;
    size_t cell_count;
    uint16_t src_row;
    uint16_t dst_row;
} cleat_render_update_op;

typedef struct cleat_image_resource {
    size_t size;
    uint32_t image_id;
    uint64_t generation;
    uint32_t width_px;
    uint32_t height_px;
    uint32_t format;
    uint32_t compression;
    size_t data_len;
} cleat_image_resource;

enum { CLEAT_IMAGE_BACKING_FILE = 1, CLEAT_IMAGE_BACKING_SHM = 2 };
typedef struct cleat_image_backing {
    size_t size;
    uint32_t kind;
    const uint8_t *name;
    size_t name_len;
    uint32_t width_px, height_px, format, compression;
    size_t data_len;
} cleat_image_backing;

typedef struct cleat_image_placement {
    size_t size;
    uint32_t image_id;
    uint64_t generation;
    uint32_t placement_id;
    int32_t z;
    int32_t viewport_col;
    int32_t viewport_row;
    uint32_t grid_cols;
    uint32_t grid_rows;
    uint32_t pixel_width;
    uint32_t pixel_height;
    uint32_t source_x;
    uint32_t source_y;
    uint32_t source_width;
    uint32_t source_height;
    uint32_t x_offset_px;
    uint32_t y_offset_px;
    uint32_t flags;
} cleat_image_placement;

/* Additive ABI-11 declarations API, versioned independently. */
#define CLEAT_VIRTUAL_PLACEMENT_VERSION 1u
typedef struct cleat_virtual_placement {
    size_t size;
    uint32_t version;
    uint64_t handle;
    uint64_t creation_order;
    uint32_t image_id;
    uint64_t generation;
    uint32_t placement_id;
    bool placement_id_explicit;
    uint32_t columns;
    uint32_t rows;
    int32_t z;
    uint32_t source_x;
    uint32_t source_y;
    uint32_t source_width;
    uint32_t source_height;
    uint32_t x_offset_px;
    uint32_t y_offset_px;
} cleat_virtual_placement;

typedef struct cleat_render_update {
    size_t size;
    uint32_t version;
    uint16_t cols;
    uint16_t rows;
    cleat_terminal_geometry geometry;
    uint32_t viewport_kind;
    uint64_t scrollback_offset_rows;
    cleat_terminal_scrollbar_state scrollbar;
    cleat_terminal_mode_state terminal_modes;
    uint64_t render_generation;
    cleat_cursor cursor;
    cleat_dirty_state dirty;
    const cleat_render_update_op *ops;
    size_t op_count;
    const cleat_image_resource *image_resources;
    size_t image_resource_count;
    const cleat_image_placement *image_placements;
    size_t image_placement_count;
} cleat_render_update;

/*
 * For mouse events, cell_col/cell_row are the authoritative terminal-cell
 * coordinates. x_px/y_px are terminal pixel coordinates relative to the
 * terminal content area.
 */
typedef struct cleat_input_event {
    uint32_t kind;
    uint16_t modifiers;
    uint16_t consumed_modifiers;
    bool focused;
    uint32_t key_action;
    uint32_t key_kind;
    uint32_t key_code;
    const uint8_t *text;
    size_t text_len;
    const uint8_t *generated_text;
    size_t generated_text_len;
    uint32_t platform_keycode;
    /* Optional W3C physical code, e.g. KeyW. No platform scancode conversion. */
    const uint8_t *physical_key;
    size_t physical_key_len;
    uint32_t mouse_kind;
    uint32_t mouse_button;
    uint16_t mouse_buttons;
    uint16_t cell_col;
    uint16_t cell_row;
    float x_px;
    float y_px;
    float wheel_delta_x;
    float wheel_delta_y;
} cleat_input_event;

typedef struct cleat_input_result {
    uint64_t first_sequence;
    size_t count;
} cleat_input_result;

typedef struct cleat_scrollback_extent {
    uint64_t normal_scrollback_rows;
    uint16_t live_rows;
    bool alternate_screen;
} cleat_scrollback_extent;

typedef struct cleat_viewport_command {
    uint32_t kind;
    int64_t delta_rows;
} cleat_viewport_command;

typedef struct cleat_viewport_command_result {
    uint32_t outcome;
} cleat_viewport_command_result;

uint32_t cleat_provider_abi_version(void);

/*
 * Open a connection to a daemon this process does not manage. Nothing is
 * discovered, started or recovered, and the output context declared to the
 * daemon is remote. Sessions can be attached; cleat_host.h's
 * cleat_session_create, cleat_session_end and cleat_session_adopt fail.
 * A unix-socket transport reconnects with backoff. A command transport is
 * started again only when it ended without an error, as an update of its
 * daemon makes it; once it has failed, sessions report
 * CLEAT_SESSION_DISCONNECTED and it is not started again.
 */
cleat_provider *cleat_provider_open_transport(const cleat_connection_desc *desc, const cleat_provider_transport *transport);
/*
 * As cleat_provider_open_transport, for a connection that may do no more than
 * limit says. NULL for a limit that does not make sense. A daemon from before
 * limits is not used: cleat_provider_refusal is CLEAT_REFUSAL_DAEMON_TOO_OLD.
 */
cleat_provider *cleat_provider_open_transport_limited(const cleat_connection_desc *desc,
                                                      const cleat_provider_transport *transport,
                                                      const cleat_limit *limit);
/* Why the daemon refused the connection (CLEAT_REFUSAL_*), until one opens. */
uint32_t cleat_provider_refusal(const cleat_provider *provider);
/*
 * The connection's state as UTF-8 JSON, no NUL:
 * {"kind","connected","error","warning","retrying"}. error says why the
 * transport is down (for a command, its last stderr line once it exits);
 * warning is the daemon's output-admission warning, kept out of rendered
 * content; retrying is false once a command transport has failed. A provider
 * that runs its sessions in this process is of kind in_process and connected.
 * NULL buffer queries the size.
 */
bool cleat_provider_transport_state_json(const cleat_provider *provider, uint8_t *buffer, size_t capacity, size_t *out_len);
/*
 * The connection's state as fields: connected, retrying, and the error and
 * warning texts copied into the caller's buffers. False for a state->size too
 * small for this ABI.
 */
bool cleat_provider_transport_state(const cleat_provider *provider, cleat_transport_state *state);
/*
 * Registers an edge-triggered provider wake callback. The callback is a
 * scheduling nudge, not a rendering callback: it may be invoked synchronously
 * from the Cleat call that dirtied a session, or from a provider-owned thread. Keep it non-blocking and bounce to the
 * session-owner/UI thread before calling session APIs.
 */
void cleat_provider_set_wake_callback(cleat_provider *provider, cleat_wake_fn *wake, void *user_data);
void cleat_provider_close(cleat_provider *provider);

/*
 * Directory subscription (Workspace Inventory feed). The generation
 * counter starts at 0 before the first snapshot and bumps on every snapshot or
 * delta (including retags); poll it and re-read the directory on change. Only
 * one directory may be live per provider; release before requesting again.
 * Entries are sorted by session id.
 */
uint64_t cleat_provider_directory_generation(const cleat_provider *provider);
bool cleat_provider_directory_snapshot(cleat_provider *provider, cleat_directory *out);
void cleat_provider_directory_release(cleat_provider *provider, cleat_directory *directory);

/*
 * Attach to a session of the provider's host. If the session does not exist
 * the host closes the channel and the session reports CLEAT_SESSION_CLOSED.
 */
cleat_session *cleat_session_attach(cleat_provider *provider, const cleat_attach_desc *desc);
void cleat_session_destroy(cleat_session *session);
/*
 * Session id for attach-by-id and directory correlation (borrows from the
 * session; valid until destroy).
 */
bool cleat_session_id(const cleat_session *session, cleat_str *out);
/*
 * Stream state (CLEAT_SESSION_*): CONNECTING until the first render packet,
 * DISCONNECTED while the connection to a daemon is down (it reconnects with
 * backoff and recovers on its own), and CLOSED once the host reported the
 * session gone, or that its VT has no screen to show.
 * Whether the program still runs is cleat_session_program_state.
 */
uint32_t cleat_session_connection_state(const cleat_session *session);
/*
 * Whether the session's program still runs (CLEAT_PROGRAM_*). EXITED writes
 * the exit status to exit_code when it is non-null; EXITED_STATUS_UNKNOWN
 * means the host saw the exit but not its status. A daemon closes the session
 * just after; one that this process runs stays STREAMING, with its history,
 * until its handle is destroyed. UNKNOWN while disconnected, and when closed
 * for another reason or by a daemon that predates the notice. Once the program exited,
 * resizes no longer change the session's screen: its last frame stays, and a
 * smaller client clips it. Additive export; no ABI version change.
 */
uint32_t cleat_session_program_state(const cleat_session *session, int32_t *exit_code);
/*
 * Whether the session's program is a shell waiting at its prompt with nothing
 * running under it, background jobs included. False too where the host can't
 * tell (Windows, a shell that leaves line editing to the terminal), when the
 * daemon predates this, while disconnected, and once the program exited. It
 * is read a quarter of a second after output, so a background job that ends
 * without any counts until the next. A change comes with the wake callback.
 * Additive export; no ABI version change.
 */
bool cleat_session_at_prompt(const cleat_session *session);
/*
 * Copy the process name of what runs in the session's foreground, or of what
 * its waiting shell has in the background, as UTF-8 (no trailing NUL). Empty at
 * the prompt and wherever cleat_session_at_prompt can't tell either. A null
 * buffer queries the byte count; false when `capacity` is too small. Additive
 * export; no ABI version change.
 */
bool cleat_session_running(const cleat_session *session, uint8_t *buffer, size_t capacity, size_t *out_len);
/*
 * Granted attachment role (CLEAT_ROLE_*). UNKNOWN until the host's grant
 * arrives; the role can change later (another client may take control — the
 * wake callback fires on the change). Watcher input is refused, except after a
 * request to drive that the daemon has not refused: it reads that first.
 */
uint32_t cleat_session_role(const cleat_session *session);
/*
 * Request exclusive control, demoting other driving attachments to watchers. The
 * grant lands asynchronously; poll cleat_session_role after wake.
 */
bool cleat_session_take_control(cleat_session *session);
/* Shared driving or watching; take=true requests exclusive control. */
bool cleat_session_set_role(cleat_session *session, uint32_t role, bool take);
/* Whether the view has a say in the terminal's size: CLEAT_SIZE_VOTE_*. The
 * wake callback fires on a change. */
uint32_t cleat_session_size_vote(const cleat_session *session);
/* Whether the connection's limit is why the view may do no more, and not
 * another client. */
bool cleat_session_limited(const cleat_session *session);
/* The newest protocol of the process that has the session, 0 while that is not
 * known. From CLEAT_PROTOCOL_SIZE_RIGHT a view gives up its say in the size
 * (CLEAT_ROLE_TYPIST) and keeps control throughout; before it the view is
 * closed and opened again, which a session records as a detach and an attach.
 * Additive export; no ABI version change. */
#define CLEAT_PROTOCOL_SIZE_RIGHT 17u
uint32_t cleat_session_protocol(const cleat_session *session);
/* Why the daemon closed the attachment: CLEAT_REFUSAL_*. */
uint32_t cleat_session_refusal(const cleat_session *session);
/* Needs a view with a say in the size. Set fixed shared geometry; zero/zero restores controller-intersection sizing. */
bool cleat_session_set_fixed_size(cleat_session *session, uint16_t cols, uint16_t rows);
/* UTF-8 JSON, no NUL. NULL buffer queries size; caller owns the buffer. */
bool cleat_session_attachment_state_json(const cleat_session *session, uint8_t *buffer, size_t capacity, size_t *out_len);

/* Updates row/column terminal size. Pixel geometry is updated separately. */
bool cleat_session_resize(cleat_session *session, uint16_t cols, uint16_t rows);
/*
 * Updates terminal-visible pixel geometry without changing row/column size.
 * content_* describes the terminal content rect; input pixel coordinates are
 * relative to that content area.
 */
bool cleat_session_update_geometry(cleat_session *session, const cleat_terminal_geometry *geometry);
bool cleat_session_send_input(cleat_session *session, const cleat_input_event *event);
bool cleat_session_send_input_ex(cleat_session *session, const cleat_input_event *event, cleat_input_result *out);
bool cleat_session_send_input_batch(cleat_session *session, const cleat_input_event *events, size_t event_count, cleat_input_result *out);
bool cleat_session_write_bytes(cleat_session *session, const uint8_t *bytes, size_t size);

/*
 * Returns known dirty state: whether a render update waits. Taking the update
 * clears it. Call this from the session-owner thread.
 */
cleat_dirty_state cleat_session_poll(cleat_session *session);
/* As cleat_session_poll. */
cleat_dirty_state cleat_session_dirty(const cleat_session *session);
/*
 * Reports VT-owned live scrollback state. This is not derived from session
 * recordings. Providers may report zero normal scrollback rows until the VT
 * backend exposes scrollback rows.
 */
bool cleat_session_scrollback_extent(cleat_session *session, cleat_scrollback_extent *out);
bool cleat_session_scrollbar_state(cleat_session *session, cleat_terminal_scrollbar_state *out);
bool cleat_session_scroll_viewport(cleat_session *session,
                                   const cleat_viewport_command *command,
                                   cleat_viewport_command_result *out);

/*
 * Returns a versioned, operation-shaped render update. The initial/full-dirty
 * path uses CLEAT_RENDER_OP_FULL_VISIBLE_REPLACE. Partial dirty rows use
 * CLEAT_RENDER_OP_ROW_REPLACE when the VT backend exposes exact row damage.
 * Rows that moved, as by scrolling, come as CLEAT_RENDER_OP_SCROLL_COPY from a
 * daemon that says so. Operations apply in order.
 */
bool cleat_session_render_update(cleat_session *session, cleat_render_update *out);
/* Complete declaration set for an outstanding render update. Borrowed
 * until its corresponding release or session destruction. Empty sets return
 * NULL and count=0. Read arrays with sizeof(cleat_virtual_placement) stride.
 * handle is session-local, stable until deletion; creation_order is monotonic.
 * Omitted p is placement_id=0, placement_id_explicit=false. Explicit p=0 has
 * placement_id_explicit=true and still uses Kitty's ambiguous target rules.
 * Re-emit declarations in creation_order before placeholders. Exact fragment
 * matching requires nonzero explicit p; fragment p=0 is ambiguous. Image
 * generation must also match. Original fragments and ABI-11 structs are intact.
 * Only sessions connected with declaration capability receive daemon metadata.
 */
const cleat_virtual_placement *cleat_session_render_update_virtual_placements(cleat_session *session, size_t *count);
/* Acquire backing for a committed daemon generation. FILE borrows the existing
 * private path and retains it until release/session destruction and at least
 * while the generation remains in the committed view. FILE fails for byte
 * backing. SHM (Unix only) copies once into a fresh caller-owned POSIX shm name;
 * the receiver or caller must unlink it. Release never unlinks returned SHM.
 * data_len bounds the payload prefix; shm allocation may be page-rounded.
 * Names are not NUL-terminated and remain valid until release/session destruction.
 * size reports sizeof(cleat_image_backing), as with other output structs.
 * Callers need not pre-set size; it is output metadata, not buffer negotiation.
 * Use a matching header and library ABI. SHM copies synchronously on the caller
 * thread, once per request, for the entire payload (up to the 320 MiB view budget).
 * Release each success exactly once, on the originating session, before close.
 * Do not release multiple copies of a result. Failure leaves out unchanged.
 */
bool cleat_session_image_resource_backing(cleat_session *session,
    uint32_t image_id, uint64_t generation, uint32_t kind, cleat_image_backing *out);
void cleat_session_release_image_resource_backing(cleat_session *session, cleat_image_backing *backing);
/* Borrowed error text, valid until next backing request or session destruction. */
bool cleat_session_image_resource_backing_error(const cleat_session *session, cleat_str *out);

/*
 * Borrows image bytes for an image resource reported by
 * cleat_session_render_update. The callback is invoked synchronously and the
 * data pointer is valid only for the duration of that callback. Unavailable
 * resources return false. The callback must not call back into
 * this session.
 */
bool cleat_session_with_image_resource_data(cleat_session *session,
                                            uint32_t image_id,
                                            uint64_t generation,
                                            cleat_image_resource_data_fn *callback,
                                            void *user_data);
void cleat_session_release_render_update(cleat_session *session, cleat_render_update *update);

/*
 * Views (packet protocol 16). A session handle is one
 * attachment to its session and keeps a default view, on which every
 * per-view cleat_session_* call above acts, unless it attached with
 * CLEAT_ROLE_NO_VIEW. Each cleat_view is another place
 * showing the session, with its own role, window size, focus, history
 * position and render updates. Live views share the attachment's one update
 * stream. Grid size is the intersection over controller views across all
 * attachments; take control on a view demotes every other controller view.
 * Clipboard effects reach the session handle once while any of its views
 * drives. Ending the session, fixed size, clipboard, transfer and adoption
 * stay on the session handle; adoption and transfer take the views along.
 * Destroy views before their session; after the session is destroyed a
 * view reports CLOSED and its calls fail. Additive exports; no existing struct
 * layout or ABI version changes.
 */
typedef struct cleat_view cleat_view;

typedef struct {
    uint16_t cols;
    uint16_t rows;
    float cell_width_px;
    float cell_height_px;
    /* CLEAT_ROLE_UNKNOWN/CONTROLLER request shared driving; WATCHER watches;
     * TYPIST drives without a say in the size. */
    uint32_t role;
} cleat_view_desc;

/* NULL for an invalid desc or a closed attachment. Against a daemon before views the view reports CLOSED with a
 * reason (cleat_view_close_reason); the session's default view is unaffected. */
cleat_view *cleat_session_open_view(cleat_session *session, const cleat_view_desc *desc);
/* Close the session handle's default view; its per-view calls then fail and
 * its connection state is CLOSED. False against a daemon before views. */
bool cleat_session_close_default_view(cleat_session *session);
/* Close the view; the attachment and its other views stay open. */
void cleat_view_destroy(cleat_view *view);
uint32_t cleat_view_connection_state(const cleat_view *view);
/* Empty while open. Borrowed until the next call or destruction. */
bool cleat_view_close_reason(cleat_view *view, cleat_str *out);
uint32_t cleat_view_role(const cleat_view *view);
uint32_t cleat_view_size_vote(const cleat_view *view);
bool cleat_view_limited(const cleat_view *view);
/* Whether the view has exclusive control. A role request without take gives it
 * up. Additive export; no ABI version change. */
bool cleat_view_exclusive(const cleat_view *view);
/* Whether the view drives, or has asked to and has not been refused: its input
 * is sent. Additive export; no ABI version change. */
bool cleat_view_drives(const cleat_view *view);
bool cleat_view_set_role(cleat_view *view, uint32_t role, bool take);
bool cleat_view_take_control(cleat_view *view);
/* The view's window: a controller view votes with it on the grid size. */
bool cleat_view_resize(cleat_view *view, uint16_t cols, uint16_t rows);
bool cleat_view_update_geometry(cleat_view *view, const cleat_terminal_geometry *geometry);
/* Text, key presses, pastes and bytes from a controller view return that view,
 * and only that view, to live. */
bool cleat_view_send_input(cleat_view *view, const cleat_input_event *event);
bool cleat_view_send_input_ex(cleat_view *view, const cleat_input_event *event, cleat_input_result *out);
bool cleat_view_send_input_batch(cleat_view *view, const cleat_input_event *events, size_t event_count, cleat_input_result *out);
bool cleat_view_write_bytes(cleat_view *view, const uint8_t *bytes, size_t size);
cleat_dirty_state cleat_view_poll(cleat_view *view);
cleat_dirty_state cleat_view_dirty(const cleat_view *view);
bool cleat_view_scrollback_extent(cleat_view *view, cleat_scrollback_extent *out);
bool cleat_view_scrollbar_state(cleat_view *view, cleat_terminal_scrollbar_state *out);
/* A view in history gets its own render updates; the others stay live. */
bool cleat_view_scroll_viewport(cleat_view *view, const cleat_viewport_command *command, cleat_viewport_command_result *out);
/* As cleat_session_render_update. A new or returning live view first receives
 * the whole grid; render generations never go backwards for a view. One
 * outstanding update per view. */
bool cleat_view_render_update(cleat_view *view, cleat_render_update *out);
void cleat_view_release_render_update(cleat_view *view, cleat_render_update *update);
const cleat_virtual_placement *cleat_view_render_update_virtual_placements(cleat_view *view, size_t *count);
bool cleat_view_with_image_resource_data(cleat_view *view,
                                         uint32_t image_id,
                                         uint64_t generation,
                                         cleat_image_resource_data_fn *callback,
                                         void *user_data);
bool cleat_view_image_resource_backing(cleat_view *view,
    uint32_t image_id, uint64_t generation, uint32_t kind, cleat_image_backing *out);
void cleat_view_release_image_resource_backing(cleat_view *view, cleat_image_backing *backing);
bool cleat_view_image_resource_backing_error(const cleat_view *view, cleat_str *out);
/* Role state, view status and current-frame links, as attachment_state_json. */
bool cleat_view_state_json(const cleat_view *view, uint8_t *buffer, size_t capacity, size_t *out_len);

/* Live writes only; clipboard reads remain unsupported. Acquire removes one
 * event and is independent of render credit. Returned text is owned by the
 * acquisition, valid until release even after session destruction. Release
 * exactly once; NULL release is harmless. destination: standard=0, selection=1,
 * primary=2. kind: text=1, clear=2. Clears have NULL text and zero length. */
typedef struct {
    uint8_t session_epoch[16];
    uint64_t connection_epoch;
    uint64_t sequence;
    uint32_t destination;
    uint32_t kind;
    const uint8_t *text;
    size_t text_len;
    void *owner; /* opaque; do not access */
} cleat_clipboard_event;
bool cleat_session_clipboard_supported(const cleat_session *session);
const cleat_clipboard_event *cleat_session_acquire_clipboard_event(cleat_session *session);
void cleat_clipboard_event_release(const cleat_clipboard_event *event);
uint64_t cleat_session_clipboard_dropped(const cleat_session *session);

#ifdef __cplusplus
}
#endif

#endif
