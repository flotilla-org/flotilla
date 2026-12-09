// The tab list renderer (#825, #857): one way to draw a list of tabs, for
// every panel's strip, top or bottom.
//
// The host makes an RD_TabItem per View, picks a style and a strip, and gets
// back what was pressed. The renderer never looks anything up: every field it
// draws is supplied. Layout is a pure function of the items, the style and
// the strip (rd_tab_list_layout), so the dock's prepass places the selected
// tab's notch (ADR 0007) from the same numbers the build lays its boxes out
// with, and nothing reads last frame's tab boxes. Measuring and building both
// go through one description of a tab's parts (rd_tab_parts).

////////////////////////////////
//~ The tab item record

typedef enum RD_TabLifecycle
{
  RD_TabLifecycle_Live,
  RD_TabLifecycle_Latent,   // not yet opened: drawn weak
  RD_TabLifecycle_Opening,
  RD_TabLifecycle_Ended,    // its content has finished: drawn weak
}
RD_TabLifecycle;

typedef enum RD_TabTone
{
  RD_TabTone_Neutral,
  RD_TabTone_Active,
  RD_TabTone_Attention,
  RD_TabTone_Error,
  RD_TabTone_Success,
}
RD_TabTone;

typedef enum RD_TabSignalKind
{
  RD_TabSignalKind_None,      // the tone alone: a dot, unless neutral
  RD_TabSignalKind_Count,
  RD_TabSignalKind_Value,     // a short value, e.g. "3m"
  RD_TabSignalKind_Progress,  // 0..1
}
RD_TabSignalKind;

// The one live signal a tab carries.
typedef struct RD_TabSignal RD_TabSignal;
struct RD_TabSignal
{
  RD_TabTone tone;
  RD_TabSignalKind kind;
  U64 count;
  String8 value;
  F32 progress;
};

typedef struct RD_TabItem RD_TabItem;
struct RD_TabItem
{
  RD_ViewAddress view;     // identity
  DR_FStrList title;       // rich text fragments, without the icon
  String8 short_title;     // optional; empty when there is none
  RD_IconKind icon;        // by View kind; Null draws none
  RD_TabLifecycle lifecycle;
  RD_TabSignal signal;
  B32 selected;
  B32 transient;           // an `auto` View, replaced by the next one opened
  B32 closable;            // close is the only action a tab has
};

////////////////////////////////
//~ Styles: a named preset over parameters

typedef enum RD_TabTreatment
{
  RD_TabTreatment_Body,       // the selected tab opens into the panel body
  RD_TabTreatment_Raised,     // a raised segment on a recessed track
  RD_TabTreatment_Underline,  // an accent bar on the body side
  RD_TabTreatment_Filled,     // a filled selection, like a list row
}
RD_TabTreatment;

typedef struct RD_TabStyle RD_TabStyle;
struct RD_TabStyle
{
  String8 name;
  RD_TabTreatment selected;
  F32 corner_radius_em;
  B32 separators;
  F32 gap_em;              // < 0: the `tab_gap` setting
  F32 height_em;           // < 0: the `tab_height` setting
  F32 max_len_em;
  B32 label_upper;
  B32 label_weak;          // unselected labels draw weak
  F32 label_scale;
  B32 show_icon;
  B32 show_grip;
  B32 show_close;
  B32 recessed_unselected; // unselected tabs take the "tab recessed" theme colour
  B32 single_plain;        // one item draws as a plain weak title, with no selected mark
};

read_only global RD_TabStyle rd_tab_style_presets[] =
{
  // Today's workspace strip.
  {str8_lit_comp("body"),      RD_TabTreatment_Body,      0.6f, 0, -1.f,  -1.f, 20.f, 0, 0, 1.f,   1, 1, 1, 1, 0},
  // Today's sidebar header look: uppercase, 0.82em, weak, an accent underline.
  {str8_lit_comp("line"),      RD_TabTreatment_Underline, 0.f,  1, 0.45f, -1.f, 20.f, 1, 1, 0.82f, 0, 0, 0, 0, 1},
  // A segmented control.
  {str8_lit_comp("segmented"), RD_TabTreatment_Raised,    0.4f, 1, 0.f,   -1.f, 20.f, 0, 0, 1.f,   1, 0, 1, 0, 0},
};

