// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// An agent thread's state documents (#700): the Checklist and Agent Tasks
// Renderers, and a task's output. Each View follows its thread on a watch of
// its own, as a conversation View does, so it keeps showing once it is
// pinned or its host closes. A View can instead follow a conversation file
// (its expression), as diagnostics and replays do.

typedef struct UIShell_AgentDocumentState UIShell_AgentDocumentState;
struct UIShell_AgentDocumentState
{
  B32 initialized;
  Arena *arena;
  // What it follows: an agent route ("endpoint thread transport host"), or a
  // file's path.
  String8 source;
  WheelhouseAgentWatch *watch;
  WheelhouseRichText *doc;
  // `doc` once its watch has been open.
  WheelhouseRichText *heard;
  U64 sub;
  // The file's size and modified time when last read.
  U64 fed;
  DenseTime fed_modified;
  String8 error;
  B32 finished_open;
  // A stop on its way, by task id, so its row says so until the producer's
  // tasks document does; if the producer refuses it, the row says why.
  U64 stop_ticket;
  String8 stopping;
  String8 stop_refused;
  // The task whose row the menu was opened from, by index.
  U64 menu_task;
  // An output View's: the task's output as read so far, escape sequences
  // dropped, shown through the text view under its value root.
  WheelhouseAgentOutput *output;
  B32 output_running;
  B32 output_ended;
  Arena *out_arena;
  U8 *out;
  U64 out_size;
  U64 out_cap;
  U64 out_lines;
  // Whether the reader follows the tail, and the line the cursor was put
  // on to follow it: moving off it stops following, coming back to the
  // last line starts again.
  B32 out_unfollowed;
  S64 out_placed_line;
  B32 out_grew;
  U8 out_escape;
  B32 out_dirty;
  UIShell_TextViewState tv;
};

internal void
uishell_agent_document_close(UIShell_AgentDocumentState *s)
{
  if(s->doc) { wheelhouse_rich_text_free(s->doc); s->doc = 0; }
  if(s->watch) { wheelhouse_agent_watch_free(s->watch); s->watch = 0; }
  wheelhouse_agent_input_forget(s->stop_ticket);
  s->stop_ticket = 0;
  s->fed = 0;
  s->fed_modified = 0;
  if(s->output) { wheelhouse_agent_output_free(s->output); s->output = 0; }
  s->output_running = s->output_ended = 0;
  s->out_size = s->out_lines = 0;
  s->out_escape = 0;
  s->out_dirty = 1;
  s->out_unfollowed = 0;
  s->out_placed_line = 0;
}

internal void
uishell_agent_document_release(void *user_data)
{
  UIShell_AgentDocumentState *s = (UIShell_AgentDocumentState *)user_data;
  uishell_agent_document_close(s);
  if(s->arena) { arena_release(s->arena); s->arena = 0; }
  if(s->out_arena) { arena_release(s->out_arena); s->out_arena = 0; s->out = 0; s->out_cap = 0; }
  uishell_text_view_release(&s->tv);
  s->initialized = 0;
}

internal void
uishell_agent_document_fail(UIShell_AgentDocumentState *s, char **error)
{
  String8 failure = uishell_rt_error(error);
  if(failure.size) { s->error = push_str8_copy(s->arena, failure); }
}

