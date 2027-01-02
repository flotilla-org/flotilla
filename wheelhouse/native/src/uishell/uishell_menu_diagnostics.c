// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Menus, in the running application, from the window manager's events on
// (docs/adr/0006-chrome-placement-system.md): the keys after the one that
// opens a menu, menus beside menus with keys, pointer and touch, and the
// title in what the buttons leave.

typedef struct UIShell_MenuDiagnostic UIShell_MenuDiagnostic;
struct UIShell_MenuDiagnostic
{
  RD_WindowState *ws;
  Arena *arena;
  RD_PanelAddress panel;
  U64 finger;
  char *look; // the pictures' theme
  U32 failures;
};

global String8 uishell_menu_diag_screenshots_dir;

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
  ui_select_state(d->ws->ui);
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
  // The list has what was last chosen in it: each run starts with nothing.
  UI_Box *list = d->ws->ui->menus[0].root;
  list->default_nav_focus_hot_key = list->default_nav_focus_next_hot_key = ui_key_zero();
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

// The box under `root` built with the name `name`, wherever it is.
internal UI_Box *
uishell_menu_diag_named(UI_Box *root, char *name)
{
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    if(ui_key_match(b->key, ui_key_zero())) { continue; }
    UI_Box *named = ui_box_from_key(ui_key_from_string(b->key, str8_cstring(name)));
    if(!ui_box_is_nil(named)) { return named; }
  }
  return &ui_nil_box;
}

// The item of the menu at `level` that says `text`.
internal UI_Box *
uishell_menu_diag_item(UIShell_MenuDiagnostic *d, U32 level, char *text)
{
  UI_Box *root = d->ws->ui->menus[level].root;
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    if(b == root || !(b->flags & UI_BoxFlag_Clickable)) { continue; }
    String8 words = uishell_menu_diag_words(d, b);
    if(str8_find_needle(words, 0, str8_cstring(text), 0) < words.size) { return b; }
  }
  return &ui_nil_box;
}

internal void
uishell_menu_diag_point(UIShell_MenuDiagnostic *d, Vec2F32 at, U32 frames)
{
  WM_EventList events = {0};
  WM_Event *event = wm_event_list_push_new(d->arena, &events, WM_EventKind_MouseMove);
  event->window = d->ws->os;
  event->pos = at;
  rd_state->frame_replay.inject_pointer = 1;
  rd_state->frame_replay.mouse = at;
  rd_state->frame_replay.wm_events = events;
  uishell_menu_diag_frames(d, frames);
}

internal void
uishell_menu_diag_click(UIShell_MenuDiagnostic *d, Vec2F32 at)
{
  uishell_menu_diag_point(d, at, 2);
  WM_EventKind kinds[] = {WM_EventKind_Press, WM_EventKind_Release};
  for EachElement(i, kinds)
  {
    WM_EventList events = {0};
    WM_Event *event = wm_event_list_push_new(d->arena, &events, kinds[i]);
    event->window = d->ws->os;
    event->key = WM_Key_LeftMouseButton;
    event->pos = at;
    rd_state->frame_replay.wm_events = events;
    uishell_menu_diag_frames(d, 1);
  }
  uishell_menu_diag_frames(d, 3);
}

internal void
uishell_menu_diag_tap(UIShell_MenuDiagnostic *d, Vec2F32 at)
{
  rd_state->frame_replay.inject_pointer = 0;
  WM_TouchPhase phases[] = {WM_TouchPhase_Begin, WM_TouchPhase_End};
  d->finger += 1;
  for EachElement(i, phases)
  {
    WM_EventList events = {0};
    WM_Event *event = wm_event_list_push_new(d->arena, &events, WM_EventKind_Touch);
    event->window = d->ws->os;
    event->touch_phase = phases[i];
    event->finger = d->finger;
    event->pos = at;
    rd_state->frame_replay.wm_events = events;
    uishell_menu_diag_frames(d, 1);
  }
  uishell_menu_diag_frames(d, 4);
}

