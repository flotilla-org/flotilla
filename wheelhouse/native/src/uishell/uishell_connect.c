// Fleets: how each fleet stands, joining one by an invite, and approving
// someone's reply, one step at a time (docs/mac-app.md). wheelhouse_joining_*
// does the joining; a fleet joined is an ordinary subscription of the
// Dashboard's.

// One fleet, as the page shows it.
typedef struct UIShell_ConnectFleet UIShell_ConnectFleet;
struct UIShell_ConnectFleet
{
  String8 id;
  String8 name;
  // The publication it is read by, which a join of it has as its door.
  String8 publication;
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
  WheelhouseOpenedView opened;
  WheelhouseJoinView *joins;
  U64 join_count;
  UIShell_ConnectFleet *fleets;
  U64 fleet_count;
  // The system has a menu to share by.
  B32 shares;
};

// What the person asked for; the texts last as long as the page's scratch.
typedef enum UIShell_ConnectAct
{
  UIShell_ConnectAct_Nothing,
  // An invite or a reply, pasted, or a fleet's publication.
  UIShell_ConnectAct_Open,
  UIShell_ConnectAct_Connect,
  UIShell_ConnectAct_Remove,
  UIShell_ConnectAct_TryAgain,
  // As `text`, with the computer called `computer`.
  UIShell_ConnectAct_Join,
  // The person compared the code of their own reply `text`.
  UIShell_ConnectAct_Matches,
  UIShell_ConnectAct_Differs,
  // The same of the reply that is open.
  UIShell_ConnectAct_Approve,
  UIShell_ConnectAct_TurnAway,
  UIShell_ConnectAct_Close,
  // Of a join of this machine's own: give up waiting.
  UIShell_ConnectAct_Forget,
  UIShell_ConnectAct_ShowFleet,
  UIShell_ConnectAct_Share,
}
UIShell_ConnectAct;

typedef struct UIShell_ConnectAsked UIShell_ConnectAsked;
struct UIShell_ConnectAsked
{
  UIShell_ConnectAct act;
  String8 text;
  String8 computer;
};

// What a standing means to the person, and what to do about it. Nothing says
// "yet" of a permission: what refuses this machine doesn't say whether it was
// ever let in, and where it is known that it was, it was taken out.
internal String8
uishell_connect_advice(Arena *arena, UIShell_ConnectFleet *fleet)
{
  switch(fleet->standing)
  {
    default:
    {
      if(fleet->connected) { return str8_lit("Connected"); }
      return fleet->status.size ? str8_lit("Not connected") : str8_lit("Reached. Reading its work\xe2\x80\xa6");
    }
    case WHEELHOUSE_STANDING_WAITING: { return str8_lit("Waiting for the fleet"); }
    case WHEELHOUSE_STANDING_NO_ROUTE: { return str8_lit("This computer can't reach it. If it hasn't joined, ask someone in the fleet for an invite."); }
    case WHEELHOUSE_STANDING_NOT_ADMITTED: { return push_str8f(arena, "It can be reached, and isn't open to this computer. Someone in %S can let it in.", fleet->name); }
    case WHEELHOUSE_STANDING_TAKEN_OUT: { return push_str8f(arena, "This computer no longer has permission. Someone in %S can let it back in.", fleet->name); }
    case WHEELHOUSE_STANDING_MISNAMED:
    { return str8_lit("Wrong publication: its host is reached, and offers this computer a different one, named below. Remove this one and join by that."); }
    case WHEELHOUSE_STANDING_REFUSED: { return str8_lit("It answers, and refuses something the sidebar reads, so its work isn't being followed."); }
  }
}

// A standing that stays until somebody does something.
internal B32
uishell_connect_is_bad(UIShell_ConnectFleet *fleet)
{
  return !fleet->connected && fleet->standing != WHEELHOUSE_STANDING_WAITING && (fleet->standing != WHEELHOUSE_STANDING_CLEAR || fleet->status.size);
}

////////////////////////////////
//~ What a screen is laid out with

typedef struct UIShell_ConnectPage UIShell_ConnectPage;
struct UIShell_ConnectPage
{
  UIShell_ConnectViewState *v;
  UIShell_Look *l;
  Arena *arena;
  UI_Box *root;
  F32 x0;
  F32 w;
  F32 y;
  UIShell_ConnectAsked asked;
};

// A name its sender wrote, to go in a sentence: in quotes unless it is a plain
// word, so it can't pass for what this page says.
internal String8
uishell_connect_name(Arena *arena, WheelhouseText text)
{
  String8 name = uishell_sidebar_string(text);
  B32 plain = name.size != 0;
  for(U64 i = 0; i < name.size && plain; i += 1)
  { plain = char_is_digit(name.str[i], 10) || name.str[i] == '-' || (name.str[i] >= 'a' && name.str[i] <= 'z'); }
  return plain ? name : push_str8f(arena, "\xe2\x80\x9c%S\xe2\x80\x9d", name);
}

// "2026-12-31" as a person writes it.
internal String8
uishell_connect_day(Arena *arena, WheelhouseText text)
{
  local_persist read_only char *months[] = {"January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"};
  String8 day = uishell_sidebar_string(text);
  if(day.size != 10) { return str8_zero(); }
  U64 month = u64_from_str8(str8_substr(day, r1u64(5, 7)), 10);
  if(month < 1 || month > 12) { return str8_zero(); }
  return push_str8f(arena, "%llu %s %S", (unsigned long long)u64_from_str8(str8_skip(day, 8), 10), months[month - 1], str8_prefix(day, 4));
}

// To another step, with what was pasted or went wrong in this one put away.
internal void
uishell_connect_go(UIShell_ConnectPage *p, UIShell_ConnectStep step)
{
  p->v->step = step;
  p->v->joining = 0;
  if(p->v->message.field) { uishell_text_field_set(&p->v->message, str8_zero()); }
  if(p->asked.act == UIShell_ConnectAct_Nothing) { p->asked.act = UIShell_ConnectAct_Close; }
  rd_request_frame();
}

