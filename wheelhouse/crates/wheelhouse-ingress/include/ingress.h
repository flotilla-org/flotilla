#ifndef UISHELL_INGRESS_H
#define UISHELL_INGRESS_H
#include <stddef.h>
#include <stdint.h>

// start borrows a UTF-8 path and writes a NUL-terminated error on failure.
// NULL/empty paths fail. Other pointers must be valid for their lengths;
// the error buffer may be NULL only when its capacity is zero.
// wake runs on the transport thread; it must only signal the UI event loop.
// poll and stop run exclusively on the UI thread. Requests wait for the first
// poll, so don't poll before there is something to apply them to. poll borrows
// patch bytes for each callback; return 1=applied, 0=invalid, 2=temporarily unavailable.
// stop joins the worker and invalidates the handle. NULL is accepted.
typedef struct WheelhouseIngress WheelhouseIngress;
extern WheelhouseIngress *wheelhouse_ingress_start(const uint8_t *, size_t, void (*)(void), uint8_t *, size_t);
// Optional recorder; NULL recording path disables it. Limits include the active file.
extern WheelhouseIngress *wheelhouse_ingress_start_recorded(const uint8_t *, size_t, void (*)(void),
  const uint8_t *, size_t, uint64_t, size_t, uint8_t *, size_t);
// apply takes one metadata patch: 1 applied, 0 rejected, 2 not taken yet. A
// request's patches (POST /v1/metadata/patch with an array) are applied in one
// poll, so no frame shows part of them. retract drops every fact the
// endpoint's provider published, before a snapshot (POST
// /v1/metadata/snapshot) replaces them in the same poll. It returns 1; 2 when
// some window kept its facts (the patches still apply, and the request is
// unavailable); or 0 for an endpoint without a provider of its own; then, as
// with a NULL retract, the snapshot is refused (404).
extern void wheelhouse_ingress_poll(WheelhouseIngress *, uint32_t (*)(void *, const uint8_t *, size_t),
  uint32_t (*)(void *), void *);
typedef struct { const uint8_t *data; size_t len; } WheelhouseIngressText;
// A View by its View Address; Rust formats its Automation ID. owner is a
// WHEELHOUSE_AUTOMATION_OWNER_*, id the owner's Workspace or Window ID, key
// the View's key, previous nonzero for a kept previous instance.
#define WHEELHOUSE_AUTOMATION_OWNER_NONE 0u
#define WHEELHOUSE_AUTOMATION_OWNER_WORKSPACE 1u
#define WHEELHOUSE_AUTOMATION_OWNER_WINDOW 2u
typedef struct {
  uint32_t owner;
  uint8_t id[16];
  WheelhouseIngressText key;
  uint32_t previous;
} WheelhouseIngressView;
// view names the row by Automation ID; view_id is a session-local CFG_ID,
// deprecated for it.
typedef struct {
  uint64_t workspace_id, view_id;
  WheelhouseIngressText entity_kind, entity_id, cwd, live_cwd;
  WheelhouseIngressView view;
} WheelhouseIngressWorkdir;
typedef void (*WheelhouseIngressWorkdirEmit)(void *, const WheelhouseIngressWorkdir *);
// observe runs on the UI thread and synchronously emits borrowed records.
// Return 1 for a complete snapshot, 0 when temporarily unavailable. Empty text
// is encoded as null; records with neither directory are omitted. poll without
// an observer answers reads with 503, as do invalid UTF-8 records. Adjacent
// reads in a drain share one snapshot; intervening patches invalidate it.
// No host pointers cross to the worker.
extern void wheelhouse_ingress_poll_observed(WheelhouseIngress *,
  uint32_t (*)(void *, const uint8_t *, size_t), uint32_t (*)(void *),
  uint32_t (*)(void *, WheelhouseIngressWorkdirEmit, void *), void *);
