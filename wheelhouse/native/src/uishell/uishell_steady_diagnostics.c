// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Dragging a divider changes sizes and nothing else (wheelhouse#998). In the
// running application, each divider (anything with a resize cursor) is dragged
// past its limits and back, a pixel at a time at a hand's uneven pace, on
// injected time. Nothing may appear or disappear more than once a way, or
// move while the pointer is still. With --steady_screenshots:DIR it writes a
// sidebar section's drag as PPMs, and where the pointer was.

#define SteadyCheck(pass, ...) do { B32 pass_ = !!(pass); d->failures += !pass_; fprintf(stderr, "%s steady: ", pass_ ? "PASS" : "FAIL"); fprintf(stderr, __VA_ARGS__); fprintf(stderr, "\n"); } while(0)

global String8 uishell_steady_screenshots_dir;

// What a keyed box has done since the drag last turned round.
typedef struct UIShell_SteadyBox UIShell_SteadyBox;
struct UIShell_SteadyBox
{
  UIShell_SteadyBox *next;
  UI_Key key;
  B32 visible;
  U64 frame;     // last seen in
  F32 thickness; // then
  B32 squeezed;  // gone only for want of room, having got thinner until it was
  U32 changes;
  Rng2F32 rect;  // where it was as the pointer stopped
  U64 rect_frame;
  String8 text;
};

typedef struct UIShell_SteadyDiagnostic UIShell_SteadyDiagnostic;
struct UIShell_SteadyDiagnostic
{
  Arena *arena;
  RD_WindowState *ws;
  Vec2F32 mouse;
  U64 event_time_us, frame;
  UIShell_SteadyBox *slots[4096];
  UI_Key divider;
  U32 late_named;
  U32 failures;
};

internal void
uishell_steady_frame(UIShell_SteadyDiagnostic *d, UI_EventKind kind)
{
  UI_EventNode node = {0};
  if(kind != UI_EventKind_Null)
  {
    // Far enough apart that no two are a double click.
    d->event_time_us += 5000000;
    node.v = (UI_Event){.kind = kind, .key = WM_Key_LeftMouseButton, .pos = d->mouse, .timestamp_us = d->event_time_us};
    rd_state->frame_replay.events = (UI_EventList){.first = &node, .last = &node, .count = 1};
  }
  rd_state->frame_replay.mouse = d->mouse;
  rd_request_frame();
  // Unpresented frames are paced, but a wake brings the next at once.
  wm_send_wakeup_event();
  update();
  rd_state->frame_replay.events = (UI_EventList){0};
  d->frame += 1;
}

internal void
uishell_steady_frames(UIShell_SteadyDiagnostic *d, U32 count)
{
  for(U32 i = 0; i < count; i += 1) { uishell_steady_frame(d, UI_EventKind_Null); }
}

// How thick a box is, the thinner way.
internal F32
uishell_steady_thickness(UI_Box *box)
{
  Vec2F32 dim = dim_2f32(box->rect);
  return Min(dim.x, dim.y);
}

// Whether `box` would draw anything, given room. One scrolled out of its view still does.
internal B32
uishell_steady_drawn(UI_Box *box)
{
  UI_BoxFlags draws = UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawText|UI_BoxFlag_DrawSideTop|UI_BoxFlag_DrawSideBottom|
    UI_BoxFlag_DrawSideLeft|UI_BoxFlag_DrawSideRight;
  if(box->custom_draw == 0 && !(box->flags & draws)) { return 0; }
  if(box->custom_draw == 0 && (box->flags & draws) == UI_BoxFlag_DrawText && ui_box_display_string(box).size == 0) { return 0; }
  F32 shown = 1;
  for(UI_Box *b = box; !ui_box_is_nil(b); b = b->parent) { shown *= 1 - b->transparency; }
  return shown > 0.5f;
}

internal B32
uishell_steady_visible(UI_Box *box) { return uishell_steady_drawn(box) && uishell_steady_thickness(box) >= 1; }

