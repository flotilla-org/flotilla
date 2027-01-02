// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// A window has one row menu. The core says what is in it
// (wheelhouse_row_menu_read), read only while it is open. An act that asks for
// something, or whether to, puts the form tables use (uishell_acts.c) where
// the menu was.

internal UI_Key
uishell_row_menu_key(void)
{
  return ui_key_from_string(ui_key_zero(), str8_lit("###sidebar_row_menu"));
}

internal WheelhouseTablesProvider *
uishell_row_menu_provider(UIShell_RowMenu *m)
{
  UIShell_Subscription *s = uishell_subscription_from_id(uishell_sidebar_string(m->entity.provider));
  return s ? s->tables : 0;
}

// What reads the table it is a row of; 0 for a row that is no table's.
internal WheelhouseTable *
uishell_row_menu_table(UIShell_RowMenu *m)
{
  return m->table.size ? uishell_section_table(m->table) : 0;
}

internal void
uishell_row_menu_close(UIShell_RowMenu *m)
{
  wheelhouse_row_menu_close(m->menu);
  m->menu = 0;
}

internal void
uishell_row_menu_open(RD_WindowState *ws, UIShell_SidebarNode node, B32 has_level, UI_Key anchor, Vec2F32 off, B32 more)
{
  UIShell_SidebarState *state = ws->sidebar;
  UIShell_RowMenu *m = &state->row_menu;
  uishell_row_menu_close(m);
  if(!m->arena) { m->arena = arena_alloc(); }
  arena_clear(m->arena);
  m->key = uishell_sidebar_text(push_str8_copy(m->arena, uishell_sidebar_string(node.key)));
  m->label = push_str8_copy(m->arena, uishell_sidebar_string(node.label));
  m->entity = uishell_sidebar_card_entity_copy(m->arena, node.entity);
  m->table = push_str8_copy(m->arena, uishell_sidebar_string(node.table));
  m->opens = push_str8_copy(m->arena, uishell_sidebar_string(node.opens));
  // What is typed here for a table's row and in a View that follows it is one
  // draft (uishell_acts.c).
  if(m->table.size) { m->item = uishell_sidebar_string(m->entity.id); }
  else m->item = push_str8f(m->arena, "row\n%S\n%S\n%S", uishell_sidebar_string(node.entity.provider), uishell_sidebar_string(node.entity.kind),
                       uishell_sidebar_string(node.entity.id));
  m->has_level = has_level;
  CFG_Node *workspace = cfg_node_from_id(uishell_sidebar_node_cfg(&node));
  m->workspace = workspace != &cfg_nil_node && !uishell_workspace_cfg_has_subject(workspace) ? workspace->id : 0;
  m->build = ui_state->build_index;
  m->more = more ? anchor : ui_key_zero();
  m->acts.form = m->acts.error_size = 0;
  MemoryZeroStruct(&m->closing);
  char *error = 0;
  m->menu = m->table.size ? wheelhouse_row_menu_open_in_table(m->entity.kind, m->entity.id, m->opens.size != 0, &error) :
            wheelhouse_row_menu_open(state->core, uishell_row_menu_provider(m), m->entity, &error);
  if(uishell_sidebar_result(state, m->menu != 0, error)) { ui_ctx_menu_open(uishell_row_menu_key(), anchor, off); }
}

internal B32
uishell_row_menu_is_open(UIShell_SidebarState *state, UIShell_SidebarNode node)
{
  UIShell_RowMenu *m = &state->row_menu;
  return m->menu != 0 && str8_match(uishell_sidebar_string(m->key), uishell_sidebar_string(node.key), 0) &&
    str8_match(m->table, uishell_sidebar_string(node.table), 0);
}

// Keeps the menu, `width` wide, level with the end of the ⋯ it was opened from.
internal void
uishell_row_menu_align(UIShell_RowMenu *m, F32 width)
{
  UI_Box *more = ui_box_from_key(m->more);
  if(!ui_key_match(m->more, ui_key_zero()) && !ui_box_is_nil(more)) { ui_state->menus[0].anchor_off.x = floor_f32(dim_2f32(more->rect).x - width); }
}

internal void
uishell_row_menu_rule(UIShell_Look *l)
{
  UI_PrefHeight(ui_px(2*l->space_xs, 1)) UI_Column
  {
    ui_spacer(ui_px(l->space_xs, 1));
    UI_PrefHeight(ui_px(1, 1)) UI_BackgroundColor(l->raised_rule) { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero()); }
  }
}

