// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Only terminal Views on screen size their terminals
// (docs/design/remote-terminals.md, "Size"). Compiled like state_behaviour.c,
// headless; tools/test-terminal-size.py starts the private Cleat daemon it runs
// against and its sessions, each running `cat`. Tabs, workspaces and windows
// change as commands and the window manager change them, on a clock this runs.
// What comes of it is read from the daemon: a session's size, and its recording,
// which has every resize, attach and detach.

global U32 size_failures;
global U64 size_now_us = 1000000;
global String8 size_cleat;
global String8 size_root;
global String8 size_socket; // or empty: of a daemon that speaks only the older protocol
global RD_WindowState *size_ws;
global UI_Theme size_theme;

// How long the daemon has to answer.
#define SIZE_WAIT_US (8*Million(1))

#define SizeCheck(x) do { if(!(x)) { fprintf(stderr, "FAIL terminal size line %d: %s\n", __LINE__, #x); size_failures++; } } while(0)

internal U64
size_clock(void)
{
  return size_now_us;
}

// A frame, as rd_frame_build and uishell_turn build and end it.
internal void
size_frame(void)
{
  UIShell_Cmd *cmd = 0;
  for(;uishell_next_cmd(&cmd);) UIShell_RegsScope()
  {
    MemoryCopyStruct(uishell_regs(), cmd->regs);
    for(UIShell_CmdPack *pack = rd_state->first_cmd_pack; pack != 0; pack = pack->next)
    { if(pack->dispatch != 0 && pack->dispatch(cmd->name)) { break; } }
  }
  arena_clear(rd_state->cmds_arenas[0]);
  MemoryZeroStruct(&rd_state->cmds[0]);
  rd_dock_restore_layouts();
  fnt_frame();
  dr_begin_frame(rd_font_from_slot(RD_FontSlot_Icons));
  size_ws->theme = &size_theme;
  UIShell_RegsScope(.window = size_ws->cfg_id) { rd_window_frame(); }
  MemoryZeroStruct(&size_ws->ui_events);
  rd_state->frame_index += 1;
  rd_view_states_release_unowned();
  rd_view_states_free_released();
  uishell_cleat_attachments_end_frame();
}

// Time passes with nothing else happening: no frame builds, and the idle poll
// runs when it is due.
internal void
size_pass(U64 ms)
{
  U64 until_us = size_now_us + ms*1000;
  while(rd_state->idle_poll_due_us != 0 && rd_state->idle_poll_due_us <= until_us)
  {
    size_now_us = Max(size_now_us, rd_state->idle_poll_due_us);
    rd_state->idle_poll_due_us = 0;
    rd_state->idle_poll();
  }
  size_now_us = until_us;
}

internal String8
size_run(Arena *arena, char *fmt, ...)
{
  va_list args;
  va_start(args, fmt);
  String8 verb = push_str8fv(arena, fmt, args);
  va_end(args);
  String8 command = push_str8f(arena, "'%S' --runtime-root '%S' %S 2>&1", size_cleat, size_root, verb);
  String8List out = {0};
  FILE *pipe = popen((char *)command.str, "r");
  U8 buffer[4096];
  for(size_t n = 0; pipe != 0 && (n = fread(buffer, 1, sizeof(buffer), pipe)) > 0;) { str8_list_push(arena, &out, push_str8_copy(arena, str8(buffer, n))); }
  if(pipe != 0) { pclose(pipe); }
  return str8_list_join(arena, &out, 0);
}

internal void
size_daemon_signal(int signal)
{
  Temp scratch = scratch_begin(0, 0);
  U64 pid = 0;
  String8 text = data_from_file_path(scratch.arena, push_str8f(scratch.arena, "%S/default/daemon.pid", size_root));
  SizeCheck(try_u64_from_str8_c_rules(str8_skip_chop_whitespace(text), &pid) && pid > 1 && kill((pid_t)pid, signal) == 0);
  scratch_end(scratch);
}

internal U64
size_json_number(String8 json, String8 name)
{
  U64 at = str8_find_needle(json, 0, name, 0);
  U64 result = 0;
  for(at += name.size; at < json.size && !char_is_digit(json.str[at], 10); at += 1) {}
  for(; at < json.size && char_is_digit(json.str[at], 10); at += 1) { result = result*10 + (json.str[at]-'0'); }
  return result;
}

internal Vec2S32
size_of(char *session)
{
  Temp scratch = scratch_begin(0, 0);
  String8 json = size_run(scratch.arena, "inspect %s --json", session);
  Vec2S32 result = v2s32((S32)size_json_number(json, str8_lit("\"cols\"")), (S32)size_json_number(json, str8_lit("\"rows\"")));
  scratch_end(scratch);
  return result;
}