// Unknown names take the first preset, today's look.
internal RD_TabStyle *
rd_tab_style_from_name(String8 name)
{
  for EachElement(i, rd_tab_style_presets)
  {
    if(str8_match(rd_tab_style_presets[i].name, name, StringMatchFlag_CaseInsensitive)) { return &rd_tab_style_presets[i]; }
  }
  return &rd_tab_style_presets[0];
}

internal F32
rd_tab_style_height_px(RD_TabStyle *style)
{
  F32 em = ui_top_font_size();
  return floor_f32(em*(style->height_em < 0 ? rd_setting_f32_from_name(str8_lit("tab_height")) : style->height_em));
}

internal F32
rd_tab_style_gap_px(RD_TabStyle *style)
{
  F32 em = ui_top_font_size();
  return floor_f32(em*(style->gap_em < 0 ? Clamp(0.f, rd_setting_f32_from_name(str8_lit("tab_gap")), 1.f) : style->gap_em));
}

// The unselected tab background: the theme's "tab recessed" colour, or, for a
// theme without one, the body darkened as it always was.
internal Vec4F32
rd_tab_recessed_color(Vec4F32 body_bg)
{
  Vec4F32 result = {0};
  UI_TagF("tab") { result = ui_color_from_name(str8_lit("recessed")); }
  if(result.w == 0)
  {
    result = body_bg;
    result.x *= 0.7f; result.y *= 0.7f; result.z *= 0.7f;
  }
  return result;
}

////////////////////////////////
//~ A tab's parts: what the build draws and what layout measures

typedef struct RD_TabParts RD_TabParts;
struct RD_TabParts
{
  DR_FStrList label;   // icon and title, as the style draws them
  String8 signal_text; // a count or short value
  F32 lead;            // the grip, or a lead space
  F32 label_len;       // the label and its slack
  F32 signal_len;
  F32 close_len;
  F32 len;             // all of the above, capped at the style's maximum
  B32 grip;
  B32 close;
};

internal Vec4F32
rd_tab_tone_color(RD_TabTone tone)
{
  Vec4F32 c = {0};
  switch(tone)
  {
    default:
    case RD_TabTone_Neutral:   { UI_TagF("weak") { c = ui_color_from_name(str8_lit("text")); } }break;
    case RD_TabTone_Active:    { c = rd_accent_color(); }break;
    case RD_TabTone_Attention: { UI_TagF("pop") { c = ui_color_from_name(str8_lit("background")); } }break;
    case RD_TabTone_Error:     { UI_TagF("bad") { c = ui_color_from_name(str8_lit("text")); } }break;
    case RD_TabTone_Success:   { UI_TagF("good") { c = ui_color_from_name(str8_lit("text")); } }break;
  }
  return c;
}