internal B32
uishell_row_menu_button(UIShell_Look *l, String8 label, String8 help, U64 index, B32 destructive)
{
  UI_Signal sig = {0};
  UI_TextColor(destructive ? uishell_meaning_color(str8_lit("bad")) : l->text) { sig = ui_buttonf("###row_menu_%I64u", index); }
  sig.box->flags |= UI_BoxFlag_DisableIDString;
  ui_box_equip_display_string(sig.box, label);
  if(help.size && ui_hovering(sig)) UI_Tooltip { ui_label_multiline(l->px*26, help); }
  return ui_clicked(sig);
}

// Shows the terminal an item names, if it is still where it was.
internal void
uishell_row_menu_go(RD_WindowState *ws, const WheelhouseRowMenuItem *item)
{
  for(UIShell_OwnTerminal *own = ws->sidebar->first_own_terminal; own; own = own->next)
  {
    WheelhouseWorkspaceId workspace = uishell_sidebar_workspace(own->workspace);
    if(!MemoryMatchStruct(&workspace, &item->workspace) || !str8_match(own->slot, uishell_sidebar_string(item->slot), 0)) { continue; }
    UIShell_NoticePlace place = {.kind = UIShell_NoticePlaceKind_View, .view = own->view};
    if(uishell_notice_place_exists(&place)) { uishell_notice_go(ws, &place); }
    break;
  }
}

// What the person chose, if it is for the core to do.
internal UIShell_SidebarIntent
uishell_row_menu_list(RD_WindowState *ws, WheelhouseRowMenuView *view)
{
  UIShell_SidebarState *state = ws->sidebar;
  UIShell_RowMenu *m = &state->row_menu;
  UIShell_SidebarIntent intent = {0};
  UIShell_Look l = uishell_look();
  Arena *arena = ui_build_arena();
  UIShell_SidebarNode node = {.key = m->key, .entity = m->entity};
  String8 inbox = !m->table.size && wheelhouse_has_inbox(m->entity.kind, m->entity.id) ? str8_lit("Open its inbox") : str8_zero();
  String8 close = m->workspace ? str8_lit("Close workspace") : str8_zero();
  U64 levels = m->has_level ? uishell_sidebar_level_menu_read(state, node) : 0;
  // Nothing to choose is said, as is why its owner's acts aren't here yet.
  String8 note = uishell_sidebar_string(view->wait);
  if(!note.size && view->items_len == 0 && !inbox.size && !close.size && levels == 0) { note = str8_lit("Nothing can be done with it now"); }
  String8 *labels = push_array(arena, String8, view->items_len + 2);
  for(U64 i = 0; i < view->items_len; i += 1) { labels[i] = uishell_sidebar_string(view->items[i].label); }
  labels[view->items_len] = inbox;
  labels[view->items_len + 1] = close;
  F32 width = uishell_sidebar_menu_width(labels, view->items_len + 2);
  if(levels) { width = uishell_sidebar_level_menu_width(state, node, width); }
  if(note.size) { width = Max(width, floor_f32(l.px*16)); }
  uishell_row_menu_align(m, width);
  UI_TagF("implicit") UI_PrefWidth(ui_px(width, 1)) UI_PrefHeight(ui_em(1.8f, 1)) UI_TextPadding(floor_f32(ui_top_font_size()*0.75f))
  {
    B32 any = 0;
    U32 group = WHEELHOUSE_ROW_MENU_OPENINGS;
    for(U64 i = 0; i <= view->items_len; i += 1)
    {
      const WheelhouseRowMenuItem *item = i < view->items_len ? &view->items[i] : 0;
      // The inbox is one more way to open it.
      if(inbox.size && (!item || item->group > WHEELHOUSE_ROW_MENU_OPENINGS))
      {
        if(uishell_row_menu_button(&l, inbox, str8_zero(), view->items_len, 0))
        {
          uishell_template_open_inbox_of(state, cfg_node_from_id(ws->cfg_id), m->entity, m->label);
          ui_ctx_menu_close();
        }
        inbox = str8_zero(), any = 1;
      }
      if(!item) { break; }
      if(any && item->group != group) { uishell_row_menu_rule(&l); }
      any = 1, group = item->group;
      const WheelhouseAct *act = item->is_act ? &view->acts[item->act] : 0;
      if(!uishell_row_menu_button(&l, uishell_sidebar_string(item->label), act ? uishell_sidebar_string(act->help) : str8_zero(), i, group == WHEELHOUSE_ROW_MENU_DESTRUCTIVE)) { continue; }
      if(item->asks)
      {
        uishell_acts_open(&m->acts, state->core, m->item, act);
        m->acts.item = u64_hash_from_str8(m->item);
        m->acts.enter_form = 1;
        rd_request_frame();
        continue;
      }
      if(item->question.len)
      {
        m->closing = item->workspace;
        rd_request_frame();
        continue;
      }
      if(item->slot.len) { uishell_row_menu_go(ws, item); }
      else if(act)
      {
        char *error = 0;
        B32 ran = wheelhouse_row_menu_run(m->menu, state->core, uishell_row_menu_provider(m), m->table.size != 0, uishell_row_menu_table(m), item->act, 0, 0, 0, 0, ws->cfg_id, &error);
        uishell_sidebar_result(state, ran, error);
      }
      else if(m->table.size) { uishell_section_table_open(cfg_node_from_id(ws->cfg_id), m->opens, uishell_sidebar_string(m->entity.id)); }
      else { intent = (UIShell_SidebarIntent){.some = 1, .kind = item->intent, .entity = view->entity}; }
      ui_ctx_menu_close();
    }
    if(note.size)
    {
      F32 pad = floor_f32(ui_top_font_size()*0.75f);
      UIShell_TextLines lines = uishell_text_lines(arena, note, l.font, l.size, width - 2*pad);
      if(any) { uishell_row_menu_rule(&l); }
      any = 1;
      UI_Box *box = &ui_nil_box;
      UI_PrefHeight(ui_px(lines.count*l.line + l.space_xs, 1)) { box = ui_build_box_from_stringf(0, "###row_menu_note"); }
      uishell_text(&l, box, v2f32(pad, 0), width - 2*pad, note, l.muted, str8_lit("row_menu_note"), 0);
    }
    if(close.size)
    {
      if(any) { uishell_row_menu_rule(&l); }
      any = 1;
      if(uishell_row_menu_button(&l, close, str8_zero(), view->items_len + 1, 0))
      {
        uishell_cmd("close_workspace", .window = ws->cfg_id, .cfg = m->workspace);
        ui_ctx_menu_close();
      }
    }
    if(levels)
    {
      if(any) { uishell_row_menu_rule(&l); }
      uishell_sidebar_level_menu_buttons(state, node);
    }
  }
  return intent;
}

