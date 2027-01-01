// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

////////////////////////////////
//~ rjf: Globals

thread_static UI_State *ui_state = 0;

////////////////////////////////
//~ rjf: Basic Type Functions

internal String8
ui_hash_part_from_key_string(String8 string)
{
  String8 result = string;
  
  // rjf: look for ### patterns, which can replace the entirety of the part of
  // the string that is hashed.
  U64 hash_replace_signifier_pos = str8_find_needle(string, 0, str8_lit("###"), 0);
  if(hash_replace_signifier_pos < string.size)
  {
    result = str8_skip(string, hash_replace_signifier_pos);
  }
  
  return result;
}

internal String8
ui_display_part_from_key_string(String8 string)
{
  U64 hash_pos = str8_find_needle(string, 0, str8_lit("##"), 0);
  string.size = hash_pos;
  return string;
}

internal UI_Key
ui_key_zero(void)
{
  UI_Key result = {0};
  return result;
}

internal UI_Key
ui_key_make(U64 v)
{
  UI_Key result = {v};
  return result;
}

internal UI_Key
ui_key_from_string(UI_Key seed_key, String8 string)
{
  UI_Key result = {0};
  if(string.size != 0)
  {
    String8 hash_part = ui_hash_part_from_key_string(string);
    result.u64[0] = u64_hash_from_seed_str8(seed_key.u64[0], hash_part);
  }
  return result;
}

internal UI_Key
ui_key_from_stringf(UI_Key seed_key, char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 string = push_str8fv(scratch.arena, fmt, args);
  va_end(args);
  UI_Key key = ui_key_from_string(seed_key, string);
  scratch_end(scratch);
  return key;
}

internal B32
ui_key_match(UI_Key a, UI_Key b)
{
  return a.u64[0] == b.u64[0];
}

////////////////////////////////
//~ rjf: Event Type Functions

internal UI_EventNode *
ui_event_list_push(Arena *arena, UI_EventList *list, UI_Event *v)
{
  UI_EventNode *n = push_array(arena, UI_EventNode, 1);
  MemoryCopyStruct(&n->v, v);
  n->v.string = push_str8_copy(arena, n->v.string);
  DLLPushBack(list->first, list->last, n);
  list->count += 1;
  return n;
}

internal void
ui_eat_event_node(UI_EventList *list, UI_EventNode *node)
{
  DLLRemove(list->first, list->last, node);
  list->count -= 1;
}

////////////////////////////////
//~ rjf: Text Operation Functions

internal B32
ui_char_is_scan_boundary(U8 c)
{
  return (char_is_alpha(c) || char_is_digit(c, 10) || c == '_');
}

internal S64
ui_scanned_column_from_column(String8 string, S64 start_column, Side side)
{
  S64 new_column = start_column;
  S64 delta = (!!side)*2 - 1;
  B32 found_text = 0;
  B32 found_non_space = 0;
  S64 start_off = delta < 0 ? delta : 0;
  for(S64 col = start_column+start_off; 1 <= col && col <= string.size+1; col += delta)
  {
    U8 byte = (col <= string.size) ? string.str[col-1] : 0;
    B32 is_non_space = !char_is_space(byte);
    B32 is_name = ui_char_is_scan_boundary(byte);
    if(((side == Side_Min) && (col == 1)) || 
       ((side == Side_Max) && (col == string.size+1)) ||
       (found_non_space && !is_non_space) || 
       (found_text && !is_name))
    {
      new_column = col + (!side && col != 1);  
      break;
    }
    else if (!found_text && is_name)
    {
      found_text = 1;
    }
    else if (!found_non_space && is_non_space)
    {
      found_non_space = 1;
    }
  }
  return new_column;
}

internal UI_TxtOp
ui_single_line_txt_op_from_event(Arena *arena, UI_Event *event, String8 string, TxtPt cursor, TxtPt mark)
{
  TxtPt next_cursor = cursor;
  TxtPt next_mark = mark;
  TxtRng range = {0};
  String8 replace = {0};
  String8 copy = {0};
  UI_TxtOpFlags flags = 0;
  Vec2S32 delta = event->delta_2s32;
  Vec2S32 original_delta = delta;
  
  //- rjf: resolve high-level delta into byte delta, based on unit
  switch(event->delta_unit)
  {
    default:{}break;
    case UI_EventDeltaUnit_Char:
    {
      // TODO(rjf): this should account for multi-byte characters in UTF-8... for now, just assume ASCII and
      // no-op
    }break;
    case UI_EventDeltaUnit_Word:
    {
      delta.x = (S32)ui_scanned_column_from_column(string, cursor.column, delta.x > 0 ? Side_Max : Side_Min) - cursor.column;
    }break;
    case UI_EventDeltaUnit_Line:
    case UI_EventDeltaUnit_Whole:
    case UI_EventDeltaUnit_Page:
    {
      S64 first_nonwhitespace_column = 1;
      for(U64 idx = 0; idx < string.size; idx += 1)
      {
        if(!char_is_space(string.str[idx]))
        {
          first_nonwhitespace_column = (S64)idx + 1;
          break;
        }
      }
      S64 home_dest_column = (cursor.column == first_nonwhitespace_column) ? 1 : first_nonwhitespace_column;
      delta.x = (delta.x > 0) ? ((S64)string.size+1 - cursor.column) : (home_dest_column - cursor.column);
    }break;
  }
  
  //- rjf: zero delta
  if(!txt_pt_match(cursor, mark) && event->flags & UI_EventFlag_ZeroDeltaOnSelect)
  {
    delta = v2s32(0, 0);
  }
  
  //- rjf: form next cursor
  if(txt_pt_match(cursor, mark) || !(event->flags & UI_EventFlag_ZeroDeltaOnSelect))
  {
    next_cursor.column += delta.x;
  }
  
  //- rjf: cap at line
  if(event->flags & UI_EventFlag_CapAtLine)
  {
    next_cursor.column = Clamp(1, next_cursor.column, (S64)(string.size+1));
  }
  
  //- rjf: in some cases, we want to pick a selection side based on the delta
  if(!txt_pt_match(cursor, mark) && event->flags & UI_EventFlag_PickSelectSide)
  {
    if(original_delta.x < 0 || original_delta.y < 0)
    {
      next_cursor = next_mark = txt_pt_min(cursor, mark);
    }
    else if(original_delta.x > 0 || original_delta.y > 0)
    {
      next_cursor = next_mark = txt_pt_max(cursor, mark);
    }
  }
  
  //- rjf: copying
  if(event->flags & UI_EventFlag_Copy)
  {
    if(cursor.line == mark.line)
    {
      copy = str8_substr(string, r1u64(cursor.column-1, mark.column-1));
      flags |= UI_TxtOpFlag_Copy;
    }
    else
    {
      flags |= UI_TxtOpFlag_Invalid;
    }
  }
  
  //- rjf: pasting
  if(event->flags & UI_EventFlag_Paste)
  {
    range = txt_rng(cursor, mark);
    replace = event->string; // command dispatch owns the single clipboard read
    next_cursor = next_mark = txt_pt(range.min.line, range.min.column+replace.size);
  }
  
  //- rjf: deletion
  if(event->flags & UI_EventFlag_Delete)
  {
    TxtPt new_pos = txt_pt_min(next_cursor, next_mark);
    range = txt_rng(next_cursor, next_mark);
    replace = str8_lit("");
    next_cursor = next_mark = new_pos;
  }
  
  //- rjf: stick mark to cursor, when we don't want to keep it in the same spot
  if(!(event->flags & UI_EventFlag_KeepMark))
  {
    next_mark = next_cursor;
  }
  
  //- rjf: insertion
  if(event->string.size != 0)
  {
    range = txt_rng(cursor, mark);
    replace = push_str8_copy(arena, event->string);
    next_cursor = next_mark = txt_pt(range.min.line, range.min.column + event->string.size);
  }
  
  //- rjf: determine if this event should be taken, based on bounds of cursor
  {
    if(next_cursor.column > string.size+1 || 1 > next_cursor.column || event->delta_2s32.y != 0)
    {
      flags |= UI_TxtOpFlag_Invalid;
    }
    next_cursor.column = Clamp(1, next_cursor.column, string.size+replace.size+1);
    next_mark.column = Clamp(1, next_mark.column, string.size+replace.size+1);
  }
  
  //- rjf: build+fill
  UI_TxtOp op = {0};
  {
    op.flags   = flags;
    op.replace = replace;
    op.copy    = copy;
    op.range   = range;
    op.cursor  = next_cursor;
    op.mark    = next_mark;
  }
  return op;
}

internal String8
ui_push_string_replace_range(Arena *arena, String8 string, Rng1S64 col_range, String8 replace)
{
  //- rjf: convert to offset range
  Rng1U64 range =
  {
    (U64)(col_range.min-1),
    (U64)(col_range.max-1),
  };
  
  //- rjf: clamp range
  if(range.min > string.size)
  {
    range.min = 0;
  }
  if(range.max > string.size)
  {
    range.max = string.size;
  }
  
  //- rjf: calculate new size
  U64 old_size = string.size;
  U64 new_size = old_size - (range.max - range.min) + replace.size;
  
  //- rjf: push+fill new string storage
  U8 *push_base = push_array(arena, U8, new_size);
  {
    MemoryCopy(push_base+0, string.str, range.min);
    MemoryCopy(push_base+range.min+replace.size, string.str+range.max, string.size-range.max);
    if(replace.str != 0)
    {
      MemoryCopy(push_base+range.min, replace.str, replace.size);
    }
  }
  
  String8 result = str8(push_base, new_size);
  return result;
}

////////////////////////////////
//~ rjf: Sizes

internal UI_Size
ui_size(UI_SizeKind kind, F32 value, F32 strictness)
{
  UI_Size size = {kind, value, strictness};
  return size;
}

////////////////////////////////
//~ rjf: Scroll Point Type Functions

internal UI_ScrollPt
ui_scroll_pt(S64 idx, F32 off)
{
  UI_ScrollPt pt = {idx, off};
  return pt;
}

internal void
ui_scroll_pt_target_idx(UI_ScrollPt *v, S64 idx)
{
  v->off = ui_scroll_pt_offset(*v) + (F32)(v->idx - idx);
  v->idx = idx;
  v->target_off = 0;
  v->remainder = 0;
}

internal void
ui_scroll_pt_clamp_idx(UI_ScrollPt *v, Rng1S64 range)
{
  range.max = Max(range.min, range.max);
  if(v->idx < range.min || v->idx > range.max ||
     (v->idx == range.max && v->target_off > 0) || range.min == range.max)
  {
    v->idx = Clamp(range.min, v->idx, range.max);
    v->target_off = v->off = v->remainder = 0;
  }
  if((v->idx == range.min && v->remainder < 0) ||
     (v->idx == range.max && v->remainder > 0)) { v->remainder = 0; }
  // Shrinking content must also bound the current animated position.
  v->off = Clamp((F32)(range.min-v->idx)-v->target_off, v->off,
                 (F32)(range.max-v->idx)-v->target_off);
}

internal F32
ui_scroll_pt_offset(UI_ScrollPt v)
{
  return v.target_off + v.off;
}

// delta is in the content's units (rows for lists, coordinates for pixel views).
// Adapted from RAD e8ecc312. Accumulate against the persistent target, not
// animation displacement. Keep the large index out of floating-point arithmetic.
internal void
ui_scroll_pt_scroll(UI_ScrollPt *v, F32 delta, Rng1S64 range, B32 snap)
{
  range.max = Max(range.min, range.max);
  ui_scroll_pt_clamp_idx(v, range);
  if(delta == 0) { return; }
  F64 amount = delta + (snap ? v->remainder + v->target_off : v->target_off);
  // Reject malformed or unrepresentable input before the float-to-integer cast.
  // The upper bound is exclusive because 2^63 cannot be represented by S64.
  if(!(amount >= -9223372036854775808.0 && amount < 9223372036854775808.0)) { return; }
  S64 whole = snap ? (S64)amount : (S64)floor_f64(amount);
  F64 fraction = amount - (F64)whole;
  S64 next_idx = v->idx;
  B32 clamped = 0;
  if(whole < range.min - v->idx) { next_idx = range.min; clamped = 1; }
  else if(whole > range.max - v->idx) { next_idx = range.max; clamped = 1; }
  else { next_idx += whole; }
  if((next_idx == range.min && fraction < 0) || (next_idx == range.max && fraction > 0))
  {
    clamped = 1;
  }
  if(clamped) { fraction = 0; }
  if(snap)
  {
    if(next_idx != v->idx || v->target_off != 0) { ui_scroll_pt_target_idx(v, next_idx); }
    v->remainder = fraction;
  }
  else
  {
    v->idx = next_idx;
    v->target_off = fraction;
    v->off = 0;
    v->remainder = 0;
  }
}

////////////////////////////////
//~ rjf: Boxes

internal B32
ui_box_is_nil(UI_Box *box)
{
  return box == 0 || box == &ui_nil_box;
}

internal B32
ui_box_is_scaled(UI_Box *box)
{
  return box->shown_rect.x1 > box->shown_rect.x0 && box->shown_rect.y1 > box->shown_rect.y0;
}

// From where `box` is laid out to where it is shown.
internal Mat3x3F32
ui_xform_from_scaled_box(UI_Box *box)
{
  Vec2F32 from = dim_2f32(box->rect), to = dim_2f32(box->shown_rect);
  Mat3x3F32 scale = make_scale_3x3f32(v2f32(to.x/Max(1.f, from.x), to.y/Max(1.f, from.y)));
  Mat3x3F32 to_origin = make_translate_3x3f32(v2f32(-box->rect.x0, -box->rect.y0));
  return mul_3x3f32(make_translate_3x3f32(box->shown_rect.p0), mul_3x3f32(scale, to_origin));
}

internal UI_BoxRec
ui_box_rec_df_skip_children(UI_Box *box, UI_Box *root, U64 sib_member_off)
{
  UI_BoxRec result = {0};
  result.next = &ui_nil_box;
  for(UI_Box *p = box; !ui_box_is_nil(p) && p != root; p = p->parent)
  {
    if(!ui_box_is_nil(*MemberFromOffset(UI_Box **, p, sib_member_off)))
    {
      result.next = *MemberFromOffset(UI_Box **, p, sib_member_off);
      break;
    }
    result.pop_count += 1;
  }
  return result;
}

internal UI_BoxRec
ui_box_rec_df(UI_Box *box, UI_Box *root, U64 sib_member_off, U64 child_member_off)
{
  UI_BoxRec result = {0};
  if(!ui_box_is_nil(*MemberFromOffset(UI_Box **, box, child_member_off)))
  {
    result.next = *MemberFromOffset(UI_Box **, box, child_member_off);
    result.push_count = 1;
  }
  else
  {
    result = ui_box_rec_df_skip_children(box, root, sib_member_off);
  }
  return result;
}

internal void
ui_box_list_push(Arena *arena, UI_BoxList *list, UI_Box *box)
{
  UI_BoxNode *n = push_array(arena, UI_BoxNode, 1);
  n->box = box;
  SLLQueuePush(list->first, list->last, n);
  list->count += 1;
}

////////////////////////////////
//~ rjf: State Building / Selecting

internal UI_State *
ui_state_alloc(void)
{
  Arena *arena = arena_alloc();
  UI_State *ui = push_array(arena, UI_State, 1);
  ui->arena = arena;
  ui->external_key = ui_key_from_string(ui_key_zero(), str8_lit("###external_interaction_key###"));
  ui->build_arenas[0] = arena_alloc();
  ui->build_arenas[1] = arena_alloc();
  ui->drag_state_arena = arena_alloc();
  ui->string_hover_arena = arena_alloc();
  ui->box_table_size = 4096;
  ui->box_table = push_array(arena, UI_BoxHashSlot, ui->box_table_size);
  ui->anim_slots_count = 4096;
  ui->anim_slots = push_array(arena, UI_AnimSlot, ui->anim_slots_count);
  ui->theme_pattern_cache_slots_count = 1024;
  ui->theme_pattern_cache_slots = push_array(arena, UI_ThemePatternCacheSlot, ui->theme_pattern_cache_slots_count);
  UI_InitStackNils(ui);
  return ui;
}

internal void
ui_state_release(UI_State *state)
{
  arena_release(state->string_hover_arena);
  arena_release(state->drag_state_arena);
  for(int i = 0; i < ArrayCount(state->build_arenas); i += 1)
  {
    arena_release(state->build_arenas[i]);
  }
  arena_release(state->arena);
}

internal UI_Box *
ui_root_from_state(UI_State *state)
{
  return state->root;
}

internal B32
ui_animating_from_state(UI_State *state)
{
  return state->is_animating;
}

internal void
ui_select_state(UI_State *state)
{
  ui_state = state;
}

internal UI_State *
ui_get_selected_state(void)
{
  return ui_state;
}

////////////////////////////////
//~ rjf: Implicit State Accessors/Mutators

//- rjf: per-frame info

internal Arena *
ui_build_arena(void)
{
  Arena *result = ui_state->build_arenas[ui_state->build_index%ArrayCount(ui_state->build_arenas)];
  return result;
}

internal WM_Window
ui_window(void)
{
  return ui_state->window;
}

internal Vec2F32
ui_mouse(void)
{
  return ui_state->mouse;
}

internal FNT_Tag
ui_icon_font(void)
{
  return ui_state->icon_info.icon_font;
}

internal String8
ui_icon_string_from_kind(UI_IconKind icon_kind)
{
  return ui_state->icon_info.icon_kind_text_map[icon_kind];
}

internal F32
ui_dt(void)
{
  return ui_state->animation_dt;
}

//- rjf: event pumping

internal B32
ui_next_event(UI_Event **ev)
{
  UI_EventList *events = ui_state->events;
  UI_EventNode *start_node = events->first;
  if(ev[0] != 0)
  {
    start_node = CastFromMember(UI_EventNode, v, ev[0]);
    start_node = start_node->next;
    ev[0] = 0;
  }
  if(start_node != 0)
  {
    UI_PermissionFlags perms = ui_top_permission_flags();
    for(UI_EventNode *n = start_node; n != 0; n = n->next)
    {
      if(n->v.edit_owner_key && n->v.edit_owner_key != ui_state->edit_consumer_key.u64[0]) { continue; }
      B32 good = 1;
      if(!(perms & UI_PermissionFlag_ClicksLeft) &&
         (n->v.kind == UI_EventKind_Press ||
          n->v.kind == UI_EventKind_Release) &&
         (n->v.key == WM_Key_LeftMouseButton))
      {
        good = 0;
      }
      if(!(perms & UI_PermissionFlag_ClicksMiddle) &&
         (n->v.kind == UI_EventKind_Press ||
          n->v.kind == UI_EventKind_Release) &&
         (n->v.key == WM_Key_MiddleMouseButton))
      {
        good = 0;
      }
      if(!(perms & UI_PermissionFlag_ClicksRight) &&
         (n->v.kind == UI_EventKind_Press ||
          n->v.kind == UI_EventKind_Release) &&
         (n->v.key == WM_Key_RightMouseButton))
      {
        good = 0;
      }
      if(!(perms & UI_PermissionFlag_ScrollX) && (n->v.kind == UI_EventKind_Scroll) && (n->v.delta_2f32.x != 0 || n->v.modifiers == WM_Modifier_Shift))
      {
        good = 0;
      }
      if(!(perms & UI_PermissionFlag_ScrollY) && (n->v.kind == UI_EventKind_Scroll) && n->v.delta_2f32.y != 0 && n->v.modifiers == 0)
      {
        good = 0;
      }
      if((n->v.kind == UI_EventKind_Press ||
          n->v.kind == UI_EventKind_Release ||
          n->v.kind == UI_EventKind_Navigate ||
          n->v.kind == UI_EventKind_Edit) &&
         (n->v.key != WM_Key_LeftMouseButton &&
          n->v.key != WM_Key_MiddleMouseButton &&
          n->v.key != WM_Key_RightMouseButton))
      {
        if((perms & UI_PermissionFlag_Keyboard) == UI_PermissionFlag_KeyboardSecondary)
        {
          good = !!(n->v.flags & UI_EventFlag_Secondary);
        }
        else if(!(perms & UI_PermissionFlag_Keyboard))
        {
          good = 0;
        }
      }
      else if(!(perms & UI_PermissionFlag_Text) && (n->v.kind == UI_EventKind_Text))
      {
        good = 0;
      }
      if(good)
      {
        ev[0] = &n->v;
        break;
      }
    }
  }
  B32 result = !!ev[0];
  return result;
}

internal void
ui_eat_event(UI_Event *ev)
{
  if(ev != 0)
  {
    UI_EventNode *n = CastFromMember(UI_EventNode, v, ev);
    ui_eat_event_node(ui_state->events, n);
  }
}

//- rjf: event consumption helpers

internal B32
ui_key_press(WM_Modifiers mods, WM_Key key)
{
  B32 result = 0;
  for(UI_Event *evt = 0; ui_next_event(&evt);)
  {
    if(evt->kind == UI_EventKind_Press && evt->key == key && evt->modifiers == mods)
    {
      result = 1;
      ui_eat_event(evt);
      break;
    }
  }
  return result;
}

