// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// What holds still in the sidebar and what moves (wheelhouse#998): a long
// table section scrolls, a title and its count share a baseline, a header's
// buttons keep their places as it collapses, and a dragged row's insertion
// line goes from gap to gap once each. With --sidebar_screenshots:DIR it
// writes what it checks as PPMs.
#define LayoutCheck(cond, ...) do { if(!(cond)) { fprintf(stderr, "FAIL sidebar layout: " __VA_ARGS__); fprintf(stderr, "\n"); ok = 0; } } while(0)

global String8 uishell_sidebar_layout_screenshots_dir;

internal B32 uishell_diag_screenshot(Rng2F32 rect, UI_Box *root, String8 path);

typedef struct UIShell_LayoutDiag UIShell_LayoutDiag;
struct UIShell_LayoutDiag
{
  RD_WindowState *ws;
  UIShell_ControlledSplit *split;
  CFG_Node *view;
  UIShell_SidebarState *state;
  UI_State *ui;
  UI_Theme *theme;
  UI_AnimationInfo animation;
  String8 section;
  Vec2F32 dim, mouse;
  F32 font_size;
};

internal void
uishell_sidebar_layout_frame(UIShell_LayoutDiag *d, UI_Event *event)
{
  UI_EventNode node = {0};
  UI_EventList events = {0};
  if(event) { node.v = *event; events = (UI_EventList){&node, &node, 1}; }
  UI_IconInfo icons = d->ws->ui->icon_info;
  ui_begin_build(d->ws->os, &events, &icons, d->theme, &d->animation, 1.f/60, 1.f/60);
  ui_state->mouse = d->mouse;
  d->state->managed_cfg_generation = cfg_change_gen(); d->state->managed_dirty = 0;
  UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(d->font_size) UI_TextPadding(3)
  {
    uishell_sidebar_row_lift(d->state);
    UIShell_RegsScope(.window = d->split->owner_cfg->id, .view = rd_view_address_from_cfg(d->view), .panel = rd_panel_from_cfg(d->view))
    { uishell_sidebar_render(r2f32p(0, 0, d->dim.x, d->dim.y), d->split, (UIShell_SidebarRenderParams){UIShell_SidebarRenderMode_SectionPanel, d->section}); }
  }
  uishell_sidebar_drag_finish(d->ws);
  ui_end_build();
}

internal void
uishell_sidebar_layout_frames(UIShell_LayoutDiag *d, U32 count)
{
  for(U32 i = 0; i < count; i += 1) { uishell_sidebar_layout_frame(d, 0); }
}

// Fresh boxes, scrolls and animations.
internal void
uishell_sidebar_layout_fresh(UIShell_LayoutDiag *d, String8 section, Vec2F32 dim)
{
  UI_State *was = d->ui;
  d->ui = ui_state_alloc();
  ui_select_state(d->ui);
  if(was) { ui_state_release(was); }
  d->section = section;
  d->dim = dim;
  d->mouse = v2f32(-100, -100);
}

internal UI_Box *
uishell_sidebar_layout_box(UIShell_LayoutDiag *d, String8 id)
{
  return uishell_sidebar_reorder_box(d->ui->root, id);
}

// A box by its key's string under its section's header, or under its rows.
internal UI_Box *
uishell_sidebar_layout_part(UIShell_LayoutDiag *d, B32 header, String8 id)
{
  UI_Key root = ui_key_from_stringf(ui_key_zero(), "wheelhouse_section_%S", d->section);
  UI_Key under = header ? ui_key_from_stringf(root, "###section_header_%S", d->section) : ui_key_from_stringf(root, "section_body_%S", d->section);
  return ui_box_from_key(ui_key_from_string(under, id));
}

// The first box under `root` that draws `text` and nothing else.
internal UI_Box *
uishell_sidebar_layout_text(UI_Box *root, String8 text)
{
  Temp scratch = scratch_begin(0, 0);
  UI_Box *found = &ui_nil_box;
  for(UI_Box *b = root; !ui_box_is_nil(b) && ui_box_is_nil(found); b = ui_box_rec_df_pre(b, root).next)
  {
    if(!(b->flags & UI_BoxFlag_DrawText)) { continue; }
    if(str8_match(dr_string_from_fstrs(scratch.arena, &b->display_fstrs), text, StringMatchFlag_CaseInsensitive)) { found = b; }
  }
  scratch_end(scratch);
  return found;
}