// What is asked before a workspace closes anyway, read anew each frame: what
// runs in it can change meanwhile.
internal UIShell_SidebarIntent
uishell_row_menu_question(RD_WindowState *ws, const WheelhouseRowMenuItem *item)
{
  UIShell_RowMenu *m = &ws->sidebar->row_menu;
  UIShell_SidebarIntent intent = {0};
  UIShell_Look l = uishell_look();
  l.background = l.raised;
  F32 width = floor_f32(Min(l.px*26, dim_2f32(wm_window_facts(ui_window())->client_rect).x - 2*l.space_m)), inner = width - 2*l.space_m;
  String8 question = uishell_sidebar_string(item->question);
  F32 text = uishell_text_lines(ui_build_arena(), question, l.font, l.size, inner).count*l.line;
  F32 height = l.space_m + text + l.space_m + l.control_h + l.space_m;
  UI_Box *page = uishell_page_begin(&l, v2f32(width, height), str8_lit("row_menu_question"));
  uishell_text(&l, page, v2f32(l.space_m, l.space_m), inner, question, l.text, str8_lit("row_menu_question"), 0);
  String8 labels[] = {str8_lit("Cancel"), str8_lit("Close workspace")};
  Rng2F32 rects[ArrayCount(labels)];
  F32 x = width - l.space_m, y = height - l.space_m - l.control_h;
  for(U64 i = ArrayCount(labels); i > 0; i -= 1)
  {
    F32 w = uishell_button_width(&l, labels[i-1]);
    rects[i-1] = r2f32p(x - w, y, x, y + l.control_h);
    x -= w + l.space_s;
  }
  UI_Parent(page)
  {
    if(uishell_button_quiet(&l, rects[0], labels[0], str8_lit("row_menu_cancel"))) { MemoryZeroStruct(&m->closing); rd_request_frame(); }
    if(uishell_button_destructive(&l, rects[1], labels[1], str8_lit("row_menu_close"), 0))
    {
      intent = (UIShell_SidebarIntent){.some = 1, .kind = item->intent, .workspace = item->workspace};
      ui_ctx_menu_close();
    }
  }
  uishell_page_end(&l, page, &m->focus, height);
  uishell_row_menu_align(m, width);
  return intent;
}

