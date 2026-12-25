// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The Automation Endpoint's input stamp (#922, uishell_automation.c): with
// an event stream open on this instance's endpoint and nothing changing,
// frames build no Semantic Tree; then splitting a panel, switching tabs,
// renaming a workspace, focusing another panel, resizing a terminal and
// switching the shown workspace each build it and send exactly one new
// event. A Slot's wait, a View's setting, moves the stamp, and an open
// command palette, with a terminal printing under it, doesn't. It also times frame_end, idle with the stream
// open over 20 workspaces, stamped and building every frame, as the
// endpoint did before the stamp. Unix only: the stream is read over the
// endpoint's Unix socket.

#if OS_LINUX || (OS_MAC && !OS_IOS)
#include <sys/socket.h>
#include <sys/un.h>
#include <poll.h>
#include <unistd.h>

#define AutomationCheck(cond, msg) do { if(!(cond)) { d->ok = 0; fprintf(stderr, "FAIL automation: %s\n", msg); } else { fprintf(stderr, "PASS automation: %s\n", msg); } } while(0)

typedef enum UIShell_AutomationStep
{
  UIShell_AutomationStep_Seed,
  UIShell_AutomationStep_Settle,
  UIShell_AutomationStep_Idle,
  UIShell_AutomationStep_Act,
  UIShell_AutomationStep_Palette,
  UIShell_AutomationStep_Done,
} UIShell_AutomationStep;

typedef struct UIShell_AutomationDiagnostic UIShell_AutomationDiagnostic;
struct UIShell_AutomationDiagnostic
{
  B32 ok;
  UIShell_AutomationStep step;
  int stream;
  B32 body;
  // The stream's events so far, and the bytes of a header not yet whole.
  U64 events;
  U8 header[4];
  U64 header_size;
  // Quiet: frames since the stamp, or the builds and events, last moved.
  // Done: those since when the UI asked for no frame to follow, either.
  U64 stamp, moved, quiet, done, frames, frames_before;
  // The action under way, and the events and builds before it.
  U32 action;
  U64 events_before, builds_before;
  B32 skipped;
  CFG_ID owners[20];
  CFG_Node *terminal, *other;
  RD_PanelAddress leaf;
};
global UIShell_AutomationDiagnostic uishell_automation_diagnostic;

// Each checked to send exactly one event, but the move away from the
// terminal's workspace: its preview then draws the hidden terminal at
// another size, a second change of its own.
typedef enum UIShell_AutomationAction
{
  UIShell_AutomationAction_Split,
  UIShell_AutomationAction_SwitchTab,
  UIShell_AutomationAction_Rename,
  UIShell_AutomationAction_Focus,
  UIShell_AutomationAction_Resize,
  UIShell_AutomationAction_LeaveTerminal,
  UIShell_AutomationAction_SwitchShown,
  UIShell_AutomationAction_COUNT,
} UIShell_AutomationAction;

read_only global char *uishell_automation_actions[UIShell_AutomationAction_COUNT] =
{
  [UIShell_AutomationAction_Split] = "splitting a panel",
  [UIShell_AutomationAction_SwitchTab] = "switching tabs",
  [UIShell_AutomationAction_Rename] = "renaming a workspace",
  [UIShell_AutomationAction_Focus] = "focusing another panel",
  [UIShell_AutomationAction_Resize] = "resizing a terminal",
  [UIShell_AutomationAction_LeaveTerminal] = 0,
  [UIShell_AutomationAction_SwitchShown] = "switching the shown workspace",
};

// A GET of the event stream on this instance's endpoint, read as it comes.
internal int
uishell_automation_diagnostic_connect(void)
{
  char const *path = getenv("WHEELHOUSE_SOCKET");
  if(path == 0 || path[0] == 0) { return -1; }
  int fd = socket(AF_UNIX, SOCK_STREAM, 0);
  struct sockaddr_un address = {0};
  address.sun_family = AF_UNIX;
  strncpy(address.sun_path, path, sizeof(address.sun_path)-1);
  if(fd < 0 || connect(fd, (struct sockaddr *)&address, sizeof(address)) != 0) { if(fd >= 0) { close(fd); } return -1; }
  char const request[] = "GET /v1/observed/events HTTP/1.0\r\n\r\n";
  if(write(fd, request, sizeof(request)-1) != (ssize_t)(sizeof(request)-1)) { close(fd); return -1; }
  return fd;
}

