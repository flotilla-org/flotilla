// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// When a frame builds, and what the app waits for until it does
// (rd_frame_due), under a fake clock and a scripted system: no real time
// passes and no window opens. Compiled like docking_integration.c, headless.

typedef enum LoopHappening
{
  Loop_Input,
  Loop_Wake,    // counted, with nothing in the batch: another thread's wake
  Loop_Display, // the display can take a frame
}
LoopHappening;

typedef struct LoopScript LoopScript;
struct LoopScript
{
  U64 at_us;
  LoopHappening what;
};

typedef struct LoopBuild LoopBuild;
struct LoopBuild
{
  B32 built;    // else the app waits for good
  U64 at_us;
  U64 inputs;
  U64 calls;
  B32 was_idle;
  WM_Wait first; // the first answer
};

global U32 loop_failures;
global U64 loop_now_us;
global LoopScript loop_script[8];
global U64 loop_script_next;
global U64 loop_polls;
global U64 loop_poll_again_us;    // after each, or 0
global U64 loop_poll_wants_frame; // on this poll, or 0
global U64 loop_early_us;         // how early a timed wait ends

#define LoopCheck(x) do { if(!(x)) { fprintf(stderr, "FAIL frame loop line %d: %s\n", __LINE__, #x); loop_failures++; } } while(0)

internal void
loop_poll(void)
{
  loop_polls += 1;
  if(loop_polls == loop_poll_wants_frame) { rd_request_frame(); }
  if(loop_poll_again_us != 0) { rd_request_idle_poll_at(loop_now_us + loop_poll_again_us); }
}

// An app with nothing to do, at one second, its display ready.
internal void
loop_reset(void)
{
  loop_now_us = 1000000;
  MemoryZeroArray(loop_script);
  for EachElement(i, loop_script) { loop_script[i].at_us = max_U64; }
  loop_script_next = loop_polls = loop_poll_again_us = loop_poll_wants_frame = loop_early_us = 0;
  r_stub_frame_ready = 1;
  r_stub_frame_pending = 0;
  rd_state->num_frames_requested = 0;
  rd_state->frame_deadline_us = 0;
  rd_state->idle_poll_due_us = 0;
  rd_state->idle_poll = loop_poll;
  rd_state->autosave_due_us = 0;
  rd_state->autosave_change_gen = rd_autosave_gen();
  rd_state->wakeups_built = wm_wakeups_sent();
  rd_state->first_window_state->render_pending = 0;
  rd_state->first_window_state->frames_alive = 2;
}

// The loop as frame() has it, with the clock and system a script's.
internal LoopBuild
loop_run(void)
{
  Temp scratch = scratch_begin(0, 0);
  LoopBuild result = {0};
  RD_Turn turn = {.was_idle = 1};
  WM_Wait wait = {0};
  B32 due = rd_frame_due(&turn, 0, loop_now_us, &wait);
  result.first = wait;
  for(result.calls = 1; !due && result.calls < 100; result.calls += 1)
  {
    U64 next_us = loop_script_next < ArrayCount(loop_script) ? loop_script[loop_script_next].at_us : max_U64;
    if(wait.kind == WM_WaitKind_Event && next_us == max_U64) { break; }
    if(wait.kind != WM_WaitKind_Now)
    {
      U64 until_us = wait.kind == WM_WaitKind_Time ? wait.until_us - loop_early_us : max_U64;
      loop_now_us = Max(loop_now_us, Min(next_us, until_us));
    }
    WM_EventList batch = {0};
    for(; loop_script_next < ArrayCount(loop_script) && loop_script[loop_script_next].at_us <= loop_now_us; loop_script_next += 1)
    {
      switch(loop_script[loop_script_next].what)
      {
        case Loop_Input:{ wm_event_list_push_new(scratch.arena, &batch, WM_EventKind_Press); }break;
        case Loop_Wake:{ wm_count_wakeup(); }break;
        case Loop_Display:{ batch.frame_ready = 1; r_stub_frame_ready = 1; r_stub_frame_pending = 0; }break;
      }
    }
    due = rd_frame_due(&turn, &batch, loop_now_us, &wait);
  }
  result.built = due;
  result.at_us = loop_now_us;
  result.inputs = turn.events.count;
  result.was_idle = turn.was_idle;
  scratch_end(scratch);
  return result;
}

