// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// A table as part of a page: its first rows, or cards, as tall as they are
// (docs/design/page-parts.md, "A table on a page").

typedef struct UIShell_TablePage UIShell_TablePage;
struct UIShell_TablePage
{
  WH_ViewContext *ctx;
  UIShell_TableState *state;
  UIShell_Look *look;
  Arena *scratch;
  UI_Box *root;
  F32 x0;
  F32 x1;
  F32 y;
  WheelhouseTablePage shown;
  // The row chosen, or "all of it".
  const WheelhouseTablePageRow *chosen;
  B32 all;
};

// Whether `link` asks for part of a page, as wheelhouse_table_is_page says once
// its table has opened.
internal B32
uishell_table_page_link(String8 link)
{
  Temp scratch = scratch_begin(0, 0);
  String8 rows = uishell_store_page_param(scratch.arena, link, str8_lit("rows")), limit = uishell_store_page_param(scratch.arena, link, str8_lit("limit"));
  B32 page = str8_match(rows, str8_lit("cards"), 0) || (str8_match(rows, str8_lit("list"), 0) && limit.size && !str8_match(limit, str8_lit("0"), 0));
  scratch_end(scratch);
  return page;
}

// The link of `table`, without what makes it part of a page.
internal String8
uishell_table_page_whole(Arena *arena, String8 link)
{
  U64 q = str8_find_needle(link, 0, str8_lit("?"), 0);
  if(q >= link.size) { return link; }
  String8 page[] = {str8_lit("rows"), str8_lit("limit"), str8_lit("title"), str8_lit("opens"), str8_lit("empty"), str8_lit("tab")};
  String8List kept = {0};
  U8 amp = '&';
  String8List parts = str8_split(arena, str8_skip(link, q + 1), &amp, 1, 0);
  for(String8Node *n = parts.first; n; n = n->next)
  {
    String8 name = str8_prefix(n->string, str8_find_needle(n->string, 0, str8_lit("="), 0));
    B32 of_page = 0;
    for EachElement(i, page) { of_page = of_page || str8_match(name, page[i], 0); }
    if(!of_page) { str8_list_push(arena, &kept, n->string); }
  }
  StringJoin join = {.pre = str8_lit("?"), .sep = str8_lit("&")};
  return push_str8f(arena, "%S%S", str8_prefix(link, q), kept.node_count ? str8_list_join(arena, &kept, &join) : str8_zero());
}

internal void
uishell_table_page_line(UIShell_TablePage *p, String8 text, Vec4F32 color, String8 id)
{
  p->y += uishell_text(p->look, p->root, v2f32(p->x0, p->y), p->x1 - p->x0, text, color, id, 0);
}

internal void
uishell_table_page_title(UIShell_TablePage *p, String8 title)
{
  UIShell_Look *l = p->look;
  if(!title.size) { return; }
  F32 right = p->x1;
  UI_Parent(p->root)
  {
    if(p->shown.rows_len)
    {
      String8 label = push_str8f(p->scratch, "Show all %S", str8_from_u64(p->scratch, p->shown.total, 10, 0, ','));
      right -= uishell_button_width(l, label);
      if(uishell_button_quiet(l, r2f32p(right, p->y, p->x1, p->y + l->control_h), label, str8_lit("table_all"))) { p->all = 1; }
    }
    RD_Font(RD_FontSlot_MainSemibold) UI_TextColor(l->text) UI_TextPadding(0) UI_Rect(r2f32p(p->x0, p->y, Max(p->x0, right - l->space_s), p->y + l->control_h))
    { ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###table_title"), title); }
  }
  p->y += l->control_h + l->space_xs;
}

// A box that can be chosen, and its ring.
internal UI_Box *
uishell_table_page_choice(UIShell_TablePage *p, UI_Box *parent, Rng2F32 rect, UI_BoxFlags flags, F32 radius, const WheelhouseTablePageRow *row, char *kind)
{
  UI_Box *box = &ui_nil_box;
  UI_Parent(parent) UI_Rect(rect) UI_CornerRadius(radius)
  {
    box = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects|
                                    UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder|flags, "###table_%s_%S", kind, uishell_sidebar_string(row->address));
  }
  uishell_focus_ring(p->look, box);
  if(ui_clicked(ui_signal_from_box(box))) { p->chosen = row; }
  return box;
}

