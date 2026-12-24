// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Panels that follow another panel's selection. The rules and their state
// are the core's (docs/core/sidebar-design/following-panels.md); this
// reports a table's selection to it, and draws the followed item's header
// over whatever Renderer shows its content, and what can be done with it
// under.

#include "uishell/uishell_acts.c"

// The least width of a View and its follower side by side, in ems: a list's
// row and a column of text beside it.
#define UISHELL_FOLLOW_LEAST_EM 56.f

// A View's Slot in its workspace, as the core names it.
typedef struct UIShell_FollowSlot UIShell_FollowSlot;
struct UIShell_FollowSlot
{
  UIShell_SidebarState *sidebar;
  CFG_Node *owner;
  WheelhouseWorkspaceId workspace;
  String8 key;
};

global UIShell_FollowState *uishell_follow_states;

internal UIShell_FollowSlot
uishell_follow_slot(RD_ViewAddress view)
{
  UIShell_FollowSlot slot = {0};
  CFG_Node *cfg = rd_cfg_from_view(view);
  slot.key = uishell_store_setting(cfg, str8_lit("slot"));
  if(slot.key.size == 0) { return slot; }
  slot.sidebar = uishell_store_state_from_view(cfg, &slot.owner);
  if(slot.sidebar) { slot.workspace = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(slot.owner)); }
  return slot;
}

internal B32
uishell_follow_read(UIShell_FollowSlot *slot, WheelhouseFollowed *followed)
{
  return slot->sidebar != 0 && wheelhouse_followed(slot->sidebar->core, slot->workspace, uishell_sidebar_text(slot->key), followed);
}

internal UIShell_FollowState *
uishell_follow_state(RD_ViewAddress view)
{
  UIShell_FollowState *unused = 0;
  for(UIShell_FollowState *s = uishell_follow_states; s; s = s->next)
  {
    if(rd_view_address_match(s->view, view)) { return s; }
    if(rd_cfg_from_view(s->view) == &cfg_nil_node) { unused = s; }
  }
  UIShell_FollowState *state = unused;
  if(state == 0)
  {
    state = push_array(rd_state->arena, UIShell_FollowState, 1);
    SLLStackPush(uishell_follow_states, state);
  }
  UIShell_FollowState *next = state->next;
  MemoryZeroStruct(state);
  state->next = next;
  state->view = view;
  return state;
}

internal B32
uishell_follow_page_has_keys(RD_ViewAddress view)
{
  return uishell_store_setting(rd_cfg_from_view(view), str8_lit("follows")).size != 0 && uishell_follow_state(view)->page_has_keys;
}

internal B32
uishell_follow_shows(RD_ViewAddress view, RD_ViewAddress followed)
{
  String8 key = uishell_store_setting(rd_cfg_from_view(view), str8_lit("follows"));
  return key.size != 0 && str8_match(key, uishell_follow_slot(followed).key, 0);
}

// The View in `slot`'s workspace that follows it, or nil.
internal RD_ViewAddress
uishell_follow_follower(UIShell_FollowSlot *slot)
{
  if(!slot->sidebar) { return rd_nil_view_address; }
  RD_Arrangement *a = rd_arrangement_live(uishell_store_owner(slot->owner));
  for(RD_ArrangementPanel *p = a->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(a->root, p))
  {
    for(RD_ArrangementTab *t = p->first_tab; t; t = t->next)
    {
      if(str8_match(uishell_store_setting(rd_cfg_from_view(t->view), str8_lit("follows")), slot->key, 0)) { return t->view; }
    }
  }
  return rd_nil_view_address;
}

internal void
uishell_follow_focus(RD_ViewAddress view)
{
  RD_PanelAddress panel = rd_panel_from_view(view);
  if(!rd_panel_exists(panel)) { return; }
  UIShell_RegsScope(.panel = panel, .tab = view) { uishell_push_cmd_current(str8_lit("focus_tab")); }
  UIShell_RegsScope(.panel = panel) { uishell_push_cmd_current(str8_lit("focus_panel")); }
}

////////////////////////////////
//~ The followed View

