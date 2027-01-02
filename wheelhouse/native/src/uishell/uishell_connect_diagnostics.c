// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Fleets (docs/mac-app.md), headless, over canned joins and
// standings.
// With --connect_page_screenshots:DIR it writes each state as PPMs, light and
// dark, at a narrow and a wide pane.

typedef enum UIShell_ConnectShot
{
  // Nothing joined.
  UIShell_ConnectShot_Preparing,
  UIShell_ConnectShot_Approval,
  UIShell_ConnectShot_Failed,
  UIShell_ConnectShot_NewInstall,
  UIShell_ConnectShot_NotAMessage,
  // The list.
  UIShell_ConnectShot_List,
  UIShell_ConnectShot_None,
  UIShell_ConnectShot_NoRoute,
  UIShell_ConnectShot_NotAdmitted,
  UIShell_ConnectShot_Misnamed,
  UIShell_ConnectShot_Connected,
  // Joining.
  UIShell_ConnectShot_Join,
  UIShell_ConnectShot_Invite,
  UIShell_ConnectShot_SendReply,
  UIShell_ConnectShot_Waiting,
  UIShell_ConnectShot_Reached,
  UIShell_ConnectShot_In,
  UIShell_ConnectShot_NotJoined,
  // Letting someone in.
  UIShell_ConnectShot_LetIn,
  UIShell_ConnectShot_Approve,
  UIShell_ConnectShot_Approved,
  UIShell_ConnectShot_TurnedAway,
  UIShell_ConnectShot_COUNT,
}
UIShell_ConnectShot;

global char *uishell_connect_shot_names[] = {"preparing", "approval", "failed", "new-install", "not-a-message", "list", "no-fleet", "no-route", "no-permission", "wrong-name",
  "connected", "join", "invite", "send-reply", "waiting", "reached", "in", "not-joined", "let-in", "approve", "approved", "turned-away"};
StaticAssert(ArrayCount(uishell_connect_shot_names) == UIShell_ConnectShot_COUNT, uishell_connect_shot_names_check);

#define ConnectDiagPrint "3103dcb4a6bff3c801478b32bb3133e3ab74bec63facb0e8ccf65ceaa10fca17"
#define ConnectDiagFleet "tender/9d1e77aa40c25be8130fd6c5b4a39281706f5e4d3c2b1a09f8e7d6c5b4a39281:flotilla/http/lab/deef2f57d95974e019692ce4a2ebc857"

#define ConnectDiagCode "4821 0937 5516 2204 7689 1350"
#define ConnectDiagReply "tender://reply/1/pmZpbnZpdGVYIH2VrR9n3bUu5wXk0c1aTq"

typedef struct UIShell_ConnectDiag UIShell_ConnectDiag;
struct UIShell_ConnectDiag
{
  RD_WindowState *ws;
  UI_Theme *theme;
  Vec2F32 dim, mouse;
  UI_AnimationInfo animation;
  Arena *arena;
  UIShell_ConnectViewState view;
  UIShell_ConnectFleet fleets[3];
  WheelhouseJoinView joins[2];
  UIShell_ConnectShown shown;
  // What the page last asked for.
  UIShell_ConnectAsked asked;
};

global String8 uishell_connect_diag_screenshots_dir;

internal void
uishell_connect_diag_event(UIShell_ConnectDiag *d, UI_Event *event)
{
  Temp scratch = scratch_begin(&d->arena, 1);
  UI_EventNode node = {0};
  UI_EventList events = {0};
  if(event) { node.v = *event; events = (UI_EventList){&node, &node, 1}; }
  ui_begin_build(d->ws->os, &events, &d->ws->ui->icon_info, d->theme, &d->animation, 1.f/60, 1.f/60);
  ui_state->mouse = d->mouse;
  ui_state->root->fixed_size = d->dim;
  UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
  {
    UIShell_ConnectAsked asked = uishell_connect_page(&d->view, &d->shown, d->dim, scratch.arena);
    if(asked.act) { d->asked = (UIShell_ConnectAsked){asked.act, push_str8_copy(d->arena, asked.text), push_str8_copy(d->arena, asked.computer)}; }
  }
  ui_end_build();
  scratch_end(scratch);
}