internal void
uishell_menu_diag_close(UIShell_MenuDiagnostic *d)
{
  for(U32 i = 0; i < UI_MENU_LEVELS+1 && (d->ws->ui->menus[0].open || d->ws->menu_bar_focused); i += 1)
  { uishell_menu_diag_press(d, (WM_Key[]){WM_Key_Esc}, 1, 1, 2); }
}

// Nothing here sizes a window: its person or its window manager does.
internal B32
uishell_menu_diag_resize(UIShell_MenuDiagnostic *d, S32 width, S32 height)
{
#if OS_LINUX
  WM_NativeSurface surface = wm_native_surface(d->ws->os);
  if(surface.kind != WM_NativeSurfaceKind_X11) { return 0; }
  XResizeWindow(surface.x11.display, surface.x11.window, width, height);
  XSync(surface.x11.display, 0);
#elif OS_WINDOWS
  RECT client = {0}, outer = {0};
  HWND hwnd = (HWND)wm_native_surface(d->ws->os).win32.hwnd;
  GetClientRect(hwnd, &client);
  GetWindowRect(hwnd, &outer);
  SetWindowPos(hwnd, 0, 0, 0, width + (outer.right-outer.left) - client.right, height + (outer.bottom-outer.top) - client.bottom, SWP_NOZORDER);
#else
  return 0;
#endif
  for(U32 i = 0; i < 100 && dim_2f32(wm_window_facts(d->ws->os)->client_rect).x != width; i += 1)
  {
    uishell_menu_diag_frames(d, 1);
    sleep_ms(5);
  }
  uishell_menu_diag_frames(d, 6);
  return dim_2f32(wm_window_facts(d->ws->os)->client_rect).x == width;
}

internal void
uishell_menu_diag_picture(UIShell_MenuDiagnostic *d, char *name)
{
  if(uishell_menu_diag_screenshots_dir.size == 0) { return; }
  Vec2F32 dim = dim_2f32(wm_window_facts(d->ws->os)->client_rect);
  String8 path = push_str8f(d->arena, "%S/%s-%s.ppm", uishell_menu_diag_screenshots_dir, name, d->look);
  MenuCheck(uishell_diag_write_bucket(v2s32((S32)dim.x, (S32)dim.y), d->ws->draw_bucket, path), "a picture of %s, %s", name, d->look);
}

// A menu with more in it than the window is tall, whose first items each open
// another like it, from a button at the window's right edge.
internal void
uishell_menu_diag_build(RD_WindowState *ws)
{
  Vec2F32 window = dim_2f32(wm_window_facts(ws->os)->client_rect);
  F32 em = ui_top_font_size();
  U32 counts[] = {60, 6, 4};
  for EachElement(level, counts)
  {
    UI_Key key = ui_key_from_stringf(ui_key_zero(), "diag_menu_%u", (U32)level);
    if(!ui_ctx_menu_is_open(key)) { continue; }
    UI_CtxMenuCompact(key) UI_PrefWidth(ui_em(12.f, 1)) UI_PrefHeight(ui_em(2.25f, 1)) for EachIndex(i, counts[level])
    {
      UI_Signal item = ui_buttonf("Level %u item %u", (U32)level+1, (U32)i+1);
      if(level+1 < ArrayCount(counts) && i == 1) { ui_submenu(item, ui_key_from_stringf(ui_key_zero(), "diag_menu_%u", (U32)level+1), 0); }
    }
  }
  UI_Rect(r2f32p(window.x - em*8, window.y*0.5f, window.x - em, window.y*0.5f + em*2.25f))
  {
    UI_Signal sig = ui_button(str8_lit("Test menu###diag_menu_button"));
    if(ui_pressed(sig)) { ui_ctx_menu_open(ui_key_from_string(ui_key_zero(), str8_lit("diag_menu_0")), sig.box->key, v2f32(0, dim_2f32(sig.box->rect).y)); }
  }
}

