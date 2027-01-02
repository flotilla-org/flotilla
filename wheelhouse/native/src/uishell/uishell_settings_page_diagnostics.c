// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Settings' pages (docs/design/settings.md, "The pages"), headless, over
// settings of their own. With --settings_page_screenshots:DIR it writes some
// of them as PPMs, light and dark, at a narrow and a wide pane.

typedef struct UIShell_SettingsDiag UIShell_SettingsDiag;
struct UIShell_SettingsDiag
{
  RD_WindowState *ws;
  Vec2F32 dim, mouse;
  UI_AnimationInfo animation;
  UIShell_SettingsPageState view;
  U64 now_us;
};

global String8 uishell_settings_diag_screenshots_dir;
read_only global char *uishell_settings_diag_pages[] = {"theme", "text", "window", "sidebar", "terminal", "keys", "overview", "privacy", "project"};

internal void
uishell_settings_diag_event(UIShell_SettingsDiag *d, UI_Event *event)
{
  Temp scratch = scratch_begin(0, 0);
  UI_EventNode node = {0};
  UI_EventList events = {0};
  if(event)
  {
    node.v = *event;
    node.v.timestamp_us = d->now_us += 10000000;
    events = (UI_EventList){&node, &node, 1};
  }
  String8 theme = push_str8_copy(scratch.arena, rd_user_setting(str8_lit("theme")));
  uishell_theme_follow(theme);
  ui_begin_build(d->ws->os, &events, &d->ws->ui->icon_info, rd_theme_from_name_and_colors(theme, (RD_ThemeColorArray){0}, 1), &d->animation, 1.f/60, 1.f/60);
  ui_state->mouse = d->mouse;
  ui_state->root->fixed_size = d->dim;
  UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12) { uishell_settings_page(&d->view, d->dim, 0); }
  ui_end_build();
  scratch_end(scratch);
}

internal void
uishell_settings_diag_frames(UIShell_SettingsDiag *d, U32 count)
{
  for(U32 i = 0; i < count; i += 1) { uishell_settings_diag_event(d, 0); }
}

// The page `name` as it first opens.
internal void
uishell_settings_diag_open(UIShell_SettingsDiag *d, char *name)
{
  if(d->view.core) { wheelhouse_settings_page_free(d->view.core); }
  if(d->view.arena) { arena_release(d->view.arena); }
  MemoryZeroStruct(&d->view);
  d->view.core = wheelhouse_settings_page_new();
  d->view.arena = arena_alloc();
  wheelhouse_settings_page_open(d->view.core, uishell_sidebar_text(str8_cstring(name)));
  d->mouse = v2f32(-100, -100);
  UI_State *fresh = ui_state_alloc();
  ui_state_release(d->ws->ui);
  d->ws->ui = fresh;
  ui_select_state(fresh);
  uishell_settings_diag_frames(d, 3);
}

internal UI_Box *
uishell_settings_diag_content(void)
{
  // Named after what is open: it is the one part with a fill that scrolls, but for a long menu's edge.
  UI_Box *b = uishell_parts_diag_box(str8_lit("###settings_page"))->first;
  for(UI_BoxFlags is = UI_BoxFlag_ViewScrollY|UI_BoxFlag_DrawBackground; !ui_box_is_nil(b); b = b->next)
  { if((b->flags & is) == is && !(b->flags & UI_BoxFlag_DrawBorder)) { break; } }
  return b;
}

internal void
uishell_settings_diag_press_at(UIShell_SettingsDiag *d, Vec2F32 at, Vec2F32 to)
{
  d->mouse = at;
  uishell_settings_diag_frames(d, 1);
  uishell_settings_diag_event(d, &(UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = at});
  for(U32 i = 1; i <= 4 && !MemoryMatchStruct(&at, &to); i += 1)
  {
    d->mouse = mix_2f32(at, to, i/4.f);
    uishell_settings_diag_frames(d, 1);
  }
  uishell_settings_diag_event(d, &(UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = to});
  d->mouse = v2f32(-100, -100);
  uishell_settings_diag_frames(d, 3);
}

