// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// What can be done with the item a View follows, at its foot
// (docs/core/sidebar-design/inbox.md): a text box and the verbs that fit
// under it, or one verb's form, which a verb that asks first opens. The verbs and what they ask come from the
// table (wheelhouse_table_acts); none is named here. Under it, in another's
// inbox, is the box that sends them a message (wheelhouse_table_message).

// A button as laid out in rows that end at the right.
struct UIShell_ActPlace
{
  String8 label;
  Rng2F32 rect;
};

// Ends `count` buttons at `x1`, in as many rows as they need from `*y`,
// which it moves past.
internal void
uishell_acts_place(UIShell_Look *l, UIShell_ActPlace *places, U64 count, F32 x0, F32 x1, F32 *y)
{
  for(U64 first = 0; first < count;)
  {
    F32 w = 0;
    U64 end = first;
    for(; end < count; end += 1)
    {
      F32 one = uishell_button_width(l, places[end].label) + (end > first ? l->space_xs : 0);
      if(end > first && w + one > x1 - x0) { break; }
      w += one;
    }
    F32 x = x1 - w;
    for(U64 i = first; i < end; i += 1)
    {
      F32 one = uishell_button_width(l, places[i].label);
      places[i].rect = r2f32p(Max(x, x0), *y, Min(x + one, x1), *y + l->control_h);
      x += one + l->space_xs;
    }
    *y += l->control_h + (end < count ? l->space_xs : 0);
    first = end;
  }
}

internal String8
uishell_acts_draft_key(Arena *arena, String8 item, const WheelhouseAct *act, U64 field)
{
  return act ? push_str8f(arena, "%S\n%S\n%S", item, uishell_sidebar_string(act->verb), uishell_sidebar_string(act->fields[field].name)) : item;
}

internal void
uishell_acts_draft_set(WheelhouseCore *core, String8 key, String8 text)
{
  wheelhouse_draft_set(core, uishell_sidebar_text(key), uishell_sidebar_text(text), 0);
}

internal void
uishell_acts_say(UIShell_ActsState *s, char *error)
{
  String8 text = str8_cstring(error ? error : "");
  s->error_size = Min(text.size, sizeof(s->error));
  MemoryCopy(s->error, text.str, s->error_size);
  if(error) { wheelhouse_string_free(error); }
}

// Opens `act`'s form, or with none goes back to the box, with what was typed
// for `item` before.
internal void
uishell_acts_open(UIShell_ActsState *s, WheelhouseCore *core, String8 item, const WheelhouseAct *act)
{
  Temp scratch = scratch_begin(0, 0);
  U64 count = act ? act->fields_len : 1;
  if(count > s->box_cap)
  {
    s->box_cap = count;
    s->boxes = push_array(rd_state->arena, UIShell_TextBox, count);
  }
  s->form = act ? u64_hash_from_str8(uishell_sidebar_string(act->verb)) : 0;
  s->more = 0;
  s->error_size = 0;
  for(U64 i = 0; i < count; i += 1)
  {
    String8 text = uishell_sidebar_string(wheelhouse_draft(core, uishell_sidebar_text(uishell_acts_draft_key(scratch.arena, item, act, i))));
    if(act && !text.size) { text = uishell_sidebar_string(act->fields[i].default_text); }
    uishell_text_box_set(&s->boxes[i], text);
  }
  scratch_end(scratch);
}

// Something ran: what was typed for it goes once it is done.
internal void
uishell_acts_ran(UIShell_ActsState *s, String8 item, const WheelhouseAct *act)
{
  Temp scratch = scratch_begin(0, 0);
  s->sent_item = Min(item.size, sizeof(s->sent));
  MemoryCopy(s->sent, item.str, s->sent_item);
  s->sent_size = s->sent_item;
  for(U64 i = 0; act && i < act->fields_len; i += 1)
  {
    String8 key = uishell_acts_draft_key(scratch.arena, item, act, i);
    if(s->sent_size + 1 + key.size > sizeof(s->sent)) { break; }
    s->sent[s->sent_size] = 0;
    MemoryCopy(s->sent + s->sent_size + 1, key.str, key.size);
    s->sent_size += 1 + key.size;
  }
  s->sent_form = act != 0;
  scratch_end(scratch);
}