internal B32
ui_key_release(WM_Modifiers mods, WM_Key key)
{
  B32 result = 0;
  for(UI_Event *evt = 0; ui_next_event(&evt);)
  {
    if(evt->kind == UI_EventKind_Release && evt->key == key && evt->modifiers == mods)
    {
      result = 1;
      ui_eat_event(evt);
      break;
    }
  }
  return result;
}

internal B32
ui_text(U32 character)
{
  B32 result = 0;
  Temp scratch = scratch_begin(0, 0);
  String8 character_text = str8_from_32(scratch.arena, str32(&character, 1));
  for(UI_Event *evt = 0; ui_next_event(&evt);)
  {
    if(evt->kind == UI_EventKind_Text && str8_match(character_text, evt->string, 0))
    {
      result = 1;
      ui_eat_event(evt);
      break;
    }
  }
  scratch_end(scratch);
  return result;
}

internal B32
ui_slot_press(UI_EventActionSlot slot)
{
  B32 result = 0;
  for(UI_Event *evt = 0; ui_next_event(&evt);)
  {
    if(evt->kind == UI_EventKind_Press && evt->slot == slot)
    {
      result = 1;
      ui_eat_event(evt);
      break;
    }
  }
  return result;
}

// A name field outside the focus tree (a sidebar's) claims the keyboard for
// each build it's in; the claim holds into the next build, so views built
// before it that frame, and the host's routing between frames, see it. A
// field that stops being built keeps it for that one more build.
internal void
ui_take_text_field_focus(void)
{
  ui_state->text_field_focus_build_index = ui_state->build_index;
}

internal B32
ui_text_field_focus_in(UI_State *state)
{
  return state->text_field_focus_build_index != 0 && state->text_field_focus_build_index+1 >= state->build_index;
}

internal void
ui_release_text_field_focus(void)
{
  ui_state->text_field_focus_build_index = 0;
}

internal B32
ui_text_field_focus(void)
{
  return ui_text_field_focus_in(ui_state);
}

//- rjf: autocomplete info

internal void
ui_set_autocomplete_string(String8 string)
{
  ui_state->autocomplete_string = push_str8_copy(ui_build_arena(), string);
}

internal String8
ui_autocomplete_string(void)
{
  return ui_state->autocomplete_string;
}

internal String8
ui_autocomplete(void)
{
  String8 result = ui_state->autocomplete_string;
  MemoryZeroStruct(&ui_state->autocomplete_string);
  return result;
}

//- rjf: drag data

internal Vec2F32
ui_drag_start_mouse(void)
{
  return ui_state->drag_start_mouse;
}

internal Vec2F32
ui_drag_delta(void)
{
  return sub_2f32(ui_mouse(), ui_state->drag_start_mouse);
}

internal void
ui_store_drag_data(String8 string)
{
  arena_clear(ui_state->drag_state_arena);
  ui_state->drag_state_data = push_str8_copy(ui_state->drag_state_arena, string);
}

internal String8
ui_get_drag_data(U64 min_required_size)
{
  if(ui_state->drag_state_data.size < min_required_size)
  {
    Temp scratch = scratch_begin(0, 0);
    String8 str = {push_array(scratch.arena, U8, min_required_size), min_required_size};
    ui_store_drag_data(str);
    scratch_end(scratch);
  }
  return ui_state->drag_state_data;
}

//- rjf: hovered string info

internal B32
ui_string_hover_active(void)
{
  return (ui_state->build_index > 0 && ui_state->string_hover_build_index >= ui_state->build_index-1 &&
          now_time_us() >= ui_state->string_hover_begin_us + 500000);
}

internal U64
ui_string_hover_begin_time_us(void)
{
  return ui_state->string_hover_begin_us;
}

internal DR_FStrList
ui_string_hover_fstrs(Arena *arena)
{
  DR_FStrList result = dr_fstrs_copy(arena, &ui_state->string_hover_fstrs);
  return result;
}

//- rjf: interaction keys

internal UI_Key
ui_hot_key(void)
{
  return ui_state->hot_box_key;
}

internal UI_Key
ui_active_key(UI_MouseButtonKind button_kind)
{
  return ui_state->active_box_key[button_kind];
}

internal UI_Key
ui_drop_hot_key(void)
{
  return ui_state->drop_hot_box_key;
}

//- rjf: controls over interaction

internal void
ui_kill_action(void)
{
  for EachEnumVal(UI_MouseButtonKind, k)
  {
    ui_state->active_box_key[k] = ui_key_zero();
  }
}

//- rjf: box cache lookup

internal UI_Box *
ui_box_from_key(UI_Key key)
{
  ProfBeginFunction();
  UI_Box *result = &ui_nil_box;
  if(!ui_key_match(key, ui_key_zero()))
  {
    U64 slot = key.u64[0] % ui_state->box_table_size;
    for(UI_Box *b = ui_state->box_table[slot].hash_first; !ui_box_is_nil(b); b = b->hash_next)
    {
      if(ui_key_match(b->key, key))
      {
        result = b;
        break;
      }
    }
  }
  ProfEnd();
  return result;
}

////////////////////////////////
//~ rjf: Top-Level Building API

internal void
ui_begin_build(WM_Window window, UI_EventList *events, UI_IconInfo *icon_info, UI_Theme *theme, UI_AnimationInfo *animation_info, F32 real_dt, F32 animation_dt)
{
  //- rjf: reset per-build ui state
  {
    UI_InitStacks(ui_state);
    ui_state->root = &ui_nil_box;
    ui_state->is_animating = 0;
    ui_state->clipboard_copy_key = ui_key_zero();
    ui_state->last_build_box_count = ui_state->build_box_count;
    ui_state->build_box_count = 0;
    ui_state->tooltip_open = 0;
    for EachElement(i, ui_state->menus) { ui_state->menus[i].changed = ui_state->menus[i].touched = 0; }
    ui_state->first_popup_part = 0;
    ui_state->default_animation_rate = 1 - pow_f32(2, (-60.f * ui_state->animation_dt));
    ui_state->tooltip_can_overflow_window = 0;
    ui_state->tooltip_anchor_key = ui_key_zero();
    ui_state->tags_key_stack_top = ui_state->tags_key_stack_free = 0;
    ui_state->theme_scope_top = ui_state->theme_scope_free = 0;
    ui_state->fill = 0;
    ui_state->fill_depth = 0;
    ui_state->tags_cache_slots_count = 512;
    ui_state->tags_cache_slots = push_array(ui_build_arena(), UI_TagsCacheSlot, ui_state->tags_cache_slots_count);
    ui_state->autocomplete_string = str8_zero();
  }
  
  //- rjf: prune unused animation nodes
  ProfScope("ui prune unused animation nodes")
  {
    for(UI_AnimNode *n = ui_state->lru_anim_node, *next = &ui_nil_anim_node; n != &ui_nil_anim_node && n != 0; n = next)
    {
      next = n->lru_next;
      if(n->last_touched_build_index+2 < ui_state->build_index)
      {
        U64 slot_idx = n->key.u64[0]%ui_state->anim_slots_count;
        UI_AnimSlot *slot = &ui_state->anim_slots[slot_idx];
        DLLRemove_NPZ(&ui_nil_anim_node, slot->first, slot->last, n, slot_next, slot_prev);;
        DLLRemove_NPZ(&ui_nil_anim_node, ui_state->lru_anim_node, ui_state->mru_anim_node, n, lru_next, lru_prev);
        SLLStackPush_N(ui_state->free_anim_node, n, slot_next);
      }
      else
      {
        break;
      }
    }
  }
  
  //- rjf: prune unused theme pattern cache nodes
  ProfScope("ui prune unused theme pattern cache")
  {
    for(UI_ThemePatternCacheNode *n = ui_state->lru_theme_pattern_cache_node, *next = 0; n != 0; n = next)
    {
      next = n->lru_next;
      if(n->last_build_index_accessed+2 < ui_state->build_index)
      {
        U64 slot_idx = n->key.u64[0]%ui_state->theme_pattern_cache_slots_count;
        UI_ThemePatternCacheSlot *slot = &ui_state->theme_pattern_cache_slots[slot_idx];
        DLLRemove_NP(slot->first, slot->last, n, slot_next, slot_prev);
        DLLRemove_NP(ui_state->lru_theme_pattern_cache_node, ui_state->mru_theme_pattern_cache_node, n, lru_next, lru_prev);
        SLLStackPush_N(ui_state->theme_pattern_cache_node_free, n, slot_next);
      }
      else
      {
        break;
      }
    }
  }
  
  //- rjf: detect mouse-moves
  for(UI_EventNode *n = events->first; n != 0; n = n->next)
  {
    if(n->v.kind == UI_EventKind_MouseMove)
    {
      ui_state->last_time_mousemoved_us = now_time_us();
    }
  }
  
  //- rjf: detect external press & holds
  for EachEnumVal(UI_MouseButtonKind, k)
  {
    if(ui_key_match(ui_state->active_box_key[k], ui_key_zero()) && wm_key_is_down(WM_Key_LeftMouseButton+k))
    {
      ui_state->active_box_key[k] = ui_state->external_key;
    }
    else if(ui_key_match(ui_state->active_box_key[k], ui_state->external_key) && !wm_key_is_down(WM_Key_LeftMouseButton+k))
    {
      ui_state->active_box_key[k] = ui_key_zero();
    }
  }
  
  //- rjf: fill build phase parameters
  {
    ui_state->theme = theme;
    ui_state->events = events;
    ui_state->window = window;
    ui_state->mouse = (wm_window_facts(window)->focused || ui_state->last_time_mousemoved_us+500000 >= now_time_us()) ? wm_mouse_from_window(window) : v2f32(-100, -100);
    dr_set_raster_scale(wm_window_facts(window)->backing_scale);
    ui_state->animation_dt = animation_dt;
    MemoryZeroStruct(&ui_state->icon_info);
    ui_state->icon_info.icon_font = icon_info->icon_font;
    for(UI_IconKind icon_kind = UI_IconKind_Null;
        icon_kind < UI_IconKind_COUNT;
        icon_kind = (UI_IconKind)(icon_kind + 1))
    {
      ui_state->icon_info.icon_kind_text_map[icon_kind] = push_str8_copy(ui_build_arena(), icon_info->icon_kind_text_map[icon_kind]);
    }
    MemoryCopyStruct(&ui_state->animation_info, animation_info);
  }
  
  //- rjf: do default navigation
  {
    Temp scratch = scratch_begin(0, 0);
    if(!ui_key_match(ui_state->default_nav_root_key, ui_key_zero()))
    {
      UI_Box *nav_root = ui_box_from_key(ui_state->default_nav_root_key);
      if(!ui_box_is_nil(nav_root))
      {
        //- rjf: no child has the active focus -> do navigation at this layer
        if(ui_key_match(ui_key_zero(), nav_root->default_nav_focus_active_key))
        {
          for(;;)
          {
            B32 moved = 0;
            UI_Box *focus_box = ui_box_from_key(nav_root->default_nav_focus_next_hot_key);
            UI_BoxList next_focus_box_candidates = {0};
            
            // rjf: gather & consume events & nav actions
            // One key a pass: a slow frame holds several, and each is a step.
            // Those after an accept don't change what it accepts.
            B32 nav_next = 0;
            B32 nav_prev = 0;
            Axis2 axis_lock = Axis2_Invalid;
            for(UI_Event *evt = 0; ui_next_event(&evt);)
            {
              if(evt->kind == UI_EventKind_Press && evt->slot == UI_EventActionSlot_Accept)
              {
                break;
              }
              if(!(evt->flags & UI_EventFlag_SkipDefaultFocusNav) &&
                 evt->kind == UI_EventKind_Press &&
                 evt->key == WM_Key_Tab)
              {
                if(evt->modifiers == 0)
                {
                  nav_next = 1;
                  ui_eat_event(evt);
                  break;
                }
                if(evt->modifiers == WM_Modifier_Shift)
                {
                  nav_prev = 1;
                  ui_eat_event(evt);
                  break;
                }
              }
            }
            for(UI_EventNode *node = events->first, *next = 0; node != 0 && !nav_next && !nav_prev; node = next)
            {
              next = node->next;
              B32 taken = 0;
              if(node->v.kind == UI_EventKind_Press && node->v.slot == UI_EventActionSlot_Accept)
              {
                break;
              }
              if(node->v.flags & UI_EventFlag_SkipDefaultFocusNav)
              {
                continue;
              }
              if(node->v.delta_2s32.x == 0 && node->v.delta_2s32.y == 0)
              {
                continue;
              }
              if(((node->v.delta_2s32.x > 0 && nav_root->flags & UI_BoxFlag_DefaultFocusNavX) || node->v.delta_2s32.x == 0) &&
                 ((node->v.delta_2s32.y > 0 && nav_root->flags & UI_BoxFlag_DefaultFocusNavY) || node->v.delta_2s32.y == 0))
              {
                taken = 1;
                nav_next = 1;
              }
              if(((node->v.delta_2s32.x < 0 && nav_root->flags & UI_BoxFlag_DefaultFocusNavX) || node->v.delta_2s32.x == 0) &&
                 ((node->v.delta_2s32.y < 0 && nav_root->flags & UI_BoxFlag_DefaultFocusNavY) || node->v.delta_2s32.y == 0))
              {
                taken = 1;
                nav_prev = 1;
              }
              if(node->v.flags & UI_EventFlag_ExplicitDirectional)
              {
                axis_lock = node->v.delta_2s32.x != 0 ? Axis2_X : Axis2_Y;
              }
              if(taken)
              {
                ui_eat_event_node(events, node);
              }
            }
            
            // rjf: [+] directional movement
            if(nav_next)
            {
              UI_Box *search_start = ui_box_is_nil(focus_box) ? nav_root : focus_box;
              U64 moved_in_axis[Axis2_COUNT] = {0};
              moved = 1;
              for(UI_Box *box = search_start;;)
              {
                if(box != search_start && !(box->flags & UI_BoxFlag_FocusNavSkip) && (box->flags & UI_BoxFlag_Clickable || ui_box_is_nil(box)) && (axis_lock == Axis2_Invalid || moved_in_axis[axis_lock] > 0))
                {
                  ui_box_list_push(scratch.arena, &next_focus_box_candidates, box);
                  if(axis_lock == Axis2_Invalid || moved_in_axis[axis_lock] > 1)
                  {
                    break;
                  }
                }
                UI_Box *last_box = box;
                if(!ui_box_is_nil(box->first))
                {
                  moved_in_axis[box->child_layout_axis] += 1;
                  box = box->first;
                }
                else for(UI_Box *p = box; !ui_box_is_nil(p) && p != nav_root; p = p->parent)
                {
                  if(!ui_box_is_nil(p->next))
                  {
                    moved_in_axis[p->parent->child_layout_axis] += 1;
                    box = p->next;
                    break;
                  }
                }
                if(last_box == box)
                {
                  ui_box_list_push(scratch.arena, &next_focus_box_candidates, &ui_nil_box);
                  break;
                }
              }
            }
            
            // rjf: [-] directional movement
            if(nav_prev)
            {
              UI_Box *search_start = ui_box_is_nil(focus_box) ? nav_root : focus_box;
              U64 moved_in_axis[Axis2_COUNT] = {0};
              moved = 1;
              for(UI_Box *box = search_start;;)
              {
                if(box != search_start && !(box->flags & UI_BoxFlag_FocusNavSkip) && (box->flags & UI_BoxFlag_Clickable || ui_box_is_nil(box)) && (axis_lock == Axis2_Invalid || moved_in_axis[axis_lock] > 0))
                {
                  ui_box_list_push(scratch.arena, &next_focus_box_candidates, box);
                  if(axis_lock == Axis2_Invalid || moved_in_axis[axis_lock] > 1)
                  {
                    break;
                  }
                }
                UI_Box *last_box = box;
                UI_Box *root_descendant = &ui_nil_box;
                if(box == nav_root && box == search_start)
                {
                  for(UI_Box *d = box->last; !ui_box_is_nil(d); d = d->last)
                  {
                    moved_in_axis[d->parent->child_layout_axis] += 1;
                    root_descendant = d;
                  }
                }
                UI_Box *prev_descendant = &ui_nil_box;
                for(UI_Box *d = box->prev; !ui_box_is_nil(d); d = d->last)
                {
                  moved_in_axis[d->parent->child_layout_axis] += 1;
                  prev_descendant = d;
                }
                if(!ui_box_is_nil(root_descendant))
                {
                  box = root_descendant;
                }
                else if(!ui_box_is_nil(prev_descendant))
                {
                  box = prev_descendant;
                }
                else if(box->parent != nav_root)
                {
                  moved_in_axis[box->parent->child_layout_axis] += 1;
                  box = box->parent;
                }
                if(box == last_box)
                {
                  ui_box_list_push(scratch.arena, &next_focus_box_candidates, &ui_nil_box);
                  break;
                }
              }
            }
            
            // rjf: scan candidates and grab next focus box
            UI_Box *next_focus_box = focus_box;
            F32 best_distance_from_start = 1000000;
            for(UI_BoxNode *n = next_focus_box_candidates.first; n != 0; n = n->next)
            {
              UI_Box *box = n->box;
              F32 distance_from_start = 0;
              if(axis_lock != Axis2_Invalid)
              {
                distance_from_start = abs_f32(center_2f32(box->rect).v[axis2_flip(axis_lock)] - center_2f32(focus_box->rect).v[axis2_flip(axis_lock)]);
              }
              if(distance_from_start < best_distance_from_start && box != focus_box)
              {
                next_focus_box = box;
                best_distance_from_start = distance_from_start;
              }
            }
            
            // rjf: commit next focus box
            nav_root->default_nav_focus_next_hot_key = next_focus_box->key;
            
            // rjf: no movement -> break
            if(moved == 0)
            {
              break;
            }
            if(ui_menu_level_from_box(nav_root) >= 0) { ui_state->menu_pointer_leads = 0; }
          }
        }
        
        //- rjf: some child has the active focus -> accept escape keys to pop from the active key stack
        if(!ui_key_match(ui_key_zero(), nav_root->default_nav_focus_active_key))
        {
          for(;ui_slot_press(UI_EventActionSlot_Cancel);)
          {
            UI_Box *prev_focus_root = nav_root;
            for(UI_Box *focus_root = ui_box_from_key(nav_root->default_nav_focus_active_key);
                !ui_box_is_nil(focus_root);)
            {
              UI_Box *next_focus_root = ui_box_from_key(focus_root->default_nav_focus_active_key);
              if(ui_box_is_nil(next_focus_root))
              {
                prev_focus_root->default_nav_focus_next_active_key = ui_key_zero();
                break;
              }
              else
              {
                prev_focus_root = focus_root;
                focus_root = next_focus_root;
              }
            }
          }
        }
      }
    }
    ui_state->default_nav_root_key = ui_key_zero();
    scratch_end(scratch);
  }
  
  //- rjf: next-default-nav-focus keys -> current-default-nav-focus-keys
  for(U64 slot_idx = 0; slot_idx < ui_state->box_table_size; slot_idx += 1)
  {
    for(UI_Box *box = ui_state->box_table[slot_idx].hash_first;
        !ui_box_is_nil(box);
        box = box->hash_next)
    {
      box->default_nav_focus_hot_key = box->default_nav_focus_next_hot_key;
      box->default_nav_focus_active_key = box->default_nav_focus_next_active_key;
    }
  }
  
  //- rjf: build top-level root
  {
    Rng2F32 window_rect = wm_window_facts(window)->client_rect;
    Vec2F32 window_rect_size = dim_2f32(window_rect);
    ui_set_next_fixed_width(window_rect_size.x);
    ui_set_next_fixed_height(window_rect_size.y);
    ui_set_next_child_layout_axis(Axis2_X);
    UI_Box *root = ui_build_box_from_stringf(0, "###%I64x", window.u64[0]);
    ui_push_parent(root);
    ui_state->root = root;
  }
  
  //- rjf: setup parent box for tooltip
  UI_FixedX(ui_state->mouse.x+15.f) UI_FixedY(ui_state->mouse.y+15.f) UI_PrefWidth(ui_children_sum(1.f)) UI_PrefHeight(ui_children_sum(1.f))
  {
    ui_set_next_child_layout_axis(Axis2_Y);
    ui_state->tooltip_root = ui_build_box_from_stringf(0, "###tooltip_%I64x", window.u64[0]);
  }
  
  //- setup parent boxes for the open menus
  // The top one first: of boxes that overlap, the first built is in front.
  {
    B32 on_top = 1;
    for(U32 i = UI_MENU_LEVELS; i-- > 0;)
    {
      UI_Menu *menu = &ui_state->menus[i];
      menu->open = menu->next_open;
      menu->key = menu->next_key;
      menu->anchor_key = menu->next_anchor_key;
      if(i > 0 && !menu->open) { menu->root = &ui_nil_box; menu->open_t = 0; continue; }
      UI_Box *anchor_box = ui_box_from_key(menu->anchor_key);
      if(!ui_box_is_nil(anchor_box))
      {
        menu->anchor_last_pos = anchor_box->rect.p0;
      }
      Vec2F32 anchor = add_2f32(menu->anchor_last_pos, menu->anchor_off);
      UI_FixedX(anchor.x) UI_FixedY(anchor.y) UI_PrefWidth(ui_children_sum(1.f)) UI_PrefHeight(ui_children_sum(1.f))
        UI_Focus(on_top ? UI_FocusKind_On : UI_FocusKind_Off)
        UI_Squish(0.1f-menu->open_t*0.1f)
        UI_Transparency(1-menu->open_t)
      {
        ui_set_next_child_layout_axis(Axis2_Y);
        menu->root = ui_build_box_from_stringf(UI_BoxFlag_Clickable|
                                               UI_BoxFlag_SquishAnchored|
                                               UI_BoxFlag_DrawDropShadow|
                                               (menu->open*UI_BoxFlag_DefaultFocusNavY),
                                               "###ctx_menu_%I64x_%u", window.u64[0], i);
      }
      if(menu->opening)
      {
        menu->opening = 0;
        menu->leftward = i > 0 && ui_state->menus[i-1].leftward;
        menu->revealed_key = ui_key_zero();
        // One that is opened again has the item last chosen in it.
        if(i > 0)
        {
          menu->root->default_nav_focus_hot_key = menu->root->default_nav_focus_next_hot_key = ui_key_zero();
          menu->root->default_nav_focus_active_key = menu->root->default_nav_focus_next_active_key = ui_key_zero();
        }
        menu->root->view_off = menu->root->view_off_target = v2f32(0, 0);
      }
      if(menu->open) { on_top = 0; }
    }
  }
  
  //- rjf: reset hot if we don't have an active widget
  {
    B32 has_active = 0;
    for EachEnumVal(UI_MouseButtonKind, k)
    {
      if(!ui_key_match(ui_state->active_box_key[k], ui_key_zero()))
      {
        has_active = 1;
      }
    }
    if(!has_active)
    {
      ui_state->hot_box_key = ui_key_zero();
    }
  }
  
  //- rjf: reset drop-hot key
  {
    ui_state->drop_hot_box_key = ui_key_zero();
  }
  
  //- rjf: reset active if our active box is disabled
  for EachEnumVal(UI_MouseButtonKind, k)
  {
    if(!ui_key_match(ui_state->active_box_key[k], ui_key_zero()))
    {
      UI_Box *box = ui_box_from_key(ui_state->active_box_key[k]);
      if(!ui_box_is_nil(box) && box->flags & UI_BoxFlag_Disabled)
      {
        ui_state->active_box_key[k] = ui_key_zero();
      }
    }
  }
  
  //- rjf: reset active keys if they have been pruned
  for EachEnumVal(UI_MouseButtonKind, k)
  {
    UI_Box *box = ui_box_from_key(ui_state->active_box_key[k]);
    if(ui_box_is_nil(box))
    {
      ui_state->active_box_key[k] = ui_key_zero();
    }
  }
  
  //- escape closes the top menu, and so does the left arrow if it is beside another
  for(S32 top = ui_menu_top(ui_state); top >= 0; top = ui_menu_top(ui_state))
  {
    B32 close = ui_slot_press(UI_EventActionSlot_Cancel);
    if(!close && top > 0 && ui_key_match(ui_state->menus[top].root->default_nav_focus_active_key, ui_key_zero()))
    {
      close = ui_menu_arrow(-1);
    }
    if(!close) { break; }
    ui_menus_close_from(top);
    ui_state->menu_pointer_leads = 0;
  }
}