// Scrolls the page until `box` is in it, then clicks it.
internal B32
uishell_settings_diag_click(UIShell_SettingsDiag *d, UI_Box *box)
{
  if(ui_box_is_nil(box)) { return 0; }
  UI_Box *content = uishell_settings_diag_content();
  UI_Key key = box->key;
  B32 inside = 0;
  for(UI_Box *b = box; !ui_box_is_nil(b); b = b->parent) { inside = inside || b == content; }
  if(inside && (box->rect.y1 > content->rect.y1 || box->rect.y0 < content->rect.y0))
  {
    content->view_off.y = content->view_off_target.y = ClampBot(0, floor_f32(content->view_off.y + box->rect.y0 - content->rect.y0 - dim_2f32(content->rect).y/2));
    uishell_settings_diag_frames(d, 2);
  }
  Vec2F32 at = center_2f32(ui_box_from_key(key)->rect);
  uishell_settings_diag_press_at(d, at, at);
  return 1;
}

internal UI_Box *
uishell_settings_diag_part(String8 key, char *part)
{
  Temp scratch = scratch_begin(0, 0);
  String8 id = push_str8f(scratch.arena, "setting_%S_%s", key, part);
  UI_Box *found = uishell_parts_diag_box(push_str8f(scratch.arena, "###%S", id));
  // The ⋯ is built from its key alone.
  if(ui_box_is_nil(found))
  {
    UI_Box *row = uishell_parts_diag_box(push_str8f(scratch.arena, "###setting_%S_row_slot", key));
    found = ui_box_from_key(ui_key_from_string(row->key, id));
  }
  scratch_end(scratch);
  return found;
}

// A row's switch or slider.
internal UI_Box *
uishell_settings_diag_control(String8 key)
{
  Temp scratch = scratch_begin(0, 0);
  UI_Box *slot = uishell_parts_diag_box(push_str8f(scratch.arena, "###setting_%S_slot", key));
  scratch_end(scratch);
  return slot->first;
}

// Chooses `label` in the open menu.
internal B32
uishell_settings_diag_choose(UIShell_SettingsDiag *d, String8 label)
{
  UI_Box *menu = uishell_parts_diag_box(str8_lit("###settings_menu"));
  for(UI_Box *b = menu; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, menu).next)
  { if((b->flags & UI_BoxFlag_DrawText) && str8_match(ui_box_display_string(b), label, 0)) { return uishell_settings_diag_click(d, b->parent); } }
  return 0;
}

internal B32
uishell_settings_diag_says(String8 key, String8 source)
{
  UI_Box *box = uishell_settings_diag_part(key, "source");
  return str8_match(ui_box_is_nil(box) ? str8_zero() : ui_box_display_string(box), source, 0);
}

// Whether what saving a theme said is in sight, and as it ought to be.
internal B32
uishell_settings_diag_said(UIShell_SettingsDiag *d, String8 end, B32 wrong)
{
  UI_Box *said = uishell_parts_diag_box(str8_lit("###settings_said_line_0"));
  Rng2F32 r = said->rect, in = uishell_settings_diag_content()->rect;
  return !ui_box_is_nil(said) && r.y0 >= in.y0 && r.y1 <= in.y1 && d->view.said_wrong == wrong &&
         str8_match(str8_postfix(str8(d->view.said, d->view.said_size), end.size), end, 0);
}

#define SettingsCheck(condition, label) do { if(!(condition)) { fprintf(stderr, "FAIL settings page: %s (line %d)\n", label, __LINE__); failures++; } \
                                             else { fprintf(stderr, "PASS settings page: %s\n", label); } } while(0)