internal void
uishell_connect_title(UIShell_ConnectPage *p, String8 text, String8 id)
{
  UIShell_Look big = *p->l;
  big.font = big.font_strong;
  big.size *= 1.5f;
  big.line *= 1.5f;
  UI_Font(big.font) UI_FontSize(big.size) { p->y += uishell_text(&big, p->root, v2f32(p->x0, p->y), p->w, text, big.text, id, 0); }
  p->y += p->l->space_s;
}

internal void
uishell_connect_say(UIShell_ConnectPage *p, String8 text, Vec4F32 color, String8 id)
{
  p->y += uishell_text(p->l, p->root, v2f32(p->x0, p->y), p->w, text, color, id, 0) + p->l->space_m;
}

// What something is, and what a sender says it is, side by side.
internal void
uishell_connect_fact(UIShell_ConnectPage *p, String8 label, String8 value, String8 id)
{
  Temp scratch = scratch_begin(&p->arena, 1);
  F32 label_w = floor_f32(p->l->px*8.f);
  uishell_text(p->l, p->root, v2f32(p->x0, p->y), label_w, label, p->l->muted, push_str8f(scratch.arena, "%S_label", id), 0);
  p->y += uishell_text(p->l, p->root, v2f32(p->x0 + label_w, p->y), p->w - label_w, value, p->l->text, id, 0) + p->l->space_xs;
  scratch_end(scratch);
}

// The check code: this machine's own word, alone in a card of its own.
internal void
uishell_connect_code(UIShell_ConnectPage *p, WheelhouseText text)
{
  UIShell_Look *l = p->l, big = *l;
  String8 code = uishell_sidebar_string(text);
  big.size *= 1.7f;
  big.line *= 1.7f;
  big.font = rd_font_from_slot(RD_FontSlot_Code);
  UI_Box *card = uishell_card(l, p->root, r2f32p(p->x0, p->y, p->x0 + p->w, p->y + 2*big.line + 2*l->space_m), l->surface, str8_lit("connect_code"), 0);
  UI_Parent(card) UI_Font(big.font) UI_FontSize(big.size) UI_TextColor(l->text) UI_TextPadding(0) UI_TextAlignment(UI_TextAlign_Center)
  {
    // Three groups of four to a line.
    for(U64 i = 0; i < 2; i += 1) UI_Rect(r2f32p(l->space_m, l->space_m + i*big.line, p->w - l->space_m, l->space_m + (i + 1)*big.line))
    {
      UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText|UI_BoxFlag_DisableTextTrunc, "###connect_code_line_%llu", (unsigned long long)i);
      ui_box_equip_display_string(box, str8_substr(code, i == 0 ? r1u64(0, 14) : r1u64(15, 29)));
    }
  }
  p->y += 2*big.line + 2*l->space_m + l->space_m;
}

typedef enum UIShell_ConnectButtonLook
{
  UIShell_ConnectButtonLook_Primary,
  UIShell_ConnectButtonLook_Plain,
  UIShell_ConnectButtonLook_Quiet,
}
UIShell_ConnectButtonLook;

typedef struct UIShell_ConnectButton UIShell_ConnectButton;
struct UIShell_ConnectButton
{
  String8 label;
  String8 id;
  UIShell_ConnectButtonLook look;
};

// Buttons in a row that wraps. Returns the one clicked, or the count.
internal U64
uishell_connect_buttons(UIShell_ConnectPage *p, UIShell_ConnectButton *buttons, U64 count, B32 muted)
{
  UIShell_Look *l = p->l;
  U64 clicked = count;
  F32 x = p->x0;
  UI_Parent(p->root) for(U64 i = 0; i < count; i += 1)
  {
    UIShell_ConnectButton *b = &buttons[i];
    F32 w = uishell_button_width(l, b->label);
    if(x > p->x0 && x + w > p->x0 + p->w) { x = p->x0; p->y += l->control_h + l->space_s; }
    Rng2F32 rect = r2f32p(x, p->y, x + w, p->y + l->control_h);
    B32 pressed = b->look == UIShell_ConnectButtonLook_Primary ? uishell_button_primary(l, rect, b->label, b->id, muted) :
                  b->look == UIShell_ConnectButtonLook_Plain ? uishell_button_plain(l, rect, b->label, b->id, 0, muted) :
                  uishell_button_quiet(l, rect, b->label, b->id);
    if(pressed) { clicked = i; }
    x += w + l->space_s;
  }
  p->y += l->control_h + l->space_l;
  return clicked;
}

// Back to the list, from a step of its own. It stops nothing.
internal void
uishell_connect_back(UIShell_ConnectPage *p)
{
  UIShell_Look *l = p->l;
  String8 label = str8_lit("\xe2\x80\xb9 Fleets");
  // Its text over the text below, its wash around it.
  F32 x = p->x0 - floor_f32(l->px*0.9f);
  UI_Parent(p->root) if(uishell_button_quiet(l, r2f32p(x, p->y, x + uishell_button_width(l, label), p->y + l->control_h), label, str8_lit("connect_back")))
  { uishell_connect_go(p, UIShell_ConnectStep_List); }
  p->y += l->control_h + l->space_s;
}