// Keeps `s` following `view`'s thread, starting over when it names another.
internal void
uishell_agent_document_follow(RD_ViewAddress view, UIShell_AgentDocumentState *s)
{
  Temp scratch = scratch_begin(0, 0);
  String8 endpoint = rd_view_setting_from_view(view, str8_lit("agent_endpoint"));
  String8 thread = rd_view_setting_from_view(view, str8_lit("agent_thread"));
  String8 transport = rd_view_setting_from_view(view, str8_lit("agent_transport"));
  String8 host = rd_view_setting_from_view(view, str8_lit("agent_host"));
  B32 agent = endpoint.size != 0 && thread.size != 0;
  String8 path = agent ? str8_zero() : rd_file_path_from_expr(scratch.arena, rd_expr_from_cfg(rd_cfg_from_view(view)));
  String8 source = agent ? push_str8f(scratch.arena, "%S %S %S %S", endpoint, thread, transport, host) : path;
  if(!str8_match(source, s->source, 0))
  {
    uishell_agent_document_close(s);
    arena_clear(s->arena);
    s->source = push_str8_copy(s->arena, source);
    s->error = str8_zero();
    s->stopping = str8_zero();
    s->stop_refused = str8_zero();
  }
  char *error = 0;
  if(agent)
  {
    if(s->watch == 0)
    {
      s->watch = wheelhouse_agent_watch_open(uishell_rt_wt(transport), uishell_rt_wt(host), uishell_rt_wt(endpoint), uishell_rt_wt(thread),
                                             uishell_rt_agent_wake, &error);
      uishell_agent_document_fail(s, &error);
    }
    // A producer that starts over sends a fresh snapshot: a fresh document.
    for(U32 pass = 0; s->watch && pass < 2; pass += 1)
    {
      if(s->doc == 0)
      {
        s->doc = wheelhouse_rich_text_watch_conversation(&error);
        if(s->doc && !wheelhouse_rich_text_subscribe(s->doc, &s->sub, &error)) { wheelhouse_rich_text_free(s->doc); s->doc = 0; }
        uishell_agent_document_fail(s, &error);
        if(s->doc == 0) { break; }
      }
      U32 flags = wheelhouse_agent_watch_pump(s->watch, s->doc, s->sub, &error);
      uishell_agent_document_fail(s, &error);
      if(!(flags & WHEELHOUSE_AGENT_RESTART)) { break; }
      wheelhouse_rich_text_free(s->doc);
      s->doc = 0;
    }
    if(s->watch)
    {
      WheelhouseBytes why = {0};
      U32 connection = wheelhouse_agent_watch_connection(s->watch, &why, &error);
      if(connection == WHEELHOUSE_AGENT_OPEN) { s->heard = s->doc; }
      uishell_agent_document_fail(s, &error);
      String8 reason = why.data ? push_str8_copy(scratch.arena, str8(why.data, why.len)) : str8_zero();
      if(why.data) { wheelhouse_bytes_free(why); }
      if(connection == WHEELHOUSE_AGENT_RETRYING) { s->error = push_str8f(s->arena, "Reconnecting to the agent: %S", reason); }
      else if(connection == WHEELHOUSE_AGENT_FAILED) { s->error = push_str8f(s->arena, "Can't watch this thread: %S", reason); }
      else if(s->doc) { s->error = str8_zero(); }
    }
  }
  else if(path.size)
  {
    // A conversation file is read whole when it changes; these are small.
    rd_request_frame_at(now_time_us() + UISHELL_RT_FOLLOW_POLL_US);
    FileProperties props = properties_from_file_path(path);
    String8 data = {0};
    if(props.modified != 0 && (props.size != s->fed || props.modified != s->fed_modified))
    {
      data = data_from_file_path(scratch.arena, path);
    }
    // A short read is retried on the next poll.
    if(data.size != 0 && data.size == props.size)
    {
      if(s->doc) { wheelhouse_rich_text_free(s->doc); s->doc = 0; }
      s->doc = wheelhouse_rich_text_open_conversation(uishell_rt_wt(data), &error);
      uishell_agent_document_fail(s, &error);
      s->fed = props.size;
      s->fed_modified = props.modified;
    }
  }
  scratch_end(scratch);
}

// As uishell_rt_thread_read, for a document's own View.
internal WheelhouseRichText *
uishell_agent_document_thread_read(RD_ViewAddress view)
{
  UIShell_AgentDocumentState *s = (UIShell_AgentDocumentState *)rd_view_state_from_view(view)->user_data;
  return s && s->doc && (s->fed || s->heard == s->doc) ? s->doc : 0;
}

