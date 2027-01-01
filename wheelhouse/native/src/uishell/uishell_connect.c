// The connecting screen: joining a fleet by an invite, approving someone's
// reply, and how each fleet stands (docs/mac-app.md). wheelhouse_joining_* does
// the joining; a fleet joined is an ordinary subscription of the Dashboard's.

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

// What a standing means to the person, and what to do about it.
internal String8
uishell_connect_advice(UIShell_ConnectFleet *fleet)
{
  switch(fleet->standing)
  {
    default: 
    {
      if(fleet->connected) { return str8_lit("Connected. The fleet's work is in the sidebar."); }
      return fleet->status.size ? str8_lit("Not connected.") : str8_lit("Reached the fleet. Reading its work…");
    }
    case WHEELHOUSE_STANDING_WAITING: { return str8_lit("Waiting for the fleet."); }
    case WHEELHOUSE_STANDING_NO_ROUTE:
    {
      return str8_lit("No route yet: this computer can't reach the fleet's. If it hasn't joined the fleet, ask someone in it for an invite, and open that below.");
    }
    case WHEELHOUSE_STANDING_NOT_ADMITTED:
    {
      return str8_lit("No permission yet: the fleet is there, and hasn't let this machine in. Send its owner the identity above. If they have added it, "
                      "check the publication with them.");
    }
    case WHEELHOUSE_STANDING_MISNAMED:
    {
      return str8_lit("Wrong publication: its host is reached, and offers this machine a different one, named below. Remove this one and connect to that.");
    }
    case WHEELHOUSE_STANDING_REFUSED: { return str8_lit("The fleet answers, and refuses something the sidebar reads, so its work isn't being followed."); }
  }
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

internal void
uishell_connect_title(UIShell_ConnectPage *p, String8 text, String8 id)
{
  UIShell_Look big = *p->l;
  big.font = big.font_strong;
  big.size *= 1.5f;
  big.line *= 1.5f;
  UI_Font(big.font) UI_FontSize(big.size) { p->y += uishell_text(&big, p->root, v2f32(p->x0, p->y), p->w, text, big.text, id, 0); }
  p->y += p->l->space_m;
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
  UI_Parent(card) UI_Font(big.font) UI_FontSize(big.size) UI_TextColor(l->text) UI_TextPadding(0)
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

// Buttons in a row that wraps, the first of them the primary one unless they
// are all `plain`. Returns the one clicked, or the count.
internal U64
uishell_connect_buttons(UIShell_ConnectPage *p, String8 *labels, String8 *ids, U64 count, B32 plain, B32 muted)
{
  UIShell_Look *l = p->l;
  U64 clicked = count;
  F32 x = p->x0;
  UI_Parent(p->root) for(U64 i = 0; i < count; i += 1)
  {
    F32 w = uishell_button_width(l, labels[i]);
    if(x > p->x0 && x + w > p->x0 + p->w) { x = p->x0; p->y += l->control_h + l->space_s; }
    Rng2F32 rect = r2f32p(x, p->y, x + w, p->y + l->control_h);
    B32 pressed = i == 0 && !plain ? uishell_button_primary(l, rect, labels[i], ids[i], muted) : uishell_button_plain(l, rect, labels[i], ids[i], 0, muted);
    if(pressed) { clicked = i; }
    x += w + l->space_s;
  }
  p->y += l->control_h + l->space_l;
  return clicked;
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
  String8 label = uishell_connect_copy_label(p, fingerprint, str8_lit("Copy")), button = push_str8f(p->arena, "%S_copy", id);
  if(uishell_connect_buttons(p, &label, &button, 1, 1, 0) == 0) { uishell_connect_copy(p, fingerprint); }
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
  String8 title = str8_lit("connect_title"), close = str8_lit("connect_close"), close_label = str8_lit("Close");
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
      uishell_connect_say(p, push_str8f(arena, "%S invited you.", inviter), l->text, str8_lit("connect_inviter"));
      B32 go = uishell_connect_field(p, &v->person, str8_lit("Your name in this fleet"), str8_zero(), 1, str8_lit("connect_person"));
      go = uishell_connect_field(p, &v->computer, str8_lit("What to call this computer"), str8_zero(), 1, str8_lit("connect_computer")) || go;
      uishell_connect_say(p, push_str8f(arena, "Joining makes a key that stays on this computer. %S still has to approve you.", inviter), l->muted, str8_lit("connect_note"));
      uishell_connect_trouble(p, o);
      String8 labels[] = {str8_lit("Join"), str8_lit("Not now")}, ids[] = {str8_lit("connect_join"), close};
      U64 clicked = uishell_connect_buttons(p, labels, ids, ArrayCount(labels), 0, o->busy);
      if(clicked == 0 || (go && !o->busy))
      {
        p->asked = (UIShell_ConnectAsked){UIShell_ConnectAct_Join, push_str8_copy(arena, uishell_text_field_text(&v->person)),
                                          push_str8_copy(arena, uishell_text_field_text(&v->computer))};
      }
      if(clicked == 1) { p->asked.act = UIShell_ConnectAct_Close; }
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
      String8 labels[] = {push_str8f(arena, "It matches, let %S in", person), str8_lit("It doesn't match"), str8_lit("Not now")};
      String8 ids[] = {str8_lit("connect_matches"), str8_lit("connect_differs"), close};
      UIShell_ConnectAct acts[] = {UIShell_ConnectAct_Approve, UIShell_ConnectAct_TurnAway, UIShell_ConnectAct_Close};
      U64 clicked = uishell_connect_buttons(p, labels, ids, ArrayCount(labels), 0, o->busy);
      if(clicked < ArrayCount(labels)) { p->asked.act = acts[clicked]; }
    }break;
    case WHEELHOUSE_OPENED_APPROVED:
    {
      uishell_connect_title(p, push_str8f(arena, "%S's computer can connect", person), title);
      uishell_connect_say(p, push_str8f(arena, "It reaches this one by itself from now on. It gets into %S once it is added to the fleet's people: in its charter by this fingerprint, or with flotilla people where the fleet has a roster.", fleet),
                          l->text, str8_lit("connect_note"));
      uishell_connect_fingerprint(p, o->fingerprint, str8_lit("connect_theirs"));
      if(uishell_connect_buttons(p, &close_label, &close, 1, 0, 0) == 0) { p->asked.act = UIShell_ConnectAct_Close; }
    }break;
    case WHEELHOUSE_OPENED_TURNED_AWAY:
    {
      uishell_connect_title(p, push_str8f(arena, "%S wasn't let in", person), title);
      uishell_connect_say(p, str8_lit("The invite or the reply was changed on the way, or the reply isn't theirs."), l->text, str8_lit("connect_why"));
      uishell_connect_say(p, str8_lit("Send a new invite, by a different route if you can."), l->text, str8_lit("connect_note"));
      if(uishell_connect_buttons(p, &close_label, &close, 1, 0, 0) == 0) { p->asked.act = UIShell_ConnectAct_Close; }
    }break;
    case WHEELHOUSE_OPENED_NOT_JOINED:
    {
      uishell_connect_title(p, push_str8f(arena, "You haven't joined %S", fleet), title);
      uishell_connect_say(p, str8_lit("The invite or your reply was changed on the way, or it wasn't your reply that was opened. Nothing on this computer trusts anyone because of it."),
                          l->text, str8_lit("connect_why"));
      uishell_connect_say(p, push_str8f(arena, "Ask %S for a new invite, by a different route if you can.", inviter), l->text, str8_lit("connect_note"));
      if(uishell_connect_buttons(p, &close_label, &close, 1, 0, 0) == 0) { p->asked.act = UIShell_ConnectAct_Close; }
    }break;
  }
}

