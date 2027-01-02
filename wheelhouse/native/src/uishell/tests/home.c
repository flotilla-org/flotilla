// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Home (docs/design/home.md) over a stand-in for flotillad, which the
// scenario tells what to change (--home_steps, what it reads its steps from).
// Included by state_behaviour.c.

#include "uishell/uishell_page_still_diagnostics.c"

typedef struct HomeParts HomeParts;
struct HomeParts
{
  UI_Box *start;
  UI_Box *waiting;
  UI_Box *running;
};

internal B32
home_says(UI_Box *root, char *text)
{
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  { if((b->flags & UI_BoxFlag_DrawText) && str8_match(ui_box_display_string(b), str8_cstring(text), 0)) { return 1; } }
  return 0;
}

// Whether `box` was built as `name`, under whichever box it is keyed by.
internal B32
home_named(UI_Box *box, char *name)
{
  for(UI_Box *up = box->parent; !ui_box_is_nil(up); up = up->parent)
  { if(ui_key_match(box->key, ui_key_from_string(up->key, str8_cstring(name)))) { return 1; } }
  return 0;
}

// The pages drawn, told apart by their headings.
internal HomeParts
home_parts(RD_WindowState *ws)
{
  HomeParts parts = {&ui_nil_box, &ui_nil_box, &ui_nil_box};
  ui_select_state(ws->ui);
  UI_Box *root = ui_root_from_state(ws->ui);
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    if(home_named(b, "###picker_page")) { parts.start = b; }
    if(!home_named(b, "###table_page")) { continue; }
    if(home_says(b, "Waiting for you")) { parts.waiting = b; }
    if(home_says(b, "Running now")) { parts.running = b; }
  }
  return parts;
}

// Every text a part draws, in order.
internal String8
home_text(Arena *arena, UI_Box *root)
{
  String8List texts = {0};
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  { if(b->flags & UI_BoxFlag_DrawText) { str8_list_push(arena, &texts, push_str8_copy(arena, ui_box_display_string(b))); } }
  return str8_list_join(arena, &texts, &(StringJoin){.sep = str8_lit(";")});
}

internal void
home_step(int steps, String8 step)
{
  Temp scratch = scratch_begin(0, 0);
  String8 line = push_str8f(scratch.arena, "%S\n", step);
  StateCheck(write(steps, line.str, line.size) == (ssize_t)line.size);
  scratch_end(scratch);
}

internal B32
home_press(RD_WindowState *ws, UI_Box *root, char *text)
{
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  { if((b->flags & UI_BoxFlag_DrawText) && str8_match(ui_box_display_string(b), str8_cstring(text), 0)) { state_press(ws, center_2f32(b->rect)); wm_stub_focused = 1; return 1; } }
  return 0;
}

#define HomeWaitFor(cond) FollowWaitFor((rd_state->frame_index += 1, parts = home_parts(ws), (cond)))

// What came may still be moving what is under it.
#define HomePress(part, text) do { for(U64 i_ = 0; i_ < 4; i_ += 1) { state_window_frame(ws); } parts = home_parts(ws); StateCheck(home_press(ws, (part), (text))); } while(0)

// Themes that are the default one with its sidebar in each style.
internal void
home_styles_read(void)
{
  uishell_themes_read();
  WheelhouseThemeFile files[] =
  {
    {rd_setting_text(str8_lit("flat.kdl")), rd_setting_text(str8_lit("theme \"Flat\" based-on=\"Default\" {\n  sidebar \"flat\"\n}\n"))},
    {rd_setting_text(str8_lit("cards.kdl")), rd_setting_text(str8_lit("theme \"Cards\" based-on=\"Default\" {\n  sidebar \"cards\"\n}\n"))},
    {rd_setting_text(str8_lit("floating.kdl")), rd_setting_text(str8_lit("theme \"Floating\" based-on=\"Default\" {\n  sidebar \"floating\"\n}\n"))},
  };
  StateCheck(wheelhouse_theme_files(rd_state->settings, files, ArrayCount(files)).len == 0);
}