internal RD_TabParts
rd_tab_parts(Arena *arena, RD_TabStyle *style, RD_TabItem *item, B32 plain)
{
  RD_TabParts parts = {0};
  F32 em = ui_top_font_size();
  B32 weak = (style->label_weak && (!item->selected || plain)) ||
    item->lifecycle == RD_TabLifecycle_Latent || item->lifecycle == RD_TabLifecycle_Ended;
  // A selected tab is part of the body, so its text takes the body's colours.
  Vec4F32 weak_color = {0};
  UI_TagF(item->selected ? "." : "inactive") UI_TagF("weak") { weak_color = ui_color_from_name(str8_lit("text")); }

  //- The label: the icon, then the title's fragments in the style's case and size.
  if(style->show_icon && item->icon != RD_IconKind_Null)
  {
    DR_FStrParams params = {rd_font_from_slot(RD_FontSlot_Icons), rd_raster_flags_from_slot(RD_FontSlot_Icons), weak_color, em*style->label_scale};
    dr_fstrs_push_new(arena, &parts.label, &params, rd_icon_kind_text_table[item->icon]);
    params.font = rd_font_from_slot(RD_FontSlot_Main);
    params.raster_flags = rd_raster_flags_from_slot(RD_FontSlot_Main);
    dr_fstrs_push_new(arena, &parts.label, &params, str8_lit("  "));
  }
  for(DR_FStrNode *n = item->title.first; n != 0; n = n->next)
  {
    DR_FStr fstr = n->v;
    if(style->label_upper) { fstr.string = upper_from_str8(arena, fstr.string); }
    fstr.params.size = (fstr.params.size ? fstr.params.size : em)*style->label_scale;
    if(weak) { fstr.params.color = weak_color; }
    DR_FStrNode *dst = push_array(arena, DR_FStrNode, 1);
    dst->v = fstr;
    SLLQueuePush(parts.label.first, parts.label.last, dst);
    parts.label.node_count += 1;
    parts.label.total_size += fstr.string.size;
  }

  //- The parts around it.
  parts.grip = style->show_grip && !plain;
  parts.close = style->show_close && !plain;
  parts.lead = parts.grip ? em*UIShell_GripWidthEM : floor_f32(em*0.5f);
  parts.label_len = dr_dim_from_fstrs(ui_top_tab_size(), &parts.label).x + em;
  if(!parts.grip) { parts.label_len -= floor_f32(em*0.5f); }
  switch(item->signal.kind)
  {
    case RD_TabSignalKind_None:
    {
      if(item->signal.tone != RD_TabTone_Neutral) { parts.signal_len = floor_f32(em*1.2f); }
    }break;
    case RD_TabSignalKind_Count: { parts.signal_text = push_str8f(arena, "%I64u", item->signal.count); }break;
    case RD_TabSignalKind_Value: { parts.signal_text = item->signal.value; }break;
    case RD_TabSignalKind_Progress: { parts.signal_len = floor_f32(em*1.6f); }break;
  }
  if(parts.signal_text.size != 0)
  {
    FNT_Run run = fnt_run_from_string(ui_top_font(), em*0.85f, 0, ui_top_tab_size(), 0, parts.signal_text);
    parts.signal_len = ceil_f32(run.dim.x + em*0.6f);
  }
  parts.close_len = parts.close ? em*2.5f : 0;
  parts.len = floor_f32(Min(em*style->max_len_em, parts.lead + parts.label_len + parts.signal_len + parts.close_len));
  return parts;
}

////////////////////////////////
//~ Layout: a pure function of the items, the style and the strip

typedef struct RD_TabListParams RD_TabListParams;
struct RD_TabListParams
{
  UI_Key key;            // the strip's
  Rng2F32 rect;          // the strip, on screen
  Side side;             // Side_Min: the strip is above the body; Side_Max: below
  RD_TabStyle *style;
  RD_TabItem *items;
  U64 count;
  F32 scroll_off;        // along the strip: the strip's own scroll state
  // Dragging a tab: the dragged one draws hollow, and the place it would
  // drop opens a slot (before item `drop_at`; `count` is after the last).
  U64 dragged;           // `count` when none
  B32 drop_slot;
  U64 drop_at;
  UI_Key drop_group_key;
  // The body the strip belongs to, for the selected tab to open into.
  Rng2F32 body_rect;
  Vec4F32 body_bg;
  Vec4F32 frame_color;
  F32 border_px;
};

typedef struct RD_TabListLayout RD_TabListLayout;
struct RD_TabListLayout
{
  F32 thickness;
  F32 gap;
  F32 step;              // between two items: the gap, or a separator and the gap either side
  F32 *len;
  Rng1F32 *span;         // strip-local, before scrolling
  Rng1F32 slot_span;     // the drop slot's, when there is one
  F32 content_len;       // with the trailing gap: what the strip scrolls over
  U64 selected;          // `count` when none
  B32 plain;             // one item, drawn as a title
};