// `view`'s state, following its thread: from its Renderer, or for its tab
// while it is hidden.
internal UIShell_AgentDocumentState *
uishell_agent_document_state_from_view(RD_ViewAddress view)
{
  RD_ViewState *vs = rd_view_state_from_view(view);
  UIShell_AgentDocumentState *s = (UIShell_AgentDocumentState *)rd_view_user_data(vs, sizeof(UIShell_AgentDocumentState));
  vs->release_user_data = uishell_agent_document_release;
  if(!s->initialized)
  {
    s->initialized = 1;
    s->arena = arena_alloc();
  }
  uishell_agent_document_follow(view, s);
  return s;
}

internal UIShell_AgentDocumentState *
uishell_agent_document_state(WH_ViewContext *ctx)
{
  // The registry's state is the one the tab reads.
  Assert(wh_view_state(ctx, UIShell_AgentDocumentState) == rd_view_state_from_view(ctx->settings.view)->user_data);
  return uishell_agent_document_state_from_view(ctx->settings.view);
}

// What a View with no rows says: why it can't show its document, or that
// the thread has none yet.
internal void
uishell_agent_document_empty(Rng2F32 rect, UIShell_AgentDocumentState *s, String8 none)
{
  ui_set_next_pref_width(ui_px(dim_2f32(rect).x, 1));
  ui_set_next_pref_height(ui_px(dim_2f32(rect).y, 1));
  UI_Column UI_PrefWidth(ui_pct(1, 0)) UI_PrefHeight(ui_em(1.8f, 1)) UI_TagF("weak")
  {
    ui_spacer(ui_em(0.5f, 1));
    UI_Row { ui_spacer(ui_em(0.75f, 1)); ui_label(s->error.size ? s->error : s->doc ? none : str8_lit("Waiting for the agent thread.")); }
  }
}

// One row: an icon, its text, and quieter detail after it.
internal UI_Signal
uishell_agent_document_row(F32 row_height, String8 id, RD_IconKind icon, String8 text, String8 detail, B32 weak, B32 clickable)
{
  ui_set_next_pref_width(ui_pct(1, 0));
  ui_set_next_pref_height(ui_px(row_height, 1));
  UI_BoxFlags flags = clickable ? UI_BoxFlag_Clickable|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects : 0;
  UI_Box *box = ui_build_box_from_stringf(flags, "agent_document_row_%S", id);
  UI_Parent(box) UI_Row UI_TagF(weak ? "weak" : "")
  {
    ui_spacer(ui_em(0.75f, 1));
    UI_PrefWidth(ui_em(1.5f, 1)) RD_Font(RD_FontSlot_Icons) UI_FontSize(ui_top_font_size()*0.9f)
    { ui_label(rd_icon_kind_text_table[icon]); }
    UI_PrefWidth(ui_text_dim(1, 1)) ui_label(text);
    if(detail.size)
    {
      ui_spacer(ui_em(0.75f, 1));
      UI_TagF("weak") UI_PrefWidth(ui_text_dim(1, 1)) ui_label(detail);
    }
  }
  return ui_signal_from_box(box);
}

//- Checklist (D3): a mark per step, its activeForm while in progress,
// completed steps dimmed, in the agent's order, with no actions.

