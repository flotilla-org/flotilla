// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

////////////////////////////////
//~ rjf: Basic Widgets

internal void
ui_divider(UI_Size size)
{
  UI_Box *parent = ui_top_parent();
  ui_set_next_pref_size(parent->child_layout_axis, size);
  ui_set_next_child_layout_axis(parent->child_layout_axis);
  UI_Box *box = ui_build_box_from_key(0, ui_key_zero());
  UI_Parent(box) UI_Padding(ui_pct(0.5f, 0.5f))
    UI_PrefSize(parent->child_layout_axis, ui_em(0.1f, 1.f))
    UI_BackgroundColor(ui_color_from_name(str8_lit("border")))
  {
    ui_set_next_child_layout_axis(axis2_flip(parent->child_layout_axis));
    UI_Box *spacing_parent = ui_build_box_from_key(0, ui_key_zero());
    UI_Parent(spacing_parent) UI_Padding(ui_em(1.f, 1.f)) UI_PrefSize(axis2_flip(parent->child_layout_axis), ui_pct(1, 0))
    {
      ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero());
    }
  }
}

internal UI_Signal
ui_label(String8 string)
{
  UI_Box *box = ui_build_box_from_string(UI_BoxFlag_DrawText, str8_zero());
  ui_box_equip_display_string(box, string);
  UI_Signal interact = ui_signal_from_box(box);
  return interact;
}

internal UI_Signal
ui_labelf(char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 string = push_str8fv(scratch.arena, fmt, args);
  va_end(args);
  UI_Signal result = ui_label(string);
  scratch_end(scratch);
  return result;
}

internal void
ui_label_multiline(F32 max, String8 string)
{
  Temp scratch = scratch_begin(0, 0);
  ui_set_next_child_layout_axis(Axis2_Y);
  ui_set_next_pref_height(ui_children_sum(1));
  UI_Box *box = ui_build_box_from_key(0, ui_key_zero());
  String8List lines = fnt_wrapped_string_lines_from_font_size_string_max(scratch.arena, ui_top_font(), ui_top_font_size(), 0, ui_top_tab_size(), string, max);
  for(String8Node *n = lines.first; n != 0; n = n->next)
  {
    ui_label(n->string);
  }
  scratch_end(scratch);
}

internal void
ui_label_multilinef(F32 max, char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 string = push_str8fv(scratch.arena, fmt, args);
  va_end(args);
  ui_label_multiline(max, string);
  scratch_end(scratch);
}

internal UI_Signal
ui_button(String8 string)
{
  UI_Box *box = ui_build_box_from_string(UI_BoxFlag_Clickable|
                                         UI_BoxFlag_DrawBackground|
                                         UI_BoxFlag_DrawBorder|
                                         UI_BoxFlag_DrawText|
                                         UI_BoxFlag_DrawHotEffects|
                                         UI_BoxFlag_DrawActiveEffects,
                                         string);
  UI_Signal interact = ui_signal_from_box(box);
  return interact;
}

internal UI_Signal
ui_buttonf(char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 string = push_str8fv(scratch.arena, fmt, args);
  va_end(args);
  UI_Signal result = ui_button(string);
  scratch_end(scratch);
  return result;
}

internal UI_Signal
ui_hover_label(String8 string)
{
  UI_Box *box = ui_build_box_from_string(UI_BoxFlag_Clickable|UI_BoxFlag_DrawText, string);
  UI_Signal interact = ui_signal_from_box(box);
  if(ui_hovering(interact))
  {
    box->flags |= UI_BoxFlag_DrawBorder;
  }
  return interact;
}

internal UI_Signal
ui_hover_labelf(char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 string = push_str8fv(scratch.arena, fmt, args);
  va_end(args);
  UI_Signal sig = ui_hover_label(string);
  scratch_end(scratch);
  return sig;
}

typedef struct UI_LineEditDrawData UI_LineEditDrawData;
struct UI_LineEditDrawData
{
  String8 edited_string;
  TxtPt cursor;
  TxtPt mark;
  B32 trail;
};

internal UI_BOX_CUSTOM_DRAW(ui_line_edit_draw)
{
  UI_LineEditDrawData *draw_data = (UI_LineEditDrawData *)user_data;
  FNT_Tag font = box->font;
  F32 font_size = box->font_size;
  F32 tab_size = box->tab_size;
  F32 focus_active_t = 0;
  for(UI_Box *p = box; !ui_box_is_nil(p); p = p->parent)
  {
    focus_active_t = Max(focus_active_t, p->focus_active_t);
  }
  Vec4F32 cursor_color = ui_color_from_tags_key_name(box->tags_key, str8_lit("cursor"));
  cursor_color.w *= focus_active_t;
  Vec4F32 select_color = ui_color_from_tags_key_name(box->tags_key, str8_lit("selection"));
  select_color.w *= (focus_active_t*0.2f + 0.8f);
  Vec4F32 trail_color = cursor_color;
  trail_color.w *= 0.25f;
  Vec2F32 text_position = ui_box_text_position(box);
  String8 edited_string = draw_data->edited_string;
  TxtPt cursor = draw_data->cursor;
  TxtPt mark = draw_data->mark;
  F32 cursor_pixel_off = fnt_dim_from_tag_size_string(font, font_size, 0, tab_size, str8_prefix(edited_string, cursor.column-1)).x;
  F32 cursor_pixel_off__animated = ui_anim(ui_key_from_stringf(box->key, "cursor_off_px"), cursor_pixel_off);
  F32 mark_pixel_off   = fnt_dim_from_tag_size_string(font, font_size, 0, tab_size, str8_prefix(edited_string, mark.column-1)).x;
  F32 cursor_thickness = ClampBot(1.f, floor_f32(font_size/10.f));
  Rng2F32 cursor_rect =
  {
    text_position.x + cursor_pixel_off,
    box->parent->parent->rect.y0+ui_top_font_size()*0.5f,
    text_position.x + cursor_pixel_off + cursor_thickness,
    box->parent->parent->rect.y1-ui_top_font_size()*0.5f,
  };
  Rng1F32 trail_off_span = r1f32(cursor_pixel_off, cursor_pixel_off__animated);
  Rng2F32 trail_rect =
  {
    text_position.x + trail_off_span.min,
    cursor_rect.y0,
    text_position.x + trail_off_span.max,
    cursor_rect.y1,
  };
  Rng2F32 mark_rect =
  {
    text_position.x + mark_pixel_off - cursor_thickness,
    box->parent->parent->rect.y0+ui_top_font_size()*0.5f,
    text_position.x + mark_pixel_off + cursor_thickness,
    box->parent->parent->rect.y1-ui_top_font_size()*0.5f,
  };
  Rng2F32 select_rect = union_2f32(cursor_rect, mark_rect);
  dr_rect(select_rect, select_color, font_size/2.f, 0, 1.f);
  dr_rect(cursor_rect, cursor_color, 0.f, 0, 0.f);
  if(draw_data->trail)
  {
    R_Rect2DInst *trail_inst = dr_rect(trail_rect, trail_color, ui_top_font_size()*0.2f, 0, 1.f);
    if(cursor_pixel_off > cursor_pixel_off__animated)
    {
      trail_inst->colors[Corner_00].w *= 0.1f;
      trail_inst->colors[Corner_01].w *= 0.1f;
    }
    else
    {
      trail_inst->colors[Corner_10].w *= 0.1f;
      trail_inst->colors[Corner_11].w *= 0.1f;
    }
  }
}

