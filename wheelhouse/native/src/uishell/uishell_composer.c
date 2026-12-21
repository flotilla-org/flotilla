// The composer card (#683): the Agent View's, and the picker's in the
// place the live one will be (flotilla#5054). Enter sends; Shift+Enter or
// Ctrl+J starts a line.

typedef struct UIShell_ComposerLines UIShell_ComposerLines;
struct UIShell_ComposerLines
{
  Rng1U64 *v;
  U64 count;
};

// The text as the lines it shows: wrapped at `width` and at its newlines,
// each a byte range of the text without its newline.
internal UIShell_ComposerLines
uishell_composer_lines(Arena *arena, String8 text, FNT_Tag font, F32 size, F32 width)
{
  // Each line but the last takes at least a byte, so there are at most
  // one more than the text has.
  UIShell_ComposerLines lines = {push_array(arena, Rng1U64, text.size + 1), 0};
  for(U64 start = 0; start <= text.size;)
  {
    U64 newline = str8_find_needle(text, start, str8_lit("\n"), 0);
    U64 line_start = start, at = start;
    F32 x = 0;
    while(at < newline)
    {
      // A word and the spaces after it stay on this line if the word fits.
      U64 word_end = at;
      while(word_end < newline && text.str[word_end] != ' ') { word_end += 1; }
      U64 end = word_end;
      while(end < newline && text.str[end] == ' ') { end += 1; }
      F32 word_w = fnt_dim_from_tag_size_string(font, size, 0, 0, str8_substr(text, r1u64(at, word_end))).x;
      if(x > 0 && x + word_w > width)
      {
        lines.v[lines.count++] = r1u64(line_start, at);
        line_start = at;
        x = 0;
        continue;
      }
      if(word_w > width)
      {
        // A word wider than the line breaks where it stops fitting.
        U64 cut = at + utf8_decode(text.str + at, text.size - at).inc;
        while(cut < word_end)
        {
          U64 next = cut + utf8_decode(text.str + cut, text.size - cut).inc;
          if(fnt_dim_from_tag_size_string(font, size, 0, 0, str8_substr(text, r1u64(at, next))).x > width) { break; }
          cut = next;
        }
        if(cut < word_end)
        {
          lines.v[lines.count++] = r1u64(line_start, cut);
          line_start = at = cut;
          continue;
        }
      }
      x += fnt_dim_from_tag_size_string(font, size, 0, 0, str8_substr(text, r1u64(at, end))).x;
      at = end;
    }
    lines.v[lines.count++] = r1u64(line_start, newline);
    start = newline + 1;
  }
  return lines;
}

// The line a byte shows on: where a wrapped line ends, the next one.
internal U64
uishell_composer_line_of(UIShell_ComposerLines *lines, U64 byte)
{
  U64 i = 0;
  while(i + 1 < lines->count && lines->v[i + 1].min <= byte) { i += 1; }
  return i;
}

// The last place a cursor can be on a line: before the space a wrapped
// line ends with, since after it is the next line's start.
internal U64
uishell_composer_line_end(String8 text, Rng1U64 line)
{
  if(line.max == line.min || line.max >= text.size || text.str[line.max] == '\n') { return line.max; }
  U64 end = line.max - 1;
  while(end > line.min && (text.str[end] & 0xc0) == 0x80) { end -= 1; }
  return end;
}

internal F32
uishell_composer_x(String8 text, Rng1U64 line, U64 byte, FNT_Tag font, F32 size)
{
  return fnt_dim_from_tag_size_string(font, size, 0, 0, str8_substr(text, r1u64(line.min, Clamp(line.min, byte, line.max)))).x;
}

// The place on a line nearest `x`.
internal U64
uishell_composer_byte_at(String8 text, Rng1U64 line, F32 x, FNT_Tag font, F32 size)
{
  F32 left = 0;
  U64 end = uishell_composer_line_end(text, line);
  for(U64 at = line.min; at < end;)
  {
    U64 next = at + utf8_decode(text.str + at, text.size - at).inc;
    F32 right = fnt_dim_from_tag_size_string(font, size, 0, 0, str8_substr(text, r1u64(line.min, next))).x;
    if(x < (left + right)/2) { return at; }
    left = right;
    at = next;
  }
  return end;
}

// The field's selection and cursor, in its box's coordinates.
typedef struct UIShell_ComposerDraw UIShell_ComposerDraw;
struct UIShell_ComposerDraw
{
  Rng2F32 *selection;
  U64 selection_count;
  Rng2F32 cursor;
  Vec4F32 cursor_color;
};