WH_VIEW_UI_FUNCTION_DEF(checklist)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_AgentDocumentState *s = uishell_agent_document_state(ctx);
  char *error = 0;
  WheelhouseChecklist *list = s->doc ? wheelhouse_rich_text_conversation_checklist(s->doc, &error) : 0;
  uishell_agent_document_fail(s, &error);
  if(list == 0 || list->item_count == 0)
  { uishell_agent_document_empty(ctx->rect, s, str8_lit("This thread has no checklist yet.")); }
  else
  {
    F32 row_height = floor_f32(ui_top_font_size()*2.2f);
    UI_ScrollPt2 scroll = rd_view_scroll_pos();
    Rng1S64 visible = {0};
    UI_ScrollListParams params = {0};
    params.flags = UI_ScrollListFlag_All;
    params.row_height_px = row_height;
    params.dim_px = dim_2f32(ctx->rect);
    params.item_range = r1s64(0, (S64)list->item_count);
    UI_ScrollListSignal signal = {0};
    UI_ScrollList(&params, &scroll.y, 0, 0, &visible, &signal)
    {
      for(S64 i = visible.min; i <= visible.max && i < (S64)list->item_count; i += 1)
      {
        WheelhouseChecklistItem *item = &list->items[i];
        String8 content = str8(item->content.data, item->content.len);
        String8 active = str8(item->active_form.data, item->active_form.len);
        RD_IconKind icon = RD_IconKind_RadioHollow;
        if(item->status == WHEELHOUSE_CHECKLIST_IN_PROGRESS) { icon = RD_IconKind_RadioFilled; if(active.size) { content = active; } }
        if(item->status == WHEELHOUSE_CHECKLIST_COMPLETED) { icon = RD_IconKind_CheckFilled; }
        if(item->status == WHEELHOUSE_CHECKLIST_UNKNOWN) { icon = RD_IconKind_QuestionMark; }
        String8 id = push_str8f(scratch.arena, "%I64d", i);
        uishell_agent_document_row(row_height, id, icon, content, str8_zero(), item->status == WHEELHOUSE_CHECKLIST_COMPLETED, 0);
      }
    }
    rd_store_view_scroll_pos(scroll);
  }
  if(list) { wheelhouse_checklist_free(list); }
  scratch_end(scratch);
}

//- Agent Tasks (D3, D4): running tasks first, finished ones folded under
// "N finished". A row opens its subagent's thread; its menu stops a running
// task.

internal String8
uishell_agent_task_elapsed(Arena *arena, WheelhouseAgentTask *task)
{
  // The contract's task times are milliseconds since the Unix epoch.
  U64 now_ms = (U64)now_time_unix()*1000;
  U64 end = task->has_ended_at ? task->ended_at : Max(now_ms, task->started_at);
  U64 seconds = (end - Min(end, task->started_at))/1000;
  if(seconds < 60) { return push_str8f(arena, "%I64us", seconds); }
  if(seconds < 3600) { return push_str8f(arena, "%I64um %I64us", seconds/60, seconds%60); }
  return push_str8f(arena, "%I64uh %I64um", seconds/3600, (seconds/60)%60);
}

internal String8
uishell_agent_task_status(WheelhouseAgentTask *task)
{
  switch(task->status)
  {
    case WHEELHOUSE_TASK_RUNNING: return str8_lit("running");
    case WHEELHOUSE_TASK_COMPLETED: return str8_lit("completed");
    case WHEELHOUSE_TASK_FAILED: return str8_lit("failed");
    case WHEELHOUSE_TASK_CANCELLED: return str8_lit("cancelled");
  }
  return str8_lit("unknown");
}

internal RD_IconKind
uishell_agent_task_icon(WheelhouseAgentTask *task)
{
  switch(task->kind)
  {
    case WHEELHOUSE_TASK_KIND_SUBAGENT: return RD_IconKind_Person;
    case WHEELHOUSE_TASK_KIND_SHELL: return RD_IconKind_Machine;
    case WHEELHOUSE_TASK_KIND_MONITOR: return RD_IconKind_Glasses;
  }
  return RD_IconKind_Threads;
}

// The conversation View a docked document belongs to; none outside a dock.
internal RD_ViewAddress
uishell_agent_document_host(WH_ViewContext *ctx)
{
  RD_PanelAddress panel = rd_panel_from_cfg(rd_cfg_from_view(ctx->settings.view));
  if(panel.owner.kind != RD_PanelOwnerKind_Dock) { return (RD_ViewAddress){0}; }
  return rd_dock_host_from_owner_id(panel.owner);
}