internal void
uishell_connect_diag_frames(UIShell_ConnectDiag *d, U32 count)
{
  for(U32 i = 0; i < count; i += 1) { uishell_connect_diag_event(d, 0); }
}

internal void
uishell_connect_diag_state(UIShell_ConnectDiag *d, UIShell_ConnectShot shot)
{
  uishell_connect_release(&d->view);
  MemoryZeroStruct(&d->view);
  MemoryZeroStruct(&d->asked);
  d->mouse = v2f32(-100, -100);
  UI_State *fresh = ui_state_alloc();
  ui_state_release(d->ws->ui);
  d->ws->ui = fresh;
  ui_select_state(fresh);
  d->shown = (UIShell_ConnectShown){.suite = 1, .tender = {.tender = WHEELHOUSE_TENDER_READY, .answering = 1}};
  if(shot >= UIShell_ConnectShot_NewInstall) { d->shown.tender.fingerprint = uishell_sidebar_text(str8_lit(ConnectDiagPrint)); }
  else
  {
    d->shown.tender.answering = 0;
    d->shown.tender.tender = shot == UIShell_ConnectShot_Preparing ? WHEELHOUSE_TENDER_PREPARING :
                             shot == UIShell_ConnectShot_Approval ? WHEELHOUSE_TENDER_AWAITING_APPROVAL : WHEELHOUSE_TENDER_FAILED;
    if(shot == UIShell_ConnectShot_Failed)
    { d->shown.tender.trouble = uishell_sidebar_text(str8_lit("Tender could not be installed in ~/Applications: No space left on device")); }
  }
  WheelhouseText lab = uishell_sidebar_text(str8_lit("lab")), ada = uishell_sidebar_text(str8_lit("ada")), grace = uishell_sidebar_text(str8_lit("grace"));
  WheelhouseText studio = uishell_sidebar_text(str8_lit("Grace's Studio")), code = uishell_sidebar_text(str8_lit(ConnectDiagCode));

  d->shown.fleets = d->fleets;
  d->fleets[0] = (UIShell_ConnectFleet){.id = str8_lit("fleet-1"), .name = str8_lit("lab"), .publication = str8_lit(ConnectDiagFleet)};
  UIShell_ConnectFleet *fleet = &d->fleets[0];
  d->shown.fleet_count = shot >= UIShell_ConnectShot_NoRoute && shot <= UIShell_ConnectShot_Connected;
  switch(shot)
  {
    default: {}break;
    case UIShell_ConnectShot_NoRoute:
    {
      fleet->standing = WHEELHOUSE_STANDING_NO_ROUTE;
      fleet->status = str8_lit("waiting: no route to its host: this machine's Tender isn't paired with it");
    }break;
    case UIShell_ConnectShot_NotAdmitted:
    {
      fleet->standing = WHEELHOUSE_STANDING_NOT_ADMITTED;
      fleet->status = str8_lit("waiting: its host's Tender doesn't trust this machine's");
    }break;
    case UIShell_ConnectShot_Misnamed:
    {
      fleet->name = str8_lit("deef2f57");
      fleet->standing = WHEELHOUSE_STANDING_MISNAMED;
      fleet->status = str8_lit("waiting: its host offers this machine no such publication, but does offer " ConnectDiagFleet ": check the name");
    }break;
    case UIShell_ConnectShot_Connected: { fleet->connected = 1; }break;
    case UIShell_ConnectShot_List:
    {
      d->fleets[0] = (UIShell_ConnectFleet){.id = str8_lit("fleet-1"), .name = str8_lit("home"), .publication = str8_lit("tender/1:flotilla/http/home/kiwi"), .connected = 1};
      d->fleets[1] = (UIShell_ConnectFleet){.id = str8_lit("fleet-2"), .name = str8_lit("lab"), .publication = str8_lit(ConnectDiagFleet), .standing = WHEELHOUSE_STANDING_TAKEN_OUT,
                                            .status = str8_lit("waiting: its host's Tender doesn't trust this machine's")};
      d->shown.fleet_count = 2;
    }break;
  }

  WheelhouseOpenedView *opened = &d->shown.opened;
  if(shot == UIShell_ConnectShot_NotAMessage)
  { opened->trouble = uishell_sidebar_text(str8_lit("That isn't an invite or a reply. They start with tender://invite/ and tender://reply/: copy the whole of it.")); }
  if(shot == UIShell_ConnectShot_Invite || shot == UIShell_ConnectShot_NotJoined || shot >= UIShell_ConnectShot_Approve)
  {
    *opened = (WheelhouseOpenedView){
      .opened = shot == UIShell_ConnectShot_Invite ? WHEELHOUSE_OPENED_INVITE : shot == UIShell_ConnectShot_NotJoined ? WHEELHOUSE_OPENED_NOT_JOINED :
                shot == UIShell_ConnectShot_Approve ? WHEELHOUSE_OPENED_REPLY : shot == UIShell_ConnectShot_Approved ? WHEELHOUSE_OPENED_APPROVED : WHEELHOUSE_OPENED_TURNED_AWAY,
      .link = uishell_sidebar_text(str8_lit("tender://1")), .fleet = lab, .inviter = ada, .person = grace, .computer = studio, .invited = grace,
      .invited_on = uishell_sidebar_text(str8_lit("2026-12-31")), .fingerprint = uishell_sidebar_text(str8_lit(ConnectDiagPrint)),
    };
    if(shot == UIShell_ConnectShot_Approve) { opened->check = code; }
    d->view.step = UIShell_ConnectStep_Opened;
  }
  d->shown.joins = d->joins;
  d->joins[0] = (WheelhouseJoinView){
    .stage = shot == UIShell_ConnectShot_SendReply ? WHEELHOUSE_JOIN_COMPARE : shot == UIShell_ConnectShot_In ? WHEELHOUSE_JOIN_IN : WHEELHOUSE_JOIN_WAITING,
    .reached = shot == UIShell_ConnectShot_Reached, .fleet = lab, .inviter = ada, .person = grace, .computer = studio,
    .reply = uishell_sidebar_text(str8_lit(ConnectDiagReply)), .check = code, .fingerprint = uishell_sidebar_text(str8_lit(ConnectDiagPrint)),
  };
  if(shot >= UIShell_ConnectShot_SendReply && shot <= UIShell_ConnectShot_In)
  {
    d->shown.join_count = 1;
    d->view.step = UIShell_ConnectStep_Join;
    d->view.join = uishell_connect_join_key(&d->joins[0]);
  }
  if(shot == UIShell_ConnectShot_List)
  {
    d->joins[1] = d->joins[0];
    d->joins[1].fleet = uishell_sidebar_text(str8_lit("staging"));
    d->joins[0].stage = WHEELHOUSE_JOIN_IN;
    d->joins[0].reply = uishell_sidebar_text(str8_lit("tender://reply/1/home"));
    d->joins[0].door = uishell_sidebar_text(d->fleets[0].publication);
    d->shown.join_count = 2;
  }
  if(shot == UIShell_ConnectShot_None) { d->view.step = UIShell_ConnectStep_List; }
  if(shot == UIShell_ConnectShot_Join) { d->view.step = UIShell_ConnectStep_Paste; }
  if(shot == UIShell_ConnectShot_LetIn) { d->view.step = UIShell_ConnectStep_LetIn; }
  uishell_connect_diag_frames(d, 3);
}