internal void
uishell_follow_report(RD_ViewAddress view, WheelhouseTable *table)
{
  // Until it has its Slot, what is selected waits in the table.
  UIShell_FollowSlot slot = uishell_follow_slot(view);
  if(!slot.sidebar) { return; }
  WheelhouseTableActs message = {0};
  WheelhouseText address = {0};
  wheelhouse_selection_stands(slot.sidebar->core, slot.workspace, uishell_sidebar_text(slot.key), wheelhouse_table_message(table, &message, &address));
  B32 changed = wheelhouse_table_poll_selection(table);
  WheelhouseTableSelection row = {0};
  B32 some = wheelhouse_table_selection(table, &row);
  // A table can outlive the core it told.
  B32 entering = some && uishell_store_setting(rd_cfg_from_view(view), str8_lit("enter")).size != 0;
  if(!changed && !entering && (!some || wheelhouse_selection_known(slot.sidebar->core, slot.workspace, uishell_sidebar_text(slot.key)))) { return; }
  Temp scratch = scratch_begin(0, 0);
  WheelhouseSelection selection = {row.item, row.title, 0, row.about_count, row.text};
  if(row.about_count)
  {
    String8 provider = rd_view_setting_from_view(view, str8_lit("provider"));
    if(!provider.size && uishell_subscriptions.first) { provider = uishell_subscriptions.first->id; }
    if(!provider.size) { selection.about_count = 0; }
    WheelhouseEntity *about = push_array(scratch.arena, WheelhouseEntity, row.about_count);
    for(U64 i = 0; i < row.about_count; i += 1) { about[i] = (WheelhouseEntity){uishell_sidebar_text(provider), row.about[i].kind, row.about[i].address}; }
    selection.about = about;
  }
  char *error = 0;
  B32 ok = wheelhouse_select(slot.sidebar->core, slot.workspace, uishell_sidebar_text(slot.key), some ? &selection : 0, &error);
  uishell_sidebar_result(slot.sidebar, ok, error);
  rd_view_setting_set(view, str8_lit("selected"), some ? uishell_sidebar_string(row.item) : str8_zero());
  CFG_Node *cfg = rd_cfg_from_view(view);
  if(some && uishell_store_setting(cfg, str8_lit("enter")).size)
  {
    uishell_store_drop_setting(cfg, str8_lit("enter"));
    wheelhouse_selection_enter(slot.sidebar->core, slot.workspace, uishell_sidebar_text(slot.key), 1);
  }
  scratch_end(scratch);
  rd_request_frame();
}

internal B32
uishell_follow_enter(RD_ViewAddress view)
{
  UIShell_FollowSlot slot = uishell_follow_slot(view);
  RD_ViewAddress follower = uishell_follow_follower(&slot);
  if(rd_view_address_is_nil(follower)) { return 0; }
  wheelhouse_selection_enter(slot.sidebar->core, slot.workspace, uishell_sidebar_text(slot.key), 1);
  uishell_follow_state(follower)->entered = 1;
  uishell_follow_focus(follower);
  return 1;
}

internal void
uishell_follow_clicked(RD_ViewAddress view)
{
  if(uishell_store_setting(rd_cfg_from_view(view), str8_lit("fills_room")).size) { uishell_follow_enter(view); }
}