internal UI_Signal
ui_line_edit(TxtPt *cursor, TxtPt *mark, U8 *edit_buffer, U64 edit_buffer_size, U64 *edit_string_size_out, String8 pre_edit_value, String8 string)
{
  //- rjf: make key
  UI_Key key = ui_key_from_string(ui_active_seed_key(), string);
  
  //- rjf: calculate focus
  B32 is_auto_focus_hot = ui_is_key_auto_focus_hot(key);
  B32 is_auto_focus_active = ui_is_key_auto_focus_active(key);
  ui_push_focus_hot(is_auto_focus_hot ? UI_FocusKind_On : UI_FocusKind_Null);
  ui_push_focus_active(is_auto_focus_active ? UI_FocusKind_On : UI_FocusKind_Null);
  B32 is_focus_hot    = ui_is_focus_hot();
  B32 is_focus_active = ui_is_focus_active();
  B32 is_focus_hot_disabled = (!is_focus_hot && ui_top_focus_hot() == UI_FocusKind_On);
  B32 is_focus_active_disabled = (!is_focus_active && ui_top_focus_active() == UI_FocusKind_On);
  
  //- rjf: build top-level box
  ui_set_next_hover_cursor(is_focus_active ? WM_Cursor_IBar : WM_Cursor_Pointer);
  UI_Box *box = ui_build_box_from_key(UI_BoxFlag_DrawBackground|
                                      UI_BoxFlag_DrawBorder|
                                      UI_BoxFlag_MouseClickable|
                                      UI_BoxFlag_ClickToFocus|
                                      ((is_auto_focus_hot || is_auto_focus_active)*UI_BoxFlag_KeyboardClickable)|
                                      UI_BoxFlag_DrawHotEffects|
                                      (is_focus_active || is_focus_active_disabled)*(UI_BoxFlag_Clip|UI_BoxFlag_AllowOverflowX|UI_BoxFlag_ViewClamp),
                                      key);
  
  //- rjf: take navigation actions for editing
  B32 changes_made = 0;
  if(is_focus_active || (is_focus_active_disabled && ui_state->edit_menu_focus && ui_key_match(key, ui_state->edit_owner_key)))
  {
    changes_made = ui_consume_text_edit_events(key, edit_buffer, edit_buffer_size, edit_string_size_out, cursor, mark, !is_focus_active);
  }
  
  //- rjf: build contents
  TxtPt mouse_pt = {0};
  F32 cursor_off = 0;
  UI_Parent(box)
  {
    String8 edit_string = str8(edit_buffer, edit_string_size_out[0]);
    if(!is_focus_active && !is_focus_active_disabled)
    {
      String8 display_string = ui_display_part_from_key_string(string);
      if(pre_edit_value.size != 0)
      {
        display_string = pre_edit_value;
      }
      ui_label(display_string);
    }
    else
    {
      F32 total_text_width = fnt_dim_from_tag_size_string(ui_top_font(), ui_top_font_size(), 0, ui_top_tab_size(), edit_string).x;
      ui_set_next_pref_width(ui_px(total_text_width+ui_top_font_size()*5, 1.f));
      UI_Box *editstr_box = ui_build_box_from_stringf(UI_BoxFlag_DrawText|UI_BoxFlag_DisableTextTrunc, "###editstr");
      UI_LineEditDrawData *draw_data = push_array(ui_build_arena(), UI_LineEditDrawData, 1);
      draw_data->edited_string = push_str8_copy(ui_build_arena(), edit_string);
      draw_data->cursor = *cursor;
      draw_data->mark = *mark;
      draw_data->trail = 1;
      ui_box_equip_display_string(editstr_box, edit_string);
      ui_box_equip_custom_draw(editstr_box, ui_line_edit_draw, draw_data);
      mouse_pt = txt_pt(1, 1+ui_box_char_pos_from_xy(editstr_box, ui_mouse()));
      cursor_off = fnt_dim_from_tag_size_string(ui_top_font(), ui_top_font_size(), 0, ui_top_tab_size(), str8_prefix(edit_string, cursor->column-1)).x;
    }
  }
  
  //- rjf: interact
  UI_Signal sig = ui_signal_from_box(box);
  if(!is_focus_active && sig.f&(UI_SignalFlag_DoubleClicked|UI_SignalFlag_KeyboardPressed))
  {
    String8 edit_string = pre_edit_value;
    edit_string.size = Min(edit_buffer_size, pre_edit_value.size);
    MemoryCopy(edit_buffer, edit_string.str, edit_string.size);
    edit_string_size_out[0] = edit_string.size;
    ui_set_auto_focus_active_key(key);
    ui_kill_action();
    *cursor = txt_pt(1, edit_string.size+1);
    *mark = txt_pt(1, 1);
  }
  if(is_focus_active && sig.f&UI_SignalFlag_KeyboardPressed)
  {
    ui_set_auto_focus_active_key(ui_key_zero());
    sig.f |= UI_SignalFlag_Commit;
  }
  if(is_focus_active && ui_dragging(sig))
  {
    if(ui_pressed(sig))
    {
      *mark = mouse_pt;
    }
    *cursor = mouse_pt;
  }
  
  //- rjf: focus cursor
  {
    Rng1F32 cursor_range_px  = r1f32(cursor_off-ui_top_font_size()*2.f, cursor_off+ui_top_font_size()*2.f);
    Rng1F32 visible_range_px = r1f32(box->view_off_target.x, box->view_off_target.x + dim_2f32(box->rect).x);
    cursor_range_px.min = ClampBot(0, cursor_range_px.min);
    cursor_range_px.max = ClampBot(0, cursor_range_px.max);
    F32 min_delta = cursor_range_px.min-visible_range_px.min;
    F32 max_delta = cursor_range_px.max-visible_range_px.max;
    min_delta = Min(min_delta, 0);
    max_delta = Max(max_delta, 0);
    box->view_off_target.x += min_delta;
    box->view_off_target.x += max_delta;
  }
  
  //- rjf: pop focus
  ui_pop_focus_hot();
  ui_pop_focus_active();
  
  return sig;
}