internal B32
size_match(Vec2S32 a, Vec2S32 b)
{
  return a.x == b.x && a.y == b.y;
}

internal void
size_check_is(char *session, Vec2S32 want, U64 wait_us, int line)
{
  Vec2S32 is = size_of(session);
  for(U64 deadline = now_time_us() + wait_us; !size_match(is, want) && now_time_us() < deadline; is = size_of(session)) { size_frame(); }
  if(!size_match(is, want))
  {
    fprintf(stderr, "FAIL terminal size line %d: %s is %dx%d, not %dx%d\n", line, session, is.x, is.y, want.x, want.y);
    size_failures++;
  }
}
#define SizeIs(session, want) size_check_is((session), (want), 0, __LINE__)
#define SizeBecomes(session, want) size_check_is((session), (want), SIZE_WAIT_US, __LINE__)

// How many events of `code` the session's recording has.
internal U64
size_recorded(char *session, char code)
{
  Temp scratch = scratch_begin(0, 0);
  String8 recording = data_from_file_path(scratch.arena, push_str8f(scratch.arena, "%S/default/sessions/%s/session.cast", size_root, session));
  SizeCheck(recording.size != 0);
  String8 event = push_str8f(scratch.arena, "\"%c\"", code);
  U8 newline = '\n';
  U64 result = 0;
  String8List lines = str8_split(scratch.arena, recording, &newline, 1, 0);
  for(String8Node *n = lines.first; n != 0; n = n->next)
  {
    // [time, "code", data]
    U64 comma = str8_find_needle(n->string, 0, str8_lit(","), 0);
    result += comma < n->string.size && str8_match(str8_prefix(str8_skip_chop_whitespace(str8_skip(n->string, comma+1)), 3), event, 0);
  }
  scratch_end(scratch);
  return result;
}

#define SizeWaitFor(cond) do { \
    U64 deadline_ = now_time_us() + SIZE_WAIT_US; \
    while(!(cond) && now_time_us() < deadline_) { sleep_ms(10); size_frame(); } \
    SizeCheck(cond); \
  } while(0)

internal void
size_type(String8 text)
{
  ui_event_list_push(rd_frame_arena(), &size_ws->ui_events, &(UI_Event){.kind = UI_EventKind_Text, .string = text});
  size_frame();
}

// A View of `session` as `panel`'s last tab.
internal CFG_Node *
size_view(RD_PanelAddress panel, char *session, B32 select)
{
  CFG_Node *view = rd_fixture_view(panel, str8_lit("terminal"), str8_zero(), select);
  String8 settings[][2] =
  {
    {str8_lit("cleat_transport"), str8_lit("local")}, {str8_lit("cleat_runtime_root"), size_root}, {str8_lit("cleat_session"), str8_cstring(session)},
    {str8_lit("cleat_scope"), size_socket.size ? str8_lit("test") : str8_zero()}, {str8_lit("cleat_socket"), size_socket},
  };
  for EachElement(i, settings)
  { if(settings[i][1].size) { cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, view, settings[i][0]), settings[i][1]); } }
  return view;
}

internal UIShell_TerminalViewState *
size_state(CFG_Node *view)
{
  return (UIShell_TerminalViewState *)rd_view_state_from_view(rd_view_address_from_cfg(view))->user_data;
}

// Types a mark of its own in the focused `view`, once it may.
internal String8
size_type_mark(Arena *arena, CFG_Node *view)
{
  local_persist U64 typed = 0;
  String8 mark = push_str8f(arena, "m%I64um", ++typed);
  U64 deadline = now_time_us() + SIZE_WAIT_US;
  while(!uishell_terminal_input_available(size_state(view)) && now_time_us() < deadline) { sleep_ms(10); size_frame(); }
  size_type(push_str8f(arena, "%S\r", mark));
  return mark;
}

// Waits for `mark` to show in the View's terminal: the daemon has then done all
// Wheelhouse asked before it, as all of it goes over one connection in order.
internal void
size_mark_shows(CFG_Node *view, String8 mark, int line)
{
  Temp scratch = scratch_begin(0, 0);
  String8 session = uishell_store_setting(view, str8_lit("cleat_session"));
  B32 shown = 0;
  for(U64 deadline = now_time_us() + SIZE_WAIT_US; !shown && now_time_us() < deadline;)
  {
    String8 screen = size_run(scratch.arena, "capture %S", session);
    shown = str8_find_needle(screen, 0, mark, 0) < screen.size;
    if(!shown) { sleep_ms(20); size_frame(); }
  }
  if(!shown) { fprintf(stderr, "FAIL terminal size line %d: typing did not reach %.*s\n", line, str8_varg(session)); size_failures++; }
  scratch_end(scratch);
}