internal void
uishell_follow_beside(RD_ViewAddress view)
{
  UIShell_FollowSlot slot = uishell_follow_slot(view);
  if(!slot.sidebar || !str8_match(rd_cfg_from_view(view)->string, str8_lit("table"), 0)) { return; }
  Temp scratch = scratch_begin(0, 0);
  slot.key = push_str8_copy(scratch.arena, slot.key);
  // Committed first, so the followed Slot's key is the core's.
  uishell_store_sync_owner(slot.sidebar, slot.owner, 0);
  WheelhouseBytes made = {0};
  char *error = 0;
  B32 ok = wheelhouse_slot_add_selection(slot.sidebar->core, slot.workspace, uishell_sidebar_text(slot.key), 0, &made, &error);
  if(uishell_sidebar_result(slot.sidebar, ok, error))
  {
    String8 key = push_str8_copy(scratch.arena, str8(made.data, made.len));
    wheelhouse_bytes_free(made);
    UIShell_ViewSpec spec = {.content = WHEELHOUSE_SLOT_SELECTION, .relative_to = slot.key};
    CFG_Node *follower = uishell_store_view_from_spec(slot.owner, key, &spec);
    RD_PanelAddress panel = rd_panel_from_view(view);
    RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, panel.owner);
    RD_PanelID beside = rd_arrangement_split(a, panel.id, Dir2_Right);
    rd_arrangement_insert_tab(a, rd_view_address_from_cfg(follower), beside, rd_nil_view_address, 1);
    rd_arrangement_set(a);
    uishell_store_sync_owner(slot.sidebar, slot.owner, 0);
  }
  scratch_end(scratch);
}

////////////////////////////////
//~ Room for one

internal RD_PanelNode *
uishell_follow_child_toward(RD_PanelNode *ancestor, RD_PanelNode *panel)
{
  for(RD_PanelNode *p = panel; p != &rd_nil_panel_node; p = p->parent) { if(p->parent == ancestor) { return p; } }
  return &rd_nil_panel_node;
}

internal void
uishell_follow_make_room(Arena *arena, UIShell_WorkspaceMount *mount, Rng2F32 area)
{
  // A drag shows what showed as it began (rd_boundary_resize_show).
  if(mount->owner.kind != RD_PanelOwnerKind_Workspace || mount->resizing) { return; }
  RD_PanelTree tree = mount->panel_tree;
  RD_PanelNode *root = tree.root;
  // One for each follower at most.
  U64 held_count = 0;
  WheelhouseHeldRoom *held = push_array(arena, WheelhouseHeldRoom, rd_panel_leaf_count(&tree));
  for(RD_PanelNode *follower = root; follower != &rd_nil_panel_node; follower = rd_panel_node_rec__depth_first_pre(root, follower).next)
  {
    if(rd_view_address_is_nil(follower->selected_tab)) { continue; }
    String8 of = uishell_store_setting(rd_cfg_from_view(follower->selected_tab), str8_lit("follows"));
    if(!of.size) { continue; }
    RD_PanelNode *followed = root;
    for(; followed != &rd_nil_panel_node; followed = rd_panel_node_rec__depth_first_pre(root, followed).next)
    {
      if(!rd_view_address_is_nil(followed->selected_tab) &&
         str8_match(uishell_store_setting(rd_cfg_from_view(followed->selected_tab), str8_lit("slot")), of, 0)) { break; }
    }
    if(followed == &rd_nil_panel_node || followed == follower) { continue; }
    // The split that parts them, and its child on either side.
    RD_PanelNode *split = follower->parent, *a = &rd_nil_panel_node, *b = &rd_nil_panel_node;
    for(; split != &rd_nil_panel_node; split = split->parent)
    {
      a = uishell_follow_child_toward(split, followed);
      if(a != &rd_nil_panel_node) { b = uishell_follow_child_toward(split, follower); break; }
    }
    CFG_Node *list = rd_cfg_from_view(followed->selected_tab);
    UIShell_FollowSlot slot = uishell_follow_slot(followed->selected_tab);
    if(split == &rd_nil_panel_node || split->split_axis != Axis2_X || !slot.sidebar) { continue; }
    F32 room = dim_2f32(rd_target_rect_from_panel_node(area, root, a)).x + dim_2f32(rd_target_rect_from_panel_node(area, root, b)).x;
    U32 shows = wheelhouse_following_shows(slot.sidebar->core, slot.workspace, uishell_sidebar_text(slot.key), room, UISHELL_FOLLOW_LEAST_EM*ui_top_font_size());
    B32 was = uishell_store_setting(list, str8_lit("fills_room")).size != 0;
    if(was && shows == WHEELHOUSE_SHOWING_BOTH) { uishell_store_drop_setting(list, str8_lit("fills_room")); }
    if(shows == WHEELHOUSE_SHOWING_BOTH) { continue; }
    if(!was) { uishell_store_set_setting(list, str8_lit("fills_room"), str8_lit("1")); }
    RD_PanelNode *shown = shows == WHEELHOUSE_SHOWING_FOLLOWED ? a : b, *hidden = shown == a ? b : a;
    WheelhouseHeldRoom room_held = {hidden->address.id, shown->address.id};
    rd_panel_tree_hold_room(tree, &room_held, 1);
    held[held_count++] = room_held;
    // The keys go with what shows.
    for(RD_PanelNode *p = tree.focused; p != &rd_nil_panel_node; p = p->parent)
    {
      if(p == hidden) { uishell_follow_focus((shown == a ? followed : follower)->selected_tab); break; }
    }
  }
  mount->held = held;
  mount->held_count = held_count;
}