internal void
uishell_sidebar_layout_collapse(UIShell_LayoutDiag *d, String8 id)
{
  UIShell_SidebarNode node = uishell_sidebar_reorder_node(d->state, id);
  char *error = 0;
  uishell_sidebar_result(d->state, uishell_sidebar_intend(d->state, uishell_sidebar_toggle_intent(node), &error), error);
  uishell_sidebar_refresh(d->state);
}

// Where a header's buttons are, and whether all of each is drawn in `within`.
typedef struct UIShell_LayoutButtons UIShell_LayoutButtons;
struct UIShell_LayoutButtons { Rng2F32 v[5]; U64 found; B32 inside; };

internal UIShell_LayoutButtons
uishell_sidebar_layout_buttons(UIShell_LayoutDiag *d, UI_Key under, char **ids, U64 count)
{
  UIShell_LayoutButtons result = {.inside = 1};
  for(U64 i = 0; i < count; i += 1)
  {
    UI_Box *box = ui_box_from_key(ui_key_from_string(under, str8_cstring(ids[i])));
    if(ui_box_is_nil(box)) { box = uishell_sidebar_layout_box(d, str8_cstring(ids[i])); }
    if(ui_box_is_nil(box)) { continue; }
    result.v[i] = box->rect;
    result.found += 1;
    result.inside &= box->rect.x0 >= 0 && box->rect.x1 <= d->dim.x;
  }
  return result;
}

internal B32
uishell_sidebar_layout_same(UIShell_LayoutButtons *a, UIShell_LayoutButtons *b, U64 count)
{
  B32 same = a->found == count && b->found == count;
  for(U64 i = 0; i < count; i += 1) { same &= MemoryMatchStruct(&a->v[i], &b->v[i]); }
  return same;
}

internal B32
uishell_sidebar_layout_shot(UIShell_LayoutDiag *d, char *name)
{
  Temp scratch = scratch_begin(0, 0);
  B32 ok = uishell_diag_screenshot(r2f32p(0, 0, d->dim.x, d->dim.y), d->ui->root, push_str8f(scratch.arena, "%S/%s.ppm", uishell_sidebar_layout_screenshots_dir, name));
  scratch_end(scratch);
  return ok;
}

// A list longer than its section scrolls to its last row, with no row of its
// own saying there is more, builds the rows in view alone, and rests.
internal B32
uishell_sidebar_layout_inbox(UIShell_LayoutDiag *d)
{
  B32 ok = 1;
  Temp scratch = scratch_begin(0, 0);
  U64 total = uishell_section_table_canned;
  F32 widths[] = {150, 320, 700};
  for EachElement(w, widths)
  {
    uishell_sidebar_layout_fresh(d, str8_lit("inbox"), v2f32(widths[w], 190));
    uishell_sidebar_layout_frames(d, 4);
    UI_Box *more = uishell_sidebar_layout_part(d, 0, str8_lit("###row_slot_more"));
    LayoutCheck(ui_box_is_nil(more), "at %g: a row says how many more there are instead of the list scrolling", widths[w]);
    UI_Box *first = uishell_sidebar_layout_part(d, 0, str8_lit("###row_slot_message:0"));
    F32 row = dim_2f32(first->rect).y, top = first->rect.y0;
    B32 ordered = 1;
    U64 built = 0;
    F32 off = 0;
    for(U32 step = 0; step < 400; step += 1)
    {
      d->mouse = v2f32(widths[w]*0.5f, 120);
      uishell_sidebar_layout_frame(d, &(UI_Event){.kind = UI_EventKind_Scroll, .pos = d->mouse, .delta_2f32 = v2f32(0, 7), .scroll_is_precise = 1});
      uishell_sidebar_layout_frame(d, 0);
      // Every place in view has its row.
      U64 rows = 0;
      F32 shown_top = 1e9f, shown_end = 0;
      for(U64 i = 0; i < total; i += 1)
      {
        UI_Box *slot = uishell_sidebar_layout_part(d, 0, push_str8f(scratch.arena, "###row_slot_message:%I64u", i));
        if(ui_box_is_nil(slot)) { continue; }
        rows += 1;
        shown_top = Min(shown_top, slot->rect.y0);
        shown_end = Max(shown_end, slot->rect.y1);
        off = top + i*row - slot->rect.y0;
      }
      ordered &= shown_top <= top + 0.5f && shown_end >= Min(190.f, top + total*row - off) - 1.f;
      built = Max(built, rows);
    }
    d->mouse = v2f32(-100, -100);
    uishell_sidebar_layout_frames(d, 60);
    UI_Box *last = uishell_sidebar_layout_part(d, 0, push_str8f(scratch.arena, "###row_slot_message:%I64u", total-1));
    LayoutCheck(!ui_box_is_nil(last) && last->rect.y1 <= 190.5f && last->rect.y1 > 190 - row, "at %g: scrolled down, the last row is at the section's foot (ends at %g)", widths[w], last->rect.y1);
    LayoutCheck(ordered, "at %g: a row's place in view is empty while scrolling", widths[w]);
    LayoutCheck(built <= (U64)(190/row) + 4, "at %g: %llu rows are built for a section %g rows high", widths[w], (unsigned long long)built, 190/row);
    U64 requested = rd_state->num_frames_requested;
    rd_state->num_frames_requested = 0;
    uishell_sidebar_layout_frames(d, 3);
    LayoutCheck(rd_state->num_frames_requested == 0, "at %g: a list at rest asks for frames", widths[w]);
    rd_state->num_frames_requested = requested;
  }
  scratch_end(scratch);
  return ok;
}