// Copies or shares this machine's reply.
internal void
uishell_connect_reply(UIShell_ConnectPage *p, WheelhouseJoinView *join, B32 shares, String8 id)
{
  String8 reply = push_str8_copy(p->arena, uishell_sidebar_string(join->reply));
  String8 labels[] = {uishell_connect_copy_label(p, reply, str8_lit("Copy reply")), str8_lit("Share\xe2\x80\xa6")};
  String8 ids[] = {push_str8f(p->arena, "%S_copy", id), push_str8f(p->arena, "%S_share", id)};
  U64 clicked = uishell_connect_buttons(p, labels, ids, shares ? 2 : 1, 0, 0);
  if(clicked == 0) { uishell_connect_copy(p, reply); }
  else if(shares && clicked == 1) { p->asked = (UIShell_ConnectAsked){UIShell_ConnectAct_Share, reply}; }
}

// A fleet this machine is joining, from its reply on.
internal void
uishell_connect_join(UIShell_ConnectPage *p, WheelhouseJoinView *join, UIShell_ConnectShown *shown, String8 id)
{
  UIShell_Look *l = p->l;
  Arena *arena = p->arena;
  String8 fleet = uishell_connect_name(arena, join->fleet), inviter = uishell_connect_name(arena, join->inviter);
  String8 reply = push_str8_copy(arena, uishell_sidebar_string(join->reply)), title = push_str8f(arena, "%S_title", id), note = push_str8f(arena, "%S_note", id);
  switch(join->stage)
  {
    default: {}break;
    case WHEELHOUSE_JOIN_COMPARE:
    {
      uishell_connect_title(p, push_str8f(arena, "Send this reply to %S", inviter), title);
      UI_Box *card = uishell_card(l, p->root, r2f32p(p->x0, p->y, p->x0 + p->w, p->y + l->line + 2*l->space_s), l->surface, id, 0);
      uishell_text(l, card, v2f32(l->space_m, l->space_s), p->w - 2*l->space_m, push_str8f(arena, "%S\xe2\x80\xa6", str8_prefix(reply, 28)), l->text, push_str8f(arena, "%S_reply", id), 0);
      p->y += l->line + 2*l->space_s + l->space_s;
      uishell_connect_reply(p, join, shown->shares, id);
      uishell_connect_say(p, push_str8f(arena, "Once %S opens it, call each other and compare this code. It should be exactly the same on both computers:", inviter), l->text, push_str8f(arena, "%S_ask", id));
      uishell_connect_code(p, join->check);
      uishell_connect_say(p, str8_lit("Compare all of it on a call or in person, not in the chat the reply went by. This computer trusts nobody until you say it matches. "
                                      "You can close this meanwhile."), l->muted, note);
      String8 labels[] = {str8_lit("It matches"), str8_lit("It doesn't match")}, ids[] = {push_str8f(arena, "%S_matches", id), push_str8f(arena, "%S_differs", id)};
      U64 clicked = uishell_connect_buttons(p, labels, ids, ArrayCount(labels), 0, shown->opened.busy);
      if(clicked < ArrayCount(labels)) { p->asked = (UIShell_ConnectAsked){clicked == 0 ? UIShell_ConnectAct_Matches : UIShell_ConnectAct_Differs, reply}; }
    }break;
    case WHEELHOUSE_JOIN_WAITING:
    {
      uishell_connect_title(p, push_str8f(arena, join->reached ? "Almost in %S" : "Waiting to get into %S", fleet), title);
      if(join->reached)
      {
        uishell_connect_say(p, push_str8f(arena, "%S's computer lets this one connect, and the fleet hasn't let it in yet. %S adds this computer to the fleet's people: in its charter by this fingerprint, or with flotilla people where the fleet has a roster.",
                                          inviter, inviter), l->text, note);
        uishell_connect_fingerprint(p, join->fingerprint, push_str8f(arena, "%S_own", id));
      }
      else
      {
        uishell_connect_say(p, push_str8f(arena, "%S has yet to approve you. This computer connects by itself once they have. Closing this, or Wheelhouse, doesn't stop it.", inviter), l->text, note);
        uishell_connect_reply(p, join, shown->shares, id);
      }
      p->y -= l->space_l - l->space_s;
      String8 stop = str8_lit("Stop waiting");
      F32 x = p->x0 - floor_f32(l->px*0.9f);
      UI_Parent(p->root) if(uishell_button_quiet(l, r2f32p(x, p->y, x + uishell_button_width(l, stop), p->y + l->control_h), stop, push_str8f(arena, "%S_stop", id)) && !shown->opened.busy)
      { p->asked = (UIShell_ConnectAsked){UIShell_ConnectAct_Forget, reply}; }
      p->y += l->control_h + l->space_l;
    }break;
    case WHEELHOUSE_JOIN_IN:
    {
      uishell_connect_title(p, push_str8f(arena, "You're in %S", fleet), title);
      uishell_connect_say(p, str8_lit("Its work is in the sidebar."), l->text, note);
      uishell_connect_fact(p, str8_lit("You are"), uishell_sidebar_string(join->person), push_str8f(arena, "%S_person", id));
      uishell_connect_fact(p, str8_lit("This computer"), uishell_sidebar_string(join->computer), push_str8f(arena, "%S_computer", id));
      p->y += l->space_m;
      String8 label = str8_lit("Show the fleet"), show = push_str8f(arena, "%S_show", id);
      if(uishell_connect_buttons(p, &label, &show, 1, 0, 0) == 0) { p->asked = (UIShell_ConnectAsked){UIShell_ConnectAct_ShowFleet, reply}; }
    }break;
  }
}