internal void
ui_end_build(void)
{
  ProfBeginFunction();
  
  //- rjf: prune untouched or transient boxes in the cache
  ProfScope("ui prune unused boxes")
  {
    for(U64 slot_idx = 0; slot_idx < ui_state->box_table_size; slot_idx += 1)
    {
      for(UI_Box *box = ui_state->box_table[slot_idx].hash_first, *next = 0;
          !ui_box_is_nil(box);
          box = next)
      {
        next = box->hash_next;
        if(box->last_touched_build_index < ui_state->build_index ||
           ui_key_match(box->key, ui_key_zero()))
        {
          DLLRemove_NPZ(&ui_nil_box, ui_state->box_table[slot_idx].hash_first, ui_state->box_table[slot_idx].hash_last, box, hash_next, hash_prev);
          SLLStackPush(ui_state->first_free_box, box);
        }
      }
    }
  }
  
  //- rjf: layout box tree
  ProfScope("ui box tree layout")
  {
    for(Axis2 axis = (Axis2)0; axis < Axis2_COUNT; axis = (Axis2)(axis + 1))
    {
      ui_layout_root(ui_state->root, axis);
    }
  }
  
  //- close the menus nothing was built for
  for EachElement(i, ui_state->menus)
  {
    UI_Menu *menu = &ui_state->menus[i];
    if(menu->open && !menu->touched && !menu->changed) { ui_menus_close_from((U32)i); break; }
  }
  
  //- rjf: anchor tooltips
  if(!ui_key_match(ui_state->tooltip_anchor_key, ui_key_zero()))
  {
    UI_Box *anchor_box = ui_box_from_key(ui_state->tooltip_anchor_key);
    if(!ui_box_is_nil(anchor_box))
    {
      Vec2F32 dim = dim_2f32(ui_state->tooltip_root->rect);
      ui_state->tooltip_root->fixed_position.x = ui_state->tooltip_root->rect.x0 = anchor_box->rect.x0;
      ui_state->tooltip_root->fixed_position.y = ui_state->tooltip_root->rect.y0 = anchor_box->rect.y1 + anchor_box->font_size*0.5f;
      ui_state->tooltip_root->rect.x1 = ui_state->tooltip_root->rect.x0 + dim.x;
      ui_state->tooltip_root->rect.y1 = ui_state->tooltip_root->rect.y0 + dim.y;
    }
    else
    {
      ui_state->tooltip_root->rect.x0 = 10000;
      ui_state->tooltip_root->rect.y0 = 10000;
    }
  }
  
  //- rjf: ensure special floating roots are within screen bounds
  // Each menu after the one it is beside, whose place it takes its own from.
  for(U64 idx = 0; idx < 1+UI_MENU_LEVELS; idx += 1)
  {
    UI_Menu *menu = idx > 0 ? &ui_state->menus[idx-1] : 0;
    UI_Box *root = menu ? menu->root : ui_state->tooltip_root;
    B32 force_contain = menu || !ui_state->tooltip_can_overflow_window;
    if(!ui_box_is_nil(root))
    {
      Rng2F32 window_rect = menu ? ui_menu_bounds() : wm_window_facts(ui_window())->client_rect;
      if(menu) { ui_menu_fit(menu, dim_2f32(window_rect)); }
      if(menu && menu->touched && !menu->changed) { ui_menu_stick(menu, window_rect); }
      if(root == ui_state->tooltip_root && ui_state->tooltip_bounds.x1 > ui_state->tooltip_bounds.x0)
      {
        window_rect = ui_state->tooltip_bounds;
      }
      Rng2F32 root_rect = root->rect;
      if(root == ui_state->tooltip_root && force_contain)
      {
        // Leave room for the card's outward border stroke. Its measured root
        // includes the card, so containment applies to the visible tooltip.
        F32 inset = Min(2.f, Min(dim_2f32(window_rect).x, dim_2f32(window_rect).y)*0.5f);
        window_rect = pad_2f32(window_rect, -inset);
        Vec2F32 limit = dim_2f32(window_rect);
        for(Axis2 axis = Axis2_X; axis < Axis2_COUNT; axis = (Axis2)(axis+1))
        {
          if(root->fixed_size.v[axis] > limit.v[axis])
          {
            root->pref_size[axis] = ui_px(limit.v[axis], 1);
            root->fixed_size.v[axis] = limit.v[axis];
            root_rect.p1.v[axis] = root_rect.p0.v[axis]+limit.v[axis];
            F32 remaining = limit.v[axis];
            for(UI_Box *card = root->first; !ui_box_is_nil(card); card = card->next)
            {
              F32 size = Min(card->fixed_size.v[axis], remaining);
              if(size < card->fixed_size.v[axis])
              {
                card->pref_size[axis] = ui_px(size, 1);
                card->flags |= UI_BoxFlag_Clip;
              }
              if(axis == root->child_layout_axis) { remaining -= size; }
            }
          }
        }
        if(root_rect.y1 > window_rect.y1)
        {
          UI_Box *anchor = ui_box_from_key(ui_state->tooltip_anchor_key);
          // Cursor roots start 15px below the pointer (ui_begin_build);
          // subtract twice that offset to leave the same gap above it.
          F32 above = ui_box_is_nil(anchor) ? root_rect.y0-30.f : anchor->rect.y0-anchor->font_size*0.5f;
          above -= dim_2f32(root_rect).y;
          if(above >= window_rect.y0)
          { root_rect = shift_2f32(root_rect, v2f32(0, above-root_rect.y0)); }
        }
      }
      U32 layer = menu ? WM_PopupLayer_Menu : WM_PopupLayer_Tooltip;
      UI_Key group = menu ? menu->key : root->key;
      root_rect = shift_2f32(root_rect, ui_popup_offset(group, layer));
      Vec2F32 shift_down =
      {
        -ClampBot(0, root_rect.x1 - window_rect.x1) * (force_contain),
        -ClampBot(0, root_rect.y1 - window_rect.y1) * (force_contain),
      };
      Rng2F32 new_root_rect = shift_2f32(root_rect, shift_down);
      Vec2F32 shift_up =
      {
        ClampBot(0, window_rect.x0 - new_root_rect.x0) * (force_contain),
        ClampBot(0, window_rect.y0 - new_root_rect.y0) * (force_contain),
      };
      new_root_rect = shift_2f32(new_root_rect, shift_up);
      root->fixed_position = new_root_rect.p0;
      root->fixed_size = dim_2f32(new_root_rect);
      root->rect = new_root_rect;
      for(Axis2 axis = (Axis2)0; axis < Axis2_COUNT; axis = (Axis2)(axis + 1))
      {
        ui_calc_sizes_standalone__in_place(root, axis);
        ui_calc_sizes_upwards_dependent__in_place(root, axis);
        ui_calc_sizes_downwards_dependent__in_place(root, axis);
        ui_layout_enforce_constraints__in_place(root, axis);
        ui_layout_position__in_place(root, axis);
      }
      if(menu && menu->open) { ui_menu_reveal(menu); }
    }
  }
  
  //- rjf: enforce child-rounding
  {
    for(U64 slot_idx = 0; slot_idx < ui_state->box_table_size; slot_idx += 1)
    {
      for(UI_Box *box = ui_state->box_table[slot_idx].hash_first;
          !ui_box_is_nil(box);
          box = box->hash_next)
      {
        if(box->flags & UI_BoxFlag_RoundChildrenByParent)
        {
          for(UI_Box *b = box; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, box).next)
          {
            if(floor_f32(b->rect.x0) <= floor_f32(box->rect.x0) &&
               floor_f32(b->rect.y0) <= floor_f32(box->rect.y0))
            {
              b->corner_radii[Corner_00] = box->corner_radii[Corner_00];
            }
            if(floor_f32(b->rect.x1) >= floor_f32(box->rect.x1) &&
               floor_f32(b->rect.y0) <= floor_f32(box->rect.y0))
            {
              b->corner_radii[Corner_10] = box->corner_radii[Corner_10];
            }
            if(floor_f32(b->rect.x0) <= floor_f32(box->rect.x0) &&
               floor_f32(b->rect.y1) >= floor_f32(box->rect.y1))
            {
              b->corner_radii[Corner_01] = box->corner_radii[Corner_01];
            }
            if(floor_f32(b->rect.x1) >= floor_f32(box->rect.x1) &&
               floor_f32(b->rect.y1) >= floor_f32(box->rect.y1))
            {
              b->corner_radii[Corner_11] = box->corner_radii[Corner_11];
            }
          }
          box->first->corner_radii[Corner_00] = box->corner_radii[Corner_00];
          box->first->corner_radii[Corner_10] = box->corner_radii[Corner_10];
          box->last->corner_radii[Corner_01] = box->corner_radii[Corner_01];
          box->last->corner_radii[Corner_11] = box->corner_radii[Corner_11];
        }
      }
    }
  }
  
  ui_pointer_holder_update();

  //- rjf: animate
  ProfScope("animate")
  {
    for(U64 slot_idx = 0; slot_idx < ui_state->anim_slots_count; slot_idx += 1)
    {
      for(UI_AnimNode *n = ui_state->anim_slots[slot_idx].first;
          n != &ui_nil_anim_node && n != 0;
          n = n->slot_next)
      {
        n->current += (n->params.target - n->current) * n->params.rate;
        ui_state->is_animating = (ui_state->is_animating || abs_f32(n->params.target - n->current) > n->params.epsilon);
      }
    }
    F32 fast_rate = ui_state->default_animation_rate;
    F32 slow_rate = 1 - pow_f32(2, (-30.f * ui_state->animation_dt));
    for(U64 slot_idx = 0; slot_idx < ui_state->theme_pattern_cache_slots_count; slot_idx += 1)
    {
      for(UI_ThemePatternCacheNode *n = ui_state->theme_pattern_cache_slots[slot_idx].first;
          n != 0;
          n = n->slot_next)
      {
        for EachIndex(idx, 4)
        {
          n->current_rgba.v[idx] += (n->target_rgba.v[idx] - n->current_rgba.v[idx]) * slow_rate;
          ui_state->is_animating = (ui_state->is_animating || abs_f32(n->target_rgba.v[idx] - n->current_rgba.v[idx]) > 0.001f);
        }
      }
    }
    for EachElement(i, ui_state->menus)
    {
      UI_Menu *menu = &ui_state->menus[i];
      F32 away = (F32)!!menu->open - menu->open_t;
      menu->open_t += away*ui_state->animation_info.menu_animation_rate;
      away = (F32)!!menu->open - menu->open_t;
      ui_state->is_animating = (ui_state->is_animating || abs_f32(away) > 0.01f);
      if(menu->open && menu->open_t >= 0.99f) { menu->open_t = 1.f; }
    }
    ui_state->tooltip_open_t += ((F32)!!ui_state->tooltip_open - ui_state->tooltip_open_t) * ui_state->animation_info.tooltip_animation_rate;
    ui_state->is_animating = (ui_state->is_animating || abs_f32((F32)!!ui_state->tooltip_open - ui_state->tooltip_open_t) > 0.01f);
    if(ui_state->tooltip_open_t >= 0.99f && ui_state->tooltip_open)
    {
      ui_state->tooltip_open_t = 1.f;
    }
    for(U64 slot_idx = 0; slot_idx < ui_state->box_table_size; slot_idx += 1)
    {
      for(UI_Box *box = ui_state->box_table[slot_idx].hash_first;
          !ui_box_is_nil(box);
          box = box->hash_next)
      {
        // rjf: grab states informing animation
        B32 is_hot            = (ui_key_match(box->key, ui_state->hot_box_key) ||
                                 ui_key_match(box->key, ui_state->drop_hot_box_key) ||
                                 (ui_state->menus[1].open && ui_menu_opened_from(box->key)));
        B32 is_active         = ui_key_match(box->key, ui_state->active_box_key[UI_MouseButtonKind_Left]);
        B32 is_disabled       = !!(box->flags & UI_BoxFlag_Disabled) && (box->first_disabled_build_index+2 < ui_state->build_index ||
                                                                         box->first_touched_build_index == box->first_disabled_build_index);
        B32 is_focus_hot      = !!(box->flags & UI_BoxFlag_FocusHot) && !(box->flags & UI_BoxFlag_FocusHotDisabled);
        B32 is_focus_active   = !!(box->flags & UI_BoxFlag_FocusActive) && !(box->flags & UI_BoxFlag_FocusActiveDisabled);
        B32 is_focus_active_disabled = !!(box->flags & UI_BoxFlag_FocusActiveDisabled);
        
        // rjf: determine rates
        F32 hot_rate      = ui_state->animation_info.hot_animation_rate;
        F32 active_rate   = ui_state->animation_info.active_animation_rate;
        F32 disabled_rate = slow_rate;
        F32 focus_rate    = ui_state->animation_info.focus_animation_rate;
        
        // rjf: determine animating status
        B32 box_is_animating = 0;
        box_is_animating = (box_is_animating || abs_f32((F32)is_hot          - box->hot_t) > 0.01f);
        box_is_animating = (box_is_animating || abs_f32((F32)is_active       - box->active_t) > 0.01f);
        box_is_animating = (box_is_animating || abs_f32((F32)is_disabled     - box->disabled_t) > 0.01f);
        box_is_animating = (box_is_animating || abs_f32((F32)is_focus_hot    - box->focus_hot_t) > 0.01f);
        box_is_animating = (box_is_animating || abs_f32((F32)is_focus_active - box->focus_active_t) > 0.01f);
        box_is_animating = (box_is_animating || abs_f32((F32)is_focus_active_disabled - box->focus_active_disabled_t) > 0.01f);
        box_is_animating = (box_is_animating || abs_f32(box->view_off_target.x - box->view_off.x) > 0.5f);
        box_is_animating = (box_is_animating || abs_f32(box->view_off_target.y - box->view_off.y) > 0.5f);
        if(box->flags & UI_BoxFlag_AnimatePosX)
        {
          box_is_animating = (box_is_animating || abs_f32(box->fixed_position_animated.x - box->fixed_position.x) > 0.5f);
        }
        if(box->flags & UI_BoxFlag_AnimatePosY)
        {
          box_is_animating = (box_is_animating || abs_f32(box->fixed_position_animated.y - box->fixed_position.y) > 0.5f);
        }
        ui_state->is_animating = (ui_state->is_animating || box_is_animating);
#if 0 // NOTE(rjf): enable to debug animation-causing-frames (or not)
        if(box_is_animating)
        {
          box->overlay_color = v4f32(1, 0, 0, 0.1f);
          box->flags |= UI_BoxFlag_DrawOverlay;
        }
#endif
        
        // rjf: animate interaction transition states
        box->hot_t                   += hot_rate      * ((F32)is_hot - box->hot_t);
        box->active_t                = is_active ? 1.f : box->active_t + (active_rate   * ((F32)is_active - box->active_t));
        box->disabled_t              += disabled_rate * ((F32)is_disabled - box->disabled_t);
        box->focus_hot_t             += focus_rate    * ((F32)is_focus_hot - box->focus_hot_t);
        box->focus_active_t          += focus_rate    * ((F32)is_focus_active - box->focus_active_t);
        box->focus_active_disabled_t += focus_rate    * ((F32)is_focus_active_disabled - box->focus_active_disabled_t);
        
        // rjf: animate positions
        {
          box->fixed_position_animated.x += fast_rate * (box->fixed_position.x - box->fixed_position_animated.x);
          box->fixed_position_animated.y += fast_rate * (box->fixed_position.y - box->fixed_position_animated.y);
          if(abs_f32(box->fixed_position.x - box->fixed_position_animated.x) < 1)
          {
            box->fixed_position_animated.x = box->fixed_position.x;
          }
          if(abs_f32(box->fixed_position.y - box->fixed_position_animated.y) < 1)
          {
            box->fixed_position_animated.y = box->fixed_position.y;
          }
        }
        
        // rjf: clamp view
        if(box->flags & UI_BoxFlag_ViewClamp)
        {
          Vec2F32 max_view_off_target =
          {
            ClampBot(0, box->view_bounds.x - box->fixed_size.x),
            ClampBot(0, box->view_bounds.y - box->fixed_size.y),
          };
          if(box->flags & UI_BoxFlag_ViewClampX) { box->view_off_target.x = Clamp(0, box->view_off_target.x, max_view_off_target.x); }
          if(box->flags & UI_BoxFlag_ViewClampY) { box->view_off_target.y = Clamp(0, box->view_off_target.y, max_view_off_target.y); }
        }
        
        // rjf: animate view offset
        {
          box->view_off.x += ui_state->animation_info.scroll_animation_rate * (box->view_off_target.x - box->view_off.x);
          box->view_off.y += ui_state->animation_info.scroll_animation_rate * (box->view_off_target.y - box->view_off.y);
          if(abs_f32(box->view_off.x - box->view_off_target.x) < 2)
          {
            box->view_off.x = box->view_off_target.x;
          }
          if(abs_f32(box->view_off.y - box->view_off_target.y) < 2)
          {
            box->view_off.y = box->view_off_target.y;
          }
        }
      }
    }
  }
  
  //- rjf: use group keys for box animation data if possible
  for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
  {
    if(ui_key_match(b->key, ui_key_zero()) && !ui_key_match(b->group_key, ui_key_zero()))
    {
      UI_Box *group_box = ui_box_from_key(b->group_key);
      b->hot_t = group_box->hot_t;
    }
  }
  
  //- rjf: fall-through interact with the menus
  for(U32 i = UI_MENU_LEVELS; i-- > 0;)
  {
    if(ui_state->menus[i].open) { ui_signal_from_box(ui_state->menus[i].root); }
  }
  ui_menus_follow_pointer();
  
  //- rjf: close ctx menu if unconsumed clicks
  {
    for(UI_Event *evt = 0; ui_next_event(&evt);)
    {
      if(evt->kind == UI_EventKind_Press &&
         (evt->key == WM_Key_LeftMouseButton || evt->key == WM_Key_RightMouseButton))
      {
        ui_ctx_menu_close();
      }
    }
  }
  
  //- rjf: hover cursor
  if(!ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Left], ui_state->external_key))
  {
    UI_Box *hot = ui_box_from_key(ui_state->hot_box_key);
    UI_Box *active = ui_box_from_key(ui_state->active_box_key[UI_MouseButtonKind_Left]);
    UI_Box *box = ui_box_is_nil(active) ? hot : active;
    WM_Cursor cursor = box->hover_cursor;
    if(box->flags & UI_BoxFlag_Disabled && box->flags & UI_BoxFlag_Clickable)
    {
      cursor = WM_Cursor_Disabled;
    }
    if(wm_window_facts(ui_state->window)->focused || !ui_box_is_nil(active))
    {
      wm_set_cursor(cursor);
    }
  }
  
  //- rjf: clipboard commits
  {
    UI_Box *box = ui_box_from_key(ui_state->clipboard_copy_key);
    if(!ui_box_is_nil(box))
    {
      Temp scratch = scratch_begin(0, 0);
      String8List strs = {0};
      UI_BoxRec rec = {0};
      for(UI_Box *b = box; !ui_box_is_nil(b); rec = ui_box_rec_df_pre(b, box), b = rec.next)
      {
        if(b->flags & UI_BoxFlag_DrawText && b->flags & UI_BoxFlag_HasDisplayString && !fnt_tag_match(b->font, ui_icon_font()))
        {
          String8 display_string = ui_box_display_string(b);
          str8_list_push(scratch.arena, &strs, display_string);
        }
      }
      if(strs.node_count != 0)
      {
        StringJoin join = {0};
        join.sep = str8_lit(" ");
        String8 string = str8_list_join(scratch.arena, &strs, &join);
        wm_set_clipboard_text(string);
      }
      scratch_end(scratch);
    }
  }
  
  //- rjf: hovering possibly-truncated drawn text -> store text
  {
    B32 inactive = 1;
    for EachEnumVal(UI_MouseButtonKind, k)
    {
      if(!ui_key_match(ui_key_zero(), ui_state->active_box_key[k]))
      {
        inactive = 0;
        break;
      }
    }
    if(inactive)
    {
      B32 found = 0;
      for(UI_Box *box = ui_state->root, *next = 0; !ui_box_is_nil(box); box = next)
      {
        UI_BoxRec rec = ui_box_rec_df_pre(box, ui_state->root);
        next = rec.next;
        S32 pop_idx = 0;
        for(UI_Box *b = box; !ui_box_is_nil(b) && pop_idx <= rec.pop_count; b = b->parent, pop_idx += 1)
        {
          if(b->flags & UI_BoxFlag_DrawText && !(b->flags & UI_BoxFlag_DisableTextTrunc))
          {
            Rng2F32 rect = b->rect;
            for(UI_Box *p = b->parent; !ui_box_is_nil(p); p = p->parent)
            {
              if(p->flags & UI_BoxFlag_Clip)
              {
                rect = intersect_2f32(rect, p->rect);
              }
            }
            String8 box_display_string = ui_box_display_string(b);
            Vec2F32 text_pos = ui_box_text_position(b);
            Vec2F32 drawn_text_dim = {0};
            {
              Temp scratch = scratch_begin(0, 0);
              DR_FRunList fruns = dr_fruns_from_fstrs(scratch.arena, b->tab_size, &b->display_fstrs);
              drawn_text_dim = fruns.dim;
              scratch_end(scratch);
            }
            B32 text_is_truncated = (drawn_text_dim.x + text_pos.x > rect.x1);
            B32 mouse_is_hovering = contains_2f32(r2f32p(text_pos.x,
                                                         rect.y0,
                                                         Min(text_pos.x+drawn_text_dim.x, rect.x1),
                                                         rect.y1),
                                                  ui_state->mouse);
            if(text_is_truncated && mouse_is_hovering && !(b->flags & UI_BoxFlag_DisableTruncatedHover))
            {
              if(!str8_match(box_display_string, ui_state->string_hover_string, 0) || box->font_size != ui_state->string_hover_size)
              {
                arena_clear(ui_state->string_hover_arena);
                ui_state->string_hover_string = push_str8_copy(ui_state->string_hover_arena, box_display_string);
                ui_state->string_hover_size = box->font_size;
                ui_state->string_hover_fstrs = dr_fstrs_copy(ui_state->string_hover_arena, &b->display_fstrs);
                ui_state->string_hover_begin_us = now_time_us();
              }
              ui_state->string_hover_build_index = ui_state->build_index;
              found = 1;
              goto break_all_hover_string;
            }
          }
          if(b != box && ui_key_match(b->key, ui_hot_key()))
          {
            goto break_all_hover_string;
          }
          if(b != box && contains_2f32(b->rect, ui_state->mouse) && b->flags & UI_BoxFlag_DrawText)
          {
            goto break_all_hover_string;
          }
        }
      }
      break_all_hover_string:;
      if(!found)
      {
        arena_clear(ui_state->string_hover_arena);
        ui_state->string_hover_build_index = 0;
        MemoryZeroStruct(&ui_state->string_hover_string);
      }
      if(found && !ui_string_hover_active())
      {
        ui_state->is_animating = 1;
      }
    }
  }
  
  ui_state->build_index += 1;
  arena_clear(ui_build_arena());
  ProfEnd();
}