// Whether what ran is done, its drafts dropped then. One that failed keeps
// them.
internal B32
uishell_acts_settle(UIShell_Acts *a)
{
  UIShell_ActsState *s = a->state;
  WheelhouseCore *core = a->core;
  if(s->sent_size == 0) { return 0; }
  U32 acting = a->message ? wheelhouse_table_message_sending(a->table) : wheelhouse_table_acting(a->table, uishell_sidebar_text(str8(s->sent, s->sent_item)), 0);
  if(acting == WHEELHOUSE_ACTING_PENDING) { return 0; }
  B32 done = acting != WHEELHOUSE_ACTING_FAILED;
  if(done && !s->sent_form) { uishell_acts_draft_set(core, str8(s->sent, s->sent_item), str8_zero()); }
  for(U64 at = s->sent_item; done && at < s->sent_size;)
  {
    String8 key = str8_cstring_capped(s->sent + at + 1, s->sent + s->sent_size);
    uishell_acts_draft_set(core, key, str8_zero());
    at += 1 + key.size;
  }
  s->sent_size = s->sent_item = 0;
  return done;
}

internal UIShell_TextBoxFrame
uishell_acts_field(UIShell_Acts *a, U64 index, F32 width, U64 max_lines, String8 placeholder, Arena *arena)
{
  UIShell_TextBox *box = &a->state->boxes[index];
  UIShell_TextBoxParams params = {
    .id = push_str8f(arena, "%S_%llu", a->id, (unsigned long long)index),
    .focus = a->page->key,
    .width = width,
    .max_lines = max_lines,
    .placeholder = placeholder,
    .page = a->focus,
  };
  U64 before = u64_hash_from_str8(uishell_text_box_text(box));
  UIShell_TextBoxFrame field = uishell_text_box_keys(a->look, box, &params, arena);
  if(u64_hash_from_str8(uishell_text_box_text(box)) != before)
  {
    uishell_acts_draft_set(a->core, uishell_acts_draft_key(arena, a->item, a->form, index), uishell_text_box_text(box));
    a->state->error_size = 0;
  }
  return field;
}

// Takes its text boxes' keys, and returns the height it needs at `width`.
// `done` says what was typed was just sent.
internal F32
uishell_acts_layout(UIShell_Acts *a, B32 done, F32 width)
{
  Arena *arena = ui_build_arena();
  UIShell_ActsState *s = a->state;
  UIShell_Look *l = a->look;
  WheelhouseCore *core = a->core;
  String8 item = a->item;
  for(U64 i = 0; s->form && i < a->acts.acts_len; i += 1)
  {
    if(u64_hash_from_str8(uishell_sidebar_string(a->acts.acts[i].verb)) == s->form) { a->form = &a->acts.acts[i]; a->form_index = i; }
  }
  U64 of = u64_hash_from_str8(item);
  if(done || of != s->item || (s->form && !a->form) || (a->form && a->form->fields_len > s->box_cap))
  {
    s->item = of;
    a->form = 0;
    uishell_acts_open(s, core, item, 0);
  }
  F32 w = width - 2*l->space_s, inner = w - 2*l->space_m, y = l->space_m;
  a->width = w;
  a->said = s->error_size ? str8(s->error, s->error_size) :
            a->form && a->form->unavailable.len ? uishell_sidebar_string(a->form->unavailable) :
            a->acts.acting == WHEELHOUSE_ACTING_FAILED ? uishell_sidebar_string(a->acts.reason) :
            a->acts.acting == WHEELHOUSE_ACTING_PENDING ? str8_lit("Sending…") : str8_zero();
  if(a->said.size) { y += uishell_text_lines(arena, a->said, l->font, l->size, inner).count*l->line + l->space_s; }
  if(a->form)
  {
    const WheelhouseAct *act = a->form;
    y += l->line + l->space_xs;
    if(a->of.size) { y += uishell_text_lines(arena, a->of, l->font, l->size, inner).count*l->line + l->space_xs; }
    // A question says what its help would.
    a->help = act->confirm.len ? str8_zero() : uishell_sidebar_string(act->help);
    if(a->help.size) { y += uishell_text_lines(arena, a->help, l->font, l->size, inner).count*l->line; }
    a->fields = push_array(arena, UIShell_TextBoxFrame, act->fields_len);
    a->choices = push_array(arena, UIShell_ActPlace *, act->fields_len);
    a->field_y = push_array(arena, F32, act->fields_len);
    for(U64 i = 0; i < act->fields_len; i += 1)
    {
      const WheelhouseActField *field = &act->fields[i];
      y += l->space_s;
      a->field_y[i] = y;
      y += l->line + l->space_xs;
      if(field->kind == WHEELHOUSE_FIELD_CHOICE)
      {
        a->choices[i] = push_array(arena, UIShell_ActPlace, field->options_len);
        F32 x = l->space_m;
        for(U64 o = 0; o < field->options_len; o += 1)
        {
          String8 label = uishell_sidebar_string(field->options[o]);
          F32 one = Min(uishell_button_width(l, label), inner);
          if(x > l->space_m && x + one > l->space_m + inner) { x = l->space_m; y += l->control_h + l->space_xs; }
          a->choices[i][o] = (UIShell_ActPlace){label, r2f32p(x, y, x + one, y + l->control_h)};
          x += one + l->space_xs;
        }
        y += l->control_h;
      }
      else
      {
        a->fields[i] = uishell_acts_field(a, i, inner - 2*l->space_s, field->kind == WHEELHOUSE_FIELD_TEXT ? 6 : 1, str8_zero(), arena);
        y += a->fields[i].height + 2*l->space_xs;
      }
    }
    if(act->confirm.len)
    {
      a->confirm_y = y + l->space_s;
      y = a->confirm_y + uishell_text_lines(arena, uishell_sidebar_string(act->confirm), l->font, l->size, inner).count*l->line;
    }
    y += l->space_m;
    a->places = push_array(arena, UIShell_ActPlace, 2);
    a->places[0].label = str8_lit("Cancel");
    a->places[1].label = uishell_sidebar_string(act->label);
    a->place_count = 2;
  }
  else
  {
    if(a->acts.has_text)
    {
      a->fields = push_array(arena, UIShell_TextBoxFrame, 1);
      a->field_y = push_array(arena, F32, 1);
      a->fields[0] = uishell_acts_field(a, 0, inner, 8, uishell_sidebar_string(a->acts.text), arena);
      a->field_y[0] = y;
      y += Max(a->fields[0].height, 2*l->line) + l->space_s;
    }
    U64 more = a->more != 0;
    a->places = push_array(arena, UIShell_ActPlace, a->acts.buttons_len + 1);
    if(more) { a->places[0].label = str8_lit("More…"); }
    for(U64 i = 0; i < a->acts.buttons_len; i += 1) { a->places[more + i].label = uishell_sidebar_string(a->acts.buttons[i].label); }
    a->place_count = a->acts.buttons_len + more;
  }
  uishell_acts_place(l, a->places, a->place_count, l->space_s, w - l->space_s, &y);
  a->height = y + l->space_s;
  return a->height + l->space_s;
}

