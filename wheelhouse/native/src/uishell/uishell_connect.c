// The connecting screen: what a person needs to join this machine to their
// fleet, and how each part stands (docs/mac-app.md). It adds and removes the
// Dashboard's subscriptions, which do the connecting.

// One fleet, as the page shows it.
typedef struct UIShell_ConnectFleet UIShell_ConnectFleet;
struct UIShell_ConnectFleet
{
  String8 id;
  String8 name;
  String8 status;
  U32 standing;
  B32 connected;
};

typedef struct UIShell_ConnectShown UIShell_ConnectShown;
struct UIShell_ConnectShown
{
  // Wheelhouse sets Tender up here; else the person does.
  B32 suite;
  WheelhouseSuiteView tender;
  UIShell_ConnectFleet *fleets;
  U64 fleet_count;
};

// What the person asked for; `text` lasts as long as the page's scratch.
typedef enum UIShell_ConnectAct
{
  UIShell_ConnectAct_Nothing,
  UIShell_ConnectAct_Connect,
  UIShell_ConnectAct_Remove,
  UIShell_ConnectAct_TryAgain,
}
UIShell_ConnectAct;

typedef struct UIShell_ConnectAsked UIShell_ConnectAsked;
struct UIShell_ConnectAsked
{
  UIShell_ConnectAct act;
  String8 text;
};

read_only global String8 uishell_connect_example = str8_lit_comp("tender/<fingerprint>:flotilla/http/<fleet>/<home>");

// Why `publication` can't be a fleet's, or nothing.
internal String8
uishell_connect_refusal(String8 publication)
{
  String8 scope = str8_lit("tender/");
  U64 colon = str8_find_needle(publication, 0, str8_lit(":"), 0);
  if(!publication.size) { return str8_lit("Paste the publication the fleet's owner gave you first."); }
  if(!str8_match(str8_prefix(publication, scope.size), scope, 0) || colon <= scope.size || colon + 1 >= publication.size ||
     str8_find_needle(publication, 0, str8_lit(" "), 0) < publication.size)
  { return str8_lit("That isn't a fleet's publication: it looks like tender/<fingerprint>:flotilla/http/<fleet>/<home>."); }
  return str8_zero();
}

// What a standing means to the person, and what to do about it.
internal String8
uishell_connect_advice(U32 standing, B32 connected)
{
  switch(standing)
  {
    default: { return connected ? str8_lit("Connected. The fleet's work is in the sidebar.") : str8_lit("Reached the fleet. Reading its work…"); }
    case WHEELHOUSE_STANDING_WAITING: { return str8_lit("Waiting for the fleet."); }
    case WHEELHOUSE_STANDING_NO_ROUTE:
    {
      return str8_lit("No route yet: this machine's Tender can't reach the fleet's. If they aren't paired, run `tender trust pair <ssh destination>` in a "
                      "terminal, with the address the fleet's owner gives you.");
    }
    case WHEELHOUSE_STANDING_NOT_ADMITTED:
    {
      return str8_lit("No permission yet: the fleet is there, and hasn't let this machine in. Send its owner the identity above. If they have added it, "
                      "check the publication with them.");
    }
  }
}