internal UI_Signal
ui_line_editf(TxtPt *cursor, TxtPt *mark, U8 *edit_buffer, U64 edit_buffer_size, U64 *edit_string_size_out, String8 pre_edit_value, char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 string = push_str8fv(scratch.arena, fmt, args);
  va_end(args);
  UI_Signal result = ui_line_edit(cursor, mark, edit_buffer, edit_buffer_size, edit_string_size_out, pre_edit_value, string);
  scratch_end(scratch);
  return result;
}

////////////////////////////////
//~ rjf: Images

typedef struct UI_ImageDrawData UI_ImageDrawData;
struct UI_ImageDrawData
{
  R_Handle texture;
  R_Tex2DSampleKind sample_kind;
  Rng2F32 region;
  Vec4F32 tint;
  F32 blur;
};

internal UI_BOX_CUSTOM_DRAW(ui_image_draw)
{
  UI_ImageDrawData *draw_data = (UI_ImageDrawData *)user_data;
  if(r_handle_match(draw_data->texture, r_handle_zero()))
  {
    R_Rect2DInst *inst = dr_rect(box->rect, v4f32(0, 0, 0, 0), 0, 0, 1.f);
    MemoryCopyArray(inst->corner_radii, box->corner_radii);
  }
  else DR_Tex2DSampleKindScope(draw_data->sample_kind)
  {
    R_Rect2DInst *inst = dr_img(box->rect, draw_data->region, draw_data->texture, draw_data->tint, 0, 0, 0);
    MemoryCopyArray(inst->corner_radii, box->corner_radii);
  }
  if(draw_data->blur > 0.01f)
  {
    Rng2F32 clip = box->rect;
    for(UI_Box *b = box->parent; !ui_box_is_nil(b); b = b->parent)
    {
      if(b->flags & UI_BoxFlag_Clip)
      {
        clip = intersect_2f32(b->rect, clip);
      }
    }
    R_PassParams_Blur *blur = dr_blur(intersect_2f32(clip, box->rect), draw_data->blur, 0);
    MemoryCopyArray(blur->corner_radii, box->corner_radii);
  }
}

internal UI_Signal
ui_image(R_Handle texture, R_Tex2DSampleKind sample_kind, Rng2F32 region, Vec4F32 tint, F32 blur, String8 string)
{
  UI_Box *box = ui_build_box_from_string(0, string);
  UI_ImageDrawData *draw_data = push_array(ui_build_arena(), UI_ImageDrawData, 1);
  draw_data->texture = texture;
  draw_data->sample_kind = sample_kind;
  draw_data->region = region;
  draw_data->tint = tint;
  draw_data->blur = blur;
  ui_box_equip_custom_draw(box, ui_image_draw, draw_data);
  UI_Signal sig = ui_signal_from_box(box);
  return sig;
}

internal UI_Signal
ui_imagef(R_Handle texture, R_Tex2DSampleKind sample_kind, Rng2F32 region, Vec4F32 tint, F32 blur, char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 string = push_str8fv(scratch.arena, fmt, args);
  va_end(args);
  UI_Signal result = ui_image(texture, sample_kind, region, tint, blur, string);
  scratch_end(scratch);
  return result;
}

////////////////////////////////
//~ rjf: Special Buttons

internal UI_Signal
ui_expander(B32 is_expanded, String8 string)
{
  ui_set_next_hover_cursor(WM_Cursor_HandPoint);
  ui_set_next_text_alignment(UI_TextAlign_Center);
  ui_set_next_font(ui_icon_font());
  UI_Box *box = ui_build_box_from_string(UI_BoxFlag_Clickable|UI_BoxFlag_DrawText, string);
  ui_box_equip_display_string(box, is_expanded ? str8_lit("v") : str8_lit(">"));
  UI_Signal sig = ui_signal_from_box(box);
  return sig;
}

internal UI_Signal
ui_expanderf(B32 is_expanded, char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 string = push_str8fv(scratch.arena, fmt, args);
  va_end(args);
  UI_Signal sig = ui_expander(is_expanded, string);
  scratch_end(scratch);
  return sig;
}

internal UI_Signal
ui_sort_header(B32 sorting, B32 ascending, String8 string)
{
  ui_set_next_child_layout_axis(Axis2_X);
  ui_set_next_hover_cursor(WM_Cursor_HandPoint);
  UI_Box *box = ui_build_box_from_string(UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawActiveEffects, string);
  ui_push_parent(box);
  
  // rjf: make icon
  if(sorting)
  {
    ui_set_next_pref_width(ui_em(1.8f, 1.f));
    ui_set_next_text_alignment(UI_TextAlign_Center);
    ui_set_next_font(ui_icon_font());
    UI_Box *icon = ui_build_box_from_string(UI_BoxFlag_DrawText, str8_lit(""));
    ui_box_equip_display_string(icon, ascending ? str8_lit("^") : str8_lit("v"));
  }
  
  // rjf: make text
  {
    ui_label(string);
  }
  
  ui_pop_parent();
  UI_Signal interact = ui_signal_from_box(box);
  return interact;
}

internal UI_Signal
ui_sort_headerf(B32 sorting, B32 ascending, char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 string = push_str8fv(scratch.arena, fmt, args);
  va_end(args);
  UI_Signal sig = ui_sort_header(sorting, ascending, string);
  scratch_end(scratch);
  return sig;
}

////////////////////////////////
//~ rjf: Color Pickers

//- rjf: tooltips