internal B32
uishell_menu_diag_beside(UI_Box *parent, UI_Box *menu, B32 left)
{
  return abs_f32(left ? menu->rect.x1 - parent->rect.x0 : menu->rect.x0 - parent->rect.x1) <= 1.f;
}

internal void
uishell_menu_diag_pointer_and_touch(UIShell_MenuDiagnostic *d)
{
  UI_Menu *menus = d->ws->ui->menus;
  UI_Box *button = uishell_menu_diag_named(d->ws->ui->root, "###menu_button");
  Vec2F32 at_button = center_2f32(button->rect);
  MenuCheck(!ui_box_is_nil(button) && button->rect.x1 < 120.f, "the button is in the left corner (%.0f to %.0f)", button->rect.x0, button->rect.x1);

  //- With the pointer: a menu opens beside its entry, and moves nothing.
  UIShell_DiagPlaces still = uishell_diag_places(d->arena, d->ws->ui->root);
  uishell_menu_diag_click(d, at_button);
  MenuCheck(menus[0].open && !menus[1].open, "a click opens the list of menus");
  U64 entries = 0;
  for(UI_Box *b = menus[0].root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, menus[0].root).next) { entries += b != menus[0].root && b->flags & UI_BoxFlag_Clickable; }
  MenuCheck(entries == rd_app_menu_specs().count, "the list has the menus and nothing else: %.*s", str8_varg(uishell_menu_diag_words(d, menus[0].root)));
  UI_Box *edit = uishell_menu_diag_item(d, 0, "Edit");
  uishell_menu_diag_point(d, center_2f32(edit->rect), 3);
  MenuCheck(menus[1].open && uishell_menu_diag_beside(menus[0].root, menus[1].root, 0) &&
            abs_f32(ui_menu_first_item(menus[1].root)->rect.y0 - edit->rect.y0) <= 1.f, "pointing at Edit opens it to the side, level with its entry");
  MenuCheck(uishell_diag_places_moved(still, d->ws->ui->root, menus[0].root, "menus") == 0, "the menus opening moves nothing");
  UI_Box *file = uishell_menu_diag_item(d, 0, "File");
  uishell_menu_diag_point(d, center_2f32(file->rect), 4);
  MenuCheck(menus[1].open && ui_key_match(menus[1].anchor_key, file->key), "pointing at File opens that one in its place");
  uishell_menu_diag_picture(d, "1-button-menu");

  //- On the way to it, over other entries, it stays. The clock is the frames'.
  rd_state->frame_replay.fixed_dt = 0.05f;
  Vec2F32 from = v2f32(file->rect.x1 - 60.f, center_2f32(file->rect).y), to = v2f32(menus[1].root->rect.x0 + 20.f, file->rect.y0 + dim_2f32(file->rect).y*3.5f);
  uishell_menu_diag_point(d, from, 2);
  B32 stayed = 1, over_other = 0;
  for(U32 i = 1; i <= 8; i += 1)
  {
    Vec2F32 at = add_2f32(from, scale_2f32(sub_2f32(to, from), i/8.f));
    uishell_menu_diag_point(d, at, 1);
    over_other |= contains_2f32(edit->rect, at);
    stayed &= menus[1].open && ui_key_match(menus[1].anchor_key, file->key);
  }
  uishell_menu_diag_frames(d, 3);
  MenuCheck(over_other && stayed && ui_key_match(menus[1].anchor_key, file->key), "File stays open as the pointer crosses Edit to reach it");
  uishell_menu_diag_point(d, from, 4);
  for(U32 i = 1; i <= 3; i += 1) { uishell_menu_diag_point(d, add_2f32(from, scale_2f32(sub_2f32(to, from), i/8.f)), 1); }
  Vec2F32 stops = rd_state->frame_replay.mouse;
  uishell_menu_diag_frames(d, 3);
  B32 waits = ui_key_match(menus[1].anchor_key, file->key);
  uishell_menu_diag_frames(d, 6);
  MenuCheck(contains_2f32(edit->rect, stops) && waits && menus[1].open && ui_key_match(menus[1].anchor_key, edit->key),
            "a pointer that stops on Edit on the way gets Edit, after 0.3 s and not before");
  rd_state->frame_replay.fixed_dt = 1.f;

  //- An idle window with menus open builds nothing.
  for(U32 i = 0; i < 20 && rd_state->num_frames_requested; i += 1) { update(); }
  MenuCheck(rd_state->num_frames_requested == 0, "open menus ask for no frames");

  Rng2F32 client = wm_window_facts(d->ws->os)->client_rect;
  uishell_menu_diag_click(d, v2f32(client.x1 - 30.f, client.y1 - 30.f));
  MenuCheck(!menus[0].open && !menus[1].open, "a click elsewhere closes them all");

  //- A tap opens each level, and a second one leaves it.
  uishell_menu_diag_tap(d, at_button);
  B32 list = menus[0].open && !menus[1].open;
  edit = uishell_menu_diag_item(d, 0, "Edit");
  Vec2F32 at_edit = center_2f32(edit->rect);
  uishell_menu_diag_tap(d, at_edit);
  B32 opened = menus[1].open && ui_key_match(menus[1].anchor_key, edit->key);
  uishell_menu_diag_tap(d, at_edit);
  MenuCheck(list, "a tap opens the list");
  MenuCheck(opened, "a tap on Edit opens it");
  MenuCheck(opened && menus[1].open, "and another leaves it open");
  uishell_menu_diag_tap(d, v2f32(client.x1 - 30.f, client.y1 - 30.f));
  MenuCheck(!menus[0].open, "a tap elsewhere closes them");
}