internal void
size_typed_(CFG_Node *view, int line)
{
  Temp scratch = scratch_begin(0, 0);
  size_mark_shows(view, size_type_mark(scratch.arena, view), line);
  scratch_end(scratch);
}
#define size_typed(view) size_typed_((view), __LINE__)

// Goes to the View's tab, and its panel.
internal void
size_show(CFG_Node *view)
{
  RD_ViewAddress address = rd_view_address_from_cfg(view);
  uishell_cmd("focus_tab", .window = size_ws->cfg_id, .panel = rd_panel_from_cfg(view), .tab = address, .view = address);
  uishell_cmd("focus_panel", .window = size_ws->cfg_id, .panel = rd_panel_from_cfg(view));
  size_frame();
  size_frame();
}

internal void
size_select_workspace(CFG_Node *workspace)
{
  uishell_cmd("select_workspace", .window = size_ws->cfg_id, .cfg = workspace->id);
  size_frame();
  size_frame();
}

// Another program showing the session, in a View of `size`.
typedef struct SizeClient SizeClient;
struct SizeClient
{
  cleat_provider *provider;
  cleat_session *session;
};

internal SizeClient
size_client_open(char *session, Vec2S32 size)
{
  SizeClient result = {0};
  result.provider = uishell_cleat_route_open((UIShell_CleatRoute){.runtime_root = size_root});
  cleat_attach_desc desc = {.id = (U8 *)session, .id_len = strlen(session), .cols = (U16)size.x, .rows = (U16)size.y, .role = CLEAT_ROLE_CONTROLLER};
  result.session = cleat_session_attach(result.provider, &desc);
  SizeWaitFor(cleat_session_role(result.session) == CLEAT_ROLE_CONTROLLER);
  return result;
}

internal void
size_client_close(SizeClient *client)
{
  cleat_session_destroy(client->session);
  cleat_provider_close(client->provider);
  MemoryZeroStruct(client);
}

internal void
entry_point(CmdLine *cmdline)
{
  size_cleat = cmd_line_string(cmdline, str8_lit("cleat"));
  size_root = cmd_line_string(cmdline, str8_lit("root"));
  size_socket = cmd_line_string(cmdline, str8_lit("older_socket"));
  if(!size_cleat.size || !size_root.size) { fprintf(stderr, "terminal size needs --cleat:BINARY --root:DIR\n"); abort_self(2); }
  uishell_sidebar_fixture = 1;
  wm_init(cmdline); fp_init(); r_init(cmdline); fnt_init(); rd_init(cmdline);
  Temp scratch = scratch_begin(0, 0);
  uishell_cleat_clock = size_clock;
  rd_state->idle_poll = uishell_idle_poll;
  wm_stub_focused = 1;
  wm_stub_size = v2f32(1600, 1000);

  CFG_Node *user = cfg_node_new(rd_state->cfg, cfg_node_root(), str8_lit("user"));
  CFG_Node *window = cfg_node_new(rd_state->cfg, user, str8_lit("window"));
  size_ws = rd_window_state_from_cfg(window);
  CFG_Node *work = uishell_new_workspace_in(window, str8_lit("Work"), str8_zero(), str8_zero());
  CFG_Node *other = uishell_new_workspace_in(window, str8_lit("Other"), str8_zero(), str8_zero());

  // Workspace Work has a tall panel, and beside it a short one with tabs.
  RD_PanelOwner owner = uishell_store_owner(work);
  RD_PanelAddress tall_panel = rd_fixture_leaf(owner);
  RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, owner);
  RD_PanelAddress short_panel = rd_panel_address(owner, rd_arrangement_split(a, tall_panel.id, Dir2_Right));
  rd_arrangement_split(a, short_panel.id, Dir2_Down);
  rd_arrangement_set(a);
  CFG_Node *tall = size_view(tall_panel, "alpha", 1);
  CFG_Node *small = size_view(short_panel, "alpha", 1);
  CFG_Node *tabs[] = {size_view(short_panel, "beta", 0), size_view(short_panel, "gamma", 0), size_view(short_panel, "delta", 0)};
  char *names[] = {"beta", "gamma", "delta"};
  CFG_Node *elsewhere = size_view(rd_fixture_leaf(uishell_store_owner(other)), "epsilon", 1);
  CFG_Node *behind = size_view(rd_fixture_leaf(uishell_store_owner(other)), "alpha", 0);

