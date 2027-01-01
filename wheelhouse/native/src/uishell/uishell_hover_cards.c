// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Structured cards retain exact entity identities, never snapshot pointers or
// action indices, across frames. Placement remains an anchor, not a relation.
global B32 uishell_hover_cards_outside;
enum
{
  UIShell_HoverCardOpenDelayUS = 300000,
  UIShell_HoverCardLeaveDelayUS = 400000,
  UIShell_HoverCardTransitionUS = 100000,
  UIShell_HoverCardCorridorPaddingPT = 12,
  UIShell_HoverCardNearGapPT = 16,
  UIShell_HoverCardSourceDropPaddingPT = 12,
  UIShell_HoverCardInlineFallbackHeightEM = 8,
  UIShell_HoverCardPinnedMinimumHeightEM = 4,
  UIShell_HoverCardPinnedGapPT = 8,
  // A detail's actions: slot 0 (primary) and slot 1 (copy URL).
  UIShell_HoverCardActionCount = 2,
};
StaticAssert(UIShell_HoverCardNearGapPT > UIShell_HoverCardCorridorPaddingPT, hover_card_scan_gap);

internal WheelhouseEntity
uishell_sidebar_card_entity(UIShell_SidebarNode node)
{ return node.entity; }

internal B32
uishell_sidebar_card_entity_match(WheelhouseEntity a, WheelhouseEntity b)
{
  return str8_match(uishell_sidebar_string(a.provider), uishell_sidebar_string(b.provider), 0) &&
         str8_match(uishell_sidebar_string(a.kind), uishell_sidebar_string(b.kind), 0) &&
         str8_match(uishell_sidebar_string(a.id), uishell_sidebar_string(b.id), 0);
}

internal WheelhouseEntity
uishell_sidebar_card_entity_copy(Arena *arena, WheelhouseEntity entity)
{
  return uishell_sidebar_entity(push_str8_copy(arena, uishell_sidebar_string(entity.provider)),
                                push_str8_copy(arena, uishell_sidebar_string(entity.kind)),
                                push_str8_copy(arena, uishell_sidebar_string(entity.id)));
}

// Labels change independently of the retained subject. Reuse their
// arena so a long-running card does not accumulate every previous live label.
internal void
uishell_sidebar_card_retain_label(UIShell_HoverCard *card, String8 label)
{
  if(str8_match(card->retained_label, label, 0)) { return; }
  if(!card->label_arena) { card->label_arena = arena_alloc(); }
  arena_clear(card->label_arena);
  card->retained_label = push_str8_copy(card->label_arena, label);
}

// A card's target need not have any placement: the core gives any catalog
// entity's card by identity, and the sidebar keeps the cards it was given
// until the oldest goes stale. A card's index (into state->catalog) and its
// borrowed text stay valid until then, so for the rest of a frame. Missing
// targets return NONE and keep nothing; the core's revision cache bounds
// repeat-miss cost (docs/sidebar-snapshot-performance.md, Demand-driven
// catalog details). Lookup is linear: the cards one revision asks for are
// the few on screen.
internal U64
uishell_sidebar_card_find(UIShell_SidebarState *state, WheelhouseEntity entity, UIShell_SidebarNode *out)
{
  U64 index = WHEELHOUSE_NONE;
  for(U64 i = 0; i < state->catalog_count; i++)
  { if(uishell_sidebar_card_entity_match(state->catalog[i].info.entity, entity)) { index = i; break; } }
  // Every card path funnels through exact identity lookup: current, outgoing,
  // navigated, related, pinned/docked and detached targets all ask here.
  if(index == WHEELHOUSE_NONE && state->core)
  {
    char *error = 0;
    WheelhouseCard *card = wheelhouse_card_acquire(state->core, entity, &error);
    if(error) { uishell_sidebar_result(state, 0, error); }
    if(!card) { return WHEELHOUSE_NONE; }
    if(state->catalog_count == state->catalog_capacity)
    {
      if(!state->catalog_arena) { state->catalog_arena = arena_alloc(.reserve_size = MB(1)); }
      U64 capacity = Max(16, state->catalog_capacity*2);
      UIShell_CatalogCard *grown = push_array(state->catalog_arena, UIShell_CatalogCard, capacity);
      if(state->catalog_count) { MemoryCopy(grown, state->catalog, state->catalog_count*sizeof(*grown)); }
      state->catalog = grown; state->catalog_capacity = capacity;
    }
    index = state->catalog_count++;
    state->catalog[index].card = card;
    wheelhouse_card(card, &state->catalog[index].info);
  }
  if(index == WHEELHOUSE_NONE) { return WHEELHOUSE_NONE; }
  if(out)
  {
    WheelhouseCardInfo info = state->catalog[index].info;
    *out = (UIShell_SidebarNode){.entity = info.entity,
      .label = info.label, .detail_count = info.field_count, .has_url = info.has_url,
      .state = info.has_workspace ? WHEELHOUSE_LIVE : info.opening ? WHEELHOUSE_OPENING : WHEELHOUSE_LATENT,
      .workspace_id = info.workspace_id, .status = info.status, .attention = info.attention, .icon = info.icon};
  }
  return index;
}

// Release the catalog cards, as when the oldest is no longer current.
internal void
uishell_sidebar_catalog_clear(UIShell_SidebarState *state)
{
  for(U64 i = 0; i < state->catalog_count; i++) { wheelhouse_card_release(state->catalog[i].card); }
  state->catalog = 0; state->catalog_count = state->catalog_capacity = 0;
  if(state->catalog_arena) { arena_clear(state->catalog_arena); }
}

// Keep the catalog cards while they are the core's answer.
internal void
uishell_sidebar_catalog_follow(UIShell_SidebarState *state)
{
  if(!state->catalog_count) { return; }
  char *error = 0;
  B32 current = state->core && wheelhouse_card_is_current(state->core, state->catalog[0].card, &error);
  if(error) { uishell_sidebar_result(state, 0, error); }
  if(!current) { uishell_sidebar_catalog_clear(state); }
}

internal B32
uishell_sidebar_card_info(UIShell_SidebarState *state, U64 index, WheelhouseCardInfo *out)
{
  if(index >= state->catalog_count) { MemoryZeroStruct(out); return 0; }
  *out = state->catalog[index].info;
  return 1;
}

internal B32
uishell_sidebar_card_field(UIShell_SidebarState *state, U64 index, U64 field, WheelhouseDetailField *out)
{
  if(index >= state->catalog_count) { MemoryZeroStruct(out); return 0; }
  return wheelhouse_card_field(state->catalog[index].card, field, out);
}

internal B32
uishell_sidebar_card_relation(UIShell_SidebarState *state, U64 index, U64 field, U64 relation,
                              WheelhouseEntity *path, U64 path_count, WheelhouseCardRelation *out)
{
  if(index >= state->catalog_count) { MemoryZeroStruct(out); return 0; }
  return wheelhouse_card_relation(state->catalog[index].card, field, relation, path, path_count, out);
}

// A card's action `i`: 0 its primary action, 1 Copy URL when it has a URL.
internal B32
uishell_sidebar_card_action(UIShell_SidebarState *state, U64 index, U64 i, WheelhouseCardAction *out)
{
  if(index >= state->catalog_count) { MemoryZeroStruct(out); return 0; }
  return wheelhouse_card_action(state->catalog[index].card, i, out);
}

// Resolve semantic intent only after sidebar reconciliation/reveal has
// refreshed the cards: what is queued is the action's entity and what it
// does, and a card whose action changed or went cancels it.
internal void
uishell_sidebar_card_queue_action(UIShell_SidebarState *state, UIShell_SidebarNode node, size_t action)
{
  U64 index = uishell_sidebar_card_find(state, uishell_sidebar_card_entity(node), 0);
  WheelhouseCardAction control = {0};
  if(index == WHEELHOUSE_NONE || !uishell_sidebar_card_action(state, index, action, &control)) { return; }
  state->card_action_target = uishell_sidebar_card_entity_copy(ui_build_arena(), control.entity);
  state->card_action_intent = push_str8_copy(ui_build_arena(), uishell_sidebar_string(control.intent));
  state->card_has_action = 1;
}

internal UIShell_SidebarIntent
uishell_sidebar_card_take_action(UIShell_SidebarState *state)
{
  B32 pending = state->card_has_action;
  WheelhouseEntity target = state->card_action_target;
  String8 intent = state->card_action_intent;
  state->card_has_action = 0;
  state->card_action_target = (WheelhouseEntity){0};
  state->card_action_intent = str8_zero();
  U64 index = pending ? uishell_sidebar_card_find(state, target, 0) : WHEELHOUSE_NONE;
  if(index == WHEELHOUSE_NONE) { return (UIShell_SidebarIntent){0}; }
  for(U64 i = 0; i < UIShell_HoverCardActionCount; i++)
  {
    WheelhouseCardAction control = {0};
    if(uishell_sidebar_card_action(state, index, i, &control) && str8_match(intent, uishell_sidebar_string(control.intent), 0))
    { return (UIShell_SidebarIntent){.some = 1, .kind = control.kind, .entity = control.entity}; }
  }
  return (UIShell_SidebarIntent){0};
}

internal void
uishell_sidebar_card_close(UIShell_HoverCard *card)
{
  card->dismissed = card->source;
  card->open = card->engaged = 0;
  card->candidate = (WheelhouseEntity){0};
  card->candidate_since = card->left_at = 0;
  card->corridor_active = 0;
  card->moving = card->move_requested = 0;
  card->mask.rect = card->cap.rect = (Rng2F32){0};
  card->cap_shown = card->cap_drawn = 0;
}

// Where the card takes the pointer: its body, and its cap while shown.
internal Rng2F32
uishell_sidebar_card_hit_rect(UIShell_HoverCard *card)
{
  return card->cap_shown ? union_2f32(card->rect, card->cap.rect) : card->rect;
}