internal void
uishell_menu_diag_edges(UIShell_MenuDiagnostic *d)
{
  UI_Menu *menus = d->ws->ui->menus;
  Rng2F32 client = wm_window_facts(d->ws->os)->client_rect;
  rd_state->frame_replay.build_window = uishell_menu_diag_build;
  uishell_menu_diag_frames(d, 2);
  uishell_menu_diag_click(d, center_2f32(uishell_menu_diag_named(d->ws->ui->root, "###diag_menu_button")->rect));
  MenuCheck(menus[0].open && menus[0].root->rect.y0 >= client.y0 && menus[0].root->rect.y1 <= client.y1 && menus[0].root->rect.x1 <= client.x1, "a menu taller than the window stays in it");
  uishell_menu_diag_point(d, center_2f32(uishell_menu_diag_item(d, 0, "Level 1 item 2")->rect), 4);
  uishell_menu_diag_point(d, center_2f32(uishell_menu_diag_item(d, 1, "Level 2 item 2")->rect), 4);
  MenuCheck(menus[1].open && uishell_menu_diag_beside(menus[0].root, menus[1].root, 1), "with no room on the right, the next opens on the left");
  MenuCheck(menus[2].open && uishell_menu_diag_beside(menus[1].root, menus[2].root, 1), "and the one after goes on that way");
  uishell_menu_diag_picture(d, "2-flipped");
  uishell_menu_diag_press(d, (WM_Key[]){WM_Key_Esc}, 1, 1, 2);
  B32 one = menus[1].open && !menus[2].open;
  uishell_menu_diag_press(d, (WM_Key[]){WM_Key_Esc}, 1, 1, 2);
  MenuCheck(one && menus[0].open && !menus[1].open, "Esc closes one level at a time");

  WM_Key down[40];
  for EachElement(i, down) { down[i] = WM_Key_Down; }
  uishell_menu_diag_press(d, down, ArrayCount(down), 1, 0);
  UI_Box *chosen = ui_box_from_key(menus[0].root->default_nav_focus_hot_key);
  MenuCheck(!ui_box_is_nil(chosen) && chosen->rect.y0 >= menus[0].root->rect.y0 && chosen->rect.y1 <= menus[0].root->rect.y1, "the arrows scroll it to what they choose: %.*s, %.0f to %.0f in %.0f to %.0f",
            str8_varg(uishell_menu_diag_words(d, chosen)), chosen->rect.y0, chosen->rect.y1, menus[0].root->rect.y0, menus[0].root->rect.y1);
  uishell_menu_diag_close(d);
  rd_state->frame_replay.build_window = 0;
  uishell_menu_diag_frames(d, 2);
}