// The baseline text is drawn on: ui_box_text_position's.
internal B32
uishell_sidebar_layout_baselines(UIShell_LayoutDiag *d)
{
  B32 ok = 1;
  for(F32 size = 9; size <= 24; size += 1)
  {
    d->font_size = size;
    uishell_sidebar_layout_fresh(d, str8_lit("inbox"), v2f32(400, 300));
    uishell_sidebar_layout_frames(d, 3);
    UI_Box *title = uishell_sidebar_layout_text(d->ui->root, str8_lit("inbox")), *count = uishell_sidebar_layout_text(d->ui->root, str8_lit("40"));
    F32 a = ui_box_text_position(title).y, b = ui_box_text_position(count).y;
    LayoutCheck(!ui_box_is_nil(title) && !ui_box_is_nil(count) && a == b, "text %g: a section's title is on %g and its count on %g", size, a, b);
    LayoutCheck(count->display_fruns.dim.x <= dim_2f32(count->rect).x, "text %g: the count is cut off", size);
  }
  d->font_size = 11;
  return ok;
}

// Open and collapsed, hovered, a header's buttons are in the same places.
internal B32
uishell_sidebar_layout_headers(UIShell_LayoutDiag *d)
{
  B32 ok = 1;
  F32 widths[] = {150, 220, 320, 700}, sizes[] = {11, 15};
  char *section_ids[] = {"control_tree_0", "###section_toggle_tree", "section_close"};
  for EachElement(z, sizes) for EachElement(w, widths)
  {
    d->font_size = sizes[z];
    UIShell_LayoutButtons at[2] = {0};
    for(U32 collapsed = 0; collapsed < 2; collapsed += 1)
    {
      uishell_sidebar_section_set_collapsed(d->view, collapsed);
      uishell_sidebar_layout_fresh(d, str8_lit("tree"), v2f32(widths[w], 300));
      d->mouse = v2f32(4, 4);
      uishell_sidebar_layout_frames(d, 40);
      UI_Box *section_header = ui_box_from_key(ui_key_from_stringf(ui_key_from_stringf(ui_key_zero(), "wheelhouse_section_tree"), "###section_header_tree"));
      at[collapsed] = uishell_sidebar_layout_buttons(d, section_header->key, section_ids, ArrayCount(section_ids));
      if(collapsed)
      {
        UI_Box *count = uishell_sidebar_layout_text(section_header, str8_lit("3"));
        LayoutCheck(ui_box_is_nil(count) || count->rect.x1 <= at[1].v[0].x0, "at %g, text %g: a collapsed section's count runs into its buttons", widths[w], sizes[z]);
      }
    }
    uishell_sidebar_section_set_collapsed(d->view, 0);
    LayoutCheck(uishell_sidebar_layout_same(&at[0], &at[1], ArrayCount(section_ids)) && at[0].inside && at[1].inside,
                "at %g, text %g: collapsing a section moves its header's buttons (%llu and %llu found; its toggle from %g to %g)",
                widths[w], sizes[z], (unsigned long long)at[0].found, (unsigned long long)at[1].found, at[0].v[1].x0, at[1].v[1].x0);

    // A project's header, with a short title and a long one.
    char *projects[] = {"p", "long"};
    for EachElement(p, projects)
    {
      Temp scratch = scratch_begin(0, 0);
      String8 key = push_str8_copy(scratch.arena, uishell_sidebar_string(uishell_sidebar_reorder_node(d->state, str8_cstring(projects[p])).key));
      char *ids[] = {(char *)push_str8f(scratch.arena, "###header_add_%S", key).str, (char *)push_str8f(scratch.arena, "###more_%S", key).str, (char *)push_str8f(scratch.arena, "###toggle_%S", key).str};
      uishell_sidebar_layout_fresh(d, str8_lit("tree"), v2f32(widths[w], 460));
      uishell_sidebar_layout_frames(d, 3);
      d->mouse = center_2f32(uishell_sidebar_layout_box(d, push_str8f(scratch.arena, "###entry_%S", key))->rect);
      for(U32 collapsed = 0; collapsed < 2; collapsed += 1)
      {
        if(collapsed) { uishell_sidebar_layout_collapse(d, str8_cstring(projects[p])); }
        uishell_sidebar_layout_frames(d, 40);
        UI_Box *header = uishell_sidebar_layout_box(d, push_str8f(scratch.arena, "###entry_%S", key));
        at[collapsed] = uishell_sidebar_layout_buttons(d, header->key, ids, ArrayCount(ids));
        UI_Box *title = uishell_sidebar_layout_text(header, str8_cstring(p ? "a project with a long name that no sidebar has room for" : "p"));
        UI_Box *count = collapsed ? uishell_sidebar_layout_text(header, str8_cstring(p ? "2" : "3")) : &ui_nil_box;
        if(collapsed)
        {
          LayoutCheck(!ui_box_is_nil(count) && count->rect.x0 >= title->rect.x1 && count->rect.x1 <= at[1].v[0].x0 + 0.5f &&
                      count->display_fruns.dim.x <= dim_2f32(count->rect).x + 0.5f,
                      "at %g, text %g: a collapsed project's count isn't whole between its title and its buttons (%g to %g, buttons from %g)",
                      widths[w], sizes[z], count->rect.x0, count->rect.x1, at[1].v[0].x0);
          LayoutCheck(ui_box_text_position(title).y == ui_box_text_position(count).y, "at %g, text %g: a project's title is on %g and its count on %g",
                      widths[w], sizes[z], ui_box_text_position(title).y, ui_box_text_position(count).y);
        }
      }
      uishell_sidebar_layout_collapse(d, str8_cstring(projects[p]));
      LayoutCheck(uishell_sidebar_layout_same(&at[0], &at[1], ArrayCount(ids)) && at[0].inside && at[1].inside,
                  "at %g, text %g: collapsing project %s moves its header's buttons (%llu and %llu found; ⋯ from %g to %g)", widths[w], sizes[z], projects[p],
                  (unsigned long long)at[0].found, (unsigned long long)at[1].found, at[0].v[1].x0, at[1].v[1].x0);
      scratch_end(scratch);
    }
  }
  d->font_size = 11;
  return ok;
}