internal void
ui_calc_sizes_standalone__in_place(UI_Box *root, Axis2 axis)
{
  ProfBeginFunction();
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    switch(b->pref_size[axis].kind)
    {
      default:{}break;
      case UI_SizeKind_Pixels:
      {
        b->fixed_size.v[axis] = b->pref_size[axis].value;
      }break;
      case UI_SizeKind_TextContent:
      {
        F32 padding = b->pref_size[axis].value;
        F32 text_size = b->display_fruns.dim.x;
        b->fixed_size.v[axis] = padding + text_size + b->text_padding*2;
      }break;
    }
  }
  ProfEnd();
}

internal void
ui_calc_sizes_upwards_dependent__in_place(UI_Box *root, Axis2 axis)
{
  ProfBeginFunction();
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    switch(b->pref_size[axis].kind)
    {
      default:{}break;
      case UI_SizeKind_ParentPct:
      {
        // rjf: find parent that has a fixed size
        UI_Box *fixed_parent = &ui_nil_box;
        for(UI_Box *p = b->parent; !ui_box_is_nil(p); p = p->parent)
        {
          if(p->flags & (UI_BoxFlag_FixedWidth<<axis) ||
             p->pref_size[axis].kind == UI_SizeKind_Pixels ||
             p->pref_size[axis].kind == UI_SizeKind_TextContent ||
             p->pref_size[axis].kind == UI_SizeKind_ParentPct)
          {
            fixed_parent = p;
            break;
          }
        }
        
        // rjf: figure out box's size on this axis
        F32 size = fixed_parent->fixed_size.v[axis] * b->pref_size[axis].value;
        
        // rjf: mutate box to have this size
        b->fixed_size.v[axis] = size;
      }break;
    }
  }
  ProfEnd();
}

internal void
ui_calc_sizes_downwards_dependent__in_place(UI_Box *root, Axis2 axis)
{
  ProfBeginFunction();
  UI_BoxRec rec = {0};
  for(UI_Box *box = root; !ui_box_is_nil(box); box = rec.next)
  {
    rec = ui_box_rec_df_pre(box, root);
    S32 pop_idx = 0;
    for(UI_Box *b = box;
        !ui_box_is_nil(b) && pop_idx <= rec.pop_count;
        b = b->parent, pop_idx += 1)
    {
      if(b->pref_size[axis].kind == UI_SizeKind_ChildrenSum)
      {
        F32 sum = 0;
        for(UI_Box *child = b->first; !ui_box_is_nil(child); child = child->next)
        {
          if(!(child->flags & (UI_BoxFlag_FloatingX<<axis)))
          {
            if(axis == b->child_layout_axis)
            {
              sum += child->fixed_size.v[axis];
            }
            else
            {
              sum = Max(sum, child->fixed_size.v[axis]);
            }
          }
        }
        b->fixed_size.v[axis] = sum;
      }
    }
  }
  ProfEnd();
}

internal void
ui_layout_enforce_constraints__in_place(UI_Box *root, Axis2 axis)
{
  ProfBeginFunction();
  Temp scratch = scratch_begin(0, 0);
  for(UI_Box *box = root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, root).next)
  {
    //- rjf: fixup children sizes (if we're solving along the *non-layout* axis)
    if(axis != box->child_layout_axis && !(box->flags & (UI_BoxFlag_AllowOverflowX << axis)))
    {
      F32 allowed_size = box->fixed_size.v[axis];
      for(UI_Box *child = box->first; !ui_box_is_nil(child); child = child->next)
      {
        if(!(child->flags & (UI_BoxFlag_FloatingX<<axis)))
        {
          F32 child_size = child->fixed_size.v[axis];
          F32 violation = child_size - allowed_size;
          F32 max_fixup = child_size;
          F32 fixup = Clamp(0, violation, max_fixup);
          if(fixup > 0)
          {
            child->fixed_size.v[axis] -= fixup;
          }
        }
      }
    }
    
    //- rjf: fixup children sizes (in the direction of the layout axis)
    if(axis == box->child_layout_axis && !(box->flags & (UI_BoxFlag_AllowOverflowX << axis)))
    {
      // rjf: figure out total allowed size & total size
      F32 total_allowed_size = box->fixed_size.v[axis];
      F32 total_size = 0;
      F32 total_weighted_size = 0;
      for(UI_Box *child = box->first; !ui_box_is_nil(child); child = child->next)
      {
        if(!(child->flags & (UI_BoxFlag_FloatingX<<axis)))
        {
          total_size += child->fixed_size.v[axis];
          total_weighted_size += child->fixed_size.v[axis] * (1-child->pref_size[axis].strictness);
        }
      }
      
      // rjf: if we have a violation, we need to subtract some amount from all children
      F32 violation = total_size - total_allowed_size;
      if(violation > 0 && total_weighted_size > 0)
      {
        Temp temp = temp_begin(scratch.arena);
        
        // rjf: figure out how much we can take in totality
        F32 child_fixup_sum = 0;
        F32 *child_fixups = push_array(temp.arena, F32, box->child_count);
        {
          U64 child_idx = 0;
          for(UI_Box *child = box->first; !ui_box_is_nil(child); child = child->next, child_idx += 1)
          {
            if(!(child->flags & (UI_BoxFlag_FloatingX<<axis)))
            {
              F32 fixup_size_this_child = child->fixed_size.v[axis] * (1-child->pref_size[axis].strictness);
              fixup_size_this_child = ClampBot(0, fixup_size_this_child);
              child_fixups[child_idx] = fixup_size_this_child;
              child_fixup_sum += fixup_size_this_child;
            }
          }
        }
        
        // rjf: fixup child sizes
        {
          U64 child_idx = 0;
          for(UI_Box *child = box->first; !ui_box_is_nil(child); child = child->next, child_idx += 1)
          {
            if(!(child->flags & (UI_BoxFlag_FloatingX<<axis)))
            {
              F32 fixup_pct = (violation / total_weighted_size);
              fixup_pct = Clamp(0, fixup_pct, 1);
              child->fixed_size.v[axis] -= child_fixups[child_idx] * fixup_pct;
            }
          }
        }
        
        temp_end(temp);
      }
    }
    
    //- rjf: fixup upwards-relative sizes
    if(box->flags & (UI_BoxFlag_AllowOverflowX << axis))
    {
      for(UI_Box *child = box->first; !ui_box_is_nil(child); child = child->next)
      {
        if(child->pref_size[axis].kind == UI_SizeKind_ParentPct)
        {
          child->fixed_size.v[axis] = box->fixed_size.v[axis] * child->pref_size[axis].value;
        }
      }
    }
    
    //- rjf: enforce clamps
    for(UI_Box *child = box->first; !ui_box_is_nil(child); child = child->next)
    {
      child->fixed_size.v[axis] = Max(child->fixed_size.v[axis], child->min_size.v[axis]);
    }
  }
  scratch_end(scratch);
  ProfEnd();
}

internal void
ui_layout_position__in_place(UI_Box *root, Axis2 axis)
{
  ProfBeginFunction();
  for(UI_Box *box = root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, root).next)
  {
    F32 layout_position = 0;
    
    //- rjf: lay out children
    F32 bounds = 0;
    for(UI_Box *child = box->first; !ui_box_is_nil(child); child = child->next)
    {
      // rjf: grab original position
      F32 original_position = Min(child->rect.p0.v[axis], child->rect.p1.v[axis]);
      
      // rjf: calculate fixed position & size
      if(!(child->flags & (UI_BoxFlag_FloatingX<<axis)))
      {
        child->fixed_position.v[axis] = layout_position;
        if(box->child_layout_axis == axis)
        {
          layout_position += child->fixed_size.v[axis];
          bounds += child->fixed_size.v[axis];
        }
        else
        {
          bounds = Max(bounds, child->fixed_size.v[axis]);
        }
      }
      
      // rjf: determine final rect for child, given fixed_position & size
      if(child->flags & (UI_BoxFlag_AnimatePosX<<axis))
      {
        if(child->first_touched_build_index == child->last_touched_build_index)
        {
          child->fixed_position_animated = child->fixed_position;
        }
        child->rect.p0.v[axis] = box->rect.p0.v[axis] + child->fixed_position_animated.v[axis] - !(child->flags&(UI_BoxFlag_SkipViewOffX<<axis))*floor_f32(box->view_off.v[axis]);
      }
      else
      {
        child->rect.p0.v[axis] = box->rect.p0.v[axis] + child->fixed_position.v[axis] - !(child->flags&(UI_BoxFlag_SkipViewOffX<<axis))*floor_f32(box->view_off.v[axis]);
      }
      child->rect.p1.v[axis] = child->rect.p0.v[axis] + child->fixed_size.v[axis];
      child->rect.p0.x = floor_f32(child->rect.p0.x);
      child->rect.p0.y = floor_f32(child->rect.p0.y);
      child->rect.p1.x = floor_f32(child->rect.p1.x);
      child->rect.p1.y = floor_f32(child->rect.p1.y);
      
      // rjf: grab new position
      F32 new_position = Min(child->rect.p0.v[axis], child->rect.p1.v[axis]);
      
      // rjf: store position delta
      child->position_delta.v[axis] = new_position - original_position;
    }
    
    //- rjf: store view bounds
    {
      box->view_bounds.v[axis] = bounds;
    }
  }
  ProfEnd();
}

internal void
ui_layout_root(UI_Box *root, Axis2 axis)
{
  ProfBegin("ui layout pass (%s)", axis == Axis2_X ? "x" : "y");
  ui_calc_sizes_standalone__in_place(root, axis);
  ui_calc_sizes_upwards_dependent__in_place(root, axis);
  ui_calc_sizes_downwards_dependent__in_place(root, axis);
  ui_layout_enforce_constraints__in_place(root, axis);
  ui_layout_position__in_place(root, axis);
  ProfEnd();
}

////////////////////////////////
//~ rjf: Box Building API

//- rjf: spacers

internal UI_Signal
ui_spacer(UI_Size size)
{
  UI_Box *parent = ui_top_parent();
  ui_set_next_pref_size(parent->child_layout_axis, size);
  UI_Box *box = ui_build_box_from_key(0, ui_key_zero());
  UI_Signal interact = ui_signal_from_box(box);
  return interact;
}

//- Popup parts

internal Vec2F32
ui_popup_offset(UI_Key group, U32 layer)
{
  for(U64 i = 0; i < ui_state->popup_offset_count; i++)
  {
    if(ui_state->popup_offsets[i].layer == layer && ui_key_match(ui_state->popup_offsets[i].group, group))
    {
      return ui_state->popup_offsets[i].delta;
    }
  }
  return v2f32(0, 0);
}

internal void
ui_popup_part(UI_Key group, U32 layer, UI_Box *box, Rng2F32 rect)
{
  if(ui_box_is_nil(box)) { return; }
  UI_PopupPart *part = push_array(ui_build_arena(), UI_PopupPart, 1);
  part->group = group;
  part->layer = layer;
  part->box = box;
  part->rect = rect;
  part->next = ui_state->first_popup_part;
  ui_state->first_popup_part = part;
}

//- rjf: tooltips

internal void
ui_tooltip_begin_base(void)
{
  ui_state->tooltip_open = 1;
  ui_push_parent(ui_root_from_state(ui_state));
  ui_push_parent(ui_state->tooltip_root);
  ui_push_fill(0);
  ui_push_flags(0);
  ui_push_text_raster_flags(ui_bottom_text_raster_flags());
  ui_push_font_size(ui_bottom_font_size());
  ui_push_tag(str8_lit("."));
  ui_push_tag(str8_lit("floating"));
}

internal void
ui_tooltip_end_base(void)
{
  ui_pop_fill();
  ui_pop_tag();
  ui_pop_tag();
  ui_pop_font_size();
  ui_pop_text_raster_flags();
  ui_pop_flags();
  ui_pop_parent();
  ui_pop_parent();
}

internal void
ui_tooltip_begin(void)
{
  ui_tooltip_begin_base();
  ui_set_next_squish(0.1f-ui_state->tooltip_open_t*0.1f);
  ui_set_next_transparency(1-ui_state->tooltip_open_t);
  UI_Flags(UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBackgroundBlur|UI_BoxFlag_DrawDropShadow|UI_BoxFlag_SquishAnchored)
    UI_PrefWidth(ui_children_sum(1))
    UI_PrefHeight(ui_children_sum(1))
    UI_CornerRadius(ui_top_font_size()*0.25f)
    ui_column_begin();
  UI_PrefWidth(ui_px(0, 1)) ui_spacer(ui_em(1.f, 1.f));
  UI_PrefWidth(ui_children_sum(1))
    UI_PrefHeight(ui_children_sum(1))
    ui_row_begin();
  UI_PrefHeight(ui_px(0, 1)) ui_spacer(ui_em(1.f, 1.f));
  UI_PrefWidth(ui_children_sum(1))
    UI_PrefHeight(ui_children_sum(1))
    ui_column_begin();
  ui_push_pref_width(ui_text_dim(10.f, 1.f));
  ui_push_pref_height(ui_em(2.f, 1.f));
  ui_push_text_alignment(UI_TextAlign_Center);
}

internal void
ui_tooltip_end(void)
{
  ui_pop_text_alignment();
  ui_pop_pref_width();
  ui_pop_pref_height();
  ui_column_end();
  UI_PrefHeight(ui_px(0, 1)) ui_spacer(ui_em(1.f, 1.f));
  ui_row_end();
  UI_PrefWidth(ui_px(0, 1)) ui_spacer(ui_em(1.f, 1.f));
  ui_column_end();
  ui_tooltip_end_base();
}

//- rjf: context menus

internal S32
ui_menu_top(UI_State *state)
{
  S32 top = -1;
  for EachElement(i, state->menus) { if(state->menus[i].next_open) { top = (S32)i; } }
  return top;
}

internal UI_Menu *
ui_menu_from_key(UI_State *state, UI_Key key)
{
  for EachElement(i, state->menus)
  {
    if(state->menus[i].open && ui_key_match(state->menus[i].key, key)) { return &state->menus[i]; }
  }
  return 0;
}

// Whether a menu beside another was opened from the item `key`.
internal B32
ui_menu_opened_from(UI_Key key)
{
  for(U32 i = 1; i < UI_MENU_LEVELS; i += 1)
  {
    if(ui_state->menus[i].open && ui_key_match(ui_state->menus[i].anchor_key, key)) { return 1; }
  }
  return 0;
}

// Which menu `box` is in, or -1.
internal S32
ui_menu_level_from_box(UI_Box *box)
{
  for(UI_Box *b = box; !ui_box_is_nil(b); b = b->parent)
  {
    for EachElement(i, ui_state->menus) { if(b == ui_state->menus[i].root) { return (S32)i; } }
  }
  return -1;
}

internal B32
ui_box_is_menu(UI_State *state, UI_Box *box)
{
  for EachElement(i, state->menus) { if(box == state->menus[i].root) { return 1; } }
  return 0;
}

// Whether `pos` is on a menu in front of the one at `level`; -1 is the window.
internal B32
ui_menu_contains(UI_State *state, S32 level, Vec2F32 pos)
{
  for(S32 i = level+1; i < UI_MENU_LEVELS; i += 1)
  {
    if(state->menus[i].open && contains_2f32(state->menus[i].root->rect, pos)) { return 1; }
  }
  return 0;
}

// Whether the last build opened or closed a menu that no build has shown so:
// a key would go to what had the keys before.
internal B32
ui_menus_unsettled(UI_State *state)
{
  for EachElement(i, state->menus)
  {
    if(state->menus[i].changed || !state->menus[i].open != !state->menus[i].next_open) { return 1; }
  }
  return 0;
}

internal void
ui_menus_close_from(U32 level)
{
  for(U32 i = level; i < UI_MENU_LEVELS; i += 1) { ui_state->menus[i].next_open = 0; }
}

internal UI_Menu *
ui_menu_open_at(U32 level, UI_Key key, UI_Key anchor_box_key, Vec2F32 anchor_off)
{
  ui_menus_close_from(level);
  UI_Menu *menu = &ui_state->menus[level];
  menu->next_open = 1;
  menu->changed = 1;
  menu->opening = 1;
  menu->select_first = 0;
  menu->open_t = 0;
  menu->next_key = key;
  menu->next_anchor_key = anchor_box_key;
  menu->anchor_off = v2f32((F32)(int)anchor_off.x, (F32)(int)anchor_off.y);
  menu->anchor_above = 0;
  menu->anchor_last_pos = v2f32(0, 0);
  return menu;
}