// The Automation Endpoint's reads (GET /v1/observed/semantic, /placement,
// /self and /events; docs/protocol/automation-endpoint.md). At each frame's end,
// wheelhouse_ingress_automation takes the host's automation setting (mode:
// off, or any other value, serves none of them, 404), and while a client
// wants a tree calls stamp, then observe on the UI thread. When semantic is
// 1, which it is only when the stamp moved since the last build or a read
// waits, observe gives out, synchronously, each core's workspaces (a JSON
// array from wheelhouse_semantic_workspaces), the workspaces windows show,
// and what it knows of terminals, their screens only when screens is 1;
// and while a client wants the Placement Tree, each window's walk. It
// returns 1, or 0 when it can't now. A NULL stamp builds every frame.
#define WHEELHOUSE_AUTOMATION_OFF 0u
#define WHEELHOUSE_AUTOMATION_OBSERVE 1u
#define WHEELHOUSE_AUTOMATION_FULL 2u
typedef struct WheelhouseIngressAutomationBuild WheelhouseIngressAutomationBuild;
// A terminal View: its Cleat session (empty: none), its size (0 before it
// is drawn), and when its screen may be read, screen_rows visible rows,
// trailing blanks trimmed, and the cursor; screen is NULL otherwise. One
// whose View no address names (owner none) is left out.
typedef struct {
  WheelhouseIngressView view;
  WheelhouseIngressText session;
  uint32_t cols, rows;
  const WheelhouseIngressText *screen;
  size_t screen_rows;
  uint32_t cursor_row, cursor_col, cursor_visible;
} WheelhouseIngressTerminal;
extern void wheelhouse_ingress_automation_workspaces(WheelhouseIngressAutomationBuild *, WheelhouseIngressText json);
extern void wheelhouse_ingress_automation_selected(WheelhouseIngressAutomationBuild *, const uint8_t (*workspace_id)[16]);
extern void wheelhouse_ingress_automation_terminal(WheelhouseIngressAutomationBuild *, const WheelhouseIngressTerminal *);
// A Slot's View's wait (WH_SlotWait): its state, and the placeholder's title
// and detail while one shows (empty otherwise). Every View of a Slot gives
// one, WHEELHOUSE_SLOT_WAIT_NONE when it isn't waiting.
#define WHEELHOUSE_SLOT_WAIT_NONE 0u
#define WHEELHOUSE_SLOT_WAIT_UNAVAILABLE 1u
#define WHEELHOUSE_SLOT_WAIT_HELD 2u
#define WHEELHOUSE_SLOT_WAIT_FAILED 3u
typedef struct {
  WheelhouseIngressView view;
  uint32_t state;
  WheelhouseIngressText title, detail;
} WheelhouseIngressWait;
extern void wheelhouse_ingress_automation_wait(WheelhouseIngressAutomationBuild *, const WheelhouseIngressWait *);
// A View keys go to in its window: the Selected View of the focused panel of
// the workspace the window shows.
extern void wheelhouse_ingress_automation_focused(WheelhouseIngressAutomationBuild *, const WheelhouseIngressView *);
// The Placement Tree (GET /v1/observed/placement, #564): while a client
// wants it (placement_wanted), observe also gives each window's walk of its
// annotated boxes after layout, parents first: each node's kind
// (WHEELHOUSE_PLACEMENT_WINDOW...), the parts Rust makes its Automation ID
// from, its name, its nearest annotated ancestor's index
// (WHEELHOUSE_PLACEMENT_ROOT for none), its rect in logical pixels in window
// coordinates, its WHEELHOUSE_PLACEMENT_* state, and its props (NULL: none,
// its ID durable). settled is 0 while the window's camera is in a flight.
// Empty text and a zero has_ field leave a value out; role is the Core's
// WHEELHOUSE_ROLE_*. An overlay's items are its visible rows' keys
// (command/<name>, file/<path> or expr/<expression>), which Rust puts under
// the overlay's ID. A record Rust can't read is left out, not the rest.
// Rust copies what it keeps: the records need last only for the call.
extern uint32_t wheelhouse_ingress_automation_placement_wanted(const WheelhouseIngress *);
// Whether a read (of the trees, or an image) waits for a frame; the UI
// builds one while it does, so an idle window serves it.
extern uint32_t wheelhouse_ingress_automation_read_pending(const WheelhouseIngress *);
// The input stamp (#922): what the Semantic Tree is built from, as counters.
// config moves with any change to the config tree, arrangements with any
// live arrangement set, terminals with any terminal's session or size; each
// window gives its config ID, its Core's wheelhouse_core_identity and
// wheelhouse_semantic_stamp when has_core, and the workspace it shows. wheelhouse_ingress_automation_stamp
// hashes them without allocating, for the host's stamp to return; windows
// need last only for the call.
typedef struct {
  uint64_t window;
  uint32_t has_core;
  uint64_t core_identity;
  uint64_t core;
  uint64_t shown;
} WheelhouseIngressAutomationWindowInputs;
typedef struct {
  uint64_t config, arrangements, terminals;
  const WheelhouseIngressAutomationWindowInputs *windows;
  size_t window_count;
} WheelhouseIngressAutomationInputs;
extern uint64_t wheelhouse_ingress_automation_stamp(const WheelhouseIngressAutomationInputs *);
#define WHEELHOUSE_PLACEMENT_WINDOW 1u
#define WHEELHOUSE_PLACEMENT_WORKSPACE 2u
#define WHEELHOUSE_PLACEMENT_PANEL 3u
#define WHEELHOUSE_PLACEMENT_TAB_STRIP 4u
#define WHEELHOUSE_PLACEMENT_VIEW 5u
#define WHEELHOUSE_PLACEMENT_SECTION 6u
#define WHEELHOUSE_PLACEMENT_ROW 7u
#define WHEELHOUSE_PLACEMENT_CARD 8u
#define WHEELHOUSE_PLACEMENT_OVERLAY 9u
#define WHEELHOUSE_PLACEMENT_TILE 10u
#define WHEELHOUSE_PLACEMENT_TAB 11u
#define WHEELHOUSE_PLACEMENT_MARK 12u
#define WHEELHOUSE_PLACEMENT_STRIP_ENTRY 13u
#define WHEELHOUSE_PLACEMENT_BUTTON 14u
#define WHEELHOUSE_PLACEMENT_ROOT SIZE_MAX
#define WHEELHOUSE_PLACEMENT_VISIBLE 1u
#define WHEELHOUSE_PLACEMENT_ACTIVE 2u
#define WHEELHOUSE_PLACEMENT_FOCUSED 4u
#define WHEELHOUSE_PLACEMENT_SELECTED 8u
// An image blanks it (GET /v1/observed/image, #882): its props say what is
// drawn in its place.
#define WHEELHOUSE_PLACEMENT_SENSITIVE 16u
// An Automation ID's parts, by the node's kind: a window's or workspace's ID
// in view.id; a panel's (or its tab strip's) owner in view, its key, or
// number when that is empty; a View as view; a section's region key in
// view.key, and a row's node key in row, beside their window's ID in
// view.id; a card's or a tool strip entry's key, or an overlay's name, in view.key beside its window's
// ID in view.id; a tile's window in view.id and its workspace in other; a
// tab's View as a View's; a button's View as a View's, and its key in row.
typedef struct {
  WheelhouseIngressView view;
  uint64_t number;
  WheelhouseIngressText row;
  uint8_t other[16];
} WheelhouseIngressAutomationId;
typedef struct {
  uint32_t durable;
  uint32_t has_role, role;
  uint32_t has_depth, depth;
  WheelhouseIngressText entity_provider, entity_kind, entity_id;
  uint32_t has_workspace;
  uint8_t workspace[16];
  uint32_t has_query;
  WheelhouseIngressText query;
  const WheelhouseIngressText *items;
  size_t item_count;
  uint32_t has_screen;
  float screen_x, screen_y, scale;
  // A sensitive node's placeholder: its one-line label, and its colour as
  // 0xRRGGBBAA, the theme's panel background.
  WheelhouseIngressText placeholder;
  uint32_t placeholder_color;
  // What only AccessKit reads (wheelhouse-accesskit): a sidebar row's
  // disclosure, when has_expanded, open or not; an overlay's items' display
  // names beside items (NULL: none), and the highlighted one's index plus
  // one (0: none).
  uint32_t has_expanded, expanded;
  const WheelhouseIngressText *item_names;
  size_t item_highlighted;
} WheelhouseIngressPlacementProps;
typedef struct {
  uint32_t kind;
  WheelhouseIngressAutomationId id;
  WheelhouseIngressText name;
  size_t parent;
  float x0, y0, x1, y1;
  uint32_t state;
  const WheelhouseIngressPlacementProps *props;
} WheelhouseIngressPlacementNode;
extern void wheelhouse_ingress_automation_placement(WheelhouseIngressAutomationBuild *, const WheelhouseIngressPlacementNode *,
  size_t count, uint32_t settled);