internal void
ui_do_color_tooltip_hsva(Vec4F32 hsva)
{
  Vec3F32 hsv = v3f32(hsva.x, hsva.y, hsva.z);
  Vec3F32 rgb = rgb_from_hsv(hsv);
  Vec4F32 rgba = v4f32(rgb.x, rgb.y, rgb.z, hsva.w);
  UI_Tooltip UI_Padding(ui_em(2.f, 1.f))
  {
    UI_PrefWidth(ui_em(22.f, 1.f)) UI_PrefHeight(ui_em(6.f, 1.f)) UI_Row UI_Padding(ui_pct(1, 0))
    {
      UI_BackgroundColor(linear_from_srgba(rgba))
        UI_CornerRadius(4.f)
        UI_PrefWidth(ui_em(6.f, 1.f)) UI_PrefHeight(ui_em(6.f, 1.f))
        ui_build_box_from_string(UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawBackground, str8_lit(""));
    }
    ui_spacer(ui_em(0.3f, 1.f));
    UI_PrefWidth(ui_em(22.f, 1.f)) UI_TextAlignment(UI_TextAlign_Center)
    {
      ui_labelf("Hex: #%02x%02x%02x%02x", (U8)(rgba.x*255.f), (U8)(rgba.y*255.f), (U8)(rgba.z*255.f), (U8)(rgba.w*255.f));
    }
    ui_spacer(ui_em(0.3f, 1.f));
    UI_PrefWidth(ui_em(22.f, 1.f)) UI_PrefHeight(ui_children_sum(1)) UI_Row
    {
      UI_WidthFill UI_Column UI_PrefHeight(ui_em(1.8f, 1.f))
      {
        ui_labelf("Red: %.2f", rgba.x);
        ui_labelf("Green: %.2f", rgba.y);
        ui_labelf("Blue: %.2f", rgba.z);
        ui_labelf("Alpha: %.2f", rgba.w);
      }
      UI_WidthFill UI_Column UI_PrefHeight(ui_em(1.8f, 1.f))
      {
        ui_labelf("Hue: %.2f", hsva.x);
        ui_labelf("Sat: %.2f", hsva.y);
        ui_labelf("Val: %.2f", hsva.z);
        ui_labelf("Alpha: %.2f", hsva.w);
      }
    }
  }
}

////////////////////////////////
//~ rjf: Simple Layout Widgets

internal UI_Box *ui_row_begin(void)    { return ui_named_row_begin(str8_lit("")); }
internal UI_Signal ui_row_end(void)    { return ui_named_row_end(); }
internal UI_Box *ui_column_begin(void) { return ui_named_column_begin(str8_lit("")); }
internal UI_Signal ui_column_end(void) { return ui_named_column_end(); }

internal UI_Box *
ui_named_row_begin(String8 string)
{
  ui_set_next_child_layout_axis(Axis2_X);
  UI_Box *box = ui_build_box_from_string(0, string);
  ui_push_parent(box);
  return box;
}

internal UI_Signal
ui_named_row_end(void)
{
  UI_Box *box = ui_pop_parent();
  UI_Signal sig = ui_signal_from_box(box);
  return sig;
}

internal UI_Box *
ui_named_column_begin(String8 string)
{
  ui_set_next_child_layout_axis(Axis2_Y);
  UI_Box *box = ui_build_box_from_string(0, string);
  ui_push_parent(box);
  return box;
}

internal UI_Signal
ui_named_column_end(void)
{
  UI_Box *box = ui_pop_parent();
  UI_Signal sig = ui_signal_from_box(box);
  return sig;
}

////////////////////////////////
//~ rjf: Floating Panes

internal UI_Box *
ui_pane_begin(Rng2F32 rect, String8 string)
{
  ui_push_rect(rect);
  ui_set_next_child_layout_axis(Axis2_Y);
  UI_Box *box = ui_build_box_from_string(UI_BoxFlag_Clickable|UI_BoxFlag_Clip|UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawBackground, string);
  ui_pop_rect();
  ui_push_parent(box);
  ui_push_pref_width(ui_pct(1, 0));
  return box;
}

internal UI_Box *
ui_pane_beginf(Rng2F32 rect, char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 string = push_str8fv(scratch.arena, fmt, args);
  va_end(args);
  UI_Box *box = ui_pane_begin(rect, string);
  scratch_end(scratch);
  return box;
}

internal UI_Signal
ui_pane_end(void)
{
  ui_pop_pref_width();
  UI_Box *box = ui_pop_parent();
  UI_Signal sig = ui_signal_from_box(box);
  return sig;
}

////////////////////////////////
//~ rjf: Tables

thread_static U64 ui_ts_col_pct_count = 0;
thread_static F32 *ui_ts_col_pcts_stable = 0;
thread_static U64 ui_ts_vector_idx = 0;
thread_static U64 ui_ts_cell_idx = 0;

internal void
ui_table_begin(U64 column_pct_count, F32 **column_pcts, String8 string)
{
  //- rjf: store off persistent, user-provided column info
  ui_ts_col_pct_count = column_pct_count;
  
  //- rjf: build main table parent
  ui_set_next_pref_height(ui_children_sum(1));
  ui_set_next_child_layout_axis(Axis2_Y);
  UI_Box *table = ui_build_box_from_string(0, string);
  ui_push_parent(table);
  
  //- rjf: build column boundaries
  F32 x_off = (ui_ts_col_pct_count > 0 ? *column_pcts[0] : 0) * dim_2f32(table->rect).x;
  for(U64 column_idx = 1; column_idx < ui_ts_col_pct_count; column_idx += 1)
  {
    // rjf: build base rectangle
    Rng2F32 rect = {0};
    {
      rect.x0 = x_off-3.f;
      rect.y0 = 0;
      rect.x1 = x_off+3.f;
      rect.y1 = dim_2f32(table->rect).y;
      x_off += *column_pcts[column_idx] * dim_2f32(table->rect).x;
    }
    
    // rjf: make column boundary widget
    UI_Rect(rect)
    {
      ui_set_next_hover_cursor(WM_Cursor_LeftRight);
      UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_Clickable, "###%S_boundary_%I64u", table->string, column_idx);
      
      F32 *left_pct_ptr  = column_idx < ui_ts_col_pct_count ? column_pcts[column_idx-1] : 0;
      F32 *right_pct_ptr = column_idx < ui_ts_col_pct_count ? column_pcts[column_idx] : 0;
      
      // rjf: boundary dragging
      UI_Signal interact = ui_signal_from_box(box);
      if(ui_dragging(interact))
      {
        if(ui_pressed(interact))
        {
          Vec2F32 v = v2f32(*left_pct_ptr, *right_pct_ptr);
          ui_store_drag_struct(&v);
        }
        
        // rjf: calculate how much space we're dividing amongst the columns that
        // the user can resize
        F32 adjustable_table_dim = 0;
        if(table->child_layout_axis == Axis2_Y)
        {
          adjustable_table_dim = dim_2f32(table->rect).x;
        }
        else
        {
          U64 child_idx = 0;
          for(UI_Box *v = table->first; !ui_box_is_nil(v); v = v->next, child_idx += 1)
          {
            U64 column_idx = (child_idx+1);
            if(column_idx < ui_ts_col_pct_count)
            {
              adjustable_table_dim += dim_2f32(v->rect).x;
            }
            else
            {
              break;
            }
          }
        }
        
        // rjf: calculate diff
        F32 min_size = 30.f;
        F32 left_pct__before     = ui_get_drag_struct(Vec2F32)->x;
        F32 left_pixels__before  = left_pct__before * adjustable_table_dim;
        F32 left_pixels__after   = left_pixels__before + ui_drag_delta().x;
        
        // rjf: clamp left side
        if(left_pixels__after < min_size)
        {
          left_pixels__after = min_size;
        }
        
        // rjf: calculate right side
        F32 left_pct__after      = left_pixels__after / adjustable_table_dim;
        F32 pct_delta            = left_pct__after - left_pct__before;
        F32 right_pct__before    = ui_get_drag_struct(Vec2F32)->y;
        F32 right_pct__after     = right_pct__before - pct_delta;
        F32 right_pixels__after  = right_pct__after * adjustable_table_dim;
        
        // rjf: clamp right side & back-solve
        if(right_pixels__after < min_size)
        {
          right_pixels__after = min_size;
          right_pct__after = right_pixels__after/adjustable_table_dim;
          pct_delta = -(right_pct__after-right_pct__before);
          left_pct__after = left_pct__before+pct_delta;
        }
        
        // rjf: commit new percentages
        *left_pct_ptr = left_pct__after;
        *right_pct_ptr = right_pct__after;
      }
    }
  }
  
  //- rjf: form stable pcts
  ui_ts_col_pcts_stable = push_array(ui_build_arena(), F32, ui_ts_col_pct_count);
  for(U64 idx = 0; idx < column_pct_count; idx += 1)
  {
    ui_ts_col_pcts_stable[idx] = *column_pcts[idx];
  }
  
  ui_ts_vector_idx = 0;
}