// A bounded triangle toward the approaching edge protects diagonal travel.
// Use a top/bottom edge when the vertical gap dominates, so crossing beyond a
// side edge before reaching the card does not release a northwest/southeast path.
internal B32
uishell_sidebar_card_corridor(UIShell_HoverCard *card, Vec2F32 mouse, U64 now)
{
  if(!card->open || !card->left_at || now-card->left_at > UIShell_HoverCardLeaveDelayUS) { return 0; }
  Vec2F32 gap = {0}, delta = sub_2f32(mouse, card->last_mouse);
  for(Axis2 axis = Axis2_X; axis < Axis2_COUNT; axis++)
  {
    gap.v[axis] = Clamp(card->rect.p0.v[axis], card->departure.v[axis], card->rect.p1.v[axis])-card->departure.v[axis];
  }
  B32 stationary = delta.x == 0 && delta.y == 0;
  if(stationary && !card->corridor_active) { return 0; }
  if(!stationary)
  {
    // A card diagonally away requires diagonal intent. Pure row or column
    // scanning remains free to switch sources, as does motion away from it.
    for(Axis2 axis = Axis2_X; axis < Axis2_COUNT; axis++)
    { if(gap.v[axis] != 0 && delta.v[axis]*gap.v[axis] <= 0) { return 0; } }
  }
  Axis2 axis = abs_f32(gap.x) >= abs_f32(gap.y) ? Axis2_X : Axis2_Y;
  Axis2 other = axis2_flip(axis);
  F32 distance = gap.v[axis];
  if(abs_f32(distance) < 1) { return 0; }
  F32 t = (mouse.v[axis]-card->departure.v[axis])/distance;
  if(t < 0 || t > 1) { return 0; }
  F32 low = card->departure.v[other] + (card->rect.p0.v[other]-UIShell_HoverCardCorridorPaddingPT-card->departure.v[other])*t;
  F32 high = card->departure.v[other] + (card->rect.p1.v[other]+UIShell_HoverCardCorridorPaddingPT-card->departure.v[other])*t;
  return mouse.v[other] >= low && mouse.v[other] <= high;
}

internal void
uishell_sidebar_card_set(UIShell_HoverCard *card, UIShell_SidebarNode node, UI_Key source,
                        String8 context, B32 contains_current, U64 now)
{
  Temp scratch = scratch_begin(0, 0);
  WheelhouseEntity previous = card->open ? uishell_sidebar_card_entity_copy(scratch.arena, card->subject) : (WheelhouseEntity){0};
  if(!card->arena) { card->arena = arena_alloc(); }
  arena_clear(card->arena);
  card->previous = uishell_sidebar_card_entity_copy(card->arena, previous);
  card->subject = uishell_sidebar_card_entity_copy(card->arena, uishell_sidebar_card_entity(node));
  // A new subject starts without a pending Pin another or its own menu.
  card->menu = ui_key_zero();
  card->context = push_str8_copy(card->arena, context);
  card->source_key = push_str8_copy(card->arena, uishell_sidebar_string(node.key));
  uishell_sidebar_card_retain_label(card, uishell_sidebar_string(node.label));
  card->contains_current = contains_current;
  card->source = source;
  card->dismissed = ui_key_zero();
  card->candidate = card->subject;
  card->changed_at = now;
  card->anchor_x = ui_state->mouse.x;
  // Replacement glides from retained bounds; a fresh open has no previous
  // content, so layout resets this origin directly to its target.
  card->glide_from = card->rect.p0;
  card->left_at = 0;
  card->corridor_active = 0;
  card->scroll = 0;
  card->open = 1;
  card->engaged = card->enriched = 0;
  scratch_end(scratch);
}

// Hovering `sig` opens the node's hover card after the delay. Any row may
// offer it; only the node's home row is its source (card_source_at).
internal void
uishell_sidebar_card_hover_in(UIShell_SidebarState *state, UIShell_HoverCard *card, UIShell_SidebarNode node,
                              UI_Signal sig, String8 context, B32 contains_current, U64 now)
{
  if(ui_any_ctx_menu_is_open() || !ui_hovering(sig) || state->row_drag_key.size || state->drag_card) { return; }
  if(ui_key_match(card->dismissed, sig.box->key)) { return; }
  if(card->corridor_active) { return; }
  WheelhouseEntity key = uishell_sidebar_card_entity(node);
  if(card->open && uishell_sidebar_card_entity_match(card->subject, key))
  { card->source_seen = 1; return; }
  if(!uishell_sidebar_card_entity_match(card->candidate, key))
  {
    if(card->open)
    { uishell_sidebar_card_set(card, node, sig.box->key, context, contains_current, now); }
    else
    {
      if(!card->arena) { card->arena = arena_alloc(); }
      arena_clear(card->arena);
      card->candidate = uishell_sidebar_card_entity_copy(card->arena, key);
      card->candidate_since = now;
    }
  }
  if(!card->open && now-card->candidate_since >= UIShell_HoverCardOpenDelayUS)
  { uishell_sidebar_card_set(card, node, sig.box->key, context, contains_current, now); }
  card->source_seen = 1;
  card->source_rect = sig.box->rect;
  card->departure = ui_state->mouse;
  // Waiting to open is a clock, not motion: one frame at the delay. An open
  // card animates by its own requests, and the pointer's moves wake the rest.
  if(!card->open) { rd_request_frame_at(card->candidate_since + UIShell_HoverCardOpenDelayUS); }
}

internal void
uishell_sidebar_card_hover_at(UIShell_SidebarState *state, UIShell_SidebarNode node,
                              UI_Signal sig, String8 context, B32 contains_current, U64 now)
{
  uishell_sidebar_card_hover_in(state, &state->cards[0], node, sig, context, contains_current, now);
}

// The node's home row: it anchors the node's inline and detached cards, and
// offers the hover card.
internal void
uishell_sidebar_card_source_at(UIShell_SidebarState *state, UIShell_SidebarNode node,
                               UI_Signal sig, String8 context, B32 contains_current, U64 now)
{
  for(UIShell_HoverCard *c = state->detached; c; c = c->next)
  {
    if(c->open && c->source_key.size && str8_match(c->source_key, uishell_sidebar_string(node.key), 0))
    { c->source = sig.box->key; c->source_rect = sig.box->rect; }
  }
  uishell_sidebar_card_hover_at(state, node, sig, context, contains_current, now);
}

internal void
uishell_sidebar_card_source(UIShell_SidebarState *state, UIShell_SidebarNode node,
                            UI_Signal sig, String8 context, B32 contains_current)
{
  uishell_sidebar_card_source_at(state, node, sig, context, contains_current, now_time_us());
}

internal void
uishell_sidebar_card_tick(UIShell_HoverCard *card, Vec2F32 mouse, U64 now)
{
  // Its own open menu (the cap's ⋯) keeps a card as the pointer does.
  B32 inside = contains_2f32(uishell_sidebar_card_hit_rect(card), mouse) ||
    (!ui_key_match(card->menu, ui_key_zero()) && ui_ctx_menu_is_open(card->menu));
  B32 at_source = card->keyed || contains_2f32(card->source_rect, mouse);
  if(inside) { card->engaged = 1; }
  if(inside || at_source)
  {
    card->left_at = 0;
    if(at_source && !inside) { card->departure = mouse; }
  }
  else if(!card->left_at) { card->left_at = now; }
  if(card->placement == UIShell_CardPlacement_Transient && !card->moving && card->left_at && now-card->left_at >= UIShell_HoverCardLeaveDelayUS)
  { uishell_sidebar_card_close(card); }
  card->corridor_active = uishell_sidebar_card_corridor(card, mouse, now);
}

internal void uishell_sidebar_detached_bounds(RD_WindowState *ws);

// Run before physical terminal routing: a card drag owns the release ending
// it, and Escape cancels it, both of whose edges it takes. Cards never take
// keyboard focus (#269), so nothing else is the card's.
internal B32
uishell_sidebar_card_wm_event(RD_WindowState *ws, WM_Event *event)
{
  if(!ws || ws == &rd_nil_window_state || !ws->sidebar || !ws->ui) { return 0; }
  UIShell_SidebarState *state = ws->sidebar;
  uishell_sidebar_detached_bounds(ws);
  // Raw card ownership consumes these events before the UI sees them. Release
  // the initiating grip too, so the next build cannot restart a finished drag.
  if(state->drag_card &&
     ((event->kind == WM_EventKind_Release && event->key == WM_Key_LeftMouseButton) ||
      (event->kind == WM_EventKind_Press && event->key == WM_Key_Esc) ||
       event->kind == WM_EventKind_WindowLoseFocus))
  { ws->ui->active_box_key[UI_MouseButtonKind_Left] = ui_key_zero(); }
  if(state->drag_card && event->kind == WM_EventKind_Press && event->key == WM_Key_Esc)
  {
    rd_drag_kill();
    state->drag_card->moving = state->drag_card->drag_released = 0;
    state->drag_card = 0; state->drop_panel = rd_nil_panel_address;
    state->card_escape_down = 1;
    rd_request_frame();
    return 1;
  }
  if(state->drag_card && event->kind == WM_EventKind_WindowLoseFocus) { rd_drag_kill(); }
  if(state->drag_card && event->kind == WM_EventKind_Release && event->key == WM_Key_LeftMouseButton)
  { state->drag_card->drag_released = 1; rd_request_frame(); return 1; }
  if(event->kind == WM_EventKind_WindowLoseFocus) { state->card_escape_down = 0; }
  // A press outside every hover card closes them, and still reaches what
  // it's on.
  if(event->kind == WM_EventKind_Press && !state->drag_card &&
     (event->key == WM_Key_LeftMouseButton || event->key == WM_Key_RightMouseButton || event->key == WM_Key_MiddleMouseButton))
  {
    B32 inside = 0;
    for(U64 i = 0; i < ArrayCount(state->cards); i++)
    { inside |= state->cards[i].open && contains_2f32(uishell_sidebar_card_hit_rect(&state->cards[i]), event->pos); }
    for(U64 i = 0; i < ArrayCount(state->cards) && !inside; i++)
    { if(state->cards[i].open) { uishell_sidebar_card_close(&state->cards[i]); } }
  }
  if(event->key == WM_Key_Esc && event->kind == WM_EventKind_Release && state->card_escape_down)
  { state->card_escape_down = 0; return 1; }
  return 0;
}

internal String8 uishell_sidebar_icon(String8 icon, String8 kind, B32 *icon_font);

// A card's icon: its entity's chip icon (uishell_sidebar_icon of what the
// core says its chip presents, `icon`), in the font it needs.
internal void
uishell_sidebar_card_icon_label(WheelhouseText icon, WheelhouseText kind)
{
  B32 icon_font = 0;
  String8 glyph = uishell_sidebar_icon(uishell_sidebar_string(icon), uishell_sidebar_string(kind), &icon_font);
  RD_Font(icon_font ? RD_FontSlot_Icons : RD_FontSlot_Main) { ui_label(glyph); }
}