internal UI_BOX_CUSTOM_DRAW(uishell_composer_draw)
{
  UIShell_ComposerDraw *d = (UIShell_ComposerDraw *)user_data;
  Vec4F32 select_color = ui_color_from_tags_key_name(box->tags_key, str8_lit("selection"));
  for(U64 i = 0; i < d->selection_count; i += 1)
  {
    dr_rect(shift_2f32(d->selection[i], box->rect.p0), select_color, 2.f, 0, 1.f);
  }
  if(d->cursor_color.w > 0)
  {
    dr_rect(shift_2f32(d->cursor, box->rect.p0), d->cursor_color, 0, 0, 0);
  }
}

internal String8
uishell_composer_text(UIShell_Composer *c)
{
  return str8(c->text, c->size);
}

// Bytes [start, end) become `text`, cut to the room left, and the cursor
// goes after it.
internal void
uishell_composer_replace(UIShell_Composer *c, U64 start, U64 end, String8 text)
{
  end = Min(end, c->size);
  start = Min(start, end);
  U64 tail = c->size - end;
  U64 size = Min(text.size, sizeof(c->text) - start - tail);
  MemoryCopy(c->text + start + size, c->text + end, tail);
  MemoryCopy(c->text + start, text.str, size);
  c->size = start + size + tail;
  c->cursor = c->mark = txt_pt(1, 1 + start + size);
}

internal void
uishell_composer_set(UIShell_Composer *c, String8 text)
{
  c->size = Min(text.size, sizeof(c->text));
  MemoryCopy(c->text, text.str, c->size);
  c->cursor = c->mark = txt_pt(1, 1 + c->size);
  c->first_line = 0;
}

internal void
uishell_composer_clear(UIShell_Composer *c)
{
  uishell_composer_set(c, str8_zero());
}

#define UISHELL_COMPOSER_LINES 8

// A key the View takes before the field: returns whether it took it, and
// with `edited` whether it changed the text.
typedef B32 UIShell_ComposerKeyHook(void *user, UIShell_Composer *c, UI_Event *evt, B32 *edited);
// After each edit, before the next key.
typedef void UIShell_ComposerEditHook(void *user, UIShell_Composer *c);

typedef struct UIShell_ComposerParams UIShell_ComposerParams;
struct UIShell_ComposerParams
{
  UI_Box *root;
  // The card's column and the View's bottom, which it sits above.
  F32 bottom, column_x, column_w, px;
  // Names its boxes: `###<id>_compose` is the field, `###<id>_composer` the
  // card, `###<id>_send` the button.
  String8 id;
  String8 placeholder;
  // The button's label; empty for a round ↑.
  String8 button;
  // Nothing to send yet: the button is muted and Enter does nothing.
  B32 button_muted;
  // Another of the View's fields has the keys.
  B32 inactive;
  // Esc reports `escape` and keeps the keys (a run to stop).
  B32 escape_keeps;
  // What Up in an empty field brings back.
  String8 recall;
  // A ghosted hint after byte `hint_at`, until the user types.
  B32 has_hint;
  U64 hint_at;
  String8 hint;
  Vec4F32 card_color;
  Vec4F32 text_color;
  UIShell_ComposerKeyHook *take_key;
  UIShell_ComposerEditHook *edited;
  void *user;
};

typedef struct UIShell_ComposerOut UIShell_ComposerOut;
struct UIShell_ComposerOut
{
  // Gap, card and gap: what it takes from the View's bottom.
  F32 height;
  Rng2F32 card;
  B32 active;
  B32 edited;
  B32 send;
  // Sent with Alt (Option).
  B32 alt;
  B32 escape;
  B32 button;
  // A press in the field.
  B32 pressed;
};

// The key of the card's field, to give it the keys.
internal UI_Key
uishell_composer_field_key(String8 id)
{
  Temp scratch = scratch_begin(0, 0);
  UI_Key key = ui_key_from_string(ui_active_seed_key(), push_str8f(scratch.arena, "###%S_compose", id));
  scratch_end(scratch);
  return key;
}

