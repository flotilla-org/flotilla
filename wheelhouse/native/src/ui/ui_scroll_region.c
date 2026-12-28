// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

internal UI_ScrollRegionParams
ui_scroll_region_params(Rng2F32 rect, UI_ScrollAxisPolicy x, UI_ScrollAxisPolicy y)
{
  F32 em = ui_top_font_size();
  UI_ScrollRegionParams params = {0};
  params.rect = rect;
  params.style = ui_active_scroll_bar_style();
  params.axis[Axis2_X] = x;
  params.axis[Axis2_Y] = y;
  params.gutter_px = floor_f32(em*1.5f);
  params.overlay_rest_px = em*0.45f;
  params.overlay_hover_px = em*0.9f;
  params.overlay_inset_px = floor_f32(em*0.2f);
  params.overlay_reserve = ui_state->scroll_bars_reserved;
  return params;
}

internal UI_ScrollRegion
ui_scroll_region_layout(UI_ScrollRegionParams params)
{
  UI_ScrollRegion region = {0};
  region.params = params;
  // Normalize tiny/empty rectangles before subtracting gutters.
  for EachEnumVal(Axis2, axis)
  {
    region.params.rect.p1.v[axis] = Max(params.rect.p0.v[axis], params.rect.p1.v[axis]);
    region.bar_enabled[axis] = params.axis[axis] == UI_ScrollAxisPolicy_Always;
  }
  // Auto bars only become enabled within this calculation. A gutter on one
  // axis can cause overflow on the other; at most two additions are possible.
  for(U32 pass = 0; pass < 3; pass += 1)
  {
    region.viewport = region.params.rect;
    for EachEnumVal(Axis2, axis)
    {
      Axis2 cross = axis2_flip(axis);
      F32 gutter = (params.style == UI_ScrollBarStyle_Classic && region.bar_enabled[cross]) ? Max(0.f, params.gutter_px) :
        (params.style == UI_ScrollBarStyle_Overlay && params.overlay_reserve && region.bar_enabled[cross]) ?
        Max(0.f, params.overlay_rest_px+params.overlay_inset_px) : 0.f;
      region.viewport.p1.v[axis] = Max(region.viewport.p0.v[axis], region.viewport.p1.v[axis] - gutter);
    }
    for EachEnumVal(Axis2, axis)
    {
      if(params.axis[axis] == UI_ScrollAxisPolicy_Auto &&
         params.content_dim_px.v[axis] > dim_2f32(region.viewport).v[axis])
      {
        region.bar_enabled[axis] = 1;
      }
    }
  }
  region.content = params.content_under_gutters ? region.params.rect : region.viewport;
  return region;
}

internal Rng2F32
ui_scroll_region_bar_rect(UI_ScrollRegion *region, Axis2 axis, F32 thickness, B32 other_bar_visible)
{
  Axis2 cross = axis2_flip(axis);
  Rng2F32 rect = region->viewport;
  if(region->params.style == UI_ScrollBarStyle_Classic)
  {
    rect.p0.v[cross] = region->viewport.p1.v[cross];
    rect.p1.v[cross] = region->params.rect.p1.v[cross];
  }
  else
  {
    F32 inset = Max(0.f, region->params.overlay_inset_px);
    rect.p0.v[axis] += inset;
    rect.p1.v[axis] -= inset;
    // Reserve the expanded bar's footprint so hovering doesn't shift the
    // other thumb or create intersecting hit areas at the corner.
    if(other_bar_visible)
    {
      rect.p1.v[axis] -= Max(region->params.overlay_rest_px, region->params.overlay_hover_px) + inset;
    }
    rect.p1.v[cross] -= inset;
    rect.p0.v[cross] = rect.p1.v[cross] - Max(0.f, thickness);
  }
  for EachEnumVal(Axis2, a)
  {
    rect.p0.v[a] = Clamp(region->params.rect.p0.v[a], rect.p0.v[a], region->params.rect.p1.v[a]);
    rect.p1.v[a] = Clamp(rect.p0.v[a], rect.p1.v[a], region->params.rect.p1.v[a]);
  }
  return rect;
}

// `value` as it was the last time it was given under `key` (itself when
// `reset`). ui_anim keeps the persistent value: it moves a node toward its
// target as each build begins, by `rate`, and a call only sets the target
// (a rate of exactly 1, or a gap within epsilon, snaps on the call). Just
// short of 1, the value it returns is last build's target; the epsilon is
// below the smallest change callers look for.
internal F32
ui_scroll_region_previous(UI_Key key, F32 value, B32 reset)
{
  return ui_anim(key, value, .initial = value, .reset = reset, .rate = 0.9999f, .epsilon = 0.0001f);
}