// The Automation Endpoint's commands (GET /v1/commands, POST
// /v1/commands/invoke; ADR 0014). commands gives out every command table
// entry, once, through wheelhouse_ingress_automation_command; Rust decides
// which are listed. flags are the entry's UIShell_CmdFlags, context its
// context filter (workspace, panel, view or empty), and arg what its query
// slot takes (WHEELHOUSE_COMMAND_ARG_*), required or not.
typedef struct WheelhouseIngressCommandTable WheelhouseIngressCommandTable;
#define WHEELHOUSE_COMMAND_ARG_NONE 0u
#define WHEELHOUSE_COMMAND_ARG_FILE_PATH 1u
#define WHEELHOUSE_COMMAND_ARG_STRING 2u
#define WHEELHOUSE_COMMAND_ARG_CURSOR 3u
#define WHEELHOUSE_COMMAND_ARG_CFG 4u
#define WHEELHOUSE_COMMAND_ARG_ADDRESS 5u
#define WHEELHOUSE_COMMAND_ARG_COMMAND 6u
typedef struct {
  WheelhouseIngressText name, display_name, description, tags, context;
  uint32_t flags, arg, required;
} WheelhouseIngressCommand;
extern void wheelhouse_ingress_automation_command(WheelhouseIngressCommandTable *, const WheelhouseIngressCommand *);
// What an invocation's target's Automation ID names: an owner (a workspace,
// or a window) by view.owner and view.id; a panel of the owner's, its ID in
// view.key; or a View of the owner's, its key in view.key.
#define WHEELHOUSE_TARGET_NONE 0u
#define WHEELHOUSE_TARGET_OWNER 1u
#define WHEELHOUSE_TARGET_PANEL 2u
#define WHEELHOUSE_TARGET_VIEW 3u
typedef struct {
  uint32_t kind;
  WheelhouseIngressView view;
} WheelhouseIngressTarget;
// A command to run, by name, under ticket, with its argument: arg is the
// one given (WHEELHOUSE_COMMAND_ARG_*, or none); a file path, string, cfg's
// name or command's name is text, a cursor line and column, an offset
// address. Its texts last only the call.
typedef struct {
  uint64_t ticket;
  WheelhouseIngressText command;
  WheelhouseIngressTarget target;
  uint32_t arg;
  WheelhouseIngressText text;
  uint64_t line, column, address;
} WheelhouseIngressInvocation;
// An intent (POST /v1/intents/apply), by its stable name (the Core's), for
// owner, a WHEELHOUSE_AUTOMATION_OWNER_* and its ID. family ARRANGEMENT is
// for the owner's arrangement (a window's is its sidebar's dock): panels by
// their ID as the Semantic Tree gives them, a number or a provider's word
// (panel, which is also move-tab's and drop-tab's to, and after_panel);
// Views as tab and after, when has_tab and has_after; dir a
// WHEELHOUSE_INGRESS_DIR_*. family SIDEBAR is for the sidebar of the owner
// window, or of the window that shows the owner workspace: a row's node key
// as key, an entity by its parts, a variable's name and its value when
// has_value. family LIFECYCLE opens, closes, re-homes, names, gives a mood
// to and removes the owner window's workspaces, as SIDEBAR names that
// window: a workspace by its Workspace ID, keep, a new one's
// workspace_name, and a home's group and project, each empty for none
// (set-workspace-home onto group when has_group); rename-workspace's name
// and set-workspace-mood's mood (a theme's code name) as value when
// has_value, none clearing it; remove-ended's entity by its parts. Its texts
// last only the call.
#define WHEELHOUSE_INGRESS_INTENT_ARRANGEMENT 1u
#define WHEELHOUSE_INGRESS_INTENT_SIDEBAR 2u
#define WHEELHOUSE_INGRESS_INTENT_LIFECYCLE 3u
#define WHEELHOUSE_INGRESS_DIR_NONE 0u
#define WHEELHOUSE_INGRESS_DIR_LEFT 1u
#define WHEELHOUSE_INGRESS_DIR_UP 2u
#define WHEELHOUSE_INGRESS_DIR_RIGHT 3u
#define WHEELHOUSE_INGRESS_DIR_DOWN 4u
typedef struct {
  uint64_t ticket;
  uint32_t family;
  WheelhouseIngressText name;
  uint32_t owner;
  uint8_t owner_id[16];
  WheelhouseIngressText panel, after_panel;
  uint32_t has_tab;
  WheelhouseIngressView tab;
  uint32_t has_after;
  WheelhouseIngressView after;
  uint32_t dir;
  float delta, floor;
  WheelhouseIngressText key, entity_provider, entity_kind, entity_id, variable;
  uint32_t has_value;
  WheelhouseIngressText value;
  uint8_t workspace[16];
  WheelhouseIngressText workspace_name;
  uint32_t keep, has_group;
  WheelhouseIngressText group, project;
} WheelhouseIngressIntent;
// What applying an intent gave: its request, and the Workspace ID a
// new-workspace made, when has_workspace.
typedef struct {
  uint64_t request;
  uint32_t has_workspace;
  uint8_t workspace[16];
} WheelhouseIngressIntentApplied;
// invoke queues an invocation to run in the next frame and returns 0, or
// refuses it with an HTTP status and why in reason, which need last only the
// call. At the end of the frame it ran in, settle says 0 when it ran, or the
// status and reason of what refused it. NULL invoke and settle run nothing.
// apply applies an intent at once: 0 with what it gave, or an HTTP status
// (422 for a refusal) and why in reason, which need last only the call; NULL
// applies none.
//
// Images (GET /v1/observed/image, #882; capture.rs). At a frame's start,
// capture_wanted names the window or workspace an image wants walked. The
// frame gives capture_locate that one's annotated boxes, its own first (a
// workspace's in its own coordinates), and renders the crop it answers at
// the size it says, through the capture walk, with placeholders for
// sensitive boxes; capture then reads that back. capture writes the pixels
// and what the walk blanked to out, whose bytes need last only the call,
// and returns WHEELHOUSE_CAPTURED, or _NOT_NOW when this frame rendered
// nothing. NULL captures nothing.
#define WHEELHOUSE_READBACK_RGBA8 1u
#define WHEELHOUSE_READBACK_BGRA8 2u
// A rect in the walk's logical pixels.
typedef struct {
  float x0, y0, x1, y1;
} WheelhouseIngressCaptureRect;
typedef struct {
  uint32_t width, height, format;
  const uint8_t *data;
  size_t len;
  // The annotated boxes drawn as placeholders, inside previews too: their
  // records, each with parent WHEELHOUSE_PLACEMENT_ROOT.
  const WheelhouseIngressPlacementNode *blanked;
  size_t blanked_count;
  // Boxes blanked that no annotated box places (a preview that couldn't be
  // walked, a View dragged).
  const WheelhouseIngressCaptureRect *covers;
  size_t cover_count;
  // More were blanked than fit: the node asked for is listed as holding them.
  uint32_t overflowed;
} WheelhouseIngressReadback;
#define WHEELHOUSE_CAPTURE_WINDOW 1u
#define WHEELHOUSE_CAPTURE_WORKSPACE 2u
#define WHEELHOUSE_CAPTURE_NOT_NOW 0u
#define WHEELHOUSE_CAPTURED 1u
// The crop, in logical pixels in the walk's coordinates, and the image's
// size in pixels.
typedef struct {
  float x0, y0, x1, y1;
  uint32_t width, height;
} WheelhouseIngressCaptureCrop;
// WHEELHOUSE_CAPTURE_WINDOW or _WORKSPACE with its ID in id, or 0.
extern uint32_t wheelhouse_ingress_capture_wanted(const WheelhouseIngress *, uint8_t (*id)[16]);
// 1 with what to render in crop, or 0: nothing to render (the node isn't
// among the boxes or its window shows none of it, and the request will be
// answered). finest is the walk's device pixels per logical pixel.
extern uint32_t wheelhouse_ingress_capture_locate(const WheelhouseIngress *, const WheelhouseIngressPlacementNode *nodes,
  size_t count, float finest, WheelhouseIngressCaptureCrop *crop);