internal void
ui_ctx_menu_open(UI_Key key, UI_Key anchor_box_key, Vec2F32 anchor_off)
{
  ui_menu_open_at(0, key, anchor_box_key, anchor_off);
}

internal void
ui_ctx_menu_open_above(UI_Key key, UI_Key anchor_box_key)
{
  ui_menu_open_at(0, key, anchor_box_key, v2f32(0, 0))->anchor_above = 1;
}

internal void
ui_ctx_menu_close(void)
{
  ui_menus_close_from(0);
}

// Takes the next arrow along x if it points `direction`'s way.
internal B32
ui_menu_arrow(S32 direction)
{
  for(UI_Event *evt = 0; ui_next_event(&evt);)
  {
    if(evt->kind != UI_EventKind_Navigate || evt->delta_2s32.y != 0 || evt->delta_2s32.x*direction <= 0) { continue; }
    ui_eat_event(evt);
    return 1;
  }
  return 0;
}

// Makes an item of an open menu, whose signal this is, open the menu `key`
// beside it: pointed at, pressed, or with its keys. `choose` opens it as a key
// does. What is in it is built with UI_CtxMenu(key), after the item's menu.
internal UI_Signal
ui_submenu(UI_Signal item, UI_Key key, B32 choose)
{
  S32 level = ui_menu_level_from_box(item.box);
  if(level < 0 || level+1 >= UI_MENU_LEVELS || item.box->flags & UI_BoxFlag_Disabled) { return item; }
  UI_Menu *menu = &ui_state->menus[level+1];
  B32 is_open = menu->next_open && ui_key_match(menu->next_key, key);
  B32 focus_hot = item.box->flags & UI_BoxFlag_FocusHot && !(item.box->flags & UI_BoxFlag_FocusHotDisabled);
  B32 by_key = choose || !!(item.f & UI_SignalFlag_KeyboardPressed);
  if(!by_key && focus_hot && ui_menu_top(ui_state) == level) { by_key = ui_menu_arrow(+1); }
  B32 by_pointer = !!(item.f & UI_SignalFlag_LeftPressed) || (ui_hovering(item) && ui_state->menu_pointer_leads);
  if(!by_key && !by_pointer) { return item; }
  if(!is_open)
  {
    ui_menu_open_at((U32)level+1, key, item.box->key, v2f32(0, 0));
    ui_state->menus[level].root->default_nav_focus_next_hot_key = item.box->key;
  }
  if(by_key)
  {
    menu->select_first = 1;
    ui_state->menu_pointer_leads = 0;
  }
  return item;
}

internal Rng2F32
ui_menu_bounds(void)
{
  Rng2F32 bounds = ui_state->menu_bounds;
  // A menu in a popup window may reach past the window, to the screen's edges.
  return bounds.x1 > bounds.x0 ? bounds : wm_window_facts(ui_window())->client_rect;
}

// Scrolls a menu that is taller than `limit`, and cuts one that is wider.
internal void
ui_menu_fit(UI_Menu *menu, Vec2F32 limit)
{
  UI_Box *root = menu->root;
  if(root->fixed_size.y > limit.y)
  {
    root->flags |= UI_BoxFlag_ViewScrollY|UI_BoxFlag_ViewClampY|UI_BoxFlag_AllowOverflowY;
    root->pref_size[Axis2_Y] = ui_px(limit.y, 1);
    root->fixed_size.y = limit.y;
    root->rect.y1 = root->rect.y0+limit.y;
  }
  else { root->view_off.y = root->view_off_target.y = 0; }
  if(root->fixed_size.x > limit.x)
  {
    root->pref_size[Axis2_X] = ui_px(limit.x, 1);
    root->fixed_size.x = limit.x;
    root->rect.x1 = root->rect.x0+limit.x;
    for(UI_Box *item = root->first; !ui_box_is_nil(item); item = item->next)
    {
      if(item->fixed_size.x > limit.x) { item->pref_size[Axis2_X] = ui_px(limit.x, 1); }
    }
  }
}

// Puts a menu at its anchor: below it, above it, or for one opened from
// another's item beside that menu, on the side with room for it.
internal void
ui_menu_stick(UI_Menu *menu, Rng2F32 bounds)
{
  UI_Box *root = menu->root;
  UI_Box *anchor = ui_box_from_key(menu->anchor_key);
  if(ui_box_is_nil(anchor)) { return; }
  Vec2F32 size = dim_2f32(root->rect);
  Vec2F32 pos = add_2f32(anchor->rect.p0, menu->anchor_off);
  if(menu->anchor_above) { pos.y -= size.y; }
  if(menu != ui_state->menus)
  {
    Rng2F32 from = menu[-1].root->rect;
    F32 room[2] = {bounds.x1 - from.x1, from.x0 - bounds.x0};
    B32 left = menu->leftward;
    if(room[left] < size.x && (room[!left] >= size.x || room[!left] > room[left])) { left = !left; }
    menu->leftward = left;
    pos.x = left ? from.x0 - size.x : from.x1;
    // Its first item level with the one it was opened from.
    UI_Box *first = ui_menu_first_item(root);
    if(!ui_box_is_nil(first)) { pos.y -= first->rect.y0 - root->rect.y0 + root->view_off.y; }
  }
  root->rect = shift_2f32(root->rect, sub_2f32(pos, root->rect.p0));
}

internal UI_Box *
ui_menu_first_item(UI_Box *root)
{
  for(UI_Box *b = root->first; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    if(b->flags & UI_BoxFlag_Clickable && !(b->flags & UI_BoxFlag_FocusNavSkip)) { return b; }
  }
  return &ui_nil_box;
}

// Brings the item the keys are on into view.
internal void
ui_menu_reveal(UI_Menu *menu)
{
  UI_Box *root = menu->root;
  if(menu->select_first)
  {
    menu->select_first = 0;
    root->default_nav_focus_next_hot_key = ui_menu_first_item(root)->key;
    ui_state->is_animating = 1;
  }
  UI_Key key = root->default_nav_focus_next_hot_key;
  if(ui_key_match(key, menu->revealed_key)) { return; }
  menu->revealed_key = key;
  UI_Box *item = ui_box_from_key(key);
  if(ui_box_is_nil(item) || !(root->flags & UI_BoxFlag_ViewScrollY)) { return; }
  F32 y0 = item->rect.y0 - root->rect.y0 + floor_f32(root->view_off.y), y1 = y0 + dim_2f32(item->rect).y;
  F32 shown = dim_2f32(root->rect).y, margin = Min(root->font_size, shown*0.25f);
  root->view_off_target.y = Clamp(y1 + margin - shown, root->view_off_target.y, y0 - margin);
  root->view_off_target.y = Clamp(0, root->view_off_target.y, ClampBot(0, root->view_bounds.y - shown));
}

// How long the pointer may stop, or come no nearer, on its way to a menu.
#define UI_MENU_CROSSING_S 0.3f

// Whether the pointer is on its way from an item to the menu it opened: inside
// the triangle from where it left the item to that menu's near edge, and
// getting nearer. Until it arrives the items it crosses don't take it.
internal void
ui_menus_track_pointer(void)
{
  Vec2F32 mouse = ui_state->mouse, last = ui_state->menu_pointer;
  B32 moved = mouse.x != last.x || mouse.y != last.y;
  ui_state->menu_pointer = mouse;
  S32 top = ui_menu_top(ui_state);
  if(top < 0) { ui_state->menu_pointer_leads = ui_state->menu_crossing = 0; return; }
  if(moved) { ui_state->menu_pointer_leads = 1; }
  UI_Menu *menu = &ui_state->menus[top];
  Rng2F32 to = menu->root->rect;
  if(top == 0 || ui_box_is_nil(menu->root) || contains_2f32(to, mouse)) { ui_state->menu_crossing = 0; return; }
  if(contains_2f32(ui_box_from_key(menu->anchor_key)->rect, mouse))
  {
    ui_state->menu_crossing = 0;
    ui_state->menu_crossing_from = mouse;
    return;
  }
  B32 leaves_item = contains_2f32(ui_box_from_key(menu->anchor_key)->rect, last);
  if(leaves_item) { ui_state->menu_crossing = 1; ui_state->menu_crossing_idle_s = 0; }
  F32 edge = menu->leftward ? to.x1 : to.x0, nearer = 0;
  // Before its first layout there is no telling where it is.
  if(moved && to.x1 > to.x0)
  {
    Vec2F32 from = ui_state->menu_crossing_from;
    F32 span = edge - from.x, along = span != 0 ? (mouse.x - from.x)/span : -1;
    B32 inside = along >= 0 && along <= 1 && mouse.y >= from.y + along*(to.y0 - from.y) && mouse.y <= from.y + along*(to.y1 - from.y);
    nearer = abs_f32(edge - last.x) - abs_f32(edge - mouse.x);
    if(!inside || nearer < 0) { ui_state->menu_crossing = 0; }
  }
  if(!ui_state->menu_crossing) { return; }
  ui_state->menu_crossing_idle_s = nearer > 0 ? 0 : ui_state->menu_crossing_idle_s + ui_state->animation_dt;
  if(ui_state->menu_crossing_idle_s >= UI_MENU_CROSSING_S) { ui_state->menu_crossing = 0; }
  // Nothing else may ask for the frames that end the wait.
  ui_state->is_animating = 1;
}

// Closes the menus beside an item once the pointer is on another.
internal void
ui_menus_follow_pointer(void)
{
  if(!ui_state->menu_pointer_leads || ui_state->menu_crossing || !ui_state->menus[1].open) { return; }
  UI_Box *hot = ui_box_from_key(ui_state->hot_box_key);
  S32 level = ui_menu_level_from_box(hot);
  if(level < 0 || level+1 >= UI_MENU_LEVELS || hot == ui_state->menus[level].root) { return; }
  UI_Menu *menu = &ui_state->menus[level+1];
  if(!menu->open || menu->changed) { return; }
  for(UI_Box *b = hot; !ui_box_is_nil(b); b = b->parent) { if(ui_key_match(b->key, menu->anchor_key)) { return; } }
  ui_menus_close_from((U32)level+1);
  ui_state->menus[level].root->default_nav_focus_next_hot_key = ui_key_zero();
}

internal B32
ui_begin_ctx_menu(UI_Key key)
{
  ui_push_parent(ui_root_from_state(ui_state));
  UI_Menu *menu = ui_menu_from_key(ui_state, key);
  UI_Box *root = menu ? menu->root : ui_state->menus[0].root;
  ui_push_parent(root);
  ui_push_fill(0);
  ui_push_pref_width(ui_bottom_pref_width());
  ui_push_pref_height(ui_bottom_pref_height());
  ui_push_focus_hot(UI_FocusKind_Root);
  ui_push_focus_active(UI_FocusKind_Root);
  ui_push_tag(str8_lit("."));
  B32 is_open = menu != 0;
  B32 compact = ui_state->ctx_menu_compact;
  ui_state->ctx_menu_compact = 0;
  ui_state->is_in_compact_ctx_menu = is_open && compact;
  if(is_open != 0) UI_TagF("floating")
  {
    menu->touched = 1;
    root->flags |= UI_BoxFlag_RoundChildrenByParent;
    root->flags |= UI_BoxFlag_DrawBackgroundBlur;
    root->flags |= UI_BoxFlag_DrawBackground;
    root->flags |= UI_BoxFlag_DisableFocusOverlay;
    // Keyboard focus shows on the highlighted item, not as a ring round the menu.
    root->flags |= UI_BoxFlag_DisableFocusBorder;
    root->flags |= UI_BoxFlag_DrawBorder;
    root->flags |= UI_BoxFlag_Clip;
    root->flags |= UI_BoxFlag_Clickable;
    root->corner_radii[Corner_00] = root->corner_radii[Corner_01] = root->corner_radii[Corner_10] = root->corner_radii[Corner_11] = ui_top_font_size()*0.25f;
    root->tags_key = ui_top_tags_key();
    root->blur_size = ui_top_blur_size();
    root->text_color = ui_color_from_name(str8_lit("text"));
    root->background_color = ui_color_from_name(str8_lit("background"));
    // A compact menu's hairline has no width of its own, so the items set it.
    if(compact) UI_PrefWidth(ui_px(0, 0)) { ui_spacer(ui_px(3.f, 1.f)); }
    else { ui_spacer(ui_em(1.f, 1.f)); }
  }
  ui_state->is_in_open_ctx_menu = is_open;
  return is_open;
}

internal void
ui_end_ctx_menu(void)
{
  ui_pop_fill();
  if(ui_state->is_in_open_ctx_menu)
  {
    ui_state->is_in_open_ctx_menu = 0;
    if(ui_state->is_in_compact_ctx_menu) UI_PrefWidth(ui_px(0, 0)) { ui_spacer(ui_px(3.f, 1.f)); }
    else { ui_spacer(ui_em(1.f, 1.f)); }
    ui_state->is_in_compact_ctx_menu = 0;
  }
  ui_pop_tag();
  ui_pop_focus_active();
  ui_pop_focus_hot();
  ui_pop_pref_width();
  ui_pop_pref_height();
  ui_pop_parent();
  ui_pop_parent();
}

internal B32
ui_ctx_menu_is_open(UI_Key key)
{
  return ui_menu_from_key(ui_state, key) != 0;
}

internal B32
ui_any_ctx_menu_is_open(void)
{
  return ui_state->menus[0].open;
}

//- rjf: focus tree coloring

internal B32
ui_is_focus_hot(void)
{
  B32 result = (ui_state->focus_hot_stack.top->v == UI_FocusKind_On);
  if(result)
  {
    for(UI_FocusHotNode *n = ui_state->focus_hot_stack.top; n != 0; n = n->next)
    {
      if(n->v == UI_FocusKind_Root)
      {
        break;
      }
      if(n->v == UI_FocusKind_Off)
      {
        result = 0;
        break;
      }
    }
  }
  return result;
}

internal B32
ui_is_focus_active(void)
{
  B32 result = (ui_state->focus_active_stack.top->v == UI_FocusKind_On);
  if(result)
  {
    for(UI_FocusActiveNode *n = ui_state->focus_active_stack.top; n != 0; n = n->next)
    {
      if(n->v == UI_FocusKind_Root)
      {
        break;
      }
      if(n->v == UI_FocusKind_Off)
      {
        result = 0;
        break;
      }
    }
  }
  return result;
}

//- rjf: implicit auto-managed tree-based focus state

internal B32
ui_is_key_auto_focus_active(UI_Key key)
{
  B32 result = 0;
  if(!ui_key_match(ui_key_zero(), key))
  {
    for(UI_Box *p = ui_top_parent(); !ui_box_is_nil(p); p = p->parent)
    {
      if(p->flags & UI_BoxFlag_FocusActive && ui_key_match(key, p->default_nav_focus_active_key))
      {
        result = 1;
        break;
      }
    }
  }
  return result;
}

internal B32
ui_is_key_auto_focus_hot(UI_Key key)
{
  B32 result = 0;
  if(!ui_key_match(ui_key_zero(), key))
  {
    for(UI_Box *p = ui_top_parent(); !ui_box_is_nil(p); p = p->parent)
    {
      if(p->flags & UI_BoxFlag_FocusHot &&
         ((!(p->flags & UI_BoxFlag_FocusHotDisabled) &&
           ui_key_match(key, p->default_nav_focus_hot_key)) ||
          ui_key_match(key, p->default_nav_focus_active_key)))
      {
        result = 1;
        break;
      }
    }
  }
  return result;
}

internal void
ui_set_auto_focus_active_key(UI_Key key)
{
  for(UI_Box *p = ui_top_parent(); !ui_box_is_nil(p); p = p->parent)
  {
    if(p->flags & UI_BoxFlag_DefaultFocusNav)
    {
      p->default_nav_focus_next_active_key = key;
      break;
    }
  }
}

internal void
ui_set_auto_focus_hot_key(UI_Key key)
{
  for(UI_Box *p = ui_top_parent(); !ui_box_is_nil(p); p = p->parent)
  {
    if(p->flags & UI_BoxFlag_DefaultFocusNav)
    {
      p->default_nav_focus_next_hot_key = key;
      break;
    }
  }
}

//- rjf: current style tags key

internal UI_Key
ui_top_tags_key(void)
{
  UI_Key key = ui_key_zero();
  if(ui_state->tags_key_stack_top != 0)
  {
    key = ui_state->tags_key_stack_top->key;
  }
  return key;
}

internal void
ui_push_fill(UI_Fill *fill)
{
  Assert(ui_state->fill_depth < ArrayCount(ui_state->fill_stack));
  ui_state->fill_stack[ui_state->fill_depth++] = ui_state->fill;
  ui_state->fill = fill;
}

internal void
ui_pop_fill(void)
{
  ui_state->fill = ui_state->fill_stack[--ui_state->fill_depth];
}

//- rjf: theme scopes

internal UI_Theme *
ui_push_theme(UI_Theme *theme)
{
  UI_ThemeScopeNode *node = ui_state->theme_scope_free;
  if(node != 0)
  {
    SLLStackPop(ui_state->theme_scope_free);
  }
  else
  {
    node = push_array(ui_build_arena(), UI_ThemeScopeNode, 1);
  }
  node->theme = ui_state->theme;
  SLLStackPush(ui_state->theme_scope_top, node);
  if(theme != 0)
  {
    ui_state->theme = theme;
  }
  return node->theme;
}

internal UI_Theme *
ui_pop_theme(void)
{
  UI_ThemeScopeNode *node = ui_state->theme_scope_top;
  if(node != 0)
  {
    UI_Theme *result = node->theme;
    ui_state->theme = node->theme;
    SLLStackPop(ui_state->theme_scope_top);
    SLLStackPush(ui_state->theme_scope_free, node);
    return result;
  }
  return ui_state->theme;
}

//- rjf: theme color lookups

internal Vec4F32
ui_color_from_name(String8 name)
{
  Vec4F32 result = ui_color_from_tags_key_name(ui_top_tags_key(), name);
  return result;
}

internal Vec4F32
ui_color_from_tags_key_extras(UI_Key key, String8Array extras)
{
  Vec4F32 result = {0};
  if(ui_state->theme_pattern_cache_slots_count && extras.count > 0)
  {
    //- rjf: compute final key, mixing (active theme, tags_key, extras)
    U64 theme_hash = ui_state->theme != 0 ? ui_state->theme->hash : 0;
    UI_Key final_key = ui_key_make(theme_hash);
    final_key = ui_key_make(u64_hash_from_seed_str8(final_key.u64[0], str8_struct(&key)));
    for EachIndex(idx, extras.count)
    {
      final_key = ui_key_from_string(final_key, extras.v[idx]);
    }
    
    //- rjf: map to existing node
    U64 slot_idx = final_key.u64[0]%ui_state->theme_pattern_cache_slots_count;
    UI_ThemePatternCacheSlot *slot = &ui_state->theme_pattern_cache_slots[slot_idx];
    UI_ThemePatternCacheNode *node = 0;
    for(UI_ThemePatternCacheNode *n = slot->first;
        n != 0;
        n = n->slot_next)
    {
      if(ui_key_match(n->key, final_key))
      {
        node = n;
      }
    }
    
    //- rjf: no node, or this node is stale? create and/or update
    if(node == 0 || node->last_build_index_accessed < ui_state->build_index)
    {
      // rjf: map tags_key (without name) -> full list of tags
      String8Array tags = {0};
      {
        U64 tags_cache_slot_idx = key.u64[0]%ui_state->tags_cache_slots_count;
        UI_TagsCacheSlot *tags_cache_slot = &ui_state->tags_cache_slots[tags_cache_slot_idx];
        for(UI_TagsCacheNode *n = tags_cache_slot->first; n != 0; n = n->next)
        {
          if(ui_key_match(n->key, key))
          {
            tags = n->tags;
            break;
          }
        }
      }
      
      // rjf: map tags to theme pattern
      UI_Theme *theme = ui_state->theme;
      UI_ThemePattern *pattern = 0;
      U64 best_match_count = 0;
      for(U64 idx = 0; idx < theme->patterns_count; idx += 1)
      {
        UI_ThemePattern *p = &theme->patterns[idx];
        U64 match_count = 0;
        B32 name_matches = 0;
        B32 all_p_tags_in_key = 1;
        for EachIndex(p_tags_idx, p->tags.count)
        {
          B32 p_tag_in_key = 0;
          for EachIndex(key_tags_idx, tags.count + extras.count)
          {
            String8 key_string = key_tags_idx < tags.count ? tags.v[key_tags_idx] : extras.v[key_tags_idx - tags.count];
            if(str8_match(p->tags.v[p_tags_idx], key_string, 0))
            {
              if(key_tags_idx == tags.count + extras.count - 1)
              {
                name_matches = 1;
              }
              p_tag_in_key = 1;
              match_count += 1;
              break;
            }
          }
          if(!p_tag_in_key)
          {
            all_p_tags_in_key = 0;
            break;
          }
        }
        if(name_matches && all_p_tags_in_key && match_count > best_match_count)
        {
          pattern = p;
          best_match_count = match_count;
        }
        if(match_count == tags.count + extras.count)
        {
          break;
        }
      }
      
      // rjf: store in (key, name) -> (pattern) cache
      B32 node_is_new = 0;
      if(node == 0)
      {
        node_is_new = 1;
        node = ui_state->theme_pattern_cache_node_free;
        if(node != 0)
        {
          SLLStackPop_N(ui_state->theme_pattern_cache_node_free, slot_next);
        }
        else
        {
          node = push_array(ui_state->arena, UI_ThemePatternCacheNode, 1);
        }
        DLLPushBack_NP(slot->first, slot->last, node, slot_next, slot_prev);
        DLLPushBack_NP(ui_state->lru_theme_pattern_cache_node, ui_state->mru_theme_pattern_cache_node, node, lru_next, lru_prev);
        node->key = final_key;
      }
      
      // rjf: update node's target color
      if(pattern != 0)
      {
        node->target_rgba = pattern->linear;
        if(node_is_new)
        {
          node->current_rgba = node->target_rgba;
        }
      }
    }
    
    //- rjf: mark this node as most-recently-used
    if(node != 0 && node->last_build_index_accessed < ui_state->build_index)
    {
      node->last_build_index_accessed = ui_state->build_index;
      DLLRemove_NP(ui_state->lru_theme_pattern_cache_node, ui_state->mru_theme_pattern_cache_node, node, lru_next, lru_prev);
      DLLPushBack_NP(ui_state->lru_theme_pattern_cache_node, ui_state->mru_theme_pattern_cache_node, node, lru_next, lru_prev);
    }
    
    //- rjf: grab resultant color
    if(node != 0)
    {
      result = node->current_rgba;
    }
  }
  return result;
}