// What a frame of a drag shows: the line drawn, the gap claimed and where it
// is, and a refusal.
typedef struct UIShell_LayoutDrag UIShell_LayoutDrag;
struct UIShell_LayoutDrag { F32 mouse, line; U64 gap; B32 shown, refused, claimed; };

internal UIShell_LayoutDrag
uishell_sidebar_layout_drag_frame(UIShell_LayoutDiag *d, F32 y)
{
  d->mouse.y = y;
  uishell_sidebar_layout_frame(d, 0);
  UI_Box *line = ui_box_from_key(ui_key_from_stringf(ui_key_zero(), "sidebar_row_drop_line"));
  UIShell_LayoutDrag at = {.mouse = y, .line = center_2f32(line->rect).y, .shown = !ui_box_is_nil(line)};
  // Its line, or the reason the dragged row carries.
  at.refused = !ui_box_is_nil(ui_box_from_key(ui_key_from_stringf(ui_key_zero(), "sidebar_refused_line"))) || rd_drag_refusal().size;
  at.claimed = d->state->reorder_build != 0;
  if(at.claimed) { at.gap = u64_hash_from_str8(uishell_sidebar_string(d->state->reorder_anchor.id))*2 + (d->state->reorder_after != 0); }
  return at;
}

internal void
uishell_sidebar_layout_drag_start(UIShell_LayoutDiag *d, String8 id)
{
  Temp scratch = scratch_begin(0, 0);
  String8 key = push_str8f(scratch.arena, "###entry_%S", uishell_sidebar_string(uishell_sidebar_reorder_node(d->state, id).key));
  d->mouse = center_2f32(uishell_sidebar_layout_box(d, key)->rect);
  uishell_sidebar_layout_frame(d, 0);
  uishell_sidebar_layout_frame(d, &(UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = d->mouse});
  d->mouse.x += 2*UIShell_DragThresholdPT;
  scratch_end(scratch);
}