// Reads what can be done with `item`, and returns the height it needs at
// `width`; 0 for none.
internal F32
uishell_acts_begin(UIShell_Acts *a, UIShell_ActsState *s, UIShell_Look *l, UI_Box *page, UIShell_PageFocus *focus, WheelhouseCore *core,
                   String8 item, WheelhouseTable *table, F32 width)
{
  a->state = s, a->look = l, a->page = page, a->focus = focus, a->core = core, a->item = item, a->table = table, a->id = str8_lit("acts");
  if(!table) { return 0; }
  B32 done = uishell_acts_settle(a);
  WheelhouseTableSelection row = {0};
  if(!item.size || !wheelhouse_table_selection(table, &row) || !str8_match(uishell_sidebar_string(row.item), item, 0) ||
     !wheelhouse_table_acts(table, &a->acts) || a->acts.acts_len == 0) { return 0; }
  a->more = a->acts.more ? a : 0;
  return uishell_acts_layout(a, done, width);
}

// Reads what sends a message to whom the table's messages go to, whatever
// `item`, begun before it, is about, and returns the height it needs; 0 for
// none. An item that has only its More button leaves it to this.
internal F32
uishell_message_begin(UIShell_Acts *a, UIShell_ActsState *s, UIShell_Acts *item, F32 width)
{
  a->state = s, a->look = item->look, a->page = item->page, a->focus = item->focus, a->core = item->core, a->table = item->table;
  a->message = 1, a->id = str8_lit("message");
  if(!a->table) { return 0; }
  B32 done = uishell_acts_settle(a);
  WheelhouseText address = {0};
  if(!wheelhouse_table_message(a->table, &a->acts, &address)) { return 0; }
  a->item = push_str8f(ui_build_arena(), "message\n%S", uishell_sidebar_string(address));
  if(item->more && !item->form && !item->said.size && !item->acts.has_text && item->acts.buttons_len == 0)
  {
    a->more = item;
    item->height = 0;
  }
  return uishell_acts_layout(a, done, width);
}