// Reads what the stream has sent, waiting up to `ms` for the first bytes:
// each NDJSON line after the head is one event.
internal void
uishell_automation_diagnostic_read(UIShell_AutomationDiagnostic *d, int ms)
{
  for(;;)
  {
    struct pollfd p = {d->stream, POLLIN, 0};
    if(poll(&p, 1, ms) <= 0) { return; }
    ms = 0;
    U8 bytes[4096];
    ssize_t n = read(d->stream, bytes, sizeof(bytes));
    if(n <= 0) { d->ok = 0; fprintf(stderr, "FAIL automation: the event stream ended\n"); d->step = UIShell_AutomationStep_Done; return; }
    for(ssize_t i = 0; i < n; i++)
    {
      if(d->body) { d->events += bytes[i] == '\n'; continue; }
      // The head ends at its blank line.
      if(d->header_size == ArrayCount(d->header)) { MemoryCopy(d->header, d->header+1, 3); d->header_size = 3; }
      d->header[d->header_size++] = bytes[i];
      d->body = d->header_size == 4 && MemoryMatch(d->header, "\r\n\r\n", 4);
    }
  }
}

// Drops the frame this diagnostic asked for, so what is asked for when it runs
// is what the window's own build asked for.
internal void
uishell_automation_diagnostic_prepare(RD_WindowState *ws)
{
  rd_state->num_frames_requested = 0;
}

// Whether nothing has moved for a while: the stamp, the builds, the events.
internal B32
uishell_automation_diagnostic_quiet(UIShell_AutomationDiagnostic *d)
{
  uishell_automation_diagnostic_read(d, 5);
  U64 stamp = uishell_automation_stamp(0);
  U64 moved = d->events + uishell_automation_semantic_builds;
  if(stamp != d->stamp || moved != d->moved) { d->quiet = d->done = 0; }
  else
  {
    d->quiet += 1;
    d->done = rd_state->num_frames_requested == 0 ? d->done + 1 : 0;
  }
  d->stamp = stamp;
  d->moved = moved;
  return d->quiet >= 30;
}

// Whether `events` have come and the UI has finished: a slow machine draws few
// frames a second, so this doesn't sit through quiet ones once both are known.
// An event that never comes is given up on when all has been quiet. One too
// many that comes later still fails: the next action counts it.
internal B32
uishell_automation_diagnostic_settled(UIShell_AutomationDiagnostic *d, U64 events)
{
  B32 quiet = uishell_automation_diagnostic_quiet(d);
  return quiet || (d->events >= events && d->done >= 2);
}

// Microseconds a frame_end takes, over `count` frames.
internal F64
uishell_automation_diagnostic_time(U64 count)
{
  U64 begin = now_time_us();
  for(U64 i = 0; i < count; i++) { uishell_automation_frame_end(); }
  return (F64)(now_time_us()-begin)/count;
}

internal void
uishell_automation_diagnostic_act(UIShell_AutomationDiagnostic *d, RD_WindowState *ws)
{
  CFG_Node *shown = cfg_node_from_id(d->owners[0]);
  switch(d->action)
  {
    // The panel beside the terminal's, so the terminal keeps its size.
    case UIShell_AutomationAction_Split: rd_fixture_split(d->leaf, Dir2_Down); break;
    case UIShell_AutomationAction_SwitchTab: rd_fixture_select(d->other, 1); break;
    case UIShell_AutomationAction_Rename:
    {
      rd_cfg_setting_write(shown, str8_lit("label"), str8_lit("Renamed"));
    } break;
    case UIShell_AutomationAction_Focus: rd_panel_focus_mark(d->leaf); break;
    case UIShell_AutomationAction_Resize:
    {
      // A bigger font: fewer rows and columns in the same panel.
      RD_ViewAddress terminal = rd_view_address_from_cfg(d->terminal);
      UIShell_RegsScope(.window = ws->cfg_id, .view = terminal, .tab = terminal) { uishell_dispatch_font_command(str8_lit("inc_view_font_size")); }
    } break;
    case UIShell_AutomationAction_LeaveTerminal: ws->root_controlled_split_selected_workspace_id = d->owners[1]; break;
    case UIShell_AutomationAction_SwitchShown: ws->root_controlled_split_selected_workspace_id = d->owners[2]; break;
  }
  // A command runs before the frame's UI, where the window commits its
  // arrangements to its Core; this runs after it, so it commits them now.
  uishell_sidebar_store_settle(ws->sidebar, cfg_node_from_id(ws->cfg_id));
}