internal void
uishell_sidebar_layout_drag_end(UIShell_LayoutDiag *d)
{
  rd_drag_kill(); ui_kill_action();
  uishell_sidebar_drag_clear(d->state);
  d->mouse = v2f32(-100, -100);
  uishell_sidebar_layout_frame(d, &(UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = d->mouse});
  uishell_sidebar_layout_frames(d, 3);
}

// Drags `id` down the whole section and back up, a pixel a frame: each gap is
// claimed once each way, changing at the same places, is the one nearest the
// pointer, and the line slides from one to the next without turning back.
internal B32
uishell_sidebar_layout_drag(UIShell_LayoutDiag *d, String8 id, F32 height)
{
  B32 ok = 1;
  Temp scratch = scratch_begin(0, 0);
  char *name = (char *)push_str8_copy(scratch.arena, id).str;
  uishell_sidebar_layout_fresh(d, str8_lit("tree"), v2f32(320, height));
  uishell_sidebar_layout_frames(d, 3);
  uishell_sidebar_layout_drag_start(d, id);
  F32 start = d->mouse.y;
  uishell_sidebar_layout_frames(d, 3);
  LayoutCheck(rd_drag_is_active(), "%s doesn't drag (pressed at %g)", name, start);

  F32 row = uishell_sidebar_row_height();
  S32 top = (S32)row + 1, bottom = (S32)height - 1;
  U64 count = bottom - top, changes[2] = {0}, returns = 0, both = 0, jumps = 0, turns = 0;
  UIShell_LayoutDrag *seen[2];
  for(U64 pass = 0; pass < 2; pass += 1) { seen[pass] = push_array(scratch.arena, UIShell_LayoutDrag, count); }
  for(F32 y = start; y > top; y -= 4) { uishell_sidebar_layout_drag_frame(d, y); }
  for(U32 i = 0; i < 40; i += 1) { uishell_sidebar_layout_drag_frame(d, (F32)top); }
  for(U64 pass = 0; pass < 2; pass += 1)
  {
    UIShell_LayoutDrag was = {0};
    U64 gaps[64], gap_count = 0;
    for(U64 k = 0; k < count; k += 1)
    {
      U64 i = pass ? count-1-k : k;
      UIShell_LayoutDrag at = seen[pass][i] = uishell_sidebar_layout_drag_frame(d, (F32)(top+(S32)i));
      both += at.shown && at.refused;
      if(at.claimed && !(was.claimed && was.gap == at.gap))
      {
        for(U64 g = 0; g < gap_count; g += 1) { returns += gaps[g] == at.gap; }
        if(gap_count < ArrayCount(gaps)) { gaps[gap_count++] = at.gap; }
        changes[pass] += 1;
        if(was.shown && at.shown && was.claimed) { jumps += abs_f32(at.line-was.line) > row*0.75f; }
      }
      if(was.shown && at.shown) { turns += pass ? at.line > was.line+0.5f : at.line < was.line-0.5f; }
      was = at;
    }
    for(U32 i = 0; i < 40; i += 1) { uishell_sidebar_layout_drag_frame(d, pass ? (F32)top : (F32)bottom); }
  }
  U64 differ = 0;
  for(U64 i = 1; i+1 < count; i += 1)
  {
    // As the last frame's rects place a gap, a boundary may be a pixel off.
    B32 near_boundary = seen[0][i-1].gap != seen[0][i+1].gap || seen[1][i-1].gap != seen[1][i+1].gap;
    differ += !near_boundary && (seen[0][i].gap != seen[1][i].gap || seen[0][i].claimed != seen[1][i].claimed);
  }
  // Held still, the line settles on the gap nearest the pointer.
  F32 *settled = push_array(scratch.arena, F32, count);
  U64 far_off = 0, lines = 0;
  for(U64 i = 0; i < count; i += 6)
  {
    UIShell_LayoutDrag at = {0};
    for(U32 f = 0; f < 30; f += 1) { at = uishell_sidebar_layout_drag_frame(d, (F32)(top+(S32)i)); }
    settled[i] = at.claimed && at.shown ? at.line : -1;
    lines += settled[i] >= 0;
  }
  for(U64 i = 0; i < count; i += 6) for(U64 k = 0; settled[i] >= 0 && k < count; k += 6)
  {
    if(settled[k] >= 0 && abs_f32(settled[k]-(F32)(top+(S32)i)) < abs_f32(settled[i]-(F32)(top+(S32)i)) - 3.f) { far_off += 1; break; }
  }
  uishell_sidebar_layout_drag_end(d);
  fprintf(stderr, "sidebar drag of %s: %llu gaps down, %llu up, lines at %llu of %llu places\n", name,
          (unsigned long long)changes[0], (unsigned long long)changes[1], (unsigned long long)lines, (unsigned long long)(count+5)/6);
  LayoutCheck(changes[0] > 0 && changes[0] == changes[1] && returns == 0, "dragging %s, a gap is claimed again after another (%llu times; %llu gaps down, %llu up)",
              name, (unsigned long long)returns, (unsigned long long)changes[0], (unsigned long long)changes[1]);
  LayoutCheck(differ == 0, "dragging %s, %llu places claim one gap on the way down and another on the way up", name, (unsigned long long)differ);
  LayoutCheck(both == 0, "dragging %s, %llu frames show an insertion line and a refusal at once", name, (unsigned long long)both);
  LayoutCheck(far_off == 0, "dragging %s, at %llu places the line isn't at the gap nearest the pointer", name, (unsigned long long)far_off);
  LayoutCheck(jumps == 0, "dragging %s, the line jumps to a new gap %llu times instead of sliding", name, (unsigned long long)jumps);
  LayoutCheck(turns == 0, "dragging %s, the line goes back against the pointer %llu times", name, (unsigned long long)turns);
  scratch_end(scratch);
  return ok;
}