////////////////////////////////
//~ The following View

internal void
uishell_follow_leave(UIShell_FollowSlot *slot, WheelhouseFollowed *followed)
{
  wheelhouse_selection_enter(slot->sidebar->core, slot->workspace, followed->of, 0);
  CFG_Node *list = rd_cfg_from_view(uishell_store_slot_view(slot->owner, uishell_sidebar_string(followed->of), RD_ViewInstance_Current));
  if(list != &cfg_nil_node) { uishell_follow_focus(rd_view_address_from_cfg(list)); }
}

// A workspace of the item's own: what it is about, opened as from the
// sidebar, or a new one showing its text.
internal void
uishell_follow_open(UIShell_FollowSlot *slot, WheelhouseFollowed *followed, RD_ViewAddress view)
{
  Temp scratch = scratch_begin(0, 0);
  if(followed->has_opens)
  {
    UIShell_SidebarIntent intent = {.some = 1, .kind = WHEELHOUSE_INTENT_ACTIVATE, .entity = uishell_sidebar_card_entity_copy(scratch.arena, followed->opens)};
    char *error = 0;
    B32 ok = uishell_sidebar_intend(slot->sidebar, intent, &error);
    if(uishell_sidebar_result(slot->sidebar, ok, error))
    {
      UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, rd_window_from_cfg(slot->owner));
      uishell_sidebar_effects(slot->sidebar, &split);
    }
  }
  else
  {
    String8 text = push_str8_copy(scratch.arena, uishell_store_setting(rd_cfg_from_view(view), str8_lit("markdown")));
    String8 title = push_str8_copy(scratch.arena, uishell_sidebar_string(followed->title));
    CFG_Node *workspace = uishell_new_workspace_in(rd_window_from_cfg(slot->owner), title, str8_zero(), str8_zero());
    if(workspace != &cfg_nil_node)
    {
      RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, uishell_store_owner(workspace));
      RD_ArrangementPanel *leaf = a->root;
      for(; leaf->first != &rd_nil_arrangement_panel; leaf = leaf->first) {}
      CFG_Node *shown = rd_cfg_from_view(rd_new_view_tab(a, leaf->id, str8_lit("rich_text"), str8_zero()));
      uishell_store_set_setting(shown, str8_lit("markdown"), text);
      rd_arrangement_set(a);
    }
  }
  scratch_end(scratch);
}