internal RD_TabListLayout
rd_tab_list_layout(Arena *arena, RD_TabListParams *p)
{
  RD_TabListLayout l = {0};
  RD_TabStyle *style = p->style;
  l.thickness = dim_2f32(p->rect).y;
  l.gap = rd_tab_style_gap_px(style);
  l.plain = (style->single_plain && p->count == 1);
  l.step = (style->separators && !l.plain) ? 2*l.gap + 1.f : l.gap;
  l.len = push_array(arena, F32, p->count+1);
  l.span = push_array(arena, Rng1F32, p->count+1);
  l.selected = p->count;
  Temp scratch = scratch_begin(&arena, 1);
  F32 at = l.gap;
  for(U64 i = 0; i <= p->count; i++)
  {
    if(p->drop_slot && p->drop_at == i)
    {
      l.slot_span = r1f32(at, at + floor_f32(ui_top_font_size()*4.f));
      at = l.slot_span.max + l.step;
    }
    if(i == p->count) { break; }
    RD_TabItem *item = &p->items[i];
    if(item->selected) { l.selected = i; }
    l.len[i] = rd_tab_parts(scratch.arena, style, item, l.plain).len;
    l.span[i] = r1f32(at, at + l.len[i]);
    at = l.span[i].max + l.step;
  }
  scratch_end(scratch);
  // The strip ends with a gap after its last item and a gap of padding.
  l.content_len = (p->count || p->drop_slot) ? at - l.step + 2*l.gap : 2*l.gap;
  return l;
}

// Where along the strip a tab dropped at `x` (on screen) lands: before the
// item returned, `count` for after the last. Measured from a layout with no
// slot open, so the slot opening doesn't move its own target.
internal U64
rd_tab_list_drop_at(RD_TabListParams *p, RD_TabListLayout *l, F32 x)
{
  F32 origin = p->rect.x0 - floor_f32(p->scroll_off);
  U64 best = 0;
  F32 best_distance = abs_f32(x - (origin + l->gap));
  for(U64 i = 0; i < p->count; i++)
  {
    F32 distance = abs_f32(x - (origin + l->span[i].max));
    if(distance < best_distance) { best_distance = distance; best = i+1; }
  }
  return best;
}

// An item's box on screen, as the build places it.
internal Rng2F32
rd_tab_list_item_rect(RD_TabListParams *p, RD_TabListLayout *l, U64 i)
{
  F32 origin = p->rect.x0 - floor_f32(p->scroll_off);
  return r2f32p(origin + l->span[i].min, p->rect.y0, origin + l->span[i].max, p->rect.y1);
}

// Diagnostics watch the prepass's layout through this, to check the build
// lays its boxes out where the prepass said.
typedef void RD_TabListPlanHook(RD_PanelAddress panel, RD_TabListParams *params, RD_TabListLayout *layout);
global RD_TabListPlanHook *rd_tab_list_plan_hook = 0;

////////////////////////////////
//~ Revealing the selected tab
//
// When a strip's selection changes, it scrolls to show the selected tab; in
// between, the strip scrolls freely. A small table of each strip's last
// selection, keyed by the strip. Past 64 strips built at once, the least
// recently built loses its slot and scrolls to its selection again.

typedef struct RD_TabListReveal RD_TabListReveal;
struct RD_TabListReveal
{
  UI_Key strip;
  U64 selected_key;
  U64 last_build_index;
};
global RD_TabListReveal rd_tab_list_reveals[64];

internal B32
rd_tab_list_selection_changed(UI_Key strip, U64 selected_key)
{
  RD_TabListReveal *slot = 0, *oldest = &rd_tab_list_reveals[0];
  for EachElement(i, rd_tab_list_reveals)
  {
    RD_TabListReveal *r = &rd_tab_list_reveals[i];
    if(ui_key_match(r->strip, strip)) { slot = r; break; }
    if(r->last_build_index < oldest->last_build_index) { oldest = r; }
  }
  B32 changed = (slot == 0 || slot->selected_key != selected_key);
  if(slot == 0) { slot = oldest; slot->strip = strip; }
  slot->selected_key = selected_key;
  slot->last_build_index = ui_state->build_index;
  return changed;
}

////////////////////////////////
//~ The build

typedef struct RD_TabListSignal RD_TabListSignal;
struct RD_TabListSignal
{
  UI_Box *strip;
  UI_Box **boxes;        // per item
  // Item indices; `count` when none.
  U64 pressed;
  U64 clicked;
  U64 double_clicked;
  U64 right_clicked;
  U64 middle_clicked;
  U64 close_clicked;
  U64 drag_started;
  B32 strip_right_clicked;
  F32 content_end;       // the last item's end, on screen
};