// Match declared source keys, not rendered labels. Custom facts get an info
// icon and retain their name in the tooltip and enriched presentation.
internal RD_IconKind
uishell_sidebar_card_fact_icon(WheelhouseDetailField field)
{
  struct { char *key; RD_IconKind icon; } icons[] = {
    {"flotilla.change_request.checks", RD_IconKind_Check},
    {"flotilla.change_request.review_decision", RD_IconKind_Glasses},
    {"flotilla.change_request.mergeable", RD_IconKind_YSplit},
    {"flotilla.change_request.readiness", RD_IconKind_CheckFilled},
    {"flotilla.orphaned", RD_IconKind_WarningSmall},
    {"flotilla.convoy.phase", RD_IconKind_Scheduler},
    {"flotilla.vessel.host", RD_IconKind_Machine},
    {"vcs.repo", RD_IconKind_Module},
    {"checkout.branch", RD_IconKind_XSplit}, {"git.branch", RD_IconKind_XSplit},
    {"checkout.path", RD_IconKind_FolderOpenOutline}, {"git.root", RD_IconKind_FolderOpenOutline},
    {"git.dirty", RD_IconKind_Pencil}, {"git.upstream", RD_IconKind_UpArrow},
    {"flotilla.role.name", RD_IconKind_Thread},
    {"flotilla.role.presents_as", RD_IconKind_Person},
    {"flotilla.role.hold", RD_IconKind_Pause},
    {"workspace.primary.state", RD_IconKind_Window},
    {"count.convoys", RD_IconKind_Threads}, {"count.vessels", RD_IconKind_Machine},
    {"count.issues", RD_IconKind_FileOutline}, {"count.checkouts", RD_IconKind_XSplit},
    {"flotilla.project.repository_count", RD_IconKind_Module},
  };
  for(U64 i = 0; i < ArrayCount(icons); i++)
  { if(str8_match(uishell_sidebar_string(field.source_key), str8_cstring(icons[i].key), 0)) { return icons[i].icon; } }
  return RD_IconKind_Info;
}

internal String8
uishell_sidebar_card_fact_tag(WheelhouseDetailField field)
{
  String8 key = uishell_sidebar_string(field.source_key), value = uishell_sidebar_string(field.text);
  B32 outcome = str8_match(key, str8_lit("flotilla.change_request.checks"), 0) ||
    str8_match(key, str8_lit("flotilla.change_request.review_decision"), 0) ||
    str8_match(key, str8_lit("flotilla.change_request.mergeable"), 0) ||
    str8_match(key, str8_lit("flotilla.change_request.readiness"), 0);
  if(outcome)
  {
    if(str8_match(value, str8_lit("pass"), 0) || str8_match(value, str8_lit("approved"), 0) ||
       str8_match(value, str8_lit("mergeable"), 0) || str8_match(value, str8_lit("ready_to_merge"), 0)) { return str8_lit("good"); }
    if(str8_match(value, str8_lit("fail"), 0) || str8_match(value, str8_lit("failed"), 0) ||
       str8_match(value, str8_lit("changes_requested"), 0) || str8_match(value, str8_lit("conflicting"), 0) ||
       str8_match(value, str8_lit("ci_failing"), 0)) { return str8_lit("bad"); }
  }
  return str8_lit("weak");
}

internal String8
uishell_sidebar_card_age(U64 now, U64 observed)
{
  U64 seconds = now > observed ? (now-observed)/1000 : 0;
  if(seconds < 60) { return push_str8f(ui_build_arena(), "%I64us ago", seconds); }
  if(seconds < 3600) { return push_str8f(ui_build_arena(), "%I64um ago", seconds/60); }
  if(seconds < 86400) { return push_str8f(ui_build_arena(), "%I64uh ago", seconds/3600); }
  return push_str8f(ui_build_arena(), "%I64ud ago", seconds/86400);
}

internal String8
uishell_sidebar_card_role_text(UIShell_SidebarState *state, U64 index, U32 role)
{
  WheelhouseCardInfo detail = {0}; uishell_sidebar_card_info(state, index, &detail);
  for(U64 f = 0; f < detail.field_count; f++)
  {
    WheelhouseDetailField field = {0}; uishell_sidebar_card_field(state, index, f, &field);
    if(field.role == role && field.has_value && field.text.len) { return uishell_sidebar_string(field.text); }
  }
  return str8_zero();
}

internal void uishell_sidebar_card_title_handle(UIShell_HoverCard *card, String8 text);
internal void uishell_sidebar_card_drag_from(UIShell_HoverCard *card, UI_Signal drag);

internal void uishell_sidebar_ghost_set_expanded(CFG_Node *window, String8 ghost, B32 expanded);

internal void
uishell_sidebar_card_header(UIShell_SidebarState *state, UIShell_HoverCard *card,
                            U64 index, WheelhouseCardInfo detail, F32 width, B32 interactive)
{
  String8 identity = uishell_sidebar_card_role_text(state, index, WHEELHOUSE_DETAIL_IDENTITY);
  String8 title = uishell_sidebar_card_role_text(state, index, WHEELHOUSE_DETAIL_TITLE);
  String8 badge = uishell_sidebar_card_role_text(state, index, WHEELHOUSE_DETAIL_STATE);
  if(!identity.size) { identity = uishell_sidebar_string(detail.entity.id); }
  if(!title.size) { title = uishell_sidebar_string(detail.label); }
  // The body is information only; its controls are the cap's (#269). The
  // title line is where the card drags from.
  F32 header_em = floor_f32(ui_top_font_size()*0.82f);
  // A pinned card collapses to its compact ghost row.
  B32 collapsible = interactive && card->placement == UIShell_CardPlacement_Pinned && card->pin_size;
  F32 collapse_width = collapsible ? ui_top_font_size()*1.5f : 0;
  F32 badge_width = badge.size ? Min(width*0.3f, fnt_dim_from_tag_size_string(rd_font_from_slot(RD_FontSlot_Main), header_em, 0, ui_top_tab_size(), badge).x+header_em) : 0;
  UI_Row UI_FontSize(header_em) UI_TagF("weak") RD_Font(RD_FontSlot_Main)
  {
    if(collapsible && ui_clicked(uishell_sidebar_disclosure(1, str8_lit("###card_collapse"))))
    { uishell_sidebar_ghost_set_expanded(cfg_node_from_id(rd_window_state_from_os_handle(ui_state->window)->cfg_id), str8(card->pin, card->pin_size), 0); }
    UI_PrefWidth(ui_em(1.4f, 1)) UI_TextPadding(0) UI_TextAlignment(UI_TextAlign_Center) UI_TagF("weak")
    { uishell_sidebar_card_icon_label(detail.icon, detail.entity.kind); }
    UI_PrefWidth(ui_px(Max(0.f, width-ui_top_font_size()*1.4f-badge_width-collapse_width), 1)) UI_TagF("weak")
    { if(interactive) { uishell_sidebar_card_title_handle(card, identity); } else { ui_label(identity); } }
    if(badge.size)
    {
      UI_PrefWidth(ui_px(badge_width, 1)) UI_CornerRadius(uishell_corner_small())
      {
        UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_DrawText|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder, "%S###state_badge", badge);
        ui_box_equip_display_string(box, badge);
      }
    }
  }
  if(!str8_match(identity, title, 0)) { ui_label_multiline(width, title); }
  if(card->context.size) { UI_TagF("weak") { ui_label_multiline(width, card->context); } }
  if(card->contains_current) { UI_TagF("weak") { ui_label(str8_lit("Contains current workspace")); } }
  if(detail.error.len) { ui_label_multiline(width, uishell_sidebar_string(detail.error)); }

}

internal void
uishell_sidebar_card_facts(UIShell_SidebarState *state, UIShell_HoverCard *card,
                           U64 index, WheelhouseCardInfo detail, F32 width, B32 interactive)
{
  // Omit missing facts; known-empty facts keep a label and dash. Labels and
  // observation times come from the typed fields.
  UI_Box *facts_row = 0;
  U64 fact_count = 0;
  F32 cell_width = Max(0.f, (width-12)/2);
  for(U64 f = 0; f < detail.field_count; f++)
  {
    WheelhouseDetailField field = {0}; uishell_sidebar_card_field(state, index, f, &field);
    if(field.role != WHEELHOUSE_DETAIL_FACT || !field.has_value) { continue; }
    if(fact_count%2 == 0)
    {
      UI_PrefHeight(ui_children_sum(1)) UI_ChildLayoutAxis(Axis2_X)
      { facts_row = ui_build_box_from_stringf(0, "###facts_row_%I64u", fact_count/2); }
    }
    UI_Parent(facts_row) UI_PrefWidth(ui_px(cell_width, 1))
    UI_PrefHeight(card->enriched ? ui_children_sum(1) : ui_em(1.5f, 1))
    UI_ChildLayoutAxis(card->enriched ? Axis2_Y : Axis2_X)
    UI_Transparency(field.stale && card->enriched ? 1-(1-ui_top_transparency())*0.5f : ui_top_transparency())
    {
      UI_Box *cell = ui_build_box_from_stringf(0, "###fact_%I64u", f);
      UI_Parent(cell) UI_PrefHeight(ui_em(1.5f, 1))
      {
        String8 value = field.text.len ? uishell_sidebar_string(field.text) : str8_lit("—");
        if(card->enriched)
        {
          UI_TagF("weak") UI_FontSize(ui_top_font_size()*0.85f)
          { ui_label_multiline(cell_width, uishell_sidebar_string(field.label)); }
          ui_label_multiline(cell_width, value);
          if(field.has_observation)
          {
            UI_TagF("weak") UI_FontSize(ui_top_font_size()*0.75f)
            { ui_label(uishell_sidebar_card_age(detail.now_ms, field.observed_at_ms)); }
          }
        }
        else
        {
          UI_PrefWidth(ui_em(1.4f, 1)) UI_TextPadding(0) UI_TextAlignment(UI_TextAlign_Center) UI_TagF("weak") RD_Font(RD_FontSlot_Icons) UI_TagF("%S", uishell_sidebar_card_fact_tag(field))
          { ui_label(rd_icon_kind_text_table[uishell_sidebar_card_fact_icon(field)]); }
          UI_Signal fact = {0};
          UI_PrefWidth(ui_px(Max(0.f, cell_width-ui_top_font_size()*1.4f), 1)) { fact = ui_label(value); }
          if(interactive && ui_hovering(fact)) UI_Tooltip
          {
            ui_state->tooltip_anchor_key = fact.box->key;
            ui_label(uishell_sidebar_string(field.label));
            ui_label_multiline(width, value);
          }
        }
      }
    }
    if(fact_count%2 == 0) { UI_Parent(facts_row) { ui_spacer(ui_px(12, 1)); } }
    fact_count++;
  }

}

