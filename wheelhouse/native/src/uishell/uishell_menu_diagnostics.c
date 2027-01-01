// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Menus, in the running application, from the window manager's events on
// (docs/adr/0006-chrome-placement-system.md): the keys after the one that
// opens a menu.

typedef struct UIShell_MenuDiagnostic UIShell_MenuDiagnostic;
struct UIShell_MenuDiagnostic
{
  RD_WindowState *ws;
  Arena *arena;
  U32 failures;
};

#define MenuCheck(pass, ...) do { B32 pass_ = (pass); d->failures += !pass_; fprintf(stderr, "%s menus: ", pass_ ? "PASS" : "FAIL"); fprintf(stderr, __VA_ARGS__); fprintf(stderr, "\n"); } while(0)

internal void
uishell_menu_diag_frames(UIShell_MenuDiagnostic *d, U32 count)
{
  for(U32 i = 0; i < count; i += 1)
  {
    // No window manager gives it the keys.
    if(!wm_window_facts(d->ws->os)->focused) { wm_window_focus(d->ws->os); }
    rd_request_frame();
    update();
  }
}

internal void
uishell_menu_diag_key(UIShell_MenuDiagnostic *d, WM_EventList *events, WM_Key key, WM_Modifiers modifiers)
{
  WM_EventKind kinds[] = {WM_EventKind_Press, WM_EventKind_Text, WM_EventKind_Release};
  for EachElement(i, kinds)
  {
    U32 letter = wm_codepoint_from_modifiers_and_key(modifiers, key);
    if(kinds[i] == WM_EventKind_Text && letter == 0) { continue; }
    WM_Event *event = wm_event_list_push_new(d->arena, events, kinds[i]);
    event->window = d->ws->os;
    event->modifiers = modifiers;
    event->timestamp_us = now_time_us();
    if(kinds[i] == WM_EventKind_Text) { event->character = letter; event->source_key = key; }
    else { event->key = key; }
  }
}

// Presses `keys`, a frame's worth at a time: `per_frame` of them in each, and
// `between` more frames after each.
internal void
uishell_menu_diag_press(UIShell_MenuDiagnostic *d, WM_Key *keys, U64 count, U64 per_frame, U32 between)
{
  for(U64 i = 0; i < count; i += per_frame)
  {
    WM_EventList events = {0};
    for(U64 j = i; j < Min(count, i+per_frame); j += 1) { uishell_menu_diag_key(d, &events, keys[j], 0); }
    rd_state->frame_replay.wm_events = events;
    uishell_menu_diag_frames(d, 1+between);
  }
  uishell_menu_diag_frames(d, 6);
}

// The words drawn in `box`.
internal String8
uishell_menu_diag_words(UIShell_MenuDiagnostic *d, UI_Box *box)
{
  String8List words = {0};
  for(UI_Box *b = box; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, box).next)
  { if(b->flags & UI_BoxFlag_DrawText) { str8_list_push(d->arena, &words, ui_box_display_string(b)); } }
  return str8_list_join(d->arena, &words, 0);
}

// What says the sidebar is collapsed, or nil.
internal CFG_Node *
uishell_menu_diag_sidebar(UIShell_MenuDiagnostic *d)
{
  return cfg_node_child_from_string(cfg_node_from_id(d->ws->cfg_id), str8_lit("control_split_collapsed"));
}

// What keys act on: each open menu by its first item, the item chosen in the
// top one, and whether the title bar or the sidebar's toggle changed.
internal String8
uishell_menu_diag_state(UIShell_MenuDiagnostic *d)
{
  UI_State *saved = ui_state;
  ui_select_state(d->ws->ui);
  String8List parts = {0};
  str8_list_pushf(d->arena, &parts, "%s%s", d->ws->menu_bar_focused ? "bar " : "", uishell_menu_diag_sidebar(d) != &cfg_nil_node ? "collapsed " : "");
  for EachElement(i, ui_state->menus)
  {
    UI_Menu *menu = &ui_state->menus[i];
    if(!menu->open) { break; }
    UI_Box *chosen = ui_box_from_key(menu->root->default_nav_focus_hot_key);
    str8_list_pushf(d->arena, &parts, "[%S: %S]", uishell_menu_diag_words(d, ui_menu_first_item(menu->root)), uishell_menu_diag_words(d, chosen));
  }
  ui_select_state(saved);
  return str8_list_join(d->arena, &parts, 0);
}