// Notes what this frame shows; `held`: the pointer has stopped (1), or has
// long been still (2), or didn't move this frame alone (3). Returns how many
// boxes moved since it stopped.
internal U32
uishell_steady_note(UIShell_SteadyDiagnostic *d, B32 count, U32 held)
{
  U32 moved = 0;
  UI_Box *root = d->ws->ui->root;
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    if(ui_key_match(b->key, ui_key_zero()) || ui_key_match(b->key, d->divider)) { continue; }
    UIShell_SteadyBox **slot = &d->slots[b->key.u64[0]%ArrayCount(d->slots)], *n = *slot;
    while(n && !ui_key_match(n->key, b->key)) { n = n->next; }
    B32 visible = uishell_steady_visible(b);
    if(!n)
    {
      if(!visible) { continue; }
      n = push_array(d->arena, UIShell_SteadyBox, 1);
      n->key = b->key; n->next = *slot; *slot = n;
    }
    // Something getting thinner until nothing is left of it hasn't flickered:
    // a scroll bar's thumb in a section with no height left.
    if(!visible && n->visible && n->thickness <= 2 && uishell_steady_drawn(b)) { n->visible = 0; n->squeezed = 1; }
    if(visible)
    {
      if(count && !n->visible && !(n->squeezed && uishell_steady_thickness(b) <= 2)) { n->changes += 1; }
      n->squeezed = 0;
      n->thickness = uishell_steady_thickness(b);
      if(held == 1) { n->rect = b->rect; n->rect_frame = d->frame; }
      B32 known = held == 2 ? n->rect_frame != 0 : held == 3 && n->rect_frame == d->frame-1;
      if(known && !MemoryMatchStruct(&n->rect, &b->rect))
      {
        moved += 1;
        if(held == 3 && d->late_named < 8)
        {
          d->late_named += 1;
          fprintf(stderr, "  late: \"%.*s\" (%016llx) by %g %g %g %g\n", str8_varg(n->text), (unsigned long long)n->key.u64[0],
                  b->rect.x0-n->rect.x0, b->rect.y0-n->rect.y0, b->rect.x1-n->rect.x1, b->rect.y1-n->rect.y1);
        }
      }
      if(n->text.size == 0) { n->text = push_str8_copy(d->arena, ui_box_display_string(b)); }
      n->frame = d->frame;
      n->visible = 1;
    }
  }
  for EachElement(i, d->slots) for(UIShell_SteadyBox *n = d->slots[i]; n; n = n->next)
  {
    if(n->visible && n->frame != d->frame) { n->visible = 0; n->changes += count; }
  }
  return moved;
}

// How many boxes came or went more than once since the last turn, naming a few.
internal U32
uishell_steady_turn(UIShell_SteadyDiagnostic *d, char *name, char *way)
{
  U32 unsteady = 0;
  for EachElement(i, d->slots) for(UIShell_SteadyBox *n = d->slots[i]; n; n = n->next)
  {
    if(n->changes > 1)
    {
      unsteady += 1;
      if(unsteady <= 8) { fprintf(stderr, "  %s, %s: \"%.*s\" (%016llx) came or went %u times\n", name, way, str8_varg(n->text), (unsigned long long)n->key.u64[0], n->changes); }
    }
    n->changes = 0;
  }
  return unsteady;
}

internal UI_Box *
uishell_steady_box(UIShell_SteadyDiagnostic *d, UI_Key key)
{
  UI_State *saved = ui_state;
  ui_select_state(d->ws->ui);
  UI_Box *box = ui_box_from_key(key);
  ui_select_state(saved);
  return box;
}

