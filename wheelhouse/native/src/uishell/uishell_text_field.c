// The text field a person writes in (rigging-text-field, through the core):
// its keys, its drawing, and the system's text input in it.

internal String8
uishell_text_field_text(UIShell_TextField *t)
{
  return uishell_rt_s8(wh_text_field_text(t->field));
}

// Replaces everything, with no undoing it.
internal void
uishell_text_field_set(UIShell_TextField *t, String8 text)
{
  if(t->field == 0) { t->field = wh_text_field_create(UISHELL_TEXT_FIELD_LIMIT); }
  t->refused = wh_text_field_set_text(t->field, uishell_rt_wt(text)) == WH_TEXT_FIELD_TOO_LONG;
  t->first_line = 0;
}

internal void
uishell_text_field_release(UIShell_TextField *t)
{
  rd_forget_text_input(t);
  wh_text_field_free(t->field);
  MemoryZeroStruct(t);
}

internal void
uishell_text_field_outcome(UIShell_TextField *t, U32 outcome)
{
  if(outcome != WH_TEXT_FIELD_NOTHING) { t->refused = outcome == WH_TEXT_FIELD_TOO_LONG; }
  rd_request_frame();
}

internal void
uishell_text_field_edit(UIShell_TextField *t, WhTextFieldEdit edit)
{
  uishell_text_field_outcome(t, wh_text_field_edit(t->field, uishell_rt_text(), &edit));
}

////////////////////////////////
//~ The system's text input

internal WhTextFieldRange
uishell_text_field_units(Rng1U64 range)
{
  return (WhTextFieldRange){.start = range.min, .len = range.max - range.min};
}

internal Rng1U64
uishell_text_field_range(WhTextFieldRange range)
{
  return range.start == WHEELHOUSE_NONE ? r1u64(max_U64, max_U64) : r1u64(range.start, range.start + range.len);
}

// The window's place its text starts from, as last built.
internal Vec2F32
uishell_text_field_origin(UIShell_TextField *t)
{
  UI_State *saved = ui_state;
  ui_select_state(t->ui);
  Vec2F32 origin = ui_box_from_key(t->key)->rect.p0;
  ui_select_state(saved);
  origin.y -= t->first_line*t->line;
  return origin;
}

internal WM_TextInputState
uishell_text_field_input_state(void *user)
{
  UIShell_TextField *t = (UIShell_TextField *)user;
  WhTextFieldState state = {0};
  wh_text_field_state(t->field, &state);
  return (WM_TextInputState){.count = state.len, .selected = uishell_text_field_range(state.selected), .marked = uishell_text_field_range(state.marked)};
}

internal String8
uishell_text_field_input_text(void *user, Rng1U64 range, Rng1U64 *actual)
{
  UIShell_TextField *t = (UIShell_TextField *)user;
  WhTextFieldRange found = {0};
  String8 text = uishell_rt_s8(wh_text_field_substring(t->field, uishell_text_field_units(range), &found));
  *actual = uishell_text_field_range(found);
  return text;
}

internal Rng2F32
uishell_text_field_input_rect(void *user, Rng1U64 range, Rng1U64 *actual)
{
  UIShell_TextField *t = (UIShell_TextField *)user;
  WhTextFieldRange found = {0};
  WhTextRect rect = {0};
  wh_text_field_rect(t->field, uishell_rt_text(), uishell_text_field_units(range), &rect, &found);
  *actual = uishell_text_field_range(found);
  return shift_2f32(r2f32p(rect.x, rect.y, rect.x + rect.width, rect.y + rect.height), uishell_text_field_origin(t));
}

internal U64
uishell_text_field_input_index_at(void *user, Vec2F32 pos)
{
  UIShell_TextField *t = (UIShell_TextField *)user;
  Vec2F32 at = sub_2f32(pos, uishell_text_field_origin(t));
  return wh_text_field_index_at(t->field, uishell_rt_text(), at.x, at.y);
}

internal void
uishell_text_field_input_insert(void *user, String8 text, Rng1U64 replace)
{
  UIShell_TextField *t = (UIShell_TextField *)user;
  uishell_text_field_outcome(t, wh_text_field_insert(t->field, uishell_rt_wt(text), uishell_text_field_units(replace)));
}