internal void
state_home_phase(CmdLine *cmdline, UI_Theme *theme)
{
  Temp scratch = scratch_begin(0, 0);
  Arena *arena = scratch.arena;
  state_pump();
  wm_stub_size = v2f32(1500, 1200);
  RD_WindowState *ws = state_open_window(theme);
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  HomeParts parts = {0};
  rd_state->headless_views = 0;
  rd_state->menu_animation_rate = 1;
  // A switch between workspaces flies on frame time, and takes no clicks.
  rd_state->frame_dt = 1;
  wm_stub_focused = 1;

  //- With no fleet: what can be started here, and how to connect one.
  uishell_cmd("open_home", .window = window->id);
  HomeWaitFor(home_says(parts.start, "a terminal") && home_says(parts.start, "an empty workspace"));
  StateCheck(home_says(parts.waiting, "Connect to your fleet") && home_says(parts.running, "Connect to your fleet"));

  //- Opening it again selects the one there is.
  CFG_ID home = ws->root_controlled_split_selected_workspace_id;
  U64 workspaces = state_workspace_count(window);
  uishell_cmd("new_workspace", .window = window->id);
  state_window_frame(ws);
  StateCheck(ws->root_controlled_split_selected_workspace_id != home);
  uishell_cmd("open_home", .window = window->id);
  state_window_frame(ws);
  StateCheck(ws->root_controlled_split_selected_workspace_id == home && state_workspace_count(window) == workspaces + 1);

  //- A table that is no part of a page waits without saying how tall it is,
  // or it would keep that once it has opened.
  {
    CFG_Node *desk = uishell_new_workspace_in(window, str8_lit("Waits"), str8_zero(), str8_zero());
    RD_Arrangement *a = rd_arrangement_from_panel_owner(arena, uishell_store_owner(desk));
    RD_ViewAddress table = rd_new_view_tab(a, rd_fixture_leaf(uishell_store_owner(desk)).id, str8_lit("table"), str8_lit("flotilla:/tables/convoys?namespace=flotilla"));
    rd_arrangement_set(a);
    for(U64 i = 0; i < 3; i += 1) { state_window_frame(ws); StateCheck(rd_view_state_from_view(table)->fit_height == 0); }
    uishell_cmd("open_home", .window = window->id);
    state_window_frame(ws);
  }

  String8 socket = push_str8f(arena, "%S/flotilla.sock", str8_chop_last_slash(cmd_line_string(cmdline, str8_lit("andamento_socket"))));
  setenv("FLOTILLA_DAEMON_SOCKET", (char *)socket.str, 1);
  pid_t daemon = state_flotillad_start(cmd_line_string(cmdline, str8_lit("fake_flotillad")), socket);
  String8 steps_path = push_str8_copy(arena, cmd_line_string(cmdline, str8_lit("home_steps")));
  int steps = open((char *)steps_path.str, O_RDWR);
  StateCheck(steps >= 0);
  uishell_subscriptions_go_live();
  uishell_cmd("add_flotilla_subscription", .window = window->id, .string = str8_lit("default"));
  state_pump();

  //- What needs attention is first; what is over isn't there.
  HomeWaitFor(home_says(parts.waiting, "Which rope?") && home_says(parts.running, "Rig the mast") && home_says(parts.running, "#41"));
  StateCheck(home_says(parts.running, "Crew stalled") && !home_says(parts.running, "Painted the hull") && !home_says(parts.waiting, "For the cook"));
  {
    String8 running = home_text(arena, parts.running);
    fprintf(stderr, "home running: %.*s\n", str8_varg(running));
    StateCheck(str8_find_needle(running, 0, str8_lit("Stop the leak"), 0) < str8_find_needle(running, 0, str8_lit("Rig the mast"), 0));
  }

  //- A message, a crew and a crew's end each change only their part.
  struct { char *step; B32 waiting; char *comes; char *goes; } changes[] =
  {
    {"{\"step\":\"upsert\",\"table\":\"inbox\",\"row\":{\"address\":\"message:tide\",\"to\":\"person:me\",\"state\":\"waiting\",\"title\":\"A tide table?\",\"kind\":\"question\",\"body\":\"A tide table?\",\"at\":\"2026-07-29T10:00:00Z\"}}", 1, "A tide table?", 0},
    {"{\"step\":\"upsert\",\"table\":\"convoys\",\"row\":{\"metadata.name\":\"sails\",\"metadata.creationTimestamp\":\"2026-12-31T00:00:00Z\",\"spec.project_ref\":\"fleet\",\"spec.title\":\"Mend the sails\",\"status.phase\":\"Active\",\"crew.stalled\":false,\"address\":\"project:fleet/convoy:sails\"}}", 0, "Mend the sails", 0},
    {"{\"step\":\"upsert\",\"table\":\"convoys\",\"row\":{\"metadata.name\":\"sails\",\"metadata.creationTimestamp\":\"2026-12-31T00:00:00Z\",\"spec.project_ref\":\"fleet\",\"spec.title\":\"Mend the sails\",\"status.phase\":\"Landed\",\"crew.stalled\":false,\"address\":\"project:fleet/convoy:sails\"}}", 0, 0, "Mend the sails"},
  };
  for EachElement(i, changes)
  {
    UIShell_DiagPlaces start = uishell_diag_places(arena, parts.start);
    String8 other = home_text(arena, changes[i].waiting ? parts.running : parts.waiting), box = home_text(arena, parts.start);
    home_step(steps, str8_cstring(changes[i].step));
#define HomeChanged (changes[i].waiting ? parts.waiting : parts.running)
    HomeWaitFor((!changes[i].comes || home_says(HomeChanged, changes[i].comes)) && (!changes[i].goes || !home_says(HomeChanged, changes[i].goes)));
    StateCheck(str8_match(home_text(arena, changes[i].waiting ? parts.running : parts.waiting), other, 0));
    StateCheck(str8_match(home_text(arena, parts.start), box, 0));
    StateCheck(uishell_diag_places_moved(start, parts.start, &ui_nil_box, changes[i].step) == 0);
  }

  //- A button runs its owner's verb, and says what the owner answered.
  HomePress(parts.waiting, "Set aside");
  HomeWaitFor(home_says(parts.waiting, "the tide is out"));
  //- One that asks opens under its row.
  HomePress(parts.waiting, "Answer");
  HomeWaitFor(home_says(parts.waiting, "Your answer"));
  state_event(ws, (UI_Event){.kind = UI_EventKind_Press, .slot = UI_EventActionSlot_Cancel, .key = WM_Key_Esc});

  //- Both layouts, wide and narrow, light and dark, each style of sidebar: nothing is cut that has
  // room, and a message that comes moves nothing in the start box.
  CFG_Node *owner = cfg_node_from_id(home);
  char *layouts[] = {"reading", "running"}, *themes[] = {"Default (Dark)", "Default (Light)", "Flat (Dark)", "Cards (Dark)", "Floating (Dark)"};
  U32 styles[] = {WHEELHOUSE_SIDEBAR_BACKGROUND, WHEELHOUSE_SIDEBAR_BACKGROUND, WHEELHOUSE_SIDEBAR_FLAT, WHEELHOUSE_SIDEBAR_CARDS, WHEELHOUSE_SIDEBAR_FLOATING};
  home_styles_read();
  F32 widths[] = {1700, 760};
  U64 came = 0;
  for EachElement(l, layouts) for EachElement(w, widths) for EachElement(t, themes)
  {
    char *where = (char *)push_str8f(arena, "%s, %.0f wide, %s", layouts[l], widths[w], themes[t]).str;
    rd_setting_change(str8_lit("theme"), WHEELHOUSE_CHANGE_TO, str8_cstring(themes[t]));
    uishell_store_choose_layout(owner, str8_cstring(layouts[l]));
    wm_stub_size.x = widths[w];
    for(U64 i = 0; i < 4; i += 1) { state_window_frame(ws); }
    StateCheck(uishell_sidebar_style() == styles[t]);
    parts = home_parts(ws);
    B32 all = !ui_box_is_nil(parts.start) && !ui_box_is_nil(parts.waiting) && !ui_box_is_nil(parts.running);
    if(!all) { fprintf(stderr, "%s: a part is missing\n", where); }
    StateCheck(all);
    if(!all) { continue; }
    StateCheck(l == 0 ? parts.running->rect.y0 >= parts.waiting->rect.y1 && parts.waiting->rect.y0 >= parts.start->rect.y1 :
               parts.running->rect.x1 <= parts.start->rect.x0 && parts.waiting->rect.y0 >= parts.start->rect.y1);
    UI_Box *each[] = {parts.start, parts.waiting, parts.running};
    U64 cut = 0;
    UIShell_Look look = {0};
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12) { look = uishell_look(); }
    for EachElement(i, each) { cut += uishell_diag_labels_cut(&look, each[i], where); }
    UIShell_DiagPlaces start = uishell_diag_places(arena, parts.start), running = uishell_diag_places(arena, parts.running);
    String8 title = push_str8f(arena, "Message %llu?", (unsigned long long)came++);
    home_step(steps, push_str8f(arena, "{\"step\":\"upsert\",\"table\":\"inbox\",\"row\":{\"address\":\"message:tide\",\"to\":\"person:me\",\"state\":\"waiting\",\"title\":\"%S\",\"kind\":\"question\",\"body\":\"\",\"at\":\"2026-07-29T10:00:00Z\"}}", title));
    HomeWaitFor(home_says(parts.waiting, (char *)title.str));
    U64 moved = uishell_diag_places_moved(start, parts.start, &ui_nil_box, where) + uishell_diag_places_moved(running, parts.running, &ui_nil_box, where);
    fprintf(stderr, "home %s: %llu labels cut, %llu boxes moved\n", where, (unsigned long long)cut, (unsigned long long)moved);
    StateCheck(cut == 0 && moved == 0);
  }
  wm_stub_size.x = 1500;

  //- A boundary between parts drags with the pointer, and they keep the sizes
  // they get, in that layout, until it is double clicked or the layout reset.
  uishell_store_choose_layout(owner, str8_lit("reading"));
  for(U64 i = 0; i < 4; i += 1) { state_window_frame(ws); }
  for(U64 way = 0; way < 2; way += 1)
  {
    parts = home_parts(ws);
    F32 began = parts.waiting->rect.y0, fitted = parts.running->rect.y0;
    F32 gap = began - parts.start->rect.y1;
    Vec2F32 at = v2f32(center_2f32(parts.waiting->rect).x, began - gap*0.5f);
    for(U64 step = 0; step < 6; step += 1)
    {
      wm_stub_mouse = v2f32(at.x, at.y - 30.f*Min(step, 4));
      if(step == 0 || step == 5)
      { ui_event_list_push(rd_frame_arena(), &ws->ui_events, &(UI_Event){.kind = step ? UI_EventKind_Release : UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = wm_stub_mouse, .timestamp_us = 10000000*(way+1)}); }
      state_window_frame(ws);
      MemoryZeroStruct(&ws->ui_events);
      parts = home_parts(ws);
      StateCheck(step == 0 || step == 5 || abs_f32(parts.running->rect.y0 - fitted) <= 1);
    }
    for(U64 i = 0; i < 8; i += 1) { state_window_frame(ws); }
    parts = home_parts(ws);
    fprintf(stderr, "home boundary: %.0f to %.0f, below it %.0f to %.0f\n", began, parts.waiting->rect.y0, fitted, parts.running->rect.y0);
    StateCheck(abs_f32(parts.waiting->rect.y0 - (began - 120)) <= 2 && abs_f32(parts.running->rect.y0 - fitted) <= 2);
    // A message coming moves nothing now.
    String8 title = push_str8f(arena, "Sized %llu?", (unsigned long long)way);
    home_step(steps, push_str8f(arena, "{\"step\":\"upsert\",\"table\":\"inbox\",\"row\":{\"address\":\"message:sized%llu\",\"to\":\"person:me\",\"state\":\"waiting\",\"title\":\"%S\",\"kind\":\"question\",\"body\":\"\",\"at\":\"2026-07-29T10:00:00Z\"}}", (unsigned long long)way, title));
    HomeWaitFor(home_says(parts.waiting, (char *)title.str));
    StateCheck(abs_f32(parts.running->rect.y0 - fitted) <= 2);
    // The other layout still fits its parts, and this one comes back sized.
    uishell_store_choose_layout(owner, str8_lit("running"));
    for(U64 i = 0; i < 8; i += 1) { state_window_frame(ws); }
    uishell_store_choose_layout(owner, str8_lit("reading"));
    for(U64 i = 0; i < 8; i += 1) { state_window_frame(ws); }
    parts = home_parts(ws);
    StateCheck(abs_f32(parts.waiting->rect.y0 - (began - 120)) <= 2);
    if(way)
    { uishell_store_reset_layout(owner); }
    else
    {
      // No time passes between the presses: the headless window's double click time is none.
      at.y = parts.waiting->rect.y0 - gap*0.5f;
      wm_stub_mouse = at;
      for(U64 step = 0; step < 4; step += 1)
      {
        ui_event_list_push(rd_frame_arena(), &ws->ui_events, &(UI_Event){.kind = step & 1 ? UI_EventKind_Release : UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = at, .timestamp_us = 15000000});
        state_window_frame(ws);
        MemoryZeroStruct(&ws->ui_events);
      }
    }
    for(U64 i = 0; i < 8; i += 1) { state_window_frame(ws); }
    parts = home_parts(ws);
    StateCheck(abs_f32(parts.waiting->rect.y0 - began) <= 2);
  }

  //- Show all opens the table a part is of.
  workspaces = state_workspace_count(window);
  HomeWaitFor(home_says(parts.running, "Show all 2"));
  HomePress(parts.running, "Show all 2");
  HomeWaitFor(state_workspace_count(window) == workspaces + 1 && ws->root_controlled_split_selected_workspace_id != home);

  close(steps);
  state_flotillad_stop(daemon);
  state_quit(ws);
  scratch_end(scratch);
  fprintf(stderr, "State behaviour (Home): %u failures\n", state_failures);
  abort_self(state_failures ? 1 : 0);
}