// Drags the divider along `axis` from `at` of its thickness, to `reach` either
// side of where it was, and back.
internal void
uishell_steady_drag(UIShell_SteadyDiagnostic *d, char *name, UI_Key key, Axis2 axis, F32 at, F32 reach, B32 shoot)
{
  Temp scratch = scratch_begin(0, 0);
  UI_Box *divider = uishell_steady_box(d, key);
  d->divider = key;
  d->mouse = center_2f32(divider->rect);
  d->mouse.v[axis] = floor_f32(mix_1f32(divider->rect.p0.v[axis], divider->rect.p1.v[axis]-1, at));
  F32 start = d->mouse.v[axis], from = center_2f32(divider->rect).v[axis];
  MemoryZeroArray(d->slots);
  uishell_steady_frames(d, 20);
  uishell_steady_note(d, 0, 0);
  // The press itself hides and shows nothing.
  uishell_steady_frame(d, UI_EventKind_Press);
  uishell_steady_frames(d, 20);
  B32 held = ui_key_match(d->ws->ui->active_box_key[UI_MouseButtonKind_Left], key);
  uishell_steady_note(d, 1, 0);
  U32 pressed = 0;
  for EachElement(i, d->slots) for(UIShell_SteadyBox *n = d->slots[i]; n; n = n->next) { pressed += n->changes; n->changes = 0; }
  F32 to[] = {start+reach, start-reach, start};
  char *ways[] = {"on", "back", "home"};
  U32 unsteady = 0, moved = 0, late = 0, shot = 0;
  d->late_named = 0;
  String8List pointers = {0};
  for EachElement(way, to)
  {
    F32 step = to[way] > d->mouse.v[axis] ? 1 : -1;
    for(U32 i = 0; d->mouse.v[axis] != to[way]; i += 1)
    {
      // A hand's pace: some frames bring no motion.
      if(i%4 != 3) { d->mouse.v[axis] += step; }
      uishell_steady_frame(d, UI_EventKind_Null);
      // What a motion moves, it moves at once: the frame after brings nothing.
      late += uishell_steady_note(d, 1, i%4 == 2 ? 1 : i%4 == 3 ? 3 : 0);
      if(shoot && way == ArrayCount(to)-1 && i < 90)
      {
        String8 path = push_str8f(scratch.arena, "%S/section-%03u.ppm", uishell_steady_screenshots_dir, shot);
        UI_State *saved = ui_state;
        ui_select_state(d->ws->ui);
        uishell_diag_screenshot(r2f32p(0, 0, floor_f32(divider->rect.x1)+4, dim_2f32(wm_client_rect_from_window(d->ws->os)).y), d->ws->ui->root, path);
        ui_select_state(saved);
        str8_list_pushf(scratch.arena, &pointers, "%g %g\n", d->mouse.x, d->mouse.y);
        shot += 1;
      }
      if(i%100 == 99)
      {
        uishell_steady_frames(d, 3);
        uishell_steady_note(d, 1, 1);
        for(U32 f = 0; f < 6; f += 1) { uishell_steady_frame(d, UI_EventKind_Null); moved += uishell_steady_note(d, 1, 2); }
      }
    }
    unsteady += uishell_steady_turn(d, name, ways[way]);
  }
  uishell_steady_frame(d, UI_EventKind_Release);
  d->mouse = v2f32(-10000, -10000);
  uishell_steady_frames(d, 20);
  F32 home = center_2f32(uishell_steady_box(d, key)->rect).v[axis] - from;
  if(shot) { write_data_list_to_file_path(push_str8f(scratch.arena, "%S/pointers.txt", uishell_steady_screenshots_dir), pointers); }
  SteadyCheck(held && pressed == 0 && unsteady == 0 && moved == 0 && late == 0 && abs_f32(home) <= 1, "dragging %s from %.0f%% of its thickness: %s, %u boxes change as it is pressed, %u come and go, %u move under a still pointer, %u a frame late, back within %.1f px",
              name, at*100, held ? "held" : "NOT HELD", pressed, unsteady, moved, late, home);
  scratch_end(scratch);
}

// Drags the divider `by` pixels a frame at a time and lets go: it stays where
// its line showed it. Returns whether that was at the pointer in every frame,
// as it is unless it met a limit.
internal B32
uishell_steady_let_go(UIShell_SteadyDiagnostic *d, char *name, UI_Key key, Axis2 axis, F32 by)
{
  UI_Box *divider = uishell_steady_box(d, key);
  UI_Key line = ui_key_from_stringf(key, "highlight");
  d->mouse = center_2f32(divider->rect);
  uishell_steady_frames(d, 20);
  F32 start = center_2f32(divider->rect).v[axis];
  uishell_steady_frame(d, UI_EventKind_Press);
  F32 off_line = 0, off_after = 0, line_at = start;
  for(U32 i = 0; i < abs_f32(by); i += 1)
  {
    d->mouse.v[axis] += by > 0 ? 1 : -1;
    uishell_steady_frame(d, UI_EventKind_Null);
    UI_Box *shown = uishell_steady_box(d, line);
    F32 held = start + (by > 0 ? 1.f : -1.f)*(i+1);
    if(!ui_box_is_nil(shown)) { line_at = center_2f32(shown->rect).v[axis]; off_line = Max(off_line, abs_f32(center_2f32(shown->rect).v[axis] - held)); }
  }
  uishell_steady_frames(d, 3);
  F32 at = center_2f32(divider->rect).v[axis], moved = at - start;
  uishell_steady_frame(d, UI_EventKind_Release);
  for(U32 i = 0; i < 20; i += 1)
  {
    divider = uishell_steady_box(d, key);
    off_after = Max(off_after, abs_f32(center_2f32(divider->rect).v[axis] - at));
    uishell_steady_frame(d, UI_EventKind_Null);
  }
  d->mouse = v2f32(-10000, -10000);
  uishell_steady_frames(d, 20);
  // Not every divider has a line.
  B32 lined = !ui_box_is_nil(uishell_steady_box(d, line)) || line_at != start;
  SteadyCheck((!lined || abs_f32(line_at-start-moved) <= 1.5f) && off_after <= 1, "%s let go %g px on: its line had moved %g and it %g, and it moves %.1f px once let go",
              name, by, lined ? line_at-start : moved, moved, off_after);
  return off_line <= 2 && abs_f32(moved-by) <= 2;
}