// A related item behaves as a chip does on a row (#269): hovering it shows its
// own card beside this one (one level: not from that card), a click runs its
// primary action, and a drag lifts its card, to float or ghost it.
internal void
uishell_sidebar_card_related_signal(UIShell_SidebarState *state, UIShell_HoverCard *card,
                                    UIShell_SidebarNode related, UI_Signal sig)
{
  UIShell_HoverCard *beside = &state->cards[1];
  WheelhouseEntity entity = uishell_sidebar_card_entity(related);
  if(card != beside) { uishell_sidebar_card_hover_in(state, beside, related, sig, str8_zero(), 0, now_time_us()); }
  B32 lifting = ui_dragging(sig) && length_2f32(ui_drag_delta()) > UIShell_DragThresholdPT;
  if(lifting && !state->drag_card && !rd_drag_is_active())
  {
    // Its card beside, shown now if it wasn't, under the pointer as the
    // press left it; the card it was in steps aside as a row's does.
    if(!beside->open || !uishell_sidebar_card_entity_match(beside->subject, entity))
    {
      uishell_sidebar_card_set(beside, related, sig.box->key, str8_zero(), 0, now_time_us());
      F32 em = ui_top_font_size();
      beside->rect = r2f32p(sig.box->rect.x0, sig.box->rect.y0, sig.box->rect.x0+em*34, sig.box->rect.y0+em*8);
    }
    beside->engaged = 1;
    beside->move_origin = sub_2f32(beside->rect.p0, ui_drag_delta());
    uishell_sidebar_card_drag_from(beside, sig);
    if(card->placement == UIShell_CardPlacement_Transient && card != beside) { uishell_sidebar_card_close(card); }
  }
  if(ui_clicked(sig) && !beside->moving)
  {
    uishell_sidebar_card_queue_action(state, related, 0);
    if(card->placement == UIShell_CardPlacement_Transient) { uishell_sidebar_card_close(card); }
    if(beside->open && card != beside) { uishell_sidebar_card_close(beside); }
    rd_request_frame();
  }
}

// What doesn't act on its own (a fact, the preview, the title) focuses the
// card's entity when clicked; a hover card then closes, as after an action.
internal void
uishell_sidebar_card_body(UIShell_SidebarState *state, UIShell_HoverCard *card, UIShell_SidebarNode node, U64 index, UI_Box *body)
{
  body->flags |= UI_BoxFlag_MouseClickable;
  B32 clicked = ui_clicked(ui_signal_from_box(body)) || card->title_clicked;
  card->title_clicked = 0;
  if(clicked && index != WHEELHOUSE_NONE && !card->moving)
  {
    UIShell_SidebarIntent focus = uishell_sidebar_activate_intent(node);
    focus.entity = uishell_sidebar_card_entity_copy(ui_build_arena(), focus.entity);
    focus.key = push_str8_copy(ui_build_arena(), focus.key);
    state->card_focus = focus;
    if(card->placement == UIShell_CardPlacement_Transient) { uishell_sidebar_card_close(card); }
    rd_request_frame();
  }
}

internal void
uishell_sidebar_card_related(UIShell_SidebarState *state, UIShell_HoverCard *card,
                             U64 slot, U64 index, WheelhouseCardInfo detail, F32 width, B32 interactive)
{
  B32 related_label = 0;
  U64 relation_capacity = 0;
  for(U64 f = 0; f < detail.field_count; f++)
  {
    WheelhouseDetailField field = {0}; uishell_sidebar_card_field(state, index, f, &field);
    if(field.role == WHEELHOUSE_DETAIL_RELATION) { relation_capacity += field.relation_count; }
  }
  U64 table_capacity = 1;
  while(table_capacity < relation_capacity*2+1) { table_capacity *= 2; }
  WheelhouseEntity *seen = push_array(ui_build_arena(), WheelhouseEntity, table_capacity);
  B32 *occupied = push_array(ui_build_arena(), B32, table_capacity);
  for(U64 f = 0; f < detail.field_count; f++)
  {
    WheelhouseDetailField field = {0}; uishell_sidebar_card_field(state, index, f, &field);
    if(field.role != WHEELHOUSE_DETAIL_RELATION) { continue; }
    for(U64 r = 0; r < field.relation_count; r++)
    {
      WheelhouseCardRelation relation = {0};
      if(!uishell_sidebar_card_relation(state, index, f, r, &card->subject, 1, &relation)) { continue; }
      U64 hash = u64_hash_from_str8(uishell_sidebar_string(relation.entity.kind)) ^
        (u64_hash_from_str8(uishell_sidebar_string(relation.entity.id))*0x9e3779b97f4a7c15ull);
      U64 bucket = hash & (table_capacity-1);
      while(occupied[bucket] && !uishell_sidebar_card_entity_match(seen[bucket], relation.entity))
      { bucket = (bucket+1) & (table_capacity-1); }
      if(occupied[bucket]) { continue; }
      occupied[bucket] = 1; seen[bucket] = relation.entity;
      if(!related_label) { UI_TagF("weak") { ui_label(str8_lit("Related")); } related_label = 1; }
      UIShell_SidebarNode related = {0};
      U64 related_index = uishell_sidebar_card_find(state, relation.entity, &related);
      B32 available = related_index != WHEELHOUSE_NONE;
      if(available)
      {
        // The relation gives only its target's ID: show the target card's label.
        relation.display_text = related.label;
      }
      UI_Row
      {
        // Its target's card's icon, else its kind's.
        UI_PrefWidth(ui_em(1.5f, 1))
        { uishell_sidebar_card_icon_label(available ? related.icon : (WheelhouseText){0}, relation.entity.kind); }
        F32 badge_width = Min(width*0.3f, ui_top_font_size()*10);
        UI_PrefWidth(ui_px(Max(0.f, width-ui_top_font_size()*1.5f-badge_width), 1))
        {
          if(interactive && available)
          {
            UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_DrawText|UI_BoxFlag_Clickable|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects,
              "%S###related_%I64u_%I64u_%S_%I64u_%S_%I64u_%S", uishell_sidebar_string(relation.display_text), slot, relation.entity.provider.len, uishell_sidebar_string(relation.entity.provider), relation.entity.kind.len, uishell_sidebar_string(relation.entity.kind), relation.entity.id.len, uishell_sidebar_string(relation.entity.id));
            uishell_sidebar_card_related_signal(state, card, related, ui_signal_from_box(box));
          }
          else { UI_TagF("weak") { ui_label(uishell_sidebar_string(relation.display_text)); } }
        }
        UI_PrefWidth(ui_px(badge_width, 1)) UI_TagF("weak")
        { ui_label(available ? uishell_sidebar_card_role_text(state, related_index, WHEELHOUSE_DETAIL_STATE) : str8_lit("Unavailable")); }
      }
    }
  }
}

internal void
uishell_sidebar_card_preview(RD_WindowState *ws, U64 slot, UIShell_SidebarNode node, F32 width)
{
  CFG_ID workspace = node.state == WHEELHOUSE_LIVE ? uishell_sidebar_node_cfg(&node) : 0;
  if(workspace)
  {
    rd_workspace_preview_demand_push(ws, workspace, width);
    RD_SurfaceCacheNode *mini = rd_window_surface_node_lookup(ws, rd_workspace_preview_surface_key(workspace));
    // The frame is the picture's own, and inside what scrolls the card, which
    // is as wide as `width` and would cut it off.
    Vec2F32 area = v2f32(width, floor_f32(width*0.625f)), size = v2f32(Max(0.f, area.x-4.f), Max(0.f, area.y-4.f));
    if(mini && mini->size.x > 0 && mini->size.y > 0)
    {
      F32 aspect = (F32)mini->size.x/(F32)mini->size.y;
      size = v2f32(floor_f32(Min(size.x, size.y*aspect)), floor_f32(Min(size.y, size.x/aspect)));
    }
    UI_Box *area_box;
    UI_PrefWidth(ui_px(area.x, 1)) UI_PrefHeight(ui_px(area.y, 1))
    { area_box = ui_build_box_from_key(0, ui_key_zero()); }
    UI_Parent(area_box) UI_FixedX(floor_f32((area.x-size.x)/2)) UI_FixedY(floor_f32((area.y-size.y)/2))
    UI_PrefWidth(ui_px(size.x, 1)) UI_PrefHeight(ui_px(size.y, 1)) UI_CornerRadius(0)
    {
      UI_Box *preview_box = ui_build_box_from_stringf(UI_BoxFlag_DrawBorder, "###hover_preview_%I64u_%I64u", slot, workspace);
      if(mini)
      {
        RD_WorkspacePreviewDraw *preview = push_array(ui_build_arena(), RD_WorkspacePreviewDraw, 1);
        preview->node = mini; preview->src_uv = r2f32p(0, 0, 1, 1); preview->keep_aspect = 1;
        preview->source = rd_workspace_surface_key(workspace);
        preview->source_is_workspace = 1;
        ui_box_equip_custom_draw(preview_box, rd_workspace_preview_box_draw, preview);
      }
      else { rd_request_frame(); }
    }
  }
}

internal void uishell_sidebar_detached_finish(RD_WindowState *ws);

// The entity actions, while the cap shows, when it is too narrow to hold them
// (uishell_sidebar_card_cap).
internal size_t
uishell_sidebar_card_footer(UIShell_SidebarState *state, UIShell_HoverCard *card, U64 index, F32 width)
{
  size_t action = WHEELHOUSE_NONE;
  B32 actions = card->cap_footer && card->cap_shown;
  if(!actions) { return action; }
  ui_spacer(ui_em(0.5f, 1));
  // Labels and enabled controls come from the core. The footer packs the
  // controls into one row.
  WheelhouseCardAction controls[UIShell_HoverCardActionCount] = {0};
  size_t control_index[UIShell_HoverCardActionCount] = {0};
  U64 control_count = 0;
  for(U64 i = 0; i < ArrayCount(controls); i++)
  {
    WheelhouseCardAction control = {0};
    if(actions && uishell_sidebar_card_action(state, index, i, &control)) { control_index[control_count] = i; controls[control_count++] = control; }
  }
  if(!control_count) { return action; }
  F32 button_width = control_count ? width/control_count : width;
  UI_Row
  {
    for(U64 i = 0; i < control_count; i++)
    {
      WheelhouseCardAction control = controls[i];
      String8 intent = uishell_sidebar_string(control.intent);
      RD_IconKind icon = str8_match(intent, str8_lit("copy-url"), 0) ? RD_IconKind_FileOutline : RD_IconKind_Window;
      UI_PrefWidth(ui_px(button_width, 1)) UI_Row
      {
        UI_PrefWidth(ui_em(1.4f, 1)) UI_TextPadding(0) UI_TextAlignment(UI_TextAlign_Center) UI_TagF("weak") RD_Font(RD_FontSlot_Icons) { ui_label(rd_icon_kind_text_table[icon]); }
        UI_PrefWidth(ui_px(Max(0.f, button_width-ui_top_font_size()*1.4f), 1))
        {
          if(ui_clicked(uishell_sidebar_button(push_str8f(ui_build_arena(), "%S###card_action_%I64u_%S", uishell_sidebar_string(control.label), i, intent))))
          { action = control_index[i]; if(card->placement == UIShell_CardPlacement_Transient && !str8_match(intent, str8_lit("copy-url"), 0)) { uishell_sidebar_card_close(card); } }
        }
      }
    }
  }
  return action;
}