// Lays out the open form of one of a row menu's acts, set before with what runs
// them, and returns the height it needs at `width`; 0 once none is open.
internal F32
uishell_acts_form_begin(UIShell_Acts *a, UIShell_ActsState *s, UIShell_Look *l, UI_Box *page, UIShell_PageFocus *focus, WheelhouseCore *core,
                        String8 item, F32 width)
{
  a->state = s, a->look = l, a->page = page, a->focus = focus, a->core = core, a->item = item, a->id = str8_lit("acts");
  F32 height = uishell_acts_layout(a, 0, width);
  if(!a->form) { a->height = 0; }
  return a->form ? height : 0;
}

// The verbs' menu over the More button.
internal void
uishell_acts_menu(UIShell_Acts *a, Rng2F32 card)
{
  UIShell_Look *l = a->look;
  UIShell_Acts *of = a->more;
  Rng2F32 more = shift_2f32(a->places[0].rect, card.p0);
  F32 h = uishell_menu_height(l, of->acts.acts_len, 0), w = Min(l->px*26, a->width);
  Rng2F32 rect = uishell_menu_rect(l, more, w, h, 1);
  if(rect.x1 > card.x1) { rect = shift_2f32(rect, v2f32(card.x1 - rect.x1, 0)); }
  a->menu = rect;
  UI_Box *menu = uishell_menu(l, a->page, rect, str8_lit("acts"));
  F32 y = l->space_xs;
  if(of->state->enter_menu && of->acts.acts_len)
  {
    of->state->enter_menu = 0;
    uishell_page_focus(a->focus, ui_key_from_string(menu->key, push_str8f(ui_build_arena(), "###acts_%S_row", uishell_sidebar_string(of->acts.acts[0].verb))));
  }
  for(U64 i = 0; i < of->acts.acts_len; i += 1)
  {
    const WheelhouseAct *act = &of->acts.acts[i];
    UIShell_MenuRow row = {
      .label = uishell_sidebar_string(act->label),
      .detail = uishell_sidebar_string(act->unavailable.len ? act->unavailable : act->help),
      .dimmed = act->unavailable.len != 0,
    };
    if(uishell_menu_row(l, menu, &y, &row, push_str8f(ui_build_arena(), "acts_%S", uishell_sidebar_string(act->verb))) && !row.dimmed)
    {
      uishell_acts_open(of->state, of->core, of->item, act);
      of->state->enter_form = 1;
      rd_request_frame();
    }
  }
}

internal void
uishell_acts_run_form(UIShell_Acts *a)
{
  UIShell_ActsState *s = a->state;
  const WheelhouseAct *act = a->form;
  WheelhouseText *given = push_array(ui_build_arena(), WheelhouseText, act->fields_len);
  for(U64 i = 0; i < act->fields_len; i += 1) { given[i] = uishell_sidebar_text(uishell_text_box_text(&s->boxes[i])); }
  char *error = 0;
  if(a->row)
  {
    WheelhouseText *drafts = push_array(ui_build_arena(), WheelhouseText, act->fields_len);
    for(U64 i = 0; i < act->fields_len; i += 1) { drafts[i] = uishell_sidebar_text(uishell_acts_draft_key(ui_build_arena(), a->item, act, i)); }
    if(wheelhouse_row_menu_run(a->row, a->core, a->provider, a->in_table, a->table, a->form_index, given, act->fields_len, drafts, act->fields_len, a->window, &error))
    { uishell_acts_open(s, a->core, a->item, 0); }
  }
  else if(wheelhouse_table_act_run(a->table, a->form_index, given, act->fields_len, &error)) { uishell_acts_ran(s, a->item, act); }
  uishell_acts_say(s, error);
  rd_request_frame();
}