internal void
rd_tab_signal_ui(RD_TabParts *parts, RD_TabItem *item)
{
  if(parts->signal_len <= 0) { return; }
  F32 em = ui_top_font_size();
  Vec4F32 color = rd_tab_tone_color(item->signal.tone);
  UI_Box *slot;
  UI_PrefWidth(ui_px(parts->signal_len, 1)) UI_PrefHeight(ui_pct(1, 0)) UI_ChildLayoutAxis(Axis2_Y)
  { slot = ui_build_box_from_key(0, ui_key_zero()); }
  UI_Parent(slot)
  {
    if(parts->signal_text.size != 0)
    {
      UI_PrefWidth(ui_pct(1, 0)) UI_PrefHeight(ui_pct(1, 0)) UI_FontSize(em*0.85f) UI_TextColor(color) UI_TextAlignment(UI_TextAlign_Center)
      { ui_label(parts->signal_text); }
    }
    else
    {
      F32 dot = floor_f32(em*0.45f);
      F32 w = (item->signal.kind == RD_TabSignalKind_Progress) ? parts->signal_len - floor_f32(em*0.4f) : dot;
      ui_spacer(ui_pct(1, 0));
      UI_Row UI_PrefHeight(ui_px(dot, 1))
      {
        ui_spacer(ui_pct(1, 0));
        if(item->signal.kind == RD_TabSignalKind_Progress)
        {
          // A track, filled as far as the progress.
          F32 filled = floor_f32(w*Clamp(0.f, item->signal.progress, 1.f));
          UI_Box *track;
          Vec4F32 track_color = color; track_color.w *= 0.3f;
          UI_PrefWidth(ui_px(w, 1)) UI_CornerRadius(dot*0.5f) UI_BackgroundColor(track_color)
          { track = ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero()); }
          UI_Parent(track) UI_PrefWidth(ui_px(filled, 1)) UI_PrefHeight(ui_pct(1, 0)) UI_CornerRadius(dot*0.5f) UI_BackgroundColor(color)
          { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero()); }
        }
        else UI_PrefWidth(ui_px(dot, 1)) UI_CornerRadius(dot*0.5f) UI_BackgroundColor(color)
        { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero()); }
        ui_spacer(ui_pct(1, 0));
      }
      ui_spacer(ui_pct(1, 0));
    }
  }
}

// The space between two items, from the layout: a hairline in its middle
// when the style has separators.
internal void
rd_tab_list_space_ui(RD_TabListLayout *l, F32 len, B32 separator)
{
  if(len <= 0) { return; }
  UI_Box *space;
  UI_PrefWidth(ui_px(len, 1)) UI_PrefHeight(ui_px(l->thickness, 1))
  { space = ui_build_box_from_key(0, ui_key_zero()); }
  if(separator && l->step > l->gap)
  {
    Vec4F32 color = {0};
    UI_TagF("weak") { color = ui_color_from_name(str8_lit("text")); }
    color.w *= 0.35f;
    F32 x = floor_f32(len*0.5f);
    Rng2F32 line = r2f32p(x, floor_f32(l->thickness*0.3f), x + 1.f, ceil_f32(l->thickness*0.7f));
    UI_Parent(space) UI_Rect(line) UI_BackgroundColor(color)
    { ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_Floating, ui_key_zero()); }
  }
}