internal Vec4F32
ui_color_from_tags_key_name(UI_Key key, String8 name)
{
  String8Array extras = {&name, 1};
  Vec4F32 result = ui_color_from_tags_key_extras(key, extras);
  return result;
}

//- rjf: box node construction

internal UI_Box *
ui_build_box_from_key(UI_BoxFlags flags, UI_Key key)
{
  ui_state->build_box_count += 1;
  
  //- rjf: grab active parent
  UI_Box *parent = ui_top_parent();
  
  //- rjf: try to get box
  UI_BoxFlags last_flags = 0;
  UI_Box *box = ui_box_from_key(key);
  B32 box_first_frame = ui_box_is_nil(box);
  last_flags = box->flags;
  
  //- rjf: zero key on duplicate
  if(!box_first_frame && box->last_touched_build_index == ui_state->build_index)
  {
    box = &ui_nil_box;
    key = ui_key_zero();
    box_first_frame = 1;
  }
  
  //- rjf: gather info from box
  B32 box_is_transient = ui_key_match(key, ui_key_zero());
  
  //- rjf: allocate box if it doesn't yet exist
  if(box_first_frame)
  {
    box = !box_is_transient ? ui_state->first_free_box : 0;
    ui_state->is_animating = ui_state->is_animating || !box_is_transient;
    if(!ui_box_is_nil(box))
    {
      SLLStackPop(ui_state->first_free_box);
    }
    else
    {
      box = push_array_no_zero(box_is_transient ? ui_build_arena() : ui_state->arena, UI_Box, 1);
    }
    MemoryZeroStruct(box);
  }
  
  //- rjf: zero out per-frame state
  {
    box->first = box->last = box->next = box->prev = box->parent = &ui_nil_box;
    box->ancestor_key = ui_key_zero();
    box->last_build_order = box->build_order;
    box->build_order = ui_state->build_box_count;
    box->child_count = 0;
    box->flags = 0;
    box->hover_cursor = WM_Cursor_Pointer;
    MemoryZeroArray(box->pref_size);
    MemoryZeroStruct(&box->draw_bucket);
    MemoryZeroStruct(&box->surface_effect); // set conditionally; a stale string would dangle into a dead arena
    MemoryZeroArray(box->surface_effect_params);
    MemoryZeroStruct(&box->shown_rect);
    box->annotation = 0;
  }
  
  //- rjf: hook into persistent state table
  if(box_first_frame && !box_is_transient)
  {
    U64 slot = key.u64[0] % ui_state->box_table_size;
    DLLInsert_NPZ(&ui_nil_box, ui_state->box_table[slot].hash_first, ui_state->box_table[slot].hash_last, ui_state->box_table[slot].hash_last, box, hash_next, hash_prev);
  }
  
  //- rjf: hook into per-frame tree structure
  if(!ui_box_is_nil(parent))
  {
    DLLPushBack_NPZ(&ui_nil_box, parent->first, parent->last, box, next, prev);
    parent->child_count += 1;
    box->parent = parent;
    box->ancestor_key = ui_key_match(parent->key, ui_key_zero()) ? parent->ancestor_key : parent->key;
  }
  
  //- rjf: fill box
  {
    box->key = key;
    box->flags = (flags | ui_state->flags_stack.top->v) & ~ui_state->omit_flags_stack.top->v;
    box->fastpath_codepoint = ui_state->fastpath_codepoint_stack.top->v;
    box->group_key = ui_state->group_key_stack.top->v;
    
    if(ui_is_focus_active() && (box->flags & UI_BoxFlag_DefaultFocusNav) && ui_key_match(ui_state->default_nav_root_key, ui_key_zero()))
    {
      ui_state->default_nav_root_key = box->key;
    }
    
    if(box_first_frame)
    {
      box->first_touched_build_index = ui_state->build_index;
      box->disabled_t = (F32)!!(box->flags & UI_BoxFlag_Disabled);
    }
    box->last_touched_build_index = ui_state->build_index;
    
    if(box->flags & UI_BoxFlag_Disabled && (!(last_flags & UI_BoxFlag_Disabled) || box_first_frame))
    {
      box->first_disabled_build_index = ui_state->build_index;
    }
    
    if(ui_state->fixed_x_stack.top != &ui_state->fixed_x_nil_stack_top)
    {
      box->flags |= UI_BoxFlag_FloatingX;
      box->fixed_position.x = ui_state->fixed_x_stack.top->v;
    }
    if(ui_state->fixed_y_stack.top != &ui_state->fixed_y_nil_stack_top)
    {
      box->flags |= UI_BoxFlag_FloatingY;
      box->fixed_position.y = ui_state->fixed_y_stack.top->v;
    }
    if(ui_state->fixed_width_stack.top != &ui_state->fixed_width_nil_stack_top)
    {
      box->flags |= UI_BoxFlag_FixedWidth;
      box->fixed_size.x = ui_state->fixed_width_stack.top->v;
    }
    else
    {
      box->pref_size[Axis2_X] = ui_state->pref_width_stack.top->v;
    }
    if(ui_state->fixed_height_stack.top != &ui_state->fixed_height_nil_stack_top)
    {
      box->flags |= UI_BoxFlag_FixedHeight;
      box->fixed_size.y = ui_state->fixed_height_stack.top->v;
    }
    else
    {
      box->pref_size[Axis2_Y] = ui_state->pref_height_stack.top->v;
    }
    box->min_size.v[Axis2_X] = ui_state->min_width_stack.top->v;
    box->min_size.v[Axis2_Y] = ui_state->min_height_stack.top->v;
    
    B32 is_auto_focus_active = ui_is_key_auto_focus_active(key);
    B32 is_auto_focus_hot    = ui_is_key_auto_focus_hot(key);
    if(is_auto_focus_active)
    {
      ui_set_next_focus_active(UI_FocusKind_On);
    }
    if(is_auto_focus_hot)
    {
      ui_set_next_focus_hot(UI_FocusKind_On);
    }
    box->flags |= UI_BoxFlag_FocusHot    * (ui_state->focus_hot_stack.top->v == UI_FocusKind_On);
    box->flags |= UI_BoxFlag_FocusActive * (ui_state->focus_active_stack.top->v == UI_FocusKind_On);
    if(box->flags & UI_BoxFlag_FocusHot && !ui_is_focus_hot())
    {
      box->flags |= UI_BoxFlag_FocusHotDisabled;
    }
    if(box->flags & UI_BoxFlag_FocusActive && !ui_is_focus_active())
    {
      box->flags |= UI_BoxFlag_FocusActiveDisabled;
    }
    
    box->text_align = ui_state->text_alignment_stack.top->v;
    box->child_layout_axis = ui_state->child_layout_axis_stack.top->v;
    box->font = ui_state->font_stack.top->v;
    box->font_size = ui_state->font_size_stack.top->v;
    box->tab_size = ui_state->tab_size_stack.top->v;
    box->text_raster_flags = ui_state->text_raster_flags_stack.top->v;
    box->corner_radii[Corner_00] = ui_state->corner_radius_00_stack.top->v;
    box->corner_radii[Corner_01] = ui_state->corner_radius_01_stack.top->v;
    box->corner_radii[Corner_10] = ui_state->corner_radius_10_stack.top->v;
    box->corner_radii[Corner_11] = ui_state->corner_radius_11_stack.top->v;
    box->visual_margin.x = ui_state->visual_margin_x_stack.top->v;
    box->visual_margin.y = ui_state->visual_margin_y_stack.top->v;
    box->blur_size = ui_state->blur_size_stack.top->v;
    box->transparency = ui_state->transparency_stack.top->v;
    box->squish = ui_state->squish_stack.top->v;
    box->text_padding = ui_state->text_padding_stack.top->v;
    box->hover_cursor = ui_state->hover_cursor_stack.top->v;
    box->custom_draw = 0;
    box->fill = ui_state->fill;
    box->tags_key = ui_key_zero();
    if(ui_state->tags_key_stack_top != 0)
    {
      box->tags_key = ui_state->tags_key_stack_top->key;
    }
    if(box->flags & UI_BoxFlag_DrawBackground)
    {
      if(ui_state->background_color_stack.top != &ui_state->background_color_nil_stack_top)
      {
        box->background_color = ui_state->background_color_stack.top->v;
      }
      else
      {
        box->background_color = ui_color_from_name(str8_lit("background"));
      }
    }
    if(box->flags & UI_BoxFlag_DrawText)
    {
      if(ui_state->text_color_stack.top != &ui_state->text_color_nil_stack_top)
      {
        box->text_color = ui_state->text_color_stack.top->v;
      }
      else
      {
        box->text_color = ui_color_from_name(str8_lit("text"));
      }
    }
    if(box->flags & (UI_BoxFlag_DrawBorder|
                     UI_BoxFlag_DrawSideRight|
                     UI_BoxFlag_DrawSideLeft|
                     UI_BoxFlag_DrawSideTop|
                     UI_BoxFlag_DrawSideBottom))
    {
      if(ui_state->border_color_stack.top != &ui_state->border_color_nil_stack_top)
      {
        box->border_color = ui_state->border_color_stack.top->v;
      }
      else
      {
        box->border_color = ui_color_from_name(str8_lit("border"));
      }
    }
  }
  
  //- rjf: auto-pop all stacks
  {
    UI_AutoPopStacks(ui_state);
  }
  
  //- rjf: return
  return box;
}

internal UI_Key
ui_active_seed_key(void)
{
  UI_Box *keyed_ancestor = &ui_nil_box;
  {
    for(UI_Box *p = ui_top_parent(); !ui_box_is_nil(p); p = p->parent)
    {
      if(!ui_key_match(ui_key_zero(), p->key))
      {
        keyed_ancestor = p;
        break;
      }
    }
  }
  return keyed_ancestor->key;
}

internal UI_Box *
ui_build_box_from_string(UI_BoxFlags flags, String8 string)
{
  //- rjf: grab active parent
  UI_Box *parent = ui_top_parent();
  
  //- rjf: figure out key
  UI_Key key = ui_key_from_string(ui_active_seed_key(), string);
  
  //- rjf: build box from key, equip passed string
  UI_Box *box = ui_build_box_from_key(flags, key);
  if(flags & UI_BoxFlag_DrawText)
  {
    ui_box_equip_display_string(box, string);
  }
  
  //- rjf: return
  return box;
}

internal UI_Box *
ui_build_box_from_stringf(UI_BoxFlags flags, char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 string = push_str8fv(scratch.arena, fmt, args);
  va_end(args);
  UI_Box *box = ui_build_box_from_string(flags, string);
  scratch_end(scratch);
  return box;
}

//- rjf: box node equipment

internal void
ui_box_equip_display_string(UI_Box *box, String8 string)
{
  box->string = push_str8_copy(ui_build_arena(), string);
  box->flags |= UI_BoxFlag_HasDisplayString;
  Vec4F32 text_color = box->text_color;
  if(box->flags & UI_BoxFlag_DrawText && (box->fastpath_codepoint == 0 || !(box->flags & UI_BoxFlag_DrawTextFastpathCodepoint)))
  {
    String8 display_string = ui_box_display_string(box);
    DR_FStrNode fstr_n = {0, {display_string, {box->font, box->text_raster_flags, text_color, box->font_size, 0, 0}}};
    DR_FStrList fstrs = {&fstr_n, &fstr_n, 1};
    box->display_fstrs = dr_fstrs_copy(ui_build_arena(), &fstrs);
    box->display_fruns = dr_fruns_from_fstrs(ui_build_arena(), box->tab_size, &box->display_fstrs);
  }
  else if(box->flags & UI_BoxFlag_DrawText && box->flags & UI_BoxFlag_DrawTextFastpathCodepoint && box->fastpath_codepoint != 0)
  {
    Temp scratch = scratch_begin(0, 0);
    String8 display_string = ui_box_display_string(box);
    String32 fpcp32 = str32(&box->fastpath_codepoint, 1);
    String8 fpcp = str8_from_32(scratch.arena, fpcp32);
    U64 fpcp_pos = str8_find_needle(display_string, 0, fpcp, StringMatchFlag_CaseInsensitive);
    if(fpcp_pos < display_string.size)
    {
      DR_FStrNode pst_fstr_n = {0,                   {str8_skip(display_string, fpcp_pos+fpcp.size), {box->font, box->text_raster_flags, text_color, box->font_size, 0, 0}}};
      DR_FStrNode cdp_fstr_n = {&pst_fstr_n, {str8_substr(display_string, r1u64(fpcp_pos, fpcp_pos+fpcp.size)), {box->font, box->text_raster_flags, text_color, box->font_size, 3.f, 0}}};
      DR_FStrNode pre_fstr_n = {&cdp_fstr_n, {str8_prefix(display_string, fpcp_pos), {box->font, box->text_raster_flags, text_color, box->font_size, 0, 0}}};
      DR_FStrList fstrs = {&pre_fstr_n, &pst_fstr_n, 3};
      box->display_fstrs = dr_fstrs_copy(ui_build_arena(), &fstrs);
      box->display_fruns = dr_fruns_from_fstrs(ui_build_arena(), box->tab_size, &box->display_fstrs);
    }
    else
    {
      DR_FStrNode fstr_n = {0, {display_string, {box->font, box->text_raster_flags, text_color, box->font_size, 0, 0}}};
      DR_FStrList fstrs = {&fstr_n, &fstr_n, 1};
      box->display_fstrs = dr_fstrs_copy(ui_build_arena(), &fstrs);
      box->display_fruns = dr_fruns_from_fstrs(ui_build_arena(), box->tab_size, &box->display_fstrs);
    }
    scratch_end(scratch);
  }
}

internal void
ui_box_equip_display_fstrs(UI_Box *box, DR_FStrList *strings)
{
  box->flags |= UI_BoxFlag_HasDisplayString;
  box->string = dr_string_from_fstrs(ui_build_arena(), strings);
  box->display_fstrs = dr_fstrs_copy(ui_build_arena(), strings);
  box->display_fruns = dr_fruns_from_fstrs(ui_build_arena(), box->tab_size, &box->display_fstrs);
}

internal inline void
ui_box_equip_fuzzy_match_ranges(UI_Box *box, FuzzyMatchRangeList *matches)
{
  box->flags |= UI_BoxFlag_HasFuzzyMatchRanges;
  box->fuzzy_match_ranges = fuzzy_match_range_list_copy(ui_build_arena(), matches);
}

internal void
ui_box_equip_draw_bucket(UI_Box *box, DR_Bucket *bucket)
{
  box->flags |= UI_BoxFlag_DrawBucket;
  if(box->draw_bucket != 0)
  {
    DR_BucketScope(box->draw_bucket) dr_sub_bucket(bucket);
  }
  else
  {
    box->draw_bucket = bucket;
  }
}

internal void
ui_box_equip_custom_draw(UI_Box *box, UI_BoxCustomDrawFunctionType *custom_draw, void *user_data)
{
  box->custom_draw = custom_draw;
  box->custom_draw_user_data = user_data;
}

internal void
ui_box_equip_annotation(UI_Box *box, UI_Annotation *annotation)
{
  UI_Annotation *copy = push_array_no_zero(ui_build_arena(), UI_Annotation, 1);
  *copy = *annotation;
  box->annotation = copy;
}

//- Automation annotations, walked after layout

typedef struct UI_AnnotatedNodeChunk UI_AnnotatedNodeChunk;
struct UI_AnnotatedNodeChunk
{
  UI_AnnotatedNodeChunk *next;
  UI_AnnotatedNode v;
};

// What a box's children inherit: their nearest annotated ancestor's index,
// and the clip they are drawn in.
typedef struct UI_AnnotatedLevel UI_AnnotatedLevel;
struct UI_AnnotatedLevel
{
  U64 parent;
  Rng2F32 clip;
};

// Every annotated box under `root`, root included, parents first. A hidden
// annotation drops its whole subtree; boxes without one are passed through,
// their annotated descendants going to the nearest annotated ancestor.
internal UI_AnnotatedNodeArray ui_annotated_nodes_walk(Arena *arena, UI_Box *root, B32 show_root);

internal UI_AnnotatedNodeArray
ui_annotated_nodes_from_root(Arena *arena, UI_Box *root)
{
  return ui_annotated_nodes_walk(arena, root, 0);
}

internal UI_AnnotatedNodeArray
ui_annotated_nodes_from_subtree(Arena *arena, UI_Box *root)
{
  return ui_annotated_nodes_walk(arena, root, 1);
}

internal UI_AnnotatedNodeArray
ui_annotated_nodes_walk(Arena *arena, UI_Box *root, B32 show_root)
{
  Temp scratch = scratch_begin(&arena, 1);
  UI_AnnotatedNodeChunk first = {0}, *last = &first;
  U64 count = 0;
  // Depth first, without recursion, as layout walks: `level` is what the
  // current box and its siblings inherit, and `stack` holds each ancestor's.
  U64 depth = 0, capacity = 64;
  UI_AnnotatedLevel *stack = push_array_no_zero(scratch.arena, UI_AnnotatedLevel, capacity);
  UI_AnnotatedLevel level = {max_U64, r2f32p(-inf32(), -inf32(), inf32(), inf32())};
  for(UI_Box *box = root; !ui_box_is_nil(box);)
  {
    UI_Annotation *annotation = box->annotation;
    B32 hidden = (annotation != 0 && annotation->flags & UI_AnnotationFlag_Hidden && !(show_root && box == root));
    UI_AnnotatedLevel inner = level;
    if(!hidden)
    {
      // Layout never sets a build's root's rect: it is the window, at its
      // origin, at its fixed size.
      Rng2F32 rect = ui_box_is_nil(box->parent) ? r2f32p(0, 0, box->fixed_size.x, box->fixed_size.y) : box->rect;
      Rng2F32 shown = intersect_2f32(level.clip, rect);
      if(annotation != 0)
      {
        UI_AnnotatedNodeChunk *node = push_array(scratch.arena, UI_AnnotatedNodeChunk, 1);
        node->v.annotation = annotation;
        node->v.rect = rect;
        node->v.parent = level.parent;
        node->v.visible = (shown.x1 > shown.x0 && shown.y1 > shown.y0);
        last->next = node;
        last = node;
        inner.parent = count++;
      }
      if(box->flags & UI_BoxFlag_Clip) { inner.clip = shown; }
    }
    if(!hidden && !ui_box_is_nil(box->first))
    {
      if(depth == capacity)
      {
        UI_AnnotatedLevel *grown = push_array_no_zero(scratch.arena, UI_AnnotatedLevel, capacity*2);
        MemoryCopy(grown, stack, sizeof(*stack)*capacity);
        stack = grown;
        capacity *= 2;
      }
      stack[depth++] = level;
      level = inner;
      box = box->first;
      continue;
    }
    while(box != root && ui_box_is_nil(box->next) && depth > 0)
    {
      box = box->parent;
      level = stack[--depth];
    }
    box = (box == root) ? &ui_nil_box : box->next;
  }
  UI_AnnotatedNodeArray result = {push_array(arena, UI_AnnotatedNode, count), count};
  U64 i = 0;
  for(UI_AnnotatedNodeChunk *node = first.next; node != 0; node = node->next) { result.v[i++] = node->v; }
  scratch_end(scratch);
  return result;
}

//- rjf: box accessors / queries

internal String8
ui_box_display_string(UI_Box *box)
{
  String8 result = box->string;
  if(!(box->flags & UI_BoxFlag_DisableIDString))
  {
    result = ui_display_part_from_key_string(result);
  }
  return result;
}

