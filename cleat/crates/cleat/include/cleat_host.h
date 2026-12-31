#ifndef CLEAT_HOST_H
#define CLEAT_HOST_H

/*
 * Hosting: starting and ending a daemon's sessions, running a terminal in this
 * process, and moving a session between the two. The handles are those of
 * cleat_client.h, whose calls work on both.
 */

#include "cleat_client.h"

#ifdef __cplusplus
extern "C" {
#endif

#define CLEAT_PROVIDER_BACKEND_MOCK 0u
#define CLEAT_PROVIDER_BACKEND_IN_PROCESS 1u
#define CLEAT_PROVIDER_BACKEND_DAEMON 2u

#define CLEAT_PROVIDER_VT_DEFAULT 0u
#define CLEAT_PROVIDER_VT_PASSTHROUGH 1u
#define CLEAT_PROVIDER_VT_GHOSTTY 2u

typedef struct cleat_provider_desc {
    uint32_t abi_version;
    uint32_t requested_features; /* not read: every feature is available */
    uint32_t backend;
    const uint8_t *runtime_root;
    size_t runtime_root_len;
    /*
     * Daemon-backend only: name of the daemon under the runtime root (NULL for
     * the default daemon). One provider talks to one daemon over one
     * multiplexed packet connection; open one provider per daemon.
     */
    const uint8_t *daemon_name;
    size_t daemon_name_len;
    /*
     * Daemon-backend only: optional directory subscription tag selectors.
     * AND-only exact match against opaque session tags; empty subscribes to
     * every session on the daemon.
     */
    const cleat_str *directory_selectors;
    size_t directory_selector_count;
} cleat_provider_desc;

/*
 * Which daemon `cleat proxy` relays to and which Cleat runs it
 * (cleat_proxy_command). Set size to sizeof(cleat_proxy_target); later
 * versions may append fields. Empty strings are absent.
 */
typedef struct cleat_proxy_target {
    size_t size;
    /*
     * The far end's Cleat, as one path (a leading "~/" is that end's home);
     * empty for cleat on its PATH. A path, not a command line: a route that
     * needs a wrapper puts it around the whole command.
     */
    cleat_str cleat;
    /* The daemon's name; empty for the default daemon. */
    cleat_str daemon;
    /* The daemon's runtime root; empty for the one Cleat discovers. */
    cleat_str runtime_root;
} cleat_proxy_target;

/*
 * Optional terminal default colours for session creation. Set size to
 * sizeof(cleat_session_colors). A false has_* flag leaves that default unset.
 * Snapshots still contain resolved RGB cells after the provider applies these
 * defaults.
 */
typedef struct cleat_session_colors {
    size_t size;
    bool has_foreground;
    cleat_rgb foreground;
    bool has_background;
    cleat_rgb background;
    bool has_cursor;
    cleat_rgb cursor;
} cleat_session_colors;

typedef struct cleat_session_desc {
    uint16_t cols;
    uint16_t rows;
    float cell_width_px;
    float cell_height_px;
    uint32_t vt_engine;
    const uint8_t *command;
    size_t command_len;
    const uint8_t *cwd;
    size_t cwd_len;
    /*
     * Optional client-supplied session id (UTF-8, not NUL-terminated). When set,
     * the session reuses this durable identity across recreations; when id is
     * NULL the provider allocates one. Pair the pointer with id_len.
     */
    const uint8_t *id;
    size_t id_len;
    bool record;
    const struct cleat_session_colors *colors;
    /*
     * Daemon-backend only: opaque tags attached at creation (client convention
     * is key=value, e.g. "project=uishell"). Ignored by other backends.
     */
    const cleat_str *tags;
    size_t tag_count;
    /* Daemon-backend only: the creator's attachment, as in cleat_attach_desc. */
    uint32_t role;
    const uint8_t *attachment_name;
    size_t attachment_name_len;
    uint32_t attachment_kind;
    /*
     * When argc is nonzero, run argv[0] with these
     * arguments directly, with no shell and no login profile. The program is
     * searched on the child environment's PATH. command must then be empty.
     * When argc is zero, command runs through the platform shell
     * ($SHELL -lc, or cmd.exe /D /C on Windows), and with neither the
     * session runs the user's shell.
     */
    const cleat_str *argv;
    size_t argc;
} cleat_session_desc;

typedef struct cleat_cell {
    const uint32_t *graphemes;
    size_t grapheme_count;
    cleat_rgb fg;
    cleat_rgb bg;
    uint32_t flags;
    uint32_t width;
} cleat_cell;

typedef struct cleat_snapshot {
    uint16_t cols;
    uint16_t rows;
    cleat_terminal_geometry geometry;
    uint32_t viewport_kind;
    uint64_t scrollback_offset_rows;
    cleat_terminal_scrollbar_state scrollbar;
    cleat_terminal_mode_state terminal_modes;
    uint64_t render_generation;
    const cleat_cell *cells;
    size_t cell_count;
    const uint16_t *dirty_rows;
    size_t dirty_row_count;
    cleat_cursor cursor;
    cleat_dirty_state dirty;
} cleat_snapshot;

typedef struct cleat_viewport_request {
    uint32_t kind;
    uint64_t scrollback_offset_rows;
} cleat_viewport_request;

/* A provider that starts and finds daemons under a runtime root, or runs its
 * sessions in this process. */
cleat_provider *cleat_provider_open(const cleat_provider_desc *desc);

/*
 * The `cleat proxy [--daemon=<d>] [--runtime-root=<r>]` command line for
 * target, each word quoted for a POSIX shell, as UTF-8 with no NUL: what the
 * far end of a route runs (ssh host <command>, an exec into a VM, ...). Cleat
 * chooses no route: build the argv around this and pass it to
 * cleat_provider_open_transport. NULL buffer queries the size. False for a
 * target that isn't UTF-8, holds a NUL or has too small a size, or when
 * capacity is too small.
 */
bool cleat_proxy_command(const cleat_proxy_target *target, uint8_t *buffer, size_t capacity, size_t *out_len);

cleat_session *cleat_session_create(cleat_provider *provider, const cleat_session_desc *desc);
/* Request daemon TERM-to-KILL escalation for the whole child tree. Only a
 * granted CONTROLLER may end a session; WATCHER and UNKNOWN return false.
 * This library checks the latest locally observed role grant; the daemon's
 * same-user HTTP authorization is unchanged. The daemon acknowledges the
 * request after initiating termination, without waiting for escalation/exit.
 * The recording is kept and the handle stays valid: observe SESSION_CLOSED
 * through cleat_session_connection_state, then call cleat_session_destroy.
 * Serialize this blocking request with other session operations. It returns
 * false when the daemon has not answered within 60 seconds, or the time in the
 * CLEAT_DEADLINE environment variable (such as 10s). The end was then asked for
 * and may still happen, and the error says that its outcome is unknown.
 * In-process and mock sessions return false with an unsupported reason.
 */
bool cleat_session_end(cleat_session *session);
/* Error from the last end attempt; empty after success. Borrowed until the
 * next end attempt or destruction. False for invalid session/out pointers. */
bool cleat_session_end_error(const cleat_session *session, cleat_str *out);

/* Unix hosting changes on one stable handle. Serialize these blocking calls
 * with other session operations. The daemon must already be reachable. A false
 * result preserves the previous hosting; read cleat_session_transfer_error for
 * unsupported-platform, unreachable-daemon, manifest refusal, or stale-holder
 * errors. Successful changes invoke the existing wake callback. Release live
 * render/snapshot borrows before moving; callbacks need no re-registration.
 * Windows returns false with an unsupported-platform error. */
bool cleat_session_transfer(cleat_session *session, const uint8_t *daemon_name, size_t daemon_name_len);
bool cleat_session_adopt(cleat_session *session);
/* Borrowed until the next query/move or destruction: in_process,
 * daemon:<name>, which an update of the daemon does not change, or
 * remote:<transport kind> for a daemon this process does not manage. */
bool cleat_session_hosting(cleat_session *session, cleat_str *out);
/* Borrowed until the next move attempt or destruction; empty after success. */
bool cleat_session_transfer_error(const cleat_session *session, cleat_str *out);

/*
 * Only one snapshot may be live per session. Call
 * cleat_session_release_snapshot before requesting another snapshot for the
 * same session.
 * dirty_rows is populated only when dirty is CLEAT_DIRTY_PARTIAL and the
 * provider knows exact dirty rows; otherwise dirty_row_count is zero.
 * Always returns false for daemon-backed sessions: they are fed by render
 * updates rather than snapshots, and no full-grid state is held client-side.
 * Use cleat_session_render_update instead; the first update after a channel
 * opens is full-dirty and carries the complete grid.
 */
bool cleat_session_snapshot(cleat_session *session, cleat_snapshot *out);
/* As cleat_session_render_update_virtual_placements, for an outstanding
 * snapshot. */
const cleat_virtual_placement *cleat_session_snapshot_virtual_placements(cleat_session *session, size_t *count);
/*
 * Returns a snapshot for a requested terminal viewport. Unsupported viewport
 * kinds or offsets return false.
 */
bool cleat_session_viewport_snapshot(cleat_session *session, const cleat_viewport_request *request, cleat_snapshot *out);
void cleat_session_release_snapshot(cleat_session *session, cleat_snapshot *snapshot);

#ifdef __cplusplus
}
#endif

#endif