#define Streaming(view) (size_state(view) != 0 && uishell_terminal_connection_state(size_state(view)) == CLEAT_SESSION_STREAMING)
  size_select_workspace(work);
  SizeWaitFor(Streaming(tall) && Streaming(small));
  size_show(tall);
  size_pass(1000);
  size_typed(tall);
  Vec2S32 tall_size = size_of("alpha");
  size_show(small);
  size_pass(1000);
  size_typed(small);
  Vec2S32 small_size = size_of("alpha");
  SizeCheck(tall_size.y > small_size.y && small_size.y > 1);

  // What is typed in a View just gone to arrives, though the daemon has yet to
  // answer that the View may type.
  size_show(tall);
  size_typed(tall);
  size_daemon_signal(SIGSTOP);
  size_show(small);
  SizeCheck(uishell_terminal_role(size_state(small)) == CLEAT_ROLE_WATCHER);
  String8 early = size_type_mark(scratch.arena, small);
  size_daemon_signal(SIGCONT);
  size_mark_shows(small, early, __LINE__);
  size_pass(1000);
  SizeBecomes("alpha", small_size);

  // Two Views of different sizes: when the last used is hidden, the one still
  // on screen sizes the terminal, without a click.
  size_show(tabs[0]);
  size_pass(1000);
  SizeBecomes("alpha", tall_size);
  size_show(small);
  size_pass(1000);
  SizeBecomes("alpha", small_size);

  // The app waits for nothing once the size is settled.
  rd_state->idle_poll_due_us = 0;
  size_frame();
  SizeCheck(rd_state->idle_poll_due_us == 0);

  if(size_socket.size)
  {
    // With an older daemon control goes to the View on screen, size and all, and
    // where none is it stays, so that no detach is recorded.
    U64 attaches = size_recorded("alpha", 'a'), detaches = size_recorded("alpha", 'd');
    SizeCheck(attaches == 1 && detaches == 0);
    size_select_workspace(other);
    SizeWaitFor(Streaming(elsewhere));
    size_pass(1000);
    size_typed(elsewhere);
    SizeIs("alpha", small_size);
    SizeCheck(size_recorded("alpha", 'a') == attaches && size_recorded("alpha", 'd') == detaches);
  }
  else
  {
    Vec2S32 large_size = v2s32(600, 300);

    // Two clients: the larger one has its size while the smaller one's Views are
    // hidden.
    size_select_workspace(other);
    SizeWaitFor(Streaming(elsewhere));
    size_select_workspace(work);
    size_pass(1000);
    SizeClient client = size_client_open("alpha", large_size);
    size_typed(small);
    SizeIs("alpha", small_size);
    size_select_workspace(other);
    size_pass(1000);
    SizeBecomes("alpha", large_size);
    size_select_workspace(work);
    size_pass(1000);
    SizeBecomes("alpha", small_size);

    // A window nobody can see: minimized, covered, or behind a locked screen.
    wm_stub_hidden = 1;
    size_frame();
    size_pass(1000);
    SizeBecomes("alpha", large_size);
    wm_stub_hidden = 0;
    size_frame();
    size_pass(1000);
    SizeBecomes("alpha", small_size);

    // The overview's pictures of its workspaces.
    size_ws->workspace_zoom_open = 1;
    size_frame();
    size_pass(1000);
    SizeBecomes("alpha", large_size);
    size_ws->workspace_zoom_open = 0;
    size_frame();
    size_pass(1000);
    SizeBecomes("alpha", small_size);
    size_client_close(&client);

    // With every View hidden the terminal keeps its size and its foreground.
    size_typed(small);
    U64 resizes = size_recorded("alpha", 'r'), attaches = size_recorded("alpha", 'a'), detaches = size_recorded("alpha", 'd');
    SizeCheck(attaches == 1 && detaches == 0);
    size_select_workspace(other);
    size_pass(1000);
    size_typed(elsewhere);
    SizeIs("alpha", small_size);
    size_select_workspace(work);
    size_pass(1000);
    size_show(small);
    size_typed(small);
    SizeIs("alpha", small_size);
    SizeCheck(size_recorded("alpha", 'r') == resizes);
    SizeCheck(size_recorded("alpha", 'a') == attaches && size_recorded("alpha", 'd') == detaches);

    // Hidden, it still takes what is typed at once when shown again.
    size_show(tabs[0]);
    size_show(small);
    size_typed(small);

    // Through several tabs quickly: only the one stayed on is resized, once.
    SizeClient clients[ArrayCount(tabs)];
    U64 before[ArrayCount(tabs)];
    for EachElement(i, tabs)
    {
      size_show(tabs[i]);
      SizeWaitFor(Streaming(tabs[i]));
    }
    size_show(small);
    size_pass(1000);
    for EachElement(i, tabs)
    {
      clients[i] = size_client_open(names[i], large_size);
      SizeBecomes(names[i], large_size);
      before[i] = size_recorded(names[i], 'r');
    }
    resizes = size_recorded("alpha", 'r');
    for EachElement(i, tabs)
    {
      size_show(tabs[i]);
      size_pass(100);
    }
    size_typed(tabs[2]);
    for EachElement(i, tabs) { SizeCheck(size_recorded(names[i], 'r') == before[i]); }
    SizeCheck(size_recorded("alpha", 'r') == resizes);
    size_pass(1000);
    SizeBecomes("delta", small_size);
    size_typed(tabs[2]);
    for EachElement(i, tabs) { SizeCheck(size_recorded(names[i], 'r') == before[i] + (tabs[i] == tabs[2])); }
    SizeBecomes("alpha", tall_size);
    SizeCheck(size_recorded("alpha", 'r') == resizes + 1);
    // And back to where it was before it settles: nothing is.
    for EachElement(i, tabs)
    {
      size_show(tabs[i]);
      size_pass(100);
    }
    size_pass(1000);
    size_typed(tabs[2]);
    for EachElement(i, tabs) { SizeCheck(size_recorded(names[i], 'r') == before[i] + (tabs[i] == tabs[2])); }
    for EachElement(i, tabs) { size_client_close(&clients[i]); }

    // A View that took control keeps it while hidden, without its say in the
    // size, and another client can't type.
    size_show(small);
    size_pass(1000);
    SizeBecomes("alpha", small_size);
    client = size_client_open("alpha", large_size);
    uishell_cleat_view_take_control(size_state(small)->shared);
    SizeWaitFor(cleat_session_role(client.session) == CLEAT_ROLE_WATCHER);
    size_select_workspace(other);
    size_pass(1000);
    size_typed(elsewhere);
    SizeCheck(cleat_session_role(client.session) == CLEAT_ROLE_WATCHER);
    SizeIs("alpha", small_size);
    size_select_workspace(work);
    size_pass(1000);
    size_typed(small);
    SizeCheck(cleat_session_role(client.session) == CLEAT_ROLE_WATCHER);

    // A fixed size stays, whatever is on screen.
    SizeCheck(cleat_session_set_fixed_size(uishell_terminal_session(size_state(small)), 77, 11));
    SizeBecomes("alpha", v2s32(77, 11));
    size_show(tabs[0]);
    size_pass(1000);
    size_typed(tabs[0]);
    SizeIs("alpha", v2s32(77, 11));
    size_client_close(&client);
    SizeCheck(cleat_session_set_fixed_size(uishell_terminal_session(size_state(small)), 0, 0));
    SizeBecomes("alpha", tall_size);
  }

  // When the View that drives closes and the one left is hidden, that one
  // drives: no detach, and no change of size.
  size_select_workspace(other);
  size_show(behind);
  SizeWaitFor(Streaming(behind));
  size_show(elsewhere);
  size_select_workspace(work);
  size_show(small);
  size_pass(1000);
  size_typed(small);
  Vec2S32 last_size = size_of("alpha");
  U64 last_attaches = size_recorded("alpha", 'a'), last_detaches = size_recorded("alpha", 'd');
  size_select_workspace(other);
  size_pass(1000);
  CFG_Node *closed[] = {small, tall};
  for EachElement(i, closed)
  {
    uishell_cmd("close_tab", .window = window->id, .panel = rd_panel_from_cfg(closed[i]), .tab = rd_view_address_from_cfg(closed[i]));
    size_frame();
  }
  size_pass(1000);
  size_typed(elsewhere);
  SizeIs("alpha", last_size);
  SizeCheck(size_recorded("alpha", 'a') == last_attaches && size_recorded("alpha", 'd') == last_detaches);
  SizeWaitFor(uishell_terminal_input_available(size_state(behind)));

  scratch_end(scratch);
  fprintf(stderr, "Terminal size%s: %u failures\n", size_socket.size ? " (an older daemon)" : "", size_failures);
  abort_self(size_failures ? 1 : 0);
}