internal void
uishell_acts_form(UIShell_Acts *a, UI_Box *card)
{
  UIShell_ActsState *s = a->state;
  UIShell_Look *l = a->look;
  const WheelhouseAct *act = a->form;
  F32 inner = a->width - 2*l->space_m, y = l->space_m;
  if(a->said.size) { y += uishell_text_lines(ui_build_arena(), a->said, l->font, l->size, inner).count*l->line + l->space_s; }
  UI_Parent(card) RD_Font(RD_FontSlot_MainSemibold) UI_TextColor(l->text) UI_TextPadding(0) UI_Rect(r2f32p(l->space_m, y, l->space_m + inner, y + l->line))
  { ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###acts_title"), uishell_sidebar_string(act->label)); }
  y += l->line + l->space_xs;
  if(a->of.size) { y += uishell_text(l, card, v2f32(l->space_m, y), inner, a->of, l->text, str8_lit("acts_of"), 0) + l->space_xs; }
  if(a->help.size) { uishell_text(l, card, v2f32(l->space_m, y), inner, a->help, l->muted, str8_lit("acts_help"), 0); }
  B32 run = 0;
  for(U64 i = 0; i < act->fields_len; i += 1)
  {
    const WheelhouseActField *field = &act->fields[i];
    String8 id = push_str8f(ui_build_arena(), "acts_%llu", (unsigned long long)i);
    String8 label = push_str8f(ui_build_arena(), field->required ? "%S" : "%S (optional)", uishell_sidebar_string(field->label));
    y = a->field_y[i];
    uishell_text(l, card, v2f32(l->space_m, y), inner, label, l->muted, id, 0);
    y += l->line + l->space_xs;
    if(field->kind == WHEELHOUSE_FIELD_CHOICE)
    {
      for(U64 o = 0; o < field->options_len; o += 1)
      {
        UIShell_ActPlace *place = &a->choices[i][o];
        B32 chosen = str8_match(uishell_text_box_text(&s->boxes[i]), place->label, 0), clicked = 0;
        String8 option_id = push_str8f(ui_build_arena(), "%S_%llu", id, (unsigned long long)o);
        UI_Parent(card) { clicked = uishell_button_plain(l, place->rect, place->label, option_id, chosen, 0); }
        if(clicked)
        {
          // Chosen again, one that may be left out is.
          uishell_text_box_set(&s->boxes[i], chosen && !field->required ? str8_zero() : place->label);
          uishell_acts_draft_set(a->core, uishell_acts_draft_key(ui_build_arena(), a->item, act, i), uishell_text_box_text(&s->boxes[i]));
          s->error_size = 0;
          rd_request_frame();
        }
      }
      continue;
    }
    UIShell_TextBoxFrame *frame = &a->fields[i];
    UI_Box *box = &ui_nil_box;
    UI_Parent(card) UI_Rect(r2f32p(l->space_m, y, l->space_m + inner, y + frame->height + 2*l->space_xs)) UI_CornerRadius(l->radius_small) UI_BackgroundColor(l->hover)
    { box = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawBackground, "###%S_box", id); }
    UI_Parent(box) { uishell_text_box_build(l, &s->boxes[i], frame, r2f32p(l->space_s, l->space_xs, l->space_s + frame->p.width, l->space_xs + frame->height)); }
    run = run || frame->enter;
  }
  if(act->confirm.len) { uishell_text(l, card, v2f32(l->space_m, a->confirm_y), inner, uishell_sidebar_string(act->confirm), l->text, str8_lit("acts_confirm"), 0); }
  B32 busy = a->acts.acting == WHEELHOUSE_ACTING_PENDING || act->unavailable.len != 0, cancel = s->close_form;
  s->close_form = 0;
  UI_Parent(card)
  {
    cancel = uishell_button_quiet(l, a->places[0].rect, a->places[0].label, str8_lit("acts_cancel")) || cancel;
    run = (act->destructive ? uishell_button_destructive : uishell_button_primary)(l, a->places[1].rect, a->places[1].label, str8_lit("acts_run"), busy) || (run && !busy);
  }
  if(run) { uishell_acts_run_form(a); }
  else if(cancel)
  {
    uishell_acts_open(s, a->core, a->item, 0);
    s->leave_form = 1;
    rd_request_frame();
  }
}