typedef struct {
  uint32_t mode;
  uint32_t (*observe)(void *context, WheelhouseIngressAutomationBuild *out, uint32_t screens, uint32_t semantic);
  void *context;
  uint64_t (*stamp)(void *context);
  void (*commands)(void *context, WheelhouseIngressCommandTable *out);
  uint32_t (*invoke)(void *context, const WheelhouseIngressInvocation *invocation, WheelhouseIngressText *reason);
  uint32_t (*settle)(void *context, uint64_t ticket, WheelhouseIngressText *reason);
  uint32_t (*apply)(void *context, const WheelhouseIngressIntent *intent, WheelhouseIngressIntentApplied *applied,
    WheelhouseIngressText *reason);
  uint32_t (*capture)(void *context, WheelhouseIngressReadback *out);
} WheelhouseIngressAutomationHost;
extern void wheelhouse_ingress_automation(WheelhouseIngress *, const WheelhouseIngressAutomationHost *);
extern void wheelhouse_ingress_stop(WheelhouseIngress *);
// The Automation Endpoint's default address for this instance,
// wheelhouse/<instance UUID> under the runtime directory (address.rs):
// $XDG_RUNTIME_DIR/wheelhouse/<UUID>, else <temp>/wheelhouse-<uid>/<UUID>, its
// private directory made; \\.\pipe\wheelhouse\<UUID> on Windows. Writes it
// NUL-terminated and returns 1, or returns 0 with why in the buffer.
extern uint32_t wheelhouse_ingress_default_address(uint8_t *address, size_t capacity);
// Replaces the file at path with exactly address (empty: no endpoint), so a
// launcher reading it never sees part of it. 1, or 0 with a NUL-terminated
// error.
extern uint32_t wheelhouse_ingress_write_address_file(WheelhouseIngressText path, WheelhouseIngressText address,
  uint8_t *error, size_t capacity);