// A drag that starts in a scrolled list, whose rows out of view had no boxes,
// shows no line over the row's own gaps on any of its first frames.
internal B32
uishell_sidebar_layout_drag_from_culled(UIShell_LayoutDiag *d)
{
  B32 ok = 1;
  Temp scratch = scratch_begin(0, 0);
  uishell_sidebar_layout_fresh(d, str8_lit("tree"), v2f32(320, 90));
  uishell_sidebar_layout_frames(d, 3);
  d->mouse = v2f32(160, 60);
  String8 key = push_str8f(scratch.arena, "###entry_%S", uishell_sidebar_string(uishell_sidebar_reorder_node(d->state, str8_lit("c1")).key));
  for(U32 i = 0; i < 200; i += 1)
  {
    UI_Box *row = uishell_sidebar_layout_box(d, key);
    if(!ui_box_is_nil(row) && row->rect.y0 > 30 && row->rect.y1 < 74) { break; }
    uishell_sidebar_layout_frame(d, &(UI_Event){.kind = UI_EventKind_Scroll, .pos = d->mouse, .delta_2f32 = v2f32(0, 6), .scroll_is_precise = 1});
    uishell_sidebar_layout_frames(d, 12);
  }
  uishell_sidebar_layout_drag_start(d, str8_lit("c1"));
  for(U32 frame = 0; frame < 6; frame += 1)
  {
    UIShell_LayoutDrag at = uishell_sidebar_layout_drag_frame(d, d->mouse.y);
    LayoutCheck(!at.shown, "frame %u of a drag that hasn't left its row shows a line at %g, the pointer at %g", frame, at.line, at.mouse);
  }
  LayoutCheck(rd_drag_is_active(), "c1 doesn't drag (pressed at %g)", d->mouse.y);
  uishell_sidebar_layout_drag_end(d);
  scratch_end(scratch);
  return ok;
}