internal void
uishell_agent_task_stop(WH_ViewContext *ctx, UIShell_AgentDocumentState *s, WheelhouseAgentTask *task)
{
  char *error = 0;
  s->stop_ticket = wheelhouse_agent_task_stop(uishell_rt_wt(wh_view_setting(ctx, str8_lit("agent_transport"))),
                                              uishell_rt_wt(wh_view_setting(ctx, str8_lit("agent_host"))),
                                              uishell_rt_wt(wh_view_setting(ctx, str8_lit("agent_endpoint"))),
                                              uishell_rt_wt(wh_view_setting(ctx, str8_lit("agent_thread"))), task->id, &error);
  uishell_agent_document_fail(s, &error);
  s->stopping = s->stop_ticket ? push_str8_copy(s->arena, str8(task->id.data, task->id.len)) : str8_zero();
  s->stop_refused = str8_zero();
}

WH_VIEW_UI_FUNCTION_DEF(agent_tasks)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_AgentDocumentState *s = uishell_agent_document_state(ctx);
  char *error = 0;
  WheelhouseAgentTasks *tasks = s->doc ? wheelhouse_rich_text_conversation_tasks(s->doc, &error) : 0;
  uishell_agent_document_fail(s, &error);
  // A stop the producer refused says why.
  if(s->stop_ticket)
  {
    WheelhouseBytes why = {0};
    U32 status = wheelhouse_agent_input_status(s->stop_ticket, &why, &error);
    uishell_agent_document_fail(s, &error);
    if(status == WHEELHOUSE_AGENT_INPUT_FAILED)
    {
      s->stop_refused = push_str8f(s->arena, "couldn't stop: %S", str8(why.data, why.len));
    }
    if(why.data) { wheelhouse_bytes_free(why); }
    if(status != WHEELHOUSE_AGENT_INPUT_SENDING) { wheelhouse_agent_input_forget(s->stop_ticket); s->stop_ticket = 0; }
  }
  U64 count = tasks ? tasks->task_count : 0;
  if(count == 0) { uishell_agent_document_empty(ctx->rect, s, str8_lit("This thread has no tasks yet.")); }
  else
  {
    // The rows: running tasks, then the fold, then finished tasks when open.
    U64 *order = push_array(scratch.arena, U64, count);
    U64 running = 0, finished = 0;
    for(U64 i = 0; i < count; i += 1) { if(tasks->tasks[i].status == WHEELHOUSE_TASK_RUNNING) { order[running++] = i; } }
    for(U64 i = 0; i < count; i += 1) { if(tasks->tasks[i].status != WHEELHOUSE_TASK_RUNNING) { order[running + finished++] = i; } }
    U64 row_count = running + (finished ? 1 : 0) + (s->finished_open ? finished : 0);
    B32 live = 0;
    F32 row_height = floor_f32(ui_top_font_size()*2.2f);
    UI_ScrollPt2 scroll = rd_view_scroll_pos();
    Rng1S64 visible = {0};
    UI_ScrollListParams params = {0};
    params.flags = UI_ScrollListFlag_All;
    params.row_height_px = row_height;
    params.dim_px = dim_2f32(ctx->rect);
    params.item_range = r1s64(0, (S64)row_count);
    UI_ScrollListSignal signal = {0};
    UI_Key menu = ui_key_from_stringf(ui_key_zero(), "agent_task_menu_%p", s);
    UI_ScrollList(&params, &scroll.y, 0, 0, &visible, &signal)
    {
      for(S64 r = visible.min; r <= visible.max && r < (S64)row_count; r += 1)
      {
        if(finished && r == (S64)running)
        {
          String8 fold = push_str8f(scratch.arena, "%I64u finished", finished);
          UI_Signal sig = uishell_agent_document_row(row_height, str8_lit("fold"), s->finished_open ? RD_IconKind_DownCaret : RD_IconKind_RightCaret,
                                                     fold, str8_zero(), 1, 1);
          if(ui_clicked(sig)) { s->finished_open = !s->finished_open; }
          continue;
        }
        U64 index = order[r <= (S64)running ? r : r - 1];
        WheelhouseAgentTask *task = &tasks->tasks[index];
        String8 id = str8(task->id.data, task->id.len);
        String8 title = str8(task->title.data, task->title.len);
        String8 child = str8(task->child_thread_id.data, task->child_thread_id.len);
        B32 stopping = task->status == WHEELHOUSE_TASK_RUNNING && str8_match(id, s->stopping, 0);
        String8 status = !stopping ? uishell_agent_task_status(task) : s->stop_refused.size ? s->stop_refused : str8_lit("stopping");
        String8 detail = push_str8f(scratch.arena, "%S%S  %S", task->awaited ? str8_lit("awaited  ") : str8_zero(),
                                    status, uishell_agent_task_elapsed(scratch.arena, task));
        live |= task->status == WHEELHOUSE_TASK_RUNNING;
        UI_Signal sig = uishell_agent_document_row(row_height, id, uishell_agent_task_icon(task), title.size ? title : id, detail,
                                                   task->status != WHEELHOUSE_TASK_RUNNING, 1);
        // A click opens what the row has to show: its thread, or its output.
        if(ui_clicked(sig) && child.size) { uishell_store_open_thread(rd_cfg_from_view(ctx->settings.view), child); }
        else if(ui_clicked(sig) && task->has_output) { uishell_store_open_output(rd_cfg_from_view(ctx->settings.view), id); }
        if(ui_right_clicked(sig))
        {
          s->menu_task = index;
          ui_ctx_menu_open(menu, sig.box->key, sub_2f32(ui_mouse(), sig.box->rect.p0));
        }
      }
    }
    rd_store_view_scroll_pos(scroll);
    U64 picked = s->menu_task;
    UI_CtxMenu(menu) UI_PrefWidth(ui_em(14.f, 1)) UI_PrefHeight(ui_em(2.25f, 1))
    {
      WheelhouseAgentTask *task = picked < count ? &tasks->tasks[picked] : 0;
      if(task && task->child_thread_id.len && ui_clicked(ui_buttonf("Open thread###agent_task_open")))
      {
        uishell_store_open_thread(rd_cfg_from_view(ctx->settings.view), str8(task->child_thread_id.data, task->child_thread_id.len));
        ui_ctx_menu_close();
      }
      else if(task && !task->child_thread_id.len && task->has_output && ui_clicked(ui_buttonf("Open output###agent_task_output")))
      {
        uishell_store_open_output(rd_cfg_from_view(ctx->settings.view), str8(task->id.data, task->id.len));
        ui_ctx_menu_close();
      }
      // The host chat's card for the call, once the chat has loaded it.
      RD_ViewAddress host = uishell_agent_document_host(ctx);
      String8 call = task ? str8(task->tool_call_id.data, task->tool_call_id.len) : str8_zero();
      if(uishell_rt_tool_call(host, call, 0) && ui_clicked(ui_buttonf("Jump to tool call###agent_task_jump")))
      {
        uishell_rt_tool_call(host, call, 1);
        ui_ctx_menu_close();
      }
      // One stop at a time, so a refusal isn't lost to the next.
      if(task && task->status == WHEELHOUSE_TASK_RUNNING && !s->stop_ticket && ui_clicked(ui_buttonf("Stop###agent_task_stop")))
      {
        uishell_agent_task_stop(ctx, s, task);
        ui_ctx_menu_close();
      }
    }
    // Elapsed times tick while a task runs.
    if(live) { rd_request_frame_at(now_time_us() + 1000000); }
  }
  if(tasks) { wheelhouse_agent_tasks_free(tasks); }
  scratch_end(scratch);
}