internal size_t
uishell_sidebar_card_content(UIShell_SidebarState *state, RD_WindowState *ws, UIShell_HoverCard *card,
                            U64 slot, UIShell_SidebarNode node, U64 index, F32 width, B32 interactive)
{
  WheelhouseCardInfo detail = {0};
  if(!uishell_sidebar_card_info(state, index, &detail)) { return WHEELHOUSE_NONE; }
  uishell_sidebar_card_header(state, card, index, detail, width, interactive);
  uishell_sidebar_card_facts(state, card, index, detail, width, interactive);
  uishell_sidebar_card_related(state, card, slot, index, detail, width, interactive);
  uishell_sidebar_card_preview(ws, slot, node, width);
  return interactive ? uishell_sidebar_card_footer(state, card, index, width) : WHEELHOUSE_NONE;
}

#include "uishell/uishell_detached_cards.c"

// The core names an action's intent; the cap shows it as a header glyph, its
// label the tooltip.
internal String8
uishell_sidebar_card_action_glyph(String8 intent)
{
  if(str8_match(intent, str8_lit("copy-url"), 0)) { return str8_lit("⧉"); }
  if(str8_match(intent, str8_lit("open-url"), 0)) { return str8_lit("↗"); }
  if(str8_match(intent, str8_lit("materialize-workspace"), 0)) { return str8_lit("+"); }
  return str8_lit("→");
}

// While its cap is out, a card and its cap draw no borders of their own: one
// outline goes round both, over them, so nothing marks the join. A border
// draws after its box's children, so no child could cover the card's. The
// outline is built first among its siblings, so it paints over them, and
// placed once the card and cap are.
internal UI_Box *
uishell_sidebar_card_outline_begin(UI_Key seed)
{
  return ui_build_box_from_key(UI_BoxFlag_DrawBorder|UI_BoxFlag_FloatingX|UI_BoxFlag_FloatingY, ui_key_from_stringf(seed, "outline"));
}

internal void
uishell_sidebar_card_outline_end(UI_Box *outline, Rng2F32 rect, Vec2F32 origin, F32 radius)
{
  outline->fixed_position = sub_2f32(rect.p0, origin);
  outline->fixed_size = dim_2f32(rect);
  outline->pref_size[Axis2_X] = ui_px(dim_2f32(rect).x, 1);
  outline->pref_size[Axis2_Y] = ui_px(dim_2f32(rect).y, 1);
  for(U64 i = 0; i < Corner_COUNT; i++) { outline->corner_radii[i] = radius; }
}

// The cap (#269): a strip the card's width and style, joined to `rect`'s top
// edge, or its bottom edge when `bounds` has no room above. It holds
// everything you can act on: the entity's actions (those that don't fit go
// in a ⋯ menu, or with no room even for that, to the footer), ⓘ, Pin on a
// hover or floating card, ⤡ back to the row on a card expanded under it, and
// ×. Built at `origin` in its parent's space with the card's corner `radius`,
// it overlays what's beyond the card, so nothing reflows. It slides out from
// the card as `reveal` goes from 0 to 1, and takes the pointer only while
// `live`. Its background drags the card, whatever its placement (#339), as
// the title line does. Returns the action clicked.
internal F32
uishell_sidebar_card_cap_height(void)
{
  return floor_f32(ui_top_font_size()*2.f);
}

internal B32
uishell_sidebar_card_cap_below(Rng2F32 rect, Rng2F32 bounds)
{
  // Above when it fits; otherwise whichever side has more room.
  F32 height = uishell_sidebar_card_cap_height(), above = rect.y0-bounds.y0, below = bounds.y1-rect.y1;
  return above < height && below > above;
}

internal size_t
uishell_sidebar_card_cap(UIShell_SidebarState *state, UIShell_HoverCard *card, U64 index,
                         Rng2F32 rect, Rng2F32 bounds, Vec2F32 origin, F32 radius, F32 reveal, B32 live)
{
  size_t action = WHEELHOUSE_NONE;
  F32 em = ui_top_font_size(), height = uishell_sidebar_card_cap_height(), width = dim_2f32(rect).x;
  F32 shown_height = Max(1.f, round_f32(height*Clamp(0.f, reveal, 1.f)));
  card->cap_below = uishell_sidebar_card_cap_below(rect, bounds);
  // A pixel of overlap leaves no gap at the join.
  F32 y = card->cap_below ? rect.y1-1 : rect.y0-shown_height+1;
  card->cap.rect = r2f32p(rect.x0, y, rect.x1, y+shown_height);
  WheelhouseCardAction controls[UIShell_HoverCardActionCount] = {0};
  size_t control_index[UIShell_HoverCardActionCount] = {0};
  U64 control_count = 0;
  for(U64 i = 0; index != WHEELHOUSE_NONE && i < ArrayCount(controls); i++)
  {
    WheelhouseCardAction control = {0};
    if(uishell_sidebar_card_action(state, index, i, &control)) { control_index[control_count] = i; controls[control_count++] = control; }
  }
  B32 pin = card->placement == UIShell_CardPlacement_Transient || card->placement == UIShell_CardPlacement_Float;
  B32 back = card->placement == UIShell_CardPlacement_Inline;
  F32 slot = Max((F32)UIShell_ControlMinimumPT, floor_f32(em*1.7f));
  U64 fixed = (index != WHEELHOUSE_NONE) + pin + 1, room = (U64)Max(0.f, floor_f32((width-8.f)/slot));
  U64 shown = control_count, folded = 0;
  if(fixed+control_count > room)
  {
    B32 more = control_count && fixed+1 <= room;
    shown = more ? Min(control_count, room-fixed-1) : 0;
    folded = more ? control_count-shown : 0;
  }
  card->cap_footer = shown+folded < control_count;
  // The opening shows as much of the cap as has slid out; its far edge leads.
  UI_Box *opening, *cap;
  UI_FixedX(rect.x0-origin.x) UI_FixedY(y-origin.y) UI_PrefWidth(ui_px(width, 1)) UI_PrefHeight(ui_px(shown_height, 1))
  UI_Flags(live ? 0 : UI_BoxFlag_IgnoreInteraction)
  { opening = ui_build_box_from_stringf(UI_BoxFlag_Clip, "###card_cap_%p", card); }
  UI_Parent(opening) UI_Flags(live ? 0 : UI_BoxFlag_IgnoreInteraction)
  UI_FixedX(0) UI_FixedY(card->cap_below ? shown_height-height : 0) UI_PrefWidth(ui_px(width, 1)) UI_PrefHeight(ui_px(height, 1))
  UI_ChildLayoutAxis(Axis2_X)
  UI_CornerRadius00(card->cap_below ? 0 : radius) UI_CornerRadius10(card->cap_below ? 0 : radius)
  UI_CornerRadius01(card->cap_below ? radius : 0) UI_CornerRadius11(card->cap_below ? radius : 0)
  { cap = ui_build_box_from_stringf(UI_BoxFlag_DrawBackground|UI_BoxFlag_Clip, "###strip"); }
  card->cap.key = opening->key;
  card->cap_shown = live;
  card->cap_drawn = 1;
  UI_Key menu_key = ui_key_from_stringf(cap->key, "more");
  UI_Parent(cap) UI_PrefHeight(ui_px(height, 1)) RD_Font(RD_FontSlot_Main) UI_CornerRadius(0)
  UI_Flags(live ? 0 : UI_BoxFlag_IgnoreInteraction)
  {
    ui_spacer(ui_pct(1, 0));
    for(U64 i = 0; i < shown; i++)
    {
      String8 intent = uishell_sidebar_string(controls[i].intent);
      UI_Signal sig = uishell_sidebar_header_button(uishell_sidebar_card_action_glyph(intent),
        push_str8f(ui_build_arena(), "card_action_%I64u_%S", i, intent), 0, 1, uishell_sidebar_string(controls[i].label), str8_zero());
      if(ui_clicked(sig)) { action = control_index[i]; }
    }
    // The card's own menu, which keeps it open, exists only while some fold.
    card->menu = folded ? menu_key : ui_key_zero();
    if(folded)
    {
      UI_Signal more = uishell_sidebar_header_button(str8_lit("⋯"), str8_lit("card_more"), ui_ctx_menu_is_open(menu_key), 1,
        str8_lit("More actions"), str8_zero());
      if(ui_clicked(more)) { ui_ctx_menu_open(menu_key, more.box->key, v2f32(0, dim_2f32(more.box->rect).y)); }
    }
    if(index != WHEELHOUSE_NONE &&
       ui_clicked(uishell_sidebar_header_button(str8_lit("ⓘ"), str8_lit("card_details"), card->enriched, 1,
         card->enriched ? str8_lit("Hide details") : str8_lit("Show details"), str8_zero())))
    { card->enriched = !card->enriched; rd_request_frame(); }
    if(pin) { uishell_sidebar_card_pin_control(card); }
    if(ui_clicked(uishell_sidebar_header_button(back ? str8_lit("⤡") : str8_lit("×"), back ? str8_lit("card_back_to_row") : str8_lit("card_close"),
         0, 1, back ? str8_lit("Back to row") : str8_lit("Close"), str8_zero())))
    { uishell_sidebar_card_close(card); rd_request_frame(); }
    ui_spacer(ui_px(4, 1));
  }
  UI_CtxMenu(menu_key) UI_PrefWidth(ui_em(12.f, 1)) UI_PrefHeight(ui_em(1.8f, 1)) RD_Font(RD_FontSlot_Main)
  {
    for(U64 i = shown; i < shown+folded; i++)
    {
      String8 intent = uishell_sidebar_string(controls[i].intent);
      if(ui_clicked(uishell_sidebar_button(push_str8f(ui_build_arena(), "%S###card_more_%I64u_%S", uishell_sidebar_string(controls[i].label), i, intent))))
      { action = control_index[i]; ui_ctx_menu_close(); }
    }
  }
  // An action other than copying is done with a hover card, as a click is.
  if(action != WHEELHOUSE_NONE && card->placement == UIShell_CardPlacement_Transient)
  {
    for(U64 i = 0; i < control_count; i++)
    {
      if(control_index[i] == action && !str8_match(uishell_sidebar_string(controls[i].intent), str8_lit("copy-url"), 0))
      { uishell_sidebar_card_close(card); }
    }
  }
  // Its background takes clicks, so they never reach what it covers.
  cap->flags |= UI_BoxFlag_MouseClickable;
  UI_Signal sig = ui_signal_from_box(cap);
  uishell_sidebar_card_drag_from(card, sig);
  return action;
}