internal UIShell_ConnectAsked
uishell_connect_page(UIShell_ConnectViewState *v, UIShell_ConnectShown *shown, Vec2F32 dim, Arena *arena)
{
  UIShell_ConnectAsked asked = {0};
  UIShell_Look look = uishell_look(), *l = &look;
  UI_Box *root = uishell_page_begin(l, dim, str8_lit("connect"));
  Rng2F32 column = uishell_page(l, r2f32p(0, 0, dim.x, dim.y), 0).column;
  F32 x0 = column.x0, x1 = column.x1, w = x1 - x0, y = column.y0 + l->space_l;
  WheelhouseSuiteView *tender = &shown->tender;
  String8 key = uishell_sidebar_string(tender->key), fingerprint = uishell_sidebar_string(tender->fingerprint);

  UI_Parent(root) UI_Rect(r2f32p(x0, y, x1, y + l->line*1.6f)) UI_FontSize(l->size*1.5f) UI_TextPadding(0)
  { ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###connect_title"), str8_lit("Connect to your fleet")); }
  y += l->line*1.6f + l->space_s;

  //- Tender, while there is something to say about it.
  String8 stands = {0}, link = {0};
  Vec4F32 color = l->text;
  if(shown->suite && tender->tender == WHEELHOUSE_TENDER_AWAITING_APPROVAL)
  {
    stands = str8_lit("Turn on Tender in System Settings > General > Login Items. It carries the connection to your fleet; this page goes on once it is on.");
    link = str8_lit("Open Login Items");
  }
  else if(shown->suite && tender->tender == WHEELHOUSE_TENDER_FAILED)
  {
    stands = uishell_sidebar_string(tender->trouble);
    color = l->refusal;
    link = str8_lit("Try again");
  }
  else if(shown->suite && tender->tender == WHEELHOUSE_TENDER_PREPARING) { stands = str8_lit("Setting up Tender, which carries the connection to your fleet…"); }
  else if(!tender->answering) { stands = shown->suite ? str8_lit("Waiting for Tender to answer…") : str8_lit("This build sets up no Tender: run one to connect to a fleet elsewhere."); }
  if(stands.size)
  {
    Vec2F32 end = {0};
    y += l->space_s;
    y += uishell_text(l, root, v2f32(x0, y), w, stands, color, str8_lit("connect_tender"), &end);
    if(link.size && uishell_link(l, root, end, x0, x1, &y, link, str8_lit("connect_tender"))) { asked.act = UIShell_ConnectAct_TryAgain; }
  }

  //- Who this machine is.
  if(fingerprint.size)
  {
    y += l->space_l;
    y += uishell_text(l, root, v2f32(x0, y), w, str8_lit("This machine's Tender identity. The fleet's owner needs it to let you in."), l->muted, str8_lit("connect_identity"), 0) + l->space_s;
    String8 copy = v->copied ? str8_lit("Copied") : str8_lit("Copy");
    F32 inner = w - 2*l->space_m, card_y = l->space_m;
    UI_Box *card = uishell_card(l, root, r2f32p(x0, y, x1, y), l->surface, str8_lit("connect_identity"), 0);
    card_y += uishell_text(l, card, v2f32(l->space_m, card_y), inner, push_str8f(arena, "fingerprint %S", fingerprint), l->text, str8_lit("connect_fingerprint"), 0);
    card_y += uishell_text(l, card, v2f32(l->space_m, card_y), inner, push_str8f(arena, "key %S", key), l->text, str8_lit("connect_key"), 0) + l->space_s;
    F32 copy_w = uishell_button_width(l, copy);
    UI_Parent(card) if(uishell_button_primary(l, r2f32p(l->space_m, card_y, l->space_m + copy_w, card_y + l->control_h), copy, str8_lit("connect_copy"), 0))
    {
      wm_set_clipboard_text(push_str8f(arena, "fingerprint %S\nkey %S\n", fingerprint, key));
      v->copied = 1;
      rd_request_frame();
    }
    card_y += l->control_h + l->space_m;
    card->fixed_size.y = card_y;
    y += card_y;
  }

  //- The fleets it connects to.
  for(U64 i = 0; i < shown->fleet_count; i += 1)
  {
    UIShell_ConnectFleet *fleet = &shown->fleets[i];
    String8 id = push_str8f(arena, "connect_fleet_%llu", (unsigned long long)i);
    F32 inner = w - 2*l->space_m, card_y = l->space_m;
    y += l->space_l;
    UI_Box *card = uishell_card(l, root, r2f32p(x0, y, x1, y), l->surface, id, 0);
    card_y += uishell_text(l, card, v2f32(l->space_m, card_y), inner, fleet->name, l->text, push_str8f(arena, "%S_name", id), 0) + l->space_s;
    card_y += uishell_text(l, card, v2f32(l->space_m, card_y), inner, uishell_connect_advice(fleet->standing, fleet->connected), l->text, push_str8f(arena, "%S_advice", id), 0);
    if(fleet->status.size)
    { card_y += l->space_xs + uishell_text(l, card, v2f32(l->space_m, card_y + l->space_xs), inner, fleet->status, l->muted, push_str8f(arena, "%S_status", id), 0); }
    card_y += l->space_s;
    F32 remove_w = uishell_button_width(l, str8_lit("Remove"));
    // Its text under the text above, its wash around it.
    F32 remove_x = l->space_m - floor_f32(l->px*0.9f);
    UI_Parent(card) if(uishell_button_quiet(l, r2f32p(remove_x, card_y, remove_x + remove_w, card_y + l->control_h), str8_lit("Remove"), push_str8f(arena, "%S_remove", id)))
    { asked = (UIShell_ConnectAsked){UIShell_ConnectAct_Remove, fleet->id}; }
    card_y += l->control_h + l->space_s;
    card->fixed_size.y = card_y;
    y += card_y;
  }

  //- Another.
  y += l->space_l;
  y += uishell_text(l, root, v2f32(x0, y), w, shown->fleet_count ? str8_lit("Connect to another fleet") : str8_lit("Your fleet's publication, from its owner"), l->muted,
                    str8_lit("connect_publication_label"), 0) + l->space_s;
  String8 connect = str8_lit("Connect");
  F32 connect_w = uishell_button_width(l, connect);
  UIShell_TextBoxParams params = {
    .id = str8_lit("connect_publication"),
    .focus = root->key,
    .width = w - 2*l->space_m,
    .max_lines = 4,
    .placeholder = uishell_connect_example,
    .page = &v->focus,
  };
  // A zeroed state's cursor is nowhere: a text's starts at line and column 1.
  if(v->publication.cursor.line == 0) { uishell_text_box_clear(&v->publication); }
  U64 before = v->publication.size;
  UIShell_TextBoxFrame field = uishell_text_box_keys(l, &v->publication, &params, arena);
  if(v->publication.size != before) { v->refusal = str8_zero(); }
  F32 card_h = l->space_m + field.height + l->space_s + l->control_h + l->space_s;
  B32 go = field.enter;
  UI_Box *card = uishell_card(l, root, r2f32p(x0, y, x1, y + card_h), l->surface, str8_lit("connect_publication"), 0);
  UI_Parent(card)
  {
    uishell_text_box_build(l, &v->publication, &field, r2f32p(l->space_m, l->space_m, l->space_m + params.width, l->space_m + field.height));
    F32 button_y = card_h - l->space_s - l->control_h;
    go = uishell_button_primary(l, r2f32p(w - l->space_s - connect_w, button_y, w - l->space_s, button_y + l->control_h), connect, str8_lit("connect_go"), 0) || go;
  }
  y += card_h;
  if(go)
  {
    String8 publication = str8_skip_chop_whitespace(uishell_text_box_text(&v->publication));
    v->refusal = uishell_connect_refusal(publication);
    for(U64 i = 0; i < shown->fleet_count; i += 1)
    { if(str8_match(shown->fleets[i].name, publication, 0)) { v->refusal = str8_lit("Wheelhouse connects to that fleet already."); } }
    if(!v->refusal.size)
    {
      asked = (UIShell_ConnectAsked){UIShell_ConnectAct_Connect, push_str8_copy(arena, publication)};
      uishell_text_box_clear(&v->publication);
    }
    rd_request_frame();
  }
  if(v->refusal.size)
  { y += l->space_s + uishell_text(l, root, v2f32(x0, y + l->space_s), w, v->refusal, l->refusal, str8_lit("connect_refusal"), 0); }
  uishell_page_end(l, root, &v->focus, y + l->space_l);
  return asked;
}

WH_VIEW_UI_FUNCTION_DEF(connect)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_ConnectViewState *v = wh_view_state(ctx, UIShell_ConnectViewState);
  UIShell_ConnectShown shown = {.suite = uishell_suite.handle != 0, .tender = uishell_suite.view};
  shown.fleets = push_array(scratch.arena, UIShell_ConnectFleet, uishell_subscriptions.count);
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next)
  {
    shown.fleets[shown.fleet_count++] = (UIShell_ConnectFleet){
      .id = s->id, .name = uishell_subscription_name(s), .status = s->status, .standing = s->standing, .connected = s->tables && !s->stale,
    };
  }
  UIShell_ConnectAsked asked = uishell_connect_page(v, &shown, dim_2f32(ctx->rect), scratch.arena);
  // Commands, as a change to the Dashboard is made between frames.
  switch(asked.act)
  {
    case UIShell_ConnectAct_Nothing: {}break;
    case UIShell_ConnectAct_Connect: { uishell_cmd("add_flotilla_subscription", .string = asked.text); }break;
    case UIShell_ConnectAct_Remove: { uishell_cmd("remove_subscription", .string = asked.text); }break;
    case UIShell_ConnectAct_TryAgain: { if(uishell_suite.handle) { wheelhouse_suite_retry(uishell_suite.handle); } }break;
  }
  scratch_end(scratch);
}