internal void
entry_point(CmdLine *cmdline)
{
  wm_init(cmdline); fp_init(); r_init(cmdline); fnt_init(); rd_init(cmdline);
  rd_state->headless_views = 1;

  // Before the first window there is nothing to wait for: the build makes one.
  {
    WM_Wait wait = {0};
    RD_Turn turn = {0};
    WM_EventList none = {0};
    rd_request_frame();
    LoopCheck(!rd_frame_due(&turn, 0, 1000000, &wait) && wait.kind == WM_WaitKind_Now);
    LoopCheck(rd_frame_due(&turn, &none, 1000000, &wait));
  }

  CFG_Node *user = cfg_node_new(rd_state->cfg, cfg_node_root(), str8_lit("user"));
  CFG_Node *window = cfg_node_new(rd_state->cfg, user, str8_lit("window"));
  RD_WindowState *ws = rd_window_state_from_cfg(window);
  LoopCheck(ws == rd_state->first_window_state && ws->order_next == &rd_nil_window_state);
  LoopBuild b = {0};

  // Idle, it waits for an event and nothing else, and builds for that one.
  loop_reset();
  b = loop_run();
  LoopCheck(!b.built && b.first.kind == WM_WaitKind_Event);
  loop_reset();
  loop_script[0] = (LoopScript){1005000, Loop_Input};
  b = loop_run();
  LoopCheck(b.built && b.at_us == 1005000 && b.inputs == 1 && b.was_idle);

  // A wake that brings no event builds too.
  loop_reset();
  loop_script[0] = (LoopScript){1005000, Loop_Wake};
  b = loop_run();
  LoopCheck(b.built && b.at_us == 1005000 && b.inputs == 0);
  LoopCheck(rd_state->wakeups_built == wm_wakeups_sent());

  // A frame asked for takes the events there are, and builds without a wait.
  loop_reset();
  rd_request_frame();
  loop_script[0] = (LoopScript){1000000, Loop_Input};
  b = loop_run();
  LoopCheck(b.built && b.at_us == 1000000 && b.first.kind == WM_WaitKind_Now && b.inputs == 1 && !b.was_idle);

  // Input between two of the display's frames waits for the next, and all of
  // it is in the one build.
  loop_reset();
  ws->render_pending = 1;
  r_stub_frame_ready = 0; r_stub_frame_pending = 1;
  loop_script[0] = (LoopScript){1001000, Loop_Input};
  loop_script[1] = (LoopScript){1002000, Loop_Input};
  loop_script[2] = (LoopScript){1008000, Loop_Display};
  b = loop_run();
  LoopCheck(b.built && b.at_us == 1008000 && b.inputs == 2 && b.first.kind == WM_WaitKind_Event);

  // A timed request ends the wait at its time, and is then used up.
  loop_reset();
  rd_request_frame_at(1050000);
  b = loop_run();
  LoopCheck(b.built && b.at_us == 1050000 && b.inputs == 0);
  LoopCheck(b.first.kind == WM_WaitKind_Time && b.first.until_us == 1050000);
  LoopCheck(rd_state->frame_deadline_us == 0 && rd_state->num_frames_requested == 1);
  // Input before then builds at once and leaves the request.
  loop_reset();
  rd_request_frame_at(1050000);
  loop_script[0] = (LoopScript){1010000, Loop_Input};
  b = loop_run();
  LoopCheck(b.built && b.at_us == 1010000 && rd_state->frame_deadline_us == 1050000);
  // It waits for the display as input does.
  loop_reset();
  rd_request_frame_at(1050000);
  r_stub_frame_ready = 0; r_stub_frame_pending = 1;
  loop_script[0] = (LoopScript){1060000, Loop_Display};
  b = loop_run();
  LoopCheck(b.built && b.at_us == 1060000);

  // With no window that can show it, a frame asked for builds paced; input,
  // or an earlier timed request, comes sooner.
  loop_reset();
  rd_request_frame();
  r_stub_frame_ready = 0;
  b = loop_run();
  LoopCheck(b.built && b.at_us == 1000000 + RD_UNSEEN_FRAME_INTERVAL_US);
  loop_reset();
  rd_request_frame();
  r_stub_frame_ready = 0;
  loop_script[0] = (LoopScript){1030000, Loop_Input};
  b = loop_run();
  LoopCheck(b.built && b.at_us == 1030000);
  loop_reset();
  rd_request_frame(); rd_request_frame_at(1020000);
  r_stub_frame_ready = 0;
  b = loop_run();
  LoopCheck(b.built && b.at_us == 1020000);
  // A new window is shown by its first build, which isn't paced.
  loop_reset();
  rd_request_frame();
  r_stub_frame_ready = 0; ws->frames_alive = 0;
  b = loop_run();
  LoopCheck(b.built && b.at_us == 1000000);

  // The idle poll runs at its time, again and again, and builds no frame
  // until one of them asks for it.
  loop_reset();
  rd_request_idle_poll_at(1250000);
  loop_poll_again_us = 250000; loop_poll_wants_frame = 3;
  b = loop_run();
  LoopCheck(b.built && b.at_us == 1750000 && loop_polls == 3);
  LoopCheck(b.first.kind == WM_WaitKind_Time && b.first.until_us == 1250000);
  // A wait that ends a little early (Windows') polls, and doesn't build.
  loop_reset();
  rd_request_idle_poll_at(1250000);
  loop_early_us = RD_IDLE_POLL_EARLY_US/2;
  b = loop_run();
  LoopCheck(!b.built && loop_polls == 1);
  // Input or a wake before it builds and doesn't poll.
  for(LoopHappening what = Loop_Input; what <= Loop_Wake; what += 1)
  {
    loop_reset();
    rd_request_idle_poll_at(1250000);
    loop_script[0] = (LoopScript){1100000, what};
    b = loop_run();
    LoopCheck(b.built && b.at_us == 1100000 && loop_polls == 0);
  }
  // A wake that comes at the poll's own time isn't lost to it.
  loop_reset();
  rd_request_idle_poll_at(1250000);
  loop_script[0] = (LoopScript){1250000, Loop_Wake};
  b = loop_run();
  LoopCheck(b.built && b.at_us == 1250000 && loop_polls == 0);
  // A frame on its way polls first itself, so the poll doesn't end its wait.
  loop_reset();
  rd_request_frame(); rd_request_idle_poll_at(1002000);
  r_stub_frame_ready = 0; r_stub_frame_pending = 1;
  loop_script[0] = (LoopScript){1008000, Loop_Display};
  b = loop_run();
  LoopCheck(b.built && b.at_us == 1008000 && loop_polls == 0);

  // A change is saved by the clock with no frame built: the poll finds it,
  // then waits the autosave's delay.
  loop_reset();
  rd_request_idle_poll_at(1250000);
  rd_state->autosave_change_gen = rd_autosave_gen()-1;
  b = loop_run();
  LoopCheck(!b.built && loop_polls == 2);
  LoopCheck(b.at_us == 1250000 + (rd_autosave_gen() == 1 ? RD_FIRST_AUTOSAVE_DELAY_US : RD_AUTOSAVE_DELAY_US));
  LoopCheck(rd_state->autosave_change_gen == rd_autosave_gen());

  // A window manager's call for a frame while one is on the stack doesn't
  // enter it: that frame comes after.
  U64 frames = rd_state->frame_index;
  uishell_turn_running = 1;
  frame_live();
  LoopCheck(uishell_live_frame_due && uishell_turn_running && rd_state->frame_index == frames);
  uishell_turn_running = uishell_live_frame_due = 0;

  fprintf(stderr, "Frame loop: %u failures\n", loop_failures);
  abort_self(loop_failures ? 1 : 0);
}