// How far in from a card's side its rounded corner starts, `y` rows from its
// top or bottom.
internal F32
uishell_card_corner_inset(F32 radius, F32 y)
{
  F32 up = radius-(y+0.5f);
  return up <= 0 ? 0 : ceil_f32(radius-sqrt_f32(radius*radius-up*up));
}

// The shadow a lifted card casts, drawn only outside the card: round its
// corners too, where the card's rounding leaves the square's own corner bare.
internal void
uishell_card_lift_draw_clipped(Rng2F32 clip, Rng2F32 shadow, F32 radius, Vec4F32 color)
{
  // A clip is in the target's pixels: a popup's drawing is offset to it, and a
  // picture's is scaled too.
  Mat3x3F32 xform = dr_top_xform2d();
  clip = r2f32p(clip.x0*xform.v[0][0] + xform.v[2][0], clip.y0*xform.v[1][1] + xform.v[2][1],
                clip.x1*xform.v[0][0] + xform.v[2][0], clip.y1*xform.v[1][1] + xform.v[2][1]);
  Rng2F32 top = dr_top_clip();
  if(top.x1 != 0 || top.y1 != 0) { clip = intersect_2f32(clip, top); }
  if(clip.x1 <= clip.x0 || clip.y1 <= clip.y0) { return; }
  DR_ClipScope(clip) { dr_rect(shadow, color, radius, 0, 8.f); }
}

// The rect a lift's shadow is cast from, and its corners as that card's are drawn.
internal Rng2F32
uishell_card_lift_card(UI_Box *lift, F32 *radius_out)
{
  Rng2F32 card = pad_2f32(shift_2f32(lift->rect, v2f32(-4, -4)), -8);
  *radius_out = ui_corner_radius_fit(card, lift->corner_radii[Corner_00]*rd_setting_f32_from_name(str8_lit("rounded_corner_amount")));
  return card;
}

internal UI_BOX_CUSTOM_DRAW(uishell_card_lift_draw)
{
  Vec4F32 color = *(Vec4F32 *)user_data;
  F32 radius = 0;
  Rng2F32 shadow = box->rect, card = uishell_card_lift_card(box, &radius);
  uishell_card_lift_draw_clipped(r2f32p(shadow.x0, shadow.y0, shadow.x1, card.y0), shadow, radius, color);
  uishell_card_lift_draw_clipped(r2f32p(shadow.x0, card.y1, shadow.x1, shadow.y1), shadow, radius, color);
  uishell_card_lift_draw_clipped(r2f32p(shadow.x0, card.y0, card.x0, card.y1), shadow, radius, color);
  uishell_card_lift_draw_clipped(r2f32p(card.x1, card.y0, shadow.x1, card.y1), shadow, radius, color);
  // Rows of one inset are drawn together.
  F32 rows = Min(ceil_f32(radius), floor_f32(dim_2f32(card).y/2));
  for(F32 y = 0; y < rows;)
  {
    F32 inset = uishell_card_corner_inset(radius, y), y1 = y+1;
    for(; y1 < rows && uishell_card_corner_inset(radius, y1) == inset; y1 += 1) {}
    uishell_card_lift_draw_clipped(r2f32p(card.x0, card.y0+y, card.x0+inset, card.y0+y1), shadow, radius, color);
    uishell_card_lift_draw_clipped(r2f32p(card.x1-inset, card.y0+y, card.x1, card.y0+y1), shadow, radius, color);
    uishell_card_lift_draw_clipped(r2f32p(card.x0, card.y1-y1, card.x0+inset, card.y1-y), shadow, radius, color);
    uishell_card_lift_draw_clipped(r2f32p(card.x1-inset, card.y1-y1, card.x1, card.y1-y), shadow, radius, color);
    y = y1;
  }
}

// Lifts a card above what it overlaps (#269): a shadow cast from `rect`, the
// card with its cap, drawn only outside it, so it reads through neither a
// translucent card nor the docked card it lifts.
internal UI_Box *
uishell_sidebar_card_lift(UI_Key seed, Rng2F32 rect, F32 radius)
{
  if(dim_2f32(rect).x <= 0 || dim_2f32(rect).y <= 0 || !rd_setting_b32_from_name(str8_lit("drop_shadows"))) { return &ui_nil_box; }
  Rng2F32 shadow = shift_2f32(pad_2f32(rect, 8), v2f32(4, 4));
  Vec2F32 origin = ui_state->root->fixed_position;
  Vec4F32 *color = push_array(ui_build_arena(), Vec4F32, 1);
  *color = ui_color_from_name(str8_lit("drop_shadow"));
  UI_Box *lift;
  UI_Parent(ui_state->root) UI_FixedX(shadow.x0-origin.x) UI_FixedY(shadow.y0-origin.y) UI_CornerRadius(radius)
  UI_PrefWidth(ui_px(dim_2f32(shadow).x, 1)) UI_PrefHeight(ui_px(dim_2f32(shadow).y, 1))
  { lift = ui_build_box_from_key(0, ui_key_from_stringf(seed, "lift")); }
  ui_box_equip_custom_draw(lift, uishell_card_lift_draw, color);
  return lift;
}

// Leave the source row clear for horizontal scanning in Near placement. The
// 16pt gap exceeds the corridor's 12pt edge padding, so sideways motion along
// the row does not accidentally enter the diagonal corridor.
internal F32
uishell_sidebar_card_target_y(UIShell_HoverCard *card, F32 height, Rng2F32 window, B32 near_placement)
{
  F32 y = card->source_rect.y0;
  if(near_placement)
  {
    y = card->source_rect.y1+UIShell_HoverCardNearGapPT;
    if(y+height > window.y1-10) { y = card->source_rect.y0-height-UIShell_HoverCardNearGapPT; }
  }
  return Clamp(window.y0+10, y, window.y1-height-10);
}

internal void uishell_sidebar_row_lift(UIShell_SidebarState *state);