//- A task's output (D4): a text view beside the host, following the output
// while the task runs. It reads the file directly when it is local, else
// the producer's url.

// Appends output `text` to `s`, dropping terminal escape sequences and
// carriage returns, which the text view would show as noise.
internal void
uishell_agent_output_append(UIShell_AgentDocumentState *s, String8 text)
{
  if(s->out_size + text.size > s->out_cap)
  {
    U64 cap = Max(KB(64), Max(s->out_cap*2, s->out_size + text.size));
    Arena *arena = arena_alloc();
    U8 *out = push_array_no_zero(arena, U8, cap);
    if(s->out_size) { MemoryCopy(out, s->out, s->out_size); }
    if(s->out_arena) { arena_release(s->out_arena); }
    s->out_arena = arena;
    s->out = out;
    s->out_cap = cap;
  }
  for(U64 i = 0; i < text.size; i += 1)
  {
    U8 c = text.str[i];
    switch(s->out_escape)
    {
      // ESC [ ... final byte (CSI); ESC ] ... BEL or ESC \ (OSC); ESC and one byte.
      case 1: { s->out_escape = c == '[' ? 2 : c == ']' ? 3 : 0; } continue;
      case 2: { if(c >= 0x40 && c <= 0x7e) { s->out_escape = 0; } } continue;
      case 3: { s->out_escape = c == 0x07 ? 0 : c == 0x1b ? 4 : 3; } continue;
      case 4: { s->out_escape = 0; } continue;
    }
    if(c == 0x1b) { s->out_escape = 1; continue; }
    if(c == '\r') { continue; }
    if(c == '\n') { s->out_lines += 1; }
    s->out[s->out_size++] = c;
  }
  s->out_dirty = 1;
}