extern uint64_t wheelhouse_ingress_now_ms(void);

// A connector: a command supervised on a thread of its own (connector.rs).
// start copies argv (program first) and env (changes to this process's
// environment: "NAME=value" sets, "NAME" removes), appends the command's
// output to log, and returns
// NULL with a NUL-terminated error on failure. When the command exits it is
// restarted after 1s, doubling to 30s (reset by a run of 30s or more); the
// log notes each exit. wake runs on the supervisor thread whenever the
// command starts or exits. running reports whether it runs now and, when
// starts is not NULL, how many times it has started. stop ends it and what
// it started (its process group, or job on Windows) and releases the handle;
// NULL is accepted. stop_begin asks it to stop without waiting, so several
// can stop at once before each is stopped. Should Wheelhouse end without
// stopping it, it ends too (connector.rs).
typedef struct WheelhouseConnector WheelhouseConnector;
// With WHEELHOUSE_CONNECTOR_READY_LINE in flags, the command's first stdout
// line says it is ready and the rest goes to the log; a run that exits before
// it is ready has failed and waits for restart. state reports where it is
// (WheelhouseConnectorState) and, for ready or failed, copies the ready line
// or why it failed into text (NUL-terminated, cut to fit), storing the full
// length in len.
#define WHEELHOUSE_CONNECTOR_READY_LINE 1u
typedef enum WheelhouseConnectorState
{
  WheelhouseConnectorState_Waiting = 0,
  WheelhouseConnectorState_Running = 1,
  WheelhouseConnectorState_Ready = 2,
  WheelhouseConnectorState_Failed = 3,
} WheelhouseConnectorState;
extern WheelhouseConnector *wheelhouse_connector_start(const WheelhouseIngressText *argv, size_t argc,
  const WheelhouseIngressText *env, size_t env_count, WheelhouseIngressText log, uint32_t flags,
  void (*)(void), uint8_t *, size_t);
extern uint32_t wheelhouse_connector_running(const WheelhouseConnector *, uint64_t *starts);
extern uint32_t wheelhouse_connector_state(const WheelhouseConnector *, uint8_t *text, size_t capacity, size_t *len);
// Ends the current run and starts the next at once, without waiting.
extern void wheelhouse_connector_restart(const WheelhouseConnector *);
extern void wheelhouse_connector_stop_begin(WheelhouseConnector *);
extern void wheelhouse_connector_stop(WheelhouseConnector *);

// SIGTERM, SIGINT and SIGHUP ask to quit (quit.rs): the first runs wake on a
// background thread and makes quit_signalled true; a second ends the process.
// install returns 0 on failure; on Windows it does nothing.
extern uint32_t wheelhouse_quit_signals_install(void (*)(void));
extern uint32_t wheelhouse_quit_signalled(void);
#endif