internal void
uishell_text_field_input_mark(void *user, String8 text, Rng1U64 selected, Rng1U64 clause, Rng1U64 replace)
{
  UIShell_TextField *t = (UIShell_TextField *)user;
  uishell_text_field_outcome(t, wh_text_field_mark(t->field, uishell_rt_wt(text), uishell_text_field_units(selected),
                                                   uishell_text_field_units(clause), uishell_text_field_units(replace)));
}

internal void
uishell_text_field_input_finish(void *user)
{
  uishell_text_field_edit((UIShell_TextField *)user, (WhTextFieldEdit){.kind = WH_TEXT_FIELD_FINISH});
}

////////////////////////////////
//~ Its keys

// Does what an event asks of the text; 0 for one that isn't the field's.
internal B32
uishell_text_field_event(UIShell_TextField *t, UI_Event *evt)
{
  WhTextFieldEdit edit = {.kind = WH_TEXT_FIELD_MOVE, .extend = (evt->flags & UI_EventFlag_KeepMark) != 0};
  Vec2S32 delta = evt->delta_2s32;
  B32 forward = delta.x > 0;
  switch(evt->delta_unit)
  {
    default:                        { edit.motion = forward ? WH_TEXT_FIELD_RIGHT      : WH_TEXT_FIELD_LEFT; }break;
    case UI_EventDeltaUnit_Word:    { edit.motion = forward ? WH_TEXT_FIELD_WORD_RIGHT : WH_TEXT_FIELD_WORD_LEFT; }break;
    case UI_EventDeltaUnit_Line:    { edit.motion = forward ? WH_TEXT_FIELD_LINE_END   : WH_TEXT_FIELD_LINE_START; }break;
    case UI_EventDeltaUnit_Page:
    case UI_EventDeltaUnit_Whole:   { edit.motion = forward ? WH_TEXT_FIELD_TEXT_END   : WH_TEXT_FIELD_TEXT_START; }break;
  }
  if(evt->kind == UI_EventKind_Navigate)
  {
    if(delta.y != 0) { edit.motion = delta.y < 0 ? WH_TEXT_FIELD_UP : WH_TEXT_FIELD_DOWN; }
    else if(delta.x == 0) { return 1; }
  }
  else if(evt->kind == UI_EventKind_Text)
  {
    edit.kind = (evt->flags & UI_EventFlag_Paste) ? WH_TEXT_FIELD_PASTE : WH_TEXT_FIELD_TYPE;
    edit.text = uishell_rt_wt(evt->string);
  }
  else if(evt->kind == UI_EventKind_Edit)
  {
    WhTextFieldState state = {0};
    wh_text_field_state(t->field, &state);
    if((evt->flags & UI_EventFlag_Copy) && state.selected.len)
    { wm_set_clipboard_text(uishell_rt_s8(wh_text_field_substring(t->field, state.selected, 0))); }
    if(evt->flags & UI_EventFlag_Undo) { edit.kind = WH_TEXT_FIELD_UNDO; }
    else if(evt->flags & UI_EventFlag_Redo) { edit.kind = WH_TEXT_FIELD_REDO; }
    else if((evt->flags & UI_EventFlag_Delete) && (state.selected.len || delta.x != 0)) { edit.kind = WH_TEXT_FIELD_ERASE; }
    else { return 1; }
  }
  else { return 0; }
  uishell_text_field_edit(t, edit);
  return 1;
}