internal void
ui_table_beginf(U64 column_pct_count, F32 **column_pcts, char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 string = push_str8fv(scratch.arena, fmt, args);
  va_end(args);
  ui_table_begin(column_pct_count, column_pcts, string);
  scratch_end(scratch);
}

internal void
ui_table_end(void)
{
  ui_pop_parent();
}

internal UI_Box *
ui_named_table_vector_begin(String8 string)
{
  ui_set_next_pref_width(ui_pct(1, 0));
  ui_set_next_child_layout_axis(Axis2_X);
  UI_Box *vector = ui_build_box_from_string(UI_BoxFlag_DrawSideBottom, string);
  ui_ts_vector_idx += 1;
  ui_ts_cell_idx = 0;
  ui_push_parent(vector);
  return vector;
}

internal UI_Box *
ui_named_table_vector_beginf(char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 string = push_str8fv(scratch.arena, fmt, args);
  va_end(args);
  UI_Box *vector = ui_named_table_vector_begin(string);
  scratch_end(scratch);
  return vector;
}

internal UI_Box *
ui_table_vector_begin(void)
{
  UI_Box *table = ui_top_parent();
  UI_Box *vector = ui_named_table_vector_beginf("###tbl_vec_%p_%I64u", table, ui_ts_vector_idx);
  return vector;
}

internal UI_Signal
ui_table_vector_end(void)
{
  UI_Box *box = ui_pop_parent();
  return ui_signal_from_box(box);
}

internal UI_Box *
ui_table_cell_begin(void)
{
  U64 column_idx = ui_ts_cell_idx;
  F32 width_pct = column_idx < ui_ts_col_pct_count ? ui_ts_col_pcts_stable[column_idx] : 1.f;
  return ui_table_cell_sized_begin(ui_pct(width_pct, 0));
}

internal UI_Signal
ui_table_cell_end(void)
{
  UI_Box *cell = ui_pop_parent();
  return ui_signal_from_box(cell);
}

internal UI_Box *
ui_table_cell_sized_begin(UI_Size size)
{
  UI_Box *vector = ui_top_parent();
  U64 column_idx = ui_ts_cell_idx;
  ui_ts_cell_idx += 1;
  ui_set_next_pref_width(size);
  ui_set_next_child_layout_axis(Axis2_X);
  UI_Box *cell = ui_build_box_from_stringf((column_idx > 0 ? UI_BoxFlag_DrawSideLeft : 0), "###tbl_cell_%p_%I64u", vector, ui_ts_cell_idx);
  ui_push_parent(cell);
  return cell;
}

////////////////////////////////
//~ rjf: Scroll Regions

internal U64
ui_scroll_list_row_from_item(UI_ScrollListRowBlockArray *blocks, U64 item)
{
  U64 result = 0;
  {
    U64 row_idx = 0;
    U64 item_idx = 0;
    for(U64 block_idx = 0; block_idx < blocks->count; block_idx += 1)
    {
      UI_ScrollListRowBlock *block = &blocks->v[block_idx];
      U64 next_row_idx = row_idx + block->row_count;
      U64 next_item_idx= item_idx+ block->item_count;
      if(item_idx <= item && item < next_item_idx)
      {
        U64 item_off_rows = (item-item_idx) * (block->row_count/block->item_count);
        result = row_idx + item_off_rows;
        break;
      }
      row_idx = next_row_idx;
      item_idx = next_item_idx;
    }
  }
  return result;
}

internal U64
ui_scroll_list_item_from_row(UI_ScrollListRowBlockArray *blocks, U64 row)
{
  U64 result = 0;
  {
    U64 row_idx = 0;
    U64 item_idx = 0;
    for(U64 block_idx = 0; block_idx < blocks->count; block_idx += 1)
    {
      UI_ScrollListRowBlock *block = &blocks->v[block_idx];
      U64 next_row_idx = row_idx + block->row_count;
      U64 next_item_idx= item_idx+ block->item_count;
      if(row_idx <= row && row < next_row_idx)
      {
        result = item_idx;
        break;
      }
      row_idx = next_row_idx;
      item_idx = next_item_idx;
    }
  }
  return result;
}