internal Vec2F32
ui_box_text_position(UI_Box *box)
{
  Vec2F32 result = {0};
  FNT_Tag font = box->font;
  F32 font_size = box->font_size;
  FNT_Metrics font_metrics = fnt_metrics_from_tag_size(font, font_size);
  result.y = floor_f32((box->rect.p0.y + box->rect.p1.y)/2.f + font_metrics.ascent/2.f - font_metrics.descent/2.f);
  switch(box->text_align)
  {
    default:
    case UI_TextAlign_Left:
    {
      result.x = box->rect.p0.x + box->text_padding;
    }break;
    case UI_TextAlign_Center:
    {
      Vec2F32 text_dim = box->display_fruns.dim;
      result.x = round_f32((box->rect.p0.x + box->rect.p1.x)/2 - text_dim.x/2);
      result.x = ClampBot(result.x, box->rect.x0);
    }break;
    case UI_TextAlign_Right:
    {
      Vec2F32 text_dim = box->display_fruns.dim;
      // Down, never up: past its place the text's end is over the box's, and cut.
      result.x = floor_f32((box->rect.p1.x) - text_dim.x - box->text_padding);
      result.x = ClampBot(result.x, box->rect.x0);
    }break;
  }
  result.x = floor_f32(result.x);
  return result;
}

internal U64
ui_box_char_pos_from_xy(UI_Box *box, Vec2F32 xy)
{
  FNT_Tag font = box->font;
  F32 font_size = box->font_size;
  String8 line = ui_box_display_string(box);
  U64 result = fnt_char_pos_from_tag_size_string_p(font, font_size, 0, box->tab_size, line, xy.x - ui_box_text_position(box).x);
  return result;
}

////////////////////////////////
//~ rjf: Box Interaction

// The hover card on top at `pos`, or zero.
internal UI_Key
ui_hover_card_at(Vec2F32 pos)
{
  for(UI_HoverCardMask *m = ui_state->hover_card_extra; m; m = m->next)
  { if(contains_2f32(m->rect, pos)) { return m->key; } }
  // The last card is painted on top. Only its ancestry owns this position;
  // lower cards and the workspace underneath cannot claim the same event.
  for(U64 i = ArrayCount(ui_state->hover_card_keys); i-- > 0;)
  {
    if(!ui_key_match(ui_state->hover_card_keys[i], ui_key_zero()) && contains_2f32(ui_state->hover_card_rects[i], pos))
    { return ui_state->hover_card_keys[i]; }
  }
  return ui_key_zero();
}

// Test each event position, rather than only the frame's final mouse position.
// This also excludes a lower card when a second card overlaps it.
internal B32
ui_hover_card_blocks_pointer(UI_Box *box, Vec2F32 pos)
{
  UI_Key card = ui_hover_card_at(pos);
  if(ui_key_match(card, ui_key_zero())) { return 0; }
  for(UI_Box *p = box; !ui_box_is_nil(p); p = p->parent) { if(ui_key_match(p->key, card)) { return 0; } }
  return 1;
}

// Notes what has the pointer as a build ends: the box pressed on, else the
// hot one. The build has already asked ui_pointed_at, so a change needs
// another.
internal void
ui_pointer_holder_update(void)
{
  UI_Key holder = ui_key_zero();
  for EachEnumVal(UI_MouseButtonKind, k)
  { if(ui_key_match(holder, ui_key_zero())) { holder = ui_state->active_box_key[k]; } }
  B32 pressed = !ui_key_match(holder, ui_key_zero());
  if(!pressed) { holder = ui_state->hot_box_key; }
  ui_state->pointer_holder_order = ui_box_from_key(holder)->build_order;
  if(ui_key_match(holder, ui_state->pointer_holder) && pressed == ui_state->pointer_is_pressed) { return; }
  // A press on nothing that takes one has no box to note where it was.
  if(ui_key_match(holder, ui_state->external_key)) { ui_state->drag_start_mouse = ui_state->mouse; }
  ui_state->pointer_holder = holder;
  ui_state->pointer_is_pressed = pressed;
  ui_state->is_animating = 1;
}

// Whether what has the pointer is `box` or in it.
internal B32
ui_box_has_holder(UI_Box *box)
{
  if(ui_box_is_nil(box)) { return 0; }
  for(UI_Box *b = ui_box_from_key(ui_state->pointer_holder); !ui_box_is_nil(b); b = ui_box_from_key(b->ancestor_key)) { if(b == box) { return 1; } }
  return 0;
}

// Whether the pointer is on `box`: over it, with nothing on top of it having
// the pointer, and not held by anything outside it. This is what decides
// whether something shows, or looks, hovered. A rect is a frame old, so one
// that follows a drag has the pointer inside it and outside it in turn; what
// is being dragged doesn't change. A press inside `box` leaves it pointed at,
// so what was shown to be pressed stays to be released.
//
// `box` is a keyed one, built this frame or the last. For where something
// would drop, test the rect: a drag has the pointer then.
internal B32
ui_pointed_at(UI_Box *box)
{
  Vec2F32 mouse = ui_state->mouse;
  if(ui_box_is_nil(box) || ui_state->pointer_carries || !contains_2f32(box->rect, mouse)) { return 0; }
  UI_Key holder = ui_state->pointer_holder, card = ui_hover_card_at(mouse);
  B32 under_card = !ui_key_match(card, ui_key_zero());
  S32 menu_level = -1;
  B32 on_holder = ui_key_match(holder, ui_state->external_key), was_pressed = 1;
  // Ancestors go by key: until `box` is built, the box its parent was may be
  // another's.
  for(UI_Box *b = box; !ui_box_is_nil(b); b = ui_box_from_key(b->ancestor_key))
  {
    if(b->flags & UI_BoxFlag_IgnoreInteraction) { return 0; }
    if(b == box || b->flags & UI_BoxFlag_Clip)
    {
      if(!contains_2f32(b->rect, mouse)) { return 0; }
      was_pressed &= contains_2f32(b->rect, ui_state->drag_start_mouse);
    }
    under_card &= !ui_key_match(b->key, card);
    for(S32 i = 0; i < UI_MENU_LEVELS && menu_level < 0 && ui_state->menus[i].open; i += 1) { if(b == ui_state->menus[i].root) { menu_level = i; } }
    on_holder |= ui_key_match(b->key, holder);
  }
  if(under_card || ui_menu_contains(ui_state, menu_level, mouse)) { return 0; }
  if(ui_key_match(holder, ui_key_zero()) || ui_box_has_holder(box)) { return 1; }
  // Something `box` is on was pressed: `box` has the pointer if it was over it.
  if(ui_state->pointer_is_pressed) { return on_holder && was_pressed; }
  UI_Box *held = ui_box_from_key(holder);
  if(on_holder || ui_box_is_nil(held) || !contains_2f32(held->rect, mouse)) { return 1; }
  // Of what overlaps, the first built is on top. The order is the last
  // build's, which gave the holder the pointer.
  U64 order = box->last_touched_build_index == ui_state->build_index ? box->last_build_order : box->build_order;
  return order < ui_state->pointer_holder_order;
}

// Whether `box` shows the controls it has only while pointed at. A press
// settles it: what showed as a drag began shows until it ends, wherever the
// pointer goes and even if it carries something, and nothing else starts to.
internal B32
ui_engaged(UI_Box *box)
{
  return ui_pointed_at(box) || (ui_state->pointer_is_pressed && ui_box_has_holder(box));
}

//- Shift turns a vertical wheel sideways. macOS has already done so by
// the time the event arrives (its deltas are horizontal, Shift still held),
// so a delta that already runs sideways is left as it is.
internal Vec2F32
ui_scroll_delta_from_event(UI_Event *evt)
{
  Vec2F32 delta = evt->delta_2f32;
  if(evt->modifiers & WM_Modifier_Shift && delta.x == 0)
  {
    Swap(F32, delta.x, delta.y);
  }
  return delta;
}

internal UI_Signal
ui_signal_from_box(UI_Box *box)
{
  B32 is_focus_hot = box->flags & UI_BoxFlag_FocusHot && !(box->flags & UI_BoxFlag_FocusHotDisabled);
  UI_Signal sig = {box};
  sig.event_flags |= wm_get_modifiers();
  
  //////////////////////////////
  //- rjf: calculate possibly-clipped box rectangle
  //
  Rng2F32 rect = box->rect;
  B32 interaction_ignored = !!(box->flags & UI_BoxFlag_IgnoreInteraction);
  for(UI_Box *b = box->parent; !ui_box_is_nil(b); b = b->parent)
  {
    if(b->flags & UI_BoxFlag_Clip)
    {
      rect = intersect_2f32(rect, b->rect);
    }
    if(b->flags & UI_BoxFlag_IgnoreInteraction)
    {
      interaction_ignored = 1;
    }
  }
  if(interaction_ignored)
  {
    // inert subtree: no event consumption, no hot/active participation
    return sig;
  }
  
  //////////////////////////////
  //- determine which menu we're in, if any: those in front of it have the pointer
  //
  S32 menu_level = ui_state->menus[0].open ? ui_menu_level_from_box(box) : -1;
  B32 menus_open = ui_state->menus[0].open;
  
  B32 mouse_is_blacklisted = (menus_open && ui_menu_contains(ui_state, menu_level, ui_state->mouse)) ||
    (ui_state->menu_crossing && menu_level >= 0) ||
    ui_hover_card_blocks_pointer(box, ui_state->mouse);

  //////////////////////////////
  //- rjf: process events related to this box
  //
  B32 view_scrolled = 0;
  U32 pending_mouse_buttons = 0;
  for(UI_Event *evt = 0; ui_next_event(&evt);)
  {
    B32 taken = 0;
    
    //- rjf: unpack event
    Vec2F32 evt_mouse = evt->pos;
    B32 evt_mouse_in_bounds = !(menus_open && ui_menu_contains(ui_state, menu_level, evt_mouse)) && !ui_hover_card_blocks_pointer(box, evt_mouse) && contains_2f32(rect, evt_mouse);
    UI_MouseButtonKind evt_mouse_button_kind = (evt->key == WM_Key_LeftMouseButton   ? UI_MouseButtonKind_Left :
                                                evt->key == WM_Key_MiddleMouseButton ? UI_MouseButtonKind_Middle :
                                                evt->key == WM_Key_RightMouseButton  ? UI_MouseButtonKind_Right :
                                                UI_MouseButtonKind_Left);
    B32 evt_key_is_mouse = (evt->key == WM_Key_LeftMouseButton ||
                            evt->key == WM_Key_MiddleMouseButton ||
                            evt->key == WM_Key_RightMouseButton);
    sig.event_flags |= evt->modifiers;
    
    //- rjf: mouse presses in box -> set hot/active; mark signal accordingly
    if(box->flags & UI_BoxFlag_MouseClickable &&
       evt->kind == UI_EventKind_Press &&
       evt_mouse_in_bounds &&
       evt_key_is_mouse)
    {
      ui_state->hot_box_key = box->key;
      ui_state->active_box_key[evt_mouse_button_kind] = box->key;
      sig.f |= (UI_SignalFlag_LeftPressed<<evt_mouse_button_kind);
      ui_state->drag_start_mouse = evt->pos;
      if(ui_key_match(box->key, ui_state->press_key_history[evt_mouse_button_kind][0]) &&
         evt->timestamp_us-ui_state->press_timestamp_history_us[evt_mouse_button_kind][0] <= 1000000*wm_get_system_info()->double_click_time)
      {
        sig.f |= (UI_SignalFlag_LeftDoubleClicked<<evt_mouse_button_kind);
      }
      if(ui_key_match(box->key, ui_state->press_key_history[evt_mouse_button_kind][0]) &&
         ui_key_match(box->key, ui_state->press_key_history[evt_mouse_button_kind][1]) &&
         evt->timestamp_us-ui_state->press_timestamp_history_us[evt_mouse_button_kind][0] <= 1000000*wm_get_system_info()->double_click_time &&
         ui_state->press_timestamp_history_us[evt_mouse_button_kind][0] - ui_state->press_timestamp_history_us[evt_mouse_button_kind][1] <= 1000000*wm_get_system_info()->double_click_time)
      {
        sig.f |= (UI_SignalFlag_LeftTripleClicked<<evt_mouse_button_kind);
      }
      MemoryCopy(&ui_state->press_timestamp_history_us[evt_mouse_button_kind][1], &ui_state->press_timestamp_history_us[evt_mouse_button_kind][0],
                 sizeof(ui_state->press_timestamp_history_us[evt_mouse_button_kind][0]) * (ArrayCount(ui_state->press_timestamp_history_us[evt_mouse_button_kind])-1));
      MemoryCopy(&ui_state->press_key_history[evt_mouse_button_kind][1], &ui_state->press_key_history[evt_mouse_button_kind][0],
                 sizeof(ui_state->press_key_history[evt_mouse_button_kind][0]) * (ArrayCount(ui_state->press_key_history[evt_mouse_button_kind])-1));
      MemoryCopy(&ui_state->press_pos_history[evt_mouse_button_kind][1], &ui_state->press_pos_history[evt_mouse_button_kind][0],
                 sizeof(ui_state->press_pos_history[evt_mouse_button_kind][0]) * (ArrayCount(ui_state->press_pos_history[evt_mouse_button_kind])-1));
      ui_state->press_timestamp_history_us[evt_mouse_button_kind][0] = evt->timestamp_us;
      ui_state->press_key_history[evt_mouse_button_kind][0] = box->key;
      ui_state->press_pos_history[evt_mouse_button_kind][0] = evt_mouse;
      taken = 1;
    }
    
    //- rjf: mouse releases in active box -> unset active; mark signal accordingly
    if(box->flags & UI_BoxFlag_MouseClickable &&
       evt->kind == UI_EventKind_Release &&
       ui_key_match(ui_state->active_box_key[evt_mouse_button_kind], box->key) &&
       evt_mouse_in_bounds &&
       evt_key_is_mouse)
    {
      ui_state->active_box_key[evt_mouse_button_kind] = ui_key_zero();
      sig.f |= (UI_SignalFlag_LeftReleased<<evt_mouse_button_kind);
      sig.f |= (UI_SignalFlag_LeftClicked<<evt_mouse_button_kind);
      taken = 1;
    }
    
    //- rjf: mouse releases outside active box -> unset hot/active
    if(box->flags & UI_BoxFlag_MouseClickable &&
       evt->kind == UI_EventKind_Release &&
       ui_key_match(ui_state->active_box_key[evt_mouse_button_kind], box->key) &&
       !evt_mouse_in_bounds &&
       evt_key_is_mouse)
    {
      ui_state->hot_box_key = ui_key_zero();
      ui_state->active_box_key[evt_mouse_button_kind] = ui_key_zero();
      sig.f |= (UI_SignalFlag_LeftReleased<<evt_mouse_button_kind);
      taken = 1;
    }
    
    // A text field owns Accept while editing, even if another navigation
    // scope retains a hot button. Otherwise build order can submit that
    // button before the field sees Enter. Open menus keep their own routing.
    B32 text_field_owns_accept = ui_text_field_focus() &&
      !menus_open && !ui_state->edit_owner_terminal &&
      ui_state->edit_owner_build+1 >= ui_state->build_index &&
      !ui_key_match(ui_state->edit_owner_key,ui_key_zero());
    //- rjf: focus is hot & keyboard click -> mark signal
    if(box->flags & UI_BoxFlag_KeyboardClickable &&
       (!text_field_owns_accept || ui_key_match(box->key,ui_state->edit_owner_key)) &&
       is_focus_hot &&
       evt->kind == UI_EventKind_Press &&
       evt->slot == UI_EventActionSlot_Accept)
    {
      sig.f |= UI_SignalFlag_KeyboardPressed;
      taken = 1;
    }
    
    //- rjf: focus is hot & copy event -> remember to copy this box tree's text content
    if(is_focus_hot &&
       evt->flags & UI_EventFlag_Copy &&
       !(evt->flags & UI_EventFlag_Delete) &&
       !ui_key_match(ui_key_zero(), box->key))
    {
      ui_state->clipboard_copy_key = box->key;
      taken = 1;
    }
    
    //- rjf: ancestor is focused & fastpath codepoint pressed -> press
    if(box->flags & UI_BoxFlag_Clickable && box->fastpath_codepoint != 0 && evt->string.size != 0)
    {
      B32 ancestor_is_focused = 0;
      for(UI_Box *parent = box->parent; !ui_box_is_nil(parent); parent = parent->parent)
      {
        if(parent->flags & UI_BoxFlag_FocusActive)
        {
          ancestor_is_focused = 1;
          if(parent->flags & UI_BoxFlag_FocusActiveDisabled ||
             !ui_key_match(parent->default_nav_focus_active_key, ui_key_zero()))
          {
            ancestor_is_focused = 0;
            break;
          }
        }
      }
      if(ancestor_is_focused)
      {
        Temp scratch = scratch_begin(0, 0);
        String32 insertion32 = str32_from_8(scratch.arena, evt->string);
        if(insertion32.size == 1 && insertion32.str[0] == box->fastpath_codepoint)
        {
          taken = 1;
          sig.f |= UI_SignalFlag_Clicked|UI_SignalFlag_Pressed;
        }
        scratch_end(scratch);
      }
    }
    
    // Ordered scroll consumers own routing, units and modifiers themselves.
    if(box->flags & UI_BoxFlag_CollectScrollEvents &&
       evt->kind == UI_EventKind_Scroll && evt_mouse_in_bounds)
    { taken = 1; }

    //- rjf: scrolling
    if(!(box->flags & UI_BoxFlag_CollectScrollEvents) && box->flags & UI_BoxFlag_Scroll &&
       evt->kind == UI_EventKind_Scroll &&
       (evt->modifiers == 0 || evt->modifiers == WM_Modifier_Shift) &&
       evt_mouse_in_bounds)
    {
      Vec2F32 delta = ui_scroll_delta_from_event(evt);
      if(evt->scroll_is_precise && box->flags & UI_BoxFlag_ScrollPrecise)
      {
        sig.scroll_px = add_2f32(sig.scroll_px, delta);
      }
      else
      {
        Vec2S16 delta16 = v2s16((S16)(delta.x/30.f), (S16)(delta.y/30.f));
        if(delta.x > 0 && delta16.x == 0) { delta16.x = +1; }
        if(delta.x < 0 && delta16.x == 0) { delta16.x = -1; }
        if(delta.y > 0 && delta16.y == 0) { delta16.y = +1; }
        if(delta.y < 0 && delta16.y == 0) { delta16.y = -1; }
        sig.scroll.x += delta16.x;
        sig.scroll.y += delta16.y;
      }
      taken = 1;
    }
    
    //- rjf: view scrolling
    if(!(box->flags & UI_BoxFlag_CollectScrollEvents) && box->flags & UI_BoxFlag_ViewScroll && box->first_touched_build_index != box->last_touched_build_index &&
       evt->kind == UI_EventKind_Scroll &&
       (evt->modifiers == 0 || evt->modifiers == WM_Modifier_Shift) &&
       evt_mouse_in_bounds)
    {
      Vec2F32 delta = ui_scroll_delta_from_event(evt);
      if(!(box->flags & UI_BoxFlag_ViewScrollX))
      {
        if(delta.y == 0)
        {
          delta.y = delta.x;
        }
        delta.x = 0;
      }
      if(!(box->flags & UI_BoxFlag_ViewScrollY))
      {
        if(delta.x == 0)
        {
          delta.x = delta.y;
        }
        delta.y = 0;
      }
      box->view_off_target.x += delta.x;
      box->view_off_target.y += delta.y;
      view_scrolled = 1;
      taken = 1;
    }
    
    // A box built before the press owner must not steal later motion merely
    // because the pointer crossed it. Preserve pending press order until the
    // owning box consumes its press, including multiple gestures in one frame.
    if(evt_key_is_mouse && evt->kind == UI_EventKind_Press)
    { pending_mouse_buttons |= 1u << evt_mouse_button_kind; }
    if(evt_key_is_mouse && evt->kind == UI_EventKind_Release)
    { pending_mouse_buttons &= ~(1u << evt_mouse_button_kind); }
    B32 owns_drag = !ui_key_match(box->key, ui_key_zero()) &&
      (ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Left], box->key) ||
       ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Middle], box->key) ||
       ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Right], box->key));
    B32 uncaptured = pending_mouse_buttons == 0 &&
      ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Left], ui_key_zero()) &&
      ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Middle], ui_key_zero()) &&
      ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Right], ui_key_zero());
    if(box->flags & UI_BoxFlag_CollectMouseMotion && evt->kind == UI_EventKind_MouseMove &&
       (owns_drag || (uncaptured && evt_mouse_in_bounds)))
    { taken = 1; }

    //- rjf: taken -> eat event
    if(taken)
    {
      if((evt_key_is_mouse && (evt->kind == UI_EventKind_Press || evt->kind == UI_EventKind_Release)) || evt->kind == UI_EventKind_MouseMove ||
         (evt->kind == UI_EventKind_Scroll && box->flags & UI_BoxFlag_CollectScrollEvents))
      {
        ui_event_list_push(ui_build_arena(), &sig.mouse_events, evt);
      }
      ui_eat_event(evt);
    }
  }
  
  //////////////////////////////
  //- rjf: clamp view scrolling
  //
  if(view_scrolled && box->flags & UI_BoxFlag_ViewClamp)
  {
    Vec2F32 max_view_off_target =
    {
      ClampBot(0, box->view_bounds.x - box->fixed_size.x),
      ClampBot(0, box->view_bounds.y - box->fixed_size.y),
    };
    if(box->flags & UI_BoxFlag_ViewClampX) { box->view_off_target.x = Clamp(0, box->view_off_target.x, max_view_off_target.x); }
    if(box->flags & UI_BoxFlag_ViewClampY) { box->view_off_target.y = Clamp(0, box->view_off_target.y, max_view_off_target.y); }
  }
  
  //////////////////////////////
  //- rjf: active -> dragging
  //
  if(box->flags & UI_BoxFlag_MouseClickable)
  {
    for EachEnumVal(UI_MouseButtonKind, k)
    {
      if(ui_key_match(ui_state->active_box_key[k], box->key) ||
         sig.f & (UI_SignalFlag_LeftPressed<<k))
      {
        sig.f |= (UI_SignalFlag_LeftDragging<<k);
      }
    }
  }
  
  //////////////////////////////
  //- rjf: dragging started via double-click -> double-dragging
  //
  if(box->flags & UI_BoxFlag_MouseClickable)
  {
    for EachEnumVal(UI_MouseButtonKind, k)
    {
      if(sig.f & (UI_SignalFlag_LeftDragging<<k) &&
         ui_key_match(ui_state->press_key_history[k][0], box->key) &&
         ui_key_match(ui_state->press_key_history[k][1], box->key) &&
         ui_state->press_timestamp_history_us[k][0] - ui_state->press_timestamp_history_us[k][1] <= 1000000*wm_get_system_info()->double_click_time &&
         length_2f32(sub_2f32(ui_state->press_pos_history[k][0], ui_state->press_pos_history[k][1])) < 10.f)
      {
        sig.f |= (UI_SignalFlag_LeftDoubleDragging<<k);
      }
    }
  }
  
  //////////////////////////////
  //- rjf: dragging started via triple-click -> triple-dragging
  //
  if(box->flags & UI_BoxFlag_MouseClickable)
  {
    for EachEnumVal(UI_MouseButtonKind, k)
    {
      if(sig.f & (UI_SignalFlag_LeftDragging<<k) &&
         ui_key_match(ui_state->press_key_history[k][0], box->key) &&
         ui_key_match(ui_state->press_key_history[k][1], box->key) &&
         ui_key_match(ui_state->press_key_history[k][2], box->key) &&
         ui_state->press_timestamp_history_us[k][0] - ui_state->press_timestamp_history_us[k][1] <= 1000000*wm_get_system_info()->double_click_time &&
         ui_state->press_timestamp_history_us[k][1] - ui_state->press_timestamp_history_us[k][2] <= 1000000*wm_get_system_info()->double_click_time &&
         length_2f32(sub_2f32(ui_state->press_pos_history[k][0], ui_state->press_pos_history[k][1])) < 10.f &&
         length_2f32(sub_2f32(ui_state->press_pos_history[k][1], ui_state->press_pos_history[k][2])) < 10.f)
      {
        sig.f |= (UI_SignalFlag_LeftTripleDragging<<k);
      }
    }
  }
  
  //////////////////////////////
  //- rjf: mouse is over this box's rect -> always mark mouse-over
  //
  {
    if(contains_2f32(rect, ui_state->mouse) &&
       !mouse_is_blacklisted)
    {
      sig.f |= UI_SignalFlag_MouseOver;
    }
  }
  
  //////////////////////////////
  //- rjf: mouse is over this box's rect, no other hot key? -> set hot key, mark hovering
  //
  {
    if(box->flags & UI_BoxFlag_MouseClickable &&
       contains_2f32(rect, ui_state->mouse) &&
       !mouse_is_blacklisted &&
       (ui_key_match(ui_state->hot_box_key, ui_key_zero()) || ui_key_match(ui_state->hot_box_key, box->key)) &&
       (ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Left], ui_key_zero()) || ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Left], box->key)) &&
       (ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Middle], ui_key_zero()) || ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Middle], box->key)) &&
       (ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Right], ui_key_zero()) || ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Right], box->key)))
    {
      ui_state->hot_box_key = box->key;
      sig.f |= UI_SignalFlag_Hovering;
    }
  }
  
  //////////////////////////////
  //- rjf: mouse is over this box's rect, currently-active-key has the same group key? -> set hot/active key
  //
  if(box->flags & UI_BoxFlag_MouseClickable &&
     contains_2f32(rect, ui_state->mouse) &&
     !mouse_is_blacklisted &&
     !ui_key_match(ui_key_zero(), box->group_key))
  {
    for EachEnumVal(UI_MouseButtonKind, k)
    {
      UI_Box *active_box = ui_box_from_key(ui_state->active_box_key[k]);
      if(ui_key_match(box->group_key, active_box->group_key))
      {
        ui_state->hot_box_key = box->key;
        ui_state->active_box_key[k] = box->key;
        sig.f |= UI_SignalFlag_Hovering|(UI_SignalFlag_Dragging<<k);
      }
    }
  }
  
  //////////////////////////////
  //- rjf: mouse is over this box's rect, drop site, no other drop hot key? -> set drop hot key
  //
  {
    if(box->flags & UI_BoxFlag_DropSite &&
       contains_2f32(rect, ui_state->mouse) &&
       !mouse_is_blacklisted &&
       (ui_key_match(ui_state->drop_hot_box_key, ui_key_zero()) || ui_key_match(ui_state->drop_hot_box_key, box->key)))
    {
      ui_state->drop_hot_box_key = box->key;
    }
  }
  
  //////////////////////////////
  //- rjf: mouse is not over this box's rect, but this is the drop hot key? -> zero drop hot key
  //
  {
    if(box->flags & UI_BoxFlag_DropSite &&
       (!contains_2f32(rect, ui_state->mouse) ||
        mouse_is_blacklisted) &&
       ui_key_match(ui_state->drop_hot_box_key, box->key))
    {
      ui_state->drop_hot_box_key = ui_key_zero();
    }
  }
  
  //////////////////////////////
  //- rjf: clicking on something outside the context menu kills the context menu
  //
  if(menu_level < 0 && sig.f & (UI_SignalFlag_LeftPressed|UI_SignalFlag_RightPressed|UI_SignalFlag_MiddlePressed))
  {
    ui_ctx_menu_close();
  }
  
  //////////////////////////////
  //- rjf: get default nav ancestor
  //
  UI_Box *default_nav_parent = &ui_nil_box;
  for(UI_Box *p = ui_top_parent(); !ui_box_is_nil(p); p = p->parent)
  {
    if(p->flags & UI_BoxFlag_DefaultFocusNav)
    {
      default_nav_parent = p;
      break;
    }
  }
  
  //////////////////////////////
  //- rjf: clicking in default nav -> set navigation state to this box
  //
  if(box->flags & UI_BoxFlag_ClickToFocus && sig.f&UI_SignalFlag_Pressed && !ui_box_is_nil(default_nav_parent))
  {
    default_nav_parent->default_nav_focus_next_hot_key = box->key;
    if(!ui_key_match(default_nav_parent->default_nav_focus_active_key, box->key))
    {
      default_nav_parent->default_nav_focus_next_active_key = ui_key_zero();
    }
  }
  
  return sig;
}

