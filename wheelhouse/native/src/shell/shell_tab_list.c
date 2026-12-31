// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The tab list renderer (#825, #857, #858, #859): one way to draw a list of tabs,
// for every panel's strip, on whichever edge of the panel it sits.
//
// The host makes an RD_TabItem per View, picks a style and a strip, and gets
// back what was pressed. The renderer never looks anything up: every field it
// draws is supplied. Layout is a pure function of the items, the style and
// the strip (rd_tab_list_layout), so the dock's prepass places the selected
// tab's notch (ADR 0007) from the same numbers the build lays its boxes out
// with, and nothing reads last frame's tab boxes. Measuring and building both
// go through one description of a tab's parts (rd_tab_parts).
//
// Everything is edge-relative: a strip's thickness is across its edge, and
// its items run along it. On a side edge a style either keeps its labels
// upright, one row per tab, or turns them to run along the edge (rotated:
// bottom to top on the left, top to bottom on the right).
//
// How much of each tab shows (its density) follows the space it has. A side
// strip's width picks one step for all its tabs, from thresholds the style
// sets. Along a strip, the style's crowding policy decides what gives when
// the tabs don't fit: `body` shrinks them, then turns unselected ones to
// icons, then scrolls; `line` shares the length evenly, then hides the rest.
// Either way a "+N" chip at the strip's end counts what can't be seen; a
// host with a chip of its own draws that in the chip's place instead.
//
// Tabs move by easing from the layouts before to this one (#870): a newly
// opened tab grows into its place, a reordered one slides, and a crowded
// strip's shift on a new selection eases. That is the layout's own numbers
// remembered per View (rd_tab_list_animate), never a past frame's boxes.
//
// A host that renames a tab marks it `editing` and supplies the editor
// through a hook: the renderer measures the slot and calls the hook where the
// label would be. It reports double-clicks, so the host can start one.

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
  // The host is editing this tab's label (a rename): in its place the
  // renderer calls the list's `editor` hook, in a slot `editor_len` long.
  // Upright tabs only.
  B32 editing;
  F32 editor_len;
};

////////////////////////////////
//~ Styles: a named preset over parameters

typedef enum RD_TabTreatment
{
  RD_TabTreatment_Body,       // the selected tab opens into the panel body
  RD_TabTreatment_Raised,     // a raised segment on a recessed track
  RD_TabTreatment_Underline,  // an accent bar on the body side
  RD_TabTreatment_Filled,     // a filled selection, like a list row
  RD_TabTreatment_Pill,       // a soft fill, clear of the strip's edges
}
RD_TabTreatment;

// How labels read on a side edge.
typedef enum RD_TabSideText
{
  RD_TabSideText_Upright,  // a row per tab
  RD_TabSideText_Rotated,  // along the edge
}
RD_TabSideText;

// How much of a tab shows.
typedef enum RD_TabDensity
{
  RD_TabDensity_Full,     // the label, the live signal as a badge, and close
  RD_TabDensity_Compact,  // the icon and short title (else the title, cut short), the signal as a dot
  RD_TabDensity_Icon,     // the View kind's icon, the signal as a dot
  RD_TabDensity_Stripe,   // a bar along the edge: the accent when selected, else the signal's tone
  RD_TabDensity_COUNT
}
RD_TabDensity;

read_only global String8 rd_tab_density_names[] =
{
  str8_lit_comp("full"), str8_lit_comp("compact"), str8_lit_comp("icon"), str8_lit_comp("stripe"),
};

// What gives when a strip's tabs don't fit along it.
typedef enum RD_TabCrowding
{
  RD_TabCrowding_Shrink,  // tabs shrink to the minimum, then unselected ones turn to icons, then the strip scrolls
  RD_TabCrowding_Share,   // tabs share the length evenly, down to the minimum, then the rest are hidden
}
RD_TabCrowding;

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
  RD_TabSideText side_text;
  // Crowding along the strip.
  RD_TabCrowding crowding;
  F32 min_len_em;          // the shortest a crowded tab with a label gets
  // A side strip at least this many ems wide shows full, compact and icon
  // tabs; narrower, stripes. A step whose threshold equals the one above it
  // is skipped.
  F32 density_em[RD_TabDensity_Stripe];
};

