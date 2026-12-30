/* Attach to a daemon's session through the client library alone, show its
 * screen and type into it:
 *
 *   attach SOCKET SESSION LINE WANTED
 *
 * types LINE and Enter, prints the screen, and exits 0 once WANTED is on it.
 * tools/test-client.sh runs it here and tools/test-client-ios.sh in the iOS
 * simulator. */
#define _POSIX_C_SOURCE 200809L
#include "cleat_client.h"

#include <stdio.h>
#include <string.h>
#include <time.h>

enum { COLS = 80, ROWS = 24, TRIES = 1000 };

/* The visible grid, which updates change by the row. */
static char screen[ROWS][COLS + 1];

static void show_row(const cleat_render_row *row)
{
    if (row->row >= ROWS) return;
    char *line = screen[row->row];
    memset(line, ' ', COLS);
    for (size_t col = 0; col < row->cell_count && col < COLS; col++) {
        const cleat_render_cell *cell = &row->cells[col];
        uint32_t scalar = cell->grapheme_count != 0 ? cell->graphemes[0] : ' ';
        line[col] = scalar >= ' ' && scalar < 127 ? (char)scalar : '?';
    }
}

static void show(cleat_session *session)
{
    cleat_render_update update = {0};
    if (!cleat_session_render_update(session, &update)) return;
    for (size_t i = 0; i < update.op_count; i++) {
        const cleat_render_update_op *op = &update.ops[i];
        if (op->kind == CLEAT_RENDER_OP_SCROLL_COPY) {
            if (op->src_row + op->row_count <= ROWS && op->dst_row + op->row_count <= ROWS)
                memmove(screen[op->dst_row], screen[op->src_row], op->row_count * sizeof(screen[0]));
        } else {
            for (size_t row = 0; row < op->row_desc_count; row++) show_row(&op->rows[row]);
        }
    }
    cleat_session_release_render_update(session, &update);
}

static bool on_screen(const char *text)
{
    for (int row = 0; row < ROWS; row++)
        if (strstr(screen[row], text) != NULL) return true;
    return false;
}

static void pause_briefly(void)
{
    struct timespec delay = {.tv_nsec = 10000000};
    nanosleep(&delay, NULL);
}

static int fail(const char *what, const cleat_provider *provider)
{
    char error[256] = "";
    cleat_transport_state state = {.size = sizeof(state), .error = (uint8_t *)error, .error_capacity = sizeof(error) - 1};
    if (provider != NULL && cleat_provider_transport_state(provider, &state)) error[state.error_len] = 0;
    fprintf(stderr, "attach: %s%s%s\n", what, error[0] ? ": " : "", error);
    return 1;
}

int main(int argc, char **argv)
{
    if (argc != 5) return fail("usage: attach SOCKET SESSION LINE WANTED", NULL);
    const char *path = argv[1], *id = argv[2], *line = argv[3], *wanted = argv[4];
    memset(screen, 0, sizeof(screen));

    cleat_connection_desc connection = {.abi_version = CLEAT_PROVIDER_ABI_VERSION};
    cleat_provider_transport transport = {.size = sizeof(transport), .kind = CLEAT_TRANSPORT_UNIX_SOCKET,
        .socket_path = (const uint8_t *)path, .socket_path_len = strlen(path)};
    cleat_provider *provider = cleat_provider_open_transport(&connection, &transport);
    if (provider == NULL) return fail("the client refused the socket path", NULL);
    cleat_attach_desc attach = {.id = (const uint8_t *)id, .id_len = strlen(id), .cols = COLS, .rows = ROWS};
    cleat_session *session = cleat_session_attach(provider, &attach);
    if (session == NULL) return fail("the client refused the attachment", provider);

    int tries = 0;
    while (cleat_session_role(session) != CLEAT_ROLE_CONTROLLER || cleat_session_connection_state(session) != CLEAT_SESSION_STREAMING) {
        if (++tries > TRIES) return fail("the session never streamed", provider);
        pause_briefly();
    }
    cleat_input_event events[] = {
        {.kind = CLEAT_INPUT_TEXT, .text = (const uint8_t *)line, .text_len = strlen(line)},
        {.kind = CLEAT_INPUT_KEY, .key_action = CLEAT_KEY_ACTION_PRESS, .key_kind = CLEAT_KEY_NAMED, .key_code = CLEAT_KEY_ENTER},
    };
    if (!cleat_session_send_input_batch(session, events, 2, NULL)) return fail("the client refused the input", provider);
    for (tries = 0; !on_screen(wanted); tries++) {
        if (tries > TRIES) return fail("what was typed never showed", provider);
        pause_briefly();
        if (cleat_session_dirty(session) != CLEAT_DIRTY_CLEAN) show(session);
    }
    for (int row = 0; row < ROWS; row++) {
        size_t end = strlen(screen[row]);
        while (end > 0 && screen[row][end - 1] == ' ') end--;
        if (end > 0) printf("%.*s\n", (int)end, screen[row]);
    }
    cleat_session_destroy(session);
    cleat_provider_close(provider);
    return 0;
}