// As uishell_text_box_keys.
internal UIShell_TextFieldFrame
uishell_text_field_keys(UIShell_Look *l, UIShell_TextField *t, UIShell_TextFieldParams *p)
{
  UIShell_TextFieldFrame f = {.p = *p};
  if(t->field == 0) { uishell_text_field_set(t, str8_zero()); }
  t->ui = ui_state;
  t->key = uishell_text_box_key(p->id);
  t->line = l->line;
  // The box holding its focus isn't built yet: ask last frame's.
  UI_Box *holder = ui_box_from_key(p->focus);
  f.active = (holder->flags & UI_BoxFlag_FocusActive) && !(holder->flags & UI_BoxFlag_FocusActiveDisabled) && ui_key_match(holder->default_nav_focus_active_key, t->key) &&
             !ui_key_match(holder->default_nav_focus_next_active_key, ui_key_zero());
  WhTextFieldShape shape =
  {
    .family = WH_TEXT_FAMILY_MAIN,
    .size = l->size,
    .weight = 400.f,
    .line_height = l->line*72.f/96.f,
    .width = p->width,
    .break_width = floor_f32(l->size*0.4f),
  };
  wh_text_field_frame(t->field, uishell_rt_text(), &shape, &f.text);
  if(f.active)
  {
    // A command's events (Paste, Undo) are for this field alone.
    ui_state->edit_consumer_key = t->key;
    for(UI_Event *evt = 0; ui_next_event(&evt);)
    {
      B32 press = evt->kind == UI_EventKind_Press;
      if(p->page && uishell_tab_step(evt))
      {
        p->page->left = t->key;
        p->page->step = uishell_tab_step(evt);
      }
      else if(press && ((evt->key == WM_Key_Return && (evt->modifiers & WM_Modifier_Shift)) ||
                        (evt->key == WM_Key_J && evt->modifiers == WM_Modifier_Ctrl)))
      {
        uishell_text_field_edit(t, (WhTextFieldEdit){.kind = WH_TEXT_FIELD_TYPE, .text = uishell_rt_wt(str8_lit("\n"))});
      }
      else if(press && (evt->slot == UI_EventActionSlot_Accept || evt->key == WM_Key_Return)) { f.enter = 1; }
      else if(press && (evt->slot == UI_EventActionSlot_Cancel || evt->key == WM_Key_Esc))
      {
        if(!ui_box_is_nil(holder)) { holder->default_nav_focus_next_active_key = ui_key_zero(); }
      }
      else if(!uishell_text_field_event(t, evt)) { continue; }
      ui_eat_event(evt);
      t->moved_us = now_time_us();
    }
    ui_state->edit_consumer_key = ui_key_zero();
    wh_text_field_frame(t->field, uishell_rt_text(), &shape, &f.text);
    ui_register_text_edit_owner(t->key, txt_pt(1, 1 + f.text.caret_offset), txt_pt(1, 1 + f.text.anchor_offset));
    ui_state->edit_owner_undo = f.text.can_undo;
    ui_state->edit_owner_redo = f.text.can_redo;
  }
  if(t->revision != f.text.revision || t->caret != f.text.caret_offset)
  {
    t->revision = f.text.revision;
    t->caret = f.text.caret_offset;
    t->moved_us = now_time_us();
  }
  U64 lines = Max(f.text.layout.line_count, 1), caret_line = Min(f.text.caret.line, lines - 1);
  f.shown = Clamp(1, lines, Max(p->max_lines, 1));
  f.height = f.shown*l->line;
  // Past its most lines it scrolls, keeping the caret's line in sight.
  if(caret_line < t->first_line) { t->first_line = caret_line; }
  if(caret_line >= t->first_line + f.shown) { t->first_line = caret_line + 1 - f.shown; }
  t->first_line = Min(t->first_line, lines - f.shown);
  return f;
}

////////////////////////////////
//~ Its menu

// Asks the system for the menu a right click opens on text, once the window
// has the field for its edits: the commands are the Edit menu's.
internal void
uishell_text_field_menu(UIShell_TextField *t)
{
  RD_WindowState *ws = rd_window_state_from_cfg(cfg_node_from_id(uishell_regs()->window));
  char *names[] = {"cut", "copy", "paste", 0, "select_all"};
  WM_MenuItem items[ArrayCount(names)] = {0};
  for EachElement(i, names)
  {
    if(names[i] == 0) { items[i].kind = WM_MenuItemKind_Separator; continue; }
    String8 name = str8_cstring(names[i]);
    items[i] = (WM_MenuItem){.kind = WM_MenuItemKind_Command, .label = rd_display_from_code_name(name), .command_name = name,
                             .disabled = !uishell_edit_command_enabled(name, ws)};
  }
  WM_Menu menu = {.item_count = ArrayCount(items), .items = items};
  wm_window_open_text_menu(ws->os, &menu, t->menu_at);
}