internal void
uishell_acts_box(UIShell_Acts *a, UI_Box *card)
{
  UIShell_ActsState *s = a->state;
  UIShell_Look *l = a->look;
  U64 count = a->acts.buttons_len, pressed = count;
  B32 busy = a->acts.acting == WHEELHOUSE_ACTING_PENDING;
  B32 written = a->acts.has_text && str8_skip_chop_whitespace(uishell_text_box_text(&s->boxes[0])).size != 0;
  if(a->acts.has_text)
  {
    UIShell_TextBoxFrame *field = &a->fields[0];
    F32 y = a->field_y[0];
    UI_Parent(card) { uishell_text_box_build(l, &s->boxes[0], field, r2f32p(l->space_m, y, l->space_m + field->p.width, y + field->height)); }
    // Enter sends what is written the likeliest way, and nothing unwritten.
    for(U64 i = 0; field->enter && written && !busy && i < count; i += 1) { if(a->acts.buttons[i].takes_text) { pressed = i; } }
  }
  UI_Parent(card)
  {
    if(a->more && uishell_button_quiet(l, a->places[0].rect, a->places[0].label, str8_lit("acts_more")))
    {
      UIShell_ActsState *of = a->more->state;
      of->more = !of->more, of->enter_menu = of->more;
      rd_request_frame();
    }
    for(U64 i = 0; i < count; i += 1)
    {
      const WheelhouseActButton *button = &a->acts.buttons[i];
      UIShell_ActPlace *place = &a->places[(a->more != 0) + i];
      String8 id = push_str8f(ui_build_arena(), "acts_%llu_%S", (unsigned long long)i, place->label);
      B32 muted = busy || (button->needs_text && !written);
      if(i + 1 == count ? uishell_button_primary(l, place->rect, place->label, id, muted) : uishell_button_plain(l, place->rect, place->label, id, 0, muted)) { pressed = i; }
    }
  }
  if(pressed < count && a->acts.buttons[pressed].asks)
  {
    uishell_acts_open(s, a->core, a->item, &a->acts.acts[a->acts.buttons[pressed].act]);
    s->enter_form = 1;
    rd_request_frame();
  }
  else if(pressed < count)
  {
    char *error = 0;
    String8 text = a->acts.has_text ? uishell_text_box_text(&s->boxes[0]) : str8_zero();
    B32 takes = a->acts.buttons[pressed].takes_text != 0;
    B32 ran = a->message ? wheelhouse_table_message_send(a->table, pressed, uishell_sidebar_text(text), &error) :
              wheelhouse_table_act_press(a->table, pressed, uishell_sidebar_text(text), &error);
    if(ran && takes) { uishell_acts_ran(s, a->item, 0); }
    uishell_acts_say(s, error);
    rd_request_frame();
  }
}

// Closes the menu or the form, whichever is open; 0 for neither.
internal B32
uishell_acts_back(UIShell_Acts *a)
{
  UIShell_ActsState *s = a->state;
  if(a->form) { s->close_form = 1; }
  else if(s && s->more) { s->more = 0, s->leave_form = 1; }
  else { return 0; }
  rd_request_frame();
  return 1;
}

// Builds it at the foot of the page, `rect` as tall as uishell_acts_begin
// said.
internal void
uishell_acts_end(UIShell_Acts *a, Rng2F32 rect)
{
  if(a->height == 0) { return; }
  UIShell_Look *l = a->look;
  Rng2F32 at = r2f32p(rect.x0 + l->space_s, rect.y0, rect.x1 - l->space_s, rect.y0 + a->height);
  if(a->form == 0 && a->more && a->more->state->more) { uishell_acts_menu(a, at); }
  UI_Box *card = &ui_nil_box;
  // A row menu's popup is a card already.
  if(a->row) UI_Parent(a->page) UI_Rect(at) { card = ui_build_box_from_stringf(UI_BoxFlag_Floating, "###%S", a->id); }
  else { card = uishell_card(l, a->page, at, l->surface, a->id, 0); }
  if(a->said.size)
  {
    uishell_text(l, card, v2f32(l->space_m, l->space_m), a->width - 2*l->space_m, a->said,
                 a->acts.acting == WHEELHOUSE_ACTING_PENDING && !a->state->error_size && !(a->form && a->form->unavailable.len) ? l->muted : l->refusal, str8_lit("acts_said"), 0);
  }
  if(a->form) { uishell_acts_form(a, card); }
  else { uishell_acts_box(a, card); }
  if(a->form)
  {
    a->first = ui_key_from_string(card->key, str8_lit("###acts_run_button"));
    if(a->form->fields_len) { a->first = a->form->fields[0].kind == WHEELHOUSE_FIELD_CHOICE ? ui_key_from_string(card->key, str8_lit("###acts_0_0_button")) : a->fields[0].key; }
  }
  else if(a->acts.has_text) { a->first = a->fields[0].key; }
  if(a->state->enter_form && a->form)
  {
    a->state->enter_form = 0;
    uishell_page_focus(a->focus, a->first);
  }
  if(a->more && a->more->state->leave_form && !a->form)
  {
    a->more->state->leave_form = 0;
    uishell_page_focus(a->focus, ui_key_from_string(card->key, str8_lit("###acts_more_button")));
  }
}