internal B32
uishell_sidebar_layout_shots(UIShell_LayoutDiag *d)
{
  B32 ok = 1;
  Temp scratch = scratch_begin(0, 0);
  Access *access = access_open();
  UI_Theme *saved = d->theme;
  struct { char *theme; char *name; } themes[] = {{"Default (Dark)", "dark"}, {"Default (Light)", "light"}};
  struct { F32 width; char *name; } widths[] = {{200, "narrow"}, {360, "wide"}};
  for EachElement(t, themes)
  {
    d->theme = rd_theme_from_name_and_colors(scratch.arena, access, str8_cstring(themes[t].theme), (RD_ThemeColorArray){0}, 1);
    for EachElement(w, widths)
    {
#define LayoutShot(what) LayoutCheck(uishell_sidebar_layout_shot(d, (char *)push_str8f(scratch.arena, "%s-%s-%s", what, themes[t].name, widths[w].name).str), "no picture of %s", what)
      uishell_sidebar_layout_fresh(d, str8_lit("inbox"), v2f32(widths[w].width, 190));
      uishell_sidebar_layout_frames(d, 4);
      LayoutShot("inbox-top");
      d->mouse = v2f32(widths[w].width*0.5f, 120);
      for(U32 i = 0; i < 20; i += 1)
      { uishell_sidebar_layout_frame(d, &(UI_Event){.kind = UI_EventKind_Scroll, .pos = d->mouse, .delta_2f32 = v2f32(0, 100), .scroll_is_precise = 1}); }
      uishell_sidebar_layout_frames(d, 60);
      LayoutShot("inbox-scrolled");
      for(U32 collapsed = 0; collapsed < 2; collapsed += 1)
      {
        uishell_sidebar_section_set_collapsed(d->view, collapsed);
        uishell_sidebar_layout_fresh(d, str8_lit("tree"), v2f32(widths[w].width, 60));
        d->mouse = v2f32(4, 4);
        uishell_sidebar_layout_frames(d, 60);
        LayoutShot(collapsed ? "section-collapsed" : "section-open");
      }
      uishell_sidebar_section_set_collapsed(d->view, 0);
      uishell_sidebar_layout_fresh(d, str8_lit("tree"), v2f32(widths[w].width, 400));
      uishell_sidebar_layout_frames(d, 3);
      d->mouse = center_2f32(uishell_sidebar_layout_box(d, push_str8f(scratch.arena, "###entry_%S", uishell_sidebar_string(uishell_sidebar_reorder_node(d->state, str8_lit("p")).key)))->rect);
      uishell_sidebar_layout_frames(d, 60);
      LayoutShot("project-open");
      uishell_sidebar_layout_collapse(d, str8_lit("p"));
      uishell_sidebar_layout_frames(d, 60);
      LayoutShot("project-collapsed");
      uishell_sidebar_layout_collapse(d, str8_lit("p"));
    }
    // The first project dragged down past the others, two pixels a frame.
    uishell_sidebar_layout_fresh(d, str8_lit("tree"), v2f32(360, 400));
    uishell_sidebar_layout_frames(d, 60);
    uishell_sidebar_layout_drag_start(d, str8_lit("long"));
    F32 y = d->mouse.y;
    for(U32 frame = 0; y < 396; frame += 1, y += 2)
    {
      uishell_sidebar_layout_drag_frame(d, y);
      // Close enough together in dark to play back; a few in light.
      U32 every = t == 0 ? 3 : 12;
      if(frame % every) { continue; }
      LayoutCheck(uishell_sidebar_layout_shot(d, (char *)push_str8f(scratch.arena, "drag-%s-%03u", themes[t].name, frame/every).str), "no picture of a drag");
    }
    uishell_sidebar_layout_drag_end(d);
  }
  d->theme = saved;
  access_close(access);
  scratch_end(scratch);
  return ok;
}