// Opens, finishes and pumps task `id`'s output as its tasks entry says.
internal void
uishell_agent_output_follow(WH_ViewContext *ctx, UIShell_AgentDocumentState *s, WheelhouseAgentTask *task)
{
  char *error = 0;
  B32 running = task->status == WHEELHOUSE_TASK_RUNNING;
  if(s->output == 0 && !s->output_ended && task->has_output)
  {
    s->output = wheelhouse_agent_output_open(uishell_rt_wt(wh_view_setting(ctx, str8_lit("agent_transport"))),
                                             uishell_rt_wt(wh_view_setting(ctx, str8_lit("agent_host"))),
                                             uishell_rt_wt(wh_view_setting(ctx, str8_lit("agent_endpoint"))),
                                             task->output_path, task->output_local, task->output_url, running, uishell_rt_agent_wake, &error);
    uishell_agent_document_fail(s, &error);
    s->output_running = running;
  }
  if(s->output == 0) { return; }
  // The task has ended since: what is left is read, and then it ends.
  if(s->output_running && !running)
  {
    wheelhouse_agent_output_finish(s->output, &error);
    uishell_agent_document_fail(s, &error);
    s->output_running = 0;
  }
  WheelhouseBytes text = {0}, why = {0};
  U32 reset = 0;
  U32 status = wheelhouse_agent_output_pump(s->output, &text, &reset, &why, &error);
  uishell_agent_document_fail(s, &error);
  if(reset) { s->out_size = s->out_lines = 0; s->out_escape = 0; s->out_dirty = 1; }
  if(text.len) { uishell_agent_output_append(s, str8(text.data, text.len)); }
  if(status == WHEELHOUSE_AGENT_OUTPUT_FAILED) { s->error = push_str8f(s->arena, "Can't read this task's output: %S", str8(why.data, why.len)); }
  if(text.data) { wheelhouse_bytes_free(text); }
  if(why.data) { wheelhouse_bytes_free(why); }
  if(status != WHEELHOUSE_AGENT_OUTPUT_FOLLOWING)
  {
    wheelhouse_agent_output_free(s->output);
    s->output = 0;
    s->output_ended = 1;
  }
}