typedef enum UIShell_SteadyKind
{
  UIShell_SteadyKind_Sidebar,
  UIShell_SteadyKind_Sections,
  UIShell_SteadyKind_ToolStrip,
  UIShell_SteadyKind_WorkspaceX,
  UIShell_SteadyKind_WorkspaceY,
  UIShell_SteadyKind_COUNT
}
UIShell_SteadyKind;

read_only global char *uishell_steady_kind_names[] = {"the sidebar's edge", "sidebar sections", "the tool strip", "the workspace across", "the workspace down"};

// The first box under `parent` that shows `text`, within `rect`.
internal UI_Box *
uishell_steady_find(UI_Box *parent, String8 text, Rng2F32 rect)
{
  for(UI_Box *b = parent; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, parent).next)
  { if(str8_match(ui_box_display_string(b), text, 0) && contains_2f32(rect, center_2f32(b->rect)) && uishell_steady_visible(b)) { return b; } }
  return &ui_nil_box;
}

// A sidebar control shown only while its header or row is pointed at keeps its
// press: it stays while it is held, and does what it does on release.
internal void
uishell_steady_control(UIShell_SteadyDiagnostic *d, char *name, String8 text, B32 opens_menu)
{
  Rng2F32 sidebar = d->ws->sidebar->rect;
  B32 hidden = 0;
  UI_Box *control = &ui_nil_box;
  for(F32 y = sidebar.y0; y < sidebar.y1 && ui_box_is_nil(control); y += 8)
  {
    d->mouse = v2f32(-10000, -10000);
    uishell_steady_frames(d, 4);
    hidden = ui_box_is_nil(uishell_steady_find(d->ws->ui->root, text, sidebar));
    d->mouse = v2f32(mix_1f32(sidebar.x0, sidebar.x1, 0.4f), y);
    uishell_steady_frames(d, 4);
    control = uishell_steady_find(d->ws->ui->root, text, sidebar);
  }
  B32 shown = !ui_box_is_nil(control), kept = shown;
  UI_Key key = control->key;
  d->mouse = center_2f32(control->rect);
  uishell_steady_frames(d, 4);
  uishell_steady_frame(d, UI_EventKind_Press);
  for(U32 i = 0; i < 20; i += 1)
  {
    uishell_steady_frame(d, UI_EventKind_Null);
    kept = kept && uishell_steady_visible(uishell_steady_box(d, key)) && ui_key_match(d->ws->ui->active_box_key[UI_MouseButtonKind_Left], key);
  }
  uishell_steady_frame(d, UI_EventKind_Release);
  uishell_steady_frames(d, 4);
  B32 worked = opens_menu ? d->ws->ui->ctx_menu_open : ui_box_is_nil(uishell_steady_box(d, key));
  if(opens_menu)
  {
    UI_State *saved = ui_state;
    ui_select_state(d->ws->ui);
    ui_ctx_menu_close();
    ui_select_state(saved);
  }
  SteadyCheck(hidden && shown && kept && worked, "%s: %s, %s when pointed at, %s through a press, %s on release", name,
              hidden ? "hidden" : "SHOWN ALREADY", shown ? "shown" : "NOT SHOWN", kept ? "kept" : "LOST", worked ? "works" : "DOES NOTHING");
}