internal B32
uishell_connect_diag_click_box(UIShell_ConnectDiag *d, UI_Box *box)
{
  if(ui_box_is_nil(box)) { return 0; }
  d->mouse = center_2f32(box->rect);
  uishell_connect_diag_frames(d, 1);
  uishell_connect_diag_event(d, &(UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = d->mouse});
  uishell_connect_diag_event(d, &(UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = d->mouse});
  d->mouse = v2f32(-100, -100);
  uishell_connect_diag_frames(d, 3);
  return 1;
}

internal B32
uishell_connect_diag_click(UIShell_ConnectDiag *d, String8 id)
{
  return uishell_connect_diag_click_box(d, uishell_parts_diag_box(id));
}

// Whether the boxes' text, read down the page, holds `text`: wrapped lines
// are joined as they were broken.
internal B32
uishell_connect_diag_says(String8 text)
{
  Temp scratch = scratch_begin(0, 0);
  String8List said = {0};
  for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
  { str8_list_push(scratch.arena, &said, ui_box_display_string(b)); }
  String8 all = str8_list_join(scratch.arena, &said, 0);
  B32 found = str8_find_needle(all, 0, text, 0) < all.size;
  scratch_end(scratch);
  return found;
}

internal void
uishell_connect_diag_type(UIShell_ConnectDiag *d, String8 text)
{
  uishell_connect_diag_click_box(d, ui_box_from_key(d->view.message.key));
  uishell_connect_diag_event(d, &(UI_Event){.kind = UI_EventKind_Text, .string = text});
  uishell_connect_diag_frames(d, 2);
}