read_only global RD_TabStyle rd_tab_style_presets[] =
{
  // Today's workspace strip.
  {str8_lit_comp("body"),      RD_TabTreatment_Body,      0.6f, 0, -1.f,  -1.f, 20.f, 0, 0, 1.f,   1, 1, 1, 1, 0, RD_TabSideText_Upright, RD_TabCrowding_Shrink, 6.f, {9.f, 5.f, 1.8f}},
  // Today's sidebar header look: uppercase, 0.82em, weak, an accent underline.
  {str8_lit_comp("line"),      RD_TabTreatment_Underline, 0.f,  1, 0.45f, -1.f, 20.f, 1, 1, 0.82f, 0, 0, 0, 0, 1, RD_TabSideText_Upright, RD_TabCrowding_Share,  3.f, {9.f, 5.f, 1.8f}},
  // A segmented control.
  {str8_lit_comp("segmented"), RD_TabTreatment_Raised,    0.4f, 1, 0.f,   -1.f, 20.f, 0, 0, 1.f,   1, 0, 1, 0, 0, RD_TabSideText_Upright, RD_TabCrowding_Shrink, 4.f, {9.f, 5.f, 1.8f}},
  // A list: rows with a filled selection, upright on a side edge.
  {str8_lit_comp("side_list"), RD_TabTreatment_Filled,    0.3f, 0, 0.15f, -1.f, 20.f, 0, 0, 1.f,   1, 0, 1, 0, 0, RD_TabSideText_Upright, RD_TabCrowding_Shrink, 4.f, {9.f, 5.f, 1.8f}},
  {str8_lit_comp("pill"),      RD_TabTreatment_Pill,      0.5f, 0, 0.25f, -1.f, 20.f, 0, 1, 1.f,   1, 1, 1, 0, 0, RD_TabSideText_Upright, RD_TabCrowding_Shrink, 6.f, {9.f, 5.f, 1.8f}},
  // Today's strip, its labels along a side edge (JetBrains' reading
  // direction). Full labels fit in about 1.8em; it has no compact step.
  {str8_lit_comp("rotated"),   RD_TabTreatment_Body,      0.6f, 0, -1.f,  -1.f, 20.f, 0, 0, 1.f,   1, 0, 1, 1, 0, RD_TabSideText_Rotated, RD_TabCrowding_Shrink, 6.f, {1.8f, 1.8f, 1.2f}},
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
//~ Edges

// The axis a strip's thickness is on.
internal Axis2
rd_tab_edge_across(RD_TabEdge edge)
{
  return (edge == RD_TabEdge_Left || edge == RD_TabEdge_Right) ? Axis2_X : Axis2_Y;
}

// Which end of that axis the strip is at.
internal Side
rd_tab_edge_side(RD_TabEdge edge)
{
  return (edge == RD_TabEdge_Bottom || edge == RD_TabEdge_Right) ? Side_Max : Side_Min;
}

internal B32
rd_tab_edge_is_side(RD_TabEdge edge)
{
  return rd_tab_edge_across(edge) == Axis2_X;
}

// Whether `style` turns its labels on `edge`.
internal B32
rd_tab_style_rotated(RD_TabStyle *style, RD_TabEdge edge)
{
  return rd_tab_edge_is_side(edge) && style->side_text == RD_TabSideText_Rotated;
}

#define RD_TabSideListDefaultEM 12.f

// A side strip's width, in ems, when its panel has none of its own: a
// rotated strip is as thick as a top one; an upright one fits a label.

internal F32
rd_tab_style_side_default_em(RD_TabStyle *style)
{
  return style->side_text == RD_TabSideText_Rotated ? rd_tab_style_height_px(style)/ui_top_font_size() : RD_TabSideListDefaultEM;
}

// The density a side strip `width_em` wide shows.
internal RD_TabDensity
rd_tab_style_side_density(RD_TabStyle *style, F32 width_em)
{
  for(U32 d = 0; d < RD_TabDensity_Stripe; d++)
  {
    if(width_em >= style->density_em[d] - 0.01f) { return (RD_TabDensity)d; }
  }
  return RD_TabDensity_Stripe;
}

// Whether corner `c` of a tab box faces the body.
internal B32
rd_tab_corner_faces_body(Corner c, Axis2 across, Side side)
{
  U32 bit = (across == Axis2_Y) ? (c & 1) : (c >> 1);
  return bit == (side == Side_Min ? 1u : 0u);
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
  B32 signal_dot;      // the signal draws as a dot, whatever its kind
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

// A tab's length along the strip at icon and stripe density.
internal F32 rd_tab_icon_len(void)   { return floor_f32(ui_top_font_size()*2.6f); }
internal F32 rd_tab_stripe_len(void) { return floor_f32(ui_top_font_size()*1.6f); }

// `rotated`: the parts run along a side edge, which has no grip. Compact and
// icon tabs have no grip or close, and their signal is a dot; a stripe has
// no parts at all.
internal RD_TabParts
rd_tab_parts(Arena *arena, RD_TabStyle *style, RD_TabItem *item, RD_TabDensity density, B32 plain, B32 rotated)
{
  RD_TabParts parts = {0};
  F32 em = ui_top_font_size();
  if(density == RD_TabDensity_Stripe)
  {
    parts.len = rd_tab_stripe_len();
    return parts;
  }
  B32 weak = (style->label_weak && (!item->selected || plain)) ||
    item->lifecycle == RD_TabLifecycle_Latent || item->lifecycle == RD_TabLifecycle_Ended;
  // A selected tab is part of the body, so its text takes the body's colours.
  Vec4F32 weak_color = {0};
  UI_TagF(item->selected ? "." : "inactive") UI_TagF("weak") { weak_color = ui_color_from_name(str8_lit("text")); }
  DR_FStrParams icon_params = {rd_font_from_slot(RD_FontSlot_Icons), rd_raster_flags_from_slot(RD_FontSlot_Icons), weak_color, em*style->label_scale};

  //- An icon tab: the View kind's icon, or, with none, the title's first letter.
  if(density == RD_TabDensity_Icon)
  {
    if(item->icon != RD_IconKind_Null)
    {
      if(!weak && item->selected) UI_TagF(".") { icon_params.color = ui_color_from_name(str8_lit("text")); }
      dr_fstrs_push_new(arena, &parts.label, &icon_params, rd_icon_kind_text_table[item->icon]);
    }
    else
    {
      String8 title = dr_string_from_fstrs(arena, &item->title);
      UnicodeDecode first = utf8_decode(title.str, title.size);
      DR_FStrParams params = item->title.first ? item->title.first->v.params : (DR_FStrParams){0};
      params.size = (params.size ? params.size : em)*style->label_scale;
      if(weak || !item->selected) { params.color = weak_color; }
      dr_fstrs_push_new(arena, &parts.label, &params, upper_from_str8(arena, str8_prefix(title, first.inc)));
    }
    parts.signal_dot = 1;
    parts.signal_len = (item->signal.tone != RD_TabTone_Neutral || item->signal.kind != RD_TabSignalKind_None) ? floor_f32(em*0.45f) : 0;
    parts.len = rd_tab_icon_len();
    return parts;
  }

  //- The label: the icon, then the title's fragments in the style's case and
  // size. A compact tab shows its short title in their place, if it has one.
  // A tab being edited has none: the host's editor takes its slot.
  if(style->show_icon && item->icon != RD_IconKind_Null && !item->editing)
  {
    dr_fstrs_push_new(arena, &parts.label, &icon_params, rd_icon_kind_text_table[item->icon]);
    DR_FStrParams space = icon_params;
    space.font = rd_font_from_slot(RD_FontSlot_Main);
    space.raster_flags = rd_raster_flags_from_slot(RD_FontSlot_Main);
    dr_fstrs_push_new(arena, &parts.label, &space, str8_lit("  "));
  }
  DR_FStrList title = item->title;
  if(item->editing) { MemoryZeroStruct(&title); }
  else if(density == RD_TabDensity_Compact && item->short_title.size != 0)
  {
    MemoryZeroStruct(&title);
    DR_FStrParams params = item->title.first ? item->title.first->v.params : (DR_FStrParams){0};
    dr_fstrs_push_new(arena, &title, &params, item->short_title);
  }
  for(DR_FStrNode *n = title.first; n != 0; n = n->next)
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
  B32 full = (density == RD_TabDensity_Full);
  parts.grip = full && style->show_grip && !plain && !rotated;
  parts.close = full && style->show_close && !plain;
  parts.lead = parts.grip ? em*UIShell_GripWidthEM : floor_f32(em*0.5f);
  parts.label_len = dr_dim_from_fstrs(ui_top_tab_size(), &parts.label).x + em;
  if(!parts.grip) { parts.label_len -= floor_f32(em*0.5f); }
  if(item->editing) { parts.label_len = item->editor_len; }
  if(!full)
  {
    parts.signal_dot = 1;
    if(item->signal.tone != RD_TabTone_Neutral || item->signal.kind != RD_TabSignalKind_None) { parts.signal_len = floor_f32(em*1.2f); }
  }
  else switch(item->signal.kind)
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

// The host's label editor for `item`, built where its label would be.
typedef void RD_TabEditorFunction(void *user, RD_TabItem *item);

// The host's grip: builds the clickable box a full tab drags by, and returns
// its signal.
typedef UI_Signal RD_TabGripFunction(void *user, String8 key, String8 description);

typedef struct RD_TabListParams RD_TabListParams;
struct RD_TabListParams
{
  UI_Key key;            // the strip's
  Rng2F32 rect;          // the strip, on screen
  RD_TabEdge edge;       // the edge of the body it sits on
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
  // The host draws the "+N" chip itself, in the layout's `more_rect`, from
  // the items the layout reports `unseen`; the renderer leaves that rect empty.
  B32 host_more;
  // Builds the label editor of an item marked `editing`, inside its slot.
  RD_TabEditorFunction *editor;
  void *editor_user;
  // Builds a tab's grip; a list without one leaves the grip's slot empty.
  RD_TabGripFunction *grip;
  void *grip_user;
  // The length along the strip the host allots it, when that differs from
  // the rect's (a list that ends where its items do). When it changes, the
  // strip is being resized, and its motion cuts. Zero: the rect's.
  F32 allotted_len;
};

typedef struct RD_TabListLayout RD_TabListLayout;
struct RD_TabListLayout
{
  Axis2 across;          // the strip's thickness is on this axis
  Axis2 run;             // its items run along this one
  Side side;             // which end of `across` the strip is at
  B32 rotated;           // labels run along a side edge
  B32 rows;              // upright labels on a side edge: one row per item
  F32 thickness;
  F32 gap;
  F32 step;              // between two items: the gap, or a separator and the gap either side
  RD_TabDensity density; // the strip's: a side strip's width decides it
  RD_TabDensity *item_density; // crowding can lower an item's below the strip's
  F32 *len;
  Rng1F32 *span;         // strip-local, before scrolling; empty when hidden
  B32 *hidden;           // crowded out (the Share policy): not built
  U64 hidden_count;
  Rng1F32 slot_span;     // the drop slot's, when there is one
  F32 content_len;       // with the trailing gap: what the strip scrolls over
  U64 selected;          // `count` when none
  B32 plain;             // one item, drawn as a title
  // When the items don't fit, a "+N" chip takes the end of the strip's run,
  // and the items scroll in what is left. `unseen` marks the items hidden or
  // not wholly in view at the strip's scroll.
  B32 more;
  Rng2F32 strip_rect;    // where the items show, on screen
  Rng2F32 more_rect;     // the chip's, when `more`
  B32 *unseen;
  U64 unseen_count;
  // Where the build puts each item and the drop slot this frame: the spans
  // above, or, once rd_tab_list_animate has run, on their way there from
  // the layouts before.
  Rng1F32 *shown;
  Rng1F32 shown_slot;
};

// The largest cap that fits `lens` (all but `skip` and the hidden) into
// `budget`, none longer than the cap: they share the length evenly, and the
// short ones keep only what they need.
internal F32
rd_tab_list_share_cap(F32 *lens, U64 count, U64 skip, B32 *hidden, F32 budget)
{
  F32 lo = 0, hi = 0;
  for(U64 i = 0; i < count; i++) { if(i != skip && !(hidden && hidden[i])) { hi = Max(hi, lens[i]); } }
  for(int iter = 0; iter < 24; iter++)
  {
    F32 cap = (lo + hi)*0.5f, sum = 0;
    for(U64 i = 0; i < count; i++) { if(i != skip && !(hidden && hidden[i])) { sum += Min(lens[i], cap); } }
    if(sum > budget) { hi = cap; } else { lo = cap; }
  }
  return floor_f32(lo);
}

// The shown items' lengths and the steps between them.
internal F32
rd_tab_list_total(RD_TabListLayout *l, U64 count)
{
  F32 total = 0;
  U64 shown = 0;
  for(U64 i = 0; i < count; i++)
  {
    if(l->hidden[i]) { continue; }
    total += l->len[i] + (shown ? l->step : 0);
    shown += 1;
  }
  return total;
}

internal RD_TabListLayout
rd_tab_list_layout(Arena *arena, RD_TabListParams *p)
{
  RD_TabListLayout l = {0};
  RD_TabStyle *style = p->style;
  F32 em = ui_top_font_size();
  l.across = rd_tab_edge_across(p->edge);
  l.run = axis2_flip(l.across);
  l.side = rd_tab_edge_side(p->edge);
  l.rotated = rd_tab_style_rotated(style, p->edge);
  l.rows = rd_tab_edge_is_side(p->edge) && !l.rotated;
  l.thickness = dim_2f32(p->rect).v[l.across];
  // A row is as long as a top strip is thick.
  F32 row_len = rd_tab_style_height_px(style);
  l.gap = rd_tab_style_gap_px(style);
  l.plain = (style->single_plain && p->count == 1);
  l.step = (style->separators && !l.plain) ? 2*l.gap + 1.f : l.gap;
  l.density = rd_tab_edge_is_side(p->edge) ? rd_tab_style_side_density(style, l.thickness/em) : RD_TabDensity_Full;
  l.item_density = push_array(arena, RD_TabDensity, p->count+1);
  l.len = push_array(arena, F32, p->count+1);
  l.span = push_array(arena, Rng1F32, p->count+1);
  l.hidden = push_array(arena, B32, p->count+1);
  l.unseen = push_array(arena, B32, p->count+1);
  l.selected = p->count;
  l.strip_rect = p->rect;
  Temp scratch = scratch_begin(&arena, 1);

  //- Each item's own length at the strip's density.
  for(U64 i = 0; i < p->count; i++)
  {
    RD_TabItem *item = &p->items[i];
    if(item->selected) { l.selected = i; }
    l.item_density[i] = l.density;
    l.len[i] = (l.rows && l.density != RD_TabDensity_Stripe) ? row_len : rd_tab_parts(scratch.arena, style, item, l.density, l.plain, l.rotated).len;
  }

  //- Crowding along the strip. The items have the strip's run, less its
  // padding and an open drop slot.
  F32 slot_len = l.rows ? row_len : floor_f32(em*4.f);
  F32 avail = dim_2f32(p->rect).v[l.run] - 2*l.gap - (p->drop_slot ? slot_len + l.step : 0);
  F32 min_len = floor_f32(em*style->min_len_em);
  F32 steps = p->count ? l.step*(p->count-1) : 0;
  B32 labelled = !l.rows && l.density == RD_TabDensity_Full && p->count > 0;
  if(labelled && rd_tab_list_total(&l, p->count) > avail)
  {
    // The selected tab keeps its length while it fits.
    F32 selected_len = 0;
    if(l.selected < p->count) { selected_len = l.len[l.selected] = floor_f32(Max(0.f, Min(l.len[l.selected], avail))); }
    switch(style->crowding)
    {
      case RD_TabCrowding_Shrink:
      {
        // The rest shrink to share what's left, down to the minimum.
        F32 cap = Max(min_len, rd_tab_list_share_cap(l.len, p->count, l.selected, 0, avail - selected_len - steps));
        for(U64 i = 0; i < p->count; i++) { if(i != l.selected) { l.len[i] = Min(l.len[i], cap); } }
        // Then the unselected ones turn to icons.
        if(rd_tab_list_total(&l, p->count) > avail)
        {
          for(U64 i = 0; i < p->count; i++)
          {
            if(i == l.selected) { continue; }
            l.item_density[i] = RD_TabDensity_Icon;
            l.len[i] = rd_tab_icon_len();
          }
        }
      }break;
      case RD_TabCrowding_Share:
      {
        // The rest share what's left evenly while each still gets the
        // minimum; past that, the overflow below hides some.
        F32 cap = rd_tab_list_share_cap(l.len, p->count, l.selected, 0, avail - selected_len - steps);
        if(cap >= min_len) { for(U64 i = 0; i < p->count; i++) { if(i != l.selected) { l.len[i] = Min(l.len[i], cap); } } }
      }break;
    }
  }

  //- Overflow: a "+N" chip takes the end of the run. With the Share policy
  // the items that don't fit beside it are hidden: the first ones keep their
  // places, in order, and the selected one always shows.
  if(p->count > 0 && rd_tab_list_total(&l, p->count) > avail)
  {
    l.more = 1;
    F32 chip_len = Min(floor_f32(em*(l.rows ? 1.8f : 2.5f)), floor_f32(dim_2f32(p->rect).v[l.run]*0.5f));
    l.more_rect = p->rect;
    l.more_rect.p0.v[l.run] = p->rect.p1.v[l.run] - chip_len;
    l.strip_rect.p1.v[l.run] = l.more_rect.p0.v[l.run];
    if(style->crowding == RD_TabCrowding_Share)
    {
      F32 budget = avail - chip_len;
      F32 *cost = push_array(scratch.arena, F32, p->count+1);
      for(U64 i = 0; i < p->count; i++) { cost[i] = (labelled && i != l.selected) ? Min(l.len[i], min_len) : l.len[i]; }
      if(l.selected < p->count) { cost[l.selected] = l.len[l.selected] = Min(l.len[l.selected], Max(0.f, budget)); }
      F32 used = (l.selected < p->count) ? cost[l.selected] : 0;
      B32 any = (l.selected < p->count);
      B32 full = 0;
      for(U64 i = 0; i < p->count; i++)
      {
        if(i == l.selected) { continue; }
        F32 need = cost[i] + (any ? l.step : 0);
        if(!full && used + need <= budget) { used += need; any = 1; }
        else { full = 1; l.hidden[i] = 1; l.hidden_count += 1; }
      }
      if(labelled)
      {
        U64 shown = p->count - l.hidden_count;
        F32 selected_len = (l.selected < p->count) ? l.len[l.selected] : 0;
        F32 cap = rd_tab_list_share_cap(l.len, p->count, l.selected, l.hidden, budget - selected_len - (shown ? l.step*(shown-1) : 0));
        for(U64 i = 0; i < p->count; i++) { if(!l.hidden[i] && i != l.selected) { l.len[i] = Min(l.len[i], Max(cap, min_len)); } }
      }
    }
  }

  //- Spans.
  F32 at = l.gap;
  for(U64 i = 0; i <= p->count; i++)
  {
    if(p->drop_slot && p->drop_at == i)
    {
      l.slot_span = r1f32(at, at + slot_len);
      at = l.slot_span.max + l.step;
    }
    if(i == p->count) { break; }
    l.len[i] = floor_f32(l.len[i]);
    if(l.hidden[i]) { l.span[i] = r1f32(at, at); continue; }
    l.span[i] = r1f32(at, at + l.len[i]);
    at = l.span[i].max + l.step;
  }
  scratch_end(scratch);
  // The strip ends with a gap after its last item and a gap of padding.
  l.content_len = (p->count > l.hidden_count || p->drop_slot) ? at - l.step + 2*l.gap : 2*l.gap;

  //- What can't be seen: hidden, or not wholly in view at the strip's scroll.
  F32 view0 = floor_f32(p->scroll_off), view1 = view0 + dim_2f32(l.strip_rect).v[l.run];
  for(U64 i = 0; i < p->count; i++)
  {
    l.unseen[i] = l.hidden[i] || l.span[i].min < view0 - 0.5f || l.span[i].max > view1 + 0.5f;
    l.unseen_count += l.unseen[i];
  }
  l.shown = l.span;
  l.shown_slot = l.slot_span;
  return l;
}

// Where along the strip a tab dropped at `x` (on screen, along the run)
// lands: before the item returned, `count` for after the last. Measured from
// a layout with no slot open, so the slot opening doesn't move its own target.
internal U64
rd_tab_list_drop_at(RD_TabListParams *p, RD_TabListLayout *l, F32 x)
{
  F32 origin = p->rect.p0.v[l->run] - floor_f32(p->scroll_off);
  U64 best = 0;
  F32 best_distance = abs_f32(x - (origin + l->gap));
  for(U64 i = 0; i < p->count; i++)
  {
    if(l->hidden[i]) { continue; }
    F32 distance = abs_f32(x - (origin + l->span[i].max));
    if(distance < best_distance) { best_distance = distance; best = i+1; }
  }
  return best;
}

// An item's box on screen, as the build places it this frame: where it is
// shown, which is on its way to its span while the strip animates.
internal Rng2F32
rd_tab_list_item_rect(RD_TabListParams *p, RD_TabListLayout *l, U64 i)
{
  F32 origin = p->rect.p0.v[l->run] - floor_f32(p->scroll_off);
  Rng2F32 r = p->rect;
  r.p0.v[l->run] = origin + l->shown[i].min;
  r.p1.v[l->run] = origin + l->shown[i].max;
  return r;
}

////////////////////////////////
//~ Motion: easing from the layouts before to this one (#870)
//
// The layout says where each item belongs this frame. The strip remembers,
// per item (keyed by its View) and for the drop slot, where it showed them,
// and moves each end of each span part of the way toward the layout every
// frame, at the menu animation rate: a newly opened tab grows from nothing
// at its place, a reordered one slides, and the shift when a crowded strip's
// selection changes eases. All of it is the layout's own numbers, kept in the
// UI's animation cache; nothing reads a box from an earlier frame.
//
// It cuts (shows the layout as it is) when animations are off, when the
// system asks for less motion, the first time a strip is laid out, and when
// the strip itself changes size or edge, so a resize or a divider drag
// follows the pointer.
//
// What follows the shown spans: the built boxes (so hit-testing), the
// selected tab's notch (ADR 0007), separators, the segmented track and the
// sidebar header's drop bar. What uses the layout's own spans: where a
// dragged tab would drop (rd_tab_list_drop_at, measured from the layout with
// no slot open, as before, so neither the slot opening nor the slide moves
// its own target), revealing the selected tab, and what the "+N" chip counts.

// Diagnostics set this to stand in for the system's reduce motion: 0 off, 1
// on; below zero, the system decides.
global S32 rd_tab_list_reduce_motion_force = -1;

internal F32
rd_tab_list_motion_rate(void)
{
  B32 reduce = rd_tab_list_reduce_motion_force >= 0 ? (B32)rd_tab_list_reduce_motion_force : wm_reduce_motion();
  return reduce ? 1.f : rd_state->menu_animation_rate;
}

// The number the strip kept under `key` last frame (`none` when it has
// none), replacing it with `now`. At rate 0 an animation holds its value:
// the first call reads it (taking `initial` only when the key is new), and
// the second, with `reset`, stores `now`.
internal F32
rd_tab_list_recall(UI_Key key, F32 now, F32 none)
{
  F32 was = ui_anim(key, none, .initial = none, .rate = 0.f, .epsilon = 1e-4f);
  ui_anim(key, now, .initial = now, .reset = 1, .rate = 0.f, .epsilon = 1e-4f);
  return was;
}

// One span, eased toward `target`; a span the strip hasn't shown before
// starts with no length at the target's start.
internal Rng1F32
rd_tab_list_ease_span(UI_Key strip, String8 name, Rng1F32 target, B32 cut, F32 rate)
{
  F32 start_max = cut ? target.max : target.min;
  F32 a = ui_anim(ui_key_from_stringf(strip, "motion_%S_min", name), target.min, .initial = target.min, .reset = cut, .rate = rate, .epsilon = 0.5f);
  F32 b = ui_anim(ui_key_from_stringf(strip, "motion_%S_max", name), target.max, .initial = start_max, .reset = cut, .rate = rate, .epsilon = 0.5f);
  Rng1F32 r = r1f32(round_f32(a), round_f32(b));
  if(r.max < r.min) { r.max = r.min; }
  return r;
}

// Eases `l`'s shown spans from where the strip showed its items toward the
// layout. Run once a frame, on the strip's final layout. The UI prunes an
// animation untouched for two builds, so a closed tab's spans and a closed
// drop slot's go with it; one that comes back grows in again.
// A strip key built twice in one frame at two lengths (in one UI state)
// recalls the other build's length each time, so it cuts every frame there.
internal void
rd_tab_list_animate(Arena *arena, RD_TabListParams *p, RD_TabListLayout *l)
{
  F32 run_len = p->allotted_len > 0 ? p->allotted_len : dim_2f32(p->rect).v[l->run];
  F32 was_len   = rd_tab_list_recall(ui_key_from_stringf(p->key, "motion_run_len"), run_len, -1.f);
  F32 was_thick = rd_tab_list_recall(ui_key_from_stringf(p->key, "motion_thickness"), l->thickness, -1.f);
  F32 was_edge  = rd_tab_list_recall(ui_key_from_stringf(p->key, "motion_edge"), (F32)p->edge, -1.f);
  F32 rate = rd_tab_list_motion_rate();
  B32 cut = (rate >= 1.f || was_len < 0 || abs_f32(was_len - run_len) > 0.5f || abs_f32(was_thick - l->thickness) > 0.5f ||
             was_edge != (F32)p->edge);
  l->shown = push_array(arena, Rng1F32, p->count+1);
  for(U64 i = 0; i < p->count; i++)
  {
    String8 name = push_str8f(arena, "%I64x", rd_view_ui_key(p->items[i].view).u64[0]);
    l->shown[i] = rd_tab_list_ease_span(p->key, name, l->span[i], cut, rate);
  }
  l->shown_slot = l->slot_span;
  if(p->drop_slot) { l->shown_slot = rd_tab_list_ease_span(p->key, str8_lit("drop_slot"), l->slot_span, cut, rate); }
}

// The key of an item's tab box in the strip keyed `strip`, as the build
// makes it (the column's under the strip's, the tab's under the column's):
// what a host's tests find it by.
internal UI_Key
rd_tab_list_item_key(UI_Key strip, RD_ViewAddress view)
{
  U64 item_key = rd_view_ui_key(view).u64[0];
  return ui_key_from_stringf(ui_key_from_stringf(strip, "tab_column_%I64x", item_key), "tab_%I64x", item_key);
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
  UI_Box **boxes;        // per item; nil when hidden
  UI_Box *more;          // the "+N" chip, when the layout has one
  B32 more_clicked;
  // Item indices; `count` when none.
  U64 pressed;
  U64 clicked;
  U64 double_clicked;
  U64 right_clicked;
  U64 middle_clicked;
  U64 close_clicked;
  U64 drag_started;
  B32 strip_right_clicked;
  F32 content_end;       // the last item's end along the strip, on screen
};

// A label in the top style, on the baseline of text `size` big in `font` that is
// centred at the same height: a box places its text by its own font and size,
// whatever its fragments'.
internal UI_Box *
rd_label_on_baseline(String8 text, FNT_Tag font, F32 size)
{
  DR_FStrParams params = {ui_top_font(), ui_top_text_raster_flags(), ui_top_text_color(), ui_top_font_size()};
  DR_FStrList fstrs = {0};
  dr_fstrs_push_new(ui_build_arena(), &fstrs, &params, text);
  UI_Box *box;
  UI_Font(font) UI_FontSize(size) { box = ui_build_box_from_key(UI_BoxFlag_DrawText, ui_key_zero()); }
  ui_box_equip_display_fstrs(box, &fstrs);
  return box;
}

// The live signal's slot, `parts->signal_len` along `run`.
internal void
rd_tab_signal_ui(RD_TabParts *parts, RD_TabItem *item, Axis2 run)
{
  if(parts->signal_len <= 0) { return; }
  F32 em = ui_top_font_size();
  Vec4F32 color = rd_tab_tone_color(item->signal.tone);
  UI_Box *slot;
  ui_set_next_pref_size(run, ui_px(parts->signal_len, 1));
  ui_set_next_pref_size(axis2_flip(run), ui_pct(1, 0));
  UI_ChildLayoutAxis(Axis2_Y)
  { slot = ui_build_box_from_key(0, ui_key_zero()); }
  UI_Parent(slot)
  {
    if(parts->signal_text.size != 0)
    {
      UI_PrefWidth(ui_pct(1, 0)) UI_PrefHeight(ui_pct(1, 0)) UI_FontSize(em*0.85f) UI_TextColor(color) UI_TextAlignment(UI_TextAlign_Center)
      { rd_label_on_baseline(parts->signal_text, ui_top_font(), em); }
    }
    else
    {
      F32 dot = floor_f32(em*0.45f);
      F32 w = (item->signal.kind == RD_TabSignalKind_Progress && !parts->signal_dot) ? Min(parts->signal_len, em*1.6f) - floor_f32(em*0.4f) : dot;
      ui_spacer(ui_pct(1, 0));
      UI_Row UI_PrefHeight(ui_px(dot, 1))
      {
        ui_spacer(ui_pct(1, 0));
        if(item->signal.kind == RD_TabSignalKind_Progress && !parts->signal_dot)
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

// Space along the strip, `len` long: what the strip scrolls over.
internal void
rd_tab_list_space_ui(RD_TabListLayout *l, F32 len)
{
  if(len <= 0) { return; }
  ui_set_next_pref_size(l->run, ui_px(len, 1));
  ui_set_next_pref_size(l->across, ui_px(l->thickness, 1));
  ui_build_box_from_key(0, ui_key_zero());
}

// A hairline across the strip, centred on the space from `p0` to `p1` along
// it, when the style has separators.
internal void
rd_tab_list_separator_ui(RD_TabListLayout *l, F32 p0, F32 p1)
{
  if(l->step <= l->gap || p1 <= p0) { return; }
  Vec4F32 color = {0};
  UI_TagF("weak") { color = ui_color_from_name(str8_lit("text")); }
  color.w *= 0.35f;
  F32 at = floor_f32((p0 + p1)*0.5f);
  Rng2F32 line = {0};
  line.p0.v[l->run] = at;
  line.p1.v[l->run] = at + 1.f;
  line.p0.v[l->across] = floor_f32(l->thickness*0.3f);
  line.p1.v[l->across] = ceil_f32(l->thickness*0.7f);
  UI_Rect(line) UI_BackgroundColor(color)
  { ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_Floating, ui_key_zero()); }
}

//- Rotated labels. Each is laid out as an upright run in the strip's own
// turned frame, and the whole strip's labels draw under that one transform:
// a quarter turn about a whole-pixel corner of the strip, composed with the
// transform already active (a preview's, a squish). Boxes stay axis-aligned,
// so hit-testing and clipping need nothing new.

typedef struct RD_TabRotatedLabel RD_TabRotatedLabel;
struct RD_TabRotatedLabel
{
  UI_Box *box;           // where the label goes; its rect is read as it draws
  DR_FStrList label;
};

typedef struct RD_TabRotatedLabels RD_TabRotatedLabels;
struct RD_TabRotatedLabels
{
  UI_Box *strip;
  B32 bottom_to_top;     // the left edge reads bottom to top, the right top to bottom
  F32 pad;               // before the text, along it
  RD_TabRotatedLabel *labels;
  U64 count;
};

internal UI_BOX_CUSTOM_DRAW(rd_tab_rotated_labels_draw)
{
  RD_TabRotatedLabels *d = (RD_TabRotatedLabels *)user_data;
  Rng2F32 strip = d->strip->rect;
  // In the turned frame, u runs along the reading direction and v down the
  // glyphs. The left edge maps u to -y and v to +x from its bottom-left
  // corner; the right maps u to +y and v to -x from its top-right.
  Mat3x3F32 turn = mat_3x3f32(1.f);
  Vec2F32 origin = d->bottom_to_top ? v2f32(round_f32(strip.x0), round_f32(strip.y1)) : v2f32(round_f32(strip.x1), round_f32(strip.y0));
  F32 s = d->bottom_to_top ? 1.f : -1.f;
  turn.v[0][0] = 0;   turn.v[0][1] = -s;
  turn.v[1][0] = s;   turn.v[1][1] = 0;
  turn.v[2][0] = origin.x; turn.v[2][1] = origin.y;
  Rng2F32 clip = strip;
  Rng2F32 top_clip = dr_top_clip();
  if(top_clip.x1 != 0 || top_clip.y1 != 0) { clip = intersect_2f32(clip, top_clip); }
  Temp scratch = scratch_begin(0, 0);
  DR_ClipScope(clip) DR_XForm2DScope(mul_3x3f32(dr_top_xform2d(), turn))
  {
    for(U64 i = 0; i < d->count; i++)
    {
      RD_TabRotatedLabel *label = &d->labels[i];
      if(label->label.last == 0) { continue; }
      Rng2F32 r = label->box->rect;
      F32 u0 = d->bottom_to_top ? origin.y - r.y1 : r.y0 - origin.y;
      F32 v0 = d->bottom_to_top ? r.x0 - origin.x : origin.x - r.x1;
      F32 len = r.y1 - r.y0, thick = r.x1 - r.x0;
      DR_FStrParams *params = &label->label.last->v.params;
      F32 size = params->size ? params->size : ui_top_font_size();
      FNT_Metrics m = fnt_metrics_from_tag_size(params->font, size);
      F32 baseline = v0 + floor_f32(thick/2.f + m.ascent/2.f - m.descent/2.f);
      DR_FRunList fruns = dr_fruns_from_fstrs(scratch.arena, ui_top_tab_size(), &label->label);
      FNT_Run trailer = dr_fnt_run_from_string(params->font, size, 0, ui_top_tab_size(), params->raster_flags, str8_lit("..."));
      dr_truncated_fancy_run_list(v2f32(u0 + d->pad, baseline), &fruns, Max(0.f, len - d->pad), trailer);
    }
  }
  scratch_end(scratch);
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
  Axis2 across = l->across, run = l->run;
  Side side = l->side;
  F32 radius = em*style->corner_radius_em*(Clamp(0.f, rd_setting_f32_from_name(str8_lit("panel_corner_radius")), 2.f)/0.7f);
  B32 body = (style->selected == RD_TabTreatment_Body);
  // A segmented control's items sit inside its track, clear of its edges, as
  // pills do of the strip's.
  F32 inset = (style->selected == RD_TabTreatment_Raised || style->selected == RD_TabTreatment_Pill) ? floor_f32(l->thickness*0.15f) : 0;
  F32 item_thickness = l->thickness - 2*inset;
  Vec4F32 recessed = rd_tab_recessed_color(p->body_bg);
  // The corners away from the body round; a tab that opens into the body is
  // square where it meets it.
  F32 radii[Corner_COUNT];
  for EachIndex(c, Corner_COUNT) { radii[c] = (body && rd_tab_corner_faces_body((Corner)c, across, side)) ? 0 : radius; }
  // Each tab keeps a pixel clear of the strip's far edge and overhangs the
  // body by one: the far side's lead, or, with the far side at the end of
  // the axis, a pixel's view offset.
  F32 lead = (side == Side_Min) ? 1.f + inset : inset;
  RD_TabRotatedLabels *rotated = 0;
  if(l->rotated)
  {
    rotated = push_array(ui_build_arena(), RD_TabRotatedLabels, 1);
    rotated->bottom_to_top = (p->edge == RD_TabEdge_Left);
    rotated->pad = ui_top_text_padding();
    rotated->labels = push_array(ui_build_arena(), RD_TabRotatedLabel, p->count+1);
    // The strip's rotated labels, over its tabs, under one transform. Built
    // first, it draws last (siblings draw last to first); it takes no input.
    UI_Box *labels;
    UI_Rect(l->strip_rect) { labels = ui_build_box_from_key(0, ui_key_from_stringf(p->key, "rotated_labels")); }
    ui_box_equip_custom_draw(labels, rd_tab_rotated_labels_draw, rotated);
  }

  //- The strip. It scrolls along its run.
  UI_Box *strip;
  UI_Rect(l->strip_rect) UI_CornerRadius(0) UI_ChildLayoutAxis(run)
  {
    strip = ui_build_box_from_key(UI_BoxFlag_Clip|(UI_BoxFlag_AllowOverflowX << across)|(UI_BoxFlag_ViewClampX << run)|
                                  (UI_BoxFlag_ViewScrollX << run)|UI_BoxFlag_Clickable, p->key);
  }
  strip->view_off.v[across] = strip->view_off_target.v[across] = (side == Side_Max && inset == 0) ? 1.f : 0.f;
  result.strip = strip;
  F32 origin = p->rect.p0.v[run] - floor_f32(p->scroll_off);

  //- A segmented control's track, under its items.
  if(style->selected == RD_TabTreatment_Raised && p->count > 0)
  {
    Rng2F32 track = p->rect;
    U64 first = 0, last = 0;
    for(U64 i = 0; i < p->count; i++) { if(!l->hidden[i]) { last = i; } }
    for(U64 i = p->count; i > 0; i--) { if(!l->hidden[i-1]) { first = i-1; } }
    track.p0.v[run] = origin + l->shown[first].min;
    track.p1.v[run] = origin + l->shown[last].max;
    track.p0.v[across] += inset;
    track.p1.v[across] -= inset;
    if(p->drop_slot)
    {
      track.p0.v[run] = Min(track.p0.v[run], origin + l->shown_slot.min);
      track.p1.v[run] = Max(track.p1.v[run], origin + l->shown_slot.max);
    }
    // It is outside the strip's clip, so it clips itself to the strip.
    track = intersect_2f32(pad_2f32(track, 1.f), l->strip_rect);
    UI_Rect(track) UI_CornerRadius(radius + 1.f) UI_BackgroundColor(recessed)
    { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_from_stringf(p->key, "track")); }
  }

  // Each item's column floats at its shown span along the strip, so items
  // can pass each other as they slide. Columns built first draw on top, so
  // the item furthest from its place (a reordered one, passing the rest)
  // goes first; the others keep their order.
  F32 end = 0;
  U64 *order = push_array(ui_build_arena(), U64, p->count+1);
  U64 order_count = 0;
  for(U64 i = 0; i < p->count; i++)
  {
    if(l->hidden[i]) { continue; }
    F32 far_i = abs_f32(l->shown[i].min - l->span[i].min) + abs_f32(l->shown[i].max - l->span[i].max);
    U64 k = order_count++;
    for(; k > 0; k--)
    {
      U64 j = order[k-1];
      F32 far_j = abs_f32(l->shown[j].min - l->span[j].min) + abs_f32(l->shown[j].max - l->span[j].max);
      if(far_j >= far_i) { break; }
      order[k] = j;
    }
    order[k] = i;
  }
  UI_Parent(strip) UI_Focus(UI_FocusKind_Off)
  {
    for(U64 k = 0; k < order_count; k++)
    {
      U64 i = order[k];
      RD_TabItem *item = &p->items[i];
      U64 item_key = rd_view_ui_key(item->view).u64[0];
      RD_TabDensity density = l->item_density[i];
      B32 stripe = (density == RD_TabDensity_Stripe);
      B32 selected = item->selected && !l->plain;
      B32 hollow = (i == p->dragged);
      Rng1F32 shown = l->shown[i];
      F32 len = dim_1f32(shown);
      end = Max(end, shown.max);
      RD_TabParts parts = rd_tab_parts(ui_build_arena(), style, item, density, l->plain, l->rotated);

      //- The item's column: a pixel clear of the strip's far edge, then the tab.
      UI_Box *column;
      if(run == Axis2_X) { ui_set_next_fixed_x(shown.min); } else { ui_set_next_fixed_y(shown.min); }
      ui_set_next_pref_size(run, ui_px(len, 1));
      ui_set_next_pref_size(across, ui_px(l->thickness, 1));
      UI_ChildLayoutAxis(across)
      { column = ui_build_box_from_stringf(0, "tab_column_%I64x", item_key); }
      UI_Box *tab = &ui_nil_box;
      UI_Parent(column)
        UI_TagF(hollow ? "hollow" : "")
        UI_TagF(!hollow && !item->selected ? "inactive" : "")
        UI_TagF(!hollow && item->transient ? "auto" : "")
      {
        if(side == Side_Min || inset > 0) { ui_spacer(ui_px(lead, 1)); }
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
          case RD_TabTreatment_Pill:
          {
            if(selected) { ui_set_next_background_color(uishell_look_mix_seen(p->body_bg, ui_color_from_name(str8_lit("text")), 0.1f)); flags |= UI_BoxFlag_DrawBackground; }
          }break;
          default:{}break;
        }
        // A stripe is only its bar.
        if(stripe && !hollow) { flags &= ~(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawDropShadow); }
        if(hollow) { flags |= UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder; }
        ui_set_next_pref_size(across, ui_px(item_thickness, 1));
        ui_set_next_pref_size(run, ui_pct(1, 0));
        UI_CornerRadius00(radii[Corner_00]) UI_CornerRadius01(radii[Corner_01])
          UI_CornerRadius10(radii[Corner_10]) UI_CornerRadius11(radii[Corner_11])
          UI_ChildLayoutAxis(l->rotated ? Axis2_Y : Axis2_X)
        {
          // A raised segment's edge is the panel frame's, not the tab theme's accent.
          if(style->selected == RD_TabTreatment_Raised) { ui_set_next_border_color(p->frame_color); }
          tab = ui_build_box_from_stringf(flags, "tab_%I64x", item_key);
        }

        //- The selected tab's open outline, joined to the body's edge.
        if(selected && body && !hollow && !stripe && p->border_px >= 1.f)
        {
          RD_SelectedTabFrameDrawData *frame = push_array(ui_build_arena(), RD_SelectedTabFrameDrawData, 1);
          frame->clip_rect = l->strip_rect;
          frame->color = p->frame_color;
          frame->border_thickness = p->border_px;
          frame->edge_softness = 1.f;
          frame->across = across;
          frame->tab_side = side;
          if(side == Side_Max)
          {
            frame->body_edge_p = p->body_rect.p1.v[across];
            frame->clip_rect.p0.v[across] = frame->body_edge_p - p->border_px;
          }
          else
          {
            frame->body_edge_p = p->body_rect.p0.v[across];
            frame->clip_rect.p1.v[across] = frame->body_edge_p + p->border_px;
          }
          ui_box_equip_custom_draw(tab, rd_selected_tab_frame_draw, frame);
        }
      }
      result.boxes[i] = tab;

      //- The tab's parts: across an upright tab, along a rotated one; an
      // icon or a stripe the same either way.
      F32 tab_dim[Axis2_COUNT] = {0};
      tab_dim[run] = len;
      tab_dim[across] = item_thickness;
      if(!hollow) UI_Parent(tab) UIShell_RegsScope(.view = item->view, .tab = item->view)
      {
        // The close button hovers as a circle, inset from the tab's edges.
        F32 close_margin = ceil_f32(em*0.5f);
        F32 close_inner = Max(0.f, parts.close_len - 2*close_margin);
        if(stripe)
        {
          // A bar along the strip's edge, clear of the body: the accent when
          // selected, else the signal's tone, faint when it has none.
          Vec4F32 color = item->selected ? rd_accent_color() : rd_tab_tone_color(item->signal.tone);
          if(!item->selected && item->signal.tone == RD_TabTone_Neutral) { color.w *= 0.6f; }
          F32 w = Max(1.f, Min(4.f, floor_f32(item_thickness*0.4f)));
          F32 a0 = floor_f32((item_thickness - w)*0.5f);
          Rng2F32 bar = {0};
          bar.p0.v[across] = a0;
          bar.p1.v[across] = a0 + w;
          bar.p0.v[run] = 2.f;
          bar.p1.v[run] = Max(2.f, len - 2.f);
          UI_Rect(bar) UI_CornerRadius(w*0.5f) UI_BackgroundColor(color)
          { ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_Floating, ui_key_zero()); }
        }
        else if(density == RD_TabDensity_Icon)
        {
          // The icon, centred, and the signal as a dot in its corner. In a
          // narrow strip it shrinks to fit.
          F32 fit = floor_f32(Min(tab_dim[Axis2_X], tab_dim[Axis2_Y])*0.6f);
          for(DR_FStrNode *n = parts.label.first; n != 0; n = n->next) { n->v.params.size = Min(n->v.params.size, fit); }
          UI_PrefWidth(ui_pct(1, 0)) UI_PrefHeight(ui_pct(1, 0)) UI_TextAlignment(UI_TextAlign_Center) UI_TextPadding(0)
          {
            UI_Box *icon = ui_build_box_from_key(UI_BoxFlag_DrawText|UI_BoxFlag_DisableTextTrunc, ui_key_zero());
            ui_box_equip_display_fstrs(icon, &parts.label);
          }
          if(parts.signal_len > 0)
          {
            F32 dot = parts.signal_len;
            F32 inset_px = floor_f32(em*0.25f);
            Rng2F32 r = r2f32p(tab_dim[Axis2_X] - dot - inset_px, inset_px, tab_dim[Axis2_X] - inset_px, inset_px + dot);
            UI_Rect(r) UI_CornerRadius(dot*0.5f) UI_BackgroundColor(rd_tab_tone_color(item->signal.tone))
            { ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_Floating, ui_key_zero()); }
          }
        }
        else if(!l->rotated)
        {
          UI_WidthFill UI_Row
          {
            if(parts.grip) UI_PrefWidth(ui_px(parts.lead, 1))
            if(p->grip != 0)
            {
              UI_Signal grip = p->grip(p->grip_user, str8_lit("tab_drag"), str8_lit("Drag tab"));
              if(ui_pressed(grip)) { result.pressed = i; }
              if(ui_dragging(grip) && !rd_drag_is_active() && length_2f32(ui_drag_delta()) > UIShell_DragThresholdPT) { result.drag_started = i; }
            }
            else { ui_spacer(ui_px(parts.lead, 1)); }
            if(item->editing && p->editor != 0)
            {
              // The host's editor, in the label's slot.
              UI_Box *slot;
              UI_PrefWidth(ui_px(parts.label_len, 0)) UI_PrefHeight(ui_pct(1, 0)) UI_ChildLayoutAxis(Axis2_X)
              { slot = ui_build_box_from_key(0, ui_key_from_stringf(tab->key, "editor")); }
              UI_Parent(slot) { p->editor(p->editor_user, item); }
            }
            else UI_PrefWidth(ui_text_dim(10, 0))
            {
              UI_Box *name = ui_build_box_from_key(UI_BoxFlag_DrawText, ui_key_zero());
              ui_box_equip_display_fstrs(name, &parts.label);
            }
          }
          rd_tab_signal_ui(&parts, item, Axis2_X);
          if(parts.close)
          {
            F32 tab_h = tab_dim[Axis2_Y];
            F32 my = Max(0.f, floor_f32((tab_h - close_inner)*0.5f));
            UI_PrefWidth(ui_px(parts.close_len, 1)) UI_TextAlignment(UI_TextAlign_Center)
              RD_Font(RD_FontSlot_Icons) UI_FontSize(em*0.75f)
              UI_TagF(".") UI_TagF("tab") UI_TagF("weak") UI_TagF("implicit")
              UI_VisualMarginX(close_margin) UI_VisualMarginY(my) UI_CornerRadius(close_inner*0.5f)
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
        else
        {
          // Top to bottom on screen: the lead, label, signal and close as the
          // right edge reads them; the left edge reads up, so the reverse.
          for(U32 k = 0; k < 4; k++)
          {
            U32 part = rotated->bottom_to_top ? 3-k : k;
            switch(part)
            {
              case 0:
              {
                ui_set_next_pref_size(Axis2_Y, ui_px(parts.lead, 1));
                ui_set_next_pref_size(Axis2_X, ui_pct(1, 0));
                ui_build_box_from_key(0, ui_key_zero());
              }break;
              case 1:
              {
                ui_set_next_pref_size(Axis2_Y, ui_px(parts.label_len, 0));
                ui_set_next_pref_size(Axis2_X, ui_pct(1, 0));
                UI_Box *label = ui_build_box_from_key(0, ui_key_zero());
                RD_TabRotatedLabel *r = &rotated->labels[rotated->count++];
                r->box = label;
                // A box equipped with these fills in the font, size and
                // colour a fragment leaves unset; drawn without one, so here.
                Vec4F32 text_color = {0};
                UI_TagF(item->selected ? "." : "inactive") { text_color = ui_color_from_name(str8_lit("text")); }
                for(DR_FStrNode *n = parts.label.first; n != 0; n = n->next)
                {
                  DR_FStr fstr = n->v;
                  if(fnt_tag_match(fstr.params.font, fnt_tag_zero())) { fstr.params.font = ui_top_font(); fstr.params.raster_flags = ui_top_text_raster_flags(); }
                  if(fstr.params.size == 0) { fstr.params.size = em; }
                  if(fstr.params.color.w == 0) { fstr.params.color = text_color; }
                  dr_fstrs_push(ui_build_arena(), &r->label, &fstr);
                }
              }break;
              case 2: { rd_tab_signal_ui(&parts, item, Axis2_Y); }break;
              case 3:
              {
                if(!parts.close) { break; }
                F32 mx = Max(0.f, floor_f32((item_thickness - close_inner)*0.5f));
                UI_PrefHeight(ui_px(parts.close_len, 1)) UI_PrefWidth(ui_pct(1, 0)) UI_TextAlignment(UI_TextAlign_Center)
                  RD_Font(RD_FontSlot_Icons) UI_FontSize(em*0.75f)
                  UI_TagF(".") UI_TagF("tab") UI_TagF("weak") UI_TagF("implicit")
                  UI_VisualMarginX(mx) UI_VisualMarginY(close_margin) UI_CornerRadius(close_inner*0.5f)
                {
                  UI_Box *close = ui_build_box_from_stringf((item->closable ? 0 : UI_BoxFlag_Disabled)|UI_BoxFlag_Clickable|
                                                            UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawText|
                                                            UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects,
                                                            "%S###close_view_%I64x", rd_icon_kind_text_table[RD_IconKind_X], item_key);
                  UI_Signal sig = ui_signal_from_box(close);
                  if(ui_clicked(sig) || ui_middle_clicked(sig)) { result.close_clicked = i; }
                }
              }break;
            }
          }
        }
      }

      //- Underline: the selected tab sits over an accent bar on the body side.
      if(style->selected == RD_TabTreatment_Underline && selected && !hollow && !stripe && !item->editing)
      {
        F32 pad = (across == Axis2_Y) ? ui_top_text_padding() : floor_f32(em*0.3f);
        // The tab overhangs the strip by a pixel on the body side; the bar
        // sits just inside the strip.
        F32 a0 = (side == Side_Min) ? item_thickness - 3.f : 1.f;
        // Along an upright tab, it marks the label, not the signal after it.
        F32 marked = (l->rows || l->rotated) ? len : Min(len, parts.lead + parts.label_len);
        Rng2F32 bar = {0};
        bar.p0.v[run] = pad;
        bar.p1.v[run] = Max(pad, marked - pad);
        bar.p0.v[across] = a0;
        bar.p1.v[across] = a0 + 2.f;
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

    //- Under the items: the drop slot, where a dragged tab would land, drawn
    // as a dragged tab is, hollow; and the separators between shown items.
    F32 at = 0;
    B32 any = 0;
    for(U64 i = 0; i <= p->count; i++)
    {
      if(p->drop_slot && p->drop_at == i)
      {
        UI_Box *column;
        if(run == Axis2_X) { ui_set_next_fixed_x(l->shown_slot.min); } else { ui_set_next_fixed_y(l->shown_slot.min); }
        ui_set_next_pref_size(run, ui_px(dim_1f32(l->shown_slot), 1));
        ui_set_next_pref_size(across, ui_px(l->thickness, 1));
        UI_ChildLayoutAxis(across)
        { column = ui_build_box_from_key(0, ui_key_from_stringf(p->key, "drop_slot")); }
        UI_Parent(column) UI_TagF("hollow")
        {
          ui_spacer(ui_px(lead, 1));
          ui_set_next_group_key(p->drop_group_key);
          ui_set_next_pref_size(across, ui_px(item_thickness, 1));
          ui_set_next_pref_size(run, ui_pct(1, 0));
          UI_BackgroundColor(rd_drop_accent(0.18f))
            DeferLoop(ui_push_border_color(rd_drop_accent(1.f)), ui_pop_border_color())
            UI_CornerRadius00(radii[Corner_00]) UI_CornerRadius01(radii[Corner_01])
            UI_CornerRadius10(radii[Corner_10]) UI_CornerRadius11(radii[Corner_11])
          { ui_build_box_from_key(UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder|UI_BoxFlag_Clickable, ui_key_zero()); }
        }
        at = l->shown_slot.max;
        end = Max(end, at);
        any = 1;
      }
      if(i == p->count) { break; }
      if(l->hidden[i]) { continue; }
      // A raised segment needs no separator beside it.
      B32 beside_raised = (style->selected == RD_TabTreatment_Raised && !l->plain &&
                           (p->items[i].selected || (i > 0 && !l->hidden[i-1] && p->items[i-1].selected && !(p->drop_slot && p->drop_at == i))));
      if(any && !beside_raised) { rd_tab_list_separator_ui(l, at, l->shown[i].min); }
      at = l->shown[i].max;
      any = 1;
    }
    // The columns float, so the strip's length is a space of its own: the
    // layout's, with the trailing gap and padding, to scroll over.
    rd_tab_list_space_ui(l, l->content_len);
  }
  if(ui_right_clicked(ui_signal_from_box(strip))) { result.strip_right_clicked = 1; }
  result.content_end = origin + end;

  if(rotated != 0) { rotated->strip = strip; }

  //- The "+N" chip: how many tabs can't be seen. Pressing it is reported;
  // the host lists them.
  if(l->more && !p->host_more)
  {
    UI_Box *chip;
    F32 inner_across = Min(floor_f32(em*1.6f), l->thickness - 2.f);
    F32 margin_across = Max(0.f, floor_f32((l->thickness - inner_across)*0.5f));
    UI_Rect(l->more_rect) UI_TextAlignment(UI_TextAlign_Center) UI_TextPadding(0) UI_FontSize(em*0.85f)
      UI_TagF(".") UI_TagF("tab") UI_TagF("weak") UI_TagF("implicit")
      UI_VisualMarginX(across == Axis2_Y ? 2.f : margin_across) UI_VisualMarginY(across == Axis2_Y ? margin_across : 2.f)
      UI_CornerRadius(floor_f32(em*0.4f))
    {
      chip = ui_build_box_from_key(UI_BoxFlag_Clickable|UI_BoxFlag_DrawText|UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawBackground|
                                   UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects|UI_BoxFlag_DisableTextTrunc,
                                   ui_key_from_stringf(p->key, "more"));
    }
    if(l->unseen_count > 0) { ui_box_equip_display_string(chip, push_str8f(ui_build_arena(), "+%I64u", l->unseen_count)); }
    else { chip->flags &= ~(UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawBackground|UI_BoxFlag_Clickable); }
    result.more = chip;
    result.more_clicked = (l->unseen_count > 0 && ui_clicked(ui_signal_from_box(chip)));
  }

  //- A newly selected tab scrolls into view.
  if(l->selected < p->count &&
     rd_tab_list_selection_changed(p->key, rd_view_ui_key(p->items[l->selected].view).u64[0]))
  {
    F32 visible = dim_2f32(l->strip_rect).v[run];
    Rng1F32 span = l->span[l->selected];
    F32 target = strip->view_off_target.v[run];
    if(span.max + l->gap > target + visible) { target = span.max + l->gap - visible; }
    if(span.min - l->gap < target) { target = span.min - l->gap; }
    target = Clamp(0.f, target, Max(0.f, l->content_len - visible));
    strip->view_off_target.v[run] = target;
  }
  return result;
}