// The open form of one of the menu's acts.
internal void
uishell_row_menu_form(RD_WindowState *ws, WheelhouseRowMenuView *view)
{
  UIShell_SidebarState *state = ws->sidebar;
  UIShell_RowMenu *m = &state->row_menu;
  UIShell_Look l = uishell_look();
  l.background = l.raised;
  Vec2F32 window = dim_2f32(wm_window_facts(ui_window())->client_rect);
  F32 width = floor_f32(Min(l.px*26, window.x - 2*l.space_m));
  UIShell_Acts a = {.row = m->menu, .provider = uishell_row_menu_provider(m), .in_table = m->table.size != 0, .table = uishell_row_menu_table(m), .window = ws->cfg_id, .of = m->label,
                    .acts = {.acts = view->acts, .acts_len = view->acts_len}};
  if(a.in_table) { a.acts.acting = wheelhouse_table_acting(a.table, m->entity.id, &a.acts.reason); }
  for(U64 i = 0; !a.in_table && i < uishell_sidebar_node_count(state); i += 1)
  {
    UIShell_SidebarNode node = {0};
    uishell_sidebar_node(state, i, &node);
    if(!str8_match(uishell_sidebar_string(node.key), uishell_sidebar_string(m->key), 0)) { continue; }
    a.acts.acting = node.acting, a.acts.reason = node.refusal;
    break;
  }
  // Its height is known once its fields have taken their keys, which needs
  // the page; so the page takes last frame's.
  UI_Box *page = uishell_page_begin(&l, v2f32(width, m->height), str8_lit("row_menu_form"));
  // Acts keep a margin around their card, which there is none of here.
  F32 height = uishell_acts_form_begin(&a, &m->acts, &l, page, &m->focus, state->core, m->item, width + 2*l.space_s);
  uishell_acts_end(&a, r2f32p(-l.space_s, 0, width + l.space_s, height));
  uishell_page_end(&l, page, &m->focus, height);
  uishell_row_menu_align(m, width);
  F32 shown = Min(height, window.y - 2*l.space_m);
  if(shown != m->height) { m->height = shown; rd_request_frame(); }
}

internal void
uishell_row_menu_ui(RD_WindowState *ws)
{
  UIShell_SidebarState *state = ws->sidebar;
  if(!state) { return; }
  uishell_section_tables_settle(state, ws->cfg_id);
  if(!state->row_menu.menu) { return; }
  UIShell_RowMenu *m = &state->row_menu;
  if(!ui_ctx_menu_is_open(uishell_row_menu_key()))
  {
    // It opens in the build after the one that asked.
    if(ui_state->build_index > m->build) { uishell_row_menu_close(m); rd_request_frame(); }
    return;
  }
  WheelhouseRowMenuView view = {0};
  if(!wheelhouse_row_menu_read(m->menu, state->core, uishell_row_menu_provider(m), m->table.size != 0, uishell_row_menu_table(m), &view)) { ui_ctx_menu_close(); return; }
  UIShell_SidebarIntent intent = {0};
  if(m->acts.form)
  {
    UI_CtxMenuCompact(uishell_row_menu_key()) { uishell_row_menu_form(ws, &view); }
    if(!m->acts.form) { ui_ctx_menu_close(); }
  }
  else
  {
    // Nothing keeps it open any more, so there is nothing to ask.
    const WheelhouseRowMenuItem *asked = 0;
    for(U64 i = 0; i < view.items_len; i += 1)
    { if(view.items[i].question.len && MemoryMatchStruct(&view.items[i].workspace, &m->closing)) { asked = &view.items[i]; } }
    UI_CtxMenuCompact(uishell_row_menu_key()) { intent = asked ? uishell_row_menu_question(ws, asked) : uishell_row_menu_list(ws, &view); }
  }
  if(!intent.some) { return; }
  if(intent.kind == WHEELHOUSE_INTENT_REMOVE_ENDED || intent.kind == WHEELHOUSE_INTENT_CLOSE_WORKSPACE) { uishell_sidebar_request_close(state, intent); return; }
  Temp scratch = scratch_begin(0, 0);
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, cfg_node_from_id(ws->cfg_id));
  uishell_sidebar_perform(state, &split, intent);
  scratch_end(scratch);
}