// uishell: single styled implementation backing both the classic and the
// overlay style. It knows no units: it draws `thumb` and says what the user
// did, and the caller moves its content (ui_scroll_pt_from_bar_signal for a
// UI_ScrollPt). The only style differences are the arrow buttons + bordered
// gutter (classic only) and the thumb's rendering (a button vs. a faded pill).
// vis_t is a normalized [0,1] visibility used only by the overlay thumb's
// opacity; classic callers pass 1.f. drag_origin (drag_origin_size bytes, at
// most UI_SCROLL_BAR_DRAG_ORIGIN_MAX) is copied when a drag begins and handed
// back on each frame of it, so a drag moves from where it began.
internal UI_ScrollBarSignal
ui_scroll_bar_styled(Axis2 axis, UI_Size off_axis_size, UI_ScrollBarStyle style, F32 vis_t, UI_ScrollThumb thumb,
                     void *drag_origin, U64 drag_origin_size)
{
  B32 overlay = (style == UI_ScrollBarStyle_Overlay);
  ui_push_tag(str8_lit("scroll_bar"));
  if(!overlay) { ui_push_font_size(ui_bottom_font_size()*0.65f); }

  //- rjf: unpack
  B32 scrollable = thumb.size < 1;
  F32 thumb_fraction = scrollable ? Clamp(0.05f, (F32)thumb.size, 1.f) : 1.f;
  F32 position_fraction = Clamp(0.f, (F32)thumb.fraction, 1.f);

  //- rjf: produce extra flags for cases in which scrolling is disabled
  UI_BoxFlags disabled_flags = 0;
  if(!scrollable)
  {
    disabled_flags |= UI_BoxFlag_Disabled;
  }

  //- rjf: build main container (classic: bordered gutter; overlay: transparent
  // floating strip whose geometry + Floating flag are set by the caller)
  ui_set_next_pref_size(axis2_flip(axis), off_axis_size);
  ui_set_next_child_layout_axis(axis);
  UI_Box *container_box = ui_build_box_from_key(overlay ? 0 : UI_BoxFlag_DrawBorder, ui_key_zero());

  //- rjf: build scroll-min button (classic only)
  UI_Signal min_scroll_sig = {0};
  if(!overlay) UI_Parent(container_box)
    UI_PrefSize(axis, off_axis_size)
    UI_Flags(UI_BoxFlag_DrawBorder|disabled_flags)
    UI_TextAlignment(UI_TextAlign_Center)
    UI_Font(ui_icon_font())
    UI_TextRasterFlags(FNT_RasterFlag_Smooth)
    UI_TagF("weak")
  {
    String8 arrow_string = ui_icon_string_from_kind(axis == Axis2_X ? UI_IconKind_LeftArrow : UI_IconKind_UpArrow);
    min_scroll_sig = ui_buttonf("%S##_min_scroll_%i", arrow_string, axis);
  }

  //- rjf: main scroller area
  UI_Signal space_before_sig = {0};
  UI_Signal space_after_sig = {0};
  UI_Signal scroller_sig = {0};
  UI_Box *scroll_area_box = &ui_nil_box;
  UI_Box *scroller_box = &ui_nil_box;
  UI_Parent(container_box)
  {
    ui_set_next_pref_size(axis, ui_pct(1, 0));
    ui_set_next_child_layout_axis(axis);
    scroll_area_box = ui_build_box_from_stringf(0, "##_scroll_area_%i", axis);
    UI_Parent(scroll_area_box)
    {
      // rjf: space before
      if(scrollable)
      {
        ui_set_next_pref_size(axis, ui_pct(position_fraction*(1.f-thumb_fraction), 0));
        // Either style's track pages. An overlay bar takes clicks only while
        // it is up, on its own strip, so content under a fading one stays
        // reachable (ui_scroll_region_build_thumbs, #665).
        UI_Box *space_before_box = ui_build_box_from_stringf(UI_BoxFlag_Clickable, "##scroll_area_before");
        space_before_sig = ui_signal_from_box(space_before_box);
      }

      // rjf: scroller
      UI_Flags(disabled_flags) UI_PrefSize(axis, ui_pct(thumb_fraction, 0.f))
      {
        if(overlay)
        {
          // uishell: a rounded pill painted with the primary text color, so it
          // reads against the background the way text does. Faded by vis_t; the
          // hot/active effects still brighten it when hovered/grabbed.
          Vec4F32 thumb_color = ui_color_from_name(str8_lit("text"));
          ui_set_next_transparency(1.f - vis_t*0.85f);
          ui_set_next_background_color(thumb_color);
          UI_CornerRadius(off_axis_size.value*0.5f)
          {
            scroller_box = ui_build_box_from_stringf(UI_BoxFlag_Clickable|
                                                     UI_BoxFlag_DrawBackground|
                                                     UI_BoxFlag_DrawHotEffects|
                                                     UI_BoxFlag_DrawActiveEffects,
                                                     "##_scroller_%i", axis);
            scroller_sig = ui_signal_from_box(scroller_box);
          }
        }
        else
        {
          scroller_sig = ui_buttonf("##_scroller_%i", axis);
          scroller_box = scroller_sig.box;
        }
      }

      // rjf: space after
      if(scrollable)
      {
        ui_set_next_pref_size(axis, ui_pct((1.f-position_fraction)*(1.f-thumb_fraction), 0));
        UI_Box *space_after_box = ui_build_box_from_stringf(UI_BoxFlag_Clickable, "##scroll_area_after");
        space_after_sig = ui_signal_from_box(space_after_box);
      }
    }
  }

  //- rjf: build scroll-max button (classic only)
  UI_Signal max_scroll_sig = {0};
  if(!overlay) UI_Parent(container_box)
    UI_PrefSize(axis, off_axis_size)
    UI_Flags(UI_BoxFlag_DrawBorder|disabled_flags)
    UI_TextAlignment(UI_TextAlign_Center)
    UI_Font(ui_icon_font())
    UI_TextRasterFlags(FNT_RasterFlag_Smooth)
    UI_TagF("weak")
  {
    String8 arrow_string = ui_icon_string_from_kind(axis == Axis2_X ? UI_IconKind_RightArrow : UI_IconKind_DownArrow);
    max_scroll_sig = ui_buttonf("%S##_max_scroll_%i", arrow_string, axis);
  }

  //- rjf: signals -> what the user did (min/max sigs are zero for overlay)
  UI_ScrollBarSignal result = {0};
  {
    typedef struct UI_ScrollBarDragData UI_ScrollBarDragData;
    struct UI_ScrollBarDragData
    {
      F32 scroll_space_px;
      U64 origin[UI_SCROLL_BAR_DRAG_ORIGIN_MAX/sizeof(U64)]; // U64s: handed back aligned
    };
    if(ui_dragging(scroller_sig))
    {
      if(ui_pressed(scroller_sig))
      {
        UI_ScrollBarDragData drag_data = {(floor_f32(dim_2f32(scroll_area_box->rect).v[axis])-floor_f32(dim_2f32(scroller_box->rect).v[axis]))};
        Assert(drag_origin_size <= sizeof(drag_data.origin));
        if(drag_origin != 0) { MemoryCopy(drag_data.origin, drag_origin, Min(drag_origin_size, sizeof(drag_data.origin))); }
        ui_store_drag_struct(&drag_data);
      }
      UI_ScrollBarDragData *drag_data = ui_get_drag_struct(UI_ScrollBarDragData);
      F32 drag_delta = ui_drag_delta().v[axis];
      result.kind = UI_ScrollBarActionKind_Drag;
      result.drag_origin = drag_data->origin;
      result.drag_moved = (drag_delta != 0);
      result.drag_pct = drag_data->scroll_space_px > 0 ? drag_delta / drag_data->scroll_space_px : 0;
    }
    // Held, the track and the arrows repeat each frame.
    if(ui_dragging(min_scroll_sig) || ui_dragging(space_before_sig))
    {
      result.step = -1;
      result.page = ui_dragging(space_before_sig);
    }
    if(ui_dragging(max_scroll_sig) || ui_dragging(space_after_sig))
    {
      result.step = +1;
      result.page = ui_dragging(space_after_sig);
    }
  }

  if(!overlay) { ui_pop_font_size(); }
  ui_pop_tag();
  return result;
}