// The title, "‹ List" where the list isn't beside it, and Open. Returns its
// height.
internal F32
uishell_follow_header(UIShell_FollowFrame *f, UIShell_Look *l, UIShell_FollowSlot *slot, WheelhouseFollowed *followed, RD_ViewAddress view)
{
  F32 width = dim_2f32(f->rect).x, pad = l->space_s, x0 = pad, x1 = width - pad, y1 = pad + l->control_h;
  CFG_Node *list = rd_cfg_from_view(uishell_store_slot_view(slot->owner, uishell_sidebar_string(followed->of), RD_ViewInstance_Current));
  B32 alone = uishell_store_setting(list, str8_lit("fills_room")).size != 0, back = 0, open = 0;
  if(f->empty && !alone) { return 0; }
  UI_Parent(f->page)
  {
    if(alone)
    {
      String8 label = str8_lit("‹ List");
      F32 w = uishell_chip_width(l, label);
      back = uishell_button_quiet(l, r2f32p(x0, pad, x0 + w, y1), label, str8_lit("follow_back"));
      x0 += w + l->space_xs;
    }
    if(!f->empty)
    {
      String8 label = str8_lit("Open ↗");
      F32 w = uishell_chip_width(l, label);
      open = uishell_button_quiet(l, r2f32p(x1 - w, pad, x1, y1), label, str8_lit("follow_open"));
      x1 -= w + l->space_xs;
      UI_Rect(r2f32p(x0 + l->space_xs, pad, Max(x1, x0), y1)) UI_TextColor(l->text) UI_TextPadding(0) UI_FontSize(l->size*1.15f)
      {
        ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###follow_title"),
                                    push_str8_copy(ui_build_arena(), uishell_sidebar_string(followed->title)));
      }
    }
  }
  if(followed->state == WHEELHOUSE_FOLLOW_CLOSED)
  {
    y1 += uishell_text(l, f->page, v2f32(pad + l->space_xs, y1), width - 2*pad, str8_lit("Its list is closed, so this no longer follows it."),
                       l->muted, str8_lit("follow_closed"), 0);
  }
  if(back) { uishell_follow_leave(slot, followed); }
  if(open) { uishell_follow_open(slot, followed, view); }
  return y1 + pad;
}