internal void
uishell_sidebar_cards_ui_at(RD_WindowState *ws, U64 now, B32 window_focused, B32 sidebar_visible)
{
  UIShell_SidebarState *state = ws->sidebar;
  if(!state) { return; }
  // Built first, so it paints over the cards and the Views.
  uishell_sidebar_row_lift(state);
  // Abandon unconsumed previous-frame intent before rendering any cards.
  // Pinned and inline Views render later; all current intent is dispatched
  // together after the window's Views finish, before the build arena advances.
  state->card_has_action = 0;
  state->card_action_target = (WheelhouseEntity){0};
  state->card_action_intent = str8_zero();
  state->card_focus = (UIShell_SidebarIntent){0};
  Rng2F32 window = wm_client_rect_from_window(ws->os);
  Vec2F32 mouse = ui_state->mouse;
  MemoryZeroArray(ui_state->hover_card_keys);
  MemoryZeroArray(ui_state->hover_card_rects);
  // Masks live in window-owned cards, not the per-build arena. Retain them
  // until this point so earlier tree controls respect last frame's floats.
  // Rebuild the entire list every frame, including frames with no floats.
  ui_state->hover_card_extra = 0;
  if(!sidebar_visible)
  {
    B32 has_float = 0;
    for(UIShell_HoverCard *c = state->detached; c; c = c->next)
    { has_float |= c->open && (c->placement == UIShell_CardPlacement_Float || c->moving); }
    if(!has_float) { state->card_escape_down = 0; }
    // Hidden sources dismiss transient cards; floats remain independently visible.
    // Close before constructing controls, including the source-less second card.
    for(U64 i = 0; i < ArrayCount(state->cards); i++) { uishell_sidebar_card_close(&state->cards[i]); }
  }
  B32 outside = uishell_hover_cards_outside || rd_setting_b32_from_name(str8_lit("hover_cards_outside_sidebar"));
  if(!window_focused) { state->card_escape_down = 0; }
  // Docked cards (pinned, or expanded under their row) build later, in their
  // Views. Their caps build here from the last build's bounds, so they paint
  // over the sidebar. Entering a card's title line slides its cap out, past
  // its section if need be, and lifts the card; it stays while the card or
  // cap has the pointer (#269).
  for(UIShell_HoverCard *c = state->detached; c; c = c->next)
  {
    // A dragged card is built with the floating ones, cap and all.
    if(c->placement == UIShell_CardPlacement_Float || c->moving) { continue; }
    B32 had_cap = c->cap_shown;
    c->cap_shown = c->cap_drawn = 0;
    UI_Key reveal_key = ui_key_from_stringf(ui_key_zero(), "card_cap_reveal_%p", c);
    UI_Box *box = ui_box_from_key(c->mask.key);
    B32 eligible = c->open && sidebar_visible && !state->drag_card && !state->row_drag_key.size &&
      !ui_box_is_nil(box) && box->last_touched_build_index+1 >= ui_state->build_index;
    Rng2F32 visible = {0};
    if(eligible)
    {
      Rng2F32 clip = window;
      for(UI_Box *p = box->parent; !ui_box_is_nil(p); p = p->parent)
      { if(p->flags & UI_BoxFlag_Clip) { clip = intersect_2f32(clip, p->rect); } }
      visible = intersect_2f32(box->rect, clip);
      eligible = dim_2f32(visible).x > 0 && dim_2f32(visible).y > 0;
    }
    B32 over = 0;
    if(eligible)
    {
      Rng2F32 title = r2f32p(visible.x0, visible.y0, visible.x1, Min(visible.y1, visible.y0+ui_top_font_size()*2.f));
      over = ui_pointed_at(box) && contains_2f32(had_cap ? visible : title, mouse);
      UI_Box *cap = ui_box_from_key(c->cap.key);
      over |= had_cap && ui_engaged(cap);
      over |= !ui_key_match(c->menu, ui_key_zero()) && ui_ctx_menu_is_open(c->menu);
      // Not while a card above it has the pointer.
      for(U64 i = 0; i < ArrayCount(state->cards); i++)
      { if(state->cards[i].open && contains_2f32(uishell_sidebar_card_hit_rect(&state->cards[i]), mouse)) { over = 0; } }
      for(UIShell_HoverCard *f = state->detached; f; f = f->next)
      { if(f->open && f->placement == UIShell_CardPlacement_Float && contains_2f32(uishell_sidebar_card_hit_rect(f), mouse)) { over = 0; } }
    }
    F32 reveal = ui_anim(reveal_key, (F32)over, .initial = 0, .rate = rd_state->menu_animation_rate, .epsilon = 0.01f, .reset = !eligible);
    if(!eligible || reveal <= 0) { continue; }
    if(reveal < 1) { rd_request_frame(); }
    UIShell_SidebarNode node = {0};
    U64 index = uishell_sidebar_card_find(state, c->subject, &node);
    size_t action = WHEELHOUSE_NONE;
    UI_Box *outline;
    UI_Parent(ui_state->root) { outline = uishell_sidebar_card_outline_begin(c->mask.key); }
    UI_Parent(ui_state->root)
    UI_BackgroundColor(mix_4f32(ui_color_from_name(str8_lit("background")), ui_color_from_name(str8_lit("text")), .025f))
    { action = uishell_sidebar_card_cap(state, c, index, visible, window, ui_state->root->fixed_position, 5.f, reveal, over); }
    uishell_sidebar_card_outline_end(outline, union_2f32(visible, c->cap.rect), ui_state->root->fixed_position, 5.f);
    uishell_sidebar_card_lift(c->cap.key, union_2f32(visible, c->cap.rect), 5.f);
    // The cap takes the pointer from what it covers.
    if(c->cap_shown) { c->cap.next = ui_state->hover_card_extra; ui_state->hover_card_extra = &c->cap; }
    if(action != WHEELHOUSE_NONE) { uishell_sidebar_card_queue_action(state, node, action); rd_request_frame(); }
  }
  U64 card_count = ArrayCount(state->cards);
  U64 open_count = 0;
  for(U64 i = 0; i < ArrayCount(state->cards); i++) { open_count += !!state->cards[i].open; }
  for(UIShell_HoverCard *c = state->detached; c; c = c->next)
  { if(c->open && (c->placement == UIShell_CardPlacement_Float || c->moving)) { card_count++; open_count++; } }
  // Cards in popup windows may go anywhere on the screen. Each takes a popup
  // of the window's pool, which keeps one for a menu and one for a tooltip;
  // with more cards open than it holds, they all stay in the window.
  B32 in_popups = (ui_state->popup_bounds.x1 > ui_state->popup_bounds.x0 && open_count <= ArrayCount(ws->popups)-2);
  if(in_popups) { window = ui_state->popup_bounds; }
  UIShell_HoverCard **cards = push_array(ui_build_arena(), UIShell_HoverCard *, card_count);
  for(U64 i = 0; i < ArrayCount(state->cards); i++) { cards[i] = &state->cards[i]; }
  U64 detached_slot = card_count;
  for(UIShell_HoverCard *c = state->detached; c; c = c->next)
  {
    if(!c->open || (c->placement != UIShell_CardPlacement_Float && !c->moving)) { continue; }
    cards[--detached_slot] = c;
    c->mask.key = ui_key_from_stringf(ui_key_zero(), "###detached_card_%p", c);
    c->mask.rect = uishell_sidebar_card_hit_rect(c);
    c->mask.next = 0;
    if(!c->moving)
    {
      UI_HoverCardMask **tail = &ui_state->hover_card_extra;
      while(*tail) { tail = &(*tail)->next; }
      *tail = &c->mask;
    }
  }
  // Seed both previous-frame bounds before building the lower card's controls.
  // Raw WM routing also uses these bounds; each layout refreshes its own mask.
  for(U64 slot = 0; slot < ArrayCount(state->cards); slot++)
  {
    if(state->cards[slot].open && (!ui_any_ctx_menu_is_open() || ui_ctx_menu_is_open(state->cards[slot].menu)))
    {
      ui_state->hover_card_keys[slot] = ui_key_from_stringf(ui_key_zero(), "###sidebar_card_%I64u", slot);
      ui_state->hover_card_rects[slot] = uishell_sidebar_card_hit_rect(&state->cards[slot]);
    }
  }
  // The renderer traverses siblings in reverse. Build the separate card first
  // so it paints last and shares the topmost ownership used by input routing.
  for(U64 slot = card_count; slot-- > 0;)
  {
    UIShell_HoverCard *card = cards[slot];
    if(card->moving && state->drag_card == card)
    {
      Vec2F32 size = dim_2f32(card->rect), position = add_2f32(card->move_origin, ui_drag_delta());
      card->rect = r2f32(position, add_2f32(position, size));
      card->popup_offset = v2f32(0, 0);
      rd_request_frame();
    }
    B32 floating = card->placement == UIShell_CardPlacement_Float || card->moving;
    UI_Box *dismissed = ui_box_from_key(card->dismissed);
    if(ui_box_is_nil(dismissed) || !contains_2f32(dismissed->rect, mouse)) { card->dismissed = ui_key_zero(); }
    if(!card->source_seen && !card->open) { card->candidate = (WheelhouseEntity){0}; }
    card->source_seen = 0;
    // Slots are reused: a card opening here starts with its cap in.
    UI_Key reveal_key = ui_key_from_stringf(ui_key_zero(), "card_cap_reveal_%p", card);
    if(!card->open) { ui_anim(reveal_key, 0, .initial = 0, .reset = 1); continue; }
    // Another menu dismisses the card; its own (the Pin menu) keeps it.
    B32 other_menu = ui_any_ctx_menu_is_open() && !ui_ctx_menu_is_open(card->menu);
    if(!floating && other_menu)
    { uishell_sidebar_card_close(card); continue; }
    UIShell_SidebarNode node = {0};
    U64 index = uishell_sidebar_card_find(state, card->subject, &node);
    if(index == WHEELHOUSE_NONE && !floating) { uishell_sidebar_card_close(card); continue; }
    if(!floating && !card->moving && !ui_key_match(card->source, ui_key_zero()))
    {
      UI_Box *source = ui_box_from_key(card->source);
      if(ui_box_is_nil(source) || source->last_touched_build_index+1 < ui_state->build_index)
      { uishell_sidebar_card_close(card); continue; }
      card->source_rect = source->rect;
      for(UI_Box *p = source->parent; !ui_box_is_nil(p); p = p->parent)
      { if(p->flags & UI_BoxFlag_Clip) { card->source_rect = intersect_2f32(card->source_rect, p->rect); } }
      if(dim_2f32(card->source_rect).x <= 0 || dim_2f32(card->source_rect).y <= 0)
      { uishell_sidebar_card_close(card); continue; }
    }
    uishell_sidebar_card_tick(card, mouse, now);
    card->cap_shown = card->cap_drawn = 0;
    if(!card->open) { continue; }
    if(card->left_at && card->placement == UIShell_CardPlacement_Transient) { rd_request_frame_at(card->left_at + UIShell_HoverCardLeaveDelayUS); }
    UI_Key key = slot >= ArrayCount(state->cards) ? card->mask.key : ui_key_from_stringf(ui_key_zero(), "###sidebar_card_%I64u", slot);
    Vec2F32 popup_offset = in_popups ? ui_popup_offset(key, WM_PopupLayer_Card) : v2f32(0, 0);
    UI_Key content_key = ui_key_from_stringf(key, "content");
    UI_Box *old_content = ui_box_from_key(content_key);
    F32 em = ui_top_font_size(), width = Min(floating ? dim_2f32(card->rect).x : em*34, dim_2f32(window).x-20);
    F32 content_height = ui_box_is_nil(old_content) ? em*(6+node.detail_count*1.6f) : old_content->fixed_size.y;
    F32 height = Clamp(em*4, card->moving ? dim_2f32(card->rect).y : content_height+16, dim_2f32(window).y-20);
    // Near starts just left of where the pointer was when the card opened, so
    // the card sits under it whichever box (label, icon, chip, ghost row) was
    // hovered; Outside starts beyond the sidebar's edge.
    // A tool strip item's card opens beside the strip, level with the item.
    B32 beside = slot || contains_2f32(state->strip_rect, center_2f32(card->source_rect));
    F32 x = outside ? state->rect.x1+8 : card->anchor_x-UIShell_HoverCardNearGapPT;
    if(beside) { x = card->source_rect.x1+8; }
    Vec2F32 target = v2f32(Clamp(window.x0+10, x, window.x1-width-10),
                          uishell_sidebar_card_target_y(card, height, window, !outside && !beside));
    F32 t = Clamp(0.f, (F32)(now-card->changed_at)/UIShell_HoverCardTransitionUS, 1.f), glide = 1-(1-t)*(1-t)*(1-t);
    if(!card->previous.id.len) { card->glide_from = target; }
    Vec2F32 pos = floating || card->moving ? sub_2f32(card->rect.p0, card->popup_offset) : mix_2f32(card->glide_from, target, glide);
    if(floating && !card->moving)
    { pos.x = Clamp(window.x0+10, pos.x, window.x1-width-10); pos.y = Clamp(window.y0+10, pos.y, window.y1-height-10); }
    pos = add_2f32(pos, popup_offset);
    card->popup_offset = popup_offset;
    card->rect = r2f32p(pos.x, pos.y, pos.x+width, pos.y+height);
    if(slot >= ArrayCount(state->cards)) { card->mask.rect = card->rect; }
    else { ui_state->hover_card_keys[slot] = card->moving ? ui_key_zero() : key; ui_state->hover_card_rects[slot] = card->rect; }
    card->last_mouse = mouse;
    size_t action = WHEELHOUSE_NONE, cap_action = WHEELHOUSE_NONE;
    UI_Box *outline = &ui_nil_box;
    // A floating card always shows its cap; a hover card once the pointer
    // has moved into it, sliding it out (#269). Its edge is square where the
    // cap joins, and the card casts one shadow with it.
    // A dragged card keeps its cap, inert until it lands.
    B32 out = floating || card->engaged, live = out && !card->moving;
    F32 reveal = ui_anim(reveal_key, (F32)out, .initial = 0, .rate = rd_state->menu_animation_rate, .epsilon = 0.01f);
    if(reveal > 0 && reveal < 1) { rd_request_frame(); }
    B32 cap = reveal > 0;
    B32 cap_below = cap && uishell_sidebar_card_cap_below(card->rect, window);
    F32 radius = uishell_corner_group(), top = cap && !cap_below ? 0 : radius, bottom = cap_below ? 0 : radius;
    UI_Parent(ui_state->root) UI_TagF("floating")
    UI_CornerRadius(radius)
    {
      UI_Box *root;
      UI_Rect(card->rect) UI_CornerRadius00(top) UI_CornerRadius10(top) UI_CornerRadius01(bottom) UI_CornerRadius11(bottom)
      { root = ui_build_box_from_key((cap ? 0 : UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawDropShadow)|UI_BoxFlag_DrawBackground|
          UI_BoxFlag_DrawBackgroundBlur|UI_BoxFlag_DefaultFocusNavY|
          UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, key); }
      // A hover card is the sidebar's, while the pointer keeps it; only a
      // Detached Card is placed. One in a popup is laid out in its window's
      // coordinates, where the popup shows it, so it is placed alike.
      if(slot >= ArrayCount(state->cards)) { uishell_placement_annotate_card(root, ws, card->source_key, 0); }
      if(cap) UI_Parent(root) { outline = uishell_sidebar_card_outline_begin(key); }
      if(cap) UI_Parent(root)
      { cap_action = uishell_sidebar_card_cap(state, card, index, card->rect, window, card->rect.p0, radius, reveal, live); }
      // What is behind the header is blurred too.
      if(cap) { ui_box_from_key(card->cap.key)->first->flags |= UI_BoxFlag_DrawBackgroundBlur; }
      UI_ScrollRegionParams params = ui_scroll_region_params(r2f32p(8, 8, width-8, height-8), UI_ScrollAxisPolicy_Off, UI_ScrollAxisPolicy_Auto);
      params.content_dim_px = v2f32(width-16, content_height);
      UI_ScrollRegion region = ui_scroll_region_layout(params);
      UI_ScrollRegionAxis axes[Axis2_COUNT] = {0};
      axes[Axis2_Y] = (UI_ScrollRegionAxis){ui_scroll_pt((S64)card->scroll, 0), r1s64(0, Max(0, (S64)(content_height-dim_2f32(region.viewport).y))), (S64)dim_2f32(region.viewport).y};
      UI_Parent(root)
      {
        UI_ScrollRegionSignal scroll = ui_scroll_region_build(root, ui_key_from_stringf(key, "scroll"), &region, axes, UI_BoxFlag_Scroll|UI_BoxFlag_ScrollPrecise);
        F32 content_width = dim_2f32(region.viewport).x;
        card->scroll = (F32)scroll.position.y.idx;
        UI_Box *content;
        UI_Parent(scroll.content_box) UI_PrefWidth(ui_px(content_width, 1))
        UI_PrefHeight(ui_children_sum(1)) UI_ChildLayoutAxis(Axis2_Y)
        {
          UI_FixedX(0) UI_FixedY(-card->scroll) { content = ui_build_box_from_key(0, content_key); }
          UI_Parent(content) UI_PrefWidth(ui_px(content_width, 1)) UI_PrefHeight(ui_em(1.6f, 1))
          UI_TextAlignment(UI_TextAlign_Left) UI_Transparency(card->previous.id.len ? 1-t : 0)
          { action = uishell_sidebar_detached_content(state, ws, card, slot, node, index, content_width, card->engaged); }
        }
        if(t < 1 && card->previous.id.len)
        {
          UIShell_SidebarNode previous = {0}; U64 previous_index = uishell_sidebar_card_find(state, card->previous, &previous);
          if(previous_index != WHEELHOUSE_NONE)
          {
            UI_Parent(scroll.content_box) UI_PrefWidth(ui_px(content_width, 1)) UI_PrefHeight(ui_children_sum(1))
            UI_ChildLayoutAxis(Axis2_Y) UI_Transparency(t) UI_Flags(UI_BoxFlag_IgnoreInteraction)
            {
              UI_Box *outgoing;
              UI_FixedX(0) UI_FixedY(-card->scroll) { outgoing = ui_build_box_from_stringf(0, "###outgoing_%I64u", slot); }
              UI_Parent(outgoing) UI_PrefHeight(ui_em(1.6f, 1)) UI_TextAlignment(UI_TextAlign_Left)
              // Keep the visible outgoing preview live for the 100ms fade;
              // demand merges by workspace ID and expires with its frame index.
              { uishell_sidebar_card_content(state, ws, card, slot+2, previous, previous_index, content_width, 0); }
            }
          }
          rd_request_frame();
        }
        ui_layout_root(content, Axis2_X); ui_layout_root(content, Axis2_Y);
        F32 measured_height = Clamp(em*4, content->fixed_size.y+16, dim_2f32(window).y-20);
        if(!card->moving && abs_f32(measured_height-height) > 0.5f)
        {
          height = measured_height;
          target.y = uishell_sidebar_card_target_y(card, height, window, !outside && slot == 0);
          if(!card->previous.id.len) { card->glide_from = target; }
          pos = floating || card->moving ? card->rect.p0 : add_2f32(mix_2f32(card->glide_from, target, glide), popup_offset);
          root->fixed_position = pos; root->fixed_size.y = height;
          scroll.content_box->fixed_size.y = height-16;
          card->rect = r2f32p(pos.x, pos.y, pos.x+width, pos.y+height);
          // The cap follows the measured card: it sits in the root's space.
          UI_Box *cap_box = ui_box_from_key(card->cap.key);
          if(card->cap_shown && !ui_box_is_nil(cap_box) && cap_box->parent == root)
          {
            F32 y = card->cap_below ? height-1 : cap_box->fixed_position.y;
            cap_box->fixed_position.y = y;
            card->cap.rect = r2f32p(card->rect.x0, card->rect.y0+y, card->rect.x1, card->rect.y0+y+dim_2f32(card->cap.rect).y);
          }
          rd_request_frame(); // Update scroll thumb geometry with the measured extent.
        }
        UI_Signal wheel = ui_signal_from_box(scroll.content_box);
        card->scroll = Clamp(0.f, card->scroll+wheel.scroll.y*em*2, (F32)axes[Axis2_Y].range.max);
        // Take background clicks after child buttons, so a card never opens
        // the sidebar row or sends a mouse press to the terminal underneath.
        uishell_sidebar_card_body(state, card, node, index, root);
      }
    }
    if(action == WHEELHOUSE_NONE) { action = cap_action; }
    UI_Box *lift = &ui_nil_box;
    if(cap)
    {
      uishell_sidebar_card_outline_end(outline, union_2f32(card->rect, card->cap.rect), card->rect.p0, radius);
      lift = uishell_sidebar_card_lift(key, union_2f32(card->rect, card->cap.rect), radius);
    }
    // The card, its outline and its shadow share a popup.
    if(in_popups)
    {
      Rng2F32 extent = cap ? union_2f32(card->rect, card->cap.rect) : card->rect;
      ui_popup_part(key, WM_PopupLayer_Card, ui_box_from_key(key), extent);
      if(cap)
      {
        ui_popup_part(key, WM_PopupLayer_Card, outline, extent);
        if(!ui_box_is_nil(lift)) { ui_popup_part(key, WM_PopupLayer_Card, lift, extent); }
      }
    }
    // Its masks cover the card and its cap, which is the root's child.
    if(slot >= ArrayCount(state->cards)) { card->mask.rect = uishell_sidebar_card_hit_rect(card); }
    else if(!card->moving) { ui_state->hover_card_rects[slot] = uishell_sidebar_card_hit_rect(card); }
    if(card->moving)
    {
      if(slot < ArrayCount(state->cards)) { ui_state->hover_card_keys[slot] = ui_key_zero(); }
      else
      {
        for(UI_HoverCardMask **m = &ui_state->hover_card_extra; *m; m = &(*m)->next)
        { if(*m == &card->mask) { *m = card->mask.next; break; } }
      }
    }
    if(card->moving && uishell_sidebar_card_drag_target(ws, card, mouse) == UIShell_CardPlacement_Inline)
    {
      UI_Box *source = ui_box_from_key(card->source);
      if(!ui_box_is_nil(source)) UI_Parent(ui_state->root) UI_TagF("drop_site")
      UI_Rect(source->rect) UI_CornerRadius(ui_top_font_size()*2.f)
      { ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder, ui_key_zero()); }
    }
    if(action != WHEELHOUSE_NONE) { uishell_sidebar_card_queue_action(state, node, action); rd_request_frame(); }
  }
  uishell_sidebar_detached_finish(ws);
}