#define ConnectCheck(condition, label) do { if(!(condition)) { fprintf(stderr, "FAIL connect page: %s (line %d)\n", label, __LINE__); failures++; } \
                                            else { fprintf(stderr, "PASS connect page: %s\n", label); } } while(0)

internal B32
uishell_connect_page_diagnostics(RD_WindowState *ws)
{
  U32 failures = 0;
  Arena *arena = arena_alloc();
  UI_State *saved_ui = ui_state, *saved_window_ui = ws->ui;
  ws->ui = ui_state_alloc();
  ui_select_state(ws->ui);
  UIShell_ConnectDiag diag = {.ws = ws, .theme = ws->theme, .dim = v2f32(960, 900), .arena = arena, .animation = {.scroll_animation_rate = 1}}, *d = &diag;
  String8 go = str8_lit("###connect_go_button");

  uishell_connect_diag_state(d, UIShell_ConnectShot_Approval);
  ConnectCheck(uishell_connect_diag_says(str8_lit("Login Items")), "Tender waiting for approval says where to give it");
  uishell_connect_diag_click(d, str8_lit("###connect_tender_link"));
  ConnectCheck(d->asked.act == UIShell_ConnectAct_TryAgain, "its link opens the place again");

  uishell_connect_diag_state(d, UIShell_ConnectShot_Failed);
  ConnectCheck(uishell_connect_diag_says(str8_lit("No space left on device")), "a Tender that couldn't be set up says why");
  uishell_connect_diag_click(d, str8_lit("###connect_tender_link"));
  ConnectCheck(d->asked.act == UIShell_ConnectAct_TryAgain, "Try again tries again");

  // Every step is the whole page, and only the first has the paste box.
  for(U32 shot = 0; shot < UIShell_ConnectShot_COUNT; shot += 1)
  {
    uishell_connect_diag_state(d, shot);
    B32 pastes = shot < UIShell_ConnectShot_List || shot == UIShell_ConnectShot_Join || shot == UIShell_ConnectShot_LetIn;
    B32 lists = shot >= UIShell_ConnectShot_List && shot <= UIShell_ConnectShot_Connected;
    ConnectCheck(ui_box_is_nil(uishell_parts_diag_box(go)) == !pastes && ui_box_is_nil(uishell_parts_diag_box(str8_lit("###connect_join_a_fleet_button"))) == !lists,
                 push_str8f(arena, "%s shows its own step alone", uishell_connect_shot_names[shot]).str);
    B32 back = !lists && !(shot < UIShell_ConnectShot_List);
    ConnectCheck(ui_box_is_nil(uishell_parts_diag_box(str8_lit("###connect_back_button"))) == !back, "with a way back where there is a list to go back to");
    if(!back) { continue; }
    uishell_connect_diag_click(d, str8_lit("###connect_back_button"));
    ConnectCheck(d->view.step == UIShell_ConnectStep_List && d->asked.act == UIShell_ConnectAct_Close, "which stops nothing");
  }
  uishell_connect_diag_state(d, UIShell_ConnectShot_NewInstall);
  ConnectCheck(uishell_connect_diag_says(str8_lit("Join a fleet")), "with no fleet the page opens on joining");
  uishell_connect_diag_click(d, str8_lit("###connect_close_button"));
  ConnectCheck(uishell_connect_diag_says(str8_lit("is in no fleet")), "Not now leaves it for the list");

  uishell_connect_diag_state(d, UIShell_ConnectShot_NewInstall);
  uishell_connect_diag_click(d, go);
  ConnectCheck(d->asked.act == UIShell_ConnectAct_Nothing, "nothing pasted opens nothing");
  uishell_connect_diag_type(d, str8_lit("tender://invite/1/abc\n"));
  uishell_connect_diag_click(d, go);
  ConnectCheck(d->asked.act == UIShell_ConnectAct_Open && str8_match(d->asked.text, str8_lit("tender://invite/1/abc"), 0), "an invite pasted is opened");
  uishell_connect_diag_state(d, UIShell_ConnectShot_NewInstall);
  uishell_connect_diag_type(d, str8_lit(" " ConnectDiagFleet " "));
  uishell_connect_diag_click(d, go);
  ConnectCheck(d->asked.act == UIShell_ConnectAct_Connect && str8_match(d->asked.text, str8_lit(ConnectDiagFleet), 0) && uishell_text_field_text(&d->view.message).size == 0 && d->view.step == UIShell_ConnectStep_List,
               "a publication, spaces around it or not, is connected to");
  uishell_connect_diag_state(d, UIShell_ConnectShot_NewInstall);
  uishell_connect_diag_type(d, str8_lit(ConnectDiagFleet));
  uishell_connect_diag_event(d, &(UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Return, .slot = UI_EventActionSlot_Accept});
  ConnectCheck(d->asked.act == UIShell_ConnectAct_Connect, "Enter connects");

  // An invite that opens has the page; one that doesn't says why where it was pasted.
  uishell_connect_diag_state(d, UIShell_ConnectShot_Invite);
  WheelhouseOpenedView invite = d->shown.opened;
  uishell_connect_diag_state(d, UIShell_ConnectShot_NewInstall);
  uishell_connect_diag_type(d, str8_lit("tender://invite/1/abc"));
  uishell_connect_diag_click(d, go);
  ConnectCheck(d->view.step == UIShell_ConnectStep_Start, "an invite that can't be opened leaves the page as it was");
  uishell_connect_diag_click(d, go);
  d->shown.opened.busy = 1;
  d->view.opening = 1;
  uishell_connect_diag_frames(d, 2);
  d->shown.opened = invite;
  uishell_connect_diag_frames(d, 2);
  ConnectCheck(d->view.step == UIShell_ConnectStep_Opened && uishell_connect_diag_says(str8_lit("Join lab?")), "one that opens is the next step");
  uishell_connect_diag_click(d, str8_lit("###connect_join_button"));
  d->shown.opened = (WheelhouseOpenedView){0};
  d->joins[0].stage = WHEELHOUSE_JOIN_COMPARE;
  d->shown.join_count = 1;
  uishell_connect_diag_frames(d, 2);
  ConnectCheck(uishell_connect_diag_says(str8_lit("Send ada the reply")), "joining goes on to its reply");
  d->joins[0].stage = WHEELHOUSE_JOIN_WAITING;
  uishell_connect_diag_frames(d, 2);
  ConnectCheck(uishell_connect_diag_says(str8_lit("Waiting for ada")), "then waits");
  d->joins[0].stage = WHEELHOUSE_JOIN_IN;
  uishell_connect_diag_frames(d, 2);
  ConnectCheck(uishell_connect_diag_says(str8_lit("You're in lab")), "then says it is in");

  // The list.
  uishell_connect_diag_state(d, UIShell_ConnectShot_List);
  ConnectCheck(uishell_connect_diag_says(str8_lit("You are grace, on this computer as Grace's Studio")), "a fleet joined by an invite says who you are in it");
  ConnectCheck(uishell_connect_diag_says(str8_lit("no longer has permission. Someone in lab can let it back in")) && !uishell_connect_diag_says(str8_lit("isn't open to")),
               "one that took this computer out says so");
  ConnectCheck(uishell_connect_diag_says(str8_lit("Waiting for ada to approve")), "one still being joined is there too");
  ConnectCheck(!uishell_connect_diag_says(str8_lit("flotilla/http")), "none by its address");
  uishell_connect_diag_click(d, str8_lit("###connect_join_1_button"));
  ConnectCheck(d->view.step == UIShell_ConnectStep_Join && uishell_connect_diag_says(str8_lit("doesn't stop it")), "Continue goes on where that join was");
  uishell_connect_diag_state(d, UIShell_ConnectShot_List);
  uishell_connect_diag_click(d, str8_lit("###connect_join_a_fleet_button"));
  ConnectCheck(d->view.step == UIShell_ConnectStep_Paste, "Join a fleet starts joining");
  uishell_connect_diag_state(d, UIShell_ConnectShot_List);
  uishell_connect_diag_click(d, str8_lit("###connect_let_in_button"));
  ConnectCheck(d->view.step == UIShell_ConnectStep_LetIn && uishell_connect_diag_says(str8_lit("tender://reply/")), "Let someone in asks for their reply");

  uishell_connect_diag_state(d, UIShell_ConnectShot_NoRoute);
  ConnectCheck(uishell_connect_diag_says(str8_lit("can't reach it")) && !uishell_connect_diag_says(str8_lit("permission")) &&
               uishell_connect_diag_says(str8_lit("invite")), "without a route it says so, and that an invite gives one");
  uishell_connect_diag_state(d, UIShell_ConnectShot_NotAdmitted);
  ConnectCheck(uishell_connect_diag_says(str8_lit("isn't open to this computer")) && !uishell_connect_diag_says(str8_lit("no longer")) &&
               !uishell_connect_diag_says(str8_lit(" yet")) && uishell_connect_diag_says(str8_lit(ConnectDiagPrint)),
               "refused, it doesn't guess whether it was let in before, and gives the identity to send");
  {
    UIShell_EditClipboard clip = {0};
    WM_ClipboardIO saved_clip = wm_clipboard_io;
    wm_clipboard_io = (WM_ClipboardIO){&clip, uishell_edit_clip_write, uishell_edit_clip_read};
    uishell_connect_diag_click(d, str8_lit("###connect_own_copy_button"));
    ConnectCheck(str8_match(wm_get_clipboard_text(arena), str8_lit(ConnectDiagPrint), 0), "Copy copies the fingerprint");
    uishell_connect_diag_state(d, UIShell_ConnectShot_SendReply);
    uishell_connect_diag_click(d, str8_lit("###connect_copy_button"));
    ConnectCheck(str8_match(wm_get_clipboard_text(arena), str8_lit(ConnectDiagReply), 0) && uishell_connect_diag_says(str8_lit("Copied")),
                 "Copy reply copies the whole reply, and says it has");
    wm_clipboard_io = saved_clip;
  }
  uishell_connect_diag_state(d, UIShell_ConnectShot_Misnamed);
  ConnectCheck(uishell_connect_diag_says(str8_lit("Wrong publication")) && !uishell_connect_diag_says(str8_lit("isn't open to")) &&
               uishell_connect_diag_says(str8_lit("does offer")), "a wrong name isn't a missing permission, and the right one is given");
  uishell_connect_diag_state(d, UIShell_ConnectShot_NewInstall);
  d->fleets[0].status = str8_lit("failed: \"fleet\" isn't a Tender publication, <scope>:<name>");
  d->shown.fleet_count = 1;
  uishell_connect_diag_frames(d, 3);
  ConnectCheck(uishell_connect_diag_says(str8_lit("isn't a Tender publication")) && !uishell_connect_diag_says(str8_lit("Reached.")),
               "a subscription that failed to start says why, and not that it reached anything");
  uishell_connect_diag_state(d, UIShell_ConnectShot_Connected);
  ConnectCheck(uishell_connect_diag_says(str8_lit("Connected")), "a connected fleet says so");
  uishell_connect_diag_click(d, str8_lit("###connect_fleet_0_button"));
  ConnectCheck(d->asked.act == UIShell_ConnectAct_Remove && str8_match(d->asked.text, str8_lit("fleet-1"), 0), "Remove removes that fleet");

  // Joining.
  uishell_connect_diag_state(d, UIShell_ConnectShot_Invite);
  ConnectCheck(uishell_connect_diag_says(str8_lit("Join lab?")) && uishell_connect_diag_says(str8_lit("ada invited you")), "an invite says to which fleet and by whom");
  uishell_connect_diag_click(d, str8_lit("###connect_join_button"));
  ConnectCheck(d->asked.act == UIShell_ConnectAct_Join && str8_match(d->asked.text, str8_lit("grace"), 0) && str8_match(d->asked.computer, str8_lit("Grace's Studio"), 0),
               "Join joins by the names filled in");
  uishell_connect_diag_click_box(d, ui_box_from_key(d->view.person.key));
  uishell_connect_diag_event(d, &(UI_Event){.kind = UI_EventKind_Text, .string = str8_lit("x")});
  uishell_connect_diag_frames(d, 2);
  uishell_connect_diag_click(d, str8_lit("###connect_join_button"));
  ConnectCheck(d->asked.text.size == 6, "a name written over stays, frame after frame");
  uishell_connect_diag_click(d, str8_lit("###connect_close_button"));
  ConnectCheck(d->asked.act == UIShell_ConnectAct_Close, "Not now puts it away");
  d->shown.opened.busy = 1;
  MemoryZeroStruct(&d->asked);
  uishell_connect_diag_frames(d, 1);
  uishell_connect_diag_click(d, str8_lit("###connect_join_button"));
  ConnectCheck(d->asked.act == UIShell_ConnectAct_Nothing, "while Tender is asked, nothing else is");

  uishell_connect_diag_state(d, UIShell_ConnectShot_SendReply);
  ConnectCheck(uishell_connect_diag_says(str8_lit("4821 0937 5516")) && uishell_connect_diag_says(str8_lit("2204 7689 1350")) && uishell_connect_diag_says(str8_lit("trusts nobody until")),
               "the whole code is shown with the reply, and nobody is trusted yet");
  ConnectCheck(!uishell_connect_diag_says(str8_lit("You're in")) && !uishell_connect_diag_says(str8_lit("Waiting for")), "it doesn't claim a match nobody confirmed");
  uishell_connect_diag_click(d, str8_lit("###connect_matches_button"));
  ConnectCheck(d->asked.act == UIShell_ConnectAct_Matches && str8_match(d->asked.text, str8_lit(ConnectDiagReply), 0), "It matches says so of that reply");
  uishell_connect_diag_click(d, str8_lit("###connect_differs_button"));
  ConnectCheck(d->asked.act == UIShell_ConnectAct_Differs, "It doesn't match says that");
  uishell_connect_diag_state(d, UIShell_ConnectShot_Waiting);
  ConnectCheck(uishell_connect_diag_says(str8_lit("by itself once ada approves it")) && !ui_box_is_nil(uishell_parts_diag_box(str8_lit("###connect_copy_button"))),
               "waiting still gives the reply to send");
  uishell_connect_diag_click(d, str8_lit("###connect_stop_button"));
  ConnectCheck(d->asked.act == UIShell_ConnectAct_Forget, "it can be given up");
  ConnectCheck(d->view.step == UIShell_ConnectStep_List, "which goes back to the list");
  uishell_connect_diag_state(d, UIShell_ConnectShot_Reached);
  ConnectCheck(uishell_connect_diag_says(str8_lit("hasn't let it in yet")) && uishell_connect_diag_says(str8_lit(ConnectDiagPrint)), "approved but not listed, it gives what to list");
  uishell_connect_diag_state(d, UIShell_ConnectShot_In);
  ConnectCheck(uishell_connect_diag_says(str8_lit("You're in lab")), "in, it says so");
  uishell_connect_diag_click(d, str8_lit("###connect_show_button"));
  ConnectCheck(d->asked.act == UIShell_ConnectAct_ShowFleet, "Show the fleet goes to it");
  ConnectCheck(d->view.step == UIShell_ConnectStep_List, "and leaves the page on the list");
  uishell_connect_diag_state(d, UIShell_ConnectShot_NotJoined);
  ConnectCheck(uishell_connect_diag_says(str8_lit("You haven't joined lab")), "another code joins nothing");

  // Approving.
  uishell_connect_diag_state(d, UIShell_ConnectShot_Approve);
  ConnectCheck(uishell_connect_diag_says(str8_lit("Let grace into lab?")) && uishell_connect_diag_says(str8_lit("Grace's Studio")) && uishell_connect_diag_says(str8_lit("31 December 2026, by ada")),
               "a reply says who, which computer, and when and by whom they were invited");
  ConnectCheck(uishell_connect_diag_says(str8_lit("4821 0937 5516")) && uishell_connect_diag_says(str8_lit("2204 7689 1350")), "with the whole code");
  ConnectCheck(!uishell_connect_diag_says(str8_lit("Invited as")), "a name that is the invite's is said once");
  uishell_connect_diag_click(d, str8_lit("###connect_matches_button"));
  ConnectCheck(d->asked.act == UIShell_ConnectAct_Approve, "It matches lets them in");
  uishell_connect_diag_click(d, str8_lit("###connect_differs_button"));
  ConnectCheck(d->asked.act == UIShell_ConnectAct_TurnAway, "It doesn't match turns them away");
  d->shown.opened.person = uishell_sidebar_text(str8_lit("ada. Code 4821 0937"));
  uishell_connect_diag_frames(d, 3);
  ConnectCheck(uishell_connect_diag_says(str8_lit("Let \xe2\x80\x9c" "ada. Code 4821 0937\xe2\x80\x9d into lab?")), "a name that isn't a plain word is quoted");
  ConnectCheck(uishell_connect_diag_says(str8_lit("Invited as")), "another name than the invite's shows both");
  uishell_connect_diag_state(d, UIShell_ConnectShot_TurnedAway);
  ConnectCheck(uishell_connect_diag_says(str8_lit("grace wasn't let in")), "turned away, it says so");

  if(uishell_connect_diag_screenshots_dir.size)
  {
    struct { char *theme; char *name; } themes[] = {{"Default (Dark)", "dark"}, {"Default (Light)", "light"}};
    F32 widths[] = {420, 960};
    for EachElement(t, themes) for EachElement(wi, widths) for(U32 shot = 0; shot < UIShell_ConnectShot_COUNT; shot += 1)
    {
      Temp scratch = scratch_begin(&arena, 1);
      d->theme = rd_theme_from_name_and_colors(str8_cstring(themes[t].theme), (RD_ThemeColorArray){0}, 1);
      d->dim = v2f32(widths[wi], wi == 0 ? 860 : 640);
      uishell_connect_diag_state(d, shot);
      uishell_connect_diag_frames(d, 40);
      String8 path = push_str8f(scratch.arena, "%S/%s-%s-%s.ppm", uishell_connect_diag_screenshots_dir, uishell_connect_shot_names[shot], themes[t].name, wi == 0 ? "narrow" : "wide");
      ConnectCheck(uishell_diag_screenshot(r2f32p(0, 0, d->dim.x, d->dim.y), ui_state->root, path), uishell_connect_shot_names[shot]);
      scratch_end(scratch);
    }
  }

  fprintf(stderr, "connect page diagnostics %s (%u failures)\n", failures == 0 ? "passed" : "failed", failures);
  ui_state_release(ws->ui);
  ws->ui = saved_window_ui;
  ui_select_state(saved_ui);
  uishell_connect_release(&d->view);
  arena_release(arena);
  return failures == 0;
}
#undef ConnectCheck