internal UI_ScrollRegionSignal
ui_scroll_region_build(UI_Box *parent, UI_Key key, UI_ScrollRegion *region,
                       UI_ScrollRegionAxis axes[Axis2_COUNT], UI_BoxFlags content_flags)
{
  UI_ScrollRegionSignal result = {0};
  UI_ScrollRegionThumbAxis thumbs[Axis2_COUNT] = {0};
  UI_ScrollPt origins[Axis2_COUNT] = {0};
  for EachEnumVal(Axis2, axis)
  {
    ui_scroll_pt_clamp_idx(&axes[axis].position, axes[axis].range);
    origins[axis] = ui_scroll_pt_drag_origin(axes[axis].position, axes[axis].range);
    thumbs[axis].thumb = ui_scroll_thumb_from_pt(axes[axis].position, axes[axis].range, axes[axis].visible);
    // Callers that scroll by position rather than view offset change it.
    thumbs[axis].activity = (F32)axes[axis].position.idx + axes[axis].position.target_off;
    thumbs[axis].drag_origin = &origins[axis];
    thumbs[axis].drag_origin_size = sizeof(origins[axis]);
  }
  UI_ScrollRegionThumbSignal sig = ui_scroll_region_build_thumbs(parent, key, region, thumbs, content_flags);
  result.content_box = sig.content_box;
  for EachEnumVal(Axis2, axis)
  {
    result.position.v[axis] = ui_scroll_pt_from_bar_signal(axes[axis].position, axes[axis].range, axes[axis].visible, sig.bar[axis]);
  }
  return result;
}