// A labelled line to write in.
internal B32
uishell_connect_field(UIShell_ConnectPage *p, UIShell_TextField *field, String8 label, String8 placeholder, U64 max_lines, String8 id)
{
  Temp scratch = scratch_begin(&p->arena, 1);
  UIShell_Look *l = p->l;
  p->y += uishell_text(l, p->root, v2f32(p->x0, p->y), p->w, label, l->muted, push_str8f(scratch.arena, "%S_label", id), 0) + l->space_xs;
  UIShell_TextFieldParams params = {.id = id, .focus = p->root->key, .width = p->w - 2*l->space_m, .max_lines = max_lines, .placeholder = placeholder, .page = &p->v->focus};
  UIShell_TextFieldFrame frame = uishell_text_field_keys(l, field, &params);
  F32 h = frame.height + 2*l->space_s;
  UI_Box *card = uishell_card(l, p->root, r2f32p(p->x0, p->y, p->x0 + p->w, p->y + h), l->surface, id, 0);
  UI_Parent(card) { uishell_text_field_build(l, field, &frame, r2f32p(l->space_m, l->space_s, l->space_m + params.width, l->space_s + frame.height)); }
  p->y += h + l->space_m;
  scratch_end(scratch);
  return frame.enter;
}

internal void
uishell_connect_trouble(UIShell_ConnectPage *p, WheelhouseOpenedView *opened)
{
  String8 trouble = uishell_sidebar_string(opened->trouble);
  if(trouble.size) { uishell_connect_say(p, trouble, p->l->refusal, str8_lit("connect_trouble")); }
}

// The label of a button that copies `text`: it says when it has.
internal String8
uishell_connect_copy_label(UIShell_ConnectPage *p, String8 text, String8 label)
{
  return p->v->copied == u64_hash_from_str8(text) ? str8_lit("Copied") : label;
}

internal void
uishell_connect_copy(UIShell_ConnectPage *p, String8 text)
{
  wm_set_clipboard_text(text);
  p->v->copied = u64_hash_from_str8(text);
  rd_request_frame();
}

// A machine's fingerprint, by which a charter lists a fleet's people.
internal void
uishell_connect_fingerprint(UIShell_ConnectPage *p, WheelhouseText text, String8 id)
{
  String8 fingerprint = push_str8_copy(p->arena, uishell_sidebar_string(text));
  uishell_connect_say(p, fingerprint, p->l->text, id);
  UIShell_ConnectButton copy = {uishell_connect_copy_label(p, fingerprint, str8_lit("Copy")), push_str8f(p->arena, "%S_copy", id), UIShell_ConnectButtonLook_Plain};
  if(uishell_connect_buttons(p, &copy, 1, 0) == 0) { uishell_connect_copy(p, fingerprint); }
}

////////////////////////////////
//~ The screens

// The one thing a person opened, which has the page to itself.
internal void
uishell_connect_opened(UIShell_ConnectPage *p, WheelhouseOpenedView *o)
{
  UIShell_ConnectViewState *v = p->v;
  UIShell_Look *l = p->l;
  Arena *arena = p->arena;
  String8 fleet = uishell_connect_name(arena, o->fleet), inviter = uishell_connect_name(arena, o->inviter), person = uishell_connect_name(arena, o->person);
  String8 title = str8_lit("connect_title"), close = str8_lit("connect_close");
  UIShell_ConnectButton done = {str8_lit("Back to Fleets"), close, UIShell_ConnectButtonLook_Plain};
  uishell_connect_back(p);
  switch(o->opened)
  {
    default: {}break;
    case WHEELHOUSE_OPENED_INVITE:
    {
      U64 link = u64_hash_from_str8(uishell_sidebar_string(o->link));
      if(v->names_of != link)
      {
        v->names_of = link;
        uishell_text_field_set(&v->person, uishell_sidebar_string(o->person));
        uishell_text_field_set(&v->computer, uishell_sidebar_string(o->computer));
      }
      uishell_connect_title(p, push_str8f(arena, "Join %S?", fleet), title);
      uishell_connect_say(p, push_str8f(arena, "%S invited you.", inviter), l->muted, str8_lit("connect_inviter"));
      B32 go = uishell_connect_field(p, &v->person, str8_lit("Your name in this fleet"), str8_zero(), 1, str8_lit("connect_person"));
      go = uishell_connect_field(p, &v->computer, str8_lit("What to call this computer"), str8_zero(), 1, str8_lit("connect_computer")) || go;
      uishell_connect_trouble(p, o);
      UIShell_ConnectButton buttons[] = {{str8_lit("Join"), str8_lit("connect_join")}, {str8_lit("Not now"), close, UIShell_ConnectButtonLook_Quiet}};
      U64 clicked = uishell_connect_buttons(p, buttons, ArrayCount(buttons), o->busy);
      uishell_connect_say(p, push_str8f(arena, "This makes a key that stays on this computer. %S still has to approve you.", inviter), l->muted, str8_lit("connect_note"));
      if(clicked == 0 || (go && !o->busy))
      {
        p->asked = (UIShell_ConnectAsked){UIShell_ConnectAct_Join, push_str8_copy(arena, uishell_text_field_text(&v->person)),
                                          push_str8_copy(arena, uishell_text_field_text(&v->computer))};
        v->joining = 1;
      }
      if(clicked == 1) { uishell_connect_go(p, UIShell_ConnectStep_List); }
    }break;
    case WHEELHOUSE_OPENED_REPLY:
    {
      uishell_connect_title(p, push_str8f(arena, "Let %S into %S?", person, fleet), title);
      String8 day = uishell_connect_day(arena, o->invited_on), invited = uishell_sidebar_string(o->invited);
      uishell_connect_fact(p, str8_lit("Computer"), uishell_sidebar_string(o->computer), str8_lit("connect_their_computer"));
      uishell_connect_fact(p, str8_lit("Invited"), push_str8f(arena, "%S%sby %S", day, day.size ? ", " : "", inviter), str8_lit("connect_invited"));
      if(invited.size && !str8_match(invited, uishell_sidebar_string(o->person), 0)) { uishell_connect_fact(p, str8_lit("Invited as"), invited, str8_lit("connect_invited_as")); }
      p->y += l->space_m;
      uishell_connect_say(p, push_str8f(arena, "Ask %S to read out the code on their computer. It should be exactly this:", person), l->text, str8_lit("connect_ask"));
      uishell_connect_code(p, o->check);
      uishell_connect_say(p, str8_lit("Compare all of it on a call or in person, not in the chat the reply came by. People in a fleet can do everything you can in it."),
                          l->muted, str8_lit("connect_note"));
      uishell_connect_trouble(p, o);
      UIShell_ConnectButton buttons[] = {{push_str8f(arena, "It matches, let %S in", person), str8_lit("connect_matches")},
                                         {str8_lit("It doesn't match"), str8_lit("connect_differs"), UIShell_ConnectButtonLook_Plain},
                                         {str8_lit("Not now"), close, UIShell_ConnectButtonLook_Quiet}};
      U64 clicked = uishell_connect_buttons(p, buttons, ArrayCount(buttons), o->busy);
      if(clicked == 0) { p->asked.act = UIShell_ConnectAct_Approve; }
      if(clicked == 1) { p->asked.act = UIShell_ConnectAct_TurnAway; }
      if(clicked == 2) { uishell_connect_go(p, UIShell_ConnectStep_List); }
    }break;
    case WHEELHOUSE_OPENED_APPROVED:
    {
      uishell_connect_title(p, push_str8f(arena, "%S's computer can connect", person), title);
      uishell_connect_say(p, push_str8f(arena, "It reaches this one by itself from now on. It gets into %S once it is added to the fleet's people: in its charter by this fingerprint, or with flotilla people where the fleet has a roster.", fleet),
                          l->text, str8_lit("connect_note"));
      uishell_connect_fingerprint(p, o->fingerprint, str8_lit("connect_theirs"));
      if(uishell_connect_buttons(p, &done, 1, 0) == 0) { uishell_connect_go(p, UIShell_ConnectStep_List); }
    }break;
    case WHEELHOUSE_OPENED_TURNED_AWAY:
    {
      uishell_connect_title(p, push_str8f(arena, "%S wasn't let in", person), title);
      uishell_connect_say(p, str8_lit("The invite or the reply was changed on the way, or the reply isn't theirs."), l->text, str8_lit("connect_why"));
      uishell_connect_say(p, str8_lit("Send a new invite, by a different route if you can."), l->text, str8_lit("connect_note"));
      if(uishell_connect_buttons(p, &done, 1, 0) == 0) { uishell_connect_go(p, UIShell_ConnectStep_List); }
    }break;
    case WHEELHOUSE_OPENED_NOT_JOINED:
    {
      uishell_connect_title(p, push_str8f(arena, "You haven't joined %S", fleet), title);
      uishell_connect_say(p, str8_lit("The invite or your reply was changed on the way, or it wasn't your reply that was opened. Nothing on this computer trusts anyone because of it."),
                          l->text, str8_lit("connect_why"));
      uishell_connect_say(p, push_str8f(arena, "Ask %S for a new invite, by a different route if you can.", inviter), l->text, str8_lit("connect_note"));
      if(uishell_connect_buttons(p, &done, 1, 0) == 0) { uishell_connect_go(p, UIShell_ConnectStep_List); }
    }break;
  }
}