// The selected workspace's connecting screen, opened if it has none.
internal void
uishell_connect_open(void)
{
  Temp scratch = scratch_begin(0, 0);
  CFG_Node *window = cfg_node_from_id(uishell_regs()->window);
  if(window == &cfg_nil_node) { window = cfg_node_from_id(rd_state->last_focused_window); }
  UIShell_MaterializedWorkspace *workspace = window == &cfg_nil_node ? 0 : uishell_root_controlled_split_from_window(scratch.arena, window).inventory.selected;
  RD_PanelTree tree = workspace ? workspace->mount.panel_tree : (RD_PanelTree){&rd_nil_panel_node, &rd_nil_panel_node};
  for(RD_PanelNode *panel = tree.root; panel != &rd_nil_panel_node; panel = rd_panel_node_rec__depth_first_pre(tree.root, panel).next)
  {
    for(RD_ViewAddressNode *tab = panel->tabs.first; tab != 0; tab = tab->next)
    {
      if(!str8_match(rd_cfg_from_view(tab->v)->string, str8_lit("connect"), 0)) { continue; }
      UIShell_RegsScope(.panel = panel->address, .view = tab->v, .tab = tab->v)
      {
        uishell_push_cmd_current(str8_lit("focus_tab"));
        uishell_push_cmd_current(str8_lit("focus_panel"));
      }
      scratch_end(scratch);
      return;
    }
  }
  UIShell_RegsScope(.string = str8_lit("connect"), .expr = str8_zero()) { uishell_push_cmd_current(str8_lit("build_tab")); }
  scratch_end(scratch);
}