internal UI_ScrollRegionThumbSignal
ui_scroll_region_build_thumbs(UI_Box *parent, UI_Key key, UI_ScrollRegion *region,
                              UI_ScrollRegionThumbAxis axes[Axis2_COUNT], UI_BoxFlags content_flags)
{
  UI_ScrollRegionThumbSignal result = {0};
  B32 overlay = region->params.style == UI_ScrollBarStyle_Overlay;
  B32 interactive = 1;
  if(overlay) for(UI_Box *box = parent; !ui_box_is_nil(box); box = box->parent)
  {
    if(box->flags & UI_BoxFlag_IgnoreInteraction) { interactive = 0; break; }
  }
  B32 visible[Axis2_COUNT] = {0};
  for EachEnumVal(Axis2, axis)
  {
    visible[axis] = region->bar_enabled[axis] && (!overlay || axes[axis].thumb.size < 1);
  }
  UI_Parent(parent)
  {
    // RAD paints siblings in reverse build order. Both styles are built before
    // the content so their thumbs receive hits above that content.
    for EachEnumVal(Axis2, axis)
    {
      // Preview trees share window coordinates with live content before their
      // offscreen composite. Do not interpret the live pointer (or retained
      // drag key) as hover on that preview, nor update its hover animations.
      if(!visible[axis] || (overlay && !interactive)) { continue; }
      UI_Key bar_key = ui_key_from_stringf(key, "scroll_region_bar_%i", axis);
      UI_Box *previous_bar = ui_box_from_key(bar_key);
      B32 dragging = 0;
      for(UI_Box *box = ui_box_from_key(ui_active_key(UI_MouseButtonKind_Left)); !ui_box_is_nil(box); box = box->parent)
      {
        if(box == previous_bar) { dragging = 1; break; }
      }
      F32 vis = 1.f;
      F32 thickness = region->params.gutter_px;
      B32 showing = 1;
      if(overlay)
      {
        // Unkeyed layout parents have no retained screen rectangle. The
        // persistent content box includes positioning and ancestor offsets.
        UI_Box *content = ui_box_from_key(key);
        Rng2F32 hover_rect = content->rect;
        Axis2 cross = axis2_flip(axis);
        // The bar shows while it is dragged, while the pointer is on its own
        // strip at the edge (so controls just inside it stay reachable), and
        // for about a second after the view scrolls; or always, reserved.
        F32 strip = region->params.overlay_rest_px + region->params.overlay_inset_px;
        // Once up (and widened), the bar's own rect keeps it up.
        B32 on_strip = (ui_mouse().v[cross] >= hover_rect.p1.v[cross] - strip && ui_pointed_at(content)) || ui_pointed_at(previous_bar);
        // Scrolled: the view is still moving to its target, or the target
        // changed since last frame (instant scrolling never lags it).
        F32 target = content->view_off_target.v[axis];
        // A new view's first offsets are where it starts, not a scroll.
        B32 fresh = ui_box_is_nil(content) || content->first_touched_build_index+1 >= ui_state->build_index;
        F32 target_before = ui_scroll_region_previous(ui_key_from_string(bar_key, str8_lit("target")), target, fresh);
        F32 position = axes[axis].activity;
        F32 position_before = ui_scroll_region_previous(ui_key_from_string(bar_key, str8_lit("position")), position, fresh);
        B32 moving = !fresh && (abs_f32(target - content->view_off.v[axis]) > 0.5f || abs_f32(target - target_before) > 0.5f ||
                                abs_f32(position - position_before) > 0.001f);
        // A view that moves because its viewport was resized isn't scrolled,
        // from the resize until it comes to rest.
        UI_Key settling_key = ui_key_from_string(bar_key, str8_lit("settling"));
        B32 settling = ui_scroll_region_previous(settling_key, 0, fresh) > 0.5f && moving;
        for EachEnumVal(Axis2, a)
        {
          F32 length = dim_2f32(region->viewport).v[a];
          settling |= abs_f32(length - ui_scroll_region_previous(ui_key_from_stringf(bar_key, "length_%i", a), length, fresh)) > 0.01f;
        }
        ui_scroll_region_previous(settling_key, (F32)settling, fresh);
        moving = moving && !settling;
        F32 recent = ui_anim(ui_key_from_string(bar_key, str8_lit("activity")), 0.f, .initial = moving ? 1.f : 0.f, .reset = moving,
                             .rate = 1 - pow_f32(2, -1.5f*ui_state->animation_dt), .epsilon = 0.01f);
        showing = region->params.overlay_reserve || on_strip || dragging || recent > 0.35f;
        vis = ui_anim(ui_key_from_string(bar_key, str8_lit("visibility")), showing ? 1.f : 0.f,
                      .rate = ui_state->animation_info.scroll_animation_rate);
        F32 expand = ui_anim(ui_key_from_string(bar_key, str8_lit("expansion")), on_strip || dragging ? 1.f : 0.f,
                             .rate = ui_state->animation_info.hot_animation_rate);
        thickness = mix_1f32(region->params.overlay_rest_px, region->params.overlay_hover_px, expand);
      }
      if(vis <= 0.001f && !dragging) { continue; }
      Rng2F32 bar_rect = ui_scroll_region_bar_rect(region, axis, thickness, visible[axis2_flip(axis)]);
      if(axes[axis].span.max > axes[axis].span.min)
      {
        F32 start = region->viewport.p0.v[axis];
        bar_rect.p0.v[axis] = Max(bar_rect.p0.v[axis], start + axes[axis].span.min);
        bar_rect.p1.v[axis] = Min(bar_rect.p1.v[axis], start + axes[axis].span.max);
      }
      // Whole pixels: the bar's parts size and draw on pixels, so a
      // fractional edge leaves a gap at one end and covers a pixel past the
      // span at the other.
      bar_rect = r2f32p(round_f32(bar_rect.x0), round_f32(bar_rect.y0), round_f32(bar_rect.x1), round_f32(bar_rect.y1));
      Vec2F32 bar_dim = dim_2f32(bar_rect);
      if(bar_dim.x <= 0 || bar_dim.y <= 0) { continue; }
      // A fading bar is drawn but takes no clicks: they reach what's under it.
      if(!showing) { ui_push_flags(ui_top_flags()|UI_BoxFlag_IgnoreInteraction); }
      UI_Focus(UI_FocusKind_Off)
      {
        ui_set_next_rect(bar_rect);
        ui_set_next_child_layout_axis(axis);
        // Over content that runs under the gutters, a classic bar fills its
        // gutter where it spans, as a reserved gutter would show.
        UI_BoxFlags fill = (!overlay && region->params.content_under_gutters) ? UI_BoxFlag_DrawBackground : 0;
        UI_Box *bar = ui_build_box_from_key(UI_BoxFlag_Floating|fill, bar_key);
        UI_Parent(bar)
        {
          // Fixed geometry applies to the widget container only. A scoped
          // fixed size/position would also force every thumb and track child
          // to that rectangle, bypassing their proportional layout.
          ui_set_next_fixed_width(bar_dim.x);
          ui_set_next_fixed_height(bar_dim.y);
          result.bar[axis] = ui_scroll_bar_styled(axis, ui_px(bar_dim.v[axis2_flip(axis)], 1.f), region->params.style, vis,
                                                  axes[axis].thumb, axes[axis].drag_origin, axes[axis].drag_origin_size);
        }
      }
      if(!showing) { ui_pop_flags(); }
    }
    // The corner between two classic bars, filled with them, on the whole
    // pixels the bars round to.
    if(!overlay && region->params.content_under_gutters && visible[Axis2_X] && visible[Axis2_Y])
    {
      Rng2F32 corner = r2f32p(round_f32(region->viewport.x1), round_f32(region->viewport.y1),
                              round_f32(region->params.rect.x1), round_f32(region->params.rect.y1));
      if(corner.x1 > corner.x0 && corner.y1 > corner.y0) UI_Rect(corner)
      {
        ui_build_box_from_key(UI_BoxFlag_Floating|UI_BoxFlag_DrawBackground, ui_key_from_string(key, str8_lit("scroll_region_corner")));
      }
    }
    UI_Rect(region->content)
    {
      result.content_box = ui_build_box_from_key(content_flags|UI_BoxFlag_Clip, key);
    }
  }
  return result;
}