// What was asked for from the join's own step: a copy of its reply, or to
// share it.
internal void
uishell_connect_reply(UIShell_ConnectPage *p, String8 reply, B32 share)
{
  if(share) { p->asked = (UIShell_ConnectAsked){UIShell_ConnectAct_Share, reply}; }
  else { uishell_connect_copy(p, reply); }
}

// A fleet this machine is joining, from its reply on.
internal void
uishell_connect_join(UIShell_ConnectPage *p, WheelhouseJoinView *join, UIShell_ConnectShown *shown)
{
  UIShell_Look *l = p->l;
  Arena *arena = p->arena;
  String8 fleet = uishell_connect_name(arena, join->fleet), inviter = uishell_connect_name(arena, join->inviter);
  String8 reply = push_str8_copy(arena, uishell_sidebar_string(join->reply)), title = str8_lit("connect_title"), note = str8_lit("connect_note");
  UIShell_ConnectButton copy = {uishell_connect_copy_label(p, reply, str8_lit("Copy reply")), str8_lit("connect_copy")};
  uishell_connect_back(p);
  switch(join->stage)
  {
    default: {}break;
    case WHEELHOUSE_JOIN_COMPARE:
    {
      uishell_connect_title(p, push_str8f(arena, "Send %S the reply", inviter), title);
      uishell_connect_say(p, str8_lit("Then compare this code on a call or in person, not in the chat the reply went by."), l->text, str8_lit("connect_ask"));
      UIShell_ConnectButton send[] = {copy, {str8_lit("Share\xe2\x80\xa6"), str8_lit("connect_share"), UIShell_ConnectButtonLook_Plain}};
      U64 count = shown->shares ? ArrayCount(send) : 1, clicked = uishell_connect_buttons(p, send, count, 0);
      if(clicked < count) { uishell_connect_reply(p, reply, clicked == 1); }
      uishell_connect_code(p, join->check);
      uishell_connect_say(p, push_str8f(arena, "Does %S see the same code?", inviter), l->text, str8_lit("connect_same"));
      uishell_connect_trouble(p, &shown->opened);
      UIShell_ConnectButton said[] = {{str8_lit("It matches"), str8_lit("connect_matches")}, {str8_lit("It doesn't match"), str8_lit("connect_differs"), UIShell_ConnectButtonLook_Plain}};
      clicked = uishell_connect_buttons(p, said, ArrayCount(said), shown->opened.busy);
      if(clicked < ArrayCount(said)) { p->asked = (UIShell_ConnectAsked){clicked == 0 ? UIShell_ConnectAct_Matches : UIShell_ConnectAct_Differs, reply}; }
      uishell_connect_say(p, str8_lit("This computer trusts nobody until you say it matches. You can leave this page, and come back to it from Fleets."), l->muted, note);
    }break;
    case WHEELHOUSE_JOIN_WAITING:
    {
      uishell_connect_title(p, join->reached ? push_str8f(arena, "Almost in %S", fleet) : push_str8f(arena, "Waiting for %S", inviter), title);
      if(join->reached)
      {
        uishell_connect_say(p, push_str8f(arena, "%S's computer lets this one connect, and the fleet hasn't let it in yet. %S adds this computer to the fleet's people: in its charter by this fingerprint, or with flotilla people where the fleet has a roster.",
                                          inviter, inviter), l->text, note);
        uishell_connect_fingerprint(p, join->fingerprint, str8_lit("connect_own"));
      }
      else { uishell_connect_say(p, push_str8f(arena, "This computer connects by itself once %S approves it. Closing this, or Wheelhouse, doesn't stop it.", inviter), l->text, note); }
      uishell_connect_trouble(p, &shown->opened);
      copy.look = UIShell_ConnectButtonLook_Plain;
      UIShell_ConnectButton buttons[] = {copy, {str8_lit("Stop waiting"), str8_lit("connect_stop"), UIShell_ConnectButtonLook_Quiet}};
      U64 clicked = uishell_connect_buttons(p, buttons, ArrayCount(buttons), 0);
      if(clicked == 0) { uishell_connect_reply(p, reply, 0); }
      if(clicked == 1 && !shown->opened.busy)
      {
        p->asked = (UIShell_ConnectAsked){UIShell_ConnectAct_Forget, reply};
        uishell_connect_go(p, UIShell_ConnectStep_List);
      }
    }break;
    case WHEELHOUSE_JOIN_IN:
    {
      uishell_connect_title(p, push_str8f(arena, "You're in %S", fleet), title);
      uishell_connect_say(p, str8_lit("Its work is in the sidebar."), l->muted, note);
      struct { String8 label; String8 value; String8 id; } facts[] = {
        {str8_lit("You are"), uishell_sidebar_string(join->person), str8_lit("connect_who")},
        {str8_lit("This computer"), uishell_sidebar_string(join->computer), str8_lit("connect_where")},
      };
      F32 inner = p->w - 2*l->space_m, y = l->space_s;
      UI_Box *card = uishell_card(l, p->root, r2f32p(p->x0, p->y, p->x0 + p->w, p->y), l->surface, str8_lit("connect_facts"), 0);
      for EachElement(i, facts)
      {
        if(i != 0) { uishell_menu_rule(l, card, &y, facts[i].id); }
        F32 label_w = floor_f32(inner*0.4f);
        F32 value_w = Min(inner - label_w, uishell_text_width(l, l->font, facts[i].value));
        uishell_text(l, card, v2f32(l->space_m, y), label_w, facts[i].label, l->text, push_str8f(arena, "%S_label", facts[i].id), 0);
        y += uishell_text(l, card, v2f32(l->space_m + inner - value_w, y), value_w, facts[i].value, l->muted, facts[i].id, 0);
      }
      y += l->space_s;
      card->fixed_size.y = y;
      p->y += y + l->space_m;
      UIShell_ConnectButton buttons[] = {{str8_lit("Show the fleet"), str8_lit("connect_show")}, {str8_lit("Back to Fleets"), str8_lit("connect_close"), UIShell_ConnectButtonLook_Plain}};
      U64 clicked = uishell_connect_buttons(p, buttons, ArrayCount(buttons), 0);
      if(clicked < ArrayCount(buttons))
      {
        if(clicked == 0) { p->asked.act = UIShell_ConnectAct_ShowFleet; }
        uishell_connect_go(p, UIShell_ConnectStep_List);
      }
    }break;
  }
}