// One line of `text`, cut short where it doesn't fit.
internal void
uishell_table_page_text(UIShell_Look *l, UI_Box *parent, Rng2F32 rect, String8 text, FNT_Tag font, Vec4F32 color, char *id)
{
  if(!text.size || rect.x1 <= rect.x0) { return; }
  UI_Parent(parent) UI_Font(font) UI_TextColor(color) UI_TextPadding(0) UI_Rect(rect)
  { ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###%s", id), text); }
}

////////////////////////////////
//~ Rows

// Chooses `row` and shows what its button `at` asks for under it.
internal void
uishell_table_page_ask(UIShell_TablePage *p, const WheelhouseTablePageRow *row, U64 at)
{
  UIShell_TableState *state = p->state;
  UIShell_SidebarState *sidebar = uishell_sidebar_window_state(cfg_node_from_id(uishell_regs()->window));
  String8 item = uishell_sidebar_string(row->address);
  U64 hash = u64_hash_from_str8(item);
  if(!sidebar || !sidebar->core) { return; }
  if(state->page_asking == hash) { state->page_asking = 0; rd_request_frame(); return; }
  wheelhouse_table_select(state->table, row->address);
  state->page_asking = hash;
  state->page_enter = 1;
  WheelhouseTableActs acts = {0};
  state->page_acts.item = hash;
  uishell_acts_open(&state->page_acts, sidebar->core, item, 0);
  if(wheelhouse_table_acts(state->table, &acts) && at < acts.buttons_len)
  {
    const WheelhouseActButton *button = &acts.buttons[at];
    if(button->asks) { uishell_acts_open(&state->page_acts, sidebar->core, item, &acts.acts[button->act]); }
  }
  rd_request_frame();
}

internal void
uishell_table_page_row(UIShell_TablePage *p, UI_Box *card, F32 *y, const WheelhouseTablePageRow *row, B32 last)
{
  UIShell_Look *l = p->look;
  UIShell_TableState *state = p->state;
  F32 w = p->x1 - p->x0, buttons_w = 0, pad = l->space_s;
  for(U64 i = 0; i < row->buttons_len; i += 1) { buttons_w += uishell_button_width(l, uishell_sidebar_string(row->buttons[i].label)) + l->space_xs; }
  B32 under = buttons_w > 0 && w < buttons_w + l->px*22;
  String8 detail = uishell_sidebar_string(row->detail), time = uishell_sidebar_string(row->time);
  detail = push_str8f(p->scratch, "%S%s%S", detail, detail.size && time.size ? " · " : "", time);
  F32 text_h = l->line*(detail.size ? 2 : 1), text_w = under ? w : w - (buttons_w ? buttons_w + l->space_m : 0);
  F32 h = text_h + 2*pad;
  UI_Box *box = uishell_table_page_choice(p, card, r2f32p(l->space_xs, *y + l->space_xs/2, text_w - l->space_xs, *y + h - l->space_xs/2), 0, l->radius_small, row, "row");
  F32 in = l->space_m - l->space_xs, top = pad - l->space_xs/2, in_x1 = text_w - 2*l->space_xs;
  uishell_table_page_text(l, box, r2f32p(in, top, in_x1, top + l->line), uishell_sidebar_string(row->title), l->font_strong, l->text, "title");
  uishell_table_page_text(l, box, r2f32p(in, top + l->line, in_x1, top + 2*l->line), detail, l->font, l->muted, "detail");
  F32 x0 = under ? l->space_m : w - l->space_m + l->space_xs - buttons_w, x = x0, button_y = under ? *y + h - pad : *y + floor_f32((h - l->control_h)/2);
  if(row->acting == WHEELHOUSE_ACTING_PENDING)
  {
    uishell_table_page_text(l, card, r2f32p(x, button_y, x + buttons_w, button_y + l->control_h), str8_lit("Sending…"), l->font, l->muted, "sending");
  }
  else for(U64 i = 0; i < row->buttons_len; i += 1)
  {
    String8 label = uishell_sidebar_string(row->buttons[i].label);
    F32 one = uishell_button_width(l, label);
    if(under && x > x0 && x + one > w - l->space_m) { x = x0; button_y += l->control_h + l->space_xs; }
    B32 pressed = 0;
    UI_Parent(card)
    { pressed = uishell_button_plain(l, r2f32p(x, button_y, x + one, button_y + l->control_h), label, push_str8f(p->scratch, "table_%llu_%S", (unsigned long long)i, uishell_sidebar_string(row->address)), 0, 0); }
    x += one + l->space_xs;
    if(!pressed) { continue; }
    if(row->buttons[i].runs)
    {
      char *error = 0;
      if(!wheelhouse_table_page_press(state->table, row->address, i, &error)) { uishell_acts_say(&state->page_acts, error); state->page_said = u64_hash_from_str8(uishell_sidebar_string(row->address)); }
      rd_request_frame();
    }
    else { uishell_table_page_ask(p, row, i); }
  }
  if(under) { h = button_y - *y + l->control_h + l->space_xs + pad; }
  U64 hash = u64_hash_from_str8(uishell_sidebar_string(row->address));
  B32 asking = state->page_asking == hash;
  String8 said = row->acting == WHEELHOUSE_ACTING_FAILED ? uishell_sidebar_string(row->reason) :
                 state->page_said == hash ? str8(state->page_acts.error, state->page_acts.error_size) : str8_zero();
  if(said.size && !asking)
  {
    h += uishell_text(l, card, v2f32(l->space_m, *y + h - pad/2), w - 2*l->space_m, said, l->refusal, push_str8f(p->scratch, "table_said_%llx", (unsigned long long)hash), 0) + pad/2;
  }
  *y += h;
  UIShell_SidebarState *sidebar = uishell_sidebar_window_state(cfg_node_from_id(uishell_regs()->window));
  if(asking && sidebar && sidebar->core)
  {
    UIShell_Acts acts = {0};
    F32 acts_h = uishell_acts_begin(&acts, &state->page_acts, l, card, &state->page_focus, sidebar->core, uishell_sidebar_string(row->address), state->table, w);
    uishell_acts_end(&acts, r2f32p(0, *y, w, *y + acts_h));
    *y += acts_h;
    if(state->page_enter && acts_h > 0)
    {
      state->page_enter = 0;
      uishell_page_focus(&state->page_focus, acts.first);
    }
  }
  if(!last)
  {
    UI_Parent(card) UI_Rect(r2f32p(l->space_m, *y, w - l->space_m, *y + 1)) UI_BackgroundColor(l->edge)
    { ui_build_box_from_key(UI_BoxFlag_Floating|UI_BoxFlag_DrawBackground, ui_key_zero()); }
    *y += 1;
  }
}

internal void
uishell_table_page_rows(UIShell_TablePage *p)
{
  UIShell_Look *l = p->look;
  // As tall as what is in it, which is known once that is built.
  UI_Box *card = uishell_card(l, p->root, r2f32p(p->x0, p->y, p->x1, p->y + 1), l->surface, str8_lit("table"), 0);
  F32 y = 0;
  for(U64 i = 0; i < p->shown.rows_len; i += 1) { uishell_table_page_row(p, card, &y, &p->shown.rows[i], i + 1 == p->shown.rows_len); }
  card->fixed_size.y = y;
  card->pref_size[Axis2_Y] = ui_px(y, 1);
  p->y += y;
}

////////////////////////////////
//~ Cards

internal void
uishell_table_page_cards(UIShell_TablePage *p)
{
  UIShell_Look *l = p->look;
  F32 gap = l->space_s, w = p->x1 - p->x0;
  U64 across = (U64)Max(1, floor_f32((w + gap)/(l->px*19 + gap)));
  F32 one = floor_f32((w - gap*(across - 1))/across), inner = one - 2*l->space_m;
  for(U64 first = 0; first < p->shown.rows_len; first += across)
  {
    U64 count = Min(across, p->shown.rows_len - first), lines = 1;
    B32 related = 0;
    UIShell_TextLines *titles = push_array(p->scratch, UIShell_TextLines, count);
    for(U64 i = 0; i < count; i += 1)
    {
      const WheelhouseTablePageRow *row = &p->shown.rows[first + i];
      titles[i] = uishell_text_lines(p->scratch, uishell_sidebar_string(row->title), l->font_strong, l->size, inner);
      lines = Max(lines, Min(titles[i].count, 2));
      related = related || row->related_len;
    }
    F32 h = 2*l->space_m + lines*l->line + 2*l->line + (related ? l->line : 0);
    for(U64 i = 0; i < count; i += 1)
    {
      const WheelhouseTablePageRow *row = &p->shown.rows[first + i];
      String8 title = uishell_sidebar_string(row->title);
      F32 x = p->x0 + i*(one + gap), y = l->space_m, x0 = l->space_m, x1 = l->space_m + inner;
      UI_Box *card = &ui_nil_box;
      UI_FillScope(uishell_part_fill(l, WHEELHOUSE_PART_CARD, l->surface, (Rng2F32){0})) UI_BackgroundColor(l->surface)
      {
        ui_set_next_border_color(l->edge);
        card = uishell_table_page_choice(p, p->root, r2f32p(x, p->y, x + one, p->y + h), UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder, l->radius_card, row, "card");
      }
      if(titles[i].count > 1)
      {
        // The second says where it is cut short.
        UI_Font(l->font_strong) { y += uishell_text(l, card, v2f32(x0, y), inner, str8_substr(title, titles[i].v[0]), l->text, str8_lit("title_first"), 0); }
        title = str8_skip(title, titles[i].v[1].min);
      }
      uishell_table_page_text(l, card, r2f32p(x0, y, x1, y + l->line), title, l->font_strong, l->text, "title");
      y += l->line;
      uishell_table_page_text(l, card, r2f32p(x0, y, x1, y + l->line), uishell_sidebar_string(row->detail), l->font, l->muted, "detail");
      y += l->line;
      String8 state = uishell_sidebar_string(row->state);
      F32 state_w = Min(inner, uishell_text_width(l, l->font, state) + 1);
      uishell_table_page_text(l, card, r2f32p(x0, y, x0 + state_w, y + l->line), state, l->font, l->muted, "state");
      if(row->flags_len)
      {
        String8List flags = {0};
        for(U64 f = 0; f < row->flags_len; f += 1) { str8_list_push(p->scratch, &flags, uishell_sidebar_string(row->flags[f])); }
        StringJoin join = {.sep = str8_lit(" · ")};
        uishell_table_page_text(l, card, r2f32p(x0 + state_w + l->space_s, y, x1, y + l->line), str8_list_join(p->scratch, &flags, &join), l->font, l->refusal, "flags");
      }
      y += l->line;
      if(row->related_len)
      {
        String8List requests = {0};
        for(U64 r = 0; r < row->related_len; r += 1) { str8_list_push(p->scratch, &requests, uishell_sidebar_string(row->related[r])); }
        StringJoin join = {.sep = str8_lit("  ")};
        uishell_table_page_text(l, card, r2f32p(x0, y, x1, y + l->line), str8_list_join(p->scratch, &requests, &join), l->font, l->text, "related");
      }
    }
    p->y += h + gap;
  }
  p->y -= gap;
}

////////////////////////////////
//~ The page

// Opens what was chosen: in the workspace template its link names, else what
// the row is about in a workspace of its own, and the table in one.
internal void
uishell_table_page_open(UIShell_TablePage *p)
{
  CFG_Node *window = cfg_node_from_id(uishell_regs()->window);
  RD_ViewAddress view = p->ctx->settings.view;
  String8 opens = push_str8_copy(p->scratch, uishell_sidebar_string(p->shown.opens));
  if(p->all)
  {
    if(opens.size) { uishell_template_open(window, opens, str8_zero(), str8_zero(), str8_zero()); }
    else { uishell_cmd("open_table_workspace", .window = window->id, .string = uishell_table_page_whole(p->scratch, str8(p->state->name, p->state->name_size))); }
    return;
  }
  if(!p->chosen) { return; }
  String8 item = push_str8_copy(p->scratch, uishell_sidebar_string(p->chosen->address)), kind = push_str8_copy(p->scratch, uishell_sidebar_string(p->chosen->kind));
  UIShell_FollowSlot slot = uishell_follow_slot(view);
  if(!rd_view_address_is_nil(uishell_follow_follower(&slot)))
  {
    wheelhouse_table_select(p->state->table, uishell_sidebar_text(item));
    uishell_follow_clicked(view);
  }
  else if(opens.size) { uishell_template_open(window, opens, str8_zero(), str8_zero(), item); }
  else if(item.size && slot.sidebar)
  {
    WheelhouseEntity entity = uishell_sidebar_entity(push_str8_copy(p->scratch, uishell_table_source(view)), kind, item);
    UIShell_SidebarIntent intent = {.some = 1, .kind = WHEELHOUSE_INTENT_ACTIVATE, .entity = entity};
    char *error = 0;
    B32 ok = uishell_sidebar_intend(slot.sidebar, intent, &error);
    if(uishell_sidebar_result(slot.sidebar, ok, error))
    {
      UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(p->scratch, window);
      uishell_sidebar_effects(slot.sidebar, &split);
    }
  }
  rd_request_frame();
}

// Where its parts go: a reading column, or for cards with the pane to
// themselves all of it.
internal void
uishell_table_page_begin(UIShell_TablePage *p, B32 cards)
{
  UIShell_Look *l = p->look;
  Vec2F32 dim = dim_2f32(p->ctx->rect);
  RD_ViewState *vs = rd_view_state_from_view(p->ctx->settings.view);
  p->root = uishell_page_begin(l, dim, str8_lit("table"));
  Rng2F32 column = uishell_page(l, r2f32p(0, 0, dim.x, dim.y), 0).column;
  if(cards && !vs->stacked)
  {
    F32 margin = l->space_l + l->section_pad;
    column.x0 = margin, column.x1 = Max(margin + l->px*8, dim.x - margin);
  }
  p->x0 = column.x0, p->x1 = column.x1, p->y = column.y0;
}

internal void
uishell_table_page_end(UIShell_TablePage *p)
{
  UIShell_Look *l = p->look;
  F32 height = p->y + l->space_l + l->section_pad;
  uishell_page_end(l, p->root, &p->state->page_focus, height);
  rd_view_fit_height(p->ctx->settings.view, height);
}

internal void
uishell_table_page(WH_ViewContext *ctx, UIShell_TableState *state, F32 line)
{
  Temp scratch = scratch_begin(0, 0);
  RD_ViewAddress view = ctx->settings.view;
  UIShell_Look look = uishell_look();
  UIShell_TablePage page = {.ctx = ctx, .state = state, .look = &look, .scratch = scratch.arena}, *p = &page;
  String8 link = str8(state->name, state->name_size);

  uishell_table_prepare(view, state->table);
  U64 now = now_time_us();
  U64 wake = wheelhouse_table_frame(state->table, dim_2f32(ctx->rect).x, 2*line, now);
  state->frame = rd_state->frame_index;
  uishell_table_report(view, state->table);
  for(BinnacleEffect effect; binnacle_grid_poll_effect(wheelhouse_table_grid(state->table), &effect);) {}
  wheelhouse_table_page(state->table, uishell_table_provider(link), &p->shown);

  uishell_table_page_begin(p, p->shown.cards);
  uishell_table_page_title(p, uishell_sidebar_string(p->shown.title));
  String8 status = push_str8_copy(scratch.arena, uishell_table_text(wheelhouse_table_status(state->table)));
  if(status.size) { uishell_table_page_line(p, status, look.muted, str8_lit("table_status")); }
  if(p->shown.rows_len)
  {
    p->y += look.space_xs;
    if(p->shown.cards) { uishell_table_page_cards(p); }
    else { uishell_table_page_rows(p); }
  }
  else if(!status.size) { uishell_table_page_line(p, uishell_table_text(wheelhouse_table_list_empty(state->table)), look.muted, str8_lit("table_empty")); }
  uishell_table_page_end(p);
  if(wake != WHEELHOUSE_TABLE_NEVER) { rd_request_frame_at(now + wake); }
  uishell_table_page_open(p);
  scratch_end(scratch);
}

// The table `link` names, which no server has answered for yet.
internal void
uishell_table_page_waiting(WH_ViewContext *ctx, UIShell_TableState *state, String8 link)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_Look look = uishell_look();
  UIShell_TablePage page = {.ctx = ctx, .state = state, .look = &look, .scratch = scratch.arena}, *p = &page;
  B32 none = uishell_subscriptions.first == 0;
  uishell_table_page_begin(p, 0);
  uishell_table_page_title(p, uishell_store_page_param(scratch.arena, link, str8_lit("title")));
  Vec2F32 end = {0};
  p->y += uishell_text(&look, p->root, v2f32(p->x0, p->y), p->x1 - p->x0, none ? str8_lit("No fleet is connected.") : str8_lit("Connecting…"), look.muted, str8_lit("table_waiting"), &end);
  if(none && uishell_link(&look, p->root, &end, p->x0, p->x1, &p->y, str8_lit("Connect to your fleet"), str8_lit("table_connect"))) { uishell_cmd("connect"); }
  uishell_table_page_end(p);
  scratch_end(scratch);
}