// A section carried by its grip keeps the header it was taken by as it was.
internal void
uishell_steady_carry(UIShell_SteadyDiagnostic *d)
{
  Rng2F32 sidebar = d->ws->sidebar->rect;
  UI_Box *grip = &ui_nil_box;
  String8 text = str8_lit("⋮⋮");
  for(F32 y = sidebar.y0; y < sidebar.y1 && ui_box_is_nil(grip); y += 8)
  {
    d->mouse = v2f32(mix_1f32(sidebar.x0, sidebar.x1, 0.4f), y);
    uishell_steady_frames(d, 4);
    grip = uishell_steady_find(d->ws->ui->root, text, sidebar);
  }
  B32 shown = !ui_box_is_nil(grip), kept = shown, carried = 0;
  UI_Key key = grip->key;
  d->mouse = center_2f32(grip->rect);
  uishell_steady_frames(d, 4);
  uishell_steady_frame(d, UI_EventKind_Press);
  for(U32 i = 0; i < 60; i += 1)
  {
    d->mouse.x += 1;
    uishell_steady_frame(d, UI_EventKind_Null);
    carried |= rd_drag_is_active();
    kept = kept && uishell_steady_visible(uishell_steady_box(d, key));
  }
  rd_drag_kill();
  uishell_steady_frame(d, UI_EventKind_Release);
  d->mouse = v2f32(-10000, -10000);
  uishell_steady_frames(d, 20);
  SteadyCheck(shown && carried && kept, "carrying a section by its grip: %s, %s, its header %s", shown ? "found" : "NO GRIP",
              carried ? "carried" : "NOT CARRIED", kept ? "stays as it was" : "LOSES ITS CONTROLS");
}