internal void
uishell_menu_diag_title(UIShell_MenuDiagnostic *d)
{
  String8 parts[] = {str8_lit("Wheelhouse"), str8_lit("Everything about the title bar"), str8_lit("Menus that open beside menus"), str8_lit("One button in the corner")};
  String8 last = parts[ArrayCount(parts)-1];
  // Windows makes no window wider than its screen, which CI's is 1024.
  S32 widths[] = {1000, 900, 620};
  rd_state->frame_replay.title_path = (String8Array){.v = parts, .count = ArrayCount(parts)};
  Rng2F32 before = wm_window_facts(d->ws->os)->client_rect;
  for(U32 tabs = 0; tabs < 2; tabs += 1)
  {
    rd_cfg_setting_write(rd_user_cfg(), str8_lit("tabs_in_title_bar"), tabs ? str8_lit("1") : str8_lit("0"));
    U64 said_last = max_U64;
    for EachElement(w, widths)
    {
      if(!uishell_menu_diag_resize(d, widths[w], 700)) { MenuCheck(0, "a window %i wide", widths[w]); continue; }
      UI_Box *title = uishell_menu_diag_named(d->ws->ui->root, "###workspace_path");
      String8 says = ui_box_display_string(title);
      UI_Box *next = tabs ? ui_box_from_key(ui_key_from_string(rd_panel_ui_key(d->panel), str8_lit("tab_bar"))) : uishell_menu_diag_named(d->ws->ui->root, "###toolbar_reveal_workspace");
      B32 ends = str8_match(str8_postfix(says, last.size), last, 0), fits = title->display_fruns.dim.x <= dim_2f32(title->rect).x;
      MenuCheck(!ui_box_is_nil(next) && ends && fits && title->rect.x1 <= next->rect.x0 + 1.f && says.size <= said_last, "at %i%s the title is \"%.*s\", %.0f to %.0f, before %.0f",
                widths[w], tabs ? " with tabs beside it" : "", str8_varg(says), title->rect.x0, title->rect.x1, next->rect.x0);
      said_last = says.size;
      uishell_menu_diag_picture(d, (char *)push_str8f(d->arena, "%s-%i", tabs ? "4-title-and-tabs" : "3-title", widths[w]).str);
    }
  }
  rd_cfg_setting_write(rd_user_cfg(), str8_lit("tabs_in_title_bar"), str8_lit("0"));
  MemoryZeroStruct(&rd_state->frame_replay.title_path);
  uishell_menu_diag_resize(d, (S32)dim_2f32(before).x, (S32)dim_2f32(before).y);
}

// How much brighter or darker the window is at `a` than at `b`, 0 to 1, or
// negative with nothing read.
internal F32
uishell_menu_diag_contrast(UIShell_MenuDiagnostic *d, Vec2F32 a, Vec2F32 b)
{
  Temp scratch = scratch_begin(&d->arena, 1);
  Vec2F32 dim = dim_2f32(wm_window_facts(d->ws->os)->client_rect), at[] = {a, b};
  Vec2S32 size = v2s32((S32)dim.x, (S32)dim.y);
  R_Readback rb = r_pass_list_readback(scratch.arena, size, &d->ws->draw_bucket->passes);
  F32 bright[ArrayCount(at)] = {0};
  B32 read = rb.format == R_Tex2DFormat_BGRA8 && rb.data.size >= (U64)size.x*size.y*4;
  for(U64 i = 0; read && i < ArrayCount(at); i += 1)
  {
    U8 *p = rb.data.str + ((U64)at[i].y*size.x + (U64)at[i].x)*4;
    bright[i] = srgb_from_linear(v3f32((0.2126f*p[2] + 0.7152f*p[1] + 0.0722f*p[0])/255.f, 0, 0)).x;
  }
  scratch_end(scratch);
  return read ? abs_f32(bright[0]-bright[1]) : -1.f;
}