// Puts the keys on the menus' button with nothing open.
internal void
uishell_menu_diag_to_button(UIShell_MenuDiagnostic *d)
{
  for(U32 i = 0; i < 4 && (d->ws->ui->menus[0].open || d->ws->menu_bar_focused); i += 1)
  { uishell_menu_diag_press(d, (WM_Key[]){WM_Key_Esc}, 1, 1, 2); }
  uishell_menu_diag_press(d, (WM_Key[]){WM_Key_Alt}, 1, 1, 2);
}

// `keys` in one frame, and in frames one after another, do what they do with
// time between them.
internal void
uishell_menu_diag_held(UIShell_MenuDiagnostic *d, char *what, WM_Key *keys, U64 count, B32 restore_sidebar)
{
  String8 state[3] = {0};
  U64 per_frame[] = {1, count, 1};
  U32 between[] = {4, 0, 0};
  for EachElement(i, state)
  {
    uishell_menu_diag_to_button(d);
    uishell_menu_diag_press(d, keys, count, per_frame[i], between[i]);
    state[i] = uishell_menu_diag_state(d);
    if(restore_sidebar) { cfg_node_release(rd_state->cfg, uishell_menu_diag_sidebar(d)); }
  }
  MenuCheck(str8_match(state[0], state[1], 0), "%s, in one frame: %.*s; with time between: %.*s", what, str8_varg(state[1]), str8_varg(state[0]));
  MenuCheck(str8_match(state[0], state[2], 0), "%s, a frame each: %.*s; with time between: %.*s", what, str8_varg(state[2]), str8_varg(state[0]));
}

internal B32
uishell_menu_diagnostics(void)
{
  UIShell_MenuDiagnostic diagnostic = {.ws = rd_state->first_window_state, .arena = arena_alloc()};
  UIShell_MenuDiagnostic *d = &diagnostic;
  RD_WindowState *ws = d->ws;
  if(ws == &rd_nil_window_state) { return 0; }
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  RD_FrameReplay saved_replay = rd_state->frame_replay;
  rd_state->frame_replay.fixed_dt = 1.f;
  uishell_menu_diag_frames(d, 3);
  CFG_Node *workspace = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
  ws->root_controlled_split_initialized = 1;
  ws->root_controlled_split_selected_workspace_id = workspace->id;
  RD_PanelAddress panel = rd_fixture_leaf(rd_fixture_owner(workspace));
  rd_fixture_view(panel, str8_lit("text"), str8_zero(), 1);
  rd_panel_focus_mark(panel);
  uishell_menu_diag_frames(d, 8);

  //- Keys right after the one that opens a menu are that menu's (#6169).
  {
    WM_Key choose[] = {WM_Key_Return, WM_Key_Down, WM_Key_Down, WM_Key_Return};
    uishell_menu_diag_to_button(d);
    uishell_menu_diag_press(d, choose, ArrayCount(choose), 1, 4);
    MenuCheck(ws->ui->menus[1].open && !ws->ui->menus[2].open, "Return, Down, Down and Return open the second menu: %.*s", str8_varg(uishell_menu_diag_state(d)));
    uishell_menu_diag_held(d, "Return, Down, Down, Return", choose, ArrayCount(choose), 0);
    WM_Key deeper[] = {WM_Key_Return, WM_Key_Down, WM_Key_Right, WM_Key_Down, WM_Key_Left, WM_Key_Down};
    uishell_menu_diag_held(d, "into a menu and out of it", deeper, ArrayCount(deeper), 0);
    WM_Key closes[] = {WM_Key_Return, WM_Key_Esc, WM_Key_Return, WM_Key_Down};
    uishell_menu_diag_held(d, "a menu closed at once", closes, ArrayCount(closes), 0);
    WM_Key letter[] = {WM_Key_E, WM_Key_Down};
    uishell_menu_diag_held(d, "a menu's letter, then Down", letter, ArrayCount(letter), 0);
    MenuCheck(ws->ui->menus[1].open, "a menu's letter opens it");
    WM_Key none[] = {WM_Key_Left, WM_Key_Return, WM_Key_Right, WM_Key_Return, WM_Key_Down};
    uishell_menu_diag_held(d, "a Return that opens no menu", none, ArrayCount(none), 1);
  }

  rd_state->frame_replay = saved_replay;
  arena_release(d->arena);
  fprintf(stderr, "menus diagnostics %s\n", d->failures ? "failed" : "passed");
  return d->failures == 0;
}