////////////////////////////////
//~ Its look

typedef struct UIShell_TextFieldDraw UIShell_TextFieldDraw;
struct UIShell_TextFieldDraw
{
  WhTextFieldFrame text;
  U64 first_line, shown;
  F32 line;
  // A label's, from the top of its line.
  F32 baseline;
  Rng2F32 caret;
  Vec4F32 text_color, caret_color;
};

internal UI_BOX_CUSTOM_DRAW(uishell_text_field_draw)
{
  UIShell_TextFieldDraw *d = (UIShell_TextFieldDraw *)user_data;
  Vec2F32 origin = v2f32(box->rect.x0, box->rect.y0 - d->first_line*d->line);
  Vec4F32 select_color = ui_color_from_tags_key_name(box->tags_key, str8_lit("selection"));
  U64 end_line = d->first_line + d->shown;
  for(U64 i = 0; i < d->text.selection_count; i += 1)
  {
    WhTextRect r = d->text.selection[i];
    if(r.line < d->first_line || r.line >= end_line) { continue; }
    F32 y = r.line*d->line;
    dr_rect(shift_2f32(r2f32p(r.x, y + d->line*0.1f, r.x + r.width, y + d->line*0.9f), origin), select_color, 2.f, 0, 1.f);
  }
  WhTextLayout shown = d->text.layout;
  end_line = Min(end_line, shown.line_count);
  if(d->first_line < end_line) DR_ClipScope(intersect_2f32(dr_top_clip(), box->rect))
  {
    WhTextLine *first = &shown.lines[d->first_line], *last = &shown.lines[end_line - 1];
    shown.runs += first->run_start;
    shown.run_count = last->run_start + last->run_count - first->run_start;
    UIShell_RtBucket pages = {0};
    Vec2F32 pen = v2f32(origin.x, floor_f32(box->rect.y0 + d->baseline) - first->baseline);
    FNT_GlyphSynthesis look = FNT_GlyphSynthesis_Label | ((box->text_raster_flags & FNT_RasterFlag_Smooth) ? FNT_GlyphSynthesis_Smoothed : 0);
    if(!uishell_rt_draw_glyphs(&pages, 0, &shown, 0, 0, pen, &d->text_color, look)) { rd_request_frame(); }
    // Half-typed text is underlined, and the part being converted thicker.
    const WhTextRect *under[] = {d->text.marked, d->text.clause};
    U64 under_count[] = {d->text.marked_count, d->text.clause_count};
    for EachElement(k, under) for(U64 i = 0; i < under_count[k]; i += 1)
    {
      WhTextRect r = under[k][i];
      if(r.line < d->first_line || r.line >= end_line) { continue; }
      F32 y = floor_f32(origin.y + (r.line + 0.9f)*d->line);
      dr_rect(r2f32p(origin.x + r.x, y, origin.x + r.x + r.width - 1, y + 1 + k), d->text_color, 0, 0, 0);
    }
  }
  if(d->caret_color.w > 0) { dr_rect(shift_2f32(d->caret, origin), d->caret_color, 0, 0, 0); }
}