// Call once after all window Views have built. Resolve semantic intent against
// the refreshed cards while its retained identity still lives in this build.
internal void
uishell_sidebar_cards_dispatch(RD_WindowState *ws)
{
  UIShell_SidebarState *state = ws->sidebar;
  if(!state) { return; }
  uishell_sidebar_section_drop_apply(ws);
  uishell_sidebar_drag_finish(ws);
  UIShell_SidebarIntent pending = uishell_sidebar_card_take_action(state);
  if(!pending.some) { pending = state->card_focus; }
  state->card_focus = (UIShell_SidebarIntent){0};
  if(pending.some && state->core)
  {
    Temp scratch = scratch_begin(0, 0);
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, cfg_node_from_id(ws->cfg_id));
    char *error = 0;
    B32 ok = uishell_sidebar_intend(state, pending, &error);
    if(uishell_sidebar_result(state, ok, error))
    { uishell_sidebar_effects(state, &split); }
    uishell_sidebar_refresh(state); rd_request_frame(); scratch_end(scratch);
  }
}

internal void
uishell_sidebar_cards_ui(RD_WindowState *ws, B32 sidebar_visible)
{
  // UI normally stops polling a background window's pointer after 500ms.
  // An informational card must keep tracking departure independently of the
  // keyboard target, including while a recorder temporarily owns activation.
  // Restore the shared UI pointer deliberately: source pills and subsequent
  // widgets keep their normal hover feedback; this does not grant keyboard focus.
  // A card in a popup may lie outside the window, where
  // the window sees no motion; follow the pointer anyway.
  if(ws->sidebar && (!wm_window_is_focused(ws->os) || ui_state->popup_bounds.x1 > ui_state->popup_bounds.x0))
  {
    for(U64 i = 0; i < ArrayCount(ws->sidebar->cards); i++)
    {
      if(ws->sidebar->cards[i].open) { ui_state->mouse = uishell_pointer_from_window(ws); break; }
    }
  }
  uishell_sidebar_cards_ui_at(ws, now_time_us(), wm_window_is_focused(ws->os), sidebar_visible);
}