internal B32
uishell_automation_diagnostics(RD_WindowState *ws)
{
  UIShell_AutomationDiagnostic *d = &uishell_automation_diagnostic;
  rd_state->frame_diagnostic_defer = 1;
  rd_state->frame_replay.prepare_window = uishell_automation_diagnostic_prepare;
  d->frames += 1;
  if(d->frames > 6000)
  {
    d->ok = 0;
    fprintf(stderr, "FAIL automation: never settled, at step %u action %u\n", d->step, d->action);
    d->step = UIShell_AutomationStep_Done;
  }
  switch(d->step)
  {
    case UIShell_AutomationStep_Seed:
    {
      // 20 workspaces, each a panel with a View; the shown one has a
      // terminal's panel beside a panel of two Views.
      d->ok = 1;
      CFG_Node *window = cfg_node_from_id(ws->cfg_id);
      for(U64 i = 0; i < ArrayCount(d->owners); i++)
      {
        CFG_Node *owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
        RD_PanelAddress panel = rd_fixture_leaf(rd_fixture_owner(owner));
        if(i == 0)
        {
          d->terminal = rd_fixture_view(panel, str8_lit("terminal"), str8_zero(), 1);
          d->leaf = rd_fixture_split(panel, Dir2_Right);
          rd_fixture_view(d->leaf, str8_lit("terminal_fixture"), str8_zero(), 1);
          d->other = rd_fixture_view(d->leaf, str8_lit("terminal_fixture"), str8_zero(), 0);
        }
        else { rd_fixture_view(panel, str8_lit("terminal_fixture"), str8_zero(), 1); }
        rd_panel_focus_mark(panel);
        d->owners[i] = owner->id;
      }
      ws->root_controlled_split_initialized = 1;
      ws->root_controlled_split_selected_workspace_id = d->owners[0];
      d->stream = uishell_automation_diagnostic_connect();
      AutomationCheck(d->stream >= 0, "an event stream opens on the endpoint");
      d->step = d->stream >= 0 ? UIShell_AutomationStep_Settle : UIShell_AutomationStep_Done;
    } break;
    case UIShell_AutomationStep_Settle:
    {
      // The terminal's session is made as its View first builds, so it is there.
      if(!uishell_automation_diagnostic_settled(d, 1)) { break; }
      AutomationCheck(d->events >= 1, "the stream's snapshot came");
      d->step = UIShell_AutomationStep_Idle;
      // On into the idle frames now, not in the next frame. This one ran its
      // UI and left the stamp where the last frame_end found it, so no tree
      // is owed; the next could apply something that only now finished
      // starting, and rightly build one for it (#5350).
    }
    // fallthrough
    case UIShell_AutomationStep_Idle:
    {
      U64 builds = uishell_automation_semantic_builds, events = d->events, stamp = uishell_automation_stamp(0);
      F64 stamped = uishell_automation_diagnostic_time(1000);
      AutomationCheck(uishell_automation_semantic_builds == builds, "1000 idle frames with a stream open build no Semantic Tree");
      uishell_automation_unstamped = 1;
      F64 every = uishell_automation_diagnostic_time(100);
      uishell_automation_unstamped = 0;
      AutomationCheck(uishell_automation_semantic_builds >= builds + 100, "without a stamp every frame builds it, as before");
      uishell_automation_diagnostic_read(d, 50);
      AutomationCheck(d->events == events, "an idle tree sends no events, built or not");
      fprintf(stderr, "automation frame_end, a stream open, %u workspaces, idle: %.2f us a frame with the stamp, %.2f us building every frame\n",
              (U32)ArrayCount(d->owners), stamped, every);
      // A Slot's wait is a View's setting: setting it moves the stamp.
      uishell_store_set_setting(d->other, str8_lit("content_state"), str8_lit("unavailable"));
      AutomationCheck(uishell_automation_stamp(0) != stamp, "a Slot's wait moves the stamp");
      uishell_store_set_setting(d->other, str8_lit("content_state"), str8_zero());
      d->quiet = d->done = 0;
      d->step = UIShell_AutomationStep_Act;
      d->action = max_U32;
    } break;
    case UIShell_AutomationStep_Act:
    {
      // Leaving the terminal's workspace sends one event or two, as the stream
      // sees its two changes together or apart, so only quiet ends it.
      B32 checked = d->action != max_U32 && uishell_automation_actions[d->action] != 0 && !d->skipped;
      if(d->action == UIShell_AutomationAction_LeaveTerminal ? !uishell_automation_diagnostic_quiet(d) :
         !uishell_automation_diagnostic_settled(d, checked ? d->events_before + 1 : 0)) { break; }
      if(d->action != max_U32 && uishell_automation_actions[d->action] != 0 && d->skipped)
      {
        fprintf(stderr, "SKIP automation: %s: the terminal has no session to size (a build without a VT engine)\n", uishell_automation_actions[d->action]);
      }
      else if(d->action != max_U32 && uishell_automation_actions[d->action] != 0)
      {
        char *name = uishell_automation_actions[d->action];
        fprintf(stderr, "%s: %llu events, %llu builds\n", name, (unsigned long long)(d->events-d->events_before),
                (unsigned long long)(uishell_automation_semantic_builds-d->builds_before));
        String8 msg = push_str8f(rd_frame_arena(), "%s sends exactly one event", name);
        AutomationCheck(d->events == d->events_before + 1, (char *)msg.str);
        // Each moves an input the stamp must see; a missed one builds nothing.
        msg = push_str8f(rd_frame_arena(), "%s builds the Semantic Tree", name);
        AutomationCheck(uishell_automation_semantic_builds > d->builds_before, (char *)msg.str);
      }
      d->action = d->action == max_U32 ? 0 : d->action + 1;
      if(d->action == ArrayCount(uishell_automation_actions))
      {
        // The palette's tree is kept while it is used, which must not move
        // the stamp each frame.
        UIShell_TerminalViewState *tv = rd_view_state_from_view(rd_view_address_from_cfg(d->terminal))->user_data;
        char output[] = "for i in $(seq 2000); do echo line $i; sleep 0.002; done\r";
        cleat_input_event input = {.kind = CLEAT_INPUT_TEXT, .text = (U8 *)output, .text_len = sizeof(output)-1};
        B32 printing = tv != 0 && uishell_terminal_send_input(tv, &input);
        if(!printing) { fprintf(stderr, "SKIP automation: terminal output under the palette: the terminal has no session (a build without a VT engine)\n"); }
        UIShell_RegsScope(.window = ws->cfg_id) { uishell_cmd("open_palette"); }
        d->frames_before = d->frames;
        d->events_before = d->events;
        d->quiet = d->done = 0;
        d->step = UIShell_AutomationStep_Palette;
        break;
      }
      d->events_before = d->events;
      d->builds_before = uishell_automation_semantic_builds;
      // A terminal is sized only once its session is ready, which a build
      // without a VT engine never makes: there is no size to change.
      UIShell_TerminalViewState *tv = rd_view_state_from_view(rd_view_address_from_cfg(d->terminal))->user_data;
      d->skipped = d->action == UIShell_AutomationAction_Resize && (tv == 0 || tv->cols == 0);
      uishell_automation_diagnostic_act(d, ws);
      d->quiet = d->done = 0;
    } break;
    case UIShell_AutomationStep_Palette:
    {
      if(!uishell_automation_diagnostic_quiet(d))
      {
        if(d->frames - d->frames_before < 600) { break; }
        AutomationCheck(0, "with the palette open the stamp holds still");
      }
      else
      {
        AutomationCheck(ws->query_is_active, "the palette is open");
        AutomationCheck(1, "with the palette open the stamp holds still for 30 frames");
      }
      AutomationCheck(d->events == d->events_before, "the last action sent no second event, nor the palette one");
      d->step = UIShell_AutomationStep_Done;
    } break;
    case UIShell_AutomationStep_Done: break;
  }
  if(d->step != UIShell_AutomationStep_Done) { return 1; }
  if(d->stream >= 0) { close(d->stream); }
  rd_state->frame_diagnostic_defer = 0;
  rd_state->frame_replay.prepare_window = 0;
  return d->ok;
}
#else
internal B32
uishell_automation_diagnostics(RD_WindowState *ws)
{
  fprintf(stderr, "automation diagnostics read the event stream over a Unix socket\n");
  return 0;
}
#endif