// As uishell_text_box_build.
internal void
uishell_text_field_build(UIShell_Look *l, UIShell_TextField *t, UIShell_TextFieldFrame *f, Rng2F32 rect)
{
  UIShell_TextFieldParams *p = &f->p;
  U64 now = now_time_us();
  UI_Box *field = &ui_nil_box;
  UI_Rect(rect) UI_Focus(UI_FocusKind_Null)
  {
    ui_set_next_hover_cursor(WM_Cursor_IBar);
    field = ui_build_box_from_key(UI_BoxFlag_Floating|UI_BoxFlag_Clip|UI_BoxFlag_ClipToRect|UI_BoxFlag_MouseClickable|
                                  UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, t->key);
  }
  if(p->page && !f->active) { uishell_focus_ring(l, field); }
  if(uishell_text_field_text(t).size == 0 && (!f->active || p->page))
  {
    UI_Parent(field) UI_Focus(UI_FocusKind_Null) UI_TextPadding(0) UI_Rect(r2f32p(0, 0, p->width, l->line)) UI_TextColor(l->waiting)
    {
      UI_Box *placeholder = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###%S_text_placeholder", p->id);
      ui_box_equip_display_string(placeholder, p->placeholder);
    }
  }
  UIShell_TextFieldDraw *d = push_array(ui_build_arena(), UIShell_TextFieldDraw, 1);
  d->text = f->text;
  d->first_line = t->first_line;
  d->shown = f->shown;
  d->line = l->line;
  FNT_Metrics metrics = fnt_metrics_from_tag_size(l->font, l->size);
  d->baseline = (l->line + metrics.ascent - metrics.descent)/2; // as ui_box_text_position
  d->text_color = l->text;
  F32 caret_w = ClampBot(1.f, floor_f32(l->size/10.f));
  // Spaces at the end of a full line run on past it.
  F32 caret_x = Clamp(0, f->text.caret.x, p->width - caret_w), caret_y = f->text.caret.line*l->line;
  d->caret = r2f32p(caret_x, caret_y + l->line*0.15f, caret_x + caret_w, caret_y + l->line*0.85f);
  if(f->active)
  {
    U64 since = now - t->moved_us;
    if(since < 500000 || ((since - 500000)/500000) % 2 == 1) { d->caret_color = l->text; }
    rd_request_frame_at(now + 500000 - (since % 500000));
  }
  ui_box_equip_custom_draw(field, uishell_text_field_draw, d);

  UI_Signal sig = ui_signal_from_box(field);
  if(ui_pressed(sig) || (f->active && ui_dragging(sig)))
  {
    Vec2F32 at = sub_2f32(ui_mouse(), field->rect.p0);
    uishell_text_field_edit(t, (WhTextFieldEdit){.kind = WH_TEXT_FIELD_POINT, .extend = !ui_pressed(sig), .x = at.x, .y = at.y + t->first_line*l->line});
    if(ui_pressed(sig))
    {
      t->moved_us = now;
      uishell_cmd("focus_panel");
      if(!f->active)
      {
        ui_set_auto_focus_active_key(t->key);
        ui_kill_action();
        f->active = 1;
      }
    }
  }
  if(ui_right_clicked(sig))
  {
    // Outside the selection it is about the place clicked, as the caret then is.
    U64 at = uishell_text_field_input_index_at(t, ui_mouse());
    Rng1U64 selected = uishell_text_field_input_state(t).selected;
    if(at < selected.min || at >= selected.max)
    {
      Vec2F32 in = sub_2f32(ui_mouse(), field->rect.p0);
      uishell_text_field_edit(t, (WhTextFieldEdit){.kind = WH_TEXT_FIELD_POINT, .x = in.x, .y = in.y + t->first_line*l->line});
    }
    if(!f->active)
    {
      uishell_cmd("focus_panel");
      ui_set_auto_focus_active_key(t->key);
      ui_kill_action();
    }
    t->menu_wanted = 1;
    t->menu_at = ui_mouse();
    rd_request_frame();
  }
  // The edits' state is the last frame's, so not in the click's own.
  else if(t->menu_wanted && f->active)
  {
    t->menu_wanted = 0;
    uishell_text_field_menu(t);
  }
  if(f->active)
  {
    ui_take_text_field_focus();
    rd_state->text_edit_mode = 1;
    WM_TextInput input =
    {
      .user = t,
      .caret = shift_2f32(d->caret, v2f32(field->rect.x0, field->rect.y0 - t->first_line*l->line)),
      .state = uishell_text_field_input_state,
      .text = uishell_text_field_input_text,
      .rect = uishell_text_field_input_rect,
      .index_at = uishell_text_field_input_index_at,
      .insert = uishell_text_field_input_insert,
      .mark = uishell_text_field_input_mark,
      .finish = uishell_text_field_input_finish,
    };
    rd_claim_text_input(&input);
  }
}