// What Tender needs before a fleet can be joined. Returns whether it is ready.
internal B32
uishell_connect_tender(UIShell_ConnectPage *p, UIShell_ConnectShown *shown)
{
  UIShell_Look *l = p->l;
  WheelhouseSuiteView *tender = &shown->tender;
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
  else if(shown->suite && tender->tender == WHEELHOUSE_TENDER_PREPARING) { stands = str8_lit("Setting up Tender, which carries the connection to your fleet\xe2\x80\xa6"); }
  else if(shown->suite && !tender->answering) { stands = str8_lit("Waiting for Tender to answer\xe2\x80\xa6"); }
  if(stands.size == 0) { return 1; }
  Vec2F32 end = {0};
  p->y += uishell_text(l, p->root, v2f32(p->x0, p->y), p->w, stands, color, str8_lit("connect_tender"), &end);
  if(link.size && uishell_link(l, p->root, &end, p->x0, p->x0 + p->w, &p->y, link, str8_lit("connect_tender"))) { p->asked.act = UIShell_ConnectAct_TryAgain; }
  p->y += l->space_m;
  return 0;
}

// The first step of joining, and of letting someone in: what they sent, pasted.
internal void
uishell_connect_paste(UIShell_ConnectPage *p, UIShell_ConnectShown *shown)
{
  UIShell_ConnectViewState *v = p->v;
  UIShell_Look *l = p->l;
  B32 first = v->step == UIShell_ConnectStep_Start, join = v->step != UIShell_ConnectStep_LetIn;
  if(!first) { uishell_connect_back(p); }
  uishell_connect_title(p, join ? str8_lit("Join a fleet") : str8_lit("Let someone in"), str8_lit("connect_title"));
  uishell_connect_say(p, first ? str8_lit("A fleet is a group of computers and agents you can work with. Someone already in one makes your invite, and approves you afterwards.") :
                         join ? str8_lit("Someone already in it makes your invite, and approves you afterwards.") :
                         str8_lit("They open your invite, and send you a reply. Open it here, on the computer the invite was made on."), l->muted, str8_lit("connect_about"));
  B32 ready = uishell_connect_tender(p, shown);
  B32 enter = uishell_connect_field(p, &v->message, join ? str8_lit("Invite") : str8_lit("Reply"),
                                    join ? str8_lit("Paste the invite, tender://invite/\xe2\x80\xa6") : str8_lit("Paste the reply, tender://reply/\xe2\x80\xa6"), 4, str8_lit("connect_message"));
  uishell_connect_trouble(p, &shown->opened);
  String8 message = push_str8_copy(p->arena, str8_skip_chop_whitespace(uishell_text_field_text(&v->message)));
  B32 muted = message.size == 0 || !ready || shown->opened.busy;
  UIShell_ConnectButton buttons[] = {{str8_lit("Open"), str8_lit("connect_go")}, {str8_lit("Not now"), str8_lit("connect_close"), UIShell_ConnectButtonLook_Quiet}};
  U64 clicked = uishell_connect_buttons(p, buttons, first ? 2 : 1, muted);
  if(!join) { uishell_connect_say(p, str8_lit("An invite is made with tender invite, in a terminal."), l->muted, str8_lit("connect_note")); }
  if((clicked == 0 || enter) && !muted)
  {
    // A fleet's publication does as well, for who has one: a wrong one's
    // advice is to join by another.
    B32 publication = str8_find_needle(message, 0, str8_lit("://"), 0) == message.size && str8_find_needle(message, 0, str8_lit(":flotilla/http"), 0) < message.size;
    p->asked = (UIShell_ConnectAsked){publication ? UIShell_ConnectAct_Connect : UIShell_ConnectAct_Open, message};
    if(publication) { uishell_connect_go(p, UIShell_ConnectStep_List); }
    else { v->opening = 1; }
    rd_request_frame();
  }
  else if(first && clicked == 1) { uishell_connect_go(p, UIShell_ConnectStep_List); }
}

