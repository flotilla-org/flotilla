// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

////////////////////////////////
//~ rjf: Binary View

typedef struct UIShell_BinaryViewState UIShell_BinaryViewState;
struct UIShell_BinaryViewState
{
  B32 initialized;
  B32 contain_cursor;
  B32 center_cursor;
  U64 cursor_off;
  U64 mark_off;
};

typedef struct UIShell_TerminalPreviewRequest UIShell_TerminalPreviewRequest;
struct UIShell_TerminalPreviewRequest
{
  UIShell_TerminalPreviewRequest *next, *prev;
  U64 demand_frame;
  B32 queued;
};

// A canceled local gesture keeps ownership until release, suppressing child input.
typedef enum UIShell_TerminalLeftOwner
{
  UIShell_TerminalLeftOwner_None,
  UIShell_TerminalLeftOwner_Selection,
  UIShell_TerminalLeftOwner_Link,
  UIShell_TerminalLeftOwner_Application,
} UIShell_TerminalLeftOwner;

typedef struct UIShell_TerminalViewState UIShell_TerminalViewState;
struct UIShell_TerminalViewState
{
  B32 initialized;
  UIShell_TerminalViewState *clipboard_next;
  B32 clipboard_registered;
  RD_ViewAddress clipboard_view;
  CFG_ID clipboard_window_id;
  cleat_session *clipboard_session;
  U8 clipboard_epoch[16];
  U64 clipboard_connection, clipboard_sequence;
  U64 clipboard_rejected, clipboard_provider_dropped;
  B32 clipboard_identity_valid;
  UIShell_TerminalPreviewRequest preview_start, preview_update;
  cleat_provider *provider;
  // The Automation Endpoint builds its Semantic Tree only when its input
  // stamp moves, and the stamp reads uishell_terminal_automation_generation,
  // not these: whatever sets session, shared (or a shared attachment's
  // session), cols or rows calls uishell_terminal_automation_touch, or event
  // streams miss the change.
  cleat_session *session;
  // Test double only at the provider input boundary. Native views use Cleat.
  B32 (*input_sink)(void *user, cleat_input_event const *input, cleat_input_result *result);
  void *input_sink_user;
  void (*input_state_sink)(void *user, U32 *connection, U32 *role);
  // daemon-backed session: the session survives uishell; connection state is
  // surfaced. Its own session handle holds a use of the daemon's shared
  // connection (daemon_connection), released with it.
  B32 daemon_backend;
  UIShell_CleatConnection *daemon_connection;
  // A Cleat endpoint (`cleat_session`, #104), attached directly: the View
  // holds a reference to the session's shared attachment and shows it with
  // its own Cleat view (uishell_cleat_attachments.c); session and provider
  // stay 0. Its connection owns reconnecting.
  UIShell_CleatViewRef *shared;
  // A remote Cleat endpoint (a Tender Binding, cleat_transport "ssh", or one
  // this build doesn't know). One with no connection (an unknown transport) re-reads its
  // settings when asked (remote_reconnect).
  B32 remote_backend;
  B32 remote_reconnect;
  // The connection open (UIShell_CleatConnection.opens) these were logged for.
  U64 remote_logged_opens;
  // The bridge's admission warning went to the log for this connection.
  B32 remote_warning_logged;
  // This give-up's reason went to the log, whether or not the bridge ever
  // streamed (a bad host or failed auth never does).
  B32 remote_disconnect_logged;
  cleat_session_colors session_colors;

  // retained terminal draw bucket: the cell feed's draw output, rebuilt only
  // when its inputs (render generation, rect, colors, fonts, selection) change
  Arena *retained_bucket_arena;
  DR_Bucket *retained_bucket;
  U64 retained_bucket_key;
  U64 retained_bucket_style_key;
  B32 retained_bucket_has_images;
  U64 retained_bucket_frame; // the shell frame that built retained_bucket
  FNT_AtlasUse retained_bucket_atlases; // the run atlases its glyphs come from
  UIShell_TerminalRowCache row_cache; // retained_bucket's rows, rebuilt only where damaged
  // Call uishell_terminal_automation_touch with these (see session).
  U16 cols;
  U16 rows;
  F32 cell_width_px;
  F32 cell_height_px;
  B32 focus_active;
  U16 mouse_buttons_held;
  B32 middle_press_consumed;
  F64 local_scroll_rows;
  F64 application_wheel_rows[8][2]; // independent Ctrl/Alt/Super modifier streams
  B32 (*viewport_sink)(void *user, cleat_viewport_command const *command, cleat_viewport_command_result *result);
  void *viewport_sink_user;
  F32 last_mouse_x_px;
  F32 last_mouse_y_px;
  // Mouse tracking mode cached from the last render update (advisory: the mouse
  // block runs before this frame's update is fetched, and the encoder re-gates
  // authoritatively). Drives local-selection-vs-forward.
  U32 mouse_tracking_mode;
  // Local text selection (cursor/mark over grid cells, line=row column=col).
  UIShell_TerminalViewState *gesture_next;
  B32 gesture_registered;
  WM_Window input_window;
  UI_Key input_canvas_key;
  U64 input_frame;
  B32 native_view;
  Rng2F32 selection_canvas;
  UIShell_TerminalLeftOwner left_owner;
  cleat_session *selection_session;
  U32 selection_viewport_kind;
  U64 selection_scrollback_offset;
  B32 selection_alternate_screen;
  B32 selection_rectangular; // latched at press, retained through release/copy
  B32 selecting;        // left button down, driving a selection this drag
  B32 has_selection;    // a non-empty selection exists
  TxtPt sel_mark;       // anchor (fixed end)
  TxtPt sel_cursor;     // active end (follows the pointer)
  UIShell_TerminalGlyphCache glyph_cache;
  UIShell_TerminalCellCache cell_cache;
  UIShell_TerminalImageCache image_cache;
  B32 glyph_trace_fixture_emitted;
  B32 glyph_trace_live_emitted;
  U64 glyph_trace_last_render_generation;
};

internal B32
uishell_terminal_view_size(RD_ViewState *vs, U32 *cols, U32 *rows)
{
  UIShell_TerminalViewState *tv = (vs != 0 && vs != &rd_nil_view_state) ? vs->user_data : 0;
  if(tv == 0 || tv->cols == 0 || tv->rows == 0) { return 0; }
  *cols = tv->cols;
  *rows = tv->rows;
  return 1;
}

global UIShell_TerminalViewState *uishell_terminal_gestures;
global UIShell_TerminalViewState *uishell_terminal_clipboard_views;
internal void uishell_terminal_clipboard_unregister(UIShell_TerminalViewState *tv);
internal void uishell_terminal_clipboard_register(UIShell_TerminalViewState *tv, RD_ViewAddress view, CFG_ID window);
internal void uishell_terminal_clipboard_dispatch(void);

// The session handle a View's calls go to: the shared attachment's for a
// directly attached View, else its own.
internal cleat_session *
uishell_terminal_session(UIShell_TerminalViewState *tv)
{
  return tv->shared != 0 ? tv->shared->attachment->session : tv->session;
}

// The View's own Cleat view on a shared attachment, 0 otherwise (and while
// its attachment is down).
internal cleat_view *
uishell_terminal_cleat_view(UIShell_TerminalViewState *tv)
{
  return tv->shared != 0 ? tv->shared->view : 0;
}

internal U32
uishell_terminal_connection_state(UIShell_TerminalViewState *tv)
{
  if(tv->shared != 0) { return tv->shared->view ? cleat_view_connection_state(tv->shared->view) : CLEAT_SESSION_CLOSED; }
  return tv->session ? cleat_session_connection_state(tv->session) : CLEAT_SESSION_CLOSED;
}

// Whether the session's program still runs (CLEAT_PROGRAM_*), and its exit
// status once it exited with one.
internal U32
uishell_terminal_program_state(UIShell_TerminalViewState *tv, S32 *exit_code)
{
  cleat_session *session = tv->shared != 0 ? tv->shared->attachment->session : tv->session;
  return session ? cleat_session_program_state(session, exit_code) : CLEAT_PROGRAM_UNKNOWN;
}

internal U32
uishell_terminal_role(UIShell_TerminalViewState *tv)
{
  if(tv->shared != 0) { return tv->shared->view ? cleat_view_role(tv->shared->view) : CLEAT_ROLE_UNKNOWN; }
  return tv->session ? cleat_session_role(tv->session) : CLEAT_ROLE_UNKNOWN;
}

// A shared View the policy just gave control to drives before Cleat's grant
// arrives: the role request precedes its input on the connection. Past this,
// a View still watching was refused (another client holds control).
#define UISHELL_TERMINAL_ROLE_GRANT_US (500*1000)

internal B32
uishell_terminal_role_pending(UIShell_TerminalViewState *tv)
{
  return tv->shared != 0 && uishell_cleat_view_policy_controller(tv->shared) &&
    now_time_us() < tv->shared->role_requested_us + UISHELL_TERMINAL_ROLE_GRANT_US;
}

// Focus moved into the View, or the user typed or clicked in it.
internal void
uishell_terminal_touch(UIShell_TerminalViewState *tv)
{
  if(tv->shared != 0) { uishell_cleat_view_touch(tv->shared); }
}

internal void
uishell_terminal_clear_selection(UIShell_TerminalViewState *tv)
{
  tv->has_selection = tv->selecting = 0;
}

internal String8
uishell_terminal_copy_selection(Arena *arena, UIShell_TerminalViewState *tv)
{
  if(!tv->has_selection || !tv->cell_cache.cells) { return str8_zero(); }
  UIShell_TerminalCellFeed feed = uishell_terminal_cell_feed_from_cache(&tv->cell_cache);
  return uishell_terminal_selection_text_from_feed(arena, &feed, tv->sel_mark, tv->sel_cursor, tv->selection_rectangular);
}

internal B32
uishell_terminal_input_available(UIShell_TerminalViewState *tv)
{
  U32 connection = CLEAT_SESSION_CLOSED, role = CLEAT_ROLE_UNKNOWN;
  if(tv->input_state_sink) { tv->input_state_sink(tv->input_sink_user, &connection, &role); }
  else if(tv->input_sink) { connection = CLEAT_SESSION_STREAMING; role = CLEAT_ROLE_CONTROLLER; }
  else if(uishell_terminal_session(tv))
  {
    connection = uishell_terminal_connection_state(tv);
    role = uishell_terminal_role(tv);
    if(uishell_terminal_role_pending(tv)) { role = CLEAT_ROLE_CONTROLLER; }
  }
  return connection == CLEAT_SESSION_STREAMING && role == CLEAT_ROLE_CONTROLLER;
}

internal B32
uishell_terminal_edit_enabled(void *user, String8 command)
{
  UIShell_TerminalViewState *tv = user;
  if(str8_match(command, str8_lit("copy"), 0) || str8_match(command, str8_lit("clear_selection"), 0))
  { return tv->has_selection && tv->cell_cache.cells; }
  if(str8_match(command, str8_lit("select_all"), 0))
  { return tv->cell_cache.cells && tv->cell_cache.rows && tv->cell_cache.cols; }
  // The pinned provider exposes stopped/disconnected daemon transport state.
  // In-process sessions always report STREAMING, even after child exit: Paste
  // stays enabled until the lifecycle API in flotilla-org/cleat#277 is available.
  if(str8_match(command, str8_lit("paste"), 0))
  { return uishell_terminal_input_available(tv); }
  return 0;
}

internal void uishell_terminal_edit_dispatch(void *user, String8 command, String8 paste);

internal void
uishell_terminal_register_edit_owner(UI_Key key, UIShell_TerminalViewState *tv, RD_ViewAddress view)
{
  ui_state->edit_owner_key = key;
  ui_state->edit_owner_build = ui_state->build_index;
  ui_state->edit_owner_terminal = 1;
  ui_state->edit_owner_user = tv;
  RD_WindowState *ws = rd_window_state_from_cfg__existing(cfg_node_from_id(uishell_regs()->window));
  if(ws != &rd_nil_window_state) { ws->edit_owner_view = view; }
  ui_state->edit_owner_enabled = uishell_terminal_edit_enabled;
  ui_state->edit_owner_dispatch = uishell_terminal_edit_dispatch;
}

internal B32
uishell_terminal_cell_text_matches(cleat_cell const *a, cleat_cell const *b)
{
  return a->width == b->width && a->grapheme_count == b->grapheme_count &&
    (a->grapheme_count == 0 || MemoryMatch(a->graphemes, b->graphemes, a->grapheme_count*sizeof(U32)));
}

// Validate before publishing the new feed. Repaint, styling and cursor damage
// are not content identities. Retain the old arena only for this comparison.
internal void
uishell_terminal_apply_update(UIShell_TerminalViewState *tv, cleat_render_update const *update)
{
  UIShell_TerminalCellCache old = tv->cell_cache;
  UIShell_TerminalCellCache next = old;
  next.arena = 0;
  uishell_terminal_cell_cache_apply_render_update(&next, update);
  B32 invalid = old.cols != next.cols || old.rows != next.rows ||
    tv->selection_session != uishell_terminal_session(tv) ||
    tv->selection_viewport_kind != update->viewport_kind ||
    tv->selection_scrollback_offset != update->scrollback_offset_rows ||
    tv->selection_alternate_screen != update->terminal_modes.active_alternate_screen ||
    old.scrollbar.viewport_top_row != next.scrollbar.viewport_top_row;
  if(tv->has_selection || tv->selecting)
  {
    UIShell_TerminalCellFeed before = uishell_terminal_cell_feed_from_cache(&old);
    UIShell_TerminalCellFeed after = uishell_terminal_cell_feed_from_cache(&next);
    S64 first_row = Min(tv->sel_mark.line, tv->sel_cursor.line);
    S64 last_row = Max(tv->sel_mark.line, tv->sel_cursor.line);
    for(U64 i = 0; i < update->op_count && !invalid; i++)
    {
      cleat_render_update_op const *op = &update->ops[i];
      if(op->kind == CLEAT_RENDER_OP_SCROLL_COPY && op->src_row != op->dst_row && op->row_count)
      {
        invalid = (op->src_row <= last_row && op->src_row + op->row_count > first_row) ||
                  (op->dst_row <= last_row && op->dst_row + op->row_count > first_row);
      }
    }
    for(S64 row = first_row; row <= last_row && !invalid; row++)
    {
      if(row < 0 || row >= old.rows || !old.cells || !next.cells)
      { invalid = 1; break; }
      Rng1S64 a = uishell_terminal_selection_columns(&before, tv->sel_mark, tv->sel_cursor, tv->selection_rectangular, row);
      Rng1S64 b = uishell_terminal_selection_columns(&after, tv->sel_mark, tv->sel_cursor, tv->selection_rectangular, row);
      invalid = a.min != b.min || a.max != b.max;
      for(S64 col = a.min; col < a.max && !invalid; col++)
      {
        U64 idx = row*old.cols + col;
        invalid = !uishell_terminal_cell_text_matches(&old.cells[idx], &next.cells[idx]);
        // A tail at the left edge depends on its leading grapheme outside the range.
        if(!invalid && col == a.min && col > 0 && old.cells[idx].width == CLEAT_CELL_WIDTH_SPACER_TAIL)
        { invalid = !uishell_terminal_cell_text_matches(&old.cells[idx-1], &next.cells[idx-1]); }
      }
    }
    if(invalid) { uishell_terminal_clear_selection(tv); }
  }
  if(next.cells == old.cells) { next.arena = old.arena; }
  else if(old.arena) { arena_release(old.arena); }
  tv->cell_cache = next;
  tv->selection_session = uishell_terminal_session(tv);
  tv->selection_viewport_kind = update->viewport_kind;
  tv->selection_scrollback_offset = update->scrollback_offset_rows;
  tv->selection_alternate_screen = update->terminal_modes.active_alternate_screen;
  tv->mouse_tracking_mode = update->terminal_modes.mouse_tracking_mode;
}

// Only accepted process input dismisses selection. The count distinguishes
// successful no-ops (empty paste, unsupported key) from emitted input.
internal void
uishell_terminal_input_result(UIShell_TerminalViewState *tv, cleat_input_event const *input, B32 accepted, U64 count)
{
  if(!accepted || !count) { return; }
  if(input->kind == CLEAT_INPUT_KEY ||
     ((input->kind == CLEAT_INPUT_TEXT || input->kind == CLEAT_INPUT_PASTE) && input->text_len != 0))
  { uishell_terminal_clear_selection(tv); }
  else if(input->kind == CLEAT_INPUT_MOUSE &&
          (input->mouse_kind == CLEAT_MOUSE_PRESS || input->mouse_kind == CLEAT_MOUSE_WHEEL))
  { uishell_terminal_clear_selection(tv); }
}

internal B32
uishell_terminal_send_input(UIShell_TerminalViewState *tv, cleat_input_event const *input)
{
  // A disconnected/closed attachment retains Copy but never queues process input.
  if(!uishell_terminal_input_available(tv)) { return 0; }
  cleat_input_result result = {0};
  B32 accepted = tv->input_sink ? tv->input_sink(tv->input_sink_user, input, &result) :
    uishell_terminal_cleat_view(tv) ? cleat_view_send_input_ex(uishell_terminal_cleat_view(tv), input, &result) :
    (tv->session && cleat_session_send_input_ex(tv->session, input, &result));
  uishell_terminal_input_result(tv, input, accepted, result.count);
  return accepted && result.count != 0;
}

internal U16 uishell_terminal_cleat_modifiers_from_wm(WM_Modifiers mods);

// Test sink replaces only the Cleat provider boundary; all routing is shared.
internal void
uishell_terminal_scroll_rows(UIShell_TerminalViewState *tv, S64 rows)
{
  cleat_viewport_command command = {.kind = CLEAT_VIEWPORT_COMMAND_DELTA_ROWS, .delta_rows = rows};
  cleat_viewport_command_result result = {0};
  if(tv->viewport_sink) { tv->viewport_sink(tv->viewport_sink_user, &command, &result); }
  else if(uishell_terminal_cleat_view(tv)) { cleat_view_scroll_viewport(uishell_terminal_cleat_view(tv), &command, &result); }
  else if(tv->session) { cleat_session_scroll_viewport(tv->session, &command, &result); }
  if(result.outcome == CLEAT_VIEWPORT_OUTCOME_MOVED) { uishell_terminal_clear_selection(tv); }
  // Do not accumulate an overscroll debt at either bound or without history.
  else { tv->local_scroll_rows = 0; }
}

internal F32
uishell_terminal_wheel_rows(F32 delta, B32 precise, F32 cell_size)
{
  if(!isfinite(delta)) { return 0; }
  if(precise) { return delta/Max(1.f, cell_size); }
  // Preserve the existing UI's discrete-wheel scale, including X11's +/-1.
  F32 rows = delta/30.f;
  return delta == 0 ? 0 : delta > 0 ? Max(1.f, rows) : Min(-1.f, rows);
}

internal void
uishell_terminal_wheel_event(UIShell_TerminalViewState *tv, UI_Event const *evt, Rng2F32 canvas)
{
  // AppKit may put a Shift mouse wheel on X; force either native axis into
  // vertical outer-document navigation, retaining Y when both are present.
  F32 vertical_delta = evt->delta_2f32.y;
  if((evt->modifiers & WM_Modifier_Shift) && vertical_delta == 0) { vertical_delta = evt->delta_2f32.x; }
  F32 dy = uishell_terminal_wheel_rows(vertical_delta, evt->scroll_is_precise, tv->cell_height_px);
  if(evt->modifiers & WM_Modifier_Shift)
  {
    tv->local_scroll_rows += dy;
    // Native deltas point down the document; Cleat wheel deltas point up.
    S64 rows = (S64)Clamp(-(F64)max_S32, tv->local_scroll_rows, (F64)max_S32);
    tv->local_scroll_rows -= rows;
    if(rows) { uishell_terminal_scroll_rows(tv, rows); }
    return; // forced local override, including an empty outer document
  }
  U16 modifiers = uishell_terminal_cleat_modifiers_from_wm(evt->modifiers);
  F64 *pending = tv->application_wheel_rows[(modifiers >> 1) & 7];
  pending[0] += uishell_terminal_wheel_rows(evt->delta_2f32.x, evt->scroll_is_precise, tv->cell_width_px);
  pending[1] += dy;
  S32 dx_rows = (S32)Clamp(-(F64)max_S32, pending[0], (F64)max_S32);
  S32 dy_rows = (S32)Clamp(-(F64)max_S32, pending[1], (F64)max_S32);
  pending[0] -= dx_rows; pending[1] -= dy_rows;
  if(!dx_rows && !dy_rows) { return; }
  F32 x = evt->pos.x-canvas.x0, y = evt->pos.y-canvas.y0;
  cleat_input_event input = {.kind = CLEAT_INPUT_MOUSE,
    .modifiers = modifiers,
    .mouse_kind = CLEAT_MOUSE_WHEEL, .mouse_button = CLEAT_MOUSE_BUTTON_NONE,
    .cell_col = (U16)Clamp(0, (S32)(x/Max(1.f, tv->cell_width_px)), (S32)Max(1, tv->cols)-1),
    .cell_row = (U16)Clamp(0, (S32)(y/Max(1.f, tv->cell_height_px)), (S32)Max(1, tv->rows)-1),
    .x_px = x, .y_px = y,
    .wheel_delta_x = -(F32)dx_rows, .wheel_delta_y = -(F32)dy_rows};
  uishell_terminal_send_input(tv, &input);
}

internal void
uishell_terminal_paste_selection(UIShell_TerminalViewState *tv, String8 text)
{
  if(text.size)
  {
    cleat_input_event paste = {.kind = CLEAT_INPUT_PASTE, .text = text.str, .text_len = text.size};
    uishell_terminal_send_input(tv, &paste);
  }
}

internal B32 uishell_terminal_key_event(UIShell_TerminalViewState *tv, UI_Event const *evt, U32 action);

internal B32
uishell_terminal_send_key_event(UIShell_TerminalViewState *tv, UI_Event *evt)
{
  return uishell_terminal_key_event(tv, evt,
    evt->kind == UI_EventKind_Release ? CLEAT_KEY_ACTION_RELEASE : CLEAT_KEY_ACTION_PRESS);
}

internal void
uishell_terminal_edit_dispatch(void *user, String8 command, String8 paste)
{
  UIShell_TerminalViewState *tv = user;
  if(!uishell_terminal_edit_enabled(tv, command)) { return; }
  if(str8_match(command, str8_lit("copy"), 0))
  {
    Temp scratch = scratch_begin(0, 0);
    String8 text = uishell_terminal_copy_selection(scratch.arena, tv);
    if(text.size) { wm_set_clipboard_text(text); }
    scratch_end(scratch);
  }
  else if(str8_match(command, str8_lit("clear_selection"), 0)) { uishell_terminal_clear_selection(tv); }
  else if(str8_match(command, str8_lit("select_all"), 0))
  {
    // Viewport only until Cleat exposes shared history selection (cleat#300).
    tv->sel_mark = txt_pt(0, 0);
    tv->sel_cursor = txt_pt(tv->cell_cache.rows-1, tv->cell_cache.cols-1);
    tv->has_selection = 1;
    tv->selecting = 0;
    tv->selection_rectangular = 0;
    tv->selection_session = uishell_terminal_session(tv);
  }
  else if(str8_match(command, str8_lit("paste"), 0) && paste.size)
  {
    cleat_input_event input = {.kind = CLEAT_INPUT_PASTE, .text = paste.str, .text_len = paste.size};
    uishell_terminal_send_input(tv, &input);
  }
}

typedef struct UIShell_TerminalPreviewQueue UIShell_TerminalPreviewQueue;
struct UIShell_TerminalPreviewQueue
{
  UIShell_TerminalPreviewRequest *first, *last;
  U64 frame;
  U32 remaining;
};
// Provider work shares the UI thread across windows. Bound its aggregate cost,
// with separate FIFOs so window traversal order cannot starve older requests.
global UIShell_TerminalPreviewQueue uishell_terminal_preview_starts = {.frame = ~(U64)0};
global UIShell_TerminalPreviewQueue uishell_terminal_preview_updates = {.frame = ~(U64)0};

internal void
uishell_terminal_preview_dequeue(UIShell_TerminalPreviewQueue *queue, UIShell_TerminalPreviewRequest *request)
{
  if(request->queued)
  {
    DLLRemove(queue->first, queue->last, request);
    request->next = request->prev = 0;
    request->queued = 0;
  }
}

internal B32
uishell_terminal_preview_admit(UIShell_TerminalPreviewQueue *queue, UIShell_TerminalPreviewRequest *request,
                              B32 background, U32 limit)
{
  if(!background || !rd_state->preview_render_budget)
  {
    uishell_terminal_preview_dequeue(queue, request);
    return 1;
  }
  if(queue->frame != rd_state->frame_index)
  {
    queue->frame = rd_state->frame_index;
    queue->remaining = limit;
  }
  // Hidden workspaces stop requesting work. Remove obsolete heads so they
  // cannot block demanded previews; release also unlinks both view requests.
  while(queue->first != 0 && queue->first->demand_frame+1 < rd_state->frame_index)
  { uishell_terminal_preview_dequeue(queue, queue->first); }
  request->demand_frame = rd_state->frame_index;
  if(!request->queued)
  {
    DLLPushBack(queue->first, queue->last, request);
    request->queued = 1;
  }
  if(queue->first == request && queue->remaining != 0)
  {
    queue->remaining -= 1;
    uishell_terminal_preview_dequeue(queue, request);
    return 1;
  }
  // A provider wake may be coalesced; our queues drive their own eventual drain.
  rd_request_frame();
  return 0;
}

internal B32
uishell_terminal_preview_admit_start(UIShell_TerminalViewState *tv, B32 background)
{
  return uishell_terminal_preview_admit(&uishell_terminal_preview_starts, &tv->preview_start, background, 1);
}

internal B32
uishell_terminal_preview_admit_update(UIShell_TerminalViewState *tv, B32 background)
{
  return uishell_terminal_preview_admit(&uishell_terminal_preview_updates, &tv->preview_update, background, 4);
}

internal void uishell_terminal_cancel_gesture(UIShell_TerminalViewState *tv);
internal void uishell_terminal_cancel_buttons(UIShell_TerminalViewState *tv);

// Release only resources owned by this view. Daemon providers are shared;
// destroying their session handle detaches this view without killing the
// session, and a shared attachment closes at the end of the frame if no
// other View holds it.
internal void
uishell_terminal_runtime_release(void *data)
{
  UIShell_TerminalViewState *tv = data;
  if(tv == 0) { return; }
  uishell_terminal_clipboard_unregister(tv);
  for(RD_WindowState *ws = rd_state ? rd_state->first_window_state : &rd_nil_window_state;
      ws && ws != &rd_nil_window_state; ws = ws->order_next)
  {
    if(ws->ui && ws->ui->edit_owner_user == tv)
    {
      ui_clear_edit_owner(ws->ui);
    }
  }
  uishell_terminal_preview_dequeue(&uishell_terminal_preview_starts, &tv->preview_start);
  uishell_terminal_preview_dequeue(&uishell_terminal_preview_updates, &tv->preview_update);
  B32 owns_provider = !tv->daemon_backend;
  if(tv->provider && owns_provider) { cleat_provider_set_wake_callback(tv->provider, 0, 0); }
  uishell_terminal_cancel_buttons(tv);
  if(tv->session) { cleat_session_destroy(tv->session); }
  if(tv->provider && owns_provider) { cleat_provider_close(tv->provider); }
  uishell_cleat_view_release(tv->shared);
  uishell_cleat_connection_release(tv->daemon_connection);
  for(UIShell_TerminalImageResource *r = tv->image_cache.first_resource; r; r = r->next)
  { if(r->valid) { r_tex2d_release(r->texture); } }
  Arena *arenas[] = {tv->retained_bucket_arena, tv->glyph_cache.arena, tv->cell_cache.arena,
                    tv->image_cache.arena, tv->image_cache.placement_arena};
  for(U64 i = 0; i < ArrayCount(arenas); i++) { if(arenas[i]) { arena_release(arenas[i]); } }
  uishell_terminal_row_cache_release(&tv->row_cache);
  uishell_terminal_automation_touch();
  MemoryZeroStruct(tv);
}

// Only explicit HTTP(S) OSC 8 destinations may launch a handler. Requiring
// printable ASCII also excludes controls, embedded NULs and display bidi tricks;
// international destinations can use percent encoding / punycode.
internal B32
uishell_terminal_link_allowed(String8 uri)
{
  U64 prefix = 0;
  if(uri.size >= 7 && str8_match(str8_prefix(uri, 7), str8_lit("http://"), StringMatchFlag_CaseInsensitive)) { prefix = 7; }
  if(uri.size >= 8 && str8_match(str8_prefix(uri, 8), str8_lit("https://"), StringMatchFlag_CaseInsensitive)) { prefix = 8; }
  if(prefix == 0 || uri.size <= prefix || uri.str[prefix] == '/' || uri.str[prefix] == '?' || uri.str[prefix] == '#') { return 0; }
  for(U64 i = 0; i < uri.size; i++)
  {
    if(uri.str[i] <= 32 || uri.str[i] >= 127 || uri.str[i] == '\\') { return 0; }
  }
  return 1;
}

internal String8
uishell_terminal_link_display(Arena *arena, String8 uri)
{
  U8 *bytes = push_array(arena, U8, uri.size*4);
  U64 size = 0;
  U8 hex[] = "0123456789abcdef";
  for(U64 i = 0; i < uri.size; i++)
  {
    U8 c = uri.str[i];
    if(c >= 32 && c < 127 && c != '\\') { bytes[size++] = c; }
    else
    {
      bytes[size++] = '\\'; bytes[size++] = 'x';
      bytes[size++] = hex[c >> 4]; bytes[size++] = hex[c & 15];
    }
  }
  return str8(bytes, size);
}

internal B32
uishell_terminal_link_modifier(WM_Modifiers modifiers)
{
#if OS_MAC
  return (modifiers & WM_Modifier_Super) && !(modifiers & (WM_Modifier_Ctrl|WM_Modifier_Alt|WM_Modifier_Shift));
#else
  return (modifiers & WM_Modifier_Ctrl) && !(modifiers & (WM_Modifier_Super|WM_Modifier_Alt|WM_Modifier_Shift));
#endif
}

internal String8
uishell_terminal_link_at(UIShell_TerminalCellCache *cache, U16 col, U16 row)
{
  if(cache->hyperlinks && col < cache->cols && row < cache->rows)
  {
    U64 idx = (U64)row*cache->cols + col;
    // A wide glyph's trailing cell belongs to its leading cell.
    if(cache->cells[idx].width == CLEAT_CELL_WIDTH_SPACER_TAIL && col > 0) { idx--; }
    return cache->hyperlinks[idx];
  }
  return str8_zero();
}

internal U16 uishell_terminal_cleat_modifiers_from_wm(WM_Modifiers mods);

internal void
uishell_terminal_release_button(UIShell_TerminalViewState *tv, U32 button, U16 flag)
{
  if(!(tv->mouse_buttons_held & flag)) { return; }
  cleat_input_event release = {.kind = CLEAT_INPUT_MOUSE, .mouse_kind = CLEAT_MOUSE_RELEASE,
    .mouse_button = button, .mouse_buttons = tv->mouse_buttons_held,
    .x_px = tv->last_mouse_x_px, .y_px = tv->last_mouse_y_px,
    .cell_col = (U16)Clamp(0, (S32)(tv->last_mouse_x_px/Max(1.f, tv->cell_width_px)), (S32)Max(1, tv->cell_cache.cols)-1),
    .cell_row = (U16)Clamp(0, (S32)(tv->last_mouse_y_px/Max(1.f, tv->cell_height_px)), (S32)Max(1, tv->cell_cache.rows)-1)};
  uishell_terminal_send_input(tv, &release);
  tv->mouse_buttons_held &= ~flag;
}

internal void
uishell_terminal_cancel_gesture(UIShell_TerminalViewState *tv)
{
  if(tv->left_owner == UIShell_TerminalLeftOwner_Application)
  { uishell_terminal_release_button(tv, CLEAT_MOUSE_BUTTON_LEFT, CLEAT_MOUSE_BUTTON_FLAG_LEFT); }
  if(tv->selecting) { uishell_terminal_clear_selection(tv); }
  tv->mouse_buttons_held &= ~CLEAT_MOUSE_BUTTON_FLAG_LEFT;
  tv->left_owner = UIShell_TerminalLeftOwner_None;
  if(tv->gesture_registered && !tv->mouse_buttons_held && !tv->middle_press_consumed)
  {
    UIShell_TerminalViewState **link = &uishell_terminal_gestures;
    for(; *link && *link != tv; link = &(*link)->gesture_next) {}
    if(*link) { *link = tv->gesture_next; }
    tv->gesture_next = 0; tv->gesture_registered = 0;
  }
}

internal void
uishell_terminal_clear_ui_capture(UIShell_TerminalViewState *tv, UI_State *state)
{
  if(!state || ui_key_match(tv->input_canvas_key, ui_key_zero())) { return; }
  for(U32 button = 0; button < UI_MouseButtonKind_COUNT; button++)
  {
    if(ui_key_match(state->active_box_key[button], tv->input_canvas_key))
    { state->active_box_key[button] = ui_key_zero(); }
  }
  if(ui_key_match(state->hot_box_key, tv->input_canvas_key)) { state->hot_box_key = ui_key_zero(); }
}

// Focus loss/hidden views/teardown close every accepted application button.
// A superseding left press uses the narrower left-only cancellation above.
internal void
uishell_terminal_cancel_buttons(UIShell_TerminalViewState *tv)
{
  uishell_terminal_cancel_gesture(tv);
  uishell_terminal_release_button(tv, CLEAT_MOUSE_BUTTON_MIDDLE, CLEAT_MOUSE_BUTTON_FLAG_MIDDLE);
  uishell_terminal_release_button(tv, CLEAT_MOUSE_BUTTON_RIGHT, CLEAT_MOUSE_BUTTON_FLAG_RIGHT);
  tv->middle_press_consumed = 0;
  // Look up the owning live window instead of retaining a borrowed UI pointer.
  // A closed window may already have released its UI state before View GC.
  if(tv->native_view && !ui_key_match(tv->input_canvas_key, ui_key_zero()))
  {
    RD_WindowState *ws = rd_window_state_from_os_handle(tv->input_window);
    if(ws != &rd_nil_window_state) { uishell_terminal_clear_ui_capture(tv, ws->ui); }
  }
  uishell_terminal_cancel_gesture(tv); // unregister after the final held button
}

typedef struct UIShell_TerminalMouseResult UIShell_TerminalMouseResult;
struct UIShell_TerminalMouseResult { String8 link; B32 selection_completed; B32 paste_selection; };

// Consume each native/UI message in order, with its own coordinates/modifiers.
// Ownership and rectangular mode belong to the press, never the current frame.
internal UIShell_TerminalMouseResult
uishell_terminal_mouse_event(UIShell_TerminalViewState *tv, UI_Event const *evt, Rng2F32 canvas, F32 cell_width, F32 cell_height)
{
  UIShell_TerminalMouseResult result = {0};
  U16 cols = tv->cell_cache.cols, rows = tv->cell_cache.rows;
  F32 x = evt->pos.x - canvas.x0, y = evt->pos.y - canvas.y0;
  U16 col = (U16)Clamp(0, (S32)(x/Max(1.f, cell_width)), (S32)Max(1, cols)-1);
  U16 row = (U16)Clamp(0, (S32)(y/Max(1.f, cell_height)), (S32)Max(1, rows)-1);
  B32 press = evt->kind == UI_EventKind_Press;
  B32 release = evt->kind == UI_EventKind_Release;
  B32 left = evt->key == WM_Key_LeftMouseButton;
  B32 move = evt->kind == UI_EventKind_MouseMove;
  U16 mods = uishell_terminal_cleat_modifiers_from_wm(evt->modifiers);
  if(evt->key == WM_Key_MiddleMouseButton && press)
  {
    // Close an earlier accepted middle press before assigning its new owner.
    uishell_terminal_release_button(tv, CLEAT_MOUSE_BUTTON_MIDDLE, CLEAT_MOUSE_BUTTON_FLAG_MIDDLE);
    tv->middle_press_consumed = !!(evt->modifiers & WM_Modifier_Shift) || tv->mouse_tracking_mode == CLEAT_MOUSE_TRACKING_NONE;
    result.paste_selection = tv->middle_press_consumed;
  }
  if(tv->middle_press_consumed && (evt->key == WM_Key_MiddleMouseButton || (move && !tv->left_owner)))
  {
    if(release)
    {
      tv->middle_press_consumed = 0;
      if(!tv->left_owner) { uishell_terminal_cancel_gesture(tv); }
    }
    if(tv->native_view && tv->middle_press_consumed && !tv->gesture_registered)
    {
      tv->gesture_next = uishell_terminal_gestures;
      uishell_terminal_gestures = tv; tv->gesture_registered = 1;
    }
    return result;
  }
  if(left && press)
  {
    uishell_terminal_cancel_gesture(tv); // superseding press closes the previous gesture
    String8 link = contains_2f32(canvas, evt->pos) ? uishell_terminal_link_at(&tv->cell_cache, col, row) : str8_zero();
    if(uishell_terminal_link_modifier(evt->modifiers) && link.size)
    {
      tv->left_owner = UIShell_TerminalLeftOwner_Link;
      result.link = link;
    }
    else if(evt->modifiers & WM_Modifier_Shift || tv->mouse_tracking_mode == CLEAT_MOUSE_TRACKING_NONE)
    {
      tv->left_owner = UIShell_TerminalLeftOwner_Selection;
      tv->selection_rectangular = !!(evt->modifiers & WM_Modifier_Shift) && !!(evt->modifiers & WM_Modifier_Alt);
      tv->selecting = cols && rows && tv->cell_cache.cells && tv->cols == cols && tv->rows == rows;
      tv->has_selection = 0;
      tv->sel_mark = tv->sel_cursor = txt_pt(row, col);
    }
    else { tv->left_owner = UIShell_TerminalLeftOwner_Application; }
    tv->selection_canvas = canvas;
    if(tv->native_view && !tv->gesture_registered)
    {
      tv->gesture_next = uishell_terminal_gestures;
      uishell_terminal_gestures = tv; tv->gesture_registered = 1;
    }
  }
  if(tv->selecting && (tv->cell_width_px != cell_width || tv->cell_height_px != cell_height ||
                      !MemoryMatchStruct(&tv->selection_canvas, &canvas)) && !press)
  { uishell_terminal_clear_selection(tv); }
  if((left || move) && tv->left_owner == UIShell_TerminalLeftOwner_Selection)
  {
    if(tv->selecting)
    {
      tv->sel_cursor = txt_pt(row, col);
      tv->has_selection = !txt_pt_match(tv->sel_mark, tv->sel_cursor);
      if(left && release) { tv->selecting = 0; result.selection_completed = tv->has_selection; }
    }
    if(left && release) { tv->left_owner = UIShell_TerminalLeftOwner_None; }
  }
  else if((left || move) && tv->left_owner == UIShell_TerminalLeftOwner_Link)
  {
    if(left && release) { tv->left_owner = UIShell_TerminalLeftOwner_None; }
  }
  else
  {
    U32 button = CLEAT_MOUSE_BUTTON_NONE;
    U16 flag = 0;
    if(left) { button = CLEAT_MOUSE_BUTTON_LEFT; flag = CLEAT_MOUSE_BUTTON_FLAG_LEFT; }
    else if(evt->key == WM_Key_MiddleMouseButton) { button = CLEAT_MOUSE_BUTTON_MIDDLE; flag = CLEAT_MOUSE_BUTTON_FLAG_MIDDLE; }
    else if(evt->key == WM_Key_RightMouseButton) { button = CLEAT_MOUSE_BUTTON_RIGHT; flag = CLEAT_MOUSE_BUTTON_FLAG_RIGHT; }
    B32 app_left = tv->left_owner == UIShell_TerminalLeftOwner_Application;
    if(app_left || (tv->mouse_buttons_held & CLEAT_MOUSE_BUTTON_FLAG_MIDDLE)) { mods &= ~CLEAT_MOD_SHIFT; } // Shift cannot reclassify an application-owned drag
    B32 forward = (press || release) && flag;
    if(release && (!(tv->mouse_buttons_held & flag) || (left && !app_left)))
    { forward = 0; } // never report a release whose press was rejected
    if(move)
    {
      forward = tv->mouse_buttons_held || (contains_2f32(canvas, evt->pos) && tv->mouse_tracking_mode != CLEAT_MOUSE_TRACKING_NONE);
      if(tv->mouse_buttons_held & CLEAT_MOUSE_BUTTON_FLAG_LEFT) { button = CLEAT_MOUSE_BUTTON_LEFT; }
      else if(tv->mouse_buttons_held & CLEAT_MOUSE_BUTTON_FLAG_MIDDLE) { button = CLEAT_MOUSE_BUTTON_MIDDLE; }
      else if(tv->mouse_buttons_held & CLEAT_MOUSE_BUTTON_FLAG_RIGHT) { button = CLEAT_MOUSE_BUTTON_RIGHT; }
    }
    if(forward)
    {
      if(press) { tv->mouse_buttons_held |= flag; }
      cleat_input_event input = {.kind = CLEAT_INPUT_MOUSE, .modifiers = mods,
        .mouse_kind = move ? CLEAT_MOUSE_MOVE : press ? CLEAT_MOUSE_PRESS : CLEAT_MOUSE_RELEASE,
        .mouse_button = button, .mouse_buttons = tv->mouse_buttons_held,
        .cell_col = col, .cell_row = row, .x_px = x, .y_px = y};
      B32 sent = uishell_terminal_send_input(tv, &input);
      if(press && !sent) { tv->mouse_buttons_held &= ~flag; }
      if(release) { tv->mouse_buttons_held &= ~flag; }
    }
    if(left && release) { tv->left_owner = UIShell_TerminalLeftOwner_None; }
  }
  if(release && !tv->left_owner) { uishell_terminal_cancel_gesture(tv); }
  if(tv->native_view && tv->mouse_buttons_held && !tv->gesture_registered)
  {
    tv->gesture_next = uishell_terminal_gestures;
    uishell_terminal_gestures = tv; tv->gesture_registered = 1;
  }
  tv->last_mouse_x_px = x; tv->last_mouse_y_px = y;
  tv->cell_width_px = cell_width; tv->cell_height_px = cell_height;
  return result;
}

// Called before/after native frame construction. Only active gestures are
// visited; hiding a view or losing the native window cannot strand a button.
internal void
uishell_terminal_retire_gestures(B32 after_frame)
{
  for(UIShell_TerminalViewState *tv = uishell_terminal_gestures, *next; tv; tv = next)
  {
    next = tv->gesture_next;
    // rd_frame increments frame_index after building all Views; input_frame
    // records its value inside the build, so a live visit is exactly one behind.
    RD_WindowState *ws = rd_window_state_from_os_handle(tv->input_window);
    if(ws == &rd_nil_window_state || !wm_window_is_focused(tv->input_window) ||
       (after_frame && tv->input_frame + 1 != rd_state->frame_index))
    { uishell_terminal_cancel_buttons(tv); }
  }
}

internal B32
uishell_byte_is_printable_ascii(U8 byte)
{
  B32 result = (32 <= byte && byte <= 126);
  return result;
}

////////////////////////////////
//~ rjf: Generic Property/List View

typedef enum UIShell_WatchCellKind
{
  UIShell_WatchCellKind_Eval,
  UIShell_WatchCellKind_ViewUI,
}
UIShell_WatchCellKind;

typedef U32 UIShell_WatchCellFlags;
enum
{
  UIShell_WatchCellFlag_Expr                    = (1<<0),
  UIShell_WatchCellFlag_NoEval                  = (1<<1),
  UIShell_WatchCellFlag_Button                  = (1<<2),
  UIShell_WatchCellFlag_Background              = (1<<3),
  UIShell_WatchCellFlag_ActivateWithSingleClick = (1<<4),
  UIShell_WatchCellFlag_IsNonCode               = (1<<5),
  UIShell_WatchCellFlag_Indented                = (1<<6),
  UIShell_WatchCellFlag_CanEdit                 = (1<<7),
};

typedef struct UIShell_WatchCell UIShell_WatchCell;
struct UIShell_WatchCell
{
  UIShell_WatchCell *next;
  UIShell_WatchCellKind kind;
  UIShell_WatchCellFlags flags;
  U64 index;
  E_Eval eval;
  F32 default_pct;
  F32 pct;
  F32 px;
};

typedef struct UIShell_WatchCellList UIShell_WatchCellList;
struct UIShell_WatchCellList
{
  UIShell_WatchCell *first;
  UIShell_WatchCell *last;
  U64 count;
  F32 pct_sum;
};

// Schema runtime rows are presentation-only: they never edit or serialize cfg.
// Providers supply a live value and an optional command for the owning view.
typedef struct UIShell_RuntimeSetting UIShell_RuntimeSetting;
struct UIShell_RuntimeSetting
{
  String8 value;
  String8 action;
  String8 command;
};
internal UIShell_RuntimeSetting uishell_runtime_setting(Arena *arena, CFG_Node *cfg, String8 name);

typedef struct UIShell_WatchRowInfo UIShell_WatchRowInfo;
struct UIShell_WatchRowInfo
{
  B32 expr_is_editable;
  B32 can_expand;
  String8 group_cfg_name;
  CFG_Node *group_cfg_parent;
  CFG_Node *group_cfg_child;
  String8 cell_style_key;
  UIShell_WatchCellList cells;
  WH_Renderer *renderer;
};

typedef struct UIShell_WatchRowCellInfo UIShell_WatchRowCellInfo;
struct UIShell_WatchRowCellInfo
{
  UIShell_WatchCellFlags flags;
  CFG_Node *cfg;
  String8 cmd_name;
  String8 file_path;
  DR_FStrList expr_fstrs;
  DR_FStrList eval_fstrs;
  String8 description;
  WH_Renderer *renderer;
};

typedef struct UIShell_WatchPt UIShell_WatchPt;
struct UIShell_WatchPt
{
  EV_Key parent_key;
  EV_Key key;
  U64 cell_id;
};

typedef struct UIShell_WatchViewTextEditState UIShell_WatchViewTextEditState;
struct UIShell_WatchViewTextEditState
{
  UIShell_WatchViewTextEditState *pt_hash_next;
  UIShell_WatchPt pt;
  TxtPt cursor;
  TxtPt mark;
  U8 input_buffer[1024];
  U64 input_size;
  U8 initial_buffer[1024];
  U64 initial_size;
};

typedef struct UIShell_WatchViewState UIShell_WatchViewState;
struct UIShell_WatchViewState
{
  B32 initialized;
  Arena *filter_arena;
  String8 last_filter;
  UIShell_WatchPt cursor;
  UIShell_WatchPt mark;
  UIShell_WatchPt next_cursor;
  UIShell_WatchPt next_mark;
  Arena *text_edit_arena;
  U64 text_edit_state_slots_count;
  UIShell_WatchViewTextEditState dummy_text_edit_state;
  UIShell_WatchViewTextEditState **text_edit_state_slots;
  B32 text_editing;
};

internal U64
uishell_id_from_watch_cell(UIShell_WatchCell *cell)
{
  U64 result = 5381;
  result = e_hash_from_string(result, str8_struct(&cell->kind));
  result = e_hash_from_string(result, str8_struct(&cell->index));
  if(cell->index != 0)
  {
    result = e_hash_from_string(result, str8_struct(&cell->default_pct));
  }
  return result;
}

internal UIShell_WatchCell *
uishell_watch_cell_list_push_new_(Arena *arena, UIShell_WatchCellList *list, UIShell_WatchCell *params)
{
  UIShell_WatchCell *cell = push_array(arena, UIShell_WatchCell, 1);
  {
    cell->index = list->count;
    SLLQueuePush(list->first, list->last, cell);
    list->count += 1;
  }
  U64 index = cell->index;
  MemoryCopyStruct(cell, params);
  cell->index = index;
  if(cell->pct == 0)
  {
    cell->pct = cell->default_pct;
  }
  list->pct_sum += cell->pct;
  cell->next = 0;
  return cell;
}
#define uishell_watch_cell_list_push_new(arena, list, kind_, eval_, ...) uishell_watch_cell_list_push_new_((arena), (list), &(UIShell_WatchCell){.kind = (kind_), .eval = (eval_), __VA_ARGS__})

internal B32
uishell_watch_pt_match(UIShell_WatchPt a, UIShell_WatchPt b)
{
  return (ev_key_match(a.parent_key, b.parent_key) &&
          ev_key_match(a.key, b.key) &&
          a.cell_id == b.cell_id);
}

internal UIShell_WatchRowInfo uishell_watch_row_info_from_row(Arena *arena, EV_Row *row);
internal UIShell_WatchRowCellInfo uishell_info_from_watch_row_cell(Arena *arena, EV_Row *row, EV_StringFlags string_flags, UIShell_WatchRowInfo *row_info, UIShell_WatchCell *cell, FNT_Tag font, F32 font_size, F32 max_size_px);

internal UIShell_WatchPt
uishell_watch_pt_from_tbl(EV_BlockRangeList *block_ranges, Vec2S64 tbl)
{
  UIShell_WatchPt pt = zero_struct;
  {
    Temp scratch = scratch_begin(0, 0);
    EV_Row *row = ev_row_from_num(scratch.arena, rd_view_eval_view(), block_ranges, (U64)tbl.y);
    UIShell_WatchRowInfo row_info = uishell_watch_row_info_from_row(scratch.arena, row);
    {
      S64 x = 0;
      for(UIShell_WatchCell *cell = row_info.cells.first; cell != 0; cell = cell->next, x += 1)
      {
        if(x == tbl.x)
        {
          pt.cell_id = uishell_id_from_watch_cell(cell);
          break;
        }
      }
    }
    pt.key        = row->key;
    pt.parent_key = row->block->key;
    scratch_end(scratch);
  }
  return pt;
}

internal Vec2S64
uishell_tbl_from_watch_pt(EV_BlockRangeList *block_ranges, UIShell_WatchPt pt)
{
  Vec2S64 tbl = {0};
  {
    Temp scratch = scratch_begin(0, 0);
    U64 num = ev_num_from_key(block_ranges, pt.key);
    EV_Row *row = ev_row_from_num(scratch.arena, rd_view_eval_view(), block_ranges, num);
    UIShell_WatchRowInfo row_info = uishell_watch_row_info_from_row(scratch.arena, row);
    tbl.x = 0;
    {
      S64 x = 0;
      for(UIShell_WatchCell *cell = row_info.cells.first; cell != 0; cell = cell->next, x += 1)
      {
        U64 cell_id = uishell_id_from_watch_cell(cell);
        if(cell_id == pt.cell_id)
        {
          tbl.x = x;
          break;
        }
      }
    }
    tbl.y = (S64)num;
    scratch_end(scratch);
  }
  return tbl;
}

internal F32
uishell_watch_take_pct(CFG_Node **cfg_ptr)
{
  F32 result = 0;
  if(*cfg_ptr != &cfg_nil_node)
  {
    result = (F32)f64_from_str8((*cfg_ptr)->string);
    *cfg_ptr = (*cfg_ptr)->next;
  }
  return result;
}

internal UIShell_WatchViewTextEditState *
uishell_watch_view_text_edit_state_from_pt(UIShell_WatchViewState *wv, UIShell_WatchPt pt)
{
  UIShell_WatchViewTextEditState *result = &wv->dummy_text_edit_state;
  if(wv->text_edit_state_slots_count != 0 && wv->text_editing)
  {
    U64 hash = ev_hash_from_key(pt.key);
    U64 slot_idx = hash%wv->text_edit_state_slots_count;
    for(UIShell_WatchViewTextEditState *s = wv->text_edit_state_slots[slot_idx]; s != 0; s = s->pt_hash_next)
    {
      if(uishell_watch_pt_match(pt, s->pt))
      {
        result = s;
        break;
      }
    }
  }
  return result;
}

// Settings apply as they're typed, except the theme: each partial name
// would show a fallback theme (#264), so it applies once it names one.
internal B32
uishell_setting_applies_while_typing(E_Eval eval, String8 string)
{
  if(!str8_match(e_string_from_id(eval.space.u64s[1]), str8_lit("theme"), 0)) { return 1; }
  Temp scratch = scratch_begin(0, 0);
  String8Array names = uishell_eval_theme_names_from_filter(scratch.arena, str8_zero());
  B32 named = 0;
  for(U64 i = 0; i < names.count && !named; i++) { named = str8_match(names.v[i], string, 0); }
  scratch_end(scratch);
  return named;
}

// The theme a finished edit saves: the name typed, if it names a theme,
// otherwise the first theme the picker lists for it. Empty if none match,
// so a partial or mistyped name is never saved as the theme.
internal String8
uishell_theme_name_from_typed(Arena *arena, String8 string)
{
  String8Array names = uishell_eval_theme_names_from_filter(arena, str8_zero());
  for(U64 i = 0; i < names.count; i++) { if(str8_match(names.v[i], string, 0)) { return names.v[i]; } }
  String8Array matches = string.size ? uishell_eval_theme_names_from_filter(arena, string) : (String8Array){0};
  return matches.count ? matches.v[0] : str8_zero();
}

internal UIShell_WatchRowInfo
uishell_watch_row_info_from_row(Arena *arena, EV_Row *row)
{
  UIShell_WatchRowInfo info =
  {
    .can_expand = ev_row_is_expandable(row),
    .group_cfg_parent = &cfg_nil_node,
    .group_cfg_child = &cfg_nil_node,
    .renderer = &wh_nil_renderer,
  };
  Temp scratch = scratch_begin(&arena, 1);
  
  E_Type *row_type = e_type_from_key(row->eval.irtree.type_key);
  EV_Block *block = row->block;
  B32 block_is_root = (block->parent == &ev_nil_block);
  E_Eval block_eval = e_eval_from_key(row->block->eval.key);
  E_TypeKey block_type_key = e_type_key_unwrap(block_eval.irtree.type_key, E_TypeUnwrapFlag_Meta);
  E_TypeKind block_type_kind = e_type_kind_from_key(block_type_key);
  E_Type *block_type = e_type_from_key(block_type_key);
  CFG_Node *evalled_cfg = rd_cfg_from_eval_space(row->eval.space);
  
  B32 is_top_level = 0;
  if(evalled_cfg != &cfg_nil_node)
  {
    E_TypeKey top_level_type_key = e_string2typekey_map_lookup(rd_state->meta_name2type_map, evalled_cfg->string);
    is_top_level = (row->eval.value.u64 == 0 && e_type_key_match(top_level_type_key, row->eval.irtree.type_key));
  }
  
  if(block_type->flags & E_TypeFlag_EditableChildren ||
     (e_key_match(row->eval.key, e_key_zero()) && row->eval.expr == &e_expr_nil))
  {
    info.expr_is_editable = 1;
  }
  
  if(!block_is_root)
  {
    if(block_type_kind == E_TypeKind_Set && (block_eval.space.kind == RD_EvalSpaceKind_MetaQuery ||
                                             block_eval.space.kind == RD_EvalSpaceKind_MetaCfg))
    {
      CFG_Node *parent_cfg = rd_cfg_from_eval_space(block_eval.space);
      info.group_cfg_parent = parent_cfg;
      String8 singular_name = rd_singular_from_code_name_plural(block_type->name);
      info.group_cfg_name = singular_name.size != 0 ? singular_name : block_type->name;
      if(info.group_cfg_name.size != 0 &&
         (block_type->expand.id_from_num == E_TYPE_EXPAND_ID_FROM_NUM_FUNCTION_NAME(cfgs_slice) ||
          block_type->expand.id_from_num == E_TYPE_EXPAND_ID_FROM_NUM_FUNCTION_NAME(environment)))
      {
        (void)parent_cfg;
        info.group_cfg_child = cfg_node_from_id(row->key.child_id);
      }
    }
  }
  
  info.renderer = wh_visualizer_from_name(row->block->viz_expand_rule->string);
  
  E_Type *maybe_table_type = block_type;
  for(;;)
  {
    if(maybe_table_type->kind == E_TypeKind_Lens &&
       str8_match(maybe_table_type->name, str8_lit("columns"), 0))
    {
      break;
    }
    else if(maybe_table_type->kind == E_TypeKind_Lens)
    {
      maybe_table_type = e_type_from_key(maybe_table_type->direct_type_key);
      continue;
    }
    else
    {
      break;
    }
  }
  
  CFG_Node *view = rd_cfg_from_view(uishell_regs()->view);
  
  if(block->parent != &ev_nil_block && maybe_table_type->kind == E_TypeKind_Lens &&
     str8_match(maybe_table_type->name, str8_lit("columns"), 0) && maybe_table_type->count >= 1)
  {
    U64 column_count = maybe_table_type->count;
    info.cell_style_key = push_str8f(arena, "table_%I64u_cols", column_count);
    CFG_Node *style = rd_cfg_setting_child(view, info.cell_style_key);
    CFG_Node *w_cfg = style->first;
    E_ParentKey(row->eval.key)
    {
      for(U64 idx = 0; idx < maybe_table_type->count; idx += 1)
      {
        E_Eval cell_eval = e_eval_from_expr(maybe_table_type->args[idx]);
        uishell_watch_cell_list_push_new(arena, &info.cells, UIShell_WatchCellKind_Eval, cell_eval,
                                         .default_pct = 1.f/maybe_table_type->count,
                                         .pct = uishell_watch_take_pct(&w_cfg));
      }
    }
    info.can_expand = 0;
  }
  else if(row->eval.space.kind == E_SpaceKind_FileSystem &&
          e_type_kind_from_key(row->eval.irtree.type_key) == E_TypeKind_Set)
  {
    E_Type *type = e_type_from_key(row->eval.irtree.type_key);
    uishell_watch_cell_list_push_new(arena, &info.cells, UIShell_WatchCellKind_Eval, row->eval,
                                     .flags = UIShell_WatchCellFlag_Expr|UIShell_WatchCellFlag_NoEval|UIShell_WatchCellFlag_Indented|UIShell_WatchCellFlag_Button|UIShell_WatchCellFlag_IsNonCode,
                                     .pct = 1.f);
    if(str8_match(type->name, str8_lit("file"), 0))
    {
      info.can_expand = 0;
    }
  }
  else if(cfg_node_child_from_string(view, str8_lit("autocomplete")) != &cfg_nil_node)
  {
    info.can_expand = 0;
    uishell_watch_cell_list_push_new(arena, &info.cells, UIShell_WatchCellKind_Eval, row->eval,
                                     .flags = UIShell_WatchCellFlag_Expr|UIShell_WatchCellFlag_NoEval|UIShell_WatchCellFlag_Button|UIShell_WatchCellFlag_Indented,
                                     .pct = 1.f);
  }
  else if(cfg_node_child_from_string(view, str8_lit("lister")) != &cfg_nil_node)
  {
    info.can_expand = 0;
    UIShell_WatchCellFlags extra_flags = UIShell_WatchCellFlag_Expr;
    if(e_type_kind_from_key(e_type_key_unwrap(row->eval.irtree.type_key, E_TypeUnwrapFlag_AllDecorative)) == E_TypeKind_Function)
    {
      extra_flags &= ~UIShell_WatchCellFlag_Expr;
    }
    if(row->eval.msgs.max_kind != E_MsgKind_Null)
    {
      extra_flags = UIShell_WatchCellFlag_Expr|UIShell_WatchCellFlag_NoEval;
    }
    uishell_watch_cell_list_push_new(arena, &info.cells, UIShell_WatchCellKind_Eval, row->eval,
                                     .flags = extra_flags|UIShell_WatchCellFlag_Button|UIShell_WatchCellFlag_Indented,
                                     .pct = 1.f);
  }
  else if(is_top_level && evalled_cfg != &cfg_nil_node)
  {
    CFG_Node *cfg = evalled_cfg;
    uishell_watch_cell_list_push_new(arena, &info.cells, UIShell_WatchCellKind_Eval, row->eval,
                                     .flags = UIShell_WatchCellFlag_Expr|UIShell_WatchCellFlag_NoEval|UIShell_WatchCellFlag_Button|UIShell_WatchCellFlag_Indented,
                                     .pct = 1.f);
    MD_NodePtrList schemas = cfg_schemas_from_name(scratch.arena, rd_state->cfg_schema_table, cfg->string);
    for(MD_NodePtrNode *n = schemas.first; n != 0; n = n->next)
    {
      MD_Node *schema = n->v;
      MD_Node *cmds_root = md_tag_from_string(schema, str8_lit("row_commands"), 0);
      for MD_EachNode(cmd, cmds_root->first)
      {
        B32 is_file_only = md_node_has_tag(cmd, str8_lit("file"), 0);
        B32 is_cmd_line_only = md_node_has_tag(cmd, str8_lit("cmd_line"), 0);
        if(is_file_only && e_eval_from_string(rd_expr_from_cfg(evalled_cfg)).space.kind != E_SpaceKind_File)
        {
          continue;
        }
        if(is_cmd_line_only)
        {
          B32 is_cmd_line = 0;
          CFG_Node *cmd_line = cfg_node_child_from_string(cfg_node_root(), str8_lit("command_line"));
          for(CFG_Node *p = evalled_cfg->parent; p != &cfg_nil_node; p = p->parent)
          {
            if(p == cmd_line)
            {
              is_cmd_line = 1;
              break;
            }
          }
          if(!is_cmd_line)
          {
            continue;
          }
        }
        String8 cmd_name = cmd->string;
        UIShell_AppCmdInfo cmd_info = uishell_app_cmd_info_from_string(cmd_name);
        if(cmd_info.string.size != 0)
        {
          uishell_watch_cell_list_push_new(arena, &info.cells, UIShell_WatchCellKind_Eval,
                                           e_eval_from_stringf("query:commands.%S", cmd_info.string),
                                           .flags = UIShell_WatchCellFlag_ActivateWithSingleClick|UIShell_WatchCellFlag_Button,
                                           .px = floor_f32(ui_top_font_size()*3.f));
        }
      }
    }
  }
  else if(row->eval.space.kind == RD_EvalSpaceKind_MetaQuery ||
          (row->eval.space.kind == RD_EvalSpaceKind_MetaCfg &&
           e_type_kind_from_key(e_type_key_unwrap(row->eval.irtree.type_key, E_TypeUnwrapFlag_Meta)) == E_TypeKind_Set))
  {
    uishell_watch_cell_list_push_new(arena, &info.cells, UIShell_WatchCellKind_Eval, row->eval,
                                     .flags = UIShell_WatchCellFlag_Expr|UIShell_WatchCellFlag_NoEval|UIShell_WatchCellFlag_Indented,
                                     .pct = 1.f);
  }
  else if(row->eval.space.kind == RD_EvalSpaceKind_MetaCmd)
  {
    E_Type *type = e_type_from_key(row->eval.irtree.type_key);
    UIShell_WatchCellFlags flags = UIShell_WatchCellFlag_Expr|UIShell_WatchCellFlag_NoEval|UIShell_WatchCellFlag_Indented;
    if(type->kind != E_TypeKind_Set)
    {
      flags |= UIShell_WatchCellFlag_Button|UIShell_WatchCellFlag_ActivateWithSingleClick;
    }
    uishell_watch_cell_list_push_new(arena, &info.cells, UIShell_WatchCellKind_Eval, row->eval, .flags = flags, .pct = 1.f);
  }
  else if(info.renderer != &wh_nil_renderer)
  {
    uishell_watch_cell_list_push_new(arena, &info.cells, UIShell_WatchCellKind_ViewUI, row->eval, .pct = 1.f);
  }
  else if(row->eval.expr == &e_expr_nil && info.group_cfg_name.size != 0 && info.group_cfg_child == &cfg_nil_node)
  {
    uishell_watch_cell_list_push_new(arena, &info.cells, UIShell_WatchCellKind_Eval, row->eval,
                                     .flags = UIShell_WatchCellFlag_Expr|UIShell_WatchCellFlag_NoEval|UIShell_WatchCellFlag_Indented,
                                     .pct = 1.f);
  }
  else if(info.group_cfg_child == &cfg_nil_node &&
          e_type_kind_from_key(e_type_key_unwrap(row->eval.irtree.type_key, E_TypeUnwrapFlag_AllDecorative)) == E_TypeKind_Bool &&
          (row->eval.space.kind == RD_EvalSpaceKind_MetaCfg ||
           row->eval.space.kind == RD_EvalSpaceKind_MetaCmd))
  {
    uishell_watch_cell_list_push_new(arena, &info.cells, UIShell_WatchCellKind_Eval, row->eval,
                                     .flags = UIShell_WatchCellFlag_Expr|UIShell_WatchCellFlag_Indented,
                                     .pct = 1.f);
  }
  else
  {
    if(row->eval.space.kind == RD_EvalSpaceKind_MetaCfg ||
       row->eval.space.kind == RD_EvalSpaceKind_MetaCmd ||
       row->eval.space.kind == E_SpaceKind_File)
    {
      E_TypeKey substantive_row_eval_type = e_type_key_unwrap(row->eval.irtree.type_key, E_TypeUnwrapFlag_Meta);
      if(e_type_kind_from_key(substantive_row_eval_type) == E_TypeKind_Array &&
         e_type_kind_from_key(e_type_key_direct(substantive_row_eval_type)) == E_TypeKind_U8)
      {
        info.can_expand = 0;
      }
    }
    info.cell_style_key = str8_lit("normal");
    CFG_Node *style = rd_cfg_setting_child(view, info.cell_style_key);
    CFG_Node *w_cfg = style->first;
    uishell_watch_cell_list_push_new(arena, &info.cells, UIShell_WatchCellKind_Eval, row->eval,
                                     .flags = UIShell_WatchCellFlag_Expr|UIShell_WatchCellFlag_NoEval|UIShell_WatchCellFlag_Indented,
                                     .default_pct = 0.35f,
                                     .pct = uishell_watch_take_pct(&w_cfg));
    uishell_watch_cell_list_push_new(arena, &info.cells, UIShell_WatchCellKind_Eval, row->eval,
                                     .default_pct = 0.65f,
                                     .pct = uishell_watch_take_pct(&w_cfg));
  }
  
  if(abs_f32(info.cells.pct_sum - 1.f) > 0.01f)
  {
    F32 sum = info.cells.pct_sum;
    if(sum <= 0)
    {
      sum = 1.f;
    }
    for(UIShell_WatchCell *c = info.cells.first; c != 0; c = c->next)
    {
      c->pct /= sum;
    }
  }
  
  scratch_end(scratch);
  return info;
}

internal MD_Node *
uishell_runtime_setting_schema(Arena *arena, E_Space space)
{
  MD_Node *result = &md_nil_node;
  if(space.kind == RD_EvalSpaceKind_MetaCfg && space.u64s[1] != 0)
  {
    CFG_Node *cfg = rd_cfg_from_eval_space(space);
    MD_NodePtrList schemas = cfg_schemas_from_name(arena, rd_state->cfg_schema_table, cfg->string);
    for(MD_NodePtrNode *n = schemas.first; n != 0; n = n->next)
    {
      MD_Node *child = md_child_from_string(n->v, e_string_from_id(space.u64s[1]), 0);
      // Runtime value and action are separate rows. If both tags are supplied,
      // the renderer deliberately gives the read-only value precedence.
      if(md_node_has_tag(child, str8_lit("runtime_value"), 0) ||
         md_node_has_tag(child, str8_lit("runtime_action"), 0))
      {
        result = child;
        break;
      }
    }
  }
  return result;
}

internal UIShell_WatchRowCellInfo
uishell_info_from_watch_row_cell(Arena *arena, EV_Row *row, EV_StringFlags string_flags, UIShell_WatchRowInfo *row_info, UIShell_WatchCell *cell, FNT_Tag font, F32 font_size, F32 max_size_px)
{
  Temp scratch = scratch_begin(&arena, 1);
  UIShell_WatchRowCellInfo result =
  {
    .flags = cell->flags,
    .renderer = &wh_nil_renderer,
    .cfg = &cfg_nil_node,
  };
  
  E_Type *block_type = e_type_from_key(row->block->eval.irtree.type_key);
  E_Type *cell_type = e_type_from_key(cell->eval.irtree.type_key);
  MD_NodePtrList cell_schemas = cfg_schemas_from_name(scratch.arena, rd_state->cfg_schema_table, cell_type->name);
  if(cell->eval.space.u64s[1] == 0 && cell_schemas.count != 0)
  {
    result.cfg = rd_cfg_from_eval_space(cell->eval.space);
  }
  result.cmd_name = rd_cmd_name_from_eval(cell->eval);
  result.file_path = rd_file_path_from_eval(arena, cell->eval);
  for(E_Type *type = cell_type; type->kind == E_TypeKind_Lens; type = e_type_from_key(type->direct_type_key))
  {
    WH_Renderer *renderer = wh_visualizer_from_name(type->name);
    if(renderer != &wh_nil_renderer)
    {
      result.renderer = renderer;
      break;
    }
  }
  for(E_Type *type = cell_type; type->kind != E_TypeKind_Null; type = e_type_from_key(type->direct_type_key))
  {
    if(type->kind == E_TypeKind_MetaDescription)
    {
      result.description = type->name;
      break;
    }
  }
  
  if(cell->kind == UIShell_WatchCellKind_Eval)
  {
    if(cell->flags & UIShell_WatchCellFlag_Expr && cell->flags & UIShell_WatchCellFlag_NoEval)
    {
      if(row_info->expr_is_editable)
      {
        result.flags |= UIShell_WatchCellFlag_CanEdit;
      }
    }
    else if(ev_type_key_is_editable(cell->eval.irtree.type_key) && cell->eval.irtree.mode == E_Mode_Offset)
    {
      result.flags |= UIShell_WatchCellFlag_CanEdit;
    }
  }
  
  if(cell->eval.msgs.max_kind > E_MsgKind_Null && !(cell->flags & UIShell_WatchCellFlag_NoEval))
  {
    RD_Font(RD_FontSlot_Main)
    {
      DR_FStrParams params = {rd_font_from_slot(RD_FontSlot_Main), rd_raster_flags_from_slot(RD_FontSlot_Main), ui_color_from_name(str8_lit("text")), ui_top_font_size()};
      UI_TagF("weak")
      {
        dr_fstrs_push_new(arena, &result.expr_fstrs, &params,
                          rd_icon_kind_text_table[RD_IconKind_WarningBig],
                          .font = rd_font_from_slot(RD_FontSlot_Icons),
                          .raster_flags = rd_raster_flags_from_slot(RD_FontSlot_Icons),
                          .color = ui_color_from_name(str8_lit("text")));
        dr_fstrs_push_new(arena, &result.expr_fstrs, &params, str8_lit("  "));
        for(E_Msg *msg = cell->eval.msgs.first; msg != 0; msg = msg->next)
        {
          DR_FStrList msg_fstrs = rd_fstrs_from_rich_string(arena, msg->text);
          dr_fstrs_concat_in_place(&result.expr_fstrs, &msg_fstrs);
          if(msg->next)
          {
            dr_fstrs_push_new(arena, &result.expr_fstrs, &params, str8_lit(" "));
          }
        }
      }
    }
  }
  else if(result.cfg != &cfg_nil_node)
  {
    result.expr_fstrs = rd_title_fstrs_from_cfg(arena, result.cfg, 0);
    result.flags |= UIShell_WatchCellFlag_Button;
  }
  else if(result.cmd_name.size != 0)
  {
    if(cell->px != 0)
    {
      DR_FStrParams params = {rd_font_from_slot(RD_FontSlot_Main), rd_raster_flags_from_slot(RD_FontSlot_Main), ui_color_from_name(str8_lit("text")), ui_top_font_size()};
      DR_FStrList fstrs = {0};
      UI_TagF("weak")
      {
        dr_fstrs_push_new(arena, &fstrs, &params,
                          rd_icon_kind_text_table[rd_icon_kind_from_code_name(result.cmd_name)],
                          .font = rd_font_from_slot(RD_FontSlot_Icons),
                          .raster_flags = rd_raster_flags_from_slot(RD_FontSlot_Icons),
                          .color = ui_color_from_name(str8_lit("text")));
      }
      result.expr_fstrs = fstrs;
    }
    else
    {
      result.expr_fstrs = rd_title_fstrs_from_code_name(arena, result.cmd_name);
    }
    result.flags |= UIShell_WatchCellFlag_Button;
  }
  else if(result.file_path.size != 0)
  {
    B32 need_folder = !str8_match(row_info->group_cfg_name, str8_lit("folder"), 0);
    result.expr_fstrs = rd_title_fstrs_from_file_path(arena, result.file_path, need_folder);
    result.flags |= UIShell_WatchCellFlag_Button;
  }
  else
  {
    DR_FStrList expr_fstrs = {0};
    if(cell->flags & UIShell_WatchCellFlag_Expr)
    {
      B32 is_non_code = 0;
      String8 expr_string = {0};
      for(E_Type *t = e_type_from_key(cell->eval.irtree.type_key); t != &e_type_nil; t = e_type_from_key(t->direct_type_key))
      {
        if(t->kind == E_TypeKind_MetaDisplayName)
        {
          is_non_code = 1;
          expr_string = t->name;
          break;
        }
      }
      if(expr_string.size == 0)
      {
        expr_string = cell->eval.string;
        if(!e_key_match(cell->eval.parent_key, e_key_zero()) &&
           !(block_type->flags & E_TypeFlag_EditableChildren) &&
           cell->eval.msgs.max_kind == E_MsgKind_Null)
        {
          E_Expr *notable_expr = cell->eval.expr;
          for(B32 good = 0; !good;)
          {
            switch(notable_expr->kind)
            {
              default:{good = 1;}break;
              case E_ExprKind_Address:
              case E_ExprKind_Deref:
              case E_ExprKind_Cast:{notable_expr = notable_expr->last;}break;
              case E_ExprKind_Ref:{notable_expr = notable_expr->ref;}break;
            }
          }
          switch(notable_expr->kind)
          {
            default:{}break;
            case E_ExprKind_ArrayIndex:
            {
              expr_string = push_str8f(arena, "[%S]", e_string_from_expr(arena, notable_expr->last, str8_zero()));
            }break;
            case E_ExprKind_MemberAccess:
            {
              String8 member_name = notable_expr->first->next->string;
              String8 fancy_name = {0};
              if(cell->eval.space.kind == RD_EvalSpaceKind_MetaCfg ||
                 cell->eval.space.kind == E_SpaceKind_File ||
                 cell->eval.space.kind == E_SpaceKind_FileSystem)
              {
                fancy_name = rd_display_from_code_name(member_name);
              }
              if(fancy_name.size != 0)
              {
                is_non_code = 1;
                expr_string = fancy_name;
              }
              else if(member_name.size != 0)
              {
                expr_string = push_str8f(arena, ".%S", member_name);
              }
            }break;
          }
        }
      }
      if(is_non_code)
      {
        DR_FStrParams params = {rd_font_from_slot(RD_FontSlot_Main), rd_raster_flags_from_slot(RD_FontSlot_Main), ui_color_from_name(str8_lit("text")), font_size, 0, 0};
        dr_fstrs_push_new(arena, &expr_fstrs, &params, expr_string);
      }
      else
      {
        expr_fstrs = rd_fstrs_from_code_string(arena, 1, 0, ui_color_from_name(str8_lit("text")), expr_string);
      }
    }
    
    DR_FStrList eval_fstrs = {0};
    if(!(cell->flags & UIShell_WatchCellFlag_NoEval))
    {
      EV_StringParams string_params = {string_flags, 10};
      if(cell->eval.space.kind == RD_EvalSpaceKind_MetaCfg)
      {
        string_params.flags |= EV_StringFlag_DisableStringQuotes|EV_StringFlag_DisableAddresses;
      }
      B32 is_code = 1;
      {
        E_Type *type = e_type_from_key(e_type_key_unwrap(cell->eval.irtree.type_key, E_TypeUnwrapFlag_Meta));
        if(type->flags & (E_TypeFlag_IsPlainText|E_TypeFlag_IsPathText))
        {
          is_code = 0;
        }
      }
      String8 string = rd_value_string_from_eval(arena, rd_view_query_input(), &string_params, font, font_size, max_size_px, cell->eval);
      if(is_code)
      {
        eval_fstrs = rd_fstrs_from_code_string(arena, 1, 0, ui_color_from_name(str8_lit("text")), string);
      }
      else UI_TagF("weak")
      {
        DR_FStrParams params = {rd_font_from_slot(RD_FontSlot_Main), rd_raster_flags_from_slot(RD_FontSlot_Main), ui_color_from_name(str8_lit("text")), font_size, 0, 0};
        dr_fstrs_push_new(arena, &eval_fstrs, &params, string);
        result.flags |= UIShell_WatchCellFlag_IsNonCode;
      }
    }
    
    if(cell->flags & UIShell_WatchCellFlag_NoEval)
    {
      result.eval_fstrs = expr_fstrs;
    }
    else
    {
      result.expr_fstrs = expr_fstrs;
      result.eval_fstrs = eval_fstrs;
    }
  }
  
  if(cell->eval.space.kind == RD_EvalSpaceKind_MetaTheme)
  {
    String8 name = e_string_from_id(cell->eval.value.u64);
    DR_FStrParams params = {rd_font_from_slot(RD_FontSlot_Main), rd_raster_flags_from_slot(RD_FontSlot_Main), ui_color_from_name(str8_lit("text")), ui_top_font_size()};
    DR_FStrList fstrs = {0};
    UI_TagF("weak")
    {
      dr_fstrs_push_new(arena, &fstrs, &params,
                        rd_icon_kind_text_table[RD_IconKind_Palette],
                        .font = rd_font_from_slot(RD_FontSlot_Icons),
                        .raster_flags = rd_raster_flags_from_slot(RD_FontSlot_Icons),
                        .color = ui_color_from_name(str8_lit("text")));
    }
    dr_fstrs_push_new(arena, &fstrs, &params, str8_lit("  "));
    dr_fstrs_push_new(arena, &fstrs, &params, name);
    result.eval_fstrs = fstrs;
  }
  
  scratch_end(scratch);
  return result;
}

internal void
uishell_watch_complete_or_activate(E_Eval eval, String8 cmd_name)
{
  Temp scratch = scratch_begin(0, 0);
  if(cmd_name.size != 0)
  {
    switch(eval.space.kind)
    {
      default:
      {
        String8 string = e_string_from_expr(scratch.arena, eval.expr, str8_zero());
        UIShell_RegsScope(.string = string)
        {
          uishell_cmd("complete_query");
        }
      }break;
      case E_SpaceKind_File:
      case E_SpaceKind_FileSystem:
      {
        E_Type *type = e_type_from_key(eval.irtree.type_key);
        String8 file = rd_file_path_from_eval(scratch.arena, eval);
        if(str8_match(type->name, str8_lit("folder"), 0))
        {
          String8 new_input_string = push_str8f(scratch.arena, "%S/", file);
          UIShell_RegsScope(.string = new_input_string)
          {
            uishell_cmd("update_query");
          }
        }
        else
        {
          UIShell_RegsScope(.file_path = file)
          {
            uishell_cmd("complete_query");
          }
        }
      }break;
      case RD_EvalSpaceKind_MetaCfg:
      {
        CFG_Node *cfg = rd_cfg_from_eval_space(eval.space);
        UIShell_RegsScope(.cfg = cfg->id)
        {
          uishell_cmd("complete_query");
        }
      }break;
      case RD_EvalSpaceKind_MetaCmd:
      {
        String8 selected_cmd_name = rd_cmd_name_from_eval(eval);
        UIShell_RegsScope(.cmd_name = selected_cmd_name)
        {
          uishell_cmd("complete_query");
        }
      }break;
      case RD_EvalSpaceKind_MetaTheme:
      {
        String8 name = e_string_from_id(eval.value.u64);
        UIShell_RegsScope(.string = name)
        {
          uishell_cmd("complete_query");
        }
      }break;
    }
  }
  else
  {
    B32 did_cmd = 1;
    switch(eval.space.kind)
    {
      default:
      {
        String8 expr = e_full_expr_string_from_key(scratch.arena, eval.key);
        UIShell_RegsScope(.expr = expr, .do_implicit_root = 0)
        {
          uishell_cmd("push_query");
        }
      }break;
      case E_SpaceKind_File:
      case E_SpaceKind_FileSystem:
      {
        String8 file = rd_file_path_from_eval(scratch.arena, eval);
        UIShell_RegsScope(.file_path = file)
        {
          uishell_cmd("open");
        }
      }break;
      case RD_EvalSpaceKind_MetaCfg:
      {
        CFG_Node *cfg = rd_cfg_from_eval_space(eval.space);
        if(str8_match(cfg->string, str8_lit("recent_project"), 0))
        {
          UIShell_RegsScope(.cfg = cfg->id)
          {
            uishell_cmd("open_recent_project");
          }
        }
        else if(e_type_kind_from_key(e_type_key_unwrap(eval.irtree.type_key, E_TypeUnwrapFlag_AllDecorative)) == E_TypeKind_Set)
        {
          String8 expr = e_full_expr_string_from_key(scratch.arena, eval.key);
          UIShell_RegsScope(.expr = expr, .do_implicit_root = 0)
          {
            uishell_cmd("push_query");
          }
        }
        else
        {
          did_cmd = 0;
        }
      }break;
      case RD_EvalSpaceKind_MetaQuery:
      {
        String8 expr = e_full_expr_string_from_key(scratch.arena, eval.key);
        UIShell_RegsScope(.expr = expr, .do_implicit_root = 0)
        {
          uishell_cmd("push_query");
        }
      }break;
      case RD_EvalSpaceKind_MetaCmd:
      {
        String8 selected_cmd_name = rd_cmd_name_from_eval(eval);
        UIShell_RegsScope(.cmd_name = selected_cmd_name)
        {
          // A palette is a temporary lister view. Run view-scoped actions on
          // the view which opened it, as complete_query does for queried commands.
          CFG_Node *view = rd_cfg_from_view(uishell_regs()->view);
          RD_WindowState *ws = rd_window_state_from_cfg(cfg_node_from_id(uishell_regs()->window));
          if(cfg_node_child_from_string(view, str8_lit("lister")) != &cfg_nil_node && ws->query_regs != 0)
          {
            uishell_regs()->view = ws->query_regs->view;
          }
          uishell_cmd("run_command");
        }
      }break;
    }
    if(did_cmd)
    {
      uishell_cmd("complete_query");
    }
  }
  scratch_end(scratch);
}


WH_VIEW_UI_FUNCTION_DEF(watch)
{
  Rng2F32 rect = ctx->rect;
  Temp scratch = scratch_begin(0, 0);
  RD_Font(RD_FontSlot_Code)
  {
    CFG_Node *view = rd_cfg_from_view(uishell_regs()->view);
    RD_ViewState *vs = rd_view_state_from_view(rd_view_address_from_cfg(view), 0);
    String8 expr_string = rd_expr_from_cfg(view);
    if(expr_string.size == 0)
    {
      expr_string = str8_lit("query:views");
    }
    E_Eval eval = e_eval_from_string(expr_string);
    UIShell_WatchViewState *wv = wh_view_state(ctx, UIShell_WatchViewState);
    UI_ScrollPt2 scroll_pos = rd_view_scroll_pos();
    B32 is_first_frame = 0;
    if(wv->initialized == 0)
    {
      is_first_frame = 1;
      wv->initialized = 1;
      wv->filter_arena = rd_push_view_arena();
      wv->text_edit_arena = rd_push_view_arena();
    }
    
    EV_View *eval_view = rd_view_eval_view();
    F32 row_height_px = ui_top_px_height();
    S64 num_possible_visible_rows = (S64)(dim_2f32(rect).y/row_height_px);
    F32 row_string_max_size_px = dim_2f32(rect).x;
    EV_StringFlags string_flags = EV_StringFlag_ReadOnlyDisplayRules|rd_state->eval_viz_base_string_flags;
    String8 filter = rd_view_query_input();
    B32 implicit_root = (cfg_node_child_from_string(view, str8_lit("explicit_root")) == &cfg_nil_node);
    B32 prefer_single_click_to_activate = (cfg_node_child_from_string(view, str8_lit("activate_with_single_click")) != &cfg_nil_node);
    B32 is_lister = (cfg_node_child_from_string(view, str8_lit("lister")) != &cfg_nil_node);
    B32 is_autocomplete = (cfg_node_child_from_string(view, str8_lit("autocomplete")) != &cfg_nil_node);
    
    if(!str8_match(filter, wv->last_filter, 0))
    {
      MemoryZeroStruct(&wv->cursor);
      MemoryZeroStruct(&wv->mark);
      MemoryZeroStruct(&wv->next_cursor);
      MemoryZeroStruct(&wv->next_mark);
      arena_clear(wv->filter_arena);
      wv->last_filter = push_str8_copy(wv->filter_arena, filter);
    }
    
    EV_BlockTree block_tree = {0};
    EV_BlockRangeList block_ranges = {0};
    UI_ScrollListRowBlockArray row_blocks = {0};
    Vec2S64 cursor_tbl = {0};
    Vec2S64 mark_tbl = {0};
    Rng2S64 selection_tbl = {0};
    Rng2S64 cursor_tbl_range = {0};
    
    UI_Focus(UI_FocusKind_On)
    {
      B32 state_dirty = 1;
      B32 snap_to_cursor = 0;
      B32 cursor_dirty__tbl = 0;
      for(UI_Event *event = 0;;)
      {
        if(state_dirty)
        {
          eval = e_eval_from_string(eval.string);
          MemoryZeroStruct(&block_tree);
          MemoryZeroStruct(&block_ranges);
          if(implicit_root || is_first_frame)
          {
            ev_key_set_expansion(eval_view, ev_key_root(), ev_key_make(ev_hash_from_key(ev_key_root()), 1), 1);
          }
          block_tree = ev_block_tree_from_eval(scratch.arena, eval_view, filter, eval);
          block_ranges = ev_block_range_list_from_tree(scratch.arena, &block_tree);
          if(implicit_root && block_ranges.first != 0)
          {
            block_ranges.count -= 1;
            block_ranges.first = block_ranges.first->next;
          }
          state_dirty = 0;
        }
        
        UI_ScrollListRowBlockChunkList row_block_chunks = {0};
        for(EV_BlockRangeNode *n = block_ranges.first; n != 0; n = n->next)
        {
          UI_ScrollListRowBlock block = {0};
          block.row_count = dim_1u64(n->v.range);
          block.item_count = n->v.block->viz_expand_info.single_item ? 1 : dim_1u64(n->v.range);
          ui_scroll_list_row_block_chunk_list_push(scratch.arena, &row_block_chunks, 256, &block);
        }
        row_blocks = ui_scroll_list_row_block_array_from_chunk_list(scratch.arena, &row_block_chunks);
        
        if(cursor_dirty__tbl)
        {
          cursor_dirty__tbl = 0;
          struct { UIShell_WatchPt *pt_state; Vec2S64 pt_tbl; } points[] =
          {
            {&wv->cursor, cursor_tbl},
            {&wv->mark, mark_tbl},
          };
          for(U64 point_idx = 0; point_idx < ArrayCount(points); point_idx += 1)
          {
            EV_Key last_key = points[point_idx].pt_state->key;
            EV_Key last_parent_key = points[point_idx].pt_state->parent_key;
            points[point_idx].pt_state[0] = uishell_watch_pt_from_tbl(&block_ranges, points[point_idx].pt_tbl);
            if(ev_key_match(ev_key_zero(), points[point_idx].pt_state->key) && points[point_idx].pt_tbl.y != 0)
            {
              points[point_idx].pt_state->key = last_parent_key;
              EV_ExpandNode *node = ev_expand_node_from_key(eval_view, last_parent_key);
              for(EV_ExpandNode *n = node; n != 0; n = n->parent)
              {
                points[point_idx].pt_state->key = n->key;
                if(n->expanded == 0)
                {
                  break;
                }
              }
            }
            if(point_idx == 0 &&
               (!ev_key_match(wv->cursor.key, last_key) ||
                !ev_key_match(wv->cursor.parent_key, last_parent_key)))
            {
              wv->text_editing = 0;
            }
          }
          wv->next_cursor = wv->cursor;
          wv->next_mark = wv->mark;
        }
        
        cursor_tbl = uishell_tbl_from_watch_pt(&block_ranges, wv->cursor);
        mark_tbl = uishell_tbl_from_watch_pt(&block_ranges, wv->mark);
        Rng1S64 cursor_x_range = {0};
        {
          EV_Row *row = ev_row_from_num(scratch.arena, eval_view, &block_ranges, mark_tbl.y);
          UIShell_WatchRowInfo row_info = uishell_watch_row_info_from_row(scratch.arena, row);
          cursor_x_range = r1s64(0, (S64)row_info.cells.count-1);
        }
        cursor_tbl_range = r2s64(v2s64(cursor_x_range.min, 0),
                                 v2s64(cursor_x_range.max, (S64)Max(block_tree.total_item_count - !!implicit_root, 0)));
        for EachEnumVal(Axis2, axis)
        {
          cursor_tbl.v[axis] = clamp_1s64(r1s64(cursor_tbl_range.min.v[axis], cursor_tbl_range.max.v[axis]), cursor_tbl.v[axis]);
          mark_tbl.v[axis] = clamp_1s64(r1s64(cursor_tbl_range.min.v[axis], cursor_tbl_range.max.v[axis]), mark_tbl.v[axis]);
        }
        selection_tbl = r2s64p(Min(cursor_tbl.x, mark_tbl.x), Min(cursor_tbl.y, mark_tbl.y),
                               Max(cursor_tbl.x, mark_tbl.x), Max(cursor_tbl.y, mark_tbl.y));
        
        if(snap_to_cursor)
        {
          Rng1S64 global_vnum_range = r1s64(1, block_tree.total_row_count+1);
          if(contains_1s64(global_vnum_range, cursor_tbl.y))
          {
            UI_ScrollPt *scroll_pt = &scroll_pos.y;
            Rng1S64 visible_row_num_range = r1s64(scroll_pt->idx + 1,
                                                  scroll_pt->idx + 1 + num_possible_visible_rows);
            Rng1S64 cursor_visibility_row_num_range = {0};
            cursor_visibility_row_num_range.min = ev_vnum_from_num(&block_ranges, cursor_tbl.y) - 1;
            cursor_visibility_row_num_range.max = cursor_visibility_row_num_range.min + 3;
            S64 min_delta = Min(0, cursor_visibility_row_num_range.min-visible_row_num_range.min);
            S64 max_delta = Max(0, cursor_visibility_row_num_range.max-visible_row_num_range.max);
            S64 new_num = (S64)scroll_pt->idx + 1 + min_delta + max_delta;
            new_num = clamp_1s64(global_vnum_range, new_num);
            if(new_num > 0)
            {
              ui_scroll_pt_target_idx(scroll_pt, (U64)(new_num - 1));
            }
          }
        }
        
        B32 cursor_rugpull = 0;
        if(!uishell_watch_pt_match(wv->cursor, wv->next_cursor))
        {
          cursor_rugpull = 1;
          wv->cursor = wv->next_cursor;
          wv->mark = wv->next_mark;
        }
        
        B32 next_event_good = ui_next_event(&event);
        if(!cursor_rugpull && (!next_event_good || !ui_is_focus_active()))
        {
          break;
        }
        UI_Event dummy_evt = zero_struct;
        UI_Event *evt = next_event_good ? event : &dummy_evt;
        B32 taken = 0;
        
        if(evt->kind == UI_EventKind_Press &&
           evt->slot == UI_EventActionSlot_Accept &&
           selection_tbl.min.y == selection_tbl.max.y &&
           is_lister)
        {
          EV_Row *row = (selection_tbl.min.y == 0 && selection_tbl.max.y == 0
                         ? ev_row_from_num(scratch.arena, eval_view, &block_ranges, 1)
                         : ev_row_from_num(scratch.arena, eval_view, &block_ranges, selection_tbl.min.y));
          if(row->eval.expr != &e_expr_nil)
          {
            taken = 1;
            uishell_watch_complete_or_activate(row->eval, rd_view_query_cmd());
          }
        }
        
        if(!wv->text_editing &&
           (evt->kind == UI_EventKind_Text ||
            evt->flags & UI_EventFlag_Paste ||
            (evt->kind == UI_EventKind_Press && evt->slot == UI_EventActionSlot_Edit)) &&
           selection_tbl.min.x == selection_tbl.max.x &&
           (selection_tbl.min.y != 0 || selection_tbl.max.y != 0))
        {
          Vec2S64 selection_dim = dim_2s64(selection_tbl);
          arena_clear(wv->text_edit_arena);
          wv->text_edit_state_slots_count = u64_up_to_pow2(selection_dim.y+1);
          wv->text_edit_state_slots_count = Max(wv->text_edit_state_slots_count, 64);
          wv->text_edit_state_slots = push_array(wv->text_edit_arena, UIShell_WatchViewTextEditState*, wv->text_edit_state_slots_count);
          EV_WindowedRowList rows = ev_rows_from_num_range(scratch.arena, eval_view, &block_ranges, r1u64(selection_tbl.min.y, selection_tbl.max.y+1));
          EV_WindowedRowNode *row_node = rows.first;
          B32 any_edits_started = 0;
          for(S64 y = selection_tbl.min.y; row_node != 0 && y <= selection_tbl.max.y; y += 1, row_node = row_node->next)
          {
            EV_Row *row = &row_node->row;
            UIShell_WatchRowInfo row_info = uishell_watch_row_info_from_row(scratch.arena, row);
            S64 cell_x = 0;
            for(UIShell_WatchCell *cell = row_info.cells.first; cell != 0; cell = cell->next, cell_x += 1)
            {
              if(cell_x < selection_tbl.min.x || selection_tbl.max.x < cell_x)
              {
                continue;
              }
              UIShell_WatchRowCellInfo cell_info = uishell_info_from_watch_row_cell(scratch.arena, row, string_flags & (~EV_StringFlag_ReadOnlyDisplayRules), &row_info, cell, ui_top_font(), ui_top_font_size(), row_string_max_size_px);
              if(cell_info.flags & UIShell_WatchCellFlag_CanEdit)
              {
                any_edits_started = 1;
                String8 string = (cell_info.flags & UIShell_WatchCellFlag_NoEval) ? cell->eval.string : dr_string_from_fstrs(scratch.arena, &cell_info.eval_fstrs);
                string.size = Min(string.size, sizeof(wv->dummy_text_edit_state.input_buffer));
                UIShell_WatchPt pt = {row->block->key, row->key, uishell_id_from_watch_cell(cell)};
                U64 slot_idx = ev_hash_from_key(pt.key)%wv->text_edit_state_slots_count;
                UIShell_WatchViewTextEditState *edit_state = push_array(wv->text_edit_arena, UIShell_WatchViewTextEditState, 1);
                SLLStackPush_N(wv->text_edit_state_slots[slot_idx], edit_state, pt_hash_next);
                edit_state->pt = pt;
                edit_state->cursor = txt_pt(1, string.size+1);
                edit_state->mark = txt_pt(1, 1);
                edit_state->input_size = string.size;
                MemoryCopy(edit_state->input_buffer, string.str, string.size);
                edit_state->initial_size = string.size;
                MemoryCopy(edit_state->initial_buffer, string.str, string.size);
              }
            }
          }
          wv->text_editing = any_edits_started;
        }
        
        if(wv->text_editing)
        {
          B32 editing_complete = ((evt->kind == UI_EventKind_Press && (evt->slot == UI_EventActionSlot_Cancel || evt->slot == UI_EventActionSlot_Accept)) ||
                                  (evt->kind == UI_EventKind_Navigate && evt->delta_2s32.y != 0) ||
                                  cursor_rugpull);
          rd_state->text_edit_mode = 1;
          if(editing_complete ||
             ((evt->kind == UI_EventKind_Edit ||
               evt->kind == UI_EventKind_Navigate ||
               evt->kind == UI_EventKind_Text) &&
              evt->delta_2s32.y == 0))
          {
            taken = 1;
            EV_WindowedRowList rows = ev_rows_from_num_range(scratch.arena, eval_view, &block_ranges, r1u64(selection_tbl.min.y, selection_tbl.max.y+1));
            EV_WindowedRowNode *row_node = rows.first;
            for(S64 y = selection_tbl.min.y; row_node != 0 && y <= selection_tbl.max.y; y += 1, row_node = row_node->next)
            {
              EV_Row *row = &row_node->row;
              UIShell_WatchRowInfo row_info = uishell_watch_row_info_from_row(scratch.arena, row);
              S64 cell_x = 0;
              for(UIShell_WatchCell *cell = row_info.cells.first; cell != 0; cell = cell->next, cell_x += 1)
              {
                if(cell_x < selection_tbl.min.x || selection_tbl.max.x < cell_x)
                {
                  continue;
                }
                UIShell_WatchPt pt = {row->block->key, row->key, uishell_id_from_watch_cell(cell)};
                UIShell_WatchViewTextEditState *edit_state = uishell_watch_view_text_edit_state_from_pt(wv, pt);
                String8 string = str8(edit_state->input_buffer, edit_state->input_size);
                UI_TxtOp op = ui_single_line_txt_op_from_event(scratch.arena, evt, string, edit_state->cursor, edit_state->mark);
                if(op.flags & UI_TxtOpFlag_Copy && selection_tbl.min.x == selection_tbl.max.x && selection_tbl.min.y == selection_tbl.max.y)
                {
                  wm_set_clipboard_text(op.copy);
                }
                if(editing_complete && evt->slot == UI_EventActionSlot_Cancel)
                {
                  string = str8(edit_state->initial_buffer, edit_state->initial_size);
                }
                String8 new_string = string;
                if(!txt_pt_match(op.range.min, op.range.max) || op.replace.size != 0)
                {
                  new_string = ui_push_string_replace_range(scratch.arena, string, r1s64(op.range.min.column, op.range.max.column), op.replace);
                }
                new_string.size = Min(new_string.size, sizeof(edit_state->input_buffer));
                MemoryCopy(edit_state->input_buffer, new_string.str, new_string.size);
                edit_state->input_size = new_string.size;
                edit_state->cursor = op.cursor;
                edit_state->mark = op.mark;
                
                if(cell->kind == UIShell_WatchCellKind_Eval)
                {
                  if(cell->flags & UIShell_WatchCellFlag_Expr && cell->flags & UIShell_WatchCellFlag_NoEval)
                  {
                    CFG_Node *cfg = row_info.group_cfg_child;
                    String8 child_key = {0};
                    if(cfg == &cfg_nil_node && editing_complete && new_string.size != 0)
                    {
                      CFG_Node *new_cfg_parent = row_info.group_cfg_parent;
                      if(new_cfg_parent != &cfg_nil_node)
                      {
                        child_key = str8_zero();
                      }
                      if(new_cfg_parent == &cfg_nil_node)
                      {
                        CFG_NodePtrList all_cfgs = cfg_node_top_level_list_from_string(scratch.arena, row_info.group_cfg_name);
                        new_cfg_parent = cfg_node_ptr_list_last(&all_cfgs)->parent;
                      }
                      if(new_cfg_parent == &cfg_nil_node)
                      {
                        new_cfg_parent = cfg_node_child_from_string(cfg_node_root(), str8_lit("project"));
                      }
                      cfg = cfg_node_new(rd_state->cfg, new_cfg_parent, row_info.group_cfg_name);
                      state_dirty = 1;
                      snap_to_cursor = 1;
                    }
                    if(cfg != &cfg_nil_node)
                    {
                      CFG_Node *expr = child_key.size != 0 ? cfg_node_child_from_string_or_alloc(rd_state->cfg, cfg, child_key) : cfg;
                      cfg_node_new_replace(rd_state->cfg, expr, new_string);
                    }
                  }
                  else
                  {
                    B32 should_commit_asap = editing_complete;
                    if(cell->eval.space.kind == RD_EvalSpaceKind_MetaCfg)
                    {
                      should_commit_asap = editing_complete || uishell_setting_applies_while_typing(cell->eval, new_string);
                    }
                    else if(evt->slot != UI_EventActionSlot_Cancel)
                    {
                      should_commit_asap = editing_complete;
                    }
                    String8 commit_string = new_string;
                    if(should_commit_asap && cell->eval.space.kind == RD_EvalSpaceKind_MetaCfg &&
                       str8_match(e_string_from_id(cell->eval.space.u64s[1]), str8_lit("theme"), 0))
                    {
                      commit_string = uishell_theme_name_from_typed(scratch.arena, new_string);
                      should_commit_asap = commit_string.size != 0;
                    }
                    if(should_commit_asap)
                    {
                      B32 success = rd_commit_eval_value_string(cell->eval, commit_string);
                      state_dirty = 1;
                      if(!success)
                      {
                        log_user_error(str8_lit("Could not commit value successfully."));
                      }
                    }
                  }
                }
              }
            }
          }
          if(editing_complete)
          {
            wv->text_editing = 0;
          }
        }
        
        if(!wv->text_editing && !(evt->flags & UI_EventFlag_Delete) && !(evt->flags & UI_EventFlag_Reorder))
        {
          B32 cursor_tbl_min_is_empty_selection[Axis2_COUNT] = {0, 1};
          Vec2S32 delta = evt->delta_2s32;
          if(evt->flags & UI_EventFlag_PickSelectSide && !MemoryMatchStruct(&selection_tbl.min, &selection_tbl.max))
          {
            if(delta.x > 0 || delta.y > 0)
            {
              cursor_tbl.x = selection_tbl.max.x;
              cursor_tbl.y = selection_tbl.max.y;
            }
            else if(delta.x < 0 || delta.y < 0)
            {
              cursor_tbl.x = selection_tbl.min.x;
              cursor_tbl.y = selection_tbl.min.y;
            }
          }
          if(evt->flags & UI_EventFlag_ZeroDeltaOnSelect && !MemoryMatchStruct(&selection_tbl.min, &selection_tbl.max))
          {
            MemoryZeroStruct(&delta);
          }
          B32 moved = 1;
          switch(evt->delta_unit)
          {
            default:{moved = 0;}break;
            case UI_EventDeltaUnit_Char:
            {
              for EachEnumVal(Axis2, axis)
              {
                cursor_tbl.v[axis] += delta.v[axis];
                if(cursor_tbl.v[axis] < cursor_tbl_range.min.v[axis]) { cursor_tbl.v[axis] = cursor_tbl_range.max.v[axis]; }
                if(cursor_tbl.v[axis] > cursor_tbl_range.max.v[axis]) { cursor_tbl.v[axis] = cursor_tbl_range.min.v[axis]; }
                cursor_tbl.v[axis] = clamp_1s64(r1s64(cursor_tbl_range.min.v[axis], cursor_tbl_range.max.v[axis]), cursor_tbl.v[axis]);
              }
            }break;
            case UI_EventDeltaUnit_Word:
            case UI_EventDeltaUnit_Line:
            case UI_EventDeltaUnit_Page:
            {
              cursor_tbl.x = (delta.x > 0 ? cursor_tbl_range.max.x :
                              delta.x < 0 ? cursor_tbl_range.min.x + !!cursor_tbl_min_is_empty_selection[Axis2_X] :
                              cursor_tbl.x);
              cursor_tbl.y += ((delta.y > 0 ? +(num_possible_visible_rows-3) :
                                delta.y < 0 ? -(num_possible_visible_rows-3) :
                                0));
              cursor_tbl.y = clamp_1s64(r1s64(cursor_tbl_range.min.y + !!cursor_tbl_min_is_empty_selection[Axis2_Y],
                                              cursor_tbl_range.max.y),
                                        cursor_tbl.y);
            }break;
            case UI_EventDeltaUnit_Whole:
            {
              for EachEnumVal(Axis2, axis)
              {
                cursor_tbl.v[axis] = (delta.v[0] > 0 ? cursor_tbl_range.max.v[axis] :
                                      delta.v[0] < 0 ? cursor_tbl_range.min.v[axis] + !!cursor_tbl_min_is_empty_selection[axis] :
                                      cursor_tbl.v[axis]);
              }
            }break;
          }
          if(moved)
          {
            taken = 1;
            cursor_dirty__tbl = 1;
            snap_to_cursor = 1;
          }
        }
        if(!wv->text_editing && taken && !(evt->flags & UI_EventFlag_KeepMark))
        {
          mark_tbl = cursor_tbl;
        }
        if(taken && evt != &dummy_evt)
        {
          ui_eat_event(evt);
        }
      }
    }
    
    if(uishell_watch_pt_match(wv->cursor, wv->mark) && is_autocomplete)
    {
      U64 row_num = ev_num_from_key(&block_ranges, wv->cursor.key);
      EV_Row *row = ev_row_from_num(scratch.arena, rd_view_eval_view(), &block_ranges, row_num);
      UIShell_WatchRowInfo row_info = uishell_watch_row_info_from_row(scratch.arena, row);
      UIShell_WatchCell *cell = row_info.cells.first;
      if(cell != 0)
      {
        UIShell_WatchRowCellInfo cell_info = uishell_info_from_watch_row_cell(scratch.arena, row, 0, &row_info, cell, ui_top_font(), ui_top_font_size(), dim_2f32(rect).y);
        String8 string = dr_string_from_fstrs(ui_build_arena(), &cell_info.eval_fstrs);
        if(string.size != 0)
        {
          ui_set_autocomplete_string(string);
        }
      }
    }
    
    B32 pressed = 0;
    Vec2F32 rect_dim = dim_2f32(rect);
    UI_ScrollRegion list_region = ui_scroll_region_layout(ui_scroll_region_params(r2f32p(0, 0, rect_dim.x, rect_dim.y),
                                                                                UI_ScrollAxisPolicy_Off, UI_ScrollAxisPolicy_Always));
    F32 contents_width_px = dim_2f32(list_region.viewport).x;
    Rng1S64 visible_row_rng = {0};
    UI_ScrollListParams scroll_list_params = {0};
    scroll_list_params.flags = UI_ScrollListFlag_All;
    scroll_list_params.row_height_px = row_height_px;
    scroll_list_params.dim_px = rect_dim;
    scroll_list_params.cursor_range = r2s64(v2s64(0, 0), v2s64(0, 0));
    scroll_list_params.item_range = r1s64(0, block_tree.total_row_count - !!implicit_root);
    scroll_list_params.cursor_min_is_empty_selection[Axis2_Y] = 1;
    scroll_list_params.row_blocks = row_blocks;
    
    UI_ScrollListSignal scroll_list_sig = {0};
    UI_Focus(UI_FocusKind_On)
      UI_ScrollList(&scroll_list_params, &scroll_pos.y, 0, 0, &visible_row_rng, &scroll_list_sig)
      UI_Focus(UI_FocusKind_Null)
    {
      ui_set_next_pref_height(ui_children_sum(1));
      ui_set_next_child_layout_axis(Axis2_Y);
      UI_Box *table = ui_build_box_from_string(0, str8_lit("table"));
      UI_Parent(table)
      {
        EV_WindowedRowList rows = ev_windowed_row_list_from_block_range_list(scratch.arena, eval_view, &block_ranges, r1u64(visible_row_rng.min+1, visible_row_rng.max+2));
        UIShell_WatchRowInfo *row_infos = push_array(scratch.arena, UIShell_WatchRowInfo, rows.count);
        U64 idx = 0;
        for(EV_WindowedRowNode *row_node = rows.first; row_node != 0; row_node = row_node->next, idx += 1)
        {
          row_infos[idx] = uishell_watch_row_info_from_row(scratch.arena, &row_node->row);
        }
        
        U64 local_row_idx = 0;
        U64 global_row_idx = rows.count_before_semantic;
        UIShell_WatchRowInfo last_row_info = {0};
        for(EV_WindowedRowNode *row_node = rows.first; row_node != 0; row_node = row_node->next, local_row_idx += 1, global_row_idx += 1)
        {
          EV_Row *row = &row_node->row;
          UIShell_WatchRowInfo *row_info = &row_infos[local_row_idx];
          // The ordinary expression/value cells share a row's config space.
          // Resolve static runtime tags once for the row, outside the cell loop.
          MD_Node *row_runtime_schema = uishell_runtime_setting_schema(scratch.arena, row->eval.space);
          U64 row_hash = ev_hash_from_key(row->key);
          U64 row_depth = ev_depth_from_block(row->block);
          B32 row_selected = (selection_tbl.min.y <= global_row_idx+1 && global_row_idx+1 <= selection_tbl.max.y);
          B32 row_expanded = ev_expansion_from_key(eval_view, row->key);
          B32 next_row_expanded = row_expanded;
          if(implicit_root && row_depth > 0)
          {
            row_depth -= 1;
          }
          
          B32 row_matches_last_row_topology = 1;
          if(row_node != rows.first)
          {
            for(UIShell_WatchCell *last_cell = last_row_info.cells.first, *this_cell = row_info->cells.first;;
                last_cell = last_cell->next, this_cell = this_cell->next)
            {
              if(last_cell == 0 && this_cell == 0) { break; }
              if((last_cell == 0 && this_cell != 0) || (last_cell != 0 && this_cell == 0) ||
                 uishell_id_from_watch_cell(last_cell) != uishell_id_from_watch_cell(this_cell))
              {
                row_matches_last_row_topology = 0;
                break;
              }
            }
          }
          last_row_info = *row_info;
          
          UI_BoxFlags row_flags = UI_BoxFlag_DisableFocusOverlay;
          if(global_row_idx & 1)
          {
            ui_set_next_tag(str8_lit("alt"));
            row_flags |= UI_BoxFlag_DrawBackground;
          }
          if(!row_matches_last_row_topology)
          {
            row_flags |= UI_BoxFlag_DrawSideTop;
          }
          ui_set_next_pref_width(ui_px(contents_width_px, 1.f));
          ui_set_next_pref_height(ui_px(row_height_px*row->visual_size, 1.f));
          ui_set_next_focus_hot(row_selected ? UI_FocusKind_On : UI_FocusKind_Off);
          UI_Box *row_box = ui_build_box_from_stringf(row_flags|((!row_node->next)*UI_BoxFlag_DrawSideBottom)|UI_BoxFlag_Clickable, "row_%I64x", row_hash);
          uishell_placement_item(row->eval, row_selected);
          
          UI_Parent(row_box)
          {
            S64 cell_x = 0;
            F32 cell_x_px = 0;
            for(UIShell_WatchCell *cell = row_info->cells.first; cell != 0; cell = cell->next, cell_x += 1)
            {
              if(row_depth > 0) { ui_push_tagf("weak"); }
              F32 cell_width_px = cell->px != 0 ? cell->px : cell->pct*contents_width_px;
              F32 next_cell_x_px = cell_x_px + cell_width_px;
              F32 cell_width_strictness = cell->px != 0 ? 1.f : 0.f;
              F32 visual_row_string_max_size_px = cell_width_px * 1.5f;
              if(cell->flags & UIShell_WatchCellFlag_Expr && !(cell->flags & UIShell_WatchCellFlag_NoEval))
              {
                visual_row_string_max_size_px /= 2.f;
              }
              U64 cell_id = uishell_id_from_watch_cell(cell);
              UIShell_WatchPt cell_pt = {row->block->key, row->key, cell_id};
              UIShell_WatchViewTextEditState *cell_edit_state = uishell_watch_view_text_edit_state_from_pt(wv, cell_pt);
              B32 cell_selected = (row_selected && selection_tbl.min.x <= cell_x && cell_x <= selection_tbl.max.x);
              UIShell_WatchRowCellInfo cell_info = uishell_info_from_watch_row_cell(scratch.arena, row, string_flags, row_info, cell, ui_top_font(), ui_top_font_size(), visual_row_string_max_size_px);
              E_Type *cell_type = e_type_from_key(cell->eval.irtree.type_key);
              E_Eval cell_value_eval = e_value_eval_from_eval(cell->eval);
              B32 cell_toggled = (cell_value_eval.value.u64 != 0);
              B32 next_cell_toggled = cell_toggled;
              
              E_Value cell_slider_min = zero_struct;
              E_Value cell_slider_max = zero_struct;
              E_TypeKind slider_value_type_kind = E_TypeKind_Null;
              F32 cell_slider_value = 0.f;
              if(str8_match(cell_type->name, str8_lit("range1"), 0) && cell_type->args != 0 && cell_type->count >= 2)
              {
                E_Key min_key = e_key_from_expr(cell_type->args[0]);
                E_Key max_key = e_key_from_expr(cell_type->args[1]);
                E_ParentKey(cell->eval.key)
                {
                  E_TypeKey slider_value_type = e_type_key_unwrap(cell_type->direct_type_key, E_TypeUnwrapFlag_AllDecorative);
                  slider_value_type_kind = e_type_kind_from_key(slider_value_type);
                  String8 slider_type_name = e_type_string_from_key(scratch.arena, slider_value_type);
                  cell_slider_min = e_value_from_key(e_key_wrapf(min_key, "(%S)$", slider_type_name));
                  cell_slider_max = e_value_from_key(e_key_wrapf(max_key, "(%S)$", slider_type_name));
                }
              }
              switch(slider_value_type_kind)
              {
                default:
                if(e_type_kind_is_integer(slider_value_type_kind))
                {
                  cell_slider_value = ((F32)(cell_value_eval.value.s64 - cell_slider_min.s64)) / (cell_slider_max.s64 - cell_slider_min.s64);
                }break;
                case E_TypeKind_F32:
                {
                  cell_slider_value = (cell_value_eval.value.f32 - cell_slider_min.f32) / (cell_slider_max.f32 - cell_slider_min.f32);
                }break;
                case E_TypeKind_F64:
                {
                  cell_slider_value = (F32)((cell_value_eval.value.f64 - cell_slider_min.f64) / (cell_slider_max.f64 - cell_slider_min.f64));
                }break;
              }
              F32 next_cell_slider_value = cell_slider_value;
              
              UI_Box *cell_box = &ui_nil_box;
              UI_PrefWidth(ui_px(cell_width_px, cell_width_strictness))
              {
                ui_set_next_fixed_height(floor_f32(row->visual_size * row_height_px));
                cell_box = ui_build_box_from_stringf(UI_BoxFlag_DrawSideLeft, "cell_%I64x_%I64x", row_hash, cell_id);
              }
              
              B32 revert_cell = 0;
              B32 write_code_default_cell = 0;
              UI_Signal sig = {0};
              UI_Parent(cell_box)
                UI_FocusHot(cell_selected ? UI_FocusKind_On : UI_FocusKind_Off)
                UI_FocusActive((cell_selected && wv->text_editing) ? UI_FocusKind_On : UI_FocusKind_Off)
                RD_Font(RD_FontSlot_Code)
                UI_TagF("weak")
              {
                MD_Node *runtime_schema = row_runtime_schema;
                // Custom table columns can evaluate different config members.
                if(!MemoryMatch(&cell->eval.space, &row->eval.space, sizeof(E_Space)))
                { runtime_schema = uishell_runtime_setting_schema(scratch.arena, cell->eval.space); }
                if(!md_node_is_nil(runtime_schema))
                {
                  MD_Node *value_tag = md_tag_from_string(runtime_schema, str8_lit("runtime_value"), 0);
                  MD_Node *action_tag = md_tag_from_string(runtime_schema, str8_lit("runtime_action"), 0);
                  CFG_Node *owner = rd_cfg_from_eval_space(cell->eval.space);
                  UIShell_RuntimeSetting setting = uishell_runtime_setting(scratch.arena, owner,
                                                    md_node_is_nil(value_tag) ? action_tag->first->string : value_tag->first->string);
                  // Runtime rows bypass the editable/lister cell path entirely.
                  if(!md_node_is_nil(value_tag))
                  {
                    String8 label = md_tag_from_string(runtime_schema, str8_lit("display_name"), 0)->first->string;
                    RD_Font(RD_FontSlot_Main) ui_labelf("%S: %S", label, setting.value);
                  }
                  else UI_Flags(setting.command.size == 0 ? UI_BoxFlag_Disabled : 0)
                  {
                    if(ui_clicked(ui_buttonf("%S###runtime_%I64x", setting.action, row_hash)))
                    {
                      UIShell_RegsScope(.tab = rd_view_address_from_cfg(owner), .view = rd_view_address_from_cfg(owner), .cfg = owner->id)
                      {
                        uishell_push_cmd_current(setting.command);
                      }
                    }
                  }
                  cell_info.flags &= ~UIShell_WatchCellFlag_CanEdit;
                }
                else if(cell->kind == UIShell_WatchCellKind_ViewUI && cell_info.renderer != &wh_nil_renderer)
                {
                  Rng2F32 cell_rect = r2f32p(cell_x_px, 0, next_cell_x_px, row_height_px*row->visual_size);
                  UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_Clip|UI_BoxFlag_Clickable, "###val_%I64x", row_hash);
                  // An embedded Renderer draws the cell's value, not a Slot,
                  // with state of its own beside the watch's.
                  WH_Renderer *renderer = cell_info.renderer;
                  RD_ViewState *cell_state = rd_view_state_from_view(uishell_regs()->view, (row_hash ^ u64_djb2_hash_from_str8(renderer->name)) | 1);
                  WH_ViewContext cell_ctx = {0};
                  cell_ctx.state = rd_view_user_data(cell_state, renderer->state_size);
                  cell_ctx.state_size = cell_ctx.state ? renderer->state_size : 0;
                  cell_ctx.settings.view = uishell_regs()->view;
                  cell_ctx.rect = cell_rect;
                  cell_ctx.legacy_eval = cell->eval;
                  // Rows a cell's Renderer lists are its own, not this
                  // list's overlay's items.
                  WheelhouseIngressPlacementProps *overlay_items = uishell_placement_items;
                  uishell_placement_items = 0;
                  UI_Parent(box) E_ParentKey(cell->eval.key)
                  {
                    renderer->ui(&cell_ctx);
                  }
                  uishell_placement_items = overlay_items;
                  sig = ui_signal_from_box(box);
                }
                else
                {
                  B32 cell_has_fancy_editors = (!(cell->flags & UIShell_WatchCellFlag_NoEval));
                  B32 is_button = !!(cell_info.flags & UIShell_WatchCellFlag_Button);
                  B32 has_background = !!(cell_info.flags & UIShell_WatchCellFlag_Background);
                  B32 is_toggle_switch = (cell_has_fancy_editors && cell->eval.irtree.mode != E_Mode_Null && e_type_kind_from_key(e_type_key_unwrap(cell->eval.irtree.type_key, E_TypeUnwrapFlag_AllDecorative)) == E_TypeKind_Bool);
                  B32 is_slider = (cell_has_fancy_editors && cell->eval.irtree.mode != E_Mode_Null && cell_type->kind == E_TypeKind_Lens && str8_match(cell_type->name, str8_lit("range1"), 0));
                  B32 is_activated_on_single_click = !!(cell_info.flags & UIShell_WatchCellFlag_ActivateWithSingleClick);
                  B32 is_non_code = !!(cell_info.flags & UIShell_WatchCellFlag_IsNonCode);
                  String8 ghost_text = {0};
                  if(cell_selected && wv->text_editing && cell->flags & UIShell_WatchCellFlag_Expr && cell->flags & UIShell_WatchCellFlag_NoEval)
                  {
                    is_non_code = 0;
                    is_button = 0;
                    is_activated_on_single_click = 0;
                  }
                  
                  String8 needle = rd_view_query_input();
                  if(cell->eval.space.kind == E_SpaceKind_FileSystem)
                  {
                    needle = str8_skip_last_slash(needle);
                  }
                  
                  UI_Key line_edit_key = {0};
                  RD_CellParams cell_params = {0};
                  cell_params.flags = RD_CellFlag_KeyboardClickable|RD_CellFlag_NoBackground|RD_CellFlag_CodeContents;
                  cell_params.depth = (cell->flags & UIShell_WatchCellFlag_Indented) ? (S32)row_depth : 0;
                  cell_params.cursor = &cell_edit_state->cursor;
                  cell_params.mark = &cell_edit_state->mark;
                  cell_params.edit_buffer = cell_edit_state->input_buffer;
                  cell_params.edit_buffer_size = sizeof(cell_edit_state->input_buffer);
                  cell_params.edit_string_size_out = &cell_edit_state->input_size;
                  cell_params.line_edit_key_out = &line_edit_key;
                  cell_params.expanded_out = &next_row_expanded;
                  cell_params.search_needle = needle;
                  cell_params.meta_fstrs = cell_info.expr_fstrs;
                  cell_params.value_fstrs = cell_info.eval_fstrs;
                  if(row_height_px > ui_top_font_size()*3.5f)
                  {
                    cell_params.description = cell_info.description;
                  }
                  cell_params.revert_out = &revert_cell;
                  cell_params.write_code_default_out = &write_code_default_cell;
                  if(cell_selected && wv->text_editing && cell->flags & UIShell_WatchCellFlag_NoEval)
                  {
                    MemoryZeroStruct(&cell_params.meta_fstrs);
                    MemoryZeroStruct(&cell_params.description);
                  }
                  if(cell->eval.space.kind == RD_EvalSpaceKind_MetaCfg)
                  {
                    cell_params.flags |= RD_CellFlag_EmptyEditButton;
                  }
                  if(cell->eval.space.kind == RD_EvalSpaceKind_MetaCfg && !(cell->flags & UIShell_WatchCellFlag_NoEval))
                  {
                    CFG_Node *cfg = rd_cfg_from_eval_space(cell->eval.space);
                    String8 child_key = e_string_from_id(cell->eval.space.u64s[1]);
                    CFG_Node *child_cfg = rd_cfg_setting_child(cfg, child_key);
                    if(child_cfg != &cfg_nil_node)
                    {
                      MD_NodePtrList schemas = cfg_schemas_from_name(scratch.arena, rd_state->cfg_schema_table, cfg->string);
                      if(schemas.count != 0)
                      {
                        MD_Node *child_schema = &md_nil_node;
                        for(MD_NodePtrNode *n = schemas.first; md_node_is_nil(child_schema) && n != 0; n = n->next)
                        {
                          child_schema = md_child_from_string(n->v, child_key, 0);
                        }
                        if((md_node_has_tag(child_schema, str8_lit("override"), 0) ||
                            md_node_has_tag(child_schema, str8_lit("default"), 0)) &&
                           !md_node_has_tag(child_schema, str8_lit("no_revert"), 0))
                        {
                          cell_params.flags |= RD_CellFlag_RevertButton;
                        }
                        if(md_node_has_tag(child_schema, str8_lit("code_default"), 0))
                        {
                          cell_params.flags |= RD_CellFlag_WriteCodeDefaultButton;
                        }
                      }
                    }
                  }
                  if(is_toggle_switch)
                  {
                    cell_params.flags |= RD_CellFlag_ToggleSwitch;
                    cell_params.toggled_out = &next_cell_toggled;
                  }
                  if(is_slider)
                  {
                    cell_params.flags |= RD_CellFlag_Slider;
                    cell_params.slider_value_out = &next_cell_slider_value;
                  }
                  if(cell->px == 0 && cell->eval.space.kind == RD_EvalSpaceKind_MetaCmd)
                  {
                    cell_params.flags |= RD_CellFlag_Bindings;
                    cell_params.bindings_name = rd_cmd_name_from_eval(cell->eval);
                  }
                  if(is_non_code) { cell_params.flags &= ~RD_CellFlag_CodeContents; }
                  if(is_button)
                  {
                    cell_params.flags |= RD_CellFlag_Button;
                    cell_params.flags &= ~RD_CellFlag_NoBackground;
                  }
                  if(is_activated_on_single_click) { cell_params.flags |= RD_CellFlag_SingleClickActivate; }
                  if(has_background) { cell_params.flags &= ~RD_CellFlag_NoBackground; }
                  if(row_info->can_expand && cell == row_info->cells.first && !(cell_selected && wv->text_editing))
                  {
                    cell_params.flags |= RD_CellFlag_Expander;
                    cell_params.expanded_out = &next_row_expanded;
                  }
                  else if(row_depth != 0 && cell == row_info->cells.first)
                  {
                    cell_params.flags |= RD_CellFlag_ExpanderSpace;
                  }
                  
                  UI_TextAlignment(cell->px != 0 ? UI_TextAlign_Center : UI_TextAlign_Left)
                    RD_Font(is_non_code ? RD_FontSlot_Main : RD_FontSlot_Code)
                  {
                    sig = rd_cellf(&cell_params, "%S###%I64x_row_%I64x", ghost_text, cell_x, row_hash);
                  }
                  if(ui_is_focus_active() &&
                     selection_tbl.min.x == selection_tbl.max.x && selection_tbl.min.y == selection_tbl.max.y &&
                     txt_pt_match(cell_edit_state->cursor, cell_edit_state->mark))
                  {
                    String8 input = str8(cell_edit_state->input_buffer, cell_edit_state->input_size);
                    rd_set_autocomp_regs(cell->eval, .ui_key = line_edit_key, .string = input, .cursor = cell_edit_state->cursor);
                  }
                }
                
                if(!(cell_info.flags & UIShell_WatchCellFlag_ActivateWithSingleClick) && ui_pressed(sig))
                {
                  wv->next_cursor = wv->next_mark = cell_pt;
                  pressed = 1;
                }
                if(revert_cell && cell->eval.space.kind == RD_EvalSpaceKind_MetaCfg)
                {
                  CFG_Node *cfg = rd_cfg_from_eval_space(cell->eval.space);
                  String8 child_key = e_string_from_id(cell->eval.space.u64s[1]);
                  cfg_node_release(rd_state->cfg, cfg_node_child_from_string(cfg, child_key));
                }
                if(write_code_default_cell && cell->eval.space.kind == RD_EvalSpaceKind_MetaCfg)
                {
                  CFG_Node *cfg = rd_cfg_from_eval_space(cell->eval.space);
                  String8 child_key = e_string_from_id(cell->eval.space.u64s[1]);
                  CFG_Node *child_cfg = cfg_node_child_from_string(cfg, child_key);
                  RD_TweakNode *tweak = rd_tweak_node_lookup(child_key);
                  if(tweak != 0)
                  {
                    // resolve the value the same way the cell displays it (the
                    // committed string may be an expression), write it to the
                    // call site, & drop the now-redundant override on success
                    F32 value = tweak->default_value;
                    if(child_cfg != &cfg_nil_node && child_cfg->first->string.size != 0)
                    {
                      E_Eval value_eval = e_eval_from_stringf("raw((float32)(%S))", child_cfg->first->string);
                      value = e_value_eval_from_eval(value_eval).value.f32;
                    }
                    if(rd_tweak_write_default_to_source(tweak, value) && child_cfg != &cfg_nil_node)
                    {
                      cfg_node_release(rd_state->cfg, child_cfg);
                    }
                  }
                }
                if((!(cell_info.flags & UIShell_WatchCellFlag_ActivateWithSingleClick) && ui_double_clicked(sig)) ||
                   ((cell_info.flags & UIShell_WatchCellFlag_ActivateWithSingleClick) && ui_clicked(sig)) ||
                   (prefer_single_click_to_activate && ui_pressed(sig)) ||
                   sig.f & UI_SignalFlag_KeyboardPressed)
                {
                  if(!(cell_info.flags & UIShell_WatchCellFlag_ActivateWithSingleClick))
                  {
                    ui_kill_action();
                  }
                  if(is_lister || is_autocomplete)
                  {
                    wv->next_cursor = wv->next_mark = cell_pt;
                    if(cell_info.flags & UIShell_WatchCellFlag_CanEdit)
                    {
                      uishell_cmd("edit");
                      uishell_cmd("edit");
                    }
                    else
                    {
                      uishell_cmd("edit");
                      wv->next_cursor = wv->next_mark = cell_pt;
                      uishell_cmd("accept");
                    }
                  }
                  else if(cell_info.cmd_name.size != 0)
                  {
                    CFG_Node *cfg = rd_cfg_from_eval_space(row->eval.space);
                    if(cfg == &cfg_nil_node)
                    {
                      cfg = rd_cfg_from_eval_space(row->block->eval.space);
                    }
                    UIShell_RegsScope(.cfg = cfg->id)
                    {
                      if(cfg != &cfg_nil_node)
                      {
                        UIShell_WorkspaceMount workspace_mount = uishell_workspace_mount_from_cfg(scratch.arena, cfg);
                        RD_PanelAddress parent_panel = rd_panel_from_cfg(cfg);
                        if(rd_panel_owner_match(parent_panel.owner, workspace_mount.owner) &&
                           rd_panel_node_from_id(workspace_mount.panel_tree.root, parent_panel.id) != &rd_nil_panel_node)
                        {
                          uishell_regs()->tab = rd_view_address_from_cfg(cfg);
                          uishell_regs()->view = rd_view_address_from_cfg(cfg);
                        }
                      }
                      uishell_push_cmd_current(cell_info.cmd_name);
                    }
                  }
                  else if(!(sig.f & UI_SignalFlag_KeyboardPressed) && cell_info.flags & UIShell_WatchCellFlag_CanEdit)
                  {
                    wv->next_cursor = wv->next_mark = cell_pt;
                    if(!uishell_watch_pt_match(wv->cursor, cell_pt))
                    {
                      uishell_cmd("edit");
                    }
                    uishell_cmd("edit");
                  }
                  else if(sig.f & UI_SignalFlag_KeyboardPressed && row_info->can_expand)
                  {
                    next_row_expanded = !row_expanded;
                  }
                  else
                  {
                    uishell_watch_complete_or_activate(cell->eval, rd_view_query_cmd());
                  }
                }
              }
              
              if(next_cell_toggled != cell_toggled)
              {
                rd_commit_eval_value_string(cell->eval, next_cell_toggled ? str8_lit("1") : str8_lit("0"));
              }
              if(next_cell_slider_value != cell_slider_value)
              {
                String8 new_value_string = {0};
                switch(slider_value_type_kind)
                {
                  default:
                  if(e_type_kind_is_integer(slider_value_type_kind))
                  {
                    S64 new_value = (S64)((next_cell_slider_value * (cell_slider_max.s64 - cell_slider_min.s64)) + cell_slider_min.s64);
                    new_value = Clamp(cell_slider_min.s64, new_value, cell_slider_max.s64);
                    new_value_string = push_str8f(scratch.arena, "%I64d", new_value);
                  }break;
                  case E_TypeKind_F32:
                  {
                    F32 new_value = (next_cell_slider_value * (cell_slider_max.f32 - cell_slider_min.f32)) + cell_slider_min.f32;
                    new_value = Clamp(cell_slider_min.f32, new_value, cell_slider_max.f32);
                    new_value_string = push_str8f(scratch.arena, "%f", new_value);
                  }break;
                  case E_TypeKind_F64:
                  {
                    F64 new_value = (F64)((next_cell_slider_value * (cell_slider_max.f64 - cell_slider_min.f64)) + cell_slider_min.f64);
                    new_value = Clamp(cell_slider_min.f64, new_value, cell_slider_max.f64);
                    new_value_string = push_str8f(scratch.arena, "%f", new_value);
                  }break;
                }
                rd_commit_eval_value_string(cell->eval, new_value_string);
              }
              
              cell_x_px = next_cell_x_px;
              if(row_depth > 0) { ui_pop_tag(); }
            }
            if(next_row_expanded != row_expanded && !ev_key_match(ev_key_root(), row->key))
            {
              ev_key_set_expansion(eval_view, row->block->key, row->key, next_row_expanded);
            }
          }
        }
      }
    }
    
    if(pressed)
    {
      uishell_cmd("focus_panel");
    }
    vs->contents_are_focused = wv->text_editing;
    rd_store_view_scroll_pos(scroll_pos);
  }
  scratch_end(scratch);
}

////////////////////////////////
//~ uishell: Sessions View
//
// Control Surface over a cleat daemon's directory subscription (the Workspace
// Inventory feed): every session the daemon hosts, live-updating on create /
// exit / retag deltas, grouped by a tag-driven projection. Tags are opaque
// strings transport-side; the key=value convention and the grouping live here,
// client-side.

typedef struct UIShell_SessionsViewRow UIShell_SessionsViewRow;
struct UIShell_SessionsViewRow
{
  UIShell_SessionsViewRow *next;
  B32 is_group_header;
  String8 group;         // group header rows: projected tag value
  U64 group_count;       // group header rows: sessions in the group
  String8 session_id;    // session rows
  String8 state;
  String8 tags;          // pre-joined for display
  U32 controller_count;
  U32 watcher_count;
  U16 cols;
  U16 rows;
};

WH_VIEW_UI_FUNCTION_DEF(sessions)
{
  Rng2F32 rect = ctx->rect;
  Temp scratch = scratch_begin(0, 0);
  String8 daemon_name = wh_view_setting(ctx, str8_lit("daemon_name"));
  String8 group_key = wh_view_setting(ctx, str8_lit("group_by"));
  if(group_key.size == 0) { group_key = str8_lit("vessel"); }
  cleat_provider *provider = uishell_cleat_daemon_provider_from_name(daemon_name);

  //- flatten the directory into grouped display rows. entries arrive sorted by
  // session id; group headers are emitted in first-appearance order after a
  // sort of projected values, sessions without the key land in a trailing
  // "(untagged)" group.
  UIShell_SessionsViewRow *first_row = 0;
  UIShell_SessionsViewRow *last_row = 0;
  U64 row_count = 0;
  U64 session_count = 0;
  cleat_directory directory = {0};
  if(provider != 0 && cleat_provider_directory_snapshot(provider, &directory))
  {
    session_count = directory.entry_count;
    String8 group_prefix = push_str8f(scratch.arena, "%S=", group_key);
    String8 *entry_groups = push_array(scratch.arena, String8, directory.entry_count);
    String8List distinct_groups = {0};
    for(U64 idx = 0; idx < directory.entry_count; idx += 1)
    {
      const cleat_directory_entry *entry = &directory.entries[idx];
      String8 group = str8_zero();
      for(U64 tag_idx = 0; tag_idx < entry->tag_count; tag_idx += 1)
      {
        String8 tag = str8((U8 *)entry->tags[tag_idx].ptr, entry->tags[tag_idx].len);
        if(str8_match(str8_prefix(tag, group_prefix.size), group_prefix, 0))
        {
          // copy out of the directory's storage: it is released before the
          // rows are drawn
          group = push_str8_copy(scratch.arena, str8_skip(tag, group_prefix.size));
          break;
        }
      }
      entry_groups[idx] = group;
      B32 seen = 0;
      for(String8Node *n = distinct_groups.first; n != 0; n = n->next)
      {
        if(str8_match(n->string, group, 0)) { seen = 1; break; }
      }
      if(!seen) { str8_list_push(scratch.arena, &distinct_groups, group); }
    }
    for(String8Node *group_n = distinct_groups.first; group_n != 0; group_n = group_n->next)
    {
      UIShell_SessionsViewRow *header = push_array(scratch.arena, UIShell_SessionsViewRow, 1);
      header->is_group_header = 1;
      header->group = group_n->string;
      SLLQueuePush(first_row, last_row, header);
      row_count += 1;
      for(U64 idx = 0; idx < directory.entry_count; idx += 1)
      {
        if(!str8_match(entry_groups[idx], group_n->string, 0)) { continue; }
        const cleat_directory_entry *entry = &directory.entries[idx];
        UIShell_SessionsViewRow *row = push_array(scratch.arena, UIShell_SessionsViewRow, 1);
        row->session_id = push_str8_copy(scratch.arena, str8((U8 *)entry->session_id.ptr, entry->session_id.len));
        row->state = push_str8_copy(scratch.arena, str8((U8 *)entry->state.ptr, entry->state.len));
        String8List tag_list = {0};
        for(U64 tag_idx = 0; tag_idx < entry->tag_count; tag_idx += 1)
        {
          str8_list_push(scratch.arena, &tag_list, str8((U8 *)entry->tags[tag_idx].ptr, entry->tags[tag_idx].len));
        }
        StringJoin join = {.sep = str8_lit("  ")};
        row->tags = str8_list_join(scratch.arena, &tag_list, &join);
        row->controller_count = entry->controller_count;
        row->watcher_count = entry->watcher_count;
        row->cols = entry->cols;
        row->rows = entry->rows;
        SLLQueuePush(first_row, last_row, row);
        row_count += 1;
        header->group_count += 1;
      }
    }
    cleat_provider_directory_release(provider, &directory);
  }

  //- build the list ui
  F32 row_height_px = floor_f32(ui_bottom_font_size()*2.4f);
  Vec2F32 view_dim = dim_2f32(rect);
  if(row_count == 0)
  {
    UI_WidthFill UI_HeightFill UI_Column UI_Padding(ui_pct(1, 0))
      UI_PrefWidth(ui_text_dim(1, 1)) UI_PrefHeight(ui_em(2.f, 1.f)) UI_Padding(ui_pct(1, 0))
      UI_TagF("weak")
    {
      ui_label(provider == 0 ? str8_lit("No daemon connection.") : str8_lit("No sessions."));
    }
  }
  else
  {
    UI_ScrollPt2 scroll_pos = rd_view_scroll_pos();
    Rng1S64 visible_row_rng = {0};
    UI_ScrollListParams scroll_list_params = {0};
    scroll_list_params.flags = UI_ScrollListFlag_All;
    scroll_list_params.row_height_px = row_height_px;
    scroll_list_params.dim_px = view_dim;
    scroll_list_params.item_range = r1s64(0, (S64)row_count);
    scroll_list_params.cursor_range = r2s64(v2s64(0, 0), v2s64(0, 0));
    UI_ScrollListSignal scroll_list_sig = {0};
    UI_ScrollList(&scroll_list_params, &scroll_pos.y, 0, 0, &visible_row_rng, &scroll_list_sig)
    {
      S64 row_idx = 0;
      for(UIShell_SessionsViewRow *row = first_row; row != 0; row = row->next, row_idx += 1)
      {
        if(row_idx < visible_row_rng.min || visible_row_rng.max < row_idx) { continue; }
        if(row->is_group_header)
        {
          UI_PrefWidth(ui_pct(1, 0)) UI_PrefHeight(ui_px(row_height_px, 1.f)) UI_Row UI_TagF("weak")
          {
            ui_spacer(ui_em(0.5f, 1.f));
            UI_PrefWidth(ui_text_dim(1, 1))
            {
              if(row->group.size != 0)
              {
                ui_labelf("%S=%S", group_key, row->group);
              }
              else
              {
                ui_labelf("(no %S tag)", group_key);
              }
              UI_TagF("weak") ui_labelf("%I64u", row->group_count);
            }
          }
        }
        else
        {
          ui_set_next_pref_width(ui_pct(1, 0));
          ui_set_next_pref_height(ui_px(row_height_px, 1.f));
          UI_Box *row_box = ui_build_box_from_stringf(UI_BoxFlag_Clickable|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects, "session_row_%S", row->session_id);
          UI_Parent(row_box) UI_Row
          {
            ui_spacer(ui_em(1.5f, 1.f));
            UI_PrefWidth(ui_text_dim(1, 1)) ui_label(row->session_id);
            ui_spacer(ui_em(1.f, 1.f));
            UI_TagF("weak") UI_PrefWidth(ui_text_dim(1, 1))
            {
              ui_label(row->state);
              ui_spacer(ui_em(1.f, 1.f));
              ui_labelf("%ux%u", row->cols, row->rows);
              ui_spacer(ui_em(1.f, 1.f));
              if(row->controller_count != 0 || row->watcher_count != 0)
              {
                ui_labelf("%uc/%uw", row->controller_count, row->watcher_count);
                ui_spacer(ui_em(1.f, 1.f));
              }
              if(row->tags.size != 0)
              {
                ui_label(row->tags);
              }
            }
          }
          UI_Signal row_sig = ui_signal_from_box(row_box);
          if(ui_clicked(row_sig))
          {
            // open a Terminal View attached to this daemon session, in this
            // panel; the tab persists in the workspace and reattaches by id
            RD_PanelAddress panel = uishell_regs()->panel;
            RD_Arrangement *arrangement = rd_arrangement_from_panel_owner(scratch.arena, panel.owner);
            if(rd_arrangement_panel_from_id(arrangement, panel.id) != &rd_nil_arrangement_panel)
            {
              CFG_Node *tab = rd_cfg_from_view(rd_new_view_tab(arrangement, panel.id, str8_lit("terminal"), str8_zero()));
              CFG_Node *session_cfg = cfg_node_new(rd_state->cfg, tab, str8_lit("session"));
              cfg_node_new(rd_state->cfg, session_cfg, row->session_id);
              if(daemon_name.size != 0)
              {
                CFG_Node *daemon_cfg = cfg_node_new(rd_state->cfg, tab, str8_lit("daemon_name"));
                cfg_node_new(rd_state->cfg, daemon_cfg, daemon_name);
              }
              rd_arrangement_set(arrangement);
            }
          }
        }
      }
    }
    rd_store_view_scroll_pos(scroll_pos);
  }
  (void)session_count;
  scratch_end(scratch);
}

internal Rng1U64
uishell_binary_selection_from_state(UIShell_BinaryViewState *bv)
{
  Rng1U64 result = r1u64(Min(bv->cursor_off, bv->mark_off),
                         Max(bv->cursor_off, bv->mark_off)+1);
  return result;
}

////////////////////////////////
//~ rjf: Text View

EV_EXPAND_RULE_INFO_FUNCTION_DEF(shell_text)
{
  EV_ExpandInfo info = {0};
  info.row_count = 8;
  info.single_item = 1;
  return info;
}

typedef struct UIShell_TextVisualLine UIShell_TextVisualLine;
struct UIShell_TextVisualLine
{
  S64 line_num;
  Rng1U64 range;
  B32 first_in_line;
};

// A Text View's visual lines, kept from frame to frame (#890), and what they
// were laid out for. A change to any of it but an append lays them all out
// again; an append lays out only the old last line and what follows it.
// What the text is called isn't kept: a file's content key names its size,
// so it changes as the file grows, and the content hash says enough.
typedef struct UIShell_TextLayout UIShell_TextLayout;
struct UIShell_TextLayout
{
  Arena *arena;
  UIShell_TextVisualLine *v;
  U64 count;
  U64 cap;
  U128 hash;
  U64 data_size;
  U64 lines_count;
  // The last line's first visual line: an append may have grown that line,
  // so it is laid out again.
  U64 tail_first_visual;
  U64 wrap_bytes;
  FNT_Tag font;
  F32 font_size;
  F32 tab_size;
};

typedef struct UIShell_TextViewState UIShell_TextViewState;
struct UIShell_TextViewState
{
  B32 initialized;
  B32 contain_cursor;
  B32 center_cursor;
  TxtPt cursor;
  TxtPt mark;
  S64 preferred_column;
  // Text given by value (the `text` setting), as a code Block opened in a
  // new View brings its code: in the content cache under this View's root.
  C_Root value_root;
  U128 value_hash;
  UIShell_TextLayout layout;
};

typedef struct UIShell_TextVisualLineArray UIShell_TextVisualLineArray;
struct UIShell_TextVisualLineArray
{
  UIShell_TextVisualLine *v;
  U64 count;
};

typedef struct UIShell_TextSliceParams UIShell_TextSliceParams;
struct UIShell_TextSliceParams
{
  UIShell_TextVisualLine *lines;
  U64 line_count;
  TXT_TextInfo *text_info;
  String8 text_data;
  FNT_Tag font;
  F32 font_size;
  F32 tab_size;
  String8 search_query;
  F32 line_height_px;
  F32 line_num_width_px;
  F32 line_text_max_width_px;
  B32 show_line_numbers;
};

typedef struct UIShell_TextSliceSignal UIShell_TextSliceSignal;
struct UIShell_TextSliceSignal
{
  UI_Signal base;
  TxtPt mouse_pt;
  TxtRng mouse_expr_rng;
};

internal Rng1U64
uishell_text_range_without_line_end(String8 data, Rng1U64 range)
{
  while(range.max > range.min &&
        (data.str[range.max-1] == '\n' || data.str[range.max-1] == '\r'))
  {
    range.max -= 1;
  }
  return range;
}

// Visual lines laid out since launch: the text view diagnostics read it a
// frame at a time.
global U64 uishell_text_visual_lines_laid_out = 0;

internal void
uishell_text_layout_reserve(UIShell_TextLayout *layout, U64 cap)
{
  if(layout->cap < cap)
  {
    Arena *arena = arena_alloc(.reserve_size = cap*sizeof(UIShell_TextVisualLine) + KB(64), .flags = ArenaFlag_NoChain);
    UIShell_TextVisualLine *v = push_array_no_zero(arena, UIShell_TextVisualLine, cap);
    if(layout->count != 0) { MemoryCopy(v, layout->v, layout->count*sizeof(UIShell_TextVisualLine)); }
    if(layout->arena != 0) { arena_release(layout->arena); }
    layout->arena = arena;
    layout->v = v;
    layout->cap = cap;
  }
}

internal void
uishell_text_layout_release(UIShell_TextLayout *layout)
{
  if(layout->arena != 0) { arena_release(layout->arena); }
  MemoryZeroStruct(layout);
}

internal void
uishell_text_layout_push(UIShell_TextLayout *layout, UIShell_TextVisualLine v)
{
  if(layout->count == layout->cap) { uishell_text_layout_reserve(layout, Max(1024, layout->cap*2)); }
  layout->v[layout->count] = v;
  layout->count += 1;
  uishell_text_visual_lines_laid_out += 1;
}

internal void
uishell_text_push_visual_lines_for_line(UIShell_TextLayout *layout, String8 data, TXT_TextInfo *info, S64 line_num, U64 max_bytes_per_visual_line)
{
  Rng1U64 line_range = uishell_text_range_without_line_end(data, info->lines_ranges[line_num-1]);
  U64 line_size = dim_1u64(line_range);
  if(line_size <= max_bytes_per_visual_line || max_bytes_per_visual_line <= 4)
  {
    uishell_text_layout_push(layout, (UIShell_TextVisualLine){line_num, line_range, 1});
  }
  else
  {
    U64 line_start = line_range.min;
    U64 line_opl = line_range.max;
    for(U64 start = line_start, visual_idx = 0; start < line_opl; visual_idx += 1)
    {
      U64 target = ClampTop(start + max_bytes_per_visual_line, line_opl);
      U64 split = target;
      if(target < line_opl)
      {
        for(U64 off = target; off > start+1; off -= 1)
        {
          if(char_is_space(data.str[off-1]))
          {
            split = off-1;
            break;
          }
        }
        if(split <= start)
        {
          split = target;
        }
      }
      uishell_text_layout_push(layout, (UIShell_TextVisualLine){line_num, r1u64(start, split), visual_idx == 0});
      start = split;
      while(start < line_opl && char_is_space(data.str[start]))
      {
        start += 1;
      }
    }
  }
}

// `wrap_bytes` is max_U64 when the View doesn't wrap. `info` has lines.
internal void
uishell_text_layout_update(UIShell_TextLayout *layout, U128 hash, String8 data, TXT_TextInfo *info,
                           U64 wrap_bytes, FNT_Tag font, F32 font_size, F32 tab_size)
{
  B32 same_shape = (layout->arena != 0 &&
                    layout->wrap_bytes == wrap_bytes &&
                    fnt_tag_match(layout->font, font) &&
                    layout->font_size == font_size &&
                    layout->tab_size == tab_size);
  if(same_shape && u128_match(layout->hash, hash)) { return; }
  // An append keeps every byte where it was, which the content hash of the
  // old size's prefix shows. Only '\n' ends a line, so every old line but
  // the last is then unchanged, and the last still starts where it did.
  B32 appended = (same_shape && layout->lines_count != 0 &&
                  layout->data_size <= data.size &&
                  layout->lines_count <= info->lines_count &&
                  u128_match(u128_hash_from_str8(str8_prefix(data, layout->data_size)), layout->hash));
  S64 first_line = 1;
  if(appended)
  {
    layout->count = layout->tail_first_visual;
    first_line = (S64)layout->lines_count;
  }
  else
  {
    uishell_text_layout_release(layout);
    uishell_text_layout_reserve(layout, Max(1024, info->lines_count));
  }
  for(S64 line_num = first_line; line_num <= (S64)info->lines_count; line_num += 1)
  {
    if(line_num == (S64)info->lines_count) { layout->tail_first_visual = layout->count; }
    uishell_text_push_visual_lines_for_line(layout, data, info, line_num, wrap_bytes);
  }
  layout->hash = hash;
  layout->data_size = data.size;
  layout->lines_count = info->lines_count;
  layout->wrap_bytes = wrap_bytes;
  layout->font = font;
  layout->font_size = font_size;
  layout->tab_size = tab_size;
}

internal TxtRng
uishell_text_rng_from_visual_line(TXT_TextInfo *info, UIShell_TextVisualLine *line)
{
  Rng1U64 source_line_range = info->lines_ranges[line->line_num-1];
  TxtRng result = txt_rng(txt_pt(line->line_num, (S64)(line->range.min-source_line_range.min)+1),
                          txt_pt(line->line_num, (S64)(line->range.max-source_line_range.min)+1));
  return result;
}

internal TXT_TokenArray
uishell_text_token_array_from_visual_line(Arena *arena, TXT_TextInfo *info, UIShell_TextVisualLine *visual_line)
{
  TXT_TokenArray line_tokens = txt_token_array_from_info_line_num(info, visual_line->line_num);
  TXT_TokenArray result = {0};
  if(line_tokens.count != 0)
  {
    result.v = push_array(arena, TXT_Token, line_tokens.count);
    for(U64 token_idx = 0; token_idx < line_tokens.count; token_idx += 1)
    {
      TXT_Token *token = &line_tokens.v[token_idx];
      Rng1U64 token_x_visual = intersect_1u64(token->range, visual_line->range);
      if(token_x_visual.max > token_x_visual.min)
      {
        result.v[result.count] = *token;
        result.v[result.count].range = token_x_visual;
        result.count += 1;
      }
    }
  }
  return result;
}

internal DR_FStrList
uishell_text_fstrs_from_visual_line(Arena *arena, TXT_TextInfo *info, String8 data, UIShell_TextVisualLine *visual_line, FNT_Tag font, F32 font_size)
{
  DR_FStrList result = {0};
  DR_FStrParams fstr_params =
  {
    font,
    rd_raster_flags_from_slot(RD_FontSlot_Code),
    rd_rgba_from_code_color_slot(RD_CodeColorSlot_CodeDefault),
    font_size,
  };
  TXT_TokenArray tokens = uishell_text_token_array_from_visual_line(arena, info, visual_line);
  U64 cursor = visual_line->range.min;
  for(U64 token_idx = 0; token_idx < tokens.count; token_idx += 1)
  {
    TXT_Token *token = &tokens.v[token_idx];
    if(cursor < token->range.min)
    {
      dr_fstrs_push_new(arena, &result, &fstr_params, str8_substr(data, r1u64(cursor, token->range.min)));
    }
    RD_CodeColorSlot token_color_slot = rd_code_color_slot_from_txt_token_kind(token->kind);
    dr_fstrs_push_new(arena, &result, &fstr_params, str8_substr(data, token->range),
                      .color = rd_rgba_from_code_color_slot(token_color_slot));
    cursor = token->range.max;
  }
  if(cursor < visual_line->range.max || result.node_count == 0)
  {
    dr_fstrs_push_new(arena, &result, &fstr_params, str8_substr(data, r1u64(cursor, visual_line->range.max)));
  }
  return result;
}

internal UIShell_TextSliceSignal
uishell_text_slice(UIShell_TextSliceParams *params, TxtPt *cursor, TxtPt *mark, S64 *preferred_column, String8 string)
{
  UIShell_TextSliceSignal result = {0};
  Temp scratch = scratch_begin(0, 0);
  B32 is_focused = ui_is_focus_active();
  F32 text_padding_px = params->font_size*0.75f;
  Vec4F32 selection_color = ui_color_from_name(str8_lit("selection"));
  Vec4F32 cursor_color = ui_color_from_name(str8_lit("cursor"));
  if(!is_focused)
  {
    selection_color.w *= 0.5f;
    cursor_color.w *= 0.5f;
  }
  
  UI_Box *top_container_box = &ui_nil_box;
  {
    ui_set_next_child_layout_axis(Axis2_X);
    ui_set_next_pref_width(ui_px(params->line_text_max_width_px, 1.f));
    ui_set_next_pref_height(ui_px(params->line_height_px*params->line_count, 1.f));
    top_container_box = ui_build_box_from_string(UI_BoxFlag_DisableFocusEffects|UI_BoxFlag_DrawBorder, string);
  }
  
  if(params->show_line_numbers) UI_Parent(top_container_box) UI_Focus(UI_FocusKind_Off)
  {
    ui_set_next_pref_width(ui_px(params->line_num_width_px, 1.f));
    ui_set_next_pref_height(ui_px(params->line_height_px*params->line_count, 1.f));
    ui_set_next_child_layout_axis(Axis2_Y);
    UI_Box *line_num_column = ui_build_box_from_string(UI_BoxFlag_DrawSideRight, str8_lit("line_nums"));
    UI_Parent(line_num_column)
      UI_PrefHeight(ui_px(params->line_height_px, 1.f))
      RD_Font(RD_FontSlot_Code)
      UI_FontSize(params->font_size)
      UI_TextAlignment(UI_TextAlign_Right)
      UI_CornerRadius(0)
    {
      TxtRng selection_rng = txt_rng(*cursor, *mark);
      for(U64 line_idx = 0; line_idx < params->line_count; line_idx += 1)
      {
        UIShell_TextVisualLine *visual_line = &params->lines[line_idx];
        B32 line_is_selected = (selection_rng.min.line <= visual_line->line_num &&
                                visual_line->line_num <= selection_rng.max.line);
        UI_TagF(line_is_selected ? "" : "weak")
        {
          UI_Box *line_num_box = ui_build_box_from_stringf(UI_BoxFlag_DrawText, "###line_num_%I64u", line_idx);
          if(visual_line->first_in_line)
          {
            ui_box_equip_display_string(line_num_box, push_str8f(scratch.arena, "%I64d", visual_line->line_num));
          }
          else
          {
            ui_box_equip_display_string(line_num_box, str8_zero());
          }
        }
      }
    }
  }
  
  UI_Box *text_container_box = &ui_nil_box;
  UI_Parent(top_container_box) UI_Focus(UI_FocusKind_Off)
  {
    ui_set_next_hover_cursor(WM_Cursor_IBar);
    ui_set_next_pref_width(ui_px(ClampBot(params->font_size*8.f, params->line_text_max_width_px-params->line_num_width_px), 1.f));
    ui_set_next_pref_height(ui_px(params->line_height_px*params->line_count, 1.f));
    text_container_box = ui_build_box_from_string(UI_BoxFlag_Clickable, str8_lit("text_container"));
  }
  
  TxtPt mouse_pt = {0};
  TxtRng mouse_token_rng = {0};
  TxtRng mouse_line_rng = {0};
  if(params->line_count != 0)
  {
    Vec2F32 mouse = ui_mouse();
    S64 mouse_line_idx = (S64)((mouse.y - text_container_box->rect.y0) / params->line_height_px);
    mouse_line_idx = Clamp(0, mouse_line_idx, (S64)params->line_count-1);
    UIShell_TextVisualLine *visual_line = &params->lines[mouse_line_idx];
    String8 visual_string = str8_substr(params->text_data, visual_line->range);
    Rng1U64 source_line_range = params->text_info->lines_ranges[visual_line->line_num-1];
    S64 source_col_min = (S64)(visual_line->range.min-source_line_range.min)+1;
    S64 source_col_max = (S64)(visual_line->range.max-source_line_range.min)+1;
    S64 local_column = fnt_char_pos_from_tag_size_string_p(params->font, params->font_size, 0, params->tab_size, visual_string, mouse.x-text_container_box->rect.x0-text_padding_px)+1;
    mouse_pt = txt_pt(visual_line->line_num, Clamp(source_col_min, source_col_min+local_column-1, source_col_max));
    mouse_line_rng = uishell_text_rng_from_visual_line(params->text_info, visual_line);
    
    TXT_TokenArray tokens = uishell_text_token_array_from_visual_line(scratch.arena, params->text_info, visual_line);
    U64 mouse_off = source_line_range.min + (U64)(mouse_pt.column-1);
    mouse_token_rng = txt_rng(mouse_pt, mouse_pt);
    for(U64 token_idx = 0; token_idx < tokens.count; token_idx += 1)
    {
      TXT_Token *token = &tokens.v[token_idx];
      if(contains_1u64(token->range, mouse_off))
      {
        mouse_token_rng = txt_rng(txt_pt(visual_line->line_num, (S64)(token->range.min-source_line_range.min)+1),
                                  txt_pt(visual_line->line_num, (S64)(token->range.max-source_line_range.min)+1));
        break;
      }
    }
    result.mouse_pt = mouse_pt;
  }
  
  UI_Signal text_container_sig = ui_signal_from_box(text_container_box);
  result.base = text_container_sig;
  if(params->line_count != 0)
  {
    TxtRng mouse_drag_rng = txt_rng(mouse_pt, mouse_pt);
    if(text_container_sig.f & UI_SignalFlag_LeftTripleDragging)
    {
      mouse_drag_rng = mouse_line_rng;
    }
    else if(text_container_sig.f & UI_SignalFlag_LeftDoubleDragging)
    {
      mouse_drag_rng = mouse_token_rng;
    }
    if(ui_dragging(text_container_sig))
    {
      if(ui_pressed(text_container_sig))
      {
        *cursor = mouse_drag_rng.max;
        *mark = mouse_drag_rng.min;
      }
      if(txt_pt_less_than(mouse_pt, *mark))
      {
        *cursor = mouse_drag_rng.min;
      }
      else
      {
        *cursor = mouse_drag_rng.max;
      }
      *preferred_column = cursor->column;
    }
  }
  
  UI_Parent(text_container_box) UI_Focus(UI_FocusKind_Off)
  {
    ui_set_next_pref_height(ui_px(params->line_height_px*params->line_count, 1.f));
    UI_WidthFill
      UI_Column
      UI_PrefHeight(ui_px(params->line_height_px, 1.f))
      RD_Font(RD_FontSlot_Code)
      UI_FontSize(params->font_size)
      UI_CornerRadius(0)
    {
      TxtRng selection_rng = txt_rng(*cursor, *mark);
      for(U64 line_idx = 0; line_idx < params->line_count; line_idx += 1)
      {
        UIShell_TextVisualLine *visual_line = &params->lines[line_idx];
        String8 line_string = str8_substr(params->text_data, visual_line->range);
        DR_FStrList line_fstrs = uishell_text_fstrs_from_visual_line(scratch.arena, params->text_info, params->text_data, visual_line, params->font, params->font_size);
        ui_set_next_text_padding(text_padding_px);
        ui_set_next_tab_size(params->tab_size);
        UI_Box *line_box = ui_build_box_from_stringf(UI_BoxFlag_DisableTextTrunc|UI_BoxFlag_DrawText|UI_BoxFlag_DisableIDString, "line_%I64u", line_idx);
        ui_box_equip_display_fstrs(line_box, &line_fstrs);
        
        DR_Bucket *line_bucket = dr_bucket_make();
        dr_push_bucket(line_bucket);
        
        if(params->search_query.size != 0)
        {
          for(U64 needle_pos = 0; needle_pos < line_string.size;)
          {
            needle_pos = str8_find_needle(line_string, needle_pos, params->search_query, StringMatchFlag_CaseInsensitive);
            if(needle_pos < line_string.size)
            {
              Rng1U64 match_range = r1u64(needle_pos, needle_pos+params->search_query.size);
              Rng1F32 match_px_rng =
              {
                .min = fnt_dim_from_tag_size_string(line_box->font, line_box->font_size, 0, params->tab_size, str8_prefix(line_string, match_range.min)).x,
                .max = fnt_dim_from_tag_size_string(line_box->font, line_box->font_size, 0, params->tab_size, str8_prefix(line_string, match_range.max)).x,
              };
              Vec4F32 color = ui_color_from_name(str8_lit("background"));
              color.w *= 0.25f;
              dr_rect(r2f32p(ui_box_text_position(line_box).x+match_px_rng.min,
                             line_box->rect.y0,
                             ui_box_text_position(line_box).x+match_px_rng.max+2.f,
                             line_box->rect.y1),
                      color, 4.f, 0, 1.f);
              needle_pos += 1;
            }
          }
        }
        
        {
          TxtRng visual_txt_rng = uishell_text_rng_from_visual_line(params->text_info, visual_line);
          TxtRng selection_in_line = txt_rng_intersect(selection_rng, visual_txt_rng);
          if(!txt_pt_match(selection_in_line.min, selection_in_line.max) &&
             txt_pt_less_than(selection_in_line.min, selection_in_line.max))
          {
            Rng1U64 source_line_range = params->text_info->lines_ranges[visual_line->line_num-1];
            S64 visual_col_min = (S64)(visual_line->range.min-source_line_range.min)+1;
            Rng1S64 selection_col_rng =
            {
              .min = Clamp(visual_col_min, selection_in_line.min.column, (S64)(visual_col_min+line_string.size)),
              .max = Clamp(visual_col_min, selection_in_line.max.column, (S64)(visual_col_min+line_string.size)),
            };
            Rng1F32 selection_px_rng =
            {
              .min = fnt_dim_from_tag_size_string(line_box->font, line_box->font_size, 0, params->tab_size, str8_prefix(line_string, selection_col_rng.min-visual_col_min)).x,
              .max = fnt_dim_from_tag_size_string(line_box->font, line_box->font_size, 0, params->tab_size, str8_prefix(line_string, selection_col_rng.max-visual_col_min)).x,
            };
            dr_rect(r2f32p(ui_box_text_position(line_box).x+selection_px_rng.min-2.f,
                           floor_f32(line_box->rect.y0)-1.f,
                           ui_box_text_position(line_box).x+selection_px_rng.max+2.f,
                           ceil_f32(line_box->rect.y1)+1.f),
                    selection_color, params->font_size*0.35f, 0, 1.f);
          }
        }
        
        if(cursor->line == visual_line->line_num)
        {
          Rng1U64 source_line_range = params->text_info->lines_ranges[visual_line->line_num-1];
          S64 visual_col_min = (S64)(visual_line->range.min-source_line_range.min)+1;
          S64 visual_col_max = (S64)(visual_line->range.max-source_line_range.min)+1;
          if(visual_col_min <= cursor->column && cursor->column <= visual_col_max)
          {
            U64 prefix_size = (U64)(cursor->column-visual_col_min);
            Vec2F32 advance = fnt_dim_from_tag_size_string(line_box->font, line_box->font_size, 0, params->tab_size, str8_prefix(line_string, prefix_size));
            F32 cursor_thickness = ClampBot(1.f, floor_f32(line_box->font_size/10.f));
            dr_rect(r2f32p(ui_box_text_position(line_box).x+advance.x,
                           line_box->rect.y0-params->font_size*0.125f,
                           ui_box_text_position(line_box).x+advance.x+cursor_thickness,
                           line_box->rect.y1+params->font_size*0.125f),
                    cursor_color, 1.f, 0, 0.f);
          }
        }
        
        if(line_bucket->passes.count != 0)
        {
          ui_box_equip_draw_bucket(line_box, line_bucket);
        }
        dr_pop_bucket();
      }
    }
  }
  
  scratch_end(scratch);
  return result;
}

// The text view's lines as an Embedded View (#622): a code Block in Rich
// Text. No bar, no wrapping, and no scroll region of its own: its parent
// says where it is, which part of it shows, and how far it is scrolled, and
// only the lines in that part are built.
typedef struct UIShell_TextEmbedParams UIShell_TextEmbedParams;
struct UIShell_TextEmbedParams
{
  TXT_TextInfo *info;
  String8 data;
  // In the parent's coordinates: the embed's rect, and what of it shows.
  Rng2F32 rect;
  Rng2F32 visible;
  Vec2F32 scroll;
  B32 show_line_numbers;
  String8 search_query;
};

typedef struct UIShell_TextEmbedSignal UIShell_TextEmbedSignal;
struct UIShell_TextEmbedSignal
{
  UI_Signal base;
  Rng1S64 lines_built;
};

// Measures the text view's rows, in its own font: what an embed's height is
// made of.
internal F32
uishell_text_row_height(void)
{
  return rd_font_size()*1.45f;
}

// An embed's whole size, and where its first column is. Its parent scrolls
// it, so it needs these before the embed is built.
typedef struct UIShell_TextEmbedExtent UIShell_TextEmbedExtent;
struct UIShell_TextEmbedExtent
{
  Vec2F32 content_dim;
  F32 line_num_width;
  F32 text_x;
};

internal UIShell_TextEmbedExtent
uishell_text_embed_extent(TXT_TextInfo *info, B32 show_line_numbers)
{
  UIShell_TextEmbedExtent result = {0};
  F32 font_size = rd_font_size();
  F32 advance = fnt_column_size_from_tag_size(rd_font_from_slot(RD_FontSlot_Code), font_size);
  result.line_num_width = show_line_numbers ? floor_f32(advance*(log10(ClampBot(1, info->lines_count))+3)) : 0;
  // The slice pads its text by three quarters of the font size each side.
  result.text_x = result.line_num_width + font_size*0.75f;
  result.content_dim = v2f32(result.line_num_width + advance*info->lines_max_size + font_size*1.5f, uishell_text_row_height()*info->lines_count);
  return result;
}

internal UIShell_TextEmbedSignal
uishell_text_embed(UIShell_TextEmbedParams *p, UIShell_TextViewState *tv, String8 key_string)
{
  UIShell_TextEmbedSignal result = {0};
  Temp scratch = scratch_begin(0, 0);
  FNT_Tag font = rd_font_from_slot(RD_FontSlot_Code);
  F32 font_size = rd_font_size();
  F32 row_height = uishell_text_row_height();
  F32 advance = fnt_column_size_from_tag_size(font, font_size);
  U64 line_count = p->info->lines_count;
  UIShell_TextEmbedExtent extent = uishell_text_embed_extent(p->info, p->show_line_numbers);
  // Unwrapped, row i is line i+1: only the rows that show are built.
  UIShell_TextVisualLineArray lines = {0};
  lines.count = line_count;
  tv->cursor.line = Clamp(1, tv->cursor.line, ClampBot(1, (S64)line_count));
  tv->mark.line = Clamp(1, tv->mark.line, ClampBot(1, (S64)line_count));
  F32 top = p->visible.y0 - p->rect.y0 + p->scroll.y, bottom = p->visible.y1 - p->rect.y0 + p->scroll.y;
  S64 first = Clamp(0, (S64)floor_f32(top/row_height), (S64)lines.count);
  S64 opl = Clamp(first, (S64)ceil_f32(bottom/row_height), (S64)lines.count);
  result.lines_built = r1s64(first, opl);
  UIShell_TextVisualLine *shown = push_array(scratch.arena, UIShell_TextVisualLine, (U64)(opl - first));
  for(S64 row = first; row < opl; row += 1)
  {
    Rng1U64 range = uishell_text_range_without_line_end(p->data, p->info->lines_ranges[row]);
    shown[row - first] = (UIShell_TextVisualLine){row+1, range, 1};
  }
  UI_Box *clip = &ui_nil_box;
  UI_Rect(p->rect) { clip = ui_build_box_from_string(UI_BoxFlag_Floating|UI_BoxFlag_Clip, key_string); }
  UI_Parent(clip) UI_Focus(UI_FocusKind_On)
  {
    F32 width = Max(extent.content_dim.x, dim_2f32(p->rect).x + p->scroll.x);
    UI_Box *at = &ui_nil_box;
    UI_Rect(r2f32p(-p->scroll.x, first*row_height - p->scroll.y, width - p->scroll.x, opl*row_height - p->scroll.y))
    {
      at = ui_build_box_from_string(UI_BoxFlag_Floating, str8_lit("text_embed_lines"));
    }
    UI_Parent(at) if(opl > first)
    {
      UIShell_TextSliceParams slice = {0};
      slice.lines = shown;
      slice.line_count = (U64)(opl - first);
      slice.text_info = p->info;
      slice.text_data = p->data;
      slice.font = font;
      slice.font_size = font_size;
      slice.tab_size = advance*4.f;
      slice.search_query = p->search_query;
      slice.line_height_px = row_height;
      slice.line_num_width_px = extent.line_num_width;
      slice.line_text_max_width_px = width;
      slice.show_line_numbers = p->show_line_numbers;
      result.base = uishell_text_slice(&slice, &tv->cursor, &tv->mark, &tv->preferred_column, str8_lit("text_slice")).base;
    }
  }
  scratch_end(scratch);
  return result;
}

internal S64
uishell_text_visual_row_from_line(UIShell_TextVisualLineArray *lines, S64 line_num)
{
  // Rows are in line order: the first row of `line_num`, or 0 if none.
  U64 lo = 0, hi = lines->count;
  while(lo < hi)
  {
    U64 mid = lo + (hi - lo)/2;
    if(lines->v[mid].line_num < line_num) { lo = mid + 1; } else { hi = mid; }
  }
  S64 result = (lo < lines->count && lines->v[lo].line_num == line_num) ? (S64)lo : 0;
  return result;
}

internal S64
uishell_text_line_from_needle(String8 data, TXT_TextInfo *info, String8 needle, S64 start_line, S32 direction, TxtPt *pt_out)
{
  S64 result = 0;
  if(needle.size != 0 && info->lines_count != 0)
  {
    S64 line_count = (S64)info->lines_count;
    start_line = Clamp(1, start_line, line_count);
    for(S64 step_idx = 0; step_idx < line_count; step_idx += 1)
    {
      S64 line_num = start_line + step_idx*direction;
      while(line_num < 1)          { line_num += line_count; }
      while(line_count < line_num) { line_num -= line_count; }
      String8 line = str8_substr(data, info->lines_ranges[line_num-1]);
      U64 needle_pos = str8_find_needle(line, 0, needle, StringMatchFlag_CaseInsensitive);
      if(needle_pos < line.size)
      {
        result = line_num;
        if(pt_out != 0)
        {
          *pt_out = txt_pt(line_num, (S64)needle_pos+1);
        }
        break;
      }
    }
  }
  return result;
}

internal void
uishell_text_view_release(void *user_data)
{
  UIShell_TextViewState *tv = (UIShell_TextViewState *)user_data;
  if(tv->value_root.u64[0] != 0) { c_root_release(tv->value_root); }
  tv->value_root = (C_Root){0};
  tv->value_hash = u128_zero();
  uishell_text_layout_release(&tv->layout);
}

// The text view over `text_key`'s text, in `ctx`'s rect: what a file's, a
// value's and an agent task output's View show. `file_path` and `props`
// name its file, if it has one.
internal void
uishell_text_view_body(WH_ViewContext *ctx, UIShell_TextViewState *tv, C_Key text_key, TXT_LangKind lang_kind, String8 file_path, FileProperties props)
{
  Rng2F32 rect = ctx->rect;
  Temp scratch = scratch_begin(0, 0);
  Access *access = access_open();
  B32 file_is_missing = (file_path.size != 0 && props.modified == 0);
  U128 hash = {0};
  TXT_TextInfo info = txt_text_info_from_key_lang(access, text_key, lang_kind, &hash);
  String8 data = c_data_from_hash(access, hash);
  S64 line_count = (S64)info.lines_count;
  // the content hash is this view's producer version: workspace previews
  // preserve until it (or any sibling view's version) changes
  rd_workspace_surface_contribute_version(hash.u64[0] ^ hash.u64[1] ^ (U64)info.lines_count);
  UI_ScrollPt2 scroll_pos = rd_view_scroll_pos();
  F32 main_font_size = rd_font_size();
  F32 row_height_px = main_font_size*1.45f;
  F32 bottom_bar_height = main_font_size*2.f;
  F32 top_margin_px = floor_f32(main_font_size*0.35f);
  Vec2F32 rect_dim = dim_2f32(rect);
  Vec2F32 list_dim = v2f32(rect_dim.x, Max(row_height_px, rect_dim.y-bottom_bar_height-top_margin_px));
  FNT_Tag code_font = rd_font_from_slot(RD_FontSlot_Code);
  F32 code_font_size = main_font_size;
  F32 code_glyph_advance = fnt_column_size_from_tag_size(code_font, code_font_size);
  B32 do_line_numbers = wh_view_setting_b32(ctx, str8_lit("show_line_numbers"));
  B32 do_wrap = wh_view_setting_b32(ctx, str8_lit("line_wrapping"));
  UI_ScrollRegion text_region = ui_scroll_region_layout(ui_scroll_region_params(r2f32p(0, 0, list_dim.x, list_dim.y),
                                                                               UI_ScrollAxisPolicy_Off, UI_ScrollAxisPolicy_Always));
  F32 line_num_width_px = do_line_numbers ? floor_f32(code_glyph_advance*(log10(ClampBot(1, line_count))+3)) : 0;
  F32 text_right_margin_px = main_font_size;
  F32 text_area_width_px = ClampBot(code_glyph_advance*16, dim_2f32(text_region.viewport).x-line_num_width_px-text_right_margin_px);
  U64 max_bytes_per_visual_line = ClampBot(8, (U64)(text_area_width_px/ClampBot(1, code_glyph_advance)));
  
  if(!tv->initialized)
  {
    tv->initialized = 1;
    tv->cursor.line = rd_view_setting_value_from_name(str8_lit("cursor_line")).s64;
    tv->cursor.column = rd_view_setting_value_from_name(str8_lit("cursor_column")).s64;
    tv->mark.line = rd_view_setting_value_from_name(str8_lit("mark_line")).s64;
    tv->mark.column = rd_view_setting_value_from_name(str8_lit("mark_column")).s64;
    tv->preferred_column = tv->cursor.column;
    if(tv->cursor.line == 0) { tv->cursor.line = 1; }
    if(tv->cursor.column == 0) { tv->cursor.column = 1; }
    if(tv->mark.line == 0)   { tv->mark = tv->cursor; }
    if(tv->mark.column == 0) { tv->mark.column = tv->cursor.column; }
  }
  tv->cursor.line = Clamp(1, tv->cursor.line, ClampBot(1, line_count));
  tv->mark.line = Clamp(1, tv->mark.line, ClampBot(1, line_count));
  String8 cursor_line_string = txt_string_from_info_data_line_num(&info, data, tv->cursor.line);
  String8 mark_line_string = txt_string_from_info_data_line_num(&info, data, tv->mark.line);
  tv->cursor.column = Clamp(1, tv->cursor.column, (S64)cursor_line_string.size+1);
  tv->mark.column = Clamp(1, tv->mark.column, (S64)mark_line_string.size+1);
  
  for(UIShell_Cmd *cmd = 0; uishell_next_view_cmd(&cmd);)
  {
    if(str8_match(cmd->name, str8_lit("center_cursor"), 0))
    {
      tv->center_cursor = 1;
    }
    else if(str8_match(cmd->name, str8_lit("contain_cursor"), 0))
    {
      tv->contain_cursor = 1;
    }
    else if(str8_match(cmd->name, str8_lit("goto_line"), 0))
    {
      tv->cursor = tv->mark = txt_pt(Clamp(1, cmd->regs->cursor.line, ClampBot(1, line_count)), 1);
      tv->center_cursor = 1;
    }
    else if(str8_match(cmd->name, str8_lit("search"), 0) ||
            str8_match(cmd->name, str8_lit("find_next"), 0))
    {
      String8 needle = cmd->regs->string.size != 0 ? cmd->regs->string : rd_view_query_input();
      TxtPt found_pt = {0};
      S64 line_num = uishell_text_line_from_needle(data, &info, needle, tv->cursor.line+1, +1, &found_pt);
      if(line_num != 0)
      {
        tv->mark = found_pt;
        tv->cursor = txt_pt(found_pt.line, found_pt.column+(S64)needle.size);
        tv->preferred_column = tv->cursor.column;
        tv->center_cursor = 1;
      }
    }
    else if(str8_match(cmd->name, str8_lit("search_backwards"), 0) ||
            str8_match(cmd->name, str8_lit("find_prev"), 0))
    {
      String8 needle = cmd->regs->string.size != 0 ? cmd->regs->string : rd_view_query_input();
      TxtPt found_pt = {0};
      S64 line_num = uishell_text_line_from_needle(data, &info, needle, tv->cursor.line-1, -1, &found_pt);
      if(line_num != 0)
      {
        tv->mark = found_pt;
        tv->cursor = txt_pt(found_pt.line, found_pt.column+(S64)needle.size);
        tv->preferred_column = tv->cursor.column;
        tv->center_cursor = 1;
      }
    }
  }
  
  UIShell_TextVisualLineArray visual_lines = {0};
  if(info.lines_count != 0)
  {
    uishell_text_layout_update(&tv->layout, hash, data, &info, do_wrap ? max_bytes_per_visual_line : max_U64,
                               code_font, code_font_size, code_glyph_advance*4.f);
    visual_lines.v = tv->layout.v;
    visual_lines.count = tv->layout.count;
  }
  S64 visible_visual_line_count = ClampBot(1, (S64)(list_dim.y/row_height_px));
  Rng1S64 scroll_idx_rng = r1s64(0, ClampBot(0, (S64)visual_lines.count-1));
  
  UI_Focus(UI_FocusKind_On) if(ui_is_focus_active() && info.lines_count != 0)
  {
    B32 changed = rd_do_txt_controls(&info, data, ClampBot(visible_visual_line_count, 10)-10, &tv->cursor, &tv->mark, &tv->preferred_column);
    if(changed)
    {
      tv->contain_cursor = 1;
    }
  }
  
  if(tv->center_cursor && visual_lines.count != 0)
  {
    tv->center_cursor = 0;
    S64 visual_row_idx = uishell_text_visual_row_from_line(&visual_lines, tv->cursor.line);
    ui_scroll_pt_target_idx(&scroll_pos.y, clamp_1s64(scroll_idx_rng, visual_row_idx-visible_visual_line_count/2));
  }
  
  if(tv->contain_cursor && visual_lines.count != 0)
  {
    tv->contain_cursor = 0;
    S64 visual_row_idx = uishell_text_visual_row_from_line(&visual_lines, tv->cursor.line);
    Rng1S64 visible_rng = r1s64(scroll_pos.y.idx, scroll_pos.y.idx + visible_visual_line_count);
    if(visual_row_idx < visible_rng.min)
    {
      ui_scroll_pt_target_idx(&scroll_pos.y, clamp_1s64(scroll_idx_rng, visual_row_idx));
    }
    else if(visible_rng.max <= visual_row_idx)
    {
      ui_scroll_pt_target_idx(&scroll_pos.y, clamp_1s64(scroll_idx_rng, visual_row_idx-visible_visual_line_count+1));
    }
  }
  
  UI_WidthFill UI_HeightFill UI_Column
  {
    if(file_is_missing)
    {
      UI_WidthFill UI_HeightFill UI_Column UI_Padding(ui_pct(1, 0))
      {
        UI_PrefWidth(ui_children_sum(1)) UI_PrefHeight(ui_em(3, 1))
          UI_Row UI_Padding(ui_pct(1, 0))
          UI_PrefWidth(ui_text_dim(1, 1))
          UI_TagF("weak")
        {
          RD_Font(RD_FontSlot_Icons) ui_label(rd_icon_kind_text_table[RD_IconKind_WarningBig]);
          ui_labelf("Could not find \"%S\".", file_path);
        }
      }
    }
    else if(props.size != 0 && info.lines_count == 0 && u128_match(hash, u128_zero()))
    {
      rd_store_view_loading_info(1, info.bytes_processed, info.bytes_to_process);
      UI_WidthFill UI_HeightFill UI_Column UI_Padding(ui_pct(1, 0))
      {
        UI_PrefWidth(ui_children_sum(1)) UI_PrefHeight(ui_em(3, 1))
          UI_Row UI_Padding(ui_pct(1, 0))
          UI_PrefWidth(ui_text_dim(1, 1))
          UI_TagF("weak")
        {
          UI_TagF("weak") ui_label(str8_lit("Loading..."));
        }
      }
    }
    else if(line_count == 0)
    {
      UI_WidthFill UI_HeightFill UI_Column UI_Padding(ui_pct(1, 0))
      {
        UI_PrefWidth(ui_children_sum(1)) UI_PrefHeight(ui_em(3, 1))
          UI_Row UI_Padding(ui_pct(1, 0))
          UI_PrefWidth(ui_text_dim(1, 1))
          UI_TagF("weak")
        {
          UI_TagF("weak") ui_label(str8_lit("Empty file"));
        }
      }
    }
    else
    {
      rd_store_view_loading_info(0, 0, 0);
      Rng1S64 visible_visual_line_rng = {0};
      UI_ScrollListParams scroll_list_params = {0};
      scroll_list_params.flags = UI_ScrollListFlag_All;
      scroll_list_params.row_height_px = row_height_px;
      scroll_list_params.dim_px = list_dim;
      scroll_list_params.item_range = r1s64(0, (S64)visual_lines.count);
      scroll_list_params.cursor_range = r2s64(v2s64(0, 0), v2s64(0, 0));
      UI_ScrollListSignal scroll_list_sig = {0};
      ui_spacer(ui_px(top_margin_px, 1.f));
      UI_ScrollList(&scroll_list_params, &scroll_pos.y, 0, 0, &visible_visual_line_rng, &scroll_list_sig)
      {
        if(visible_visual_line_rng.max > visible_visual_line_rng.min)
        {
          Rng1S64 clamped_visible_rng = r1s64(Clamp(0, visible_visual_line_rng.min, (S64)visual_lines.count),
                                              Clamp(0, visible_visual_line_rng.max, (S64)visual_lines.count));
          U64 visible_count = (U64)dim_1s64(clamped_visible_rng);
          UIShell_TextSliceParams slice_params = {0};
          slice_params.lines                  = visual_lines.v + clamped_visible_rng.min;
          slice_params.line_count             = visible_count;
          slice_params.text_info              = &info;
          slice_params.text_data              = data;
          slice_params.font                   = code_font;
          slice_params.font_size              = code_font_size;
          slice_params.tab_size               = code_glyph_advance*4.f;
          slice_params.search_query           = rd_view_query_input();
          slice_params.line_height_px         = row_height_px;
          slice_params.line_num_width_px      = line_num_width_px;
          slice_params.line_text_max_width_px = ClampBot(code_glyph_advance*32.f, dim_2f32(text_region.viewport).x);
          slice_params.show_line_numbers      = do_line_numbers;
          UI_Focus(UI_FocusKind_On)
          {
            UIShell_TextSliceSignal sig = uishell_text_slice(&slice_params, &tv->cursor, &tv->mark, &tv->preferred_column, str8_lit("text_slice"));
            if(ui_pressed(sig.base))
            {
              uishell_cmd("focus_panel");
            }
            if(ui_dragging(sig.base) && sig.base.event_flags == 0)
            {
              if(!contains_2f32(sig.base.box->rect, ui_mouse()))
              {
                tv->contain_cursor = 1;
              }
            }
          }
        }
      }
      
      UI_FontSize(main_font_size) UI_TagF(".")
      {
        ui_set_next_flags(UI_BoxFlag_DrawBackground);
        UI_PrefHeight(ui_px(bottom_bar_height, 1.f))
          UI_WidthFill
          UI_Row
          UI_TextAlignment(UI_TextAlign_Center)
          UI_PrefWidth(ui_text_dim(10, 1))
          UI_TagF("weak")
        {
          RD_Font(RD_FontSlot_Code)
          {
            if(file_path.size != 0)
            {
              ui_label(file_path);
              ui_spacer(ui_em(1.5f, 1.f));
            }
            ui_labelf("Line: %I64d, Column: %I64d", tv->cursor.line, tv->cursor.column);
            ui_spacer(ui_pct(1, 0));
            ui_labelf("%S", str8_from_memory_size(scratch.arena, props.size));
            ui_labelf("%I64d lines", line_count);
            ui_labelf("(read only)");
            ui_labelf("%s",
                      info.line_end_kind == TXT_LineEndKind_LF   ? "lf" :
                      info.line_end_kind == TXT_LineEndKind_CRLF ? "crlf" :
                      "bin");
          }
        }
      }
    }
  }
  
  uishell_regs()->file_path = file_path;
  uishell_regs()->text_key = text_key;
  uishell_regs()->lang_kind = lang_kind;
  uishell_regs()->cursor = tv->cursor;
  uishell_regs()->mark = tv->mark;
  rd_store_view_scroll_pos(scroll_pos);
  rd_store_view_param_s64(str8_lit("cursor_line"), tv->cursor.line);
  rd_store_view_param_s64(str8_lit("cursor_column"), tv->cursor.column);
  rd_store_view_param_s64(str8_lit("mark_line"), tv->mark.line);
  rd_store_view_param_s64(str8_lit("mark_column"), tv->mark.column);
  access_close(access);
  scratch_end(scratch);
}

WH_VIEW_UI_FUNCTION_DEF(shell_text)
{
  E_Eval eval = ctx->legacy_eval;
  Temp scratch = scratch_begin(0, 0);
  UIShell_TextViewState *tv = wh_view_state(ctx, UIShell_TextViewState);
  
  String8 file_path = rd_file_path_from_eval(scratch.arena, eval);
  FileProperties props = properties_from_file_path(file_path);
  Rng1U64 range = rd_space_range_from_eval(eval);
  C_Key text_key = rd_key_from_eval_space_range(eval.space, range, 1);
  // The text view sets no other release hook; its user data is `tv`.
  rd_view_state_from_view(ctx->settings.view, 0)->release_user_data = uishell_text_view_release;
  String8 value = wh_view_setting(ctx, str8_lit("text"));
  if(value.size == 0 && tv->value_root.u64[0] != 0) { uishell_text_view_release(tv); }
  if(file_path.size == 0 && value.size != 0)
  {
    if(tv->value_root.u64[0] == 0)
    {
      tv->value_root = c_root_alloc();
    }
    text_key = c_key_make(tv->value_root, c_id_make(0, 0));
    U128 value_hash = u128_hash_from_str8(value);
    if(!u128_match(value_hash, tv->value_hash))
    {
      Arena *data_arena = arena_alloc();
      tv->value_hash = c_submit_data(text_key, &data_arena, push_str8_copy(data_arena, value));
    }
  }
  TXT_LangKind lang_kind = TXT_LangKind_Null;
  String8 lang = wh_view_setting(ctx, str8_lit("lang"));
  if(lang.size != 0)
  {
    lang_kind = txt_lang_kind_from_extension(lang);
  }
  else
  {
    lang_kind = rd_lang_kind_from_eval(eval);
  }
  uishell_text_view_body(ctx, tv, text_key, lang_kind, file_path, props);
  scratch_end(scratch);
}

////////////////////////////////
//~ rjf: Terminal View

internal U16
uishell_terminal_cleat_modifiers_from_wm(WM_Modifiers modifiers)
{
  U16 result = 0;
  if(modifiers & WM_Modifier_Shift) { result |= CLEAT_MOD_SHIFT; }
  if(modifiers & WM_Modifier_Ctrl)  { result |= CLEAT_MOD_CTRL; }
  if(modifiers & WM_Modifier_Alt)   { result |= CLEAT_MOD_ALT; }
  if(modifiers & WM_Modifier_Super) { result |= CLEAT_MOD_SUPER; }
  return result;
}

// The provider's transport diagnostics (cleat_provider_transport_state):
// whether it is retrying, and its last error and admission warning.
typedef struct UIShell_CleatTransportState UIShell_CleatTransportState;
struct UIShell_CleatTransportState
{
  B32 retrying;
  String8 error;
  String8 warning;
};

// A transport text for display on one line: the error is a command's own
// stderr line, so control characters (escape sequences among them) read as
// spaces.
internal String8
uishell_cleat_transport_text(Arena *arena, U8 *text, U64 len)
{
  String8 out = push_str8_copy(arena, str8(text, len));
  for(U64 i = 0; i < out.size; i++)
  {
    if(out.str[i] < 0x20 || out.str[i] == 0x7f) { out.str[i] = ' '; }
  }
  return out;
}

// Only a state that says it is retrying keeps the pill waiting: a state that
// can't be read reads as given up, with a reason, so the reconnect stays
// reachable.
internal UIShell_CleatTransportState
uishell_cleat_transport_state(Arena *arena, cleat_provider *provider)
{
  if(provider == 0) { return (UIShell_CleatTransportState){0}; }
  U8 error[1024];
  U8 warning[1024];
  cleat_transport_state raw =
  {
    .size = sizeof(raw),
    .error = error, .error_capacity = sizeof(error),
    .warning = warning, .warning_capacity = sizeof(warning),
  };
  UIShell_CleatTransportState state = {0};
  if(!cleat_provider_transport_state(provider, &raw))
  {
    state.error = str8_lit("transport state unreadable");
    return state;
  }
  state.retrying = raw.retrying;
  state.error = uishell_cleat_transport_text(arena, error, Min(raw.error_len, sizeof(error)));
  state.warning = uishell_cleat_transport_text(arena, warning, Min(raw.warning_len, sizeof(warning)));
  return state;
}

internal WM_Key uishell_terminal_key_from_ui_event(UI_Event *evt);

internal B32
uishell_terminal_cleat_key_from_wm_key(WM_Key key, U32 *kind_out, U32 *code_out)
{
  B32 result = 1;
  U32 kind = CLEAT_KEY_NAMED;
  U32 code = 0;
  switch(key)
  {
    default:{result = 0;}break;
    case WM_Key_Return:{code = CLEAT_KEY_ENTER;}break;
    case WM_Key_Esc:{code = CLEAT_KEY_ESCAPE;}break;
    case WM_Key_Backspace:{code = CLEAT_KEY_BACKSPACE;}break;
    case WM_Key_Tab:{code = CLEAT_KEY_TAB;}break;
    case WM_Key_Delete:{code = CLEAT_KEY_DELETE;}break;
    case WM_Key_Insert:{code = CLEAT_KEY_INSERT;}break;
    case WM_Key_Home:{code = CLEAT_KEY_HOME;}break;
    case WM_Key_End:{code = CLEAT_KEY_END;}break;
    case WM_Key_PageUp:{code = CLEAT_KEY_PAGE_UP;}break;
    case WM_Key_PageDown:{code = CLEAT_KEY_PAGE_DOWN;}break;
    case WM_Key_Up:{code = CLEAT_KEY_ARROW_UP;}break;
    case WM_Key_Down:{code = CLEAT_KEY_ARROW_DOWN;}break;
    case WM_Key_Left:{code = CLEAT_KEY_ARROW_LEFT;}break;
    case WM_Key_Right:{code = CLEAT_KEY_ARROW_RIGHT;}break;
    case WM_Key_F1:
    case WM_Key_F2:
    case WM_Key_F3:
    case WM_Key_F4:
    case WM_Key_F5:
    case WM_Key_F6:
    case WM_Key_F7:
    case WM_Key_F8:
    case WM_Key_F9:
    case WM_Key_F10:
    case WM_Key_F11:
    case WM_Key_F12:
    {
      code = CLEAT_KEY_FUNCTION_BASE + (U32)(key - WM_Key_F1 + 1);
    }break;
  }
  if(result)
  {
    *kind_out = kind;
    *code_out = code;
  }
  return result;
}

internal B32
uishell_terminal_cleat_key_from_ui_event(UI_Event *evt, U32 *kind_out, U32 *code_out)
{
  B32 result = 0;
  WM_Key key = uishell_terminal_key_from_ui_event(evt);
  if(uishell_terminal_cleat_key_from_wm_key(key, kind_out, code_out))
  {
    result = 1;
  }
  else if(evt->kind == UI_EventKind_Press &&
          evt->key != WM_Key_Null &&
          (evt->modifiers & (WM_Modifier_Ctrl|WM_Modifier_Alt)) != 0)
  {
    WM_Modifiers text_modifiers = evt->modifiers & WM_Modifier_Shift;
    U32 codepoint = wm_codepoint_from_modifiers_and_key(text_modifiers, evt->key);
    if(codepoint != 0)
    {
      *kind_out = CLEAT_KEY_UNICODE_SCALAR;
      *code_out = codepoint;
      result = 1;
    }
  }
  return result;
}

internal WM_Key
uishell_terminal_key_from_ui_event(UI_Event *evt)
{
  WM_Key result = evt->key;
  if(evt->kind == UI_EventKind_Press)
  {
    if(evt->slot == UI_EventActionSlot_Accept)
    {
      result = WM_Key_Return;
    }
    else if(evt->slot == UI_EventActionSlot_Cancel)
    {
      result = WM_Key_Esc;
    }
  }
  else if(evt->kind == UI_EventKind_Edit)
  {
    if((evt->flags & UI_EventFlag_Delete) &&
       !(evt->flags & UI_EventFlag_Copy) &&
       evt->delta_2s32.x != 0)
    {
      result = evt->delta_2s32.x < 0 ? WM_Key_Backspace : WM_Key_Delete;
    }
  }
  else if(evt->kind == UI_EventKind_Navigate)
  {
    if(evt->delta_unit == UI_EventDeltaUnit_Page)
    {
      result = evt->delta_2s32.y < 0 ? WM_Key_PageUp : WM_Key_PageDown;
    }
    else if(evt->delta_unit == UI_EventDeltaUnit_Line ||
            evt->delta_unit == UI_EventDeltaUnit_Whole)
    {
      result = evt->delta_2s32.x < 0 || evt->delta_2s32.y < 0 ? WM_Key_Home : WM_Key_End;
    }
    else if(evt->delta_2s32.y < 0)
    {
      result = WM_Key_Up;
    }
    else if(evt->delta_2s32.y > 0)
    {
      result = WM_Key_Down;
    }
    else if(evt->delta_2s32.x < 0)
    {
      result = WM_Key_Left;
    }
    else if(evt->delta_2s32.x > 0)
    {
      result = WM_Key_Right;
    }
  }
  return result;
}

internal String8
uishell_terminal_shift_page_command(WM_Event const *event)
{
  if(event->kind != WM_EventKind_Press || !(event->modifiers & WM_Modifier_Shift)) { return str8_zero(); }
  if(event->key == WM_Key_PageUp) { return str8_lit("terminal_scroll_page_up"); }
  if(event->key == WM_Key_PageDown) { return str8_lit("terminal_scroll_page_down"); }
  return str8_zero();
}

// Physical Shift-page and accepted config bindings share one window owner.
internal void
uishell_terminal_page_binding_accept(RD_WindowState *ws, WM_Key key, String8 command, RD_ViewAddress view)
{
  if(key <= WM_Key_Null || key >= WM_Key_COUNT) { return; }
  if(str8_match(command, str8_lit("terminal_scroll_page_up"), 0)) { ws->terminal_page_keys[key] = UIShell_TerminalPageOwner_Up; }
  else if(str8_match(command, str8_lit("terminal_scroll_page_down"), 0)) { ws->terminal_page_keys[key] = UIShell_TerminalPageOwner_Down; }
  else { return; }
  ws->terminal_page_views[key] = view;
}

internal B32
uishell_terminal_page_binding_event(RD_WindowState *ws, WM_Event const *event, RD_ViewAddress focused_view, String8 *command)
{
  if(!ws || ws == &rd_nil_window_state) { return 0; }
  if(event->kind == WM_EventKind_WindowLoseFocus)
  {
    for(U32 key = 0; key < WM_Key_COUNT; key++)
    {
      UIShell_TerminalPageOwner owner = ws->terminal_page_keys[key];
      ws->terminal_page_keys[key] = owner == UIShell_TerminalPageOwner_Application ? UIShell_TerminalPageOwner_None :
        owner == UIShell_TerminalPageOwner_None ? UIShell_TerminalPageOwner_None : UIShell_TerminalPageOwner_Cancelled;
      ws->terminal_page_views[key] = rd_nil_view_address;
    }
    return 0;
  }
  if(event->key <= WM_Key_Null || event->key >= WM_Key_COUNT) { return 0; }
  UIShell_TerminalPageOwner owner = ws->terminal_page_keys[event->key];
  // A cancelled local action still suppresses its late release. A fresh press
  // starts a new gesture; a repeat cannot revive a cancelled action.
  if(owner == UIShell_TerminalPageOwner_Cancelled && event->kind == WM_EventKind_Press && !event->is_repeat)
  { ws->terminal_page_keys[event->key] = owner = UIShell_TerminalPageOwner_None; }
  if(owner == UIShell_TerminalPageOwner_None && event->kind == WM_EventKind_Press && !rd_view_address_is_nil(focused_view) &&
     (event->key == WM_Key_PageUp || event->key == WM_Key_PageDown))
  {
    *command = uishell_terminal_shift_page_command(event);
    if(command->size)
    { uishell_terminal_page_binding_accept(ws, event->key, *command, focused_view); return 1; }
    ws->terminal_page_keys[event->key] = UIShell_TerminalPageOwner_Application;
    return 0;
  }
  if(owner == UIShell_TerminalPageOwner_None) { return 0; }
  if(event->kind == WM_EventKind_Release)
  {
    ws->terminal_page_keys[event->key] = UIShell_TerminalPageOwner_None;
    ws->terminal_page_views[event->key] = rd_nil_view_address;
    return owner != UIShell_TerminalPageOwner_Application;
  }
  if(owner == UIShell_TerminalPageOwner_Application) { return 0; }
  if(event->kind == WM_EventKind_Press)
  {
    if(owner != UIShell_TerminalPageOwner_Cancelled && !rd_view_address_is_nil(focused_view) &&
       rd_view_address_match(focused_view, ws->terminal_page_views[event->key]))
    { *command = owner == UIShell_TerminalPageOwner_Up ? str8_lit("terminal_scroll_page_up") : str8_lit("terminal_scroll_page_down"); }
    return 1;
  }
  return 0;
}

internal B32
uishell_terminal_page_command(UIShell_TerminalViewState *tv, String8 name, U16 visible_rows)
{
  B32 up = str8_match(name, str8_lit("terminal_scroll_page_up"), 0);
  B32 down = str8_match(name, str8_lit("terminal_scroll_page_down"), 0);
  if(!up && !down) { return 0; }
  uishell_terminal_scroll_rows(tv, up ? -(S64)visible_rows : (S64)visible_rows);
  return 1;
}

// KeepMark page events are the configurable move_{up,down}_page_select
// commands, giving keyboards without physical page keys the same local action.
internal B32
uishell_terminal_page_event(UIShell_TerminalViewState *tv, UI_Event const *evt)
{
  if(evt->kind != UI_EventKind_Navigate || evt->delta_unit != UI_EventDeltaUnit_Page ||
     !(evt->modifiers & WM_Modifier_Shift || evt->flags & UI_EventFlag_KeepMark)) { return 0; }
  // Semantic commands have no physical gesture to latch. Native physical page
  // keys are consumed once at the window seam, before UI/key translation.
  uishell_terminal_scroll_rows(tv, evt->delta_2s32.y < 0 ? -(S64)tv->rows : (S64)tv->rows);
  return 1;
}

internal B32
uishell_terminal_key_event(UIShell_TerminalViewState *tv, UI_Event const *evt, U32 action)
{
  if(uishell_terminal_page_event(tv, evt)) { return 1; }
  U32 kind = 0, code = 0;
  if(!uishell_terminal_cleat_key_from_ui_event(evt, &kind, &code)) { return 0; }
  cleat_input_event input = {.kind = CLEAT_INPUT_KEY,
    .modifiers = uishell_terminal_cleat_modifiers_from_wm(evt->modifiers),
    .key_action = action, .key_kind = kind, .key_code = code};
  uishell_terminal_send_input(tv, &input);
  return 1;
}

internal cleat_rgb
uishell_terminal_rgb_from_linear_rgba(Vec4F32 linear)
{
  Vec4F32 srgba = srgba_from_linear(linear);
  cleat_rgb result =
  {
    (U8)round_f32(Clamp(0.f, srgba.x, 1.f)*255.f),
    (U8)round_f32(Clamp(0.f, srgba.y, 1.f)*255.f),
    (U8)round_f32(Clamp(0.f, srgba.z, 1.f)*255.f),
  };
  return result;
}

// Hosting is a session property. The provider ownership flag remains fixed:
// a transferred session can outlive its original in-process provider backend.
internal void
uishell_terminal_move(UIShell_TerminalViewState *tv, B32 adopt)
{
  String8 daemon = rd_view_setting_from_name(str8_lit("daemon_name"));
  if(daemon.size == 0) { daemon = str8_lit("default"); }
  B32 moved = adopt ? cleat_session_adopt(tv->session) : cleat_session_transfer(tv->session, daemon.str, daemon.size);
  if(!moved)
  {
    cleat_str error = {0};
    cleat_session_transfer_error(tv->session, &error);
    log_user_errorf("Terminal hosting: %S", str8((U8 *)error.ptr, error.len));
  }
  else
  {
    uishell_terminal_automation_touch();
    // Hosting transfer has no stable provider document identity at this pin.
    // Conservatively clear coordinates; the handle and retained content survive.
    uishell_terminal_clear_selection(tv);
    uishell_terminal_cancel_buttons(tv);
    // Force retained drawing to consume the new host's full frame.
    tv->retained_bucket_key = 0;
    if(!adopt)
    {
      cleat_str id = {0};
      if(cleat_session_id(tv->session, &id))
      {
        rd_store_view_param(str8_lit("session"), str8((U8 *)id.ptr, id.len));
        rd_store_view_param(str8_lit("daemon_name"), daemon);
      }
    }
  }
  rd_request_frame();
}

internal B32
uishell_terminal_hosting_is_daemon(String8 hosting)
{
  return str8_match(str8_prefix(hosting, 7), str8_lit("daemon:"), 0);
}

// A session reached over a provider transport (`remote:<kind>`): hosted by
// its daemon there, so it can't be handed over or adopted from here.
internal B32
uishell_terminal_hosting_is_remote(String8 hosting)
{
  return str8_match(str8_prefix(hosting, 7), str8_lit("remote:"), 0);
}

internal UIShell_RuntimeSetting
uishell_terminal_hosting_setting(Arena *arena, String8 hosting)
{
  UIShell_RuntimeSetting result = {str8_lit("unavailable"), str8_lit("Hosting unavailable"), {0}};
  if(hosting.size != 0)
  {
    result.value = push_str8_copy(arena, hosting);
    B32 daemon_hosted = uishell_terminal_hosting_is_daemon(result.value);
    // A remote session offers no move; its action stays disabled (no command).
    if(uishell_terminal_hosting_is_remote(result.value)) { result.action = str8_lit("Hosted remotely"); return result; }
    result.action = daemon_hosted ? str8_lit("Adopt") : str8_lit("Hand to daemon");
    result.command = daemon_hosted ? str8_lit("terminal_adopt") : str8_lit("terminal_transfer");
  }
  return result;
}

internal UIShell_RuntimeSetting
uishell_runtime_setting(Arena *arena, CFG_Node *cfg, String8 name)
{
  UIShell_RuntimeSetting result = {str8_lit("unavailable"), str8_lit("Hosting unavailable"), {0}};
  if(str8_match(name, str8_lit("terminal_hosting"), 0) &&
     str8_match(cfg->string, str8_lit("terminal"), 0))
  {
    // The accessor allocates a zero-initialized view state for untouched tabs.
    // Still guard both the accessor result and its optional runtime data.
    RD_ViewState *state = rd_view_state_from_view(rd_view_address_from_cfg(cfg), 0);
    UIShell_TerminalViewState *tv = state != 0 && state != &rd_nil_view_state ? state->user_data : 0;
    cleat_str hosting = {0};
    cleat_session *session = tv != 0 ? uishell_terminal_session(tv) : 0;
    if(session != 0 && cleat_session_hosting(session, &hosting) && hosting.len != 0)
    {
      result = uishell_terminal_hosting_setting(arena, str8((U8 *)hosting.ptr, hosting.len));
      // A shared attachment is other Views' too: it moves nowhere from one.
      if(tv->shared != 0) { result.action = str8_lit("Attached directly"); result.command = str8_zero(); }
    }
  }
  return result;
}

WH_VIEW_UI_FUNCTION_DEF(terminal)
{
  Rng2F32 rect = ctx->rect;
  Temp scratch = scratch_begin(0, 0);
  UIShell_TerminalViewState *tv = wh_view_state(ctx, UIShell_TerminalViewState);
  rd_view_state_from_view(uishell_regs()->view, 0)->release_user_data = uishell_terminal_runtime_release;
  // Reconnecting a remote endpoint starts it afresh: a new bridge and attach.
  if(tv->remote_reconnect) { uishell_terminal_runtime_release(tv); }
  if(!tv->native_view) { uishell_terminal_automation_touch(); }
  tv->native_view = 1;
  tv->input_frame = rd_state->frame_index;
  tv->input_window = rd_window_state_from_cfg(cfg_node_from_id(uishell_regs()->window))->os;
  CFG_Node *view_cfg = rd_cfg_from_view(uishell_regs()->view);
  B32 fixture_mode = str8_match(view_cfg->string, str8_lit("terminal_fixture"), 0);
  B32 benchmark_mode = uishell_overview_benchmark.enabled &&
    cfg_node_child_from_string(view_cfg, str8_lit("overview_fixture")) != &cfg_nil_node;
  UIShell_TerminalMetrics *metrics = uishell_terminal_metrics;
  F32 main_font_size = rd_font_size();
  FNT_Tag cell_font = rd_font_from_slot(RD_FontSlot_Code);
  FNT_RasterFlags cell_font_raster_flags = rd_raster_flags_from_slot(RD_FontSlot_Code);
  F32 cell_font_size = main_font_size;
  F32 cell_width_px = ClampBot(1.f, fnt_dim_from_tag_size_string(cell_font, cell_font_size, 0, 0, str8_lit("W")).x);
  FNT_Metrics cell_font_metrics = fnt_metrics_from_tag_size(cell_font, cell_font_size);
  F32 cell_height_px = ceil_f32(ClampBot(1.f, fnt_line_height_from_metrics(&cell_font_metrics)*1.2f));
  Vec4F32 terminal_background_color = ui_color_from_name(str8_lit("background"));
  Vec4F32 terminal_foreground_color = ui_color_from_name(str8_lit("text"));
  Vec4F32 terminal_cursor_color = ui_color_from_name(str8_lit("cursor"));
  String8 *embedded_terminal_color_emoji_fallbacks[] =
  {
    &rd_terminal_noto_color_emoji_font_bytes,
  };
  String8 *embedded_terminal_fallbacks[] =
  {
    &rd_terminal_noto_emoji_font_bytes,
    &rd_terminal_noto_symbols_font_bytes,
    &rd_terminal_noto_symbols_2_font_bytes,
    &rd_terminal_noto_math_font_bytes,
  };
  UIShell_TerminalFontSet terminal_font_set = uishell_terminal_font_set_from_fonts(scratch.arena,
                                                                                    cell_font,
                                                                                    cell_font_raster_flags,
                                                                                    cell_font_size,
                                                                                    rd_font_from_slot(RD_FontSlot_Main),
                                                                                    rd_setting_from_name(str8_lit("terminal_fallback_fonts")),
                                                                                    embedded_terminal_color_emoji_fallbacks,
                                                                                    ArrayCount(embedded_terminal_color_emoji_fallbacks),
                                                                                    embedded_terminal_fallbacks,
                                                                                    ArrayCount(embedded_terminal_fallbacks));
  uishell_terminal_sync_font_cache(&tv->glyph_cache, &terminal_font_set);
  UIShell_TerminalGlyphRenderer glyph_renderer =
  {
    .font_set = terminal_font_set,
    .cache = &tv->glyph_cache,
  };
  Vec2F32 view_dim = dim_2f32(rect);
  UI_ScrollRegion terminal_region = ui_scroll_region_layout(ui_scroll_region_params(r2f32p(0, 0, view_dim.x, view_dim.y),
                                                                                   UI_ScrollAxisPolicy_Off, UI_ScrollAxisPolicy_Always));
  Vec2F32 canvas_dim_target = dim_2f32(terminal_region.viewport);
  U64 cols64 = ClampBot(1, (U64)(canvas_dim_target.x/cell_width_px));
  U64 rows64 = ClampBot(1, (U64)(canvas_dim_target.y/cell_height_px));
  U16 cols = (U16)Min(cols64, 4096);
  U16 rows = (U16)Min(rows64, 4096);
  RD_WorkspaceSurfaceEntry *workspace_surface = rd_window_state_from_cfg(cfg_node_from_id(uishell_regs()->window))->active_workspace_surface_entry;
  B32 background_preview = workspace_surface != 0 && !workspace_surface->composite && !workspace_surface->full_res;
  B32 defer_terminal_start = !fixture_mode && !benchmark_mode && !tv->initialized &&
                             !uishell_terminal_preview_admit_start(tv, background_preview);
  if(!fixture_mode && !benchmark_mode && !tv->initialized && !defer_terminal_start)
  {
    U64 provider_start_us = metrics != 0 ? now_time_us() : 0;
    if(metrics != 0)
    {
      metrics->provider_starts++;
      metrics->background_starts += background_preview;
    }
    tv->initialized = 1;
    // backend selection is per-view workspace config: `daemon:1` (optionally
    // `daemon_name:"..."`) hosts the session in a cleat daemon so it survives
    // uishell; `session:"<id>"` attaches to an existing daemon session.
    // A `cleat_session` endpoint (a direct view of a session its provider
    // published) attaches to that session where it is: through the local
    // daemon for `cleat_transport "local"`, over ssh for "ssh".
    String8 attach_session_id = ctx->resolution.session;
    String8 daemon_name = ctx->resolution.daemon_name;
    String8 endpoint_session = wh_view_setting(ctx, str8_lit("cleat_session"));
    String8 endpoint_transport = wh_view_setting(ctx, str8_lit("cleat_transport"));
    String8 endpoint_root = wh_view_setting(ctx, str8_lit("cleat_runtime_root"));
    // An unknown transport opens no provider: attaching locally could show a
    // different session of the same name. It reads as a bridge that never
    // started, so its reconnect retries the settings.
    B32 endpoint_unknown = endpoint_session.size != 0 && !str8_match(endpoint_transport, str8_lit("ssh"), 0) &&
                           !str8_match(endpoint_transport, str8_lit("local"), 0);
    // A Tender Binding (#789) is reached through a socket on this machine,
    // whichever host carries the daemon; it is a bridge that can fail like ssh.
    B32 endpoint_binding = endpoint_session.size != 0 && wh_view_setting(ctx, str8_lit("cleat_scope")).size != 0;
    if(endpoint_binding) { endpoint_unknown = 0; }
    B32 remote_backend = endpoint_session.size != 0 &&
                         (endpoint_binding || endpoint_unknown || str8_match(endpoint_transport, str8_lit("ssh"), 0));
    if(endpoint_unknown)
    {
      log_user_errorf("Terminal endpoint %S: unknown cleat_transport \"%S\"", endpoint_session, endpoint_transport);
    }
    if(endpoint_session.size != 0)
    {
      attach_session_id = endpoint_session;
      daemon_name = wh_view_setting(ctx, str8_lit("cleat_daemon"));
    }
    B32 daemon_backend = (attach_session_id.size != 0 || wh_view_setting_b32(ctx, str8_lit("daemon")));
    tv->daemon_backend = daemon_backend;
    tv->remote_backend = remote_backend;
    cleat_session_colors session_colors =
    {
      .size = sizeof(session_colors),
      .has_foreground = 1,
      .foreground = uishell_terminal_rgb_from_linear_rgba(terminal_foreground_color),
      .has_background = 1,
      .background = uishell_terminal_rgb_from_linear_rgba(terminal_background_color),
      .has_cursor = 1,
      .cursor = uishell_terminal_rgb_from_linear_rgba(terminal_cursor_color),
    };
    tv->session_colors = session_colors;
    if(endpoint_unknown) {}
    // An endpoint is attached directly: one attachment per session and one
    // connection per daemon route, shared with every other View of them.
    else if(endpoint_session.size != 0)
    {
      UIShell_CleatRoute route =
      {
        .binding = endpoint_binding,
        .socket = endpoint_binding ? wh_view_setting(ctx, str8_lit("cleat_socket")) : str8_zero(),
        .ssh = remote_backend && !endpoint_binding,
        .host = remote_backend && !endpoint_binding ? wh_view_setting(ctx, str8_lit("cleat_host")) : str8_zero(),
        .command = remote_backend && !endpoint_binding ? wh_view_setting(ctx, str8_lit("cleat_command")) : str8_zero(),
        .runtime_root = endpoint_root,
        .daemon = daemon_name,
      };
      tv->shared = uishell_cleat_view_acquire(route, endpoint_session, session_colors, cols, rows, cell_width_px, cell_height_px);
      tv->cols = cols;
      tv->rows = rows;
      uishell_terminal_automation_touch();
    }
    else if(daemon_backend)
    {
      tv->daemon_connection = uishell_cleat_connection_acquire((UIShell_CleatRoute){.daemon = daemon_name});
      tv->provider = tv->daemon_connection->provider;
    }
    else
    {
      cleat_provider_desc provider_desc =
      {
        .abi_version = CLEAT_PROVIDER_ABI_VERSION,
        .requested_features = UISHELL_CLEAT_PROVIDER_FEATURES,
        .backend = CLEAT_PROVIDER_BACKEND_IN_PROCESS,
      };
      tv->provider = cleat_provider_open(&provider_desc);
      cleat_provider_set_wake_callback(tv->provider, uishell_terminal_provider_wake, tv);
    }
    // the terminal view's expression is the command its session runs (empty ->
    // the default shell), which makes commands part of the workspace config:
    // reproducible layouts (e.g. perf workloads) & a step toward recreation
    String8 session_command = rd_expr_from_cfg(view_cfg);
    String8 session_cwd = wh_view_setting(ctx, str8_lit("cwd"));
    cleat_session_desc session_desc =
    {
      .cols = cols,
      .rows = rows,
      .cell_width_px = cell_width_px,
      .cell_height_px = cell_height_px,
      .vt_engine = CLEAT_PROVIDER_VT_GHOSTTY,
      .command = (session_command.size != 0 ? session_command.str : 0),
      .command_len = session_command.size,
      .cwd = session_cwd.str,
      .cwd_len = session_cwd.size,
      .colors = &session_colors,
    };
    if(tv->provider != 0 && attach_session_id.size != 0 && endpoint_session.size == 0)
    {
      session_desc.id = attach_session_id.str;
      session_desc.id_len = attach_session_id.size;
      tv->session = cleat_session_attach(tv->provider, &session_desc);
      uishell_terminal_automation_touch();
    }
    // An endpoint names a session that exists; it never creates one.
    else if(tv->provider != 0 && endpoint_session.size == 0)
    {
      tv->session = cleat_session_create(tv->provider, &session_desc);
      uishell_terminal_automation_touch();
      // persist the daemon session's identity so reopening this workspace
      // reattaches to the still-running session instead of spawning a new one
      if(daemon_backend && tv->session != 0)
      {
        cleat_str session_id = {0};
        if(cleat_session_id(tv->session, &session_id) && session_id.len != 0)
        {
          rd_store_view_param(str8_lit("session"), str8((U8 *)session_id.ptr, session_id.len));
        }
      }
    }
    if(metrics != 0) { metrics->provider_start_us += now_time_us()-provider_start_us; }
  }
  // A shared View is ready while it has its Cleat view: not while its
  // connection hasn't started or its attach failed.
  cleat_view *shared_view = uishell_terminal_cleat_view(tv);
  UIShell_CleatConnection *shared_connection = tv->shared != 0 ? tv->shared->attachment->connection : 0;
  B32 session_ready = !fixture_mode && (tv->shared != 0 ? shared_view != 0 : (tv->provider != 0 && tv->session != 0));
  if(session_ready) { uishell_terminal_clipboard_register(tv, uishell_regs()->view, uishell_regs()->window); }
  cleat_str hosting = {0};
  B32 has_hosting = session_ready && cleat_session_hosting(uishell_terminal_session(tv), &hosting);
  B32 daemon_hosted = has_hosting && uishell_terminal_hosting_is_daemon(str8((U8 *)hosting.ptr, hosting.len));
  B32 remote_hosted = has_hosting && uishell_terminal_hosting_is_remote(str8((U8 *)hosting.ptr, hosting.len));
  for(UIShell_Cmd *cmd = 0; uishell_next_view_cmd(&cmd);)
  {
    // A remote session's hosting is its daemon's, there: it moves nowhere.
    // Nor does a shared attachment, which other Views show too.
    B32 movable = session_ready && !remote_hosted && tv->shared == 0;
    if(str8_match(cmd->name, str8_lit("terminal_transfer"), 0)) { if(movable) { uishell_terminal_move(tv, 0); } }
    else if(str8_match(cmd->name, str8_lit("terminal_adopt"), 0)) { if(movable) { uishell_terminal_move(tv, 1); } }
    else if(session_ready) { uishell_terminal_page_command(tv, cmd->name, rows); }
  }
  if((session_ready || tv->shared != 0) && (tv->cols != cols || tv->rows != rows))
  {
    uishell_terminal_clear_selection(tv);
    tv->cols = cols;
    tv->rows = rows;
    uishell_terminal_automation_touch();
    U64 resize_begin_us = metrics != 0 ? now_time_us() : 0;
    if(metrics != 0 && (view_dim.x <= 0 || view_dim.y <= 0))
    { metrics->empty_layout_resizes++; }
    if(tv->shared != 0) { uishell_cleat_view_resize(tv->shared, cols, rows); }
    else { cleat_session_resize(tv->session, cols, rows); }
    if(metrics != 0) { metrics->provider_resize_us += now_time_us()-resize_begin_us; }
  }
  UI_Box *terminal_root_box = &ui_nil_box;
  {
    ui_set_next_fixed_width(view_dim.x);
    ui_set_next_fixed_height(view_dim.y);
    terminal_root_box = ui_build_box_from_string(0, str8_lit("terminal_root"));
  }

  if(session_ready && hosting.len != 0 && wh_view_setting_b32(ctx, str8_lit("show_hosting_overlay")))
  {
    String8 title = remote_hosted || tv->shared != 0 ? push_str8_copy(scratch.arena, str8((U8 *)hosting.ptr, hosting.len)) :
                    push_str8f(scratch.arena, "%S · %s", str8((U8 *)hosting.ptr, hosting.len),
                               daemon_hosted ? "Adopt" : "Hand to daemon");
    F32 height = floor_f32(ui_bottom_font_size()*1.8f);
    F32 width = fnt_dim_from_tag_size_string(ui_bottom_font(), ui_bottom_font_size(), 0, 0, title).x + ui_bottom_font_size()*2.f;
    UI_Parent(terminal_root_box) UI_CornerRadius(height*0.5f)
    {
      ui_set_next_fixed_x(Max(0.f, canvas_dim_target.x-width-ui_bottom_font_size()*0.5f));
      ui_set_next_fixed_y(ui_bottom_font_size()*0.5f);
      ui_set_next_fixed_width(width);
      ui_set_next_fixed_height(height);
      UI_Box *box = ui_build_box_from_string(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawText|
                                             UI_BoxFlag_Clickable|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects,
                                             str8_lit("terminal_hosting"));
      ui_box_equip_display_string(box, title);
      if(ui_clicked(ui_signal_from_box(box)) && !remote_hosted && tv->shared == 0) { uishell_terminal_move(tv, daemon_hosted); }
    }
  }

  // uishell: daemon transport/role status pill. Built before the canvas so it
  // is an earlier sibling and draws on top. Streaming-as-controller is the
  // silent common case; connecting/disconnected/closed are status cues (the
  // connection heals itself), and streaming-as-watcher offers take-control.
  // A shared View its policy has watching shows nothing: touching it takes
  // over. A remote connection that gave up doesn't heal: the pill says why
  // and reconnects it on a click, keeping the last frame until then.
  // A View whose connection never started, or whose attach failed, has no
  // session to show; it offers the same reconnect. A program that exited is
  // over, whatever the connection says (an in-process session keeps
  // streaming its last frame): the pill says how it exited.
  B32 remote_unstarted = tv->remote_backend && tv->initialized && !session_ready && !fixture_mode;
  S32 exit_code = 0;
  U32 program = uishell_terminal_program_state(tv, &exit_code);
  B32 exited = program == CLEAT_PROGRAM_EXITED || program == CLEAT_PROGRAM_EXITED_STATUS_UNKNOWN;
  if(tv->shared != 0 || daemon_hosted || remote_hosted || remote_unstarted || exited)
  {
    U32 connection_state = remote_unstarted ? CLEAT_SESSION_DISCONNECTED : uishell_terminal_connection_state(tv);
    U32 role = remote_unstarted ? CLEAT_ROLE_WATCHER : uishell_terminal_role(tv);
    B32 role_pending = uishell_terminal_role_pending(tv);
    B32 watching = (connection_state == CLEAT_SESSION_STREAMING && role == CLEAT_ROLE_WATCHER &&
                    (tv->shared == 0 || (uishell_cleat_view_policy_controller(tv->shared) && !role_pending)));
    cleat_provider *transport_provider = shared_connection != 0 ? shared_connection->provider : tv->provider;
    if(shared_connection != 0 && tv->remote_logged_opens != shared_connection->opens)
    {
      // A reopened connection logs its own warning and give-up.
      tv->remote_logged_opens = shared_connection->opens;
      tv->remote_warning_logged = tv->remote_disconnect_logged = 0;
    }
    // The transport state is read only while it can change what's shown or
    // logged: until a connection's warning is logged, and while disconnected.
    UIShell_CleatTransportState transport = {1};
    if(tv->remote_backend && ((connection_state == CLEAT_SESSION_STREAMING && !tv->remote_warning_logged) || connection_state == CLEAT_SESSION_DISCONNECTED))
    {
      transport = uishell_cleat_transport_state(scratch.arena, transport_provider);
    }
    if(tv->remote_backend && connection_state == CLEAT_SESSION_STREAMING && !tv->remote_warning_logged)
    {
      // The admission warning belongs in diagnostics, never in the content.
      if(transport.warning.size != 0) { log_infof("Remote terminal %S: %S\n", wh_view_setting(ctx, str8_lit("cleat_host")).size ? wh_view_setting(ctx, str8_lit("cleat_host")) : wh_view_setting(ctx, str8_lit("cleat_name")), transport.warning); }
      tv->remote_warning_logged = 1;
    }
    // A shared connection decides when its transport has given up: one that
    // streamed reopens by itself (uishell_cleat_connection_watch).
    B32 given_up = tv->remote_backend && (remote_unstarted || (shared_connection != 0 ? shared_connection->given_up :
                                                               (connection_state == CLEAT_SESSION_DISCONNECTED && !transport.retrying)));
    if(given_up && !tv->remote_disconnect_logged)
    {
      log_infof("Remote terminal %S disconnected: %S\n", wh_view_setting(ctx, str8_lit("cleat_host")).size ? wh_view_setting(ctx, str8_lit("cleat_host")) : wh_view_setting(ctx, str8_lit("cleat_name")), transport.error);
      tv->remote_disconnect_logged = 1;
    }
    // Waiting on a role grant, or on the connection to decide.
    if(role_pending || (tv->remote_backend && connection_state == CLEAT_SESSION_DISCONNECTED && !given_up)) { rd_request_frame(); }
    if(exited) { watching = 0; given_up = 0; }
    if((connection_state != CLEAT_SESSION_STREAMING && (tv->shared == 0 || session_ready || given_up)) || watching || exited)
    {
      String8 status_text = str8_lit("connecting…");
      switch(connection_state)
      {
        default:{}break;
        case CLEAT_SESSION_DISCONNECTED:{status_text = str8_lit("reconnecting…");}break;
        case CLEAT_SESSION_CLOSED:
        {
          // A daemon that predates views closes an attachment without one.
          cleat_str reason = {0};
          status_text = shared_view != 0 && cleat_view_close_reason(shared_view, &reason) && reason.len != 0 ?
            push_str8f(scratch.arena, "session closed: %S", uishell_cleat_transport_text(scratch.arena, (U8 *)reason.ptr, reason.len)) :
            str8_lit("session closed");
        }break;
      }
      // Tender closes a Binding it cannot carry with no bytes: the endpoint is
      // unavailable, which is no terminal error.
      B32 binding = shared_connection != 0 && shared_connection->route.binding;
      if(given_up && binding) { status_text = str8_lit("endpoint unavailable — click to reconnect"); }
      else if(given_up)
      {
        status_text = transport.error.size != 0 ? push_str8f(scratch.arena, "disconnected: %S — click to reconnect", transport.error) :
                                                   str8_lit("disconnected — click to reconnect");
      }
      if(watching)
      {
        status_text = str8_lit("watching — click to take control");
      }
      if(exited)
      {
        status_text = program == CLEAT_PROGRAM_EXITED ? push_str8f(scratch.arena, "exited (status %i)", exit_code) : str8_lit("exited");
      }
      F32 status_height = floor_f32(ui_bottom_font_size()*1.8f);
      UI_Parent(terminal_root_box) UI_FontSize(ui_bottom_font_size()) UI_CornerRadius(status_height*0.5f)
      {
        F32 status_width = fnt_dim_from_tag_size_string(ui_bottom_font(), ui_bottom_font_size(), 0, 0, status_text).x + ui_bottom_font_size()*2.f;
        ui_set_next_fixed_x(canvas_dim_target.x*0.5f - status_width*0.5f);
        ui_set_next_fixed_y(ui_bottom_font_size()*2.8f);
        ui_set_next_fixed_width(status_width);
        ui_set_next_fixed_height(status_height);
        UI_BoxFlags status_flags = UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawText|UI_BoxFlag_DrawDropShadow;
        if(watching || given_up)
        {
          status_flags |= UI_BoxFlag_Clickable|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects;
        }
        UI_Box *status_box = ui_build_box_from_string(status_flags, str8_lit("terminal_connection_status"));
        ui_box_equip_display_string(status_box, status_text);
        if(watching && ui_clicked(ui_signal_from_box(status_box)))
        {
          if(tv->shared != 0) { uishell_cleat_view_take_control(tv->shared); }
          else { cleat_session_take_control(tv->session); }
        }
        else if(given_up && ui_clicked(ui_signal_from_box(status_box)))
        {
          // A shared connection reopens for all its Views; a View that has
          // none (an unknown transport) re-reads its settings.
          if(shared_connection != 0) { uishell_cleat_connection_reconnect(shared_connection); }
          else { tv->remote_reconnect = 1; }
          rd_request_frame();
        }
      }
      // A connection that gave up is stable until the user acts, and a
      // program that exited for good.
      if(!watching && !given_up && !exited)
      {
        // transient transport states animate toward resolution; watching is
        // stable and event-driven (role changes fire the provider wake)
        rd_request_frame();
      }
    }
  }

  UI_Key canvas_key = ui_key_from_string(ui_active_seed_key(), str8_lit("terminal_canvas"));
  tv->input_canvas_key = canvas_key;
  UI_Box *canvas_box = &ui_nil_box;
  UI_Parent(terminal_root_box)
  UI_BackgroundColor(terminal_background_color)
    UI_TextColor(v4f32(0.74f, 0.82f, 0.75f, 1.f))
    RD_Font(RD_FontSlot_Code)
    UI_FontSize(cell_font_size)
    UI_TextRasterFlags(cell_font_raster_flags)
  {
    if(ui_is_focus_active())
    {
      ui_set_auto_focus_active_key(canvas_key);
    }
    UI_ScrollRegionAxis axes[Axis2_COUNT] = {0};
    S64 top_row = (S64)Min(tv->cell_cache.scrollbar.viewport_top_row, (U64)max_S64);
    U64 total = tv->cell_cache.scrollbar.total_rows;
    U64 visible = tv->cell_cache.scrollbar.viewport_rows;
    axes[Axis2_Y] = (UI_ScrollRegionAxis){ui_scroll_pt(top_row, 0),
      r1s64(0, (S64)Min(total > visible ? total-visible : 0, (U64)max_S64)), (S64)Min(visible, (U64)max_S64)};
    UI_ScrollRegionSignal region_sig = ui_scroll_region_build(terminal_root_box, canvas_key, &terminal_region, axes,
      UI_BoxFlag_Clickable|UI_BoxFlag_ClickToFocus|UI_BoxFlag_CollectScrollEvents|UI_BoxFlag_DrawBackground|UI_BoxFlag_CollectMouseMotion);
    canvas_box = region_sig.content_box;
    S64 delta_rows = region_sig.position.y.idx - top_row;
    if(session_ready && delta_rows != 0)
    {
      uishell_terminal_scroll_rows(tv, delta_rows);
      rd_request_frame();
    }
  }
  UI_Signal canvas_sig = ui_signal_from_box(canvas_box);
  if(session_ready)
  {
    Vec2F32 canvas_dim = dim_2f32(canvas_box->rect);
    cleat_terminal_geometry geometry =
    {
      .cell_width_px = cell_width_px,
      .cell_height_px = cell_height_px,
      .content_x_px = canvas_box->rect.x0,
      .content_y_px = canvas_box->rect.y0,
      .content_width_px = canvas_dim.x,
      .content_height_px = canvas_dim.y,
    };
    if(tv->shared != 0) { uishell_cleat_view_update_geometry(tv->shared, &geometry); }
    else { cleat_session_update_geometry(tv->session, &geometry); }
    if(tv->selecting && (tv->cell_width_px != cell_width_px || tv->cell_height_px != cell_height_px))
    { uishell_terminal_clear_selection(tv); }
    tv->cell_width_px = cell_width_px;
    tv->cell_height_px = cell_height_px;
  }
  if(tv->cell_cache.cells)
  {
    for(UI_EventNode *node = canvas_sig.mouse_events.first; node; node = node->next)
    {
      UI_Event *evt = &node->v;
      if(evt->kind == UI_EventKind_Scroll)
      {
        if(session_ready) { uishell_terminal_wheel_event(tv, evt, canvas_box->rect); rd_request_frame(); }
        continue;
      }
      if(evt->kind == UI_EventKind_Press) { uishell_terminal_touch(tv); }
      if(evt->key == WM_Key_LeftMouseButton && evt->kind == UI_EventKind_Press) { uishell_cmd("focus_panel"); }
      UIShell_TerminalMouseResult result = uishell_terminal_mouse_event(tv, evt, canvas_box->rect, cell_width_px, cell_height_px);
      if(result.paste_selection) { uishell_terminal_paste_selection(tv, wm_get_selection_text(scratch.arena)); }
      if(result.link.size && uishell_terminal_link_allowed(result.link)) { wm_open_in_browser(result.link); }
      if(result.selection_completed)
      {
        String8 text = uishell_terminal_copy_selection(scratch.arena, tv);
        if(text.size) { wm_set_selection_text(text); }
      }
    }
  }
  
  UI_Parent(canvas_box)
    UI_BackgroundColor(terminal_background_color)
    UI_TextColor(v4f32(0.74f, 0.82f, 0.75f, 1.f))
    RD_Font(RD_FontSlot_Code)
    UI_FontSize(cell_font_size)
    UI_TextRasterFlags(cell_font_raster_flags)
    UI_Focus(UI_FocusKind_On)
  {
    B32 focus_active = ui_is_focus_active() && !ui_text_field_focus();
    if(tv->focus_active && !focus_active) { uishell_terminal_cancel_buttons(tv); }
    // Focus moving into a View touches it, so its role is asked for before
    // the focus report below goes out.
    if(!tv->focus_active && focus_active) { uishell_terminal_touch(tv); }
    if(session_ready && tv->focus_active != focus_active)
    {
      tv->focus_active = focus_active;
      cleat_input_event input =
      {
        .kind = CLEAT_INPUT_FOCUS,
        .focused = focus_active,
      };
      uishell_terminal_send_input(tv, &input);
    }
    if(focus_active || (ui_state->edit_menu_focus && ui_top_focus_active() == UI_FocusKind_On && ui_key_match(canvas_key, ui_state->edit_owner_key)))
    {
      uishell_terminal_register_edit_owner(canvas_key, tv, uishell_regs()->view);
    }
    if(focus_active)
    {
      for(UI_Event *evt = 0; ui_next_event(&evt);)
      {
        // Typing in a View touches it.
        if(evt->kind == UI_EventKind_Text || evt->kind == UI_EventKind_Edit || evt->kind == UI_EventKind_Navigate ||
           evt->kind == UI_EventKind_Press)
        { uishell_terminal_touch(tv); }
        B32 taken = session_ready && uishell_terminal_page_event(tv, evt);
        if(!taken && (session_ready || (evt->flags & UI_EventFlag_Copy)) &&
           (evt->kind == UI_EventKind_Edit ||
            evt->kind == UI_EventKind_Navigate ||
           evt->kind == UI_EventKind_Text))
        {
          if(evt->flags & UI_EventFlag_Copy)
          {
            // Copy the terminal selection to the standard clipboard (Cmd-C on
            // macOS / Ctrl-Shift-C elsewhere, mapped to this flag by the WM).
            if(tv->has_selection && tv->cell_cache.cells != 0)
            {
              Temp copy_scratch = scratch_begin(0, 0);
              String8 copy_text = uishell_terminal_copy_selection(copy_scratch.arena, tv);
              if(copy_text.size != 0) { wm_set_clipboard_text(copy_text); }
              scratch_end(copy_scratch);
            }
            taken = 1;
          }
          else if(evt->kind == UI_EventKind_Text || evt->flags & UI_EventFlag_Paste)
          {
            if((evt->flags & UI_EventFlag_Paste) || (evt->modifiers & (WM_Modifier_Ctrl|WM_Modifier_Alt)) == 0)
            {
              String8 text = evt->string; // semantic Paste already took one coherent clipboard snapshot
              cleat_input_event input =
              {
                .kind = (evt->flags & UI_EventFlag_Paste) ? CLEAT_INPUT_PASTE : CLEAT_INPUT_TEXT,
                .modifiers = uishell_terminal_cleat_modifiers_from_wm(evt->modifiers),
                .text = text.str,
                .text_len = text.size,
              };
              uishell_terminal_send_input(tv, &input);
              taken = 1;
            }
            else
            {
              taken = 1;
            }
          }
          else if(evt->kind == UI_EventKind_Edit || evt->kind == UI_EventKind_Navigate)
          { taken = uishell_terminal_key_event(tv, evt, CLEAT_KEY_ACTION_PRESS); }
        }
        // Cleat's VT encoder emits key releases only when the application has
        // enabled Kitty event types; legacy terminal applications remain unchanged.
        else if(!taken && session_ready &&
                (evt->kind == UI_EventKind_Press || evt->kind == UI_EventKind_Release) &&
                evt->key != WM_Key_LeftMouseButton &&
                evt->key != WM_Key_MiddleMouseButton &&
                evt->key != WM_Key_RightMouseButton)
        {
          taken = uishell_terminal_key_event(tv, evt,
            evt->kind == UI_EventKind_Release ? CLEAT_KEY_ACTION_RELEASE : CLEAT_KEY_ACTION_PRESS);
        }
        if(taken)
        {
          ui_eat_event(evt);
          rd_request_frame();
        }
      }
    }

    if(fixture_mode)
    {
      cleat_snapshot snapshot = uishell_terminal_fixture_snapshot(scratch.arena, cols, rows);
      UIShell_TerminalCellFeed feed = uishell_terminal_cell_feed_from_cleat_snapshot(&snapshot);
      UIShell_TerminalCursorArray cursors = uishell_terminal_fixture_cursor_array(scratch.arena, cols, rows);
      UIShell_TerminalDrawParams draw_params =
      {
        .canvas_rect = canvas_box->rect,
        .background_color = terminal_background_color,
        .cell_width_px = cell_width_px,
        .cell_height_px = cell_height_px,
      };
      DR_Bucket *terminal_bucket = dr_bucket_make();
      DR_BucketScope(terminal_bucket)
      {
        B32 trace_this_draw = (rd_state->terminal_glyph_trace_enabled && !tv->glyph_trace_fixture_emitted);
        glyph_renderer.trace_enabled = trace_this_draw;
        glyph_renderer.trace_all_rows = rd_state->terminal_glyph_trace_all_rows;
        glyph_renderer.trace_row = rd_state->terminal_glyph_trace_row;
        glyph_renderer.trace_generation = 0;
        uishell_terminal_glyph_renderer_draw_cell_feed_with_cursors(scratch.arena, &glyph_renderer, &draw_params, &feed, cursors);
        tv->glyph_trace_fixture_emitted = tv->glyph_trace_fixture_emitted || trace_this_draw;
      }
      ui_box_equip_draw_bucket(canvas_box, terminal_bucket);
    }
    else if(!session_ready && !benchmark_mode)
    {
      UI_TextColor(v4f32(0.74f, 0.82f, 0.75f, 1.f))
      {
        // A shared View has no Cleat view while its connection is down, or
        // when Cleat refused the attach (a daemon that predates views).
        String8 label = defer_terminal_start ? str8_lit("Starting terminal…") :
                        tv->shared != 0 && tv->shared->attachment->connection->provider != 0 && !tv->remote_backend ?
                        str8_lit("Cleat could not attach this session (its daemon may predate views)") :
                        str8_lit("terminal provider unavailable");
        ui_label(label);
      }
    }
    else
    {
      if(benchmark_mode) { uishell_overview_benchmark_feed(view_cfg, &tv->cell_cache, &tv->image_cache, cols, rows); }
      U64 update_begin_us = metrics != 0 ? now_time_us() : 0;
      // All views of an attachment share its wake: each polls its own.
      cleat_dirty_state dirty = benchmark_mode ? CLEAT_DIRTY_CLEAN : shared_view != 0 ? cleat_view_poll(shared_view) : cleat_session_poll(tv->session);
      B32 needs_update = !benchmark_mode && (dirty != CLEAT_DIRTY_CLEAN || tv->cell_cache.cells == 0);
      if(!background_preview || !needs_update) { uishell_terminal_preview_dequeue(&uishell_terminal_preview_updates, &tv->preview_update); }
      B32 admit_update = needs_update && uishell_terminal_preview_admit_update(tv, background_preview);
      if(metrics != 0 && needs_update && !admit_update) { metrics->snapshot_deferred++; }
      if(admit_update)
      {
        cleat_render_update update = {0};
        if(shared_view != 0 ? cleat_view_render_update(shared_view, &update) : cleat_session_render_update(tv->session, &update))
        {
          if(metrics != 0)
          {
            metrics->updates++;
            metrics->background_updates += background_preview;
          }
          uishell_terminal_apply_update(tv, &update);
          uishell_terminal_image_cache_apply_render_update(&tv->image_cache, tv->session, shared_view, &update);
          // A daemon render is observed by consuming it, as a view's is.
          if(shared_view != 0) { cleat_view_release_render_update(shared_view, &update); }
          else
          {
            cleat_session_mark_observed(tv->session, update.render_generation);
            cleat_session_release_render_update(tv->session, &update);
          }
        }
      }
      if(metrics != 0) { metrics->provider_update_us += now_time_us()-update_begin_us; }
      // Recompute hover from the frame being drawn, including under a stationary
      // pointer. No retained URI survives a content/viewport update.
      if(ui_hovering(canvas_sig) && tv->left_owner == UIShell_TerminalLeftOwner_None &&
         tv->cell_cache.cols == cols && tv->cell_cache.rows == rows)
      {
        Vec2F32 mouse = ui_mouse();
        S32 col = (S32)((mouse.x-canvas_box->rect.x0)/cell_width_px);
        S32 row = (S32)((mouse.y-canvas_box->rect.y0)/cell_height_px);
        String8 uri = uishell_terminal_link_at(&tv->cell_cache, (U16)col, (U16)row);
        if(uri.size)
        {
          F32 width = Min(ui_bottom_font_size()*40.f, view_dim.x);
          UI_Tooltip UI_PrefWidth(ui_px(width, 1)) UI_PrefHeight(ui_em(1.6f, 1))
          {
            ui_label_multiline(width, uishell_terminal_link_display(scratch.arena, uri));
#if OS_MAC
            ui_label(uishell_terminal_link_allowed(uri) ? str8_lit("Cmd-click to open") : str8_lit("Opening this destination is disabled"));
#else
            ui_label(uishell_terminal_link_allowed(uri) ? str8_lit("Ctrl-click to open") : str8_lit("Opening this destination is disabled"));
#endif
          }
        }
      }
      if(tv->cell_cache.cells != 0)
      {
        UIShell_TerminalCellFeed feed = uishell_terminal_cell_feed_from_cache(&tv->cell_cache);
        UIShell_TerminalDrawParams draw_params =
        {
          .canvas_rect = canvas_box->rect,
          .background_color = terminal_background_color,
          .cell_width_px = cell_width_px,
          .cell_height_px = cell_height_px,
          .image_cache = &tv->image_cache,
        };
        B32 trace_this_draw = (rd_state->terminal_glyph_trace_enabled &&
                               feed.cell_count != 0 &&
                               (!tv->glyph_trace_live_emitted ||
                                tv->glyph_trace_last_render_generation != tv->cell_cache.render_generation));

        //- retained terminal bucket: the cell feed's draw output is a pure
        // function of these inputs; skip the whole glyph pipeline when they're
        // unchanged & re-equip last build's bucket
        struct
        {
          U64 render_generation;
          U64 image_generation;
          Rng2F32 canvas_rect;
          F32 cell_width_px;
          F32 cell_height_px;
          F32 font_size;
          F32 raster_scale;
          Vec4F32 background_color;
          FNT_Tag font;
          U32 raster_flags;
          B32 has_selection;
          B32 selecting;
          B32 selection_rectangular;
          TxtPt sel_mark;
          TxtPt sel_cursor;
        } bucket_key_data;
        MemoryZeroStruct(&bucket_key_data);
        bucket_key_data.render_generation = tv->cell_cache.render_generation;
        bucket_key_data.image_generation = tv->image_cache.render_generation;
        bucket_key_data.canvas_rect = canvas_box->rect;
        bucket_key_data.cell_width_px = cell_width_px;
        bucket_key_data.cell_height_px = cell_height_px;
        bucket_key_data.font_size = cell_font_size;
        bucket_key_data.raster_scale = dr_raster_scale();
        bucket_key_data.background_color = terminal_background_color;
        bucket_key_data.font = cell_font;
        bucket_key_data.raster_flags = cell_font_raster_flags;
        bucket_key_data.has_selection = tv->has_selection;
        bucket_key_data.selecting = tv->selecting;
        bucket_key_data.selection_rectangular = tv->selection_rectangular;
        bucket_key_data.sel_mark = tv->sel_mark;
        bucket_key_data.sel_cursor = tv->sel_cursor;
        U64 bucket_key = (u64_hash_from_str8(str8_struct(&bucket_key_data)) | 1);
        // Only producer-content changes may wait. Geometry, font, image and
        // selection changes bypass the preview refresh budget.
        bucket_key_data.render_generation = 0;
        bucket_key_data.image_generation = 0; // this mirrors every provider update, even without images
        U64 style_key = u64_hash_from_str8(str8_struct(&bucket_key_data)) | 1;
        // A row's drawing depends on neither the generations (each row carries
        // its own) nor selection (drawn over the rows); the rest, it does.
        bucket_key_data.has_selection = bucket_key_data.selecting = bucket_key_data.selection_rectangular = 0;
        bucket_key_data.sel_mark = bucket_key_data.sel_cursor = txt_pt(0, 0);
        U64 row_style_key = u64_hash_from_str8(str8_struct(&bucket_key_data)) | 1;
        RD_WindowState *window_state = rd_window_state_from_cfg__existing(cfg_node_from_id(uishell_regs()->window));
        RD_WorkspaceSurfaceEntry *surface = window_state != &rd_nil_window_state ? window_state->active_workspace_surface_entry : 0;
        // A preview rebuilds its glyphs once its surface has drawn the last
        // build, or when its surface is drawn this frame, so the previews'
        // render admission (rd_workspace_surface_schedule) is its budget and
        // what is drawn is the newest content. Size sets no rate.
        B32 preview = rd_state->preview_refresh_budget && !rd_workspace_surface_admitted(window_state, surface);
        RD_SurfaceCacheNode *drawn = preview ? rd_window_surface_node_lookup(window_state, surface->box_key) : 0;
        B32 defer_content = drawn != 0 && drawn->last_render_frame_index < tv->retained_bucket_frame &&
                            tv->retained_bucket != 0 && tv->retained_bucket_style_key == style_key && !trace_this_draw &&
                            tv->image_cache.placement_count == 0 && !tv->retained_bucket_has_images;
        if(defer_content && tv->retained_bucket_key != bucket_key)
        {
          // An observed producer update may be its last wake. Keep requesting
          // frames until the surface draws and this build can be taken.
          rd_request_frame();
          if(metrics != 0) { metrics->deferred++; }
        }
        if(metrics != 0) { metrics->terminal_visits++; }
        // Reusing the bucket keeps its glyph atlases from eviction; one
        // evicted while the bucket wasn't drawn means building it again.
        B32 atlases_kept = (tv->retained_bucket != 0 && fnt_atlas_use_keep(&tv->retained_bucket_atlases));
        if(tv->retained_bucket == 0 || !atlases_kept || (!defer_content && tv->retained_bucket_key != bucket_key) || trace_this_draw)
        {
          U64 glyph_begin_us = metrics != 0 ? now_time_us() : 0;
          if(metrics != 0)
          {
            metrics->rebuilds++;
          }
          if(tv->retained_bucket_arena == 0)
          {
            tv->retained_bucket_arena = arena_alloc(.name = "terminal retained draw bucket");
          }
          else
          {
            arena_clear(tv->retained_bucket_arena);
          }
          DR_Bucket *terminal_bucket = dr_bucket_make_on(tv->retained_bucket_arena);
          terminal_bucket->content_version = bucket_key;
          U64 outer_atlas_use = fnt_atlas_use_begin();
          DR_BucketScope(terminal_bucket)
          {
          glyph_renderer.trace_enabled = trace_this_draw;
          glyph_renderer.trace_all_rows = rd_state->terminal_glyph_trace_all_rows;
          glyph_renderer.trace_row = rd_state->terminal_glyph_trace_row;
          glyph_renderer.trace_generation = tv->cell_cache.render_generation;
          UIShell_TerminalCursorArray no_extra_cursors = {0};
          uishell_terminal_glyph_renderer_draw_cell_feed_rows(scratch.arena, &glyph_renderer, &draw_params, &feed, no_extra_cursors, &tv->row_cache, row_style_key);
          if(metrics != 0) { metrics->cells_built += tv->row_cache.cells_built; }
          // Use exactly the same cell bounds as clipboard extraction.
          if(tv->has_selection || tv->selecting)
          {
            TxtPt sel_min = txt_pt_min(tv->sel_mark, tv->sel_cursor);
            TxtPt sel_max = txt_pt_max(tv->sel_mark, tv->sel_cursor);
            Vec4F32 sel_color = v4f32(0.30f, 0.55f, 0.95f, 0.33f);
            for(S64 r = sel_min.line; r <= sel_max.line; r += 1)
            {
              if(r < 0 || r >= (S64)feed.rows) { continue; }
              Rng1S64 columns = uishell_terminal_selection_columns(&feed, tv->sel_mark, tv->sel_cursor, tv->selection_rectangular, r);
              S64 start_col = columns.min;
              S64 end_col = columns.max - 1;
              if(end_col < start_col) { continue; }
              F32 x0 = floor_f32(canvas_box->rect.x0 + (F32)start_col*cell_width_px);
              F32 x1 = ceil_f32(canvas_box->rect.x0 + (F32)(end_col + 1)*cell_width_px);
              F32 y0 = floor_f32(canvas_box->rect.y0 + (F32)r*cell_height_px);
              F32 y1 = ceil_f32(canvas_box->rect.y0 + (F32)(r + 1)*cell_height_px);
              dr_rect(r2f32p(x0, y0, x1, y1), sel_color, 0, 0, 0);
            }
          }
          tv->glyph_trace_live_emitted = tv->glyph_trace_live_emitted || trace_this_draw;
          if(trace_this_draw)
          {
            tv->glyph_trace_last_render_generation = tv->cell_cache.render_generation;
          }
          }
          fnt_atlas_use_end(outer_atlas_use, &tv->retained_bucket_atlases);
          tv->retained_bucket = terminal_bucket;
          tv->retained_bucket_key = (trace_this_draw ? 0 : bucket_key);
          tv->retained_bucket_style_key = style_key;
          tv->retained_bucket_has_images = tv->image_cache.placement_count != 0;
          tv->retained_bucket_frame = rd_state->frame_index;
          if(metrics != 0)
          { metrics->glyph_us += now_time_us()-glyph_begin_us; }
        }
        // The surface version describes what is displayed, not a newer feed
        // whose drawing has intentionally been deferred.
        rd_workspace_surface_contribute_version(tv->retained_bucket_key);
        ui_box_equip_draw_bucket(canvas_box, tv->retained_bucket);
      }
    }
  }
  
  scratch_end(scratch);
}

internal void
uishell_binary_copy_range(Arena *arena, Access *access, E_Eval eval, Rng1U64 range, U64 num_columns)
{
  range.max = Min(range.max, range.min+MB(1));
  C_Key key = rd_key_from_eval_space_range(eval.space, range, 0);
  U128 hash = c_hash_from_key(key, 0);
  String8 data = c_data_from_hash(access, hash);
  if(u128_match(hash, u128_zero()))
  {
    log_user_errorf("Selected bytes are still loading.");
  }
  else
  {
    String8List data_textified_parts = {0};
    U64 column_num = 1 + range.min%num_columns;
    for EachIndex(idx, data.size)
    {
      str8_list_pushf(arena, &data_textified_parts, "%02X%s", (U8)data.str[idx],
                      idx+1 >= data.size ? "" :
                      column_num+1 <= num_columns ? " " :
                      "\n");
      column_num += 1;
      if(column_num > num_columns)
      {
        column_num = 1;
      }
    }
    String8 data_textified = str8_list_join(arena, &data_textified_parts, 0);
    wm_set_clipboard_text(data_textified);
  }
}

WH_VIEW_UI_FUNCTION_DEF(binary)
{
  Rng2F32 rect = ctx->rect;
  E_Eval eval = ctx->legacy_eval;
  Temp scratch = scratch_begin(0, 0);
  Access *access = access_open();
  UIShell_BinaryViewState *bv = wh_view_state(ctx, UIShell_BinaryViewState);
  
  String8 file_path = rd_file_path_from_eval(scratch.arena, eval);
  FileProperties props = properties_from_file_path(file_path);
  B32 file_is_missing = (file_path.size != 0 && props.modified == 0);
  UI_ScrollPt2 scroll_pos = rd_view_scroll_pos();
  F32 main_font_size = rd_font_size();
  F32 row_height_px = main_font_size*1.6f;
  FNT_Tag cell_font = rd_font_from_slot(RD_FontSlot_Code);
  FNT_RasterFlags cell_font_raster_flags = rd_raster_flags_from_slot(RD_FontSlot_Code);
  F32 cell_font_size = main_font_size;
  F32 cell_big_glyph_advance = fnt_dim_from_tag_size_string(cell_font, cell_font_size, 0, 0, str8_lit("H")).x;
  F32 cell_width_px = floor_f32(cell_font_size*2.f);
  F32 address_margin_width_px = cell_big_glyph_advance*20.f;
  Vec2F32 panel_dim = dim_2f32(rect);
  F32 footer_dim = floor_f32(main_font_size*3.f);
  Rng2F32 addrbar_rect = r2f32p(0, 0, panel_dim.x, main_font_size*3.f);
  Rng2F32 header_rect = r2f32p(0, addrbar_rect.y1, panel_dim.x, addrbar_rect.y1 + row_height_px);
  UI_ScrollRegion binary_region = ui_scroll_region_layout(ui_scroll_region_params(r2f32p(0, header_rect.y1, panel_dim.x, panel_dim.y),
                                                                                 UI_ScrollAxisPolicy_Off, UI_ScrollAxisPolicy_Always));
  Rng2F32 content_rect = binary_region.viewport;
  Rng2F32 footer_rect = r2f32p(0, panel_dim.y-footer_dim, content_rect.x1, panel_dim.y);
  U64 num_columns = wh_view_setting_u64(ctx, str8_lit("num_columns"));
  B32 auto_columns = wh_view_setting_b32(ctx, str8_lit("auto_columns"));
  if(num_columns == 0)
  {
    num_columns = 16;
  }
  if(auto_columns)
  {
    F32 auto_columns_f = (panel_dim.x - address_margin_width_px - cell_big_glyph_advance*4.f) / ClampBot(1.f, cell_width_px + cell_big_glyph_advance);
    num_columns = ClampTop(64, (U64)ClampBot(1.f, auto_columns_f));
  }
  num_columns = ClampBot(1, num_columns);
  S64 row_count = (S64)CeilIntegerDiv(props.size, num_columns);
  S64 num_possible_visible_rows = ClampBot(1, (S64)(panel_dim.y/row_height_px));
  S64 visible_row_count = ClampBot(1, (S64)((dim_2f32(content_rect).y - dim_2f32(footer_rect).y)/row_height_px - 1));
  U64 last_off = props.size != 0 ? props.size-1 : 0;
  Rng1S64 scroll_idx_rng = r1s64(0, ClampBot(0, row_count-1));
  ui_scroll_pt_clamp_idx(&scroll_pos.y, scroll_idx_rng);
  
  if(!bv->initialized)
  {
    bv->initialized = 1;
    bv->cursor_off = rd_view_setting_addr_from_name(str8_lit("cursor"));
    bv->mark_off = rd_view_setting_addr_from_name(str8_lit("mark"));
  }
  bv->cursor_off = Min(bv->cursor_off, last_off);
  bv->mark_off = Min(bv->mark_off, last_off);
  
  for(UIShell_Cmd *cmd = 0; uishell_next_view_cmd(&cmd);)
  {
    if(str8_match(cmd->name, str8_lit("center_cursor"), 0))
    {
      bv->center_cursor = 1;
    }
    else if(str8_match(cmd->name, str8_lit("contain_cursor"), 0))
    {
      bv->contain_cursor = 1;
    }
    else if(str8_match(cmd->name, str8_lit("goto_address"), 0))
    {
      bv->cursor_off = bv->mark_off = Min(cmd->regs->vaddr, last_off);
      bv->center_cursor = 1;
    }
  }
  
  UI_Focus(UI_FocusKind_On) if(ui_is_focus_active())
  {
    for(UI_Event *evt = 0; ui_next_event(&evt);)
    {
      B32 good_action = 0;
      S64 byte_delta = 0;
      
      if(evt->flags & UI_EventFlag_Copy)
      {
        if(props.size != 0)
        {
          uishell_binary_copy_range(scratch.arena, access, eval, uishell_binary_selection_from_state(bv), num_columns);
        }
        good_action = 1;
      }
      
      if(evt->delta_2s32.x != 0 || evt->delta_2s32.y != 0)
      {
        switch(evt->delta_unit)
        {
          default:{}break;
          case UI_EventDeltaUnit_Char:
          {
            byte_delta = (S64)evt->delta_2s32.x + (S64)evt->delta_2s32.y*(S64)num_columns;
          }break;
          case UI_EventDeltaUnit_Word:
          {
            byte_delta = (S64)evt->delta_2s32.x*(S64)num_columns + (S64)evt->delta_2s32.y*(S64)num_columns;
          }break;
          case UI_EventDeltaUnit_Line:
          {
            if(evt->delta_2s32.x < 0)
            {
              byte_delta = -(S64)(bv->cursor_off%num_columns);
            }
            else if(evt->delta_2s32.x > 0)
            {
              byte_delta = (S64)(num_columns-1 - bv->cursor_off%num_columns);
            }
          }break;
          case UI_EventDeltaUnit_Page:
          {
            byte_delta = (S64)evt->delta_2s32.y*visible_row_count*(S64)num_columns;
          }break;
          case UI_EventDeltaUnit_Whole:
          {
            if(evt->delta_2s32.x < 0 || evt->delta_2s32.y < 0)
            {
              byte_delta = -(S64)bv->cursor_off;
            }
            else if(evt->delta_2s32.x > 0 || evt->delta_2s32.y > 0)
            {
              byte_delta = (S64)(last_off - bv->cursor_off);
            }
          }break;
        }
        good_action = 1;
      }
      
      if(good_action)
      {
        if(byte_delta < 0)
        {
          bv->cursor_off -= Min(bv->cursor_off, (U64)-byte_delta);
        }
        else if(byte_delta > 0)
        {
          bv->cursor_off = Min(last_off, bv->cursor_off + (U64)byte_delta);
        }
        if(!(evt->flags & UI_EventFlag_KeepMark))
        {
          bv->mark_off = bv->cursor_off;
        }
        bv->contain_cursor = 1;
        ui_eat_event(evt);
      }
    }
  }
  
  if(bv->center_cursor && row_count != 0)
  {
    bv->center_cursor = 0;
    S64 cursor_row_idx = (S64)(bv->cursor_off/num_columns);
    S64 new_idx = clamp_1s64(scroll_idx_rng, cursor_row_idx - visible_row_count/2);
    ui_scroll_pt_target_idx(&scroll_pos.y, new_idx);
  }
  
  if(bv->contain_cursor && row_count != 0)
  {
    bv->contain_cursor = 0;
    S64 cursor_row_idx = (S64)(bv->cursor_off/num_columns);
    Rng1S64 visible_rng = r1s64(scroll_pos.y.idx, scroll_pos.y.idx + visible_row_count);
    if(cursor_row_idx < visible_rng.min)
    {
      ui_scroll_pt_target_idx(&scroll_pos.y, clamp_1s64(scroll_idx_rng, cursor_row_idx));
    }
    else if(visible_rng.max <= cursor_row_idx)
    {
      ui_scroll_pt_target_idx(&scroll_pos.y, clamp_1s64(scroll_idx_rng, cursor_row_idx-visible_row_count+1));
    }
  }
  
  Rng1U64 selection = uishell_binary_selection_from_state(bv);
  Vec4F32 selection_color = ui_color_from_name(str8_lit("selection"));
  Vec4F32 border_color = ui_color_from_name(str8_lit("selection"));
  
  UI_WidthFill UI_HeightFill UI_Column
  {
    if(file_is_missing)
    {
      UI_WidthFill UI_HeightFill UI_Column UI_Padding(ui_pct(1, 0))
      {
        UI_PrefWidth(ui_children_sum(1)) UI_PrefHeight(ui_em(3, 1))
          UI_Row UI_Padding(ui_pct(1, 0))
          UI_PrefWidth(ui_text_dim(1, 1))
          UI_TagF("weak")
        {
          RD_Font(RD_FontSlot_Icons) ui_label(rd_icon_kind_text_table[RD_IconKind_WarningBig]);
          ui_labelf("Could not find \"%S\".", file_path);
        }
      }
    }
    else
    {
      if(row_count == 0)
      {
        UI_WidthFill UI_HeightFill UI_Column UI_Padding(ui_pct(1, 0))
        {
          UI_PrefWidth(ui_children_sum(1)) UI_PrefHeight(ui_em(3, 1))
            UI_Row UI_Padding(ui_pct(1, 0))
            UI_PrefWidth(ui_text_dim(1, 1))
            UI_TagF("weak")
          {
            UI_TagF("weak") ui_label(str8_lit("Empty file"));
          }
        }
      }
      else
      {
        Rng1S64 visible_row_rng = {0};
        {
          visible_row_rng.min = scroll_pos.y.idx + (S64)floor_f32(ui_scroll_pt_offset(scroll_pos.y));
          visible_row_rng.max = scroll_pos.y.idx + (S64)floor_f32(ui_scroll_pt_offset(scroll_pos.y)) + num_possible_visible_rows + 1;
          visible_row_rng.min = clamp_1s64(scroll_idx_rng, visible_row_rng.min);
          visible_row_rng.max = clamp_1s64(scroll_idx_rng, visible_row_rng.max);
        }
        if(visible_row_rng.min > 0)
        {
          visible_row_rng.min -= 1;
          content_rect.y0 -= row_height_px;
        }
        Rng1U64 byte_range = r1u64((U64)visible_row_rng.min*num_columns, Min(((U64)visible_row_rng.max+1)*num_columns+1, props.size));
        C_Key key = rd_key_from_eval_space_range(eval.space, byte_range, 0);
        U128 hash = c_hash_from_key(key, 0);
        String8 data = c_data_from_hash(access, hash);
        B32 data_is_ready = (dim_1u64(byte_range) == 0 || !u128_match(hash, u128_zero()));
        if(!data_is_ready)
        {
          rd_store_view_loading_info(1, byte_range.min, byte_range.max);
        }
        else
        {
          rd_store_view_loading_info(0, 0, 0);
        }
        
        DR_FStrList byte_fstrs[256] = {0};
        DR_FStrList byte_fstrs_selected[256] = {0};
        if(data_is_ready)
        {
          Vec4F32 full_color = {0};
          UI_TagF("neutral") full_color = ui_color_from_name(str8_lit("text"));
          Vec4F32 zero_color = {0};
          UI_TagF("weak") zero_color = ui_color_from_name(str8_lit("text"));
          Vec4F32 selected_text_color = {0};
          UI_TagF("weak") selected_text_color = ui_color_from_name(str8_lit("text"));
          for(U64 idx = 0; idx < ArrayCount(byte_fstrs); idx += 1)
          {
            U8 byte = (U8)idx;
            F32 pct = byte/255.f;
            Vec4F32 text_color = mix_4f32(zero_color, full_color, pct);
            if(byte == 0)
            {
              text_color.w *= 0.5f;
            }
            DR_FStr fstr = {push_str8f(scratch.arena, "%02x", byte), {cell_font, cell_font_raster_flags, text_color, cell_font_size, 0, 0}};
            dr_fstrs_push(scratch.arena, &byte_fstrs[idx], &fstr);
            DR_FStr selected_fstr = {push_str8f(scratch.arena, "%02x", byte), {cell_font, cell_font_raster_flags, selected_text_color, cell_font_size, 0, 0}};
            dr_fstrs_push(scratch.arena, &byte_fstrs_selected[idx], &selected_fstr);
          }
        }
        
        UI_Box *container_box = &ui_nil_box;
        {
          ui_set_next_fixed_width(panel_dim.x);
          ui_set_next_fixed_height(panel_dim.y);
          ui_set_next_child_layout_axis(Axis2_Y);
          container_box = ui_build_box_from_stringf(0, "binary_view_container");
        }
        
        UI_Parent(container_box) UI_TagF("floating")
        {
          UI_Box *cursor_bar_box = &ui_nil_box;
          UI_Rect(addrbar_rect)
            cursor_bar_box = ui_build_box_from_string(UI_BoxFlag_DrawSideBottom|
                                                       UI_BoxFlag_DrawBackground|
                                                       UI_BoxFlag_DrawDropShadow|
                                                       UI_BoxFlag_DrawBackgroundBlur|
                                                       UI_BoxFlag_Floating|
                                                       UI_BoxFlag_Clickable, str8_lit("addrbar_box"));
          UI_Parent(cursor_bar_box)
            RD_Font(RD_FontSlot_Code)
            UI_FontSize(cell_font_size)
          {
            UI_Flags(UI_BoxFlag_DrawSideRight)
              UI_TextAlignment(UI_TextAlign_Center)
              UI_PrefWidth(ui_text_dim(10, 1))
              UI_TagF("weak")
              ui_labelf("Cursor Address");
            UI_TextAlignment(UI_TextAlign_Left)
              UI_PrefWidth(ui_pct(1, 0))
              UI_TagF(".")
            {
              ui_spacer(ui_em(0.75f, 1.f));
              ui_labelf("0x%016I64X", bv->cursor_off);
            }
          }
          UI_Signal sig = ui_signal_from_box(cursor_bar_box);
          if(ui_pressed(sig))
          {
            uishell_cmd("focus_panel");
          }
        }
        
        UI_Box *header_box = &ui_nil_box;
        UI_Parent(container_box) UI_FontSize(cell_font_size) UI_TagF("floating")
        {
          UI_Rect(header_rect)
            header_box = ui_build_box_from_string(UI_BoxFlag_DrawSideBottom|
                                                  UI_BoxFlag_DrawSideTop|
                                                  UI_BoxFlag_DrawBackground|
                                                  UI_BoxFlag_DrawDropShadow|
                                                  UI_BoxFlag_DrawBackgroundBlur|
                                                  UI_BoxFlag_Floating|
                                                  UI_BoxFlag_Clickable, str8_lit("table_header"));
          UI_Parent(header_box)
            RD_Font(RD_FontSlot_Code)
            UI_FontSize(cell_font_size)
          {
            UI_PrefWidth(ui_px(address_margin_width_px, 1.f)) ui_labelf("Address");
            UI_PrefWidth(ui_px(cell_width_px, 1.f))
              UI_TextAlignment(UI_TextAlign_Center)
            {
              for(U64 col_idx = 0; col_idx < num_columns; col_idx += 1)
              {
                U64 selection_col_min = selection.min%num_columns;
                U64 selection_col_max = (selection.max != 0 ? selection.max-1 : selection.max)%num_columns;
                B32 selection_spans_rows = (selection.max != 0 && selection.min/num_columns != (selection.max-1)/num_columns);
                B32 column_is_selected = (selection_spans_rows ||
                                          (selection_col_min <= col_idx && col_idx <= selection_col_max));
                UI_TagF(column_is_selected ? "" : "weak") ui_labelf("%I64X", col_idx);
              }
            }
            ui_spacer(ui_px(cell_big_glyph_advance*1.5f, 1.f));
            UI_WidthFill ui_labelf("ASCII");
          }
          UI_Signal sig = ui_signal_from_box(header_box);
          if(ui_pressed(sig))
          {
            uishell_cmd("focus_panel");
          }
        }
        
        UI_Box *footer_box = &ui_nil_box;
        UI_Parent(container_box) UI_FontSize(main_font_size) UI_TagF("floating")
        {
          ui_set_next_fixed_x(footer_rect.x0);
          ui_set_next_fixed_y(footer_rect.y0);
          ui_set_next_fixed_width(dim_2f32(footer_rect).x);
          ui_set_next_fixed_height(dim_2f32(footer_rect).y);
          footer_box = ui_build_box_from_string(UI_BoxFlag_Clickable|
                                                UI_BoxFlag_DrawSideTop|
                                                UI_BoxFlag_DrawBackground|
                                                UI_BoxFlag_DrawBackgroundBlur|
                                                UI_BoxFlag_DrawDropShadow, str8_lit("footer"));
          UI_Parent(footer_box) RD_Font(RD_FontSlot_Code) UI_TextAlignment(UI_TextAlign_Center) UI_PrefWidth(ui_text_dim(10, 1)) UI_TagF("weak")
          {
            if(file_path.size != 0)
            {
              ui_label(file_path);
              ui_spacer(ui_em(1.5f, 1.f));
            }
            ui_labelf("Offset: 0x%I64X", bv->cursor_off);
            ui_spacer(ui_pct(1, 0));
            ui_labelf("%S", str8_from_memory_size(scratch.arena, props.size));
            ui_labelf("%I64d rows", row_count);
            ui_labelf("Selected: %S", str8_from_memory_size(scratch.arena, dim_1u64(selection)));
            ui_labelf("(read only)");
          }
          UI_Signal sig = ui_signal_from_box(footer_box);
          if(ui_pressed(sig))
          {
            uishell_cmd("focus_panel");
          }
        }
        
        UI_Box *scrollable_box = &ui_nil_box;
        UI_Parent(container_box)
        {
          UI_ScrollRegionAxis axes[Axis2_COUNT] = {0};
          axes[Axis2_Y] = (UI_ScrollRegionAxis){scroll_pos.y, scroll_idx_rng, num_possible_visible_rows};
          UI_Key key = ui_key_from_string(ui_active_seed_key(), str8_lit("scrollable_box"));
          UI_ScrollRegionSignal region_sig = ui_scroll_region_build(container_box, key, &binary_region, axes,
                                                                    UI_BoxFlag_Scroll|UI_BoxFlag_ScrollPrecise|UI_BoxFlag_AllowOverflowY);
          scroll_pos.y = region_sig.position.y;
          scrollable_box = region_sig.content_box;
          scrollable_box->view_off.y = scrollable_box->view_off_target.y = row_height_px*(ui_scroll_pt_offset(scroll_pos.y)-floor_f32(ui_scroll_pt_offset(scroll_pos.y)));
        }
        
        UI_Box *row_container_box = &ui_nil_box;
        UI_Parent(scrollable_box) UI_WidthFill UI_HeightFill
        {
          ui_set_next_child_layout_axis(Axis2_Y);
          row_container_box = ui_build_box_from_string(UI_BoxFlag_Clickable, str8_lit("binary_row_container"));
        }
        
        if(!data_is_ready)
        {
          UI_Parent(row_container_box) UI_PrefHeight(ui_children_sum(1)) UI_Row UI_Padding(ui_em(0.75f, 1.f))
          {
            UI_TagF("weak") ui_label(str8_lit("Loading..."));
          }
        }
        else
        {
          U64 mouse_hover_byte_num = 0;
          UI_Signal row_container_sig = ui_signal_from_box(row_container_box);
          if(ui_hovering(row_container_sig) || ui_dragging(row_container_sig))
          {
            Vec2F32 mouse_rel = sub_2f32(ui_mouse(), row_container_box->rect.p0);
            U64 row_idx = (U64)ClampBot(0, mouse_rel.y) / (U64)row_height_px;
            
            if(mouse_hover_byte_num == 0)
            {
              U64 col_idx = (U64)ClampBot(mouse_rel.x-address_margin_width_px, 0) / (U64)cell_width_px;
              if(col_idx < num_columns)
              {
                mouse_hover_byte_num = byte_range.min + row_idx*num_columns + col_idx + 1;
              }
            }
            if(mouse_hover_byte_num == 0)
            {
              U64 col_idx = (U64)ClampBot(mouse_rel.x - (address_margin_width_px + cell_width_px*num_columns + cell_big_glyph_advance*1.5f), 0) / (U64)cell_big_glyph_advance;
              col_idx = ClampTop(col_idx, num_columns-1);
              mouse_hover_byte_num = byte_range.min + row_idx*num_columns + col_idx + 1;
            }
            mouse_hover_byte_num = Clamp(1, mouse_hover_byte_num, props.size);
          }
          if(ui_pressed(row_container_sig))
          {
            uishell_cmd("focus_panel");
          }
          if(ui_dragging(row_container_sig) && mouse_hover_byte_num != 0)
          {
            if(!contains_2f32(row_container_sig.box->rect, ui_mouse()))
            {
              bv->contain_cursor = 1;
            }
            bv->cursor_off = mouse_hover_byte_num-1;
            if(ui_pressed(row_container_sig))
            {
              bv->mark_off = bv->cursor_off;
            }
            selection = uishell_binary_selection_from_state(bv);
          }
          
          UI_Parent(row_container_box) RD_Font(RD_FontSlot_Code) UI_FontSize(cell_font_size)
          {
            U8 *row_ascii_buffer = push_array(scratch.arena, U8, num_columns);
            UI_WidthFill UI_PrefHeight(ui_px(row_height_px, 1.f))
              for(S64 row_idx = visible_row_rng.min; row_idx <= visible_row_rng.max; row_idx += 1)
            {
              U64 row_off = (U64)row_idx*num_columns;
              if(row_off >= props.size)
              {
                break;
              }
              U64 row_opl = Min(row_off+num_columns, props.size);
              Rng1U64 row_range = r1u64(row_off, row_opl);
              UI_Box *row = ui_build_box_from_stringf(0, "row_%I64x", row_off);
              UI_Parent(row)
              {
                UI_PrefWidth(ui_px(address_margin_width_px, 1.f))
                {
                  if(dim_1u64(intersect_1u64(selection, row_range)) == 0)
                  {
                    ui_set_next_tag(str8_lit("weak"));
                  }
                  ui_labelf("0x%016I64x", row_off);
                }
                UI_PrefWidth(ui_px(cell_width_px, 1.f))
                  UI_TextAlignment(UI_TextAlign_Center)
                  UI_CornerRadius(0)
                {
                  for(U64 col_idx = 0; col_idx < num_columns; col_idx += 1)
                  {
                    U64 global_byte_idx = row_off + col_idx;
                    if(global_byte_idx >= props.size)
                    {
                      ui_build_box_from_key(0, ui_key_zero());
                    }
                    else
                    {
                      U64 visible_byte_idx = global_byte_idx - byte_range.min;
                      U8 byte_value = visible_byte_idx < data.size ? data.str[visible_byte_idx] : 0;
                      B32 byte_is_selected = contains_1u64(selection, global_byte_idx);
                      UI_BoxFlags cell_flags = UI_BoxFlag_DrawText;
                      Vec4F32 cell_bd_rgba = ui_color_from_name(str8_lit("text"));
                      UI_TagF("weak") cell_bd_rgba = ui_color_from_name(str8_lit("text"));
                      
                      if(mouse_hover_byte_num == global_byte_idx+1)
                      {
                        cell_flags |= UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawDropShadow;
                      }
                      if(selection.min == global_byte_idx)
                      {
                        cell_flags |= UI_BoxFlag_DrawSideLeft;
                      }
                      if(selection.max != 0 && selection.max-1 == global_byte_idx)
                      {
                        cell_flags |= UI_BoxFlag_DrawSideRight;
                      }
                      if(row_idx == (S64)(selection.min/num_columns) && byte_is_selected)
                      {
                        cell_flags |= UI_BoxFlag_DrawSideTop;
                      }
                      if(selection.max != 0 && row_idx == (S64)((selection.max-1)/num_columns) && byte_is_selected)
                      {
                        cell_flags |= UI_BoxFlag_DrawSideBottom;
                      }
                      
                      if(cell_bd_rgba.w != 0)
                      {
                        ui_set_next_border_color(cell_bd_rgba);
                      }
                      UI_Box *cell_box = ui_build_box_from_key(cell_flags, ui_key_zero());
                      if(byte_is_selected)
                      {
                        ui_box_equip_display_fstrs(cell_box, &byte_fstrs_selected[byte_value]);
                      }
                      else
                      {
                        ui_box_equip_display_fstrs(cell_box, &byte_fstrs[byte_value]);
                      }
                    }
                  }
                }
                ui_spacer(ui_px(cell_big_glyph_advance*1.5f, 1.f));
                UI_WidthFill UI_TextPadding(0)
                {
                  MemoryZero(row_ascii_buffer, num_columns);
                  U64 num_bytes_this_row = 0;
                  for(U64 col_idx = 0; col_idx < num_columns; col_idx += 1)
                  {
                    U64 global_byte_idx = row_off + col_idx;
                    if(global_byte_idx < row_opl)
                    {
                      U64 visible_byte_idx = global_byte_idx - byte_range.min;
                      U8 byte_value = visible_byte_idx < data.size ? data.str[visible_byte_idx] : 0;
                      row_ascii_buffer[col_idx] = uishell_byte_is_printable_ascii(byte_value) ? byte_value : '.';
                      num_bytes_this_row += 1;
                    }
                  }
                  String8 ascii_text = str8(row_ascii_buffer, num_bytes_this_row);
                  UI_Box *ascii_box = ui_build_box_from_stringf(UI_BoxFlag_DrawText, "%S###ascii_row_%I64x", ascii_text, row_off);
                  if(dim_1u64(intersect_1u64(selection, row_range)) != 0)
                  {
                    Rng1U64 selection_in_row = intersect_1u64(row_range, selection);
                    DR_Bucket *bucket = dr_bucket_make();
                    DR_BucketScope(bucket)
                    {
                      Vec2F32 text_pos = ui_box_text_position(ascii_box);
                      dr_rect(r2f32p(text_pos.x + fnt_dim_from_tag_size_string(cell_font, cell_font_size, 0, 0, str8_prefix(ascii_text, selection_in_row.min-row_range.min)).x - cell_font_size/8.f,
                                     ascii_box->rect.y0,
                                     text_pos.x + fnt_dim_from_tag_size_string(cell_font, cell_font_size, 0, 0, str8_prefix(ascii_text, selection_in_row.max-row_range.min)).x + cell_font_size/4.f,
                                     ascii_box->rect.y1),
                              selection_color, 0, 0, 1.f);
                    }
                    ui_box_equip_draw_bucket(ascii_box, bucket);
                  }
                  if(mouse_hover_byte_num != 0 && contains_1u64(row_range, mouse_hover_byte_num-1))
                  {
                    DR_Bucket *bucket = dr_bucket_make();
                    DR_BucketScope(bucket)
                    {
                      Vec2F32 text_pos = ui_box_text_position(ascii_box);
                      U64 hover_off = mouse_hover_byte_num-1-row_range.min;
                      dr_rect(r2f32p(text_pos.x + fnt_dim_from_tag_size_string(cell_font, cell_font_size, 0, 0, str8_prefix(ascii_text, hover_off)).x - cell_font_size/8.f,
                                     ascii_box->rect.y0,
                                     text_pos.x + fnt_dim_from_tag_size_string(cell_font, cell_font_size, 0, 0, str8_prefix(ascii_text, hover_off+1)).x + cell_font_size/4.f,
                                     ascii_box->rect.y1),
                              border_color, 1.f, 3.f, 1.f);
                    }
                    ui_box_equip_draw_bucket(ascii_box, bucket);
                  }
                }
              }
            }
          }
        }
        
        {
          UI_Signal sig = ui_signal_from_box(scrollable_box);
          if(row_height_px > 0)
          {
            ui_scroll_pt_scroll(&scroll_pos.y, sig.scroll_px.y/row_height_px, scroll_idx_rng, 0);
          }
          if(sig.scroll.y != 0)
          {
            S64 new_idx = scroll_pos.y.idx + sig.scroll.y;
            new_idx = clamp_1s64(scroll_idx_rng, new_idx);
            ui_scroll_pt_target_idx(&scroll_pos.y, new_idx);
          }
        }
      }
    }
  }
  
  rd_store_view_scroll_pos(scroll_pos);
  rd_store_view_param_u64(str8_lit("cursor"), bv->cursor_off);
  rd_store_view_param_u64(str8_lit("mark"), bv->mark_off);
  access_close(access);
  scratch_end(scratch);
}

////////////////////////////////
//~ rjf: Bitmap View

typedef struct UIShell_BitmapTopology UIShell_BitmapTopology;
struct UIShell_BitmapTopology
{
  Vec2S16 dim;
  R_Tex2DFormat fmt;
};

typedef struct UIShell_BitmapCanvasBoxDrawData UIShell_BitmapCanvasBoxDrawData;
struct UIShell_BitmapCanvasBoxDrawData
{
  Vec2F32 view_center_pos;
  F32 zoom;
};

internal AC_Artifact
uishell_bitmap_artifact_create(String8 key, B32 *cancel_signal, B32 *retry_out, U64 *gen_out)
{
  Access *access = access_open();
  
  U128 hash = {0};
  UIShell_BitmapTopology top = {0};
  {
    U64 key_read_off = 0;
    key_read_off += str8_deserial_read_struct(key, key_read_off, &hash);
    key_read_off += str8_deserial_read_struct(key, key_read_off, &top);
  }
  String8 data = c_data_from_hash(access, hash);
  
  R_Handle texture = {0};
  if(top.dim.x > 0 && top.dim.y > 0 &&
     data.size >= (U64)top.dim.x*(U64)top.dim.y*(U64)r_tex2d_format_bytes_per_pixel_table[top.fmt])
  {
    texture = r_tex2d_alloc(R_ResourceKind_Static, v2s32(top.dim.x, top.dim.y), top.fmt, data.str);
  }
  
  AC_Artifact artifact = {0};
  StaticAssert(sizeof(artifact) >= sizeof(texture), tex_artifact_size_check);
  MemoryCopy(&artifact, &texture, Min(sizeof(texture), sizeof(artifact)));
  
  access_close(access);
  return artifact;
}

internal void
uishell_bitmap_artifact_destroy(AC_Artifact artifact)
{
  R_Handle texture = {0};
  MemoryCopy(&texture, &artifact, Min(sizeof(texture), sizeof(artifact)));
  r_tex2d_release(texture);
}

internal Vec2F32
uishell_bitmap_screen_from_canvas_pos(Vec2F32 view_center_pos, F32 zoom, Rng2F32 rect, Vec2F32 cvs)
{
  Vec2F32 scr =
  {
    .x = (rect.x0+rect.x1)/2 + (cvs.x - view_center_pos.x) * zoom,
    .y = (rect.y0+rect.y1)/2 + (cvs.y - view_center_pos.y) * zoom,
  };
  return scr;
}

internal Rng2F32
uishell_bitmap_screen_from_canvas_rect(Vec2F32 view_center_pos, F32 zoom, Rng2F32 rect, Rng2F32 cvs)
{
  Rng2F32 scr = r2f32(uishell_bitmap_screen_from_canvas_pos(view_center_pos, zoom, rect, cvs.p0),
                      uishell_bitmap_screen_from_canvas_pos(view_center_pos, zoom, rect, cvs.p1));
  return scr;
}

internal Vec2F32
uishell_bitmap_canvas_from_screen_pos(Vec2F32 view_center_pos, F32 zoom, Rng2F32 rect, Vec2F32 scr)
{
  Vec2F32 cvs =
  {
    .x = (scr.x - (rect.x0+rect.x1)/2) / zoom + view_center_pos.x,
    .y = (scr.y - (rect.y0+rect.y1)/2) / zoom + view_center_pos.y,
  };
  return cvs;
}

internal Rng2F32
uishell_bitmap_canvas_from_screen_rect(Vec2F32 view_center_pos, F32 zoom, Rng2F32 rect, Rng2F32 scr)
{
  Rng2F32 cvs = r2f32(uishell_bitmap_canvas_from_screen_pos(view_center_pos, zoom, rect, scr.p0),
                      uishell_bitmap_canvas_from_screen_pos(view_center_pos, zoom, rect, scr.p1));
  return cvs;
}

internal UI_BOX_CUSTOM_DRAW(uishell_bitmap_view_canvas_box_draw)
{
  UIShell_BitmapCanvasBoxDrawData *draw_data = (UIShell_BitmapCanvasBoxDrawData *)user_data;
  Rng2F32 rect_scrn = box->rect;
  Rng2F32 rect_cvs = uishell_bitmap_canvas_from_screen_rect(draw_data->view_center_pos, draw_data->zoom, rect_scrn, rect_scrn);
  F32 grid_cell_size_cvs = box->font_size*10.f;
  F32 grid_line_thickness_px = Max(2.f, box->font_size*0.1f);
  Vec4F32 grid_line_color = {0};
  UI_TagF("weak")
  {
    grid_line_color = ui_color_from_name(str8_lit("text"));
  }
  for EachEnumVal(Axis2, axis)
  {
    for(F32 v = rect_cvs.p0.v[axis] - mod_f32(rect_cvs.p0.v[axis], grid_cell_size_cvs);
        v < rect_cvs.p1.v[axis];
        v += grid_cell_size_cvs)
    {
      Vec2F32 p_cvs = {0};
      p_cvs.v[axis] = v;
      Vec2F32 p_scr = uishell_bitmap_screen_from_canvas_pos(draw_data->view_center_pos, draw_data->zoom, rect_scrn, p_cvs);
      Rng2F32 rect = {0};
      rect.p0.v[axis] = p_scr.v[axis] - grid_line_thickness_px/2;
      rect.p1.v[axis] = p_scr.v[axis] + grid_line_thickness_px/2;
      rect.p0.v[axis2_flip(axis)] = box->rect.p0.v[axis2_flip(axis)];
      rect.p1.v[axis2_flip(axis)] = box->rect.p1.v[axis2_flip(axis)];
      dr_rect(rect, grid_line_color, 0, 0, 1.f);
    }
  }
}

EV_EXPAND_RULE_INFO_FUNCTION_DEF(bitmap)
{
  EV_ExpandInfo info = {0};
  info.row_count = 8;
  info.single_item = 1;
  return info;
}

WH_VIEW_UI_FUNCTION_DEF(bitmap)
{
  Rng2F32 rect = ctx->rect;
  E_Eval eval = ctx->legacy_eval;
  Temp scratch = scratch_begin(0, 0);
  Access *access = access_open();
  
  Vec2S32 dim = v2s32((S32)wh_view_setting_u64(ctx, str8_lit("w")), (S32)wh_view_setting_u64(ctx, str8_lit("h")));
  String8 fmt_string = wh_view_setting(ctx, str8_lit("fmt"));
  R_Tex2DFormat fmt = R_Tex2DFormat_RGBA8;
  for EachEnumVal(R_Tex2DFormat, f)
  {
    if(str8_match(fmt_string, r_tex2d_format_display_string_table[f], StringMatchFlag_CaseInsensitive))
    {
      fmt = f;
      break;
    }
  }
  Rng1U64 eval_range = e_range_from_eval(eval);
  U64 base_offset = eval_range.min;
  U64 expected_size = dim.x*dim.y*r_tex2d_format_bytes_per_pixel_table[fmt];
  Rng1U64 offset_range = r1u64(base_offset, base_offset + expected_size);
  
  F32 zoom = rd_view_setting_value_from_name(str8_lit("zoom")).f32;
  Vec2F32 view_center_pos =
  {
    .x = rd_view_setting_value_from_name(str8_lit("x")).f32,
    .y = rd_view_setting_value_from_name(str8_lit("y")).f32,
  };
  if(zoom == 0)
  {
    F32 available_dim_y = dim_2f32(rect).y;
    F32 image_dim_y = (F32)dim.y;
    zoom = image_dim_y != 0 ? (available_dim_y / image_dim_y) * 0.8f : 1.f;
  }
  
  C_Key texture_key = rd_key_from_eval_space_range(eval.space, offset_range, 0);
  UIShell_BitmapTopology topology = {v2s16(dim.x, dim.y), fmt};
  U128 data_hash = {0};
  R_Handle texture = {0};
  for EachIndex(rewind_idx, C_KEY_HASH_HISTORY_COUNT)
  {
    U128 hash = c_hash_from_key(texture_key, rewind_idx);
#pragma pack(push, 1)
    struct
    {
      U128 hash;
      UIShell_BitmapTopology top;
    }
    key_data = {hash, topology};
#pragma pack(pop)
    String8 key = str8_struct(&key_data);
    AC_Artifact artifact = ac_artifact_from_key(access, key, uishell_bitmap_artifact_create, uishell_bitmap_artifact_destroy, 0);
    R_Handle texture_candidate = {0};
    MemoryCopy(&texture_candidate, &artifact, Min(sizeof(texture_candidate), sizeof(artifact)));
    if(!r_handle_match(texture_candidate, r_handle_zero()))
    {
      data_hash = hash;
      texture = texture_candidate;
      break;
    }
  }
  String8 data = c_data_from_hash(access, data_hash);
  
  if(offset_range.max != offset_range.min &&
     eval.string.size != 0 &&
     eval.msgs.max_kind == E_MsgKind_Null &&
     (u128_match(data_hash, u128_zero()) ||
      r_handle_match(texture, r_handle_zero()) ||
      data.size == 0))
  {
    rd_store_view_loading_info(1, 0, 0);
  }
  
  UI_Box *canvas_box = &ui_nil_box;
  Vec2F32 canvas_dim = dim_2f32(rect);
  Rng2F32 canvas_rect = r2f32p(0, 0, canvas_dim.x, canvas_dim.y);
  UI_Rect(canvas_rect)
  {
    canvas_box = ui_build_box_from_stringf(UI_BoxFlag_Clip|UI_BoxFlag_Clickable|UI_BoxFlag_Scroll, "bmp_canvas");
  }
  
  UI_Signal canvas_sig = ui_signal_from_box(canvas_box);
  {
    if(ui_dragging(canvas_sig))
    {
      if(ui_pressed(canvas_sig))
      {
        uishell_cmd("focus_panel");
        ui_store_drag_struct(&view_center_pos);
      }
      Vec2F32 start_view_center_pos = *ui_get_drag_struct(Vec2F32);
      Vec2F32 drag_delta_scr = ui_drag_delta();
      Vec2F32 drag_delta_cvs = scale_2f32(drag_delta_scr, 1.f/zoom);
      Vec2F32 new_view_center_pos = sub_2f32(start_view_center_pos, drag_delta_cvs);
      view_center_pos = new_view_center_pos;
    }
    if(canvas_sig.scroll.y != 0)
    {
      F32 new_zoom = zoom - zoom*canvas_sig.scroll.y/10.f;
      new_zoom = Clamp(1.f/256.f, new_zoom, 256.f);
      Vec2F32 mouse_scr_pre = sub_2f32(ui_mouse(), rect.p0);
      Vec2F32 mouse_cvs = uishell_bitmap_canvas_from_screen_pos(view_center_pos, zoom, canvas_rect, mouse_scr_pre);
      zoom = new_zoom;
      Vec2F32 mouse_scr_pst = uishell_bitmap_screen_from_canvas_pos(view_center_pos, zoom, canvas_rect, mouse_cvs);
      Vec2F32 drift_scr = sub_2f32(mouse_scr_pst, mouse_scr_pre);
      view_center_pos = add_2f32(view_center_pos, scale_2f32(drift_scr, 1.f/new_zoom));
    }
    if(ui_double_clicked(canvas_sig))
    {
      ui_kill_action();
      MemoryZeroStruct(&view_center_pos);
      zoom = 1.f;
    }
  }
  
  {
    UIShell_BitmapCanvasBoxDrawData *draw_data = push_array(ui_build_arena(), UIShell_BitmapCanvasBoxDrawData, 1);
    draw_data->view_center_pos = view_center_pos;
    draw_data->zoom = zoom;
    ui_box_equip_custom_draw(canvas_box, uishell_bitmap_view_canvas_box_draw, draw_data);
  }
  
  Rng2F32 img_rect_cvs = r2f32p(-topology.dim.x/2, -topology.dim.y/2, +topology.dim.x/2, +topology.dim.y/2);
  Rng2F32 img_rect_scr = uishell_bitmap_screen_from_canvas_rect(view_center_pos, zoom, canvas_rect, img_rect_cvs);
  
  Vec2S32 mouse_bmp = v2s32(-1, -1);
  if(ui_hovering(canvas_sig) && !ui_dragging(canvas_sig))
  {
    Vec2F32 mouse_scr = sub_2f32(ui_mouse(), rect.p0);
    Vec2F32 mouse_cvs = uishell_bitmap_canvas_from_screen_pos(view_center_pos, zoom, canvas_rect, mouse_scr);
    if(contains_2f32(img_rect_cvs, mouse_cvs))
    {
      mouse_bmp = v2s32((S32)(mouse_cvs.x-img_rect_cvs.x0), (S32)(mouse_cvs.y-img_rect_cvs.y0));
      S64 off_px = mouse_bmp.y*topology.dim.x + mouse_bmp.x;
      S64 off_bytes = off_px*r_tex2d_format_bytes_per_pixel_table[topology.fmt];
      if(0 <= off_bytes && off_bytes+r_tex2d_format_bytes_per_pixel_table[topology.fmt] <= data.size &&
         r_tex2d_format_bytes_per_pixel_table[topology.fmt] != 0)
      {
        B32 color_is_good = 1;
        Vec4F32 color = {0};
        switch(topology.fmt)
        {
          default:{color_is_good = 0;}break;
          case R_Tex2DFormat_R8:     {color = v4f32(((U8 *)(data.str+off_bytes))[0]/255.f, 0, 0, 1);}break;
          case R_Tex2DFormat_RG8:    {color = v4f32(((U8 *)(data.str+off_bytes))[0]/255.f, ((U8 *)(data.str+off_bytes))[1]/255.f, 0, 1);}break;
          case R_Tex2DFormat_RGBA8:  {color = v4f32(((U8 *)(data.str+off_bytes))[0]/255.f, ((U8 *)(data.str+off_bytes))[1]/255.f, ((U8 *)(data.str+off_bytes))[2]/255.f, ((U8 *)(data.str+off_bytes))[3]/255.f);}break;
          case R_Tex2DFormat_BGRA8:  {color = v4f32(((U8 *)(data.str+off_bytes))[2]/255.f, ((U8 *)(data.str+off_bytes))[1]/255.f, ((U8 *)(data.str+off_bytes))[0]/255.f, ((U8 *)(data.str+off_bytes))[3]/255.f);}break;
          case R_Tex2DFormat_R16:    {color = v4f32(((U16 *)(data.str+off_bytes))[0]/(F32)max_U16, 0, 0, 1);}break;
          case R_Tex2DFormat_RGBA16: {color = v4f32(((U16 *)(data.str+off_bytes))[0]/(F32)max_U16, ((U16 *)(data.str+off_bytes))[1]/(F32)max_U16, ((U16 *)(data.str+off_bytes))[2]/(F32)max_U16, ((U16 *)(data.str+off_bytes))[3]/(F32)max_U16);}break;
          case R_Tex2DFormat_R32:    {color = v4f32(((F32 *)(data.str+off_bytes))[0], 0, 0, 1);}break;
          case R_Tex2DFormat_RG32:   {color = v4f32(((F32 *)(data.str+off_bytes))[0], ((F32 *)(data.str+off_bytes))[1], 0, 1);}break;
          case R_Tex2DFormat_RGBA32: {color = v4f32(((F32 *)(data.str+off_bytes))[0], ((F32 *)(data.str+off_bytes))[1], ((F32 *)(data.str+off_bytes))[2], ((F32 *)(data.str+off_bytes))[3]);}break;
        }
        if(color_is_good)
        {
          Vec4F32 hsva = hsva_from_rgba(color);
          ui_do_color_tooltip_hsva(hsva);
        }
      }
    }
  }
  
  UI_Parent(canvas_box)
  {
    if(0 <= mouse_bmp.x && mouse_bmp.x < dim.x &&
       0 <= mouse_bmp.y && mouse_bmp.y < dim.y)
    {
      F32 pixel_size_scr = 1.f*zoom;
      Rng2F32 indicator_rect_scr = r2f32p(img_rect_scr.x0 + mouse_bmp.x*pixel_size_scr,
                                          img_rect_scr.y0 + mouse_bmp.y*pixel_size_scr,
                                          img_rect_scr.x0 + (mouse_bmp.x+1)*pixel_size_scr,
                                          img_rect_scr.y0 + (mouse_bmp.y+1)*pixel_size_scr);
      UI_Rect(indicator_rect_scr)
      {
        ui_build_box_from_key(UI_BoxFlag_DrawBorder|UI_BoxFlag_Floating, ui_key_zero());
      }
    }
    UI_Rect(img_rect_scr) UI_Flags(UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawDropShadow|UI_BoxFlag_Floating)
    {
      ui_image(texture, R_Tex2DSampleKind_Nearest, r2f32p(0, 0, (F32)dim.x, (F32)dim.y), v4f32(1, 1, 1, 1), 0, str8_lit("bmp_image"));
    }
  }
  
  rd_store_view_param_f32(str8_lit("zoom"), zoom);
  rd_store_view_param_f32(str8_lit("x"), view_center_pos.x);
  rd_store_view_param_f32(str8_lit("y"), view_center_pos.y);
  
  access_close(access);
  scratch_end(scratch);
}

////////////////////////////////
//~ rjf: Color View

typedef struct UIShell_EvalColor UIShell_EvalColor;
struct UIShell_EvalColor
{
  Vec4F32 rgba;
  E_Eval rgba_evals[4];
};

internal UIShell_EvalColor
uishell_eval_color_from_eval(E_Eval eval)
{
  Temp scratch = scratch_begin(0, 0);
  
  E_Eval component_evals[4] = {0};
  {
    typedef struct LeafTask LeafTask;
    struct LeafTask
    {
      LeafTask *next;
      E_Eval eval;
    };
    U64 num_components_left = 4;
    LeafTask start_task = {0, eval};
    LeafTask *first_task = &start_task;
    LeafTask *last_task = first_task;
    for(LeafTask *t = first_task; t != 0 && num_components_left > 0; t = t->next)
    {
      E_Type *type = e_type_from_key(e_type_key_unwrap(t->eval.irtree.type_key, E_TypeUnwrapFlag_AllDecorative));
      switch(type->kind)
      {
        default:{}break;
        case E_TypeKind_U32:
        case E_TypeKind_S32:
        case E_TypeKind_U64:
        case E_TypeKind_S64:
        {
          component_evals[0] = e_value_eval_from_eval(e_eval_wrapf(t->eval, "(float32)(($ & 0xff000000) >> 24) / 255.f"));
          component_evals[1] = e_value_eval_from_eval(e_eval_wrapf(t->eval, "(float32)(($ & 0x00ff0000) >> 16) / 255.f"));
          component_evals[2] = e_value_eval_from_eval(e_eval_wrapf(t->eval, "(float32)(($ & 0x0000ff00) >> 8) / 255.f"));
          component_evals[3] = e_value_eval_from_eval(e_eval_wrapf(t->eval, "(float32)(($ & 0x000000ff) >> 0) / 255.f"));
          num_components_left -= 4;
        }break;
        case E_TypeKind_Array:
        {
          component_evals[0] = e_value_eval_from_eval(e_eval_wrapf(t->eval, "(float32)($[0])"));
          component_evals[1] = e_value_eval_from_eval(e_eval_wrapf(t->eval, "(float32)($[1])"));
          component_evals[2] = e_value_eval_from_eval(e_eval_wrapf(t->eval, "(float32)($[2])"));
          component_evals[3] = e_value_eval_from_eval(e_eval_wrapf(t->eval, "(float32)($[3])"));
          num_components_left -= 4;
        }break;
      }
    }
  }
  
  UIShell_EvalColor result = {0};
  {
    E_Type *lens_type = e_type_from_key(eval.irtree.type_key);
    for(E_Type *t = lens_type; t->kind == E_TypeKind_Lens; t = e_type_from_key(t->direct_type_key))
    {
      if(str8_match(t->name, str8_lit("color"), 0))
      {
        lens_type = t;
        break;
      }
    }
    String8 format_string = str8_lit("rgba");
    if(lens_type->kind == E_TypeKind_Lens && lens_type->count > 0)
    {
      format_string = lens_type->args[0]->string;
    }
    if(str8_match(format_string, str8_lit("rgba"), 0))
    {
      result.rgba_evals[0] = component_evals[0];
      result.rgba_evals[1] = component_evals[1];
      result.rgba_evals[2] = component_evals[2];
      result.rgba_evals[3] = component_evals[3];
    }
    else if(str8_match(format_string, str8_lit("argb"), 0))
    {
      result.rgba_evals[0] = component_evals[1];
      result.rgba_evals[1] = component_evals[2];
      result.rgba_evals[2] = component_evals[3];
      result.rgba_evals[3] = component_evals[0];
    }
    else if(str8_match(format_string, str8_lit("bgra"), 0))
    {
      result.rgba_evals[0] = component_evals[2];
      result.rgba_evals[1] = component_evals[1];
      result.rgba_evals[2] = component_evals[0];
      result.rgba_evals[3] = component_evals[3];
    }
    else if(str8_match(format_string, str8_lit("abgr"), 0))
    {
      result.rgba_evals[0] = component_evals[3];
      result.rgba_evals[1] = component_evals[2];
      result.rgba_evals[2] = component_evals[1];
      result.rgba_evals[3] = component_evals[0];
    }
    for EachIndex(idx, 4)
    {
      result.rgba.v[idx] = e_value_eval_from_eval(result.rgba_evals[idx]).value.f32;
    }
  }
  
  scratch_end(scratch);
  return result;
}

EV_EXPAND_RULE_INFO_FUNCTION_DEF(color)
{
  EV_ExpandInfo info = {0};
  info.row_count = 12;
  info.single_item = 1;
  return info;
}

typedef struct UIShell_ColorViewState UIShell_ColorViewState;
struct UIShell_ColorViewState
{
  B32 initialized;
  U32 start_rgba_u32;
  Vec4F32 hsva;
};

WH_VIEW_UI_FUNCTION_DEF(color)
{
  Rng2F32 rect = ctx->rect;
  E_Eval eval = ctx->legacy_eval;
  Temp scratch = scratch_begin(0, 0);
  
  UIShell_ColorViewState *state = wh_view_state(ctx, UIShell_ColorViewState);
  UIShell_EvalColor eval_color = uishell_eval_color_from_eval(eval);
  U32 rgba_u32 = u32_from_rgba(eval_color.rgba);
  if(!state->initialized || rgba_u32 != state->start_rgba_u32)
  {
    Vec4F32 rgba = eval_color.rgba;
    Vec4F32 hsva = hsva_from_rgba(rgba);
    state->initialized = 1;
    state->start_rgba_u32 = rgba_u32;
    state->hsva = hsva;
  }
  Vec4F32 hsva = state->hsva;
  Vec4F32 rgba = rgba_from_hsva(hsva);
  
  Vec2F32 dim = dim_2f32(rect);
  F32 sv_dim_px = Min(dim.x, dim.y);
  F32 padding = sv_dim_px*0.2f;
  sv_dim_px -= padding*2.f;
  sv_dim_px = Min(sv_dim_px, ui_top_font_size()*70.f);
  
  {
    UI_WidthFill UI_HeightFill
      UI_PrefHeight(ui_children_sum(1)) UI_Column UI_Padding(ui_pct(1.f, 0.f))
      UI_PrefHeight(ui_children_sum(1)) UI_Row UI_Padding(ui_pct(1.f, 0.f))
      UI_PrefWidth(ui_px(sv_dim_px, 1.f))
      UI_PrefHeight(ui_px(sv_dim_px, 1.f))
      RD_Font(RD_FontSlot_Code)
    {
      UI_Signal sv_sig = ui_sat_val_pickerf(hsva.x, &hsva.y, &hsva.z, "sat_val_picker");
      UI_Signal h_sig  = {0};
      UI_Signal a_sig  = {0};
      ui_spacer(ui_em(1.f, 1.f));
      UI_PrefWidth(ui_em(3.f, 1.f))
      {
        h_sig  = ui_hue_pickerf(&hsva.x, hsva.y, hsva.z, "hue_picker");
      }
      ui_spacer(ui_em(1.f, 1.f));
      UI_PrefWidth(ui_em(3.f, 1.f))
      {
        a_sig  = ui_alpha_pickerf(&hsva.w, "alpha_picker");
      }
      ui_spacer(ui_em(1.f, 1.f));
      UI_PrefWidth(ui_children_sum(1)) UI_Column
      {
        UI_PrefWidth(ui_em(6.f, 0.f)) UI_PrefHeight(ui_em(6.f, 0.f))
          UI_BackgroundColor(linear_from_srgba(v4f32(rgba.x, rgba.y, rgba.z, 1.f)))
          UI_CornerRadius(4.f)
          UI_PrefWidth(ui_em(6.f, 1.f)) UI_PrefHeight(ui_em(6.f, 1.f))
          ui_build_box_from_string(UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawBackground, str8_lit(""));
        ui_spacer(ui_em(2.f, 1.f));
        UI_PrefWidth(ui_children_sum(1)) UI_PrefHeight(ui_children_sum(1)) UI_Row
        {
          UI_PrefWidth(ui_children_sum(1)) UI_Column UI_PrefWidth(ui_text_dim(10, 1)) UI_PrefHeight(ui_em(2.f, 0.f)) RD_Font(RD_FontSlot_Code)
            UI_TagF("weak")
          {
            ui_labelf("Hex");
            ui_labelf("R");
            ui_labelf("G");
            ui_labelf("B");
            ui_labelf("H");
            ui_labelf("S");
            ui_labelf("V");
            ui_labelf("A");
          }
          UI_PrefWidth(ui_children_sum(1)) UI_Column UI_PrefWidth(ui_text_dim(10, 1)) UI_PrefHeight(ui_em(2.f, 0.f)) RD_Font(RD_FontSlot_Code)
          {
            String8 hex_string = hex_string_from_rgba_4f32(scratch.arena, rgba);
            ui_label(hex_string);
            ui_labelf("%.2f", rgba.x);
            ui_labelf("%.2f", rgba.y);
            ui_labelf("%.2f", rgba.z);
            ui_labelf("%.2f", hsva.x);
            ui_labelf("%.2f", hsva.y);
            ui_labelf("%.2f", hsva.z);
            ui_labelf("%.2f", rgba.w);
          }
        }
      }
      if(ui_dragging(h_sig) || ui_dragging(sv_sig) || ui_dragging(a_sig))
      {
        E_Type *type = e_type_from_key(e_type_key_unwrap(eval.irtree.type_key, E_TypeUnwrapFlag_AllDecorative));
        if(type->kind == E_TypeKind_U32 ||
           type->kind == E_TypeKind_S32 ||
           type->kind == E_TypeKind_U64 ||
           type->kind == E_TypeKind_S64)
        {
          Vec4F32 new_rgba = rgba_from_hsva(hsva);
          U32 u32 = u32_from_rgba(new_rgba);
          String8 string = push_str8f(scratch.arena, "0x%x", u32);
          if(rd_commit_eval_value_string(eval, string))
          {
            state->start_rgba_u32 = u32;
            state->hsva = hsva;
          }
        }
      }
    }
  }
  scratch_end(scratch);
}

////////////////////////////////
//~ rjf: Geo3D View

typedef struct UIShell_Geo3DViewState UIShell_Geo3DViewState;
struct UIShell_Geo3DViewState
{
  F32 yaw;
  F32 pitch;
  F32 zoom;
};

typedef struct UIShell_Geo3DBoxDrawData UIShell_Geo3DBoxDrawData;
struct UIShell_Geo3DBoxDrawData
{
  F32 yaw;
  F32 pitch;
  F32 zoom;
  R_Handle vertex_buffer;
  R_Handle index_buffer;
};

internal AC_Artifact
uishell_geo3d_artifact_create(String8 key, B32 *cancel_signal, B32 *retry_out, U64 *gen_out)
{
  Access *access = access_open();
  U128 hash = {0};
  str8_deserial_read_struct(key, 0, &hash);
  String8 data = c_data_from_hash(access, hash);
  R_Handle buffer = {0};
  if(data.size != 0)
  {
    buffer = r_buffer_alloc(R_ResourceKind_Static, data.size, data.str);
  }
  AC_Artifact artifact = {0};
  MemoryCopy(&artifact, &buffer, Min(sizeof(artifact), sizeof(buffer)));
  access_close(access);
  return artifact;
}

internal void
uishell_geo3d_artifact_destroy(AC_Artifact artifact)
{
  R_Handle buffer = {0};
  MemoryCopy(&buffer, &artifact, Min(sizeof(buffer), sizeof(artifact)));
  r_buffer_release(buffer);
}

internal R_Handle
uishell_geo3d_buffer_from_key(Access *access, C_Key key)
{
  R_Handle result = {0};
  for EachIndex(rewind_idx, C_KEY_HASH_HISTORY_COUNT)
  {
    U128 hash = c_hash_from_key(key, rewind_idx);
    AC_Artifact artifact = ac_artifact_from_key(access, str8_struct(&hash), uishell_geo3d_artifact_create, uishell_geo3d_artifact_destroy, 0);
    R_Handle buffer = {0};
    MemoryCopy(&buffer, &artifact, Min(sizeof(buffer), sizeof(artifact)));
    if(!r_handle_match(buffer, r_handle_zero()))
    {
      result = buffer;
      break;
    }
  }
  return result;
}

internal UI_BOX_CUSTOM_DRAW(uishell_geo3d_box_draw)
{
  UIShell_Geo3DBoxDrawData *draw_data = (UIShell_Geo3DBoxDrawData *)user_data;
  
  Rng2F32 clip = box->rect;
  for(UI_Box *b = box->parent; !ui_box_is_nil(b); b = b->parent)
  {
    if(b->flags & UI_BoxFlag_Clip)
    {
      clip = intersect_2f32(b->rect, clip);
    }
  }
  
  Vec3F32 target = {0};
  Vec3F32 eye = v3f32(draw_data->zoom*cos_f32(draw_data->yaw)*sin_f32(draw_data->pitch),
                      draw_data->zoom*sin_f32(draw_data->yaw)*sin_f32(draw_data->pitch),
                      draw_data->zoom*cos_f32(draw_data->pitch));
  
  Vec2F32 box_dim = dim_2f32(box->rect);
  R_PassParams_Geo3D *pass = dr_geo3d_begin(box->rect,
                                            make_look_at_4x4f32(eye, target, v3f32(0, 0, 1)),
                                            make_perspective_4x4f32(0.25f, box_dim.x/box_dim.y, 0.1f, 500.f));
  pass->clip = clip;
  dr_mesh(draw_data->vertex_buffer, draw_data->index_buffer, R_GeoTopologyKind_Triangles, R_GeoVertexFlag_TexCoord|R_GeoVertexFlag_Normals|R_GeoVertexFlag_RGB, r_handle_zero(), 0, mat_4x4f32(1.f));
}

// A waiting terminal Slot's words (shell_core.c, "Slot Host"): what it will
// attach to, when its provider has named it.
WH_SLOT_PLACEHOLDER_FUNCTION_DEF(terminal)
{
  String8 target = ctx->resolution.managed_target;
  switch(ctx->wait)
  {
    default:
    case WH_SlotWait_Unavailable:
    {
      // The core names why (untrusted, unreachable, gone, ...) and the host.
      String8 why = wh_view_setting(ctx, str8_lit("wait_title"));
      if(why.size)
      {
        out->title = why;
        out->detail = wh_view_setting(ctx, str8_lit("wait_detail"));
        break;
      }
      out->title = str8_lit("This terminal can't attach yet");
      out->detail = target.size ? push_str8f(arena, "%S isn't ready to attach. It connects on its own once it is.", target) :
                                  str8_lit("Its provider hasn't said how to attach yet. It connects on its own once it does.");
    } break;
    case WH_SlotWait_Held:
    {
      out->title = str8_lit("This terminal is held");
      out->detail = target.size ? push_str8f(arena, "Its provider is holding %S. It connects once it is released.", target) :
                                  str8_lit("Its provider is holding it. It connects once it is released.");
    } break;
    case WH_SlotWait_Failed:
    {
      out->title = str8_lit("This terminal couldn't start");
      out->detail = target.size ? push_str8f(arena, "Starting %S failed. Retry to start it again.", target) :
                                  str8_lit("Starting it failed. Retry to start it again.");
    } break;
  }
}

// A Slot whose content this Wheelhouse can't show (uishell_workspace_store.c):
// what it is, and a way to open it when it is a web page. The slot keeps its
// View Spec; closing the tab is what removes it.
WH_VIEW_UI_FUNCTION_DEF(placeholder)
{
  Rng2F32 rect = ctx->rect;
  String8 content = wh_view_setting(ctx, str8_lit("content"));
  String8 url = wh_view_setting(ctx, str8_lit("url"));
  ui_set_next_pref_width(ui_px(dim_2f32(rect).x, 1));
  ui_set_next_pref_height(ui_px(dim_2f32(rect).y, 1));
  UI_Column UI_PrefWidth(ui_pct(1, 0)) UI_PrefHeight(ui_em(1.8f, 1))
  {
    ui_labelf("Wheelhouse can't show %S here.", content.size ? content : str8_lit("this view"));
    if(url.size && ui_clicked(ui_buttonf("Open in browser###placeholder_open"))) { wm_open_in_browser(url); }
  }
}

EV_EXPAND_RULE_INFO_FUNCTION_DEF(geo3d)
{
  EV_ExpandInfo info = {0};
  info.row_count = 16;
  info.single_item = 1;
  return info;
}

WH_VIEW_UI_FUNCTION_DEF(geo3d)
{
  Rng2F32 rect = ctx->rect;
  E_Eval eval = ctx->legacy_eval;
  Temp scratch = scratch_begin(0, 0);
  Access *access = access_open();
  UIShell_Geo3DViewState *state = wh_view_state(ctx, UIShell_Geo3DViewState);
  
  U64 count         = wh_view_setting_u64(ctx, str8_lit("count"));
  U64 vtx_base_off  = rd_view_setting_addr_from_name(str8_lit("vtx"));
  U64 vtx_size      = wh_view_setting_u64(ctx, str8_lit("vtx_size"));
  F32 yaw_target    = wh_view_setting_f32(ctx, str8_lit("yaw"));
  F32 pitch_target  = wh_view_setting_f32(ctx, str8_lit("pitch"));
  F32 zoom_target   = wh_view_setting_f32(ctx, str8_lit("zoom"));
  
  Rng1U64 eval_range = e_range_from_eval(eval);
  U64 base_offset = eval_range.min;
  Rng1U64 idxs_range = r1u64(base_offset, base_offset+count*sizeof(U32));
  Rng1U64 vtxs_range = r1u64(vtx_base_off, vtx_base_off+vtx_size);
  C_Key idxs_key = rd_key_from_eval_space_range(eval.space, idxs_range, 0);
  C_Key vtxs_key = rd_key_from_eval_space_range(eval.space, vtxs_range, 0);
  R_Handle idxs_buffer = uishell_geo3d_buffer_from_key(access, idxs_key);
  R_Handle vtxs_buffer = uishell_geo3d_buffer_from_key(access, vtxs_key);
  
  if(eval.string.size != 0 &&
     eval.msgs.max_kind == E_MsgKind_Null &&
     (r_handle_match(idxs_buffer, r_handle_zero()) ||
      r_handle_match(vtxs_buffer, r_handle_zero())))
  {
    rd_store_view_loading_info(1, 0, 0);
  }
  
  if(zoom_target == 0)
  {
    yaw_target   = -0.125f;
    pitch_target = -0.125f;
    zoom_target  = 3.5f;
  }
  
  {
    F32 fast_rate = 1 - pow_f32(2, (-60.f * rd_state->frame_dt));
    F32 slow_rate = 1 - pow_f32(2, (-30.f * rd_state->frame_dt));
    state->zoom  += (zoom_target - state->zoom) * slow_rate;
    state->yaw   += (yaw_target - state->yaw) * fast_rate;
    state->pitch += (pitch_target - state->pitch) * fast_rate;
    if(abs_f32(state->zoom  - zoom_target)  > 0.001f ||
       abs_f32(state->yaw   - yaw_target)   > 0.001f ||
       abs_f32(state->pitch - pitch_target) > 0.001f)
    {
      rd_request_frame();
    }
  }
  
  if(count != 0 && !r_handle_match(idxs_buffer, r_handle_zero()) && !r_handle_match(vtxs_buffer, r_handle_zero()))
  {
    Vec2F32 dim = dim_2f32(rect);
    UI_Box *box = &ui_nil_box;
    UI_FixedSize(dim)
    {
      box = ui_build_box_from_stringf(UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawBackground|UI_BoxFlag_Clickable|UI_BoxFlag_Scroll, "geo_box");
    }
    UI_Signal sig = ui_signal_from_box(box);
    if(ui_dragging(sig))
    {
      if(ui_pressed(sig))
      {
        uishell_cmd("focus_panel");
        Vec2F32 data = v2f32(yaw_target, pitch_target);
        ui_store_drag_struct(&data);
      }
      Vec2F32 drag_delta      = ui_drag_delta();
      Vec2F32 drag_start_data = *ui_get_drag_struct(Vec2F32);
      yaw_target   = drag_start_data.x + drag_delta.x/dim.x;
      pitch_target = drag_start_data.y + drag_delta.y/dim.y;
    }
    zoom_target += sig.scroll.y;
    zoom_target = Clamp(0.1f, zoom_target, 100.f);
    pitch_target = Clamp(-0.49f, pitch_target, -0.01f);
    UIShell_Geo3DBoxDrawData *draw_data = push_array(ui_build_arena(), UIShell_Geo3DBoxDrawData, 1);
    draw_data->yaw   = state->yaw;
    draw_data->pitch = state->pitch;
    draw_data->zoom  = state->zoom;
    draw_data->vertex_buffer  = vtxs_buffer;
    draw_data->index_buffer   = idxs_buffer;
    ui_box_equip_custom_draw(box, uishell_geo3d_box_draw, draw_data);
  }
  
  rd_store_view_param_f32(str8_lit("yaw"),   yaw_target);
  rd_store_view_param_f32(str8_lit("pitch"), pitch_target);
  rd_store_view_param_f32(str8_lit("zoom"),  zoom_target);

  access_close(access);
  scratch_end(scratch);
}

// A real two-axis consumer: fixed-size cells, pixel positions, normal wheel
// routing. Resize the view or switch styles to exercise gutter interactions.
typedef struct UIShell_ScrollRegionFixtureState UIShell_ScrollRegionFixtureState;
struct UIShell_ScrollRegionFixtureState
{
  B32 classic;
  B32 small_content;
  UI_ScrollPt2 position;
};

WH_VIEW_UI_FUNCTION_DEF(scroll_region_fixture)
{
  Rng2F32 rect = ctx->rect;
  UIShell_ScrollRegionFixtureState *state = wh_view_state(ctx, UIShell_ScrollRegionFixtureState);
  Vec2F32 dim = dim_2f32(rect);
  F32 toolbar_height = ui_top_font_size()*2.f;
  UI_Box *root;
  UI_FixedWidth(dim.x) UI_FixedHeight(dim.y) UI_ChildLayoutAxis(Axis2_Y)
  {
    root = ui_build_box_from_string(0, str8_lit("scroll_fixture"));
  }
  UI_Parent(root) UI_PrefWidth(ui_px(dim.x, 1.f)) UI_PrefHeight(ui_px(toolbar_height, 1.f)) UI_Row
  {
    UI_PrefWidth(ui_em(10, 1))
    {
      if(ui_clicked(ui_buttonf("%s###style", state->classic ? "Classic" : "Overlay"))) { state->classic = !state->classic; }
      if(ui_clicked(ui_buttonf("%s###extent", state->small_content ? "Small content" : "Large content"))) { state->small_content = !state->small_content; }
    }
    ui_labelf("Drag either thumb; Shift-wheel scrolls horizontally.");
  }
  Vec2F32 content_dim = state->small_content ? v2f32(160, 120) : v2f32(1600, 1200);
  UI_ScrollRegionParams params = ui_scroll_region_params(r2f32p(0, toolbar_height, dim.x, dim.y),
                                                        UI_ScrollAxisPolicy_Auto, UI_ScrollAxisPolicy_Auto);
  params.style = state->classic ? UI_ScrollBarStyle_Classic : UI_ScrollBarStyle_Overlay;
  params.content_dim_px = content_dim;
  UI_ScrollRegion region = ui_scroll_region_layout(params);
  UI_ScrollRegionAxis axes[Axis2_COUNT] = {0};
  for EachEnumVal(Axis2, axis)
  {
    S64 visible = (S64)dim_2f32(region.viewport).v[axis];
    Rng1S64 range = r1s64(0, Max(0, (S64)content_dim.v[axis]-visible));
    ui_scroll_pt_clamp_idx(&state->position.v[axis], range);
    axes[axis] = (UI_ScrollRegionAxis){state->position.v[axis], range, visible};
  }
  UI_Key key = ui_key_from_string(root->key, str8_lit("grid"));
  UI_ScrollRegionSignal region_sig = ui_scroll_region_build(root, key, &region, axes,
    UI_BoxFlag_DrawBackground|UI_BoxFlag_Scroll|UI_BoxFlag_ScrollPrecise|UI_BoxFlag_AllowOverflow);
  state->position = region_sig.position;
  UI_Signal sig = ui_signal_from_box(region_sig.content_box);
  for EachEnumVal(Axis2, axis)
  {
    ui_scroll_pt_scroll(&state->position.v[axis], sig.scroll_px.v[axis], axes[axis].range, 0);
    if(sig.scroll.v[axis] != 0)
    {
      ui_scroll_pt_target_idx(&state->position.v[axis], clamp_1s64(axes[axis].range, state->position.v[axis].idx + sig.scroll.v[axis]*30));
    }
    region_sig.content_box->view_off.v[axis] = region_sig.content_box->view_off_target.v[axis] = (F32)state->position.v[axis].idx + state->position.v[axis].target_off;
  }
  UI_Parent(region_sig.content_box)
  {
    for(U32 y = 0; y < (U32)content_dim.y/60; y += 1)
    {
      for(U32 x = 0; x < (U32)content_dim.x/160; x += 1)
      {
        UI_Rect(r2f32p(x*160.f, y*60.f, (x+1)*160.f, (y+1)*60.f)) UI_Flags(UI_BoxFlag_DrawBorder)
        {
          ui_labelf("Column %u / Row %u", x+1, y+1);
        }
      }
    }
  }
}