//- uishell: the bar over a UI_ScrollPt, in its content's units

StaticAssert(sizeof(UI_ScrollPt) <= UI_SCROLL_BAR_DRAG_ORIGIN_MAX, ui_scroll_pt_fits_drag_origin);

// The thumb of `pt` in `range` (its legal positions) with `visible` shown.
internal UI_ScrollThumb
ui_scroll_thumb_from_pt(UI_ScrollPt pt, Rng1S64 range, S64 visible)
{
  S64 range_dim = Max(dim_1s64(range), 1);
  UI_ScrollThumb thumb = {0};
  thumb.size = range.max <= range.min ? 1 : (F64)Max(visible, 1)/((F64)range_dim + Max(visible, 1));
  // A range wider than a point scrolls, even where a huge `visible` swamps
  // range_dim and the F64 sum rounds the share up to 1; the largest F64
  // below 1 still draws as the full-track thumb it always did.
  if(range.max > range.min && thumb.size >= 1) { thumb.size = 1 - 0x1p-53; }
  thumb.fraction = ((F64)(pt.idx-range.min) + ui_scroll_pt_offset(pt))/(F64)range_dim;
  return thumb;
}

// Where a drag of pt's bar begins: the displayed position, including
// animation displacement.
internal UI_ScrollPt
ui_scroll_pt_drag_origin(UI_ScrollPt pt, Rng1S64 range)
{
  UI_ScrollPt origin = pt;
  ui_scroll_pt_scroll(&origin, pt.off, range, 0);
  origin.off = 0;
  return origin;
}

// pt moved as `sig` says, where the bar was given ui_scroll_pt_drag_origin(pt).
// A drag moves whole indices as integers; dragging must not float a large index.
internal UI_ScrollPt
ui_scroll_pt_from_bar_signal(UI_ScrollPt pt, Rng1S64 range, S64 visible, UI_ScrollBarSignal sig)
{
  S64 range_dim = Max(dim_1s64(range), 1);
  UI_ScrollPt new_pt = pt;
  if(sig.kind == UI_ScrollBarActionKind_Drag)
  {
    MemoryCopy(&new_pt, sig.drag_origin, sizeof(new_pt));
    if(sig.drag_moved)
    {
      ui_scroll_pt_scroll(&new_pt, sig.drag_pct*range_dim, range, 0);
    }
  }
  if(sig.step != 0)
  {
    S64 new_idx = new_pt.idx + sig.step*(sig.page ? Max(visible, 1) : 1);
    new_idx = Clamp(range.min, new_idx, range.max);
    ui_scroll_pt_target_idx(&new_pt, new_idx);
  }
  return new_pt;
}

//- uishell: active scroll-bar style (set per-frame by the shell from settings)
thread_static UI_ScrollBarStyle ui_active_scroll_bar_style_v = UI_ScrollBarStyle_Classic;

internal void
ui_set_active_scroll_bar_style(UI_ScrollBarStyle style)
{
  ui_active_scroll_bar_style_v = style;
}

internal UI_ScrollBarStyle
ui_active_scroll_bar_style(void)
{
  return ui_active_scroll_bar_style_v;
}

thread_static F32 ui_scroll_list_row_height_px = 0;
thread_static B32 ui_scroll_list_snap_scroll = 0;
thread_static UI_ScrollPt *ui_scroll_list_scroll_pt_ptr = 0;
thread_static Rng1S64 ui_scroll_list_scroll_idx_rng = {0};