internal RD_TabListSignal
rd_tab_list_ui(Arena *arena, RD_TabListParams *p, RD_TabListLayout *l)
{
  RD_TabListSignal result = {0};
  RD_TabStyle *style = p->style;
  F32 em = ui_top_font_size();
  result.boxes = push_array(arena, UI_Box *, p->count+1);
  result.pressed = result.clicked = result.double_clicked = result.right_clicked =
    result.middle_clicked = result.close_clicked = result.drag_started = p->count;
  for(U64 i = 0; i < p->count; i++) { result.boxes[i] = &ui_nil_box; }
  Side side = p->side;
  F32 radius = em*style->corner_radius_em;
  // A segmented control's items sit inside its track, clear of its edges.
  F32 inset = (style->selected == RD_TabTreatment_Raised) ? floor_f32(l->thickness*0.15f) : 0;
  F32 item_thickness = l->thickness - 2*inset;
  Vec4F32 recessed = rd_tab_recessed_color(p->body_bg);

  //- The strip. It scrolls along its length; below the body it sits a
  // pixel up so each tab keeps a pixel clear of the strip's far edge, as
  // above the body.
  UI_Box *strip;
  UI_Rect(p->rect) UI_CornerRadius(0) UI_ChildLayoutAxis(Axis2_X)
  {
    strip = ui_build_box_from_key(UI_BoxFlag_Clip|UI_BoxFlag_AllowOverflowY|UI_BoxFlag_ViewClampX|UI_BoxFlag_ViewScrollX|UI_BoxFlag_Clickable, p->key);
  }
  strip->view_off.y = strip->view_off_target.y = (side == Side_Max && inset == 0) ? 1.f : 0.f;
  result.strip = strip;

  //- A segmented control's track, under its items.
  if(style->selected == RD_TabTreatment_Raised && p->count > 0)
  {
    F32 origin = p->rect.x0 - floor_f32(p->scroll_off);
    Rng2F32 track = r2f32p(origin + l->span[0].min, p->rect.y0 + inset, origin + l->span[p->count-1].max, p->rect.y1 - inset);
    if(p->drop_slot) { track.x0 = Min(track.x0, origin + l->slot_span.min); track.x1 = Max(track.x1, origin + l->slot_span.max); }
    // It is outside the strip's clip, so it clips itself to the strip.
    track = intersect_2f32(pad_2f32(track, 1.f), p->rect);
    UI_Rect(track) UI_CornerRadius(radius + 1.f) UI_BackgroundColor(recessed)
    { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_from_stringf(p->key, "track")); }
  }

  F32 at = 0;
  UI_Parent(strip) UI_Focus(UI_FocusKind_Off) UI_PrefHeight(ui_px(l->thickness, 1))
  {
    B32 any = 0;
    for(U64 i = 0; i <= p->count; i++)
    {
      //- The drop slot: where a dragged tab would land.
      if(p->drop_slot && p->drop_at == i)
      {
        rd_tab_list_space_ui(l, l->slot_span.min - at, 0);
        UI_Box *column;
        UI_PrefWidth(ui_px(dim_1f32(l->slot_span), 1)) UI_ChildLayoutAxis(Axis2_Y)
        { column = ui_build_box_from_key(0, ui_key_from_stringf(p->key, "drop_slot")); }
        UI_Parent(column) UI_TagF("hollow")
        {
          ui_spacer(ui_px(side == Side_Min ? 1.f + inset : inset, 1));
          ui_set_next_group_key(p->drop_group_key);
          UI_PrefHeight(ui_px(item_thickness, 1)) UI_BackgroundColor(rd_drop_accent(0.18f))
            DeferLoop(ui_push_border_color(rd_drop_accent(1.f)), ui_pop_border_color())
            UI_CornerRadius00(style->selected == RD_TabTreatment_Body && side == Side_Max ? 0 : radius)
            UI_CornerRadius10(style->selected == RD_TabTreatment_Body && side == Side_Max ? 0 : radius)
            UI_CornerRadius01(style->selected == RD_TabTreatment_Body && side == Side_Min ? 0 : radius)
            UI_CornerRadius11(style->selected == RD_TabTreatment_Body && side == Side_Min ? 0 : radius)
          { ui_build_box_from_key(UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder|UI_BoxFlag_Clickable, ui_key_zero()); }
        }
        at = l->slot_span.max;
        any = 1;
      }
      if(i == p->count) { break; }

      RD_TabItem *item = &p->items[i];
      U64 item_key = rd_view_ui_key(item->view).u64[0];
      B32 selected = item->selected && !l->plain;
      B32 hollow = (i == p->dragged);
      // A raised segment needs no separator beside it.
      B32 beside_raised = (style->selected == RD_TabTreatment_Raised && !l->plain &&
                           (item->selected || (i > 0 && p->items[i-1].selected && !(p->drop_slot && p->drop_at == i))));
      rd_tab_list_space_ui(l, l->span[i].min - at, any && !beside_raised);
      at = l->span[i].max;
      any = 1;
      RD_TabParts parts = rd_tab_parts(ui_build_arena(), style, item, l->plain);

      //- The item's column: a pixel clear of the strip's far edge, then the tab.
      UI_Box *column;
      UI_PrefWidth(ui_px(l->len[i], 1)) UI_ChildLayoutAxis(Axis2_Y)
      { column = ui_build_box_from_stringf(0, "tab_column_%I64x", item_key); }
      UI_Box *tab = &ui_nil_box;
      UI_Parent(column)
        UI_TagF(hollow ? "hollow" : "")
        UI_TagF(!hollow && !item->selected ? "inactive" : "")
        UI_TagF(!hollow && item->transient ? "auto" : "")
      {
        if(side == Side_Min || inset > 0) { ui_spacer(ui_px(side == Side_Min ? 1.f + inset : inset, 1)); }
        UI_BoxFlags flags = UI_BoxFlag_Clickable|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DisableFocusBorder;
        switch(style->selected)
        {
          case RD_TabTreatment_Body:
          {
            flags |= UI_BoxFlag_DrawBackground;
            if(selected) { ui_set_next_background_color(p->body_bg); flags |= (!hollow)*UI_BoxFlag_DrawDropShadow; }
            else if(!hollow) { ui_set_next_background_color(recessed); flags |= UI_BoxFlag_DrawBorder; }
          }break;
          case RD_TabTreatment_Raised:
          {
            if(selected) { ui_set_next_background_color(p->body_bg); flags |= UI_BoxFlag_DrawBackground|(!hollow)*(UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawDropShadow); }
          }break;
          case RD_TabTreatment_Filled:
          {
            if(selected) { ui_set_next_background_color(ui_color_from_name(str8_lit("selection"))); flags |= UI_BoxFlag_DrawBackground; }
          }break;
          default:{}break;
        }
        if(hollow) { flags |= UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder; }
        // The corners away from the body round; a tab that opens into the
        // body is square where it meets it.
        B32 body = (style->selected == RD_TabTreatment_Body);
        F32 r_top = (body && side == Side_Max) ? 0 : radius;
        F32 r_bottom = (body && side == Side_Min) ? 0 : radius;
        UI_PrefHeight(ui_px(item_thickness, 1))
          UI_CornerRadius00(r_top) UI_CornerRadius10(r_top) UI_CornerRadius01(r_bottom) UI_CornerRadius11(r_bottom)
        {
          // A raised segment's edge is the panel frame's, not the tab theme's accent.
          if(style->selected == RD_TabTreatment_Raised) { ui_set_next_border_color(p->frame_color); }
          tab = ui_build_box_from_stringf(flags, "tab_%I64x", item_key);
        }

        //- The selected tab's open outline, joined to the body's edge.
        if(selected && body && !hollow && p->border_px >= 1.f)
        {
          RD_SelectedTabFrameDrawData *frame = push_array(ui_build_arena(), RD_SelectedTabFrameDrawData, 1);
          frame->clip_rect = p->rect;
          frame->color = p->frame_color;
          frame->border_thickness = p->border_px;
          frame->edge_softness = 1.f;
          frame->tab_side = side;
          if(side == Side_Max)
          {
            frame->body_edge_p = p->body_rect.y1;
            frame->clip_rect.y0 = p->body_rect.y1 - p->border_px;
          }
          else
          {
            frame->body_edge_p = p->body_rect.y0;
            frame->clip_rect.y1 = p->body_rect.y0 + p->border_px;
          }
          ui_box_equip_custom_draw(tab, rd_selected_tab_frame_draw, frame);
        }
      }
      result.boxes[i] = tab;

      //- The tab's parts.
      if(!hollow) UI_Parent(tab) UIShell_RegsScope(.view = item->view, .tab = item->view)
      {
        UI_WidthFill UI_Row
        {
          if(parts.grip) UI_PrefWidth(ui_px(parts.lead, 1))
          {
            UI_Signal grip = uishell_sidebar_grip(str8_lit("tab_drag"), str8_lit("Drag tab"));
            if(ui_pressed(grip)) { result.pressed = i; }
            if(ui_dragging(grip) && !rd_drag_is_active() && length_2f32(ui_drag_delta()) > UIShell_DragThresholdPT) { result.drag_started = i; }
          }
          else { ui_spacer(ui_px(parts.lead, 1)); }
          UI_PrefWidth(ui_text_dim(10, 0))
          {
            UI_Box *name = ui_build_box_from_key(UI_BoxFlag_DrawText, ui_key_zero());
            ui_box_equip_display_fstrs(name, &parts.label);
          }
        }
        rd_tab_signal_ui(&parts, item);
        if(parts.close)
        {
          // The close button hovers as a circle, inset from the tab's edges.
          F32 mx = ceil_f32(em*0.5f);
          F32 inner = Max(0.f, parts.close_len - 2*mx);
          F32 my = Max(0.f, floor_f32((item_thickness - inner)*0.5f));
          UI_PrefWidth(ui_px(parts.close_len, 1)) UI_TextAlignment(UI_TextAlign_Center)
            RD_Font(RD_FontSlot_Icons) UI_FontSize(em*0.75f)
            UI_TagF(".") UI_TagF("tab") UI_TagF("weak") UI_TagF("implicit")
            UI_VisualMarginX(mx) UI_VisualMarginY(my) UI_CornerRadius(inner*0.5f)
          {
            UI_Box *close = ui_build_box_from_stringf((item->closable ? 0 : UI_BoxFlag_Disabled)|UI_BoxFlag_Clickable|
                                                      UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawText|
                                                      UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects,
                                                      "%S###close_view_%I64x", rd_icon_kind_text_table[RD_IconKind_X], item_key);
            UI_Signal sig = ui_signal_from_box(close);
            if(ui_clicked(sig) || ui_middle_clicked(sig)) { result.close_clicked = i; }
          }
        }
      }

      //- Underline: the selected tab sits over an accent bar on the body side.
      if(style->selected == RD_TabTreatment_Underline && selected && !hollow)
      {
        F32 pad = ui_top_text_padding();
        // The tab overhangs the strip by a pixel on the body side; the bar
        // sits just inside the strip.
        F32 y = (side == Side_Min) ? item_thickness - 3.f : 1.f;
        Rng2F32 bar = r2f32p(pad, y, Max(pad, l->len[i] - pad), y + 2.f);
        Vec4F32 accent = {0};
        UI_TagF(".") { accent = rd_accent_color(); }
        UI_Parent(tab) UI_Rect(bar) UI_BackgroundColor(accent) UI_CornerRadius(1.f)
        { ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_Floating, ui_key_from_stringf(tab->key, "selected_mark")); }
      }

      //- Events. Close is the renderer's only action; the rest are reported.
      UI_Signal sig = ui_signal_from_box(tab);
      if(ui_pressed(sig)) { result.pressed = i; }
      if(ui_clicked(sig)) { result.clicked = i; }
      if(ui_double_clicked(sig)) { result.double_clicked = i; }
      if(ui_dragging(sig) && !rd_drag_is_active() && length_2f32(ui_drag_delta()) > UIShell_DragThresholdPT) { result.drag_started = i; }
      if(ui_right_clicked(sig)) { result.right_clicked = i; }
      if(ui_middle_clicked(sig)) { result.middle_clicked = i; }
    }
    // The trailing gap and padding, so the strip scrolls to show the last item.
    rd_tab_list_space_ui(l, l->content_len - at, 0);
  }
  if(ui_right_clicked(ui_signal_from_box(strip))) { result.strip_right_clicked = 1; }
  result.content_end = p->rect.x0 - floor_f32(p->scroll_off) + at;

  //- A newly selected tab scrolls into view.
  if(l->selected < p->count &&
     rd_tab_list_selection_changed(p->key, rd_view_ui_key(p->items[l->selected].view).u64[0]))
  {
    F32 visible = dim_2f32(p->rect).x;
    Rng1F32 span = l->span[l->selected];
    F32 target = strip->view_off_target.x;
    if(span.max + l->gap > target + visible) { target = span.max + l->gap - visible; }
    if(span.min - l->gap < target) { target = span.min - l->gap; }
    target = Clamp(0.f, target, Max(0.f, l->content_len - visible));
    strip->view_off_target.x = target;
  }
  return result;
}