// The entry a menu was opened from stands out from the others, with the
// pointer on it and in its menu, in every theme.
internal void
uishell_menu_diag_marks(UIShell_MenuDiagnostic *d)
{
  UI_Menu *menus = d->ws->ui->menus;
  String8 theme = push_str8_copy(d->arena, rd_user_setting(str8_lit("theme")));
  String8Array themes = uishell_theme_names(d->arena);
  String8List faults = {0};
  for EachIndex(i, themes.count)
  {
    rd_cfg_setting_write(rd_user_cfg(), str8_lit("theme"), themes.v[i]);
    uishell_menu_diag_click(d, center_2f32(uishell_menu_diag_named(d->ws->ui->root, "###menu_button")->rect));
    UI_Box *file = uishell_menu_diag_item(d, 0, "File"), *help = uishell_menu_diag_item(d, 0, "Help");
    // Between the name and the arrow.
    Vec2F32 on_file = v2f32(mix_1f32(file->rect.x0, file->rect.x1, 0.7f), center_2f32(file->rect).y);
    Vec2F32 on_help = v2f32(on_file.x, center_2f32(help->rect).y);
    uishell_menu_diag_point(d, center_2f32(file->rect), 4);
    F32 pointed = uishell_menu_diag_contrast(d, on_file, on_help);
    uishell_menu_diag_point(d, center_2f32(uishell_menu_diag_item(d, 1, "Settings")->rect), 4);
    F32 inside = uishell_menu_diag_contrast(d, on_file, on_help);
    B32 open = menus[1].open && ui_key_match(menus[1].anchor_key, file->key);
    if(!open || pointed < 0.01f || abs_f32(pointed-inside) > 0.01f)
    { str8_list_pushf(d->arena, &faults, " %S%s: %.3f, then %.3f;", themes.v[i], open ? "" : " (closed)", pointed, inside); }
    uishell_menu_diag_close(d);
  }
  rd_cfg_setting_write(rd_user_cfg(), str8_lit("theme"), theme);
  uishell_menu_diag_frames(d, 3);
  MenuCheck(themes.count != 0 && faults.node_count == 0, "an entry stands out as much with the pointer in its menu as on it, in each of %llu themes%.*s",
            (unsigned long long)themes.count, str8_varg(str8_list_join(d->arena, &faults, 0)));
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
  // The edges menus flip at are the window's, wherever it is on the screen.
  rd_cfg_setting_write(rd_user_cfg(), str8_lit("popup_windows"), str8_lit("0"));
  uishell_menu_diag_frames(d, 3);
  CFG_Node *workspace = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
  ws->root_controlled_split_initialized = 1;
  ws->root_controlled_split_selected_workspace_id = workspace->id;
  RD_PanelAddress panel = rd_fixture_leaf(rd_fixture_owner(workspace));
  rd_fixture_view(panel, str8_lit("text"), str8_zero(), 1);
  rd_fixture_view(panel, str8_lit("text"), str8_zero(), 0);
  d->panel = panel;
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

  uishell_menu_diag_close(d);
  uishell_menu_diag_marks(d);
  struct { char *theme, *name; } themes[] = {{"Default (Dark)", "dark"}, {"Default (Light)", "light"}};
  for EachElement(t, themes)
  {
    if(t != 0 && uishell_menu_diag_screenshots_dir.size == 0) { break; }
    d->look = themes[t].name;
    rd_cfg_setting_write(rd_user_cfg(), str8_lit("theme"), str8_cstring(themes[t].theme));
    uishell_menu_diag_frames(d, 3);
    uishell_menu_diag_pointer_and_touch(d);
    uishell_menu_diag_edges(d);
    uishell_menu_diag_title(d);
  }

  rd_state->frame_replay = saved_replay;
  arena_release(d->arena);
  fprintf(stderr, "menus diagnostics %s\n", d->failures ? "failed" : "passed");
  return d->failures == 0;
}