internal U64
uishell_connect_join_key(WheelhouseJoinView *join)
{
  return u64_hash_from_str8(uishell_sidebar_string(join->reply));
}

// A row of the list: its name, how it stands and, where that helps, why, with
// a button at its right. Returns whether that was clicked.
internal B32
uishell_connect_row(UIShell_ConnectPage *p, UI_Box *card, F32 *y, String8 name, String8 line, B32 bad, String8 why, Vec4F32 dot, String8 button, String8 id)
{
  Temp scratch = scratch_begin(&p->arena, 1);
  UIShell_Look *l = p->l, strong = *l;
  strong.font = l->font_strong;
  if(*y > 0) { uishell_menu_rule(l, card, y, id); }
  else { *y = l->space_s; }
  F32 dot_w = floor_f32(l->px*0.6f), x = l->space_m + dot_w + l->space_m, button_w = uishell_button_width(l, button);
  F32 top = *y, w = p->w - x - button_w - 2*l->space_s;
  *y += uishell_text(&strong, card, v2f32(x, *y), w, name, l->text, push_str8f(scratch.arena, "%S_name", id), 0);
  *y += uishell_text(l, card, v2f32(x, *y), w, line, bad ? l->refusal : l->muted, push_str8f(scratch.arena, "%S_line", id), 0);
  if(why.size) { *y += l->space_xs + uishell_text(l, card, v2f32(x, *y + l->space_xs), w, why, l->muted, push_str8f(scratch.arena, "%S_why", id), 0); }
  F32 middle = floor_f32((top + *y)/2), dot_y = floor_f32(middle - dot_w/2), button_y = floor_f32(middle - l->control_h/2), button_x = p->w - l->space_s - button_w;
  UI_Parent(card) UI_Rect(r2f32p(l->space_m, dot_y, l->space_m + dot_w, dot_y + dot_w)) UI_CornerRadius(dot_w/2) UI_BackgroundColor(dot)
  { ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawBackground, "###%S_dot", id); }
  B32 clicked = 0;
  UI_Parent(card) { clicked = uishell_button_quiet(l, r2f32p(button_x, button_y, button_x + button_w, button_y + l->control_h), button, id); }
  scratch_end(scratch);
  return clicked;
}