// Whether `fleet` is one whose own section says it is in.
internal B32
uishell_connect_fleet_is_told(UIShell_ConnectShown *shown, UIShell_ConnectFleet *fleet)
{
  for(U64 i = 0; i < shown->join_count; i += 1)
  {
    WheelhouseJoinView *join = &shown->joins[i];
    if(join->stage == WHEELHOUSE_JOIN_IN && fleet->connected && str8_match(uishell_sidebar_string(join->door), fleet->name, 0)) { return 1; }
  }
  return 0;
}

internal UIShell_ConnectAsked
uishell_connect_page(UIShell_ConnectViewState *v, UIShell_ConnectShown *shown, Vec2F32 dim, Arena *arena)
{
  UIShell_Look look = uishell_look(), *l = &look;
  UI_Box *root = uishell_page_begin(l, dim, str8_lit("connect"));
  Rng2F32 column = uishell_page(l, r2f32p(0, 0, dim.x, dim.y), 0).column;
  UIShell_ConnectPage page = {v, l, arena, root, column.x0, column.x1 - column.x0, column.y0 + l->space_l}, *p = &page;
  WheelhouseSuiteView *tender = &shown->tender;
  WheelhouseOpenedView *opened = &shown->opened;

  // Another screen starts at its top.
  U64 screen = u64_hash_from_seed_str8(opened->opened*8 + shown->join_count, uishell_sidebar_string(opened->link));
  if(v->screen != screen)
  {
    v->screen = screen;
    root->view_off.y = root->view_off_target.y = 0;
  }
  if(opened->opened != WHEELHOUSE_OPENED_NOTHING)
  {
    uishell_connect_opened(p, opened);
    uishell_page_end(l, root, &v->focus, p->y + l->space_l);
    return p->asked;
  }

  for(U64 i = 0; i < shown->join_count; i += 1) { uishell_connect_join(p, &shown->joins[i], shown, push_str8f(arena, "connect_join_%llu", (unsigned long long)i)); }
  if(shown->join_count == 0) { uishell_connect_title(p, str8_lit("Connect to your fleet"), str8_lit("connect_title")); }
  else { uishell_connect_trouble(p, opened); }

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
  else if(shown->suite && tender->tender == WHEELHOUSE_TENDER_PREPARING) { stands = str8_lit("Setting up Tender, which carries the connection to your fleet\xe2\x80\xa6"); }
  else if(shown->suite && !tender->answering) { stands = str8_lit("Waiting for Tender to answer\xe2\x80\xa6"); }
  B32 ready = stands.size == 0;
  if(!ready)
  {
    Vec2F32 end = {0};
    p->y += uishell_text(l, root, v2f32(p->x0, p->y), p->w, stands, color, str8_lit("connect_tender"), &end);
    if(link.size && uishell_link(l, root, &end, p->x0, p->x0 + p->w, &p->y, link, str8_lit("connect_tender"))) { p->asked.act = UIShell_ConnectAct_TryAgain; }
    p->y += l->space_l;
  }

  //- Who this machine is, where a fleet hasn't let it in.
  B32 refused = 0;
  for(U64 i = 0; i < shown->fleet_count; i += 1) { refused = refused || shown->fleets[i].standing == WHEELHOUSE_STANDING_NOT_ADMITTED; }
  if(refused && tender->fingerprint.len)
  {
    uishell_connect_say(p, str8_lit("This computer's Tender identity:"), l->muted, str8_lit("connect_identity"));
    uishell_connect_fingerprint(p, tender->fingerprint, str8_lit("connect_own"));
  }

  //- The fleets it connects to.
  for(U64 i = 0; i < shown->fleet_count; i += 1)
  {
    UIShell_ConnectFleet *fleet = &shown->fleets[i];
    if(uishell_connect_fleet_is_told(shown, fleet)) { continue; }
    String8 id = push_str8f(arena, "connect_fleet_%llu", (unsigned long long)i);
    F32 inner = p->w - 2*l->space_m, card_y = l->space_m;
    UI_Box *card = uishell_card(l, root, r2f32p(p->x0, p->y, p->x0 + p->w, p->y), l->surface, id, 0);
    card_y += uishell_text(l, card, v2f32(l->space_m, card_y), inner, fleet->name, l->text, push_str8f(arena, "%S_name", id), 0) + l->space_s;
    card_y += uishell_text(l, card, v2f32(l->space_m, card_y), inner, uishell_connect_advice(fleet), l->text, push_str8f(arena, "%S_advice", id), 0);
    if(fleet->status.size)
    { card_y += l->space_xs + uishell_text(l, card, v2f32(l->space_m, card_y + l->space_xs), inner, fleet->status, l->muted, push_str8f(arena, "%S_status", id), 0); }
    card_y += l->space_s;
    F32 remove_w = uishell_button_width(l, str8_lit("Remove"));
    // Its text under the text above, its wash around it.
    F32 remove_x = l->space_m - floor_f32(l->px*0.9f);
    UI_Parent(card) if(uishell_button_quiet(l, r2f32p(remove_x, card_y, remove_x + remove_w, card_y + l->control_h), str8_lit("Remove"), push_str8f(arena, "%S_remove", id)))
    { p->asked = (UIShell_ConnectAsked){UIShell_ConnectAct_Remove, fleet->id}; }
    card_y += l->control_h + l->space_s;
    card->fixed_size.y = card_y;
    p->y += card_y + l->space_l;
  }

  //- An invite or a reply, pasted.
  B32 enter = uishell_connect_field(p, &v->message, str8_lit("Paste an invite, or the reply to one you sent"), str8_lit("tender://invite/\xe2\x80\xa6"), 4, str8_lit("connect_message"));
  if(shown->join_count == 0) { uishell_connect_trouble(p, opened); }
  String8 message = push_str8_copy(arena, str8_skip_chop_whitespace(uishell_text_field_text(&v->message)));
  B32 muted = message.size == 0 || !ready || opened->busy;
  String8 go = str8_lit("Open"), go_id = str8_lit("connect_go");
  if((uishell_connect_buttons(p, &go, &go_id, 1, 0, muted) == 0 || enter) && !muted)
  {
    // A fleet's publication does as well, for who has one: a wrong one's
    // advice is to connect to another.
    B32 publication = str8_find_needle(message, 0, str8_lit("://"), 0) == message.size && str8_find_needle(message, 0, str8_lit(":flotilla/http"), 0) < message.size;
    p->asked = (UIShell_ConnectAsked){publication ? UIShell_ConnectAct_Connect : UIShell_ConnectAct_Open, message};
    if(publication) { uishell_text_field_set(&v->message, str8_zero()); }
    rd_request_frame();
  }
  if(shown->fleet_count == 0 && shown->join_count == 0)
  { uishell_connect_say(p, str8_lit("Someone already in the fleet makes your invite. Nothing in it is secret, and they still have to approve you."), l->muted, str8_lit("connect_note")); }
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
    case UIShell_ConnectAct_TryAgain: { if(uishell_suite.handle) { wheelhouse_suite_retry(uishell_suite.handle); } }break;
#if OS_MAC
    case UIShell_ConnectAct_Share: { mac_wm_share_text(rd_window_state_from_cfg__existing(cfg_node_from_id(uishell_regs()->window))->os, asked->text); }break;
#else
    case UIShell_ConnectAct_Share: {}break;
#endif
    default:
    {
      if(!joining) { log_user_errorf("Tender's directory can't be found on this computer, so it can't join a fleet."); }
      else if(asked->act == UIShell_ConnectAct_Open)     { wheelhouse_joining_open(joining, text); }
      else if(asked->act == UIShell_ConnectAct_Join)     { wheelhouse_joining_join(joining, text, uishell_sidebar_text(asked->computer)); }
      else if(asked->act == UIShell_ConnectAct_Matches)  { wheelhouse_joining_compared(joining, text, 1); }
      else if(asked->act == UIShell_ConnectAct_Differs)  { wheelhouse_joining_compared(joining, text, 0); }
      else if(asked->act == UIShell_ConnectAct_Approve)  { wheelhouse_joining_answer(joining, 1); }
      else if(asked->act == UIShell_ConnectAct_TurnAway) { wheelhouse_joining_answer(joining, 0); }
      else if(asked->act == UIShell_ConnectAct_Close)    { wheelhouse_joining_close(joining); }
      else if(asked->act == UIShell_ConnectAct_Forget)   { wheelhouse_joining_forget(joining, text); }
      else if(asked->act == UIShell_ConnectAct_ShowFleet)
      {
        wheelhouse_joining_forget(joining, text);
        uishell_cmd("close_tab");
      }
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
    // The message has done its part once something opened.
    if(shown.opened.opened && v->message.field && uishell_text_field_text(&v->message).size) { uishell_text_field_set(&v->message, str8_zero()); }
  }
  shown.fleets = push_array(scratch.arena, UIShell_ConnectFleet, uishell_subscriptions.count);
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next)
  {
    shown.fleets[shown.fleet_count++] = (UIShell_ConnectFleet){
      .id = s->id, .name = uishell_subscription_name(s), .status = s->status, .standing = s->standing, .connected = s->tables && !s->stale,
    };
  }
  UIShell_ConnectAsked asked = uishell_connect_page(v, &shown, dim_2f32(ctx->rect), scratch.arena);
  uishell_connect_do(&asked);
  scratch_end(scratch);
}