// Every page at `d->dim`: nothing is cut short, and what is opened or changed
// moves nothing else.
internal U32
uishell_settings_diag_every_page(UIShell_SettingsDiag *d, char *look)
{
  U32 failures = 0;
  for EachElement(i, uishell_settings_diag_pages)
  {
    Temp scratch = scratch_begin(0, 0);
    char *where = (char *)push_str8f(scratch.arena, "%s, %s", uishell_settings_diag_pages[i], look).str;
    uishell_settings_diag_open(d, uishell_settings_diag_pages[i]);
    UIShell_Look l = {0};
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12) { l = uishell_look(); }
    U64 cut = uishell_diag_labels_cut(&l, uishell_settings_diag_content(), where);
    UI_Box *tabs = uishell_parts_diag_box(str8_lit("###settings_tabs"));
    if(!ui_box_is_nil(tabs)) { cut += uishell_diag_labels_cut(&l, tabs, where); }
    U64 moved = 0, rows = 0;
    WheelhouseSettingsView shown = {0};
    wheelhouse_settings_page_show(d->view.core, rd_state->settings, rd_setting_held_text, 0, cfg_change_gen(), uishell_sidebar_text(uishell_settings_project()), &shown);
    String8List keys = {0}, switches = {0};
    for(U64 r = 0; r < shown.row_count; r += 1)
    {
      if(shown.rows[r].more_count) { str8_list_push(scratch.arena, &keys, push_str8_copy(scratch.arena, uishell_sidebar_string(shown.rows[r].key))); }
      if(shown.rows[r].kind == WHEELHOUSE_ASK_SWITCH) { str8_list_push(scratch.arena, &switches, push_str8_copy(scratch.arena, uishell_sidebar_string(shown.rows[r].key))); }
    }
    for(String8Node *n = keys.first; n; n = n->next, rows += 1)
    {
      UIShell_DiagPlaces still = uishell_diag_places(scratch.arena, uishell_settings_diag_content());
      uishell_settings_diag_click(d, uishell_settings_diag_part(n->string, "more"));
      if(ui_box_is_nil(uishell_parts_diag_box(str8_lit("###settings_menu")))) { fprintf(stderr, "  %s: \"%.*s\" has no menu\n", where, str8_varg(n->string)); moved += 1; }
      moved += uishell_diag_places_moved(still, uishell_settings_diag_content(), &ui_nil_box, where);
      uishell_settings_diag_event(d, &(UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Esc, .slot = UI_EventActionSlot_Cancel});
      uishell_settings_diag_frames(d, 2);
    }
    for(String8Node *n = switches.first; n; n = n->next)
    {
      UIShell_DiagPlaces still = uishell_diag_places(scratch.arena, uishell_settings_diag_content());
      B32 clicked = uishell_settings_diag_click(d, uishell_settings_diag_control(n->string));
      UI_Box *row = uishell_parts_diag_box(push_str8f(scratch.arena, "###setting_%S_row_slot", n->string));
      if(!clicked || ui_box_is_nil(uishell_settings_diag_part(n->string, "undo_link"))) { fprintf(stderr, "  %s: \"%.*s\" can't be turned\n", where, str8_varg(n->string)); moved += 1; }
      // A theme's own shape decides what the rest look like.
      moved += uishell_diag_places_moved(still, uishell_settings_diag_content(), row, where);
      uishell_settings_diag_click(d, uishell_settings_diag_part(n->string, "undo_link"));
    }
    SettingsCheck(!ui_box_is_nil(uishell_settings_diag_content()) && shown.tab_count == 9 && (rows || str8_match(str8_cstring(uishell_settings_diag_pages[i]), str8_lit("keys"), 0)), where);
    SettingsCheck(cut == 0, "none of its labels are cut");
    SettingsCheck(moved == 0, "opening a menu and turning a switch move nothing else");
    scratch_end(scratch);
  }
  return failures;
}