// Every fleet, and every one still being joined.
internal void
uishell_connect_list(UIShell_ConnectPage *p, UIShell_ConnectShown *shown)
{
  UIShell_Look *l = p->l;
  Arena *arena = p->arena;
  uishell_connect_title(p, str8_lit("Fleets"), str8_lit("connect_title"));
  uishell_connect_say(p, str8_lit("Groups of computers and agents this computer can work with"), l->muted, str8_lit("connect_about"));
  uishell_connect_trouble(p, &shown->opened);
  uishell_connect_tender(p, shown);

  U64 joining = 0;
  for(U64 i = 0; i < shown->join_count; i += 1) { joining += shown->joins[i].stage != WHEELHOUSE_JOIN_IN; }
  B32 refused = 0;
  if(shown->fleet_count + joining == 0)
  { uishell_connect_say(p, str8_lit("This computer is in no fleet."), l->text, str8_lit("connect_none")); }
  else
  {
    F32 y = 0;
    UI_Box *card = uishell_card(l, p->root, r2f32p(p->x0, p->y, p->x0 + p->w, p->y), l->surface, str8_lit("connect_fleets"), 0);
    for(U64 i = 0; i < shown->fleet_count; i += 1)
    {
      UIShell_ConnectFleet *fleet = &shown->fleets[i];
      WheelhouseJoinView *join = 0;
      for(U64 k = 0; k < shown->join_count && fleet->publication.size; k += 1)
      { if(shown->joins[k].stage == WHEELHOUSE_JOIN_IN && str8_match(uishell_sidebar_string(shown->joins[k].door), fleet->publication, 0)) { join = &shown->joins[k]; } }
      B32 bad = uishell_connect_is_bad(fleet);
      refused = refused || fleet->standing == WHEELHOUSE_STANDING_NOT_ADMITTED || fleet->standing == WHEELHOUSE_STANDING_TAKEN_OUT;
      String8 line = uishell_connect_advice(arena, fleet);
      if(fleet->connected && join) { line = push_str8f(arena, "Connected. You are %S, on this computer as %S", uishell_sidebar_string(join->person), uishell_sidebar_string(join->computer)); }
      String8 why = fleet->standing == WHEELHOUSE_STANDING_TAKEN_OUT ? str8_zero() : fleet->status;
      Vec4F32 dot = fleet->connected ? uishell_meaning_color(str8_lit("good")) : bad ? l->bad : l->muted;
      if(uishell_connect_row(p, card, &y, fleet->name, line, bad, why, dot, str8_lit("Remove"), push_str8f(arena, "connect_fleet_%llu", (unsigned long long)i)))
      { p->asked = (UIShell_ConnectAsked){UIShell_ConnectAct_Remove, fleet->id}; }
    }
    for(U64 i = 0; i < shown->join_count; i += 1)
    {
      WheelhouseJoinView *join = &shown->joins[i];
      if(join->stage == WHEELHOUSE_JOIN_IN) { continue; }
      String8 inviter = uishell_connect_name(arena, join->inviter);
      String8 line = join->stage == WHEELHOUSE_JOIN_COMPARE ? push_str8f(arena, "Joining. Send %S the reply, and compare the code", inviter) :
                     join->reached ? push_str8f(arena, "%S approved this computer. Waiting to be added to the fleet's people", inviter) :
                     push_str8f(arena, "Waiting for %S to approve this computer", inviter);
      if(uishell_connect_row(p, card, &y, uishell_connect_name(arena, join->fleet), line, 0, str8_zero(), l->muted, str8_lit("Continue"),
                             push_str8f(arena, "connect_join_%llu", (unsigned long long)i)))
      {
        uishell_connect_go(p, UIShell_ConnectStep_Join);
        p->v->join = uishell_connect_join_key(join);
      }
    }
    y += l->space_s;
    card->fixed_size.y = y;
    p->y += y + l->space_m;
  }
  UIShell_ConnectButton buttons[] = {{str8_lit("Join a fleet"), str8_lit("connect_join_a_fleet")}, {str8_lit("Let someone in"), str8_lit("connect_let_in"), UIShell_ConnectButtonLook_Plain}};
  U64 clicked = uishell_connect_buttons(p, buttons, ArrayCount(buttons), 0);
  if(clicked < ArrayCount(buttons)) { uishell_connect_go(p, clicked == 0 ? UIShell_ConnectStep_Paste : UIShell_ConnectStep_LetIn); }
  if(shown->fleet_count)
  { uishell_connect_say(p, str8_lit("Remove stops showing a fleet here. It doesn't take you or this computer out of it."), l->muted, str8_lit("connect_note")); }
  if(refused && shown->tender.fingerprint.len)
  {
    uishell_connect_say(p, str8_lit("Whoever lets this computer in may need its Tender identity:"), l->muted, str8_lit("connect_identity"));
    uishell_connect_fingerprint(p, shown->tender.fingerprint, str8_lit("connect_own"));
  }
}

// Moves on once what was asked for has come. Returns the join whose step
// shows, if one does.
internal WheelhouseJoinView *
uishell_connect_settle(UIShell_ConnectViewState *v, UIShell_ConnectShown *shown)
{
  B32 opened = shown->opened.opened != WHEELHOUSE_OPENED_NOTHING, busy = shown->opened.busy;
  if(v->opening && !busy)
  {
    v->opening = 0;
    if(opened)
    {
      v->step = UIShell_ConnectStep_Opened;
      if(v->message.field) { uishell_text_field_set(&v->message, str8_zero()); }
    }
  }
  if(v->step == UIShell_ConnectStep_Start && shown->fleet_count + shown->join_count != 0) { v->step = UIShell_ConnectStep_List; }
  if(v->step == UIShell_ConnectStep_Opened && !opened && !busy)
  {
    v->step = UIShell_ConnectStep_List;
    if(v->joining && shown->join_count)
    {
      v->step = UIShell_ConnectStep_Join;
      v->join = uishell_connect_join_key(&shown->joins[shown->join_count - 1]);
    }
    v->joining = 0;
  }
  if(v->step != UIShell_ConnectStep_Join) { return 0; }
  for(U64 i = 0; i < shown->join_count; i += 1) { if(uishell_connect_join_key(&shown->joins[i]) == v->join) { return &shown->joins[i]; } }
  v->step = shown->opened.opened == WHEELHOUSE_OPENED_NOT_JOINED ? UIShell_ConnectStep_Opened : UIShell_ConnectStep_List;
  return 0;
}

internal UIShell_ConnectAsked
uishell_connect_page(UIShell_ConnectViewState *v, UIShell_ConnectShown *shown, Vec2F32 dim, Arena *arena)
{
  WheelhouseJoinView *join = uishell_connect_settle(v, shown);
  UIShell_Look look = uishell_look(), *l = &look;
  UI_Box *root = uishell_page_begin(l, dim, str8_lit("connect"));
  Rng2F32 column = uishell_page(l, r2f32p(0, 0, dim.x, dim.y), 0).column;
  UIShell_ConnectPage page = {v, l, arena, root, column.x0, column.x1 - column.x0, column.y0 + l->space_l}, *p = &page;

  // Another step starts at its top.
  U64 screen = u64_hash_from_seed_str8(v->step*8 + (v->step == UIShell_ConnectStep_Opened ? shown->opened.opened : join ? join->stage : 0), str8_struct(&v->join));
  if(v->screen != screen)
  {
    v->screen = screen;
    root->view_off.y = root->view_off_target.y = 0;
  }
  switch(v->step)
  {
    default: { uishell_connect_paste(p, shown); }break;
    case UIShell_ConnectStep_List: { uishell_connect_list(p, shown); }break;
    case UIShell_ConnectStep_Opened: { uishell_connect_opened(p, &shown->opened); }break;
    case UIShell_ConnectStep_Join: { uishell_connect_join(p, join, shown); }break;
  }
  uishell_page_end(l, root, &v->focus, p->y + l->space_l);
  return p->asked;
}

////////////////////////////////
//~ What does the joining