internal B32
uishell_sidebar_layout_diagnostics(RD_WindowState *ws, UIShell_ControlledSplit *host_split)
{
  B32 ok = 1;
  Temp scratch = scratch_begin(0, 0);
  UIShell_SidebarState *saved = ws->sidebar;
  UI_State *saved_ui = ui_state;
  UIShell_SidebarState state = {.initialized = 1};
  String8 config = str8_lit(
    "display-variable \"finished\" type=\"bool\" default=true label=\"Finished\" icon=\"F\"\n"
    "region \"inbox\" root-template=\"inbox\" form=\"compact\" table=\"flotilla:/tables/inbox\" opens=\"inbox\" order=0\n"
    "template \"inbox\" slot=\"compact\" node-kind=\"entity\" { field \"label\" source=\"literal\" value=\"Inbox\"; }\n"
    "region \"tree\" root-template=\"title\" placement=\"tree\" order=1\n"
    "template \"title\" slot=\"compact\" node-kind=\"entity\" { field \"label\" source=\"literal\" value=\"Projects\"; control \"display-variable\" variable=\"finished\"; }\n"
    "placement \"tree\" { for \"project\" kind=\"project\" { apply-template \"project\"; }; }\n"
    "template \"project\" { field \"label\" key=\"display.label\"; for \"convoy\" kind=\"convoy\" { match \"flotilla.project\" of=\"project\"; apply-template \"convoy\"; }; }\n"
    "template \"convoy\" { field \"label\" key=\"display.label\"; for \"session\" kind=\"session\" { match \"flotilla.convoy\" of=\"convoy\"; apply-template \"session\"; }; }\n"
    "template \"session\" { field \"label\" key=\"display.label\"; }\n");
  char *error = 0;
  state.core = wheelhouse_create(config.str, config.size, &error);
  ok &= uishell_sidebar_result(&state, state.core != 0, error);
  if(!state.core) { uishell_sidebar_release(&state); scratch_end(scratch); return 0; }
  char *entities[][5] =
  {
    {"project", "p", "p", "p", ""}, {"project", "q", "q", "q", ""}, {"project", "long", "a project with a long name that no sidebar has room for", "long", ""},
    {"convoy", "c1", "c1", "p", "c1"}, {"convoy", "c2", "c2", "p", "c2"}, {"convoy", "c3", "c3", "p", "c3"},
    {"session", "s1", "s1", "", "c1"}, {"session", "s2", "s2", "", "c1"},
    {"convoy", "d1", "d1", "q", "d1"}, {"convoy", "e1", "e1", "long", "e1"}, {"convoy", "e2", "e2", "long", "e2"},
  };
  for EachElement(i, entities)
  {
    String8 patch = push_str8f(scratch.arena,
      "{\"target\":{\"kind\":\"entity\",\"value\":{\"kind\":\"%s\",\"id\":\"%s\"}},\"source_id\":\"layout-test\",\"set\":{"
      "\"display.label\":{\"value\":{\"type\":\"text\",\"value\":\"%s\"}},"
      "\"flotilla.project\":{\"value\":{\"type\":\"text\",\"value\":\"%s\"}},"
      "\"flotilla.convoy\":{\"value\":{\"type\":\"text\",\"value\":\"%s\"}}},\"unset\":[]}",
      entities[i][0], entities[i][1], entities[i][2], entities[i][3], entities[i][4]);
    ok &= wheelhouse_apply_patch_json(state.core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(patch), 0);
  }
  uishell_sidebar_refresh(&state);
  UIShell_ControlledSplit split = *host_split;
  MemoryZeroStruct(&split.inventory);
  ws->sidebar = &state;
  U64 canned = uishell_section_table_canned;
  uishell_section_table_canned = 40;
  UIShell_LayoutDiag diag = {.ws = ws, .split = &split, .state = &state, .theme = ws->theme, .font_size = 11,
    .view = uishell_sidebar_region_view(host_split->owner_cfg, str8_lit("tree")),
    .animation = {.menu_animation_rate = 0.3f, .scroll_animation_rate = 0.5f}};
  // Easing as a window's: a rate a frame of 1/60 s takes.
  F32 saved_rate = rd_state->menu_animation_rate;
  S32 saved_reduce = rd_tab_list_reduce_motion_force;
  rd_state->menu_animation_rate = 0.3f;
  rd_tab_list_reduce_motion_force = 0;

  ok &= uishell_sidebar_layout_inbox(&diag);
  ok &= uishell_sidebar_layout_baselines(&diag);
  ok &= uishell_sidebar_layout_headers(&diag);
  // A project among projects, one with rows under it; rows of one, one with
  // rows of its own; and the last.
  // The last starts in a new window (its builds counted afresh) after a drag
  // that was refused: it doesn't carry that refusal.
  char *dragged[] = {"p", "q", "long", "c1", "c2", "c3", "long"};
  for EachElement(i, dragged) { ok &= uishell_sidebar_layout_drag(&diag, str8_cstring(dragged[i]), 460); }
  ok &= uishell_sidebar_layout_drag_from_culled(&diag);
  if(uishell_sidebar_layout_screenshots_dir.size) { ok &= uishell_sidebar_layout_shots(&diag); }

  rd_state->menu_animation_rate = saved_rate;
  rd_tab_list_reduce_motion_force = saved_reduce;
  uishell_section_table_canned = canned;
  ui_select_state(saved_ui);
  ui_state_release(diag.ui);
  ws->sidebar = saved;
  uishell_sidebar_release(&state);
  scratch_end(scratch);
  fprintf(stderr, "Sidebar layout diagnostics: %s (a long inbox scrolls, title and count baselines, headers' buttons as they collapse, a drag's insertion line)\n", ok ? "passed" : "FAILED");
  return ok;
}
#undef LayoutCheck
#undef LayoutShot