internal void
ui_scroll_list_begin(UI_ScrollListParams *params, UI_ScrollPt *scroll_pt, Vec2S64 *cursor_out, Vec2S64 *mark_out, Rng1S64 *visible_row_range_out, UI_ScrollListSignal *signal_out)
{
  //- rjf: unpack arguments
  Rng1S64 scroll_row_idx_range = r1s64(params->item_range.min, ClampBot(params->item_range.min, params->item_range.max-1));
  S64 num_possible_visible_rows = params->row_height_px > 0 ? (S64)(params->dim_px.y/params->row_height_px) : 0;
  ui_scroll_pt_clamp_idx(scroll_pt, scroll_row_idx_range);
  
  //- rjf: do keyboard navigation
  B32 moved = 0;
  if(params->flags & UI_ScrollListFlag_Nav && cursor_out != 0 && ui_is_focus_active())
  {
    Vec2S64 cursor = *cursor_out;
    Vec2S64 mark = mark_out ? *mark_out : cursor;
    for(UI_Event *evt = 0; ui_next_event(&evt);)
    {
      if((evt->delta_2s32.x == 0 && evt->delta_2s32.y == 0) ||
         evt->flags & UI_EventFlag_Delete)
      {
        continue;
      }
      ui_eat_event(evt);
      moved = 1;
      switch(evt->delta_unit)
      {
        default:{moved = 0;}break;
        case UI_EventDeltaUnit_Char:
        {
          for(Axis2 axis = (Axis2)0; axis < Axis2_COUNT; axis = (Axis2)(axis+1))
          {
            cursor.v[axis] += evt->delta_2s32.v[axis];
            if(cursor.v[axis] < params->cursor_range.min.v[axis])
            {
              cursor.v[axis] = params->cursor_range.max.v[axis];
            }
            if(cursor.v[axis] > params->cursor_range.max.v[axis])
            {
              cursor.v[axis] = params->cursor_range.min.v[axis];
            }
            cursor.v[axis] = clamp_1s64(r1s64(params->cursor_range.min.v[axis], params->cursor_range.max.v[axis]), cursor.v[axis]);
          }
        }break;
        case UI_EventDeltaUnit_Word:
        case UI_EventDeltaUnit_Line:
        case UI_EventDeltaUnit_Page:
        {
          cursor.x  = (evt->delta_2s32.x>0 ? params->cursor_range.max.x : evt->delta_2s32.x<0 ? params->cursor_range.min.x + !!params->cursor_min_is_empty_selection[Axis2_X] : cursor.x);
          cursor.y += ((evt->delta_2s32.y>0 ? +(num_possible_visible_rows-3) : evt->delta_2s32.y<0 ? -(num_possible_visible_rows-3) : 0));
          cursor.y = clamp_1s64(r1s64(params->cursor_range.min.y + !!params->cursor_min_is_empty_selection[Axis2_Y], params->cursor_range.max.y), cursor.y);
        }break;
        case UI_EventDeltaUnit_Whole:
        {
          for(Axis2 axis = (Axis2)0; axis < Axis2_COUNT; axis = (Axis2)(axis+1))
          {
            cursor.v[axis] = (evt->delta_2s32.v[axis]>0 ? params->cursor_range.max.v[axis] : evt->delta_2s32.v[axis]<0 ? params->cursor_range.min.v[axis] + !!params->cursor_min_is_empty_selection[axis] : cursor.v[axis]);
          }
        }break;
      }
      if(!(evt->flags & UI_EventFlag_KeepMark))
      {
        mark = cursor;
      }
    }
    if(moved)
    {
      *cursor_out = cursor;
      if(mark_out)
      {
        *mark_out = mark;
      }
    }
  }
  
  //- rjf: moved -> snap
  if(params->flags & UI_ScrollListFlag_Snap && moved)
  {
    S64 cursor_item_idx = cursor_out->y-1;
    if(params->item_range.min <= cursor_item_idx && cursor_item_idx <= params->item_range.max)
    {
      //- rjf: compute visible row range
      Rng1S64 visible_row_range = r1s64(scroll_pt->idx,
                                        scroll_pt->idx + 0 + num_possible_visible_rows + 1);
      
      //- rjf: compute cursor row range from cursor item
      Rng1S64 cursor_visibility_row_range = {0};
      if(params->row_blocks.count == 0)
      {
        cursor_visibility_row_range = r1s64(cursor_item_idx-1, cursor_item_idx+3);
      }
      else
      {
        cursor_visibility_row_range.min = (S64)ui_scroll_list_row_from_item(&params->row_blocks, (U64)cursor_item_idx);
        cursor_visibility_row_range.max = cursor_visibility_row_range.min + 4;
      }
      
      //- rjf: compute deltas & apply
      S64 min_delta = Min(0, cursor_visibility_row_range.min-visible_row_range.min);
      S64 max_delta = Max(0, cursor_visibility_row_range.max-visible_row_range.max);
      S64 new_idx = scroll_pt->idx+min_delta+max_delta;
      new_idx = clamp_1s64(scroll_row_idx_range, new_idx);
      ui_scroll_pt_target_idx(scroll_pt, new_idx);
    }
  }
  
  //- rjf: output signal
  if(signal_out != 0)
  {
    signal_out->cursor_moved = moved;
  }
  
  // Lists keep row navigation and wheel handling; the region owns both styles.
  ui_scroll_list_scroll_pt_ptr = scroll_pt;
  ui_scroll_list_row_height_px = params->row_height_px;
  ui_scroll_list_snap_scroll = params->snap_scroll;
  ui_scroll_list_scroll_idx_rng = scroll_row_idx_range;
  UI_Box *container_box;
  UI_FixedWidth(params->dim_px.x) UI_FixedHeight(params->dim_px.y) UI_ChildLayoutAxis(Axis2_Y)
  {
    container_box = ui_build_box_from_key(0, ui_key_zero());
  }
  UI_ScrollRegion region = ui_scroll_region_layout(ui_scroll_region_params(r2f32p(0, 0, params->dim_px.x, params->dim_px.y),
                                                                          UI_ScrollAxisPolicy_Off, UI_ScrollAxisPolicy_Always));
  UI_ScrollRegionAxis axes[Axis2_COUNT] = {0};
  axes[Axis2_Y] = (UI_ScrollRegionAxis){*scroll_pt, scroll_row_idx_range, num_possible_visible_rows};
  UI_Key key = ui_key_from_string(ui_active_seed_key(), str8_lit("###sp"));
  UI_ScrollRegionSignal region_sig = ui_scroll_region_build(container_box, key, &region, axes,
                                                          UI_BoxFlag_AllowOverflowY|UI_BoxFlag_Scroll|UI_BoxFlag_ScrollPrecise);
  *scroll_pt = region_sig.position.y;
  UI_Box *scrollable_container_box = region_sig.content_box;
  scrollable_container_box->child_layout_axis = Axis2_Y;
  scrollable_container_box->view_off.y = scrollable_container_box->view_off_target.y = params->row_height_px*(ui_scroll_pt_offset(*scroll_pt) - floor_f32(ui_scroll_pt_offset(*scroll_pt)));
  // Thumb movement affects this frame's virtualized content too.
  Rng1S64 visible_row_range = r1s64(scroll_pt->idx + (S64)floor_f32(ui_scroll_pt_offset(*scroll_pt)),
                            scroll_pt->idx + (S64)floor_f32(ui_scroll_pt_offset(*scroll_pt)) + num_possible_visible_rows + 2);
  visible_row_range.min = clamp_1s64(params->item_range, visible_row_range.min);
  visible_row_range.max = clamp_1s64(params->item_range, visible_row_range.max);
  *visible_row_range_out = visible_row_range;
  ui_push_parent(container_box);
  ui_push_parent(scrollable_container_box);
  ui_push_pref_height(ui_px(params->row_height_px, 1.f));
}

internal void
ui_scroll_list_end(void)
{
  ui_pop_pref_height();
  UI_Box *scrollable_container_box = ui_pop_parent();
  UI_Box *container_box = ui_pop_parent();
  
  //- rjf: scroll
  {
    UI_Signal sig = ui_signal_from_box(scrollable_container_box);
    if(ui_scroll_list_row_height_px > 0)
    {
      ui_scroll_pt_scroll(ui_scroll_list_scroll_pt_ptr, sig.scroll_px.y/ui_scroll_list_row_height_px,
                          ui_scroll_list_scroll_idx_rng, ui_scroll_list_snap_scroll);
    }
    if(sig.scroll.y != 0)
    {
      S64 new_idx = ui_scroll_list_scroll_pt_ptr->idx + sig.scroll.y;
      new_idx = clamp_1s64(ui_scroll_list_scroll_idx_rng, new_idx);
      ui_scroll_pt_target_idx(ui_scroll_list_scroll_pt_ptr, new_idx);
    }
    ui_scroll_pt_clamp_idx(ui_scroll_list_scroll_pt_ptr, ui_scroll_list_scroll_idx_rng);
  }
}