// This device's joins, or none where there is no Tender to ask.
internal void
uishell_joining_start(void)
{
  uishell_joining_stop();
  if(!uishell_dashboard.device_dir.size) { return; }
  Temp scratch = scratch_begin(0, 0);
  char *error = 0;
  uishell_joining.handle = wheelhouse_joining_start(uishell_sidebar_text(push_str8f(scratch.arena, "%S/joining.json", uishell_dashboard.device_dir)), wm_send_wakeup_event, &error);
  if(error) { fprintf(stderr, "Joining a fleet: %s\n", error); }
  wheelhouse_string_free(error);
  scratch_end(scratch);
}

internal void
uishell_joining_stop(void)
{
  wheelhouse_joining_stop(uishell_joining.handle);
  MemoryZeroStruct(&uishell_joining);
}

// Between frames. A fleet that let this machine in is subscribed to, as any
// is, whether or not the page is open.
internal void
uishell_joining_poll(void)
{
  if(!uishell_joining.handle) { return; }
  B32 came = wheelhouse_joining_poll(uishell_joining.handle);
  WheelhouseText door = {0};
  while(wheelhouse_joining_take_door(uishell_joining.handle, &door))
  { uishell_subscription_ensure(str8_lit("flotilla"), uishell_sidebar_string(door)); }
  if(came) { rd_request_frame(); }
}

internal B32
uishell_joining_has_door(String8 publication)
{
  WheelhouseJoinView join = {0};
  for(U64 i = 0; publication.size && uishell_joining.handle && wheelhouse_joining_join_at(uishell_joining.handle, i, &join); i += 1)
  { if(join.stage == WHEELHOUSE_JOIN_IN && str8_match(uishell_sidebar_string(join.door), publication, 0)) { return 1; } }
  return 0;
}

internal void
uishell_connect_release(void *user_data)
{
  UIShell_ConnectViewState *v = (UIShell_ConnectViewState *)user_data;
  uishell_text_field_release(&v->message);
  uishell_text_field_release(&v->person);
  uishell_text_field_release(&v->computer);
}

// Does what was asked.
internal void
uishell_connect_do(UIShell_ConnectAsked *asked)
{
  WheelhouseJoining *joining = uishell_joining.handle;
  WheelhouseText text = uishell_sidebar_text(asked->text);
  switch(asked->act)
  {
    case UIShell_ConnectAct_Nothing: {}break;
    // Commands, as a change to the Dashboard is made between frames.
    case UIShell_ConnectAct_Connect: { uishell_cmd("add_flotilla_subscription", .string = asked->text); }break;
    case UIShell_ConnectAct_Remove: { uishell_cmd("remove_subscription", .string = asked->text); }break;
    case UIShell_ConnectAct_Close: { if(joining) { wheelhouse_joining_close(joining); rd_request_frame(); } }break;
    case UIShell_ConnectAct_ShowFleet: { uishell_cmd("open_home"); }break;
    case UIShell_ConnectAct_TryAgain: { if(uishell_suite.handle) { wheelhouse_suite_retry(uishell_suite.handle); } }break;
#if OS_MAC
    case UIShell_ConnectAct_Share: { mac_wm_share_text(rd_window_state_from_cfg__existing(cfg_node_from_id(uishell_regs()->window))->os, asked->text); }break;
#else
    case UIShell_ConnectAct_Share: {}break;
#endif
    default:
    {
      if(!joining) { log_user_errorf("Tender's directory can't be found on this computer, so it can't join a fleet."); }
      // What another Fleets page left open would be taken for this.
      else if(asked->act == UIShell_ConnectAct_Open)     { wheelhouse_joining_close(joining); wheelhouse_joining_open(joining, text); }
      else if(asked->act == UIShell_ConnectAct_Join)     { wheelhouse_joining_join(joining, text, uishell_sidebar_text(asked->computer)); }
      else if(asked->act == UIShell_ConnectAct_Matches)  { wheelhouse_joining_compared(joining, text, 1); }
      else if(asked->act == UIShell_ConnectAct_Differs)  { wheelhouse_joining_compared(joining, text, 0); }
      else if(asked->act == UIShell_ConnectAct_Approve)  { wheelhouse_joining_answer(joining, 1); }
      else if(asked->act == UIShell_ConnectAct_TurnAway) { wheelhouse_joining_answer(joining, 0); }
      else if(asked->act == UIShell_ConnectAct_Forget)   { wheelhouse_joining_forget(joining, text); }
      rd_request_frame();
    }break;
  }
}

WH_VIEW_UI_FUNCTION_DEF(connect)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_ConnectViewState *v = wh_view_state(ctx, UIShell_ConnectViewState);
  rd_view_state_from_view(ctx->settings.view)->release_user_data = uishell_connect_release;
  UIShell_ConnectShown shown = {.suite = uishell_suite.handle != 0, .tender = uishell_suite.view, .shares = OS_MAC};
  if(uishell_joining.handle)
  {
    wheelhouse_joining_opened(uishell_joining.handle, &shown.opened);
    shown.joins = push_array(scratch.arena, WheelhouseJoinView, shown.opened.join_count);
    for(; shown.join_count < shown.opened.join_count; shown.join_count += 1)
    { wheelhouse_joining_join_at(uishell_joining.handle, shown.join_count, &shown.joins[shown.join_count]); }
  }
  shown.fleets = push_array(scratch.arena, UIShell_ConnectFleet, uishell_subscriptions.count);
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next)
  {
    shown.fleets[shown.fleet_count++] = (UIShell_ConnectFleet){
      .id = s->id, .name = uishell_subscription_short_name(scratch.arena, s), .publication = s->publication, .status = s->status, .standing = s->standing, .connected = s->tables && !s->stale,
    };
  }
  UIShell_ConnectAsked asked = uishell_connect_page(v, &shown, dim_2f32(ctx->rect), scratch.arena);
  uishell_connect_do(&asked);
  scratch_end(scratch);
}