internal B32
uishell_follow_begin(UIShell_FollowFrame *f, WH_ViewContext *ctx)
{
  RD_ViewAddress view = ctx->settings.view;
  if(!uishell_store_setting(rd_cfg_from_view(view), str8_lit("follows")).size) { return 0; }
  UIShell_FollowSlot slot = uishell_follow_slot(view);
  WheelhouseFollowed followed = {0};
  if(!uishell_follow_read(&slot, &followed)) { return 0; }
  f->look = uishell_look();
  UIShell_Look *l = &f->look;
  Vec2F32 dim = dim_2f32(ctx->rect);
  f->state = uishell_follow_state(view);
  f->rect = ctx->rect;
  f->empty = followed.item.len == 0;
  f->stop = ui_key_from_string(ui_active_seed_key(), str8_lit("###follow_stop"));

  UI_Key hot = f->state->focus.hot;
  f->content_has_keys = ui_key_match(hot, ui_key_zero()) || ui_key_match(hot, f->stop);
  f->state->page_has_keys = !f->content_has_keys;
  // Built first, it draws over the content, so it has no fill.
  UI_FixedWidth(dim.x) UI_FixedHeight(dim.y) UI_Focus(f->content_has_keys ? UI_FocusKind_Off : UI_FocusKind_On)
  {
    f->page = ui_build_box_from_stringf(UI_BoxFlag_Clip|UI_BoxFlag_DefaultFocusNav|UI_BoxFlag_DisableFocusOverlay|
                                        UI_BoxFlag_DisableFocusBorder, "###follow_page");
  }
  ui_push_focus_hot(UI_FocusKind_Null);
  ui_push_focus_active(UI_FocusKind_Null);
  RD_ViewAddress list = uishell_store_slot_view(slot.owner, uishell_sidebar_string(followed.of), RD_ViewInstance_Current);
  F32 top = uishell_follow_header(f, l, &slot, &followed, view);
  F32 acts_h = uishell_acts_begin(&f->acts, &f->state->acts, l, f->page, &f->state->focus, slot.sidebar->core, uishell_sidebar_string(followed.item),
                                  uishell_table_from_view(list), dim.x);
  F32 message_h = uishell_message_begin(&f->message, &f->state->message, &f->acts, dim.x);
  if(f->acts.height == 0) { acts_h = 0; }
  F32 bottom = Max(top + 1, dim.y - acts_h - message_h);
  Rng2F32 content = r2f32p(0, top, dim.x, bottom);
  UI_Parent(f->page) UI_Rect(content)
  {
    ui_build_box_from_key(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, f->stop);
    WheelhouseTable *table = uishell_table_from_view(list);
    if(f->empty && (table == 0 || wheelhouse_table_list_empty(table).len == 0)) UI_TextAlignment(UI_TextAlign_Center) UI_TextColor(l->muted)
    {
      ui_build_box_from_string(UI_BoxFlag_Floating|UI_BoxFlag_DrawText,
                               followed.state == WHEELHOUSE_FOLLOW_CLOSED ? str8_lit("The panel this followed is closed.") : str8_lit("Choose something from the list."));
    }
  }
  uishell_acts_end(&f->acts, r2f32p(0, bottom, dim.x, bottom + acts_h));
  uishell_acts_end(&f->message, r2f32p(0, bottom + acts_h, dim.x, dim.y));
  UI_Key first = ui_key_match(f->acts.first, ui_key_zero()) ? f->message.first : f->acts.first;
  if(f->state->entered)
  {
    f->state->entered = 0;
    // To what one writes in, as a terminal's content keeps every key once in it.
    uishell_page_focus(&f->state->focus, ui_key_match(first, ui_key_zero()) ? f->stop : first);
  }
  // A press in the content takes the keys there; it stays the content's.
  for(UI_Event *evt = 0; ui_next_event(&evt);)
  {
    Vec2F32 at = sub_2f32(evt->pos, f->page->rect.p0);
    if(evt->kind == UI_EventKind_Press && evt->key == WM_Key_LeftMouseButton && contains_2f32(content, at) &&
       !contains_2f32(f->acts.menu, at) && !contains_2f32(f->message.menu, at))
    {
      f->state->acts.more = 0;
      uishell_page_focus(&f->state->focus, f->stop);
    }
  }
  // Escape in a text box takes the keys from it before it sees the press.
  B32 writing = !ui_key_match(f->page->default_nav_focus_next_active_key, ui_key_zero());
  if(f->state->writing && !writing && ui_key_match(f->state->focus.next, ui_key_zero()) && f->state->focus.step == 0)
  {
    if(!uishell_acts_back(&f->acts)) { uishell_page_focus(&f->state->focus, f->stop); uishell_follow_leave(&slot, &followed); }
    rd_request_frame();
  }
  // An arrow past the last of the page's boxes stays there.
  if(ui_key_match(f->page->default_nav_focus_next_hot_key, ui_key_zero())) { f->page->default_nav_focus_next_hot_key = f->state->focus.hot; }
  uishell_page_end(l, f->page, &f->state->focus, 0);
  f->state->writing = !ui_key_match(f->page->default_nav_focus_next_active_key, ui_key_zero());

  ctx->rect = r2f32p(0, 0, dim.x, dim_2f32(content).y);
  UI_Box *body = &ui_nil_box;
  UI_Rect(content) UI_ChildLayoutAxis(Axis2_Y) { body = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clip, "###follow_content"); }
  ui_push_parent(body);
  UI_FocusKind keys = f->content_has_keys ? UI_FocusKind_Null : UI_FocusKind_Off;
  ui_push_focus_hot(keys);
  ui_push_focus_active(keys);
  return 1;
}

internal void
uishell_follow_end(UIShell_FollowFrame *f, WH_ViewContext *ctx)
{
  ui_pop_focus_active();
  ui_pop_focus_hot();
  ui_pop_parent();
  ctx->rect = f->rect;
  // What the content left: Tab goes on through the page, Escape to the list.
  UI_Focus(UI_FocusKind_On) for(UI_Event *evt = 0; ui_is_focus_active() && ui_next_event(&evt);)
  {
    S32 step = f->content_has_keys ? uishell_tab_step(evt) : 0;
    if(step)
    {
      uishell_page_focus(&f->state->focus, uishell_page_step(f->page, f->stop, step)->key);
      ui_eat_event(evt);
    }
    else if(evt->kind == UI_EventKind_Press && (evt->slot == UI_EventActionSlot_Cancel || evt->key == WM_Key_Esc))
    {
      UIShell_FollowSlot slot = uishell_follow_slot(ctx->settings.view);
      WheelhouseFollowed followed = {0};
      if(!uishell_acts_back(&f->acts) && uishell_follow_read(&slot, &followed)) { uishell_follow_leave(&slot, &followed); }
      ui_eat_event(evt);
    }
  }
}