// The composer: a card at the foot of the column, its field growing to 8
// lines and then scrolling, beside one button.
internal UIShell_ComposerOut
uishell_composer(UIShell_Composer *c, UIShell_ComposerParams *p, Arena *scratch)
{
  UIShell_ComposerOut out = {0};
  U64 now = now_time_us();
  FNT_Tag font = ui_top_font();
  F32 size = ui_top_font_size();
  F32 line_h = floor_f32(size*1.6f), pad = floor_f32(p->px*0.5f), gap = floor_f32(p->px*0.6f);
  B32 round = p->button.size == 0;
  F32 button_h = floor_f32(size*2.1f);
  F32 button_w = round ? button_h : floor_f32(fnt_dim_from_tag_size_string(font, size, 0, 0, p->button).x + size*2.4f);
  F32 text_w = Max(p->column_w - 2*pad - button_w - pad, size*4);
  UI_Key key = uishell_composer_field_key(p->id);
  // The card holds the field's focus, and isn't built yet: ask last frame's.
  UI_Key card_key = ui_key_zero();
  UI_Parent(p->root) { card_key = ui_key_from_string(ui_active_seed_key(), push_str8f(scratch, "###%S_composer", p->id)); }
  UI_Box *last_card = ui_box_from_key(card_key);
  if(c->blur && !ui_box_is_nil(last_card)) { last_card->default_nav_focus_next_active_key = ui_key_zero(); }
  c->blur = 0;
  B32 active = (last_card->flags & UI_BoxFlag_FocusActive) && ui_key_match(last_card->default_nav_focus_active_key, key) &&
               !ui_key_match(last_card->default_nav_focus_next_active_key, ui_key_zero()) && !p->inactive;

  //- Keys, while the field has them.
  UIShell_ComposerLines lines = uishell_composer_lines(scratch, uishell_composer_text(c), font, size, text_w);
  if(active)
  {
    for(UI_Event *evt = 0; ui_next_event(&evt);)
    {
      String8 text = uishell_composer_text(c);
      U64 cursor = (U64)(c->cursor.column - 1);
      B32 taken = 1, vertical = 0, edited = 0;
      B32 newline = evt->kind == UI_EventKind_Press &&
                    ((evt->key == WM_Key_Return && (evt->modifiers & WM_Modifier_Shift)) ||
                     (evt->key == WM_Key_J && evt->modifiers == WM_Modifier_Ctrl));
      if(p->take_key && p->take_key(p->user, c, evt, &edited))
      {
      }
      else if(newline)
      {
        UI_Event insert = {.kind = UI_EventKind_Text, .string = str8_lit("\n")};
        UI_TxtOp op = ui_single_line_txt_op_from_event(scratch, &insert, text, c->cursor, c->mark);
        ui_apply_text_edit_op(scratch, op, c->text, sizeof(c->text), &c->size, &c->cursor, &c->mark);
        edited = 1;
      }
      else if(evt->kind == UI_EventKind_Press && (evt->slot == UI_EventActionSlot_Accept || evt->key == WM_Key_Return))
      {
        out.send = !p->button_muted;
        out.alt = (evt->modifiers & WM_Modifier_Alt) != 0;
      }
      else if(evt->kind == UI_EventKind_Press && (evt->slot == UI_EventActionSlot_Cancel || evt->key == WM_Key_Esc))
      {
        out.escape = 1;
        if(!p->escape_keeps && !ui_box_is_nil(last_card)) { last_card->default_nav_focus_next_active_key = ui_key_zero(); }
      }
      else if(evt->kind == UI_EventKind_Navigate && evt->delta_2s32.y != 0)
      {
        vertical = 1;
        if(evt->delta_2s32.y < 0 && c->size == 0 && p->recall.size)
        {
          uishell_composer_set(c, p->recall);
          edited = 1;
        }
        else
        {
          // Up and Down keep to the column they started from.
          U64 at = uishell_composer_line_of(&lines, cursor);
          if(c->goal_x < 0) { c->goal_x = uishell_composer_x(text, lines.v[at], cursor, font, size); }
          U64 target = 0;
          if(evt->delta_2s32.y < 0) { target = at == 0 ? 0 : uishell_composer_byte_at(text, lines.v[at - 1], c->goal_x, font, size); }
          else { target = at + 1 == lines.count ? text.size : uishell_composer_byte_at(text, lines.v[at + 1], c->goal_x, font, size); }
          c->cursor = txt_pt(1, 1 + target);
          if(!(evt->flags & UI_EventFlag_KeepMark)) { c->mark = c->cursor; }
        }
      }
      else if(evt->kind == UI_EventKind_Navigate && evt->delta_unit == UI_EventDeltaUnit_Line)
      {
        // Home and End go to the ends of the line the cursor shows on.
        Rng1U64 line = lines.v[uishell_composer_line_of(&lines, cursor)];
        U64 target = evt->delta_2s32.x > 0 ? uishell_composer_line_end(text, line) : line.min;
        c->cursor = txt_pt(1, 1 + target);
        if(!(evt->flags & UI_EventFlag_KeepMark)) { c->mark = c->cursor; }
      }
      else if((evt->kind == UI_EventKind_Edit || evt->kind == UI_EventKind_Navigate || evt->kind == UI_EventKind_Text) && evt->delta_2s32.y == 0)
      {
        // The rest is as a line edit has it, over the whole text.
        UI_TxtOp op = ui_single_line_txt_op_from_event(scratch, evt, text, c->cursor, c->mark);
        ui_apply_text_edit_op(scratch, op, c->text, sizeof(c->text), &c->size, &c->cursor, &c->mark);
        edited = 1;
      }
      else
      {
        taken = 0;
      }
      if(taken)
      {
        ui_eat_event(evt);
        c->moved_us = now;
        if(!vertical) { c->goal_x = -1; }
      }
      if(edited)
      {
        out.edited = 1;
        if(p->edited) { p->edited(p->user, c); }
        lines = uishell_composer_lines(scratch, uishell_composer_text(c), font, size, text_w);
      }
    }
    ui_register_text_edit_owner(key, c->cursor, c->mark);
  }

  //- Geometry: the card at the foot of the column.
  String8 text = uishell_composer_text(c);
  U64 shown = Clamp(1, lines.count, UISHELL_COMPOSER_LINES);
  F32 card_h = Max(shown*line_h, button_h) + 2*pad;
  Rng2F32 card_rect = r2f32p(p->column_x, p->bottom - gap - card_h, p->column_x + p->column_w, p->bottom - gap);
  U64 cursor = (U64)(c->cursor.column - 1), mark = (U64)(c->mark.column - 1);
  U64 cursor_line = uishell_composer_line_of(&lines, cursor);
  // Past its most lines the field scrolls, keeping the cursor's line in sight.
  if(cursor_line < c->first_line) { c->first_line = cursor_line; }
  if(cursor_line >= c->first_line + shown) { c->first_line = cursor_line + 1 - shown; }
  c->first_line = Min(c->first_line, lines.count - shown);

  //- The card. The field takes focus through the card's focus-nav box, as
  // the web View's address bar does through that View's root.
  UI_Box *card = &ui_nil_box;
  UI_Parent(p->root) UI_Rect(card_rect) UI_Focus(UI_FocusKind_On) UI_CornerRadius(floor_f32(size*0.9f)) UI_BackgroundColor(p->card_color)
  {
    card = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawBackground|UI_BoxFlag_DefaultFocusNav|
                                     UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, "###%S_composer", p->id);
  }
  UI_Parent(card) UI_Focus(UI_FocusKind_Null)
  {
    F32 field_h = shown*line_h;
    UI_Box *field = &ui_nil_box;
    UI_Rect(r2f32p(pad, pad + (card_h - 2*pad - field_h)/2, pad + text_w, pad + (card_h - 2*pad - field_h)/2 + field_h))
    {
      ui_set_next_hover_cursor(WM_Cursor_IBar);
      // The cursor shows the field has the keys; no focus ring besides. It
      // clips to its own rect, as a plain clip leaves out a pixel each side,
      // and with it the cursor at the start of a line.
      field = ui_build_box_from_key(UI_BoxFlag_Floating|UI_BoxFlag_Clip|UI_BoxFlag_ClipToRect|UI_BoxFlag_MouseClickable|
                                    UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, key);
    }
    F32 scroll = c->first_line*line_h;
    UIShell_ComposerDraw *d = push_array(ui_build_arena(), UIShell_ComposerDraw, 1);
    d->selection = push_array(ui_build_arena(), Rng2F32, lines.count);
    U64 lo = Min(cursor, mark), hi = Max(cursor, mark);
    UI_Parent(field) UI_TextPadding(0) UI_PrefHeight(ui_px(line_h, 1))
    {
      if(text.size == 0 && !active)
      {
        UI_Rect(r2f32p(0, 0, text_w, line_h)) UI_TagF("weak")
        {
          UI_Box *placeholder = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###%S_compose_placeholder", p->id);
          ui_box_equip_display_string(placeholder, p->placeholder);
        }
      }
      for(U64 i = c->first_line; i < c->first_line + shown; i += 1)
      {
        Rng1U64 line = lines.v[i];
        F32 y = i*line_h - scroll;
        UI_Rect(r2f32p(0, y, text_w, y + line_h))
        {
          UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText|UI_BoxFlag_DisableTextTrunc, "###%S_compose_line_%llu",
                                                  p->id, (unsigned long long)i);
          ui_box_equip_display_string(box, str8_substr(text, line));
        }
        // The selection over this line, with a sliver for a newline in it.
        if(lo != hi && lo <= line.max && hi >= line.min && !(hi == line.min && i > 0 && lines.v[i - 1].max == line.min))
        {
          F32 x0 = uishell_composer_x(text, line, lo, font, size);
          F32 x1 = uishell_composer_x(text, line, hi, font, size);
          if(hi > line.max && line.max < text.size && text.str[line.max] == '\n') { x1 += floor_f32(size*0.4f); }
          if(x1 > x0) { d->selection[d->selection_count++] = r2f32p(x0, y + line_h*0.1f, x1, y + line_h*0.9f); }
        }
      }
      if(p->has_hint && p->hint_at <= text.size)
      {
        U64 at = uishell_composer_line_of(&lines, p->hint_at);
        if(at >= c->first_line && at < c->first_line + shown)
        {
          F32 x = uishell_composer_x(text, lines.v[at], p->hint_at, font, size);
          F32 y = at*line_h - scroll;
          UI_Rect(r2f32p(x, y, text_w, y + line_h)) UI_TagF("weak")
          {
            UI_Box *hint = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###%S_compose_hint", p->id);
            ui_box_equip_display_string(hint, p->hint);
          }
        }
      }
    }
    F32 cursor_x = uishell_composer_x(text, lines.v[cursor_line], cursor, font, size);
    F32 cursor_y = cursor_line*line_h - scroll;
    d->cursor = r2f32p(cursor_x, cursor_y + line_h*0.15f, cursor_x + ClampBot(1.f, floor_f32(size/10.f)), cursor_y + line_h*0.85f);
    // Lit for half a second after it moves, then on and off each half second.
    if(active)
    {
      U64 since = now - c->moved_us;
      B32 lit = since < 500000 || ((since - 500000)/500000) % 2 == 1;
      if(lit) { d->cursor_color = p->text_color; }
      rd_request_frame_at(now + 500000 - (since % 500000));
    }
    ui_box_equip_custom_draw(field, uishell_composer_draw, d);

    // A press puts the cursor under the mouse, and a drag selects.
    UI_Signal sig = ui_signal_from_box(field);
    if(ui_pressed(sig) || (active && ui_dragging(sig)))
    {
      Vec2F32 at = sub_2f32(ui_mouse(), field->rect.p0);
      U64 i = (U64)Clamp(0, (S64)floor_f32((at.y + scroll)/line_h), (S64)lines.count - 1);
      U64 byte = uishell_composer_byte_at(text, lines.v[i], at.x, font, size);
      c->cursor = txt_pt(1, 1 + byte);
      if(ui_pressed(sig))
      {
        out.pressed = 1;
        c->mark = c->cursor;
        c->goal_x = -1;
        c->moved_us = now;
        uishell_cmd("focus_panel");
        if(!active)
        {
          ui_set_auto_focus_active_key(key);
          ui_kill_action();
          active = 1;
        }
      }
    }
    // As the shell's own fields do: keys bound to text (Space is "accept")
    // type while the field is active.
    if(active) { ui_take_text_field_focus(); rd_state->text_edit_mode = 1; }

    F32 button_y = card_h - pad - button_h;
    UI_Rect(r2f32p(p->column_w - pad - button_w, button_y, p->column_w - pad, button_y + button_h)) UI_CornerRadius(floor_f32(button_h/2))
      UI_TextAlignment(UI_TextAlign_Center) UI_TagF(p->button_muted ? "weak" : "")
    {
      UI_BoxFlags flags = UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawText|
                          UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects|UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder;
      UI_Box *button = &ui_nil_box;
      if(round) RD_Font(RD_FontSlot_Icons)
      {
        button = ui_build_box_from_stringf(flags, "%S###%S_send", rd_icon_kind_text_table[RD_IconKind_UpArrow], p->id);
      }
      else
      {
        button = ui_build_box_from_stringf(flags, "%S###%S_send", p->button, p->id);
      }
      out.button = ui_clicked(ui_signal_from_box(button)) && !p->button_muted;
    }
  }
  out.height = gap + card_h + gap;
  out.card = card_rect;
  out.active = active;
  return out;
}