internal B32
uishell_steady_diagnostics(void)
{
  Arena *arena = arena_alloc();
  UIShell_SteadyDiagnostic *d = push_array(arena, UIShell_SteadyDiagnostic, 1);
  d->arena = arena;
  d->ws = rd_state->first_window_state;
  d->mouse = v2f32(-10000, -10000);
  d->event_time_us = 9000000;
  RD_WindowState *ws = d->ws;
  if(ws == &rd_nil_window_state) { return 0; }
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  rd_state->frame_replay.fixed_dt = 1.f/60;
  rd_state->frame_replay.inject_input = 1;
  rd_state->frame_replay.no_presentation = 1;
  uishell_steady_frames(d, 30);

  // Text small enough that a small screen has room for all of it.
  cfg_node_new_replace(rd_state->cfg, cfg_node_child_from_string_or_alloc(rd_state->cfg, window, str8_lit("font_size")), str8_lit("8"));
  // A panel beside two, one above the other: the first with an open dock, the
  // second with its tabs down its side, one View behind another so the tool
  // strip shows.
  CFG_Node *workspace = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
  ws->root_controlled_split_initialized = 1;
  ws->root_controlled_split_selected_workspace_id = workspace->id;
  RD_PanelAddress left = rd_fixture_leaf(rd_fixture_owner(workspace));
  RD_PanelAddress right = rd_fixture_split(left, Dir2_Right);
  rd_arrangement_present_weight(left, 0.7f);
  rd_arrangement_present_weight(right, 0.3f);
  RD_PanelAddress below = rd_fixture_split(right, Dir2_Down);
  RD_ViewAddress hosting = rd_view_address_from_cfg(rd_fixture_view(left, str8_lit("text"), str8_zero(), 1));
  for(U32 i = 0; i < 4; i += 1) { rd_fixture_view(right, str8_lit("text"), str8_zero(), i == 0); }
  for(U32 i = 0; i < 4; i += 1) { rd_fixture_view(below, str8_lit("text"), str8_zero(), i == 0); }
  UIShell_RegsScope(.window = ws->cfg_id, .panel = below) { uishell_dispatch_tab_command(str8_lit("tab_bar_left")); }
  rd_view_setting_set(hosting, str8_lit("facets"), str8_lit("text conversation"));
  UIShell_RegsScope(.window = ws->cfg_id, .panel = left, .view = hosting, .tab = hosting) { uishell_cmd("toggle_dock"); }
  uishell_steady_frames(d, 60);

  // Every divider there is.
  UI_Key keys[32];
  Axis2 axes[32];
  UIShell_SteadyKind kinds[32];
  U64 count = 0, found[UIShell_SteadyKind_COUNT] = {0};
  F32 sidebar = ws->sidebar->rect.x1, strip = ws->sidebar->strip_rect.x1;
  UI_Box *root = ws->ui->root;
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    if(!(b->flags & UI_BoxFlag_MouseClickable) || (b->hover_cursor != WM_Cursor_LeftRight && b->hover_cursor != WM_Cursor_UpDown)) { continue; }
    Axis2 axis = b->hover_cursor == WM_Cursor_LeftRight ? Axis2_X : Axis2_Y;
    Vec2F32 at = center_2f32(b->rect);
    UIShell_SteadyKind kind = at.x < sidebar-4 ? UIShell_SteadyKind_Sections : at.x < sidebar+4 ? UIShell_SteadyKind_Sidebar :
      at.x < strip ? UIShell_SteadyKind_ToolStrip : axis == Axis2_X ? UIShell_SteadyKind_WorkspaceX : UIShell_SteadyKind_WorkspaceY;
    // The tool strip's are all alike.
    if((kind == UIShell_SteadyKind_ToolStrip && found[kind]) || count == ArrayCount(keys)) { continue; }
    found[kind] += 1;
    keys[count] = b->key; axes[count] = axis; kinds[count++] = kind;
  }
  // Across the workspace: two panels, a dock and its host, a side tab strip
  // and its body.
  SteadyCheck(found[UIShell_SteadyKind_Sidebar] == 1 && found[UIShell_SteadyKind_Sections] >= 2 && found[UIShell_SteadyKind_ToolStrip] == 1 &&
              found[UIShell_SteadyKind_WorkspaceX] >= 3 && found[UIShell_SteadyKind_WorkspaceY] >= 1, "every kind of divider is there (%llu, %llu, %llu, %llu, %llu in a window %g by %g)",
              (unsigned long long)found[0], (unsigned long long)found[1], (unsigned long long)found[2], (unsigned long long)found[3], (unsigned long long)found[4],
              dim_2f32(wm_client_rect_from_window(ws->os)).x, dim_2f32(wm_client_rect_from_window(ws->os)).y);
  for(U64 i = 0; i < count; i += 1)
  {
    String8 name = push_str8f(arena, "%s %llu", uishell_steady_kind_names[kinds[i]], (unsigned long long)i);
    B32 sections = kinds[i] == UIShell_SteadyKind_Sections;
    // Held by its middle, a divider keeps the pointer on the edge of what it
    // moves; by its far edge, inside it.
    for(U32 at = 1; at <= 2; at += 1)
    { uishell_steady_drag(d, (char *)name.str, keys[i], axes[i], at*0.5f, 150, sections && at == 1 && i == 1 && uishell_steady_screenshots_dir.size); }
  }
  // The first of the sidebar's leaves room between it and the next.
  for(U64 i = 0; i < count; i += 1)
  { if(kinds[i] == UIShell_SteadyKind_Sections) { uishell_steady_let_go(d, "making room, sidebar sections", keys[i], axes[i], -60); break; } }
  for(U64 i = 0; i < count; i += 1)
  {
    String8 name = push_str8f(arena, "%s %llu", uishell_steady_kind_names[kinds[i]], (unsigned long long)i);
    U32 followed = 0;
    for(U32 way = 0; way < 4; way += 1) { followed += uishell_steady_let_go(d, (char *)name.str, keys[i], axes[i], way%2 ? 24 : -24); }
    SteadyCheck(followed >= 2, "%s follows the pointer where it has room to (%u of 4 ways)", (char *)name.str, followed);
  }
  // As a View narrows, its open dock narrows with it, never the other way,
  // until there is no room for it.
  {
    U32 jumps = 0;
    F32 em = rd_font_size();
    for(U32 share = 1; share < 20; share += 1)
    {
      for(F32 width = em*24; width < em*60; width += 1)
      {
        F32 step = rd_view_dock_open_width(width+1, share/20.f) - rd_view_dock_open_width(width, share/20.f);
        jumps += step < 0 || step > 1;
      }
    }
    SteadyCheck(jumps == 0, "an open dock follows its View's width (%u jumps)", jumps);
  }
  uishell_steady_carry(d);
  uishell_steady_control(d, "a row's menu", str8_lit("⋯"), 1);
  uishell_steady_control(d, "a section's close button", str8_lit("×"), 0);
  fprintf(stderr, "Steady diagnostics: %s (%u failures)\n", d->failures ? "FAILED" : "passed", d->failures);
  return d->failures == 0;
}