WH_VIEW_UI_FUNCTION_DEF(agent_output)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_AgentDocumentState *s = uishell_agent_document_state(ctx);
  String8 id = wh_view_setting(ctx, str8_lit("task"));
  char *error = 0;
  WheelhouseAgentTasks *tasks = s->doc ? wheelhouse_rich_text_conversation_tasks(s->doc, &error) : 0;
  uishell_agent_document_fail(s, &error);
  WheelhouseAgentTask *task = 0;
  for(U64 i = 0; tasks && i < tasks->task_count && !task; i += 1)
  {
    if(str8_match(str8(tasks->tasks[i].id.data, tasks->tasks[i].id.len), id, 0)) { task = &tasks->tasks[i]; }
  }
  if(task) { uishell_agent_output_follow(ctx, s, task); }
  if(s->out_dirty)
  {
    if(s->tv.value_root.u64[0] == 0) { s->tv.value_root = c_root_alloc(); }
    Arena *data_arena = arena_alloc();
    s->tv.value_hash = c_submit_data(c_key_make(s->tv.value_root, c_id_make(0, 0)), &data_arena, push_str8_copy(data_arena, str8(s->out, s->out_size)));
    s->out_grew = 1;
    s->out_dirty = 0;
  }
  if(s->out_size == 0)
  {
    String8 none = !task ? push_str8f(scratch.arena, "This thread has no task %S.", id) :
                   !task->has_output ? str8_lit("This task has no output.") : str8_lit("No output yet.");
    uishell_agent_document_empty(ctx->rect, s, none);
  }
  else
  {
    FileProperties props = {0};
    props.size = s->out_size;
    uishell_text_view_body(ctx, &s->tv, c_key_make(s->tv.value_root, c_id_make(0, 0)), TXT_LangKind_Null, str8_zero(), props);
    // The reader follows the tail as it grows until they move the cursor
    // off it, and again once they bring it back to the last line.
    S64 last = (S64)s->out_lines + 1;
    if(s->out_placed_line == 0) { s->out_placed_line = s->tv.cursor.line; }
    if(s->tv.cursor.line != s->out_placed_line)
    {
      s->out_unfollowed = s->tv.cursor.line < last - 1 || s->tv.cursor.line != s->tv.mark.line || s->tv.cursor.column != s->tv.mark.column;
      s->out_placed_line = s->tv.cursor.line;
    }
    if(s->out_grew && !s->out_unfollowed)
    {
      s->tv.cursor = s->tv.mark = txt_pt(last, 1);
      s->tv.preferred_column = 1;
      s->tv.contain_cursor = 1;
      s->out_placed_line = last;
      rd_request_frame();
    }
    s->out_grew = 0;
  }
  if(tasks) { wheelhouse_agent_tasks_free(tasks); }
  scratch_end(scratch);
}

// How many tasks an Agent Tasks View's thread is running, for its tab's live
// signal: kept current while the tab is hidden, when its Renderer doesn't run.
internal U64
uishell_agent_tasks_running(RD_ViewAddress view)
{
  if(!str8_match(rd_cfg_from_view(view)->string, str8_lit("agent_tasks"), 0)) { return 0; }
  UIShell_AgentDocumentState *s = uishell_agent_document_state_from_view(view);
  char *error = 0;
  WheelhouseAgentTasks *tasks = s->doc ? wheelhouse_rich_text_conversation_tasks(s->doc, &error) : 0;
  uishell_agent_document_fail(s, &error);
  U64 running = 0;
  for(U64 i = 0; tasks && i < tasks->task_count; i += 1) { running += tasks->tasks[i].status == WHEELHOUSE_TASK_RUNNING; }
  if(tasks) { wheelhouse_agent_tasks_free(tasks); }
  return running;
}