////////////////////////////////
//~ rjf: Animation Cache Interaction API

internal F32
ui_anim_(UI_Key key, UI_AnimParams *params)
{
  // rjf: get animation cache node
  UI_AnimNode *node = &ui_nil_anim_node;
  if(ui_state != 0)
  {
    U64 slot_idx = key.u64[0]%ui_state->anim_slots_count;
    UI_AnimSlot *slot = &ui_state->anim_slots[slot_idx];
    for(UI_AnimNode *n = slot->first; n != &ui_nil_anim_node && n != 0; n = n->slot_next)
    {
      if(ui_key_match(n->key, key))
      {
        node = n;
        break;
      }
    }
    if(node == &ui_nil_anim_node)
    {
      node = ui_state->free_anim_node;
      if(node != 0)
      {
        SLLStackPop_N(ui_state->free_anim_node, slot_next);
      }
      else
      {
        node = push_array(ui_state->arena, UI_AnimNode, 1);
      }
      node->first_touched_build_index = ui_state->build_index;
      node->key = key;
      MemoryCopyStruct(&node->params, params);
      node->current = params->initial;
      DLLPushBack_NPZ(&ui_nil_anim_node, slot->first, slot->last, node, slot_next, slot_prev);
    }
    else
    {
      DLLRemove_NPZ(&ui_nil_anim_node, ui_state->lru_anim_node, ui_state->mru_anim_node, node, lru_next, lru_prev);
    }
  }
  
  // rjf: touch node & update parameters - grab current
  if(node != &ui_nil_anim_node)
  {
    node->last_touched_build_index = ui_state->build_index;
    DLLPushBack_NPZ(&ui_nil_anim_node, ui_state->lru_anim_node, ui_state->mru_anim_node, node, lru_next, lru_prev);
    if(params->reset)
    {
      node->current = params->initial;
    }
    MemoryCopyStruct(&node->params, params);
    if(node->params.epsilon == 0)
    {
      node->params.epsilon = 0.005f;
    }
    if(node->params.rate == 1 || abs_f32(node->current - node->params.target) < abs_f32(node->params.epsilon))
    {
      node->current = node->params.target;
    }
  }
  return node->current;
}

////////////////////////////////
//~ rjf: Stacks

#define UI_StackTopImpl(state, name_upper, name_lower) \
return state->name_lower##_stack.top->v;

#define UI_StackBottomImpl(state, name_upper, name_lower) \
return state->name_lower##_stack.bottom_val;

#define UI_StackPushImpl(state, name_upper, name_lower, type, new_value) \
UI_##name_upper##Node *node = state->name_lower##_stack.free;\
if(node != 0) {SLLStackPop(state->name_lower##_stack.free);}\
else {node = push_array(ui_build_arena(), UI_##name_upper##Node, 1);}\
type old_value = state->name_lower##_stack.top->v;\
node->v = new_value;\
SLLStackPush(state->name_lower##_stack.top, node);\
if(node->next == &state->name_lower##_nil_stack_top)\
{\
state->name_lower##_stack.bottom_val = (node->v);\
}\
state->name_lower##_stack.auto_pop = 0;\
state->name_lower##_stack.gen += 1;\
return old_value;

#define UI_StackPopImpl(state, name_upper, name_lower) \
UI_##name_upper##Node *popped = state->name_lower##_stack.top;\
if(popped != &state->name_lower##_nil_stack_top)\
{\
SLLStackPop(state->name_lower##_stack.top);\
SLLStackPush(state->name_lower##_stack.free, popped);\
state->name_lower##_stack.auto_pop = 0;\
state->name_lower##_stack.gen += 1;\
}\
return popped->v;\

#define UI_StackSetNextImpl(state, name_upper, name_lower, type, new_value) \
UI_##name_upper##Node *node = state->name_lower##_stack.free;\
if(node != 0) {SLLStackPop(state->name_lower##_stack.free);}\
else {node = push_array(ui_build_arena(), UI_##name_upper##Node, 1);}\
type old_value = state->name_lower##_stack.top->v;\
node->v = new_value;\
SLLStackPush(state->name_lower##_stack.top, node);\
state->name_lower##_stack.auto_pop = 1;\
state->name_lower##_stack.gen += 1;\
return old_value;

internal void
ui__push_tags_key_from_appended_string(String8 string)
{
  B32 is_new_root = str8_match(str8_lit("."), string, 0);
  
  // rjf: generate new key, by combining hash of this new string with the top
  // of the tags key stack
  UI_Key seed_key = {0};
  if(!is_new_root && ui_state->tags_key_stack_top != 0)
  {
    seed_key = ui_state->tags_key_stack_top->key;
  }
  UI_Key key = seed_key;
  if(!is_new_root && string.size > 0)
  {
    key = ui_key_from_string(seed_key, string);
  }
  
  // rjf: push this new key onto the stack
  {
    UI_TagsKeyStackNode *node = ui_state->tags_key_stack_free;
    if(node != 0)
    {
      SLLStackPop(ui_state->tags_key_stack_free);
    }
    else
    {
      node = push_array(ui_build_arena(), UI_TagsKeyStackNode, 1);
    }
    SLLStackPush(ui_state->tags_key_stack_top, node);
    node->key = key;
  }
  
  // rjf: store in tags cache
  if(!is_new_root)
  {
    U64 slot_idx = key.u64[0] % ui_state->tags_cache_slots_count;
    UI_TagsCacheSlot *slot = &ui_state->tags_cache_slots[slot_idx];
    UI_TagsCacheNode *node = 0;
    for(UI_TagsCacheNode *n = slot->first; n != 0; n = n->next)
    {
      if(ui_key_match(n->key, key))
      {
        node = n;
        break;
      }
    }
    if(node == 0)
    {
      Temp scratch = scratch_begin(0, 0);
      String8List tags = {0};
      if(string.size != 0)
      {
        str8_list_push(scratch.arena, &tags, push_str8_copy(ui_build_arena(), string));
      }
      for(UI_TagNode *n = ui_state->tag_stack.top; n != 0; n = n->next)
      {
        if(n->v.size == 1 && n->v.str[0] == '.')
        {
          break;
        }
        if(n->v.size != 0)
        {
          str8_list_push(scratch.arena, &tags, push_str8_copy(ui_build_arena(), n->v));
        }
      }
      node = push_array(ui_build_arena(), UI_TagsCacheNode, 1);
      SLLQueuePush(slot->first, slot->last, node);
      node->key = key;
      node->tags = str8_array_from_list(ui_build_arena(), &tags);
      scratch_end(scratch);
    }
  }
}

internal void
ui__pop_tags_key(void)
{
  if(ui_state->tags_key_stack_top != 0)
  {
    UI_TagsKeyStackNode *popped = ui_state->tags_key_stack_top;
    SLLStackPop(ui_state->tags_key_stack_top);
    SLLStackPush(ui_state->tags_key_stack_free, popped);
  }
}

//- rjf: manual implementations

internal String8
ui_top_tag(void)
{
  UI_StackTopImpl(ui_state, Tag, tag)
}

internal String8
ui_bottom_tag(void)
{
  UI_StackBottomImpl(ui_state, Tag, tag)
}

internal String8
ui_push_tag(String8 v)
{
  ui__push_tags_key_from_appended_string(v);
  UI_StackPushImpl(ui_state, Tag, tag, String8, push_str8_copy(ui_build_arena(), v))
}

internal String8
ui_pop_tag(void)
{
  ui__pop_tags_key();
  UI_StackPopImpl(ui_state, Tag, tag)
}

internal String8
ui_set_next_tag(String8 v)
{
  ui__push_tags_key_from_appended_string(v);
  UI_StackSetNextImpl(ui_state, Tag, tag, String8, push_str8_copy(ui_build_arena(), v))
}

//- rjf: helpers

internal Rng2F32
ui_push_rect(Rng2F32 rect)
{
  Rng2F32 replaced = {0};
  Vec2F32 size = dim_2f32(rect);
  replaced.x0 = ui_push_fixed_x(rect.x0);
  replaced.y0 = ui_push_fixed_y(rect.y0);
  replaced.x1 = replaced.x0 + ui_push_fixed_width(size.x);
  replaced.y1 = replaced.y0 + ui_push_fixed_height(size.y);
  return replaced;
}

internal Rng2F32
ui_pop_rect(void)
{
  Rng2F32 popped = {0};
  popped.x0 = ui_pop_fixed_x();
  popped.y0 = ui_pop_fixed_y();
  popped.x1 = popped.x0 + ui_pop_fixed_width();
  popped.y1 = popped.y0 + ui_pop_fixed_height();
  return popped;
}

internal void
ui_set_next_rect(Rng2F32 rect)
{
  Vec2F32 size = dim_2f32(rect);
  ui_set_next_fixed_x(rect.x0);
  ui_set_next_fixed_y(rect.y0);
  ui_set_next_fixed_width(size.x);
  ui_set_next_fixed_height(size.y);
}

internal UI_Size
ui_push_pref_size(Axis2 axis, UI_Size v)
{
  UI_Size result = zero_struct;
  switch(axis)
  {
    default: break;
    case Axis2_X: {result = ui_push_pref_width(v);}break;
    case Axis2_Y: {result = ui_push_pref_height(v);}break;
  }
  return result;
}

internal UI_Size
ui_pop_pref_size(Axis2 axis)
{
  UI_Size result = zero_struct;
  switch(axis)
  {
    default: break;
    case Axis2_X: {result = ui_pop_pref_width();}break;
    case Axis2_Y: {result = ui_pop_pref_height();}break;
  }
  return result;
}

internal UI_Size
ui_set_next_pref_size(Axis2 axis, UI_Size v)
{
  return (axis == Axis2_X ? ui_set_next_pref_width : ui_set_next_pref_height)(v);
}

// A radius past half the box's shorter side draws it as a pill: the rect
// shader distorts a radius larger than that.
internal F32
ui_corner_radius_fit(Rng2F32 rect, F32 radius)
{
  Vec2F32 dim = dim_2f32(rect);
  return Clamp(0.f, radius, Min(dim.x, dim.y)/2);
}

internal void
ui_push_corner_radius(F32 v)
{
  ui_push_corner_radius_00(v);
  ui_push_corner_radius_01(v);
  ui_push_corner_radius_10(v);
  ui_push_corner_radius_11(v);
}

internal void
ui_pop_corner_radius(void)
{
  ui_pop_corner_radius_00();
  ui_pop_corner_radius_01();
  ui_pop_corner_radius_10();
  ui_pop_corner_radius_11();
}

internal void
ui_push_tagf(char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 string = push_str8fv(scratch.arena, fmt, args);
  ui_push_tag(string);
  va_end(args);
  scratch_end(scratch);
}

internal F32
ui_top_px_height(void)
{
  F32 result = ui_top_font_size();
  for(UI_PrefHeightNode *n = ui_state->pref_height_stack.top; n != 0; n = n->next)
  {
    if(n->v.kind == UI_SizeKind_Pixels)
    {
      result = n->v.value;
      break;
    }
  }
  return result;
}

////////////////////////////////
//~ rjf: Generated Code

#include "generated/ui.meta.c"

internal void
ui_apply_text_edit_op(Arena *arena, UI_TxtOp op, U8 *buffer, U64 capacity, U64 *size, TxtPt *cursor, TxtPt *mark)
{
  if(!txt_pt_match(op.range.min, op.range.max) || op.replace.size)
  {
    String8 text = ui_push_string_replace_range(arena, str8(buffer, *size), r1s64(op.range.min.column, op.range.max.column), op.replace);
    *size = Min(capacity, text.size);
    MemoryCopy(buffer, text.str, *size);
  }
  if(op.flags & UI_TxtOpFlag_Copy && op.copy.size) { wm_set_clipboard_text(op.copy); }
  *cursor = op.cursor; *mark = op.mark;
  cursor->column = Clamp(1, cursor->column, (S64)*size+1);
  mark->column = Clamp(1, mark->column, (S64)*size+1);
}

internal void
ui_clear_edit_owner(UI_State *state)
{
  state->edit_owner_key = ui_key_zero();
  state->edit_owner_build = 0;
  state->edit_owner_selection = 0;
  state->edit_owner_undo = 0;
  state->edit_owner_redo = 0;
  state->edit_owner_terminal = 0;
  state->edit_owner_user = 0;
  state->edit_owner_enabled = 0;
  state->edit_owner_dispatch = 0;
}

internal void
ui_register_text_edit_owner(UI_Key key, TxtPt cursor, TxtPt mark)
{
  ui_state->edit_owner_key = key;
  ui_state->edit_owner_build = ui_state->build_index;
  ui_state->edit_owner_selection = !txt_pt_match(cursor, mark);
  ui_state->edit_owner_undo = 0;
  ui_state->edit_owner_redo = 0;
  ui_state->edit_owner_terminal = 0;
  ui_state->edit_owner_user = 0;
  ui_state->edit_owner_enabled = 0;
  ui_state->edit_owner_dispatch = 0;
}

internal B32
ui_consume_text_edit_events(UI_Key key, U8 *buffer, U64 capacity, U64 *size, TxtPt *cursor, TxtPt *mark, B32 target_only)
{
  B32 changed = 0;
  UI_Key previous = ui_state->edit_consumer_key;
  ui_state->edit_consumer_key = key;
  Temp scratch = scratch_begin(0, 0);
  for(UI_Event *evt = 0; ui_next_event(&evt);)
  {
    if(target_only && !evt->edit_owner_key) { continue; }
    if((evt->kind != UI_EventKind_Edit && evt->kind != UI_EventKind_Navigate && evt->kind != UI_EventKind_Text) || evt->delta_2s32.y) { continue; }
    UI_TxtOp op = ui_single_line_txt_op_from_event(scratch.arena, evt, str8(buffer, *size), *cursor, *mark);
    ui_apply_text_edit_op(scratch.arena, op, buffer, capacity, size, cursor, mark);
    ui_eat_event(evt);
    changed = 1;
  }
  scratch_end(scratch);
  ui_state->edit_consumer_key = previous;
  ui_register_text_edit_owner(key, *cursor, *mark);
  return changed;
}