internal B32
uishell_settings_page_diagnostics(RD_WindowState *ws)
{
  U32 failures = 0;
  UI_State *saved_ui = ui_state, *saved_window_ui = ws->ui;
  WheelhouseSettings *saved_settings = rd_state->settings;
  F32 saved_rate = rd_state->menu_animation_rate;
  rd_state->menu_animation_rate = 1;
  rd_state->settings = wheelhouse_settings_new();
  ws->ui = ui_state_alloc();
  ui_select_state(ws->ui);
  UIShell_SettingsDiag diag = {.ws = ws, .dim = v2f32(1100, 900), .animation = {.scroll_animation_rate = 1}}, *d = &diag;
  String8 theme = str8_lit("theme");
  struct { char *theme; char *name; } looks[] = {{"Default (Dark)", "dark"}, {"Default (Light)", "light"}};
  F32 widths[] = {420, 1100};

  for EachElement(t, looks) for EachElement(w, widths)
  {
    Temp scratch = scratch_begin(0, 0);
    rd_setting_change(theme, WHEELHOUSE_CHANGE_TO, str8_cstring(looks[t].theme));
    d->dim = v2f32(widths[w], 900);
    failures += uishell_settings_diag_every_page(d, (char *)push_str8f(scratch.arena, "%s, %s", looks[t].name, w == 0 ? "narrow" : "wide").str);
    scratch_end(scratch);
  }

  //- A change, its Undo, and one only on this device.
  String8 gap = str8_lit("tab_gap"), from_default = str8_lit("Default"), yours = str8_lit("You"), here = str8_lit("Only on this device");
  uishell_settings_diag_open(d, "sidebar");
  SettingsCheck(uishell_settings_diag_says(gap, from_default) && ui_box_is_nil(uishell_settings_diag_part(gap, "undo_link")), "a setting nobody changed is Default, with nothing to undo");
  F32 before = rd_setting_f32_from_name(gap);
  UI_Box *slider = uishell_settings_diag_control(gap);
  uishell_settings_diag_press_at(d, v2f32(slider->rect.x0 + 12, center_2f32(slider->rect).y), v2f32(slider->rect.x1, center_2f32(slider->rect).y));
  F32 after = rd_setting_f32_from_name(gap);
  SettingsCheck(after > before && uishell_settings_diag_says(gap, yours), "dragging a slider changes it at once, and it is yours");
  uishell_settings_diag_click(d, uishell_settings_diag_part(gap, "undo_link"));
  SettingsCheck(rd_setting_f32_from_name(gap) == before && uishell_settings_diag_says(gap, from_default), "Undo takes back the whole drag");
  uishell_settings_diag_click(d, uishell_settings_diag_part(gap, "more"));
  SettingsCheck(uishell_settings_diag_choose(d, here) && uishell_settings_diag_says(gap, here) && rd_device_setting(rd_user_cfg(), gap).size, "a row's menu keeps it on this device");
  uishell_settings_diag_click(d, uishell_settings_diag_part(gap, "more"));
  SettingsCheck(uishell_settings_diag_choose(d, str8_lit("Same as everywhere")) && uishell_settings_diag_says(gap, from_default) && !rd_device_setting(rd_user_cfg(), gap).size,
                "and makes it the same as everywhere again");

  String8 rail = str8_lit("hover_cards_outside_sidebar");
  uishell_settings_diag_click(d, uishell_settings_diag_control(rail));
  uishell_settings_diag_click(d, uishell_settings_diag_part(rail, "more"));
  SettingsCheck(uishell_settings_diag_choose(d, here) && uishell_settings_diag_says(rail, here) && rd_setting_b32_from_name(rail), "a switch turned here and kept here stays on");
  rd_setting_change(rail, WHEELHOUSE_CHANGE_EVERYWHERE, str8_zero());
  SettingsCheck(!rd_setting_b32_from_name(rail), "and the others never had it");

  //- One of a few values.
  uishell_settings_diag_open(d, "theme");
  uishell_settings_diag_click(d, uishell_settings_diag_part(str8_lit("tab_style"), "chip"));
  SettingsCheck(uishell_settings_diag_choose(d, str8_lit("Underlined")) && str8_match(rd_user_setting(str8_lit("tab_style")), str8_lit("line"), 0), "one of a few values is chosen from a menu");
  uishell_settings_diag_click(d, uishell_settings_diag_part(str8_lit("tab_style"), "more"));
  SettingsCheck(uishell_settings_diag_choose(d, str8_lit("Put back to default")) && uishell_settings_diag_says(str8_lit("tab_style"), str8_lit("From the theme")),
                "it goes back to what the theme has");

  //- A theme, and a color over it.
  {
    WheelhouseSettingsView shown = {0};
    String8 accent = str8_lit("theme_color focus border");
    uishell_settings_diag_click(d, uishell_parts_diag_box(str8_lit("###settings_theme_1")));
    B32 one = !str8_match(rd_user_setting(theme), str8_cstring(looks[1].theme), 0);
    uishell_settings_diag_click(d, uishell_parts_diag_box(str8_lit("###settings_theme_0")));
    SettingsCheck(one || !str8_match(rd_user_setting(theme), str8_cstring(looks[1].theme), 0), "clicking a theme's picture changes the theme");
    uishell_settings_diag_click(d, uishell_settings_diag_part(accent, "swatch"));
    UI_Box *hue = uishell_settings_diag_control(str8_lit("theme_color focus border_Hue"));
    uishell_settings_diag_press_at(d, v2f32(hue->rect.x0 + 40, center_2f32(hue->rect).y), v2f32(hue->rect.x0 + 220, center_2f32(hue->rect).y));
    SettingsCheck(uishell_settings_diag_says(accent, yours), "a color changed is yours, over the theme");
    uishell_settings_diag_click(d, uishell_settings_diag_part(accent, "undo_link"));
    SettingsCheck(uishell_settings_diag_says(accent, str8_lit("From the theme")), "and Undo gives the theme's back");
    uishell_settings_diag_click(d, uishell_settings_diag_part(str8_lit("every_color"), "button"));
    wheelhouse_settings_page_show(d->view.core, rd_state->settings, rd_setting_held_text, 0, cfg_change_gen(), uishell_sidebar_text(uishell_settings_project()), &shown);
    SettingsCheck(shown.row_count > 30, "Every color shows them all");
  }

  //- Saving what is seen as a theme, in a short pane.
  {
    Temp scratch = scratch_begin(0, 0);
    rd_setting_change(theme, WHEELHOUSE_CHANGE_TO, str8_lit("Default (Light)"));
    String8 accent = str8_lit("theme_color focus border"), pink = str8_lit("#ff4fa3ff"), name = str8_lit("Trial pink"), from_theme = str8_lit("From the theme");
    String8 was = push_str8_copy(scratch.arena, rd_user_setting(theme)), base = OS_WINDOWS ? get_process_info()->binary_path : str8_lit("/tmp");
    String8 home = push_str8f(scratch.arena, "%S/wheelhouse-settings-page-%I64u", base, now_time_us());
    String8 *data_path = &get_process_info()->user_program_data_path, saved_data_path = *data_path;
    rd_setting_change(accent, WHEELHOUSE_CHANGE_TO, pink);
    rd_setting_change(UISHELL_TOOL_STRIP_WIDE, WHEELHOUSE_CHANGE_TO, str8_lit("1"));
    d->dim = v2f32(1100, 300);
    uishell_settings_diag_open(d, "theme");
    uishell_settings_diag_click(d, uishell_settings_diag_part(accent, "swatch"));
    uishell_settings_diag_click(d, uishell_parts_diag_box(str8_lit("###setting_theme_color focus border_digits_text_line_0")));
    uishell_settings_diag_click(d, uishell_settings_diag_part(str8_lit("save_theme"), "button"));
    uishell_settings_diag_event(d, &(UI_Event){.kind = UI_EventKind_Text, .string = name});
    uishell_settings_diag_frames(d, 2);
    SettingsCheck(str8_match(uishell_text_box_text(&d->view.name), name, 0) && uishell_settings_diag_says(accent, yours), "Save... takes the keys from a color's digits");

    // A file where the folder's parent ought to be.
    UI_Event enter = {.kind = UI_EventKind_Press, .key = WM_Key_Return, .slot = UI_EventActionSlot_Accept};
    write_data_to_file_path(home, str8_lit("in the way"));
    *data_path = home;
    uishell_themes_read();
    uishell_settings_diag_event(d, &enter);
    uishell_settings_diag_frames(d, 3);
    SettingsCheck(uishell_settings_diag_said(d, str8_lit("couldn't be written."), 1), "what went wrong is in sight");
    SettingsCheck(str8_match(rd_user_setting(theme), was, 0) && uishell_settings_diag_says(accent, yours), "and nothing changed");

    // Neither the folder nor those above it are there.
    delete_file_at_path(home);
    *data_path = push_str8f(scratch.arena, "%S/a/b", home);
    uishell_themes_read();
    String8 file = push_str8f(scratch.arena, "%S/trial_pink.kdl", uishell_theme_files.folder);
    uishell_settings_diag_event(d, &enter);
    uishell_settings_diag_frames(d, 3);
    SettingsCheck(file_path_exists(file) && uishell_settings_diag_said(d, str8_lit("trial_pink.kdl."), 0), "a saved theme's folder is made, and that it is saved is in sight");
    SettingsCheck(str8_match(rd_user_setting(theme), name, 0) && uishell_settings_diag_says(accent, from_theme), "it is the theme, and has what was changed");
    SettingsCheck(rd_setting_b32_from_name(UISHELL_TOOL_STRIP_WIDE) && rd_setting_held(UISHELL_TOOL_STRIP_WIDE).size == 0, "the tool strip is still wide, and by the theme now");
    if(uishell_settings_diag_screenshots_dir.size)
    {
      char *sides[] = {"light", "dark"};
      for EachElement(t, sides)
      {
        if(t == 1)
        {
          rd_setting_change(theme, WHEELHOUSE_CHANGE_TO, str8_lit("Default (Dark)"));
          rd_setting_change(accent, WHEELHOUSE_CHANGE_TO, pink);
          uishell_settings_diag_open(d, "theme");
          uishell_settings_diag_click(d, uishell_settings_diag_part(str8_lit("save_theme"), "button"));
          uishell_settings_diag_event(d, &(UI_Event){.kind = UI_EventKind_Text, .string = str8_lit("Trial pink dark")});
          uishell_settings_diag_event(d, &enter);
        }
        d->dim = v2f32(1100, 900);
        uishell_settings_diag_frames(d, 40);
        UI_Box *content = uishell_settings_diag_content();
        content->view_off.y = content->view_off_target.y = 0;
        uishell_settings_diag_frames(d, 3);
        SettingsCheck(uishell_diag_screenshot(r2f32p(0, 0, d->dim.x, d->dim.y), ui_state->root, push_str8f(scratch.arena, "%S/saved-%s-wide.ppm", uishell_settings_diag_screenshots_dir, sides[t])), "saved");
      }
      rd_setting_change(theme, WHEELHOUSE_CHANGE_UNDO, str8_zero());
      rd_setting_change(accent, WHEELHOUSE_CHANGE_TO, str8_zero());
      delete_file_at_path(push_str8f(scratch.arena, "%S/trial_pink_dark.kdl", uishell_theme_files.folder));
      uishell_themes_read();
      rd_setting_change(theme, WHEELHOUSE_CHANGE_EVERYWHERE, str8_zero());
      rd_setting_change(accent, WHEELHOUSE_CHANGE_TO, pink);
      rd_setting_change(UISHELL_TOOL_STRIP_WIDE, WHEELHOUSE_CHANGE_TO, str8_lit("1"));
      uishell_settings_diag_open(d, "theme");
      rd_setting_choose_saved_theme(name);
      uishell_settings_diag_frames(d, 3);
    }
    uishell_settings_diag_click(d, uishell_settings_diag_part(theme, "undo_link"));
    SettingsCheck(str8_match(rd_user_setting(theme), was, 0) && uishell_settings_diag_says(accent, yours), "one Undo takes back the theme and what moved into it");
    SettingsCheck(rd_setting_held(UISHELL_TOOL_STRIP_WIDE).size != 0, "and the wide tool strip is this device's own again");
    rd_setting_change(UISHELL_TOOL_STRIP_WIDE, WHEELHOUSE_CHANGE_TO, str8_zero());
    SettingsCheck(!rd_setting_b32_from_name(UISHELL_TOOL_STRIP_WIDE), "which the theme before it doesn't make wide");
    rd_setting_change(accent, WHEELHOUSE_CHANGE_TO, str8_zero());
    delete_file_at_path(file);
    for(String8 folder = uishell_theme_files.folder; folder.size >= home.size; folder = str8_chop_last_slash(folder)) { remove((char *)push_str8_copy(scratch.arena, folder).str); }
    *data_path = saved_data_path;
    uishell_themes_read();
    d->dim = v2f32(1100, 900);
    scratch_end(scratch);
  }

  //- A search over every page.
  uishell_settings_diag_open(d, "keys");
  uishell_settings_diag_click(d, uishell_parts_diag_box(str8_lit("###settings_search_text_line_0")));
  uishell_settings_diag_event(d, &(UI_Event){.kind = UI_EventKind_Text, .string = str8_lit("tab")});
  uishell_settings_diag_frames(d, 3);
  SettingsCheck(!ui_box_is_nil(uishell_settings_diag_part(gap, "label")) && !ui_box_is_nil(uishell_settings_diag_part(str8_lit("tab_style"), "label")),
                "a search finds settings on other pages");

  if(uishell_settings_diag_screenshots_dir.size)
  {
    char *shots[] = {"theme", "sidebar", "menu", "search", "color"};
    for EachElement(t, looks) for EachElement(w, widths) for EachElement(s, shots)
    {
      Temp scratch = scratch_begin(0, 0);
      rd_setting_change(theme, WHEELHOUSE_CHANGE_TO, str8_cstring(looks[t].theme));
      rd_setting_change(str8_lit("hover_cards_outside_sidebar"), WHEELHOUSE_CHANGE_TO, str8_zero());
      rd_setting_change(str8_lit("tab_height"), WHEELHOUSE_CHANGE_TO, str8_lit("3.4"));
      rd_setting_change(str8_lit("row_padding"), WHEELHOUSE_CHANGE_ONLY_HERE, str8_zero());
      d->dim = v2f32(widths[w], w == 0 ? 1000 : 900);
      uishell_settings_diag_open(d, s == 0 || s == 4 ? "theme" : "sidebar");
      if(s == 2) { uishell_settings_diag_click(d, uishell_settings_diag_part(str8_lit("tab_height"), "more")); }
      if(s == 3)
      {
        uishell_settings_diag_click(d, uishell_parts_diag_box(str8_lit("###settings_search_text_line_0")));
        uishell_settings_diag_event(d, &(UI_Event){.kind = UI_EventKind_Text, .string = str8_lit("tab")});
      }
      if(s == 4) { uishell_settings_diag_click(d, uishell_settings_diag_part(str8_lit("theme_color focus border"), "swatch")); }
      uishell_settings_diag_frames(d, 40);
      String8 path = push_str8f(scratch.arena, "%S/%s-%s-%s.ppm", uishell_settings_diag_screenshots_dir, shots[s], looks[t].name, w == 0 ? "narrow" : "wide");
      SettingsCheck(uishell_diag_screenshot(r2f32p(0, 0, d->dim.x, d->dim.y), ui_state->root, path), shots[s]);
      scratch_end(scratch);
    }
    rd_setting_change(str8_lit("row_padding"), WHEELHOUSE_CHANGE_EVERYWHERE, str8_zero());
  }

  fprintf(stderr, "settings page diagnostics %s (%u failures)\n", failures == 0 ? "passed" : "failed", failures);
  wheelhouse_settings_page_free(d->view.core);
  arena_release(d->view.arena);
  wheelhouse_settings_free(rd_state->settings);
  rd_state->settings = saved_settings;
  rd_state->menu_animation_rate = saved_rate;
  uishell_theme_follow(rd_user_setting(theme));
  ui_state_release(ws->ui);
  ws->ui = saved_window_ui;
  ui_select_state(saved_ui);
  return failures == 0;
}
#undef SettingsCheck
