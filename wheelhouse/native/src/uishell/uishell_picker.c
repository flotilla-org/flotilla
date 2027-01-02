// The picker: the View that starts something. + opens a workspace of its own
// for it, which becomes what it starts; beside other Views it stays, and what
// it starts opens in a workspace of its own. The core keeps what is chosen and asks flotilla what it would use
// (wheelhouse-core picker.rs); docs/design/new-picker/README.md is the design.

typedef enum UIShell_PickerMake
{
  UIShell_PickerMake_Nothing,
  UIShell_PickerMake_Terminal,
  UIShell_PickerMake_Workspace,
}
UIShell_PickerMake;

// A message as last typed, so it outlives the View it was typed in.
typedef struct UIShell_PickerText UIShell_PickerText;
struct UIShell_PickerText
{
  Arena *arena;
  String8 v;
  U64 revision; // of the text field, as copied
};

// A workspace with a picker in it. Layouts change between frames, never while
// the View is built: a local kind is made, and a started convoy opened, by
// uishell_picker_tick.
typedef struct UIShell_Picker UIShell_Picker;
struct UIShell_Picker
{
  CFG_ID window;
  UIShell_WorkspaceId id;
  UIShell_PickerMake make;
  B32 waiting;                      // for a convoy it started, staying itself
  B32 held;                         // its workspace is of what it started
  B32 started;                      // what it typed has been started
  UIShell_PickerText text;          // its message, a draft when left
};

// Bounded: past it a picker just doesn't vanish when left.
global UIShell_Picker uishell_pickers[16];
global U64 uishell_picker_count;

// What a picker left unstarted had typed, for the window's next one.
typedef struct UIShell_PickerDraft UIShell_PickerDraft;
struct UIShell_PickerDraft
{
  CFG_ID window;
  UIShell_PickerText text;
};
global UIShell_PickerDraft uishell_picker_drafts[8];

internal void
uishell_picker_text_release(UIShell_PickerText *text)
{
  if(text->arena) { arena_release(text->arena); }
  MemoryZeroStruct(text);
}

internal void
uishell_picker_text_keep(UIShell_PickerText *text, UIShell_TextField *message)
{
  U64 revision = wh_text_field_revision(message->field);
  if(text->arena && text->revision == revision) { return; }
  if(!text->arena) { text->arena = arena_alloc(.reserve_size = UISHELL_TEXT_FIELD_LIMIT + KB(4), .commit_size = KB(4)); }
  arena_clear(text->arena);
  text->v = push_str8_copy(text->arena, uishell_text_field_text(message));
  text->revision = revision;
}

internal UIShell_PickerDraft *
uishell_picker_draft(CFG_ID window, B32 make)
{
  UIShell_PickerDraft *free_draft = 0;
  for EachElement(i, uishell_picker_drafts)
  {
    UIShell_PickerDraft *draft = &uishell_picker_drafts[i];
    if(draft->window == window) { return draft; }
    if(!free_draft && !draft->window) { free_draft = draft; }
  }
  if(make && free_draft) { free_draft->window = window; }
  return make ? free_draft : 0;
}

internal UIShell_Picker *
uishell_picker_find(CFG_ID window, UIShell_WorkspaceId id)
{
  for(U64 i = 0; i < uishell_picker_count; i++)
  {
    if(uishell_pickers[i].window == window && uishell_workspace_id_match(uishell_pickers[i].id, id)) { return &uishell_pickers[i]; }
  }
  if(uishell_picker_count == ArrayCount(uishell_pickers)) { return 0; }
  UIShell_Picker *picker = &uishell_pickers[uishell_picker_count++];
  MemoryZeroStruct(picker);
  picker->window = window;
  picker->id = id;
  return picker;
}

// Whether a picker is all the workspace shows.
internal B32
uishell_picker_only(CFG_Node *owner)
{
  Temp scratch = scratch_begin(0, 0);
  RD_PanelOwner panel_owner = rd_panel_owner_from_host(RD_PanelOwnerKind_Workspace, owner);
  RD_PanelTree tree = rd_panel_tree_from_arrangement(scratch.arena, panel_owner, rd_arrangement_from_panel_owner(scratch.arena, panel_owner));
  U64 pickers = 0, others = 0;
  for(RD_PanelNode *panel = tree.root; panel != &rd_nil_panel_node; panel = rd_panel_node_rec__depth_first_pre(tree.root, panel).next)
  {
    for(RD_ViewAddressNode *tab = panel->tabs.first; tab != 0; tab = tab->next)
    {
      if(str8_match(rd_cfg_from_view(tab->v)->string, str8_lit("picker"), 0)) { pickers += 1; }
      else { others += 1; }
    }
  }
  scratch_end(scratch);
  return pickers == 1 && others == 0;
}

// Whether the workspace is only its picker, as + opens one: it becomes what the
// picker starts, and goes when it is left.
internal B32
uishell_picker_alone(CFG_Node *owner)
{
  return !uishell_workspace_cfg_has_subject(owner) && uishell_picker_only(owner);
}

// The workspace is `convoy`'s from its start on, or no one's again when
// flotilla refuses that (an empty entity).
internal void
uishell_picker_bind(CFG_Node *owner, WheelhouseEntity convoy)
{
  struct { String8 key, value; } parts[] =
  {
    {str8_lit("sidebar_entity_kind"), uishell_sidebar_string(convoy.kind)},
    {str8_lit("sidebar_entity_id"), uishell_sidebar_string(convoy.id)},
    {str8_lit("sidebar_entity_provider"), uishell_sidebar_string(convoy.provider)},
  };
  for EachElement(i, parts)
  {
    if(parts[i].value.size == 0) { uishell_store_drop_setting(owner, parts[i].key); }
    else if(!str8_match(uishell_store_setting(owner, parts[i].key), parts[i].value, 0)) { uishell_store_set_setting(owner, parts[i].key, parts[i].value); }
  }
}

// An agent is up in what was started here: its workspace's own content takes
// the picker's place, as when one is opened on its subject.
internal void
uishell_picker_become(CFG_Node *owner)
{
  UIShell_SidebarResource resource = {"primary", "", "", ""};
  CFG_Node *tab = uishell_sidebar_populate(owner, &resource, 1, str8_zero());
  uishell_store_mark_follows(tab, 1);
  uishell_store_set_setting(tab, str8_lit("content_state"), str8_lit("unavailable"));
  if(cfg_node_child_from_string(owner, str8_lit("arrangement_fresh")) == &cfg_nil_node) { cfg_node_new(rd_state->cfg, owner, str8_lit("arrangement_fresh")); }
  rd_request_frame();
}

// What a picker's workspace is called until something is started in it.
read_only global String8 uishell_picker_name = str8_lit_comp("New…");

internal CFG_Node *
uishell_picker_open(CFG_Node *window, String8 group, String8 project)
{
  CFG_Node *owner = uishell_new_workspace_in(window, uishell_picker_name, group, project);
  if(owner == &cfg_nil_node) { return owner; }
  Temp scratch = scratch_begin(0, 0);
  RD_PanelOwner panel_owner = rd_panel_owner_from_host(RD_PanelOwnerKind_Workspace, owner);
  RD_Arrangement *arrangement = rd_arrangement_from_panel_owner(scratch.arena, panel_owner);
  RD_PanelID panel = rd_arrangement_clear(arrangement);
  CFG_Node *view = rd_cfg_from_view(rd_new_view_tab(arrangement, panel, str8_lit("picker"), str8_zero()));
  cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, view, str8_lit("label")), uishell_picker_name);
  rd_arrangement_set(arrangement);
  rd_panel_focus_mark(rd_panel_address(panel_owner, panel));
  scratch_end(scratch);
  uishell_picker_find(window->id, uishell_workspace_id_from_cfg(owner));
  return owner;
}

// Makes a local kind: a workspace's default panels, or a terminal. In the
// picker's own workspace when that is `alone`, else in a new one.
internal void
uishell_picker_make(UIShell_SidebarState *state, CFG_Node *window, CFG_Node *owner, UIShell_PickerMake make, B32 alone)
{
  if(!alone)
  {
    owner = uishell_new_workspace_in(window, make == UIShell_PickerMake_Terminal ? str8_lit("Terminal") : str8_zero(), str8_zero(), str8_zero());
    if(owner == &cfg_nil_node || make == UIShell_PickerMake_Workspace) { return; }
  }
  else if(str8_match(rd_label_from_cfg(owner), uishell_picker_name, 0))
  {
    WheelhouseText name = uishell_sidebar_text(str8_lit("Terminal"));
    if(make == UIShell_PickerMake_Workspace) { wheelhouse_picker_unused_name(state->core, &name); }
    uishell_store_apply_name(state, owner, str8_lit("label"), uishell_sidebar_string(name), 0, 0, 0);
  }
  Temp scratch = scratch_begin(0, 0);
  if(make == UIShell_PickerMake_Workspace) { uishell_default_workspace_panels(window, owner); }
  else
  {
    RD_PanelOwner panel_owner = rd_panel_owner_from_host(RD_PanelOwnerKind_Workspace, owner);
    RD_Arrangement *arrangement = rd_arrangement_from_panel_owner(scratch.arena, panel_owner);
    RD_PanelID panel = rd_arrangement_clear(arrangement);
    rd_new_view_tab(arrangement, panel, str8_lit("terminal"), str8_zero());
    rd_arrangement_set(arrangement);
    rd_panel_focus_mark(rd_panel_address(panel_owner, panel));
  }
  rd_request_frame();
  scratch_end(scratch);
}

internal B32
uishell_picker_selected(CFG_Node *window, UIShell_WorkspaceId id)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
  B32 selected = split.inventory.selected && uishell_workspace_id_match(split.inventory.selected->workspace_id, id);
  scratch_end(scratch);
  return selected;
}

// Before each frame: makes what a picker chose, follows what its workspace
// started, and closes a workspace that is only a picker when it is left
// without starting anything.
internal void
uishell_picker_tick(void)
{
  for(U64 i = 0; i < uishell_picker_count;)
  {
    UIShell_Picker *picker = &uishell_pickers[i];
    CFG_Node *window = cfg_node_from_id(picker->window);
    CFG_Node *owner = window != &cfg_nil_node ? uishell_workspace_node_from_id(window, picker->id) : &cfg_nil_node;
    UIShell_SidebarState *state = owner != &cfg_nil_node ? uishell_sidebar_window_state(window) : 0;
    B32 done = !state || !state->core;
    if(!done)
    {
      WheelhouseWorkspaceId workspace = uishell_sidebar_workspace(picker->id);
      WheelhouseText convoy = {0};
      if(picker->make)
      {
        done = uishell_picker_alone(owner);
        uishell_picker_make(state, window, owner, picker->make, done);
        picker->make = UIShell_PickerMake_Nothing;
      }
      else if(wheelhouse_start_held(state->core, workspace))
      {
        WheelhouseStart start = {0};
        picker->held = 1;
        if(wheelhouse_start_shown(state->core, workspace, &start)) { uishell_picker_bind(owner, start.convoy); }
      }
      // Refused: it is as it was, and the composer comes back with its reason.
      else if(picker->held && !wheelhouse_workspace_has_subject(state->core, workspace))
      {
        picker->held = 0;
        uishell_picker_bind(owner, (WheelhouseEntity){0});
        rd_request_frame();
      }
      // Of a convoy's workspace, one that was only ever its start.
      else if(uishell_workspace_cfg_has_subject(owner) && uishell_picker_only(owner))
      {
        uishell_picker_become(owner);
        done = 1;
      }
      else if(picker->held) { picker->held = 0; }
      else if(wheelhouse_picker_started_convoy(state->core, workspace, &convoy))
      {
        picker->waiting = 1;
        if(wheelhouse_picker_started_published(state->core, workspace))
        {
          WheelhouseIntent intent = {.kind = WHEELHOUSE_INTENT_OPEN_STARTED_CONVOY, .workspace_id = workspace};
          uishell_workspace_lifecycle_apply(window, &intent);
          picker->waiting = 0;
          picker->started = 1;
          uishell_picker_text_release(&picker->text);
          wheelhouse_picker_close(state->core, workspace);
        }
      }
      // Refused: the composer comes back with its reason.
      else if(picker->waiting) { picker->waiting = 0; rd_request_frame(); }
      else if(!uishell_picker_selected(window, picker->id) && uishell_picker_alone(owner))
      {
        UIShell_PickerDraft *draft = picker->text.v.size ? uishell_picker_draft(picker->window, 1) : 0;
        if(draft)
        {
          uishell_picker_text_release(&draft->text);
          draft->text = picker->text;
          MemoryZeroStruct(&picker->text);
        }
        uishell_workspace_close(window, picker->id, 0);
        done = 1;
      }
    }
    if(done && state && state->core) { wheelhouse_picker_close(state->core, uishell_sidebar_workspace(picker->id)); }
    if(done)
    {
      uishell_picker_text_release(&picker->text);
      uishell_pickers[i] = uishell_pickers[--uishell_picker_count];
    }
    else { i++; }
  }
}

// One picker's screen, as it is built.
typedef struct UIShell_PickerPage UIShell_PickerPage;
struct UIShell_PickerPage
{
  UIShell_Look look;
  Arena *scratch;
  UIShell_PickerViewState *v;
  WheelhouseCore *core;
  WheelhouseWorkspaceId workspace;
  UI_Box *root;
  F32 x0, x1, y;
};

internal void
uishell_picker_act(UIShell_PickerPage *p, U32 act, WheelhouseText key, WheelhouseText value)
{
  wheelhouse_picker_act(p->core, p->workspace, act, key, value, 0);
  p->v->copied = 0;
  rd_request_frame();
}

// The menu that is open, of a value's choices or of the workflows that say
// nothing of themselves: first in the page, so it lies over the rest.
internal void
uishell_picker_menu(UIShell_PickerPage *p, WheelhousePicker *shown)
{
  UIShell_PickerViewState *v = p->v;
  const WheelhousePickerRow *row = shown->menu;
  WheelhouseText none = {0};
  U64 undo = row && row->own, count = row ? undo + row->choice_count : shown->more ? shown->other_count : 0;
  if(count == 0) { return; }
  UIShell_Choice *choices = push_array(p->scratch, UIShell_Choice, count);
  if(undo)
  {
    String8 back = uishell_sidebar_string(row->back_to), source = uishell_sidebar_string(row->source);
    choices[0] = (UIShell_Choice){.label = str8_lit("Undo my pick"), .note = back.size ? push_str8f(p->scratch, "%S, back to: %S", source, back) : source};
  }
  for(U64 i = undo; i < count; i += 1)
  {
    if(!row)
    {
      choices[i] = (UIShell_Choice){.label = uishell_sidebar_string(shown->others[i].label), .note = uishell_sidebar_string(shown->others[i].help), .selected = shown->others[i].selected};
      continue;
    }
    const WheelhousePickerChoice *choice = &row->choices[i - undo];
    choices[i] = (UIShell_Choice)
    {
      .label = uishell_sidebar_string(choice->label),
      .note = uishell_sidebar_string(choice->note),
      .selected = choice->selected,
      .dimmed = choice->dimmed,
      .refused = choice->refused,
    };
  }
  U64 chosen = uishell_menu_choices(&p->look, p->root, &v->menu, &v->focus, p->x0, p->x1, choices, count, str8_lit("picker"));
  if(chosen == count) { return; }
  if(!row)
  {
    uishell_picker_act(p, WHEELHOUSE_PICKER_CHOOSE_WORKFLOW, shown->others[chosen].workflow, none);
    uishell_page_focus(&v->focus, uishell_text_box_key(str8_lit("picker_message")));
    v->refusal_size = 0;
  }
  else if(chosen < undo) { uishell_picker_act(p, WHEELHOUSE_PICKER_UNDO, row->key, none); }
  else { uishell_picker_act(p, WHEELHOUSE_PICKER_CHOOSE, row->key, row->choices[chosen - undo].value); }
}

// Closes the open menu when the person has turned from it, before the core is
// asked what to show.
internal void
uishell_picker_dismiss(UIShell_PickerPage *p)
{
  WheelhouseText none = {0};
  if(uishell_menu_dismissed(&p->v->menu, p->root, &p->v->focus, str8_lit("picker"))) { uishell_picker_act(p, WHEELHOUSE_PICKER_CLOSE_MENU, none, none); }
}

// A kind of work, by its name: the picked one is washed and ringed.
internal B32
uishell_picker_kind(UIShell_Look *l, Rng2F32 rect, WheelhousePickerKind *kind, String8 id)
{
  UI_Box *box = &ui_nil_box;
  UI_Rect(rect) UI_CornerRadius(ui_corner_radius_fit(rect, l->radius_pill)) UI_TextAlignment(UI_TextAlign_Center)
    UI_BackgroundColor(kind->selected ? l->surface : v4f32(0, 0, 0, 0)) UI_TextColor(kind->selected ? l->text : l->muted)
  {
    ui_set_next_border_color(l->edge);
    box = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawText|UI_BoxFlag_DrawHotEffects|
                                    UI_BoxFlag_DrawActiveEffects|(kind->selected ? UI_BoxFlag_DrawBorder : 0)|UI_BoxFlag_DisableFocusOverlay|
                                    UI_BoxFlag_DisableFocusBorder, "%S###%S_kind", uishell_sidebar_string(kind->label), id);
  }
  uishell_focus_ring(l, box);
  UI_Signal sig = ui_signal_from_box(box);
  if(ui_pointed_at(box) && kind->help.len) UI_Tooltip RD_Font(RD_FontSlot_Main)
  {
    ui_state->tooltip_anchor_key = box->key;
    ui_label(uishell_sidebar_string(kind->help));
  }
  return ui_clicked(sig);
}

// The kinds, in a row that wraps, and after them the menu of those that say
// nothing of themselves. Returns the one clicked, or 0.
internal const WheelhousePickerKind *
uishell_picker_kinds(UIShell_PickerPage *p, WheelhousePicker *shown)
{
  UIShell_Look *l = &p->look;
  WheelhouseText none = {0};
  const WheelhousePickerKind *clicked = 0;
  UIShell_Chip others = {.label = str8_lit("Other"), .open = shown->more};
  F32 x = p->x0;
  U64 count = shown->kind_count + (shown->other_count != 0);
  for(U64 i = 0; i < count; i += 1)
  {
    WheelhousePickerKind *kind = i < shown->kind_count ? (WheelhousePickerKind *)&shown->kinds[i] : 0;
    F32 w = kind ? uishell_text_width(l, l->font, uishell_sidebar_string(kind->label)) + 2*l->space_s : uishell_chip_value_width(l, &others);
    w = Min(w, p->x1 - p->x0);
    // The padding right of the menu's arrow isn't seen, and may hang over.
    if(x > p->x0 && x + w > p->x1 + (kind ? 0 : l->space_m)) { x = p->x0; p->y += l->control_h + l->space_xs; }
    Rng2F32 rect = r2f32p(x, p->y, x + w, p->y + l->control_h);
    UI_Parent(p->root)
    {
      if(kind) { if(uishell_picker_kind(l, rect, kind, push_str8f(p->scratch, "picker_%llu", (unsigned long long)i))) { clicked = kind; } }
      else
      {
        UI_Signal sig = {0};
        UI_TextColor(l->muted) { sig = uishell_chip_value(l, rect, &others, str8_lit("picker_others")); }
        if(ui_clicked(sig))
        {
          uishell_picker_act(p, WHEELHOUSE_PICKER_TOGGLE_MORE, none, none);
          uishell_menu_from(&p->v->menu, p->root, sig.box->key, sig.box->key);
        }
      }
    }
    x += w;
  }
  p->y += l->control_h;
  return clicked;
}

// Under a value that can be changed: dashed, or whole once the person has
// picked it.
typedef struct UIShell_PickerUnderline UIShell_PickerUnderline;
struct UIShell_PickerUnderline
{
  Vec4F32 color;
  B32 whole;
};

internal UI_BOX_CUSTOM_DRAW(uishell_picker_underline_draw)
{
  UIShell_PickerUnderline *u = (UIShell_PickerUnderline *)user_data;
  Rng2F32 r = box->rect;
  F32 dash = floor_f32(box->font_size*0.25f);
  if(u->whole) { dr_rect(r2f32p(r.x0, r.y1, r.x1, r.y1 + 1), u->color, 0, 0, 0); return; }
  for(F32 x = r.x0; x < r.x1; x += 2*dash) { dr_rect(r2f32p(x, r.y1, Min(x + dash, r.x1), r.y1 + 1), u->color, 0, 0, 0); }
}

// A value in a sentence, which can be pressed.
internal UI_Signal
uishell_picker_word(UIShell_PickerPage *p, Rng2F32 rect, const WheelhousePickerWord *word, B32 waiting)
{
  UIShell_Look *l = &p->look;
  UI_Box *box = &ui_nil_box;
  UI_Parent(p->root) UI_Rect(rect) UI_CornerRadius(l->radius_small) UI_TextPadding(0) UI_HoverCursor(WM_Cursor_HandPoint)
    UI_Font(word->own ? l->font_strong : l->font) UI_TextColor(waiting ? l->waiting : l->text)
    UI_BackgroundColor(word->open ? l->hover : v4f32(0, 0, 0, 0))
  {
    box = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawText|UI_BoxFlag_DrawHotEffects|
                                    UI_BoxFlag_DrawActiveEffects|UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, "%S###picker_%S_word",
                                    uishell_sidebar_string(word->text), uishell_sidebar_string(word->key));
  }
  UIShell_PickerUnderline *u = push_array(ui_build_arena(), UIShell_PickerUnderline, 1);
  u->color = word->own ? l->text : l->muted;
  u->whole = word->own;
  ui_box_equip_custom_draw(box, uishell_picker_underline_draw, u);
  uishell_focus_ring(l, box);
  UI_Signal sig = ui_signal_from_box(box);
  String8 text = uishell_sidebar_string(word->text), about = uishell_sidebar_string(word->about);
  B32 cut = uishell_text_width(l, word->own ? l->font_strong : l->font, text) > dim_2f32(rect).x + 1;
  if(ui_pointed_at(box) && (cut || about.size)) UI_Tooltip RD_Font(RD_FontSlot_Main)
  {
    ui_state->tooltip_anchor_key = box->key;
    if(cut) { ui_label(text); }
    if(about.size) { ui_label(about); }
  }
  return sig;
}

// Lays `words` out from `p->y` as running text, values unbroken where a line
// has room for them, or with `measure` only says how tall they are at their
// longest. Returns the value pressed, or `count`.
internal U64
uishell_picker_words(UIShell_PickerPage *p, const WheelhousePickerWord *words, U64 count, B32 asking, B32 measure, String8 id, F32 *height_out)
{
  UIShell_Look *l = &p->look;
  U64 pressed = count, pieces = 0;
  F32 x0 = p->x0, x1 = p->x1, x = x0, y = 0, step = l->line + l->space_xs;
  for(U64 i = 0; i < count; i += 1)
  {
    const WheelhousePickerWord *word = &words[i];
    String8 text = uishell_sidebar_string(measure ? word->longest : word->text);
    if(word->key.len)
    {
      // What is written right after it stays with it.
      String8 next = i + 1 < count ? uishell_sidebar_string(words[i + 1].text) : str8_zero();
      F32 tail = uishell_text_width(l, l->font, str8_prefix(next, str8_find_needle(next, 0, str8_lit(" "), 0)));
      F32 w = uishell_text_width(l, measure || word->own ? l->font_strong : l->font, text);
      if(x > x0 && x + w + tail > x1) { x = x0; y += step; }
      w = Min(w, x1 - x - tail);
      if(!measure && ui_clicked(uishell_picker_word(p, r2f32p(x, p->y + y, x + w, p->y + y + l->line), word, asking && !word->own && !word->steady))) { pressed = i; }
      x += w;
      continue;
    }
    for(U64 at = 0; at < text.size;)
    {
      if(x == x0) { for(; at < text.size && text.str[at] == ' '; at += 1) {} }
      String8 rest = str8_skip(text, at);
      U64 fits = 0;
      for(U64 end = 0; end < rest.size;)
      {
        for(; end < rest.size && rest.str[end] == ' '; end += 1) {}
        for(; end < rest.size && rest.str[end] != ' '; end += 1) {}
        if(x + uishell_text_width(l, l->font, str8_prefix(rest, end)) > x1) { break; }
        fits = end;
      }
      B32 rests = str8_skip_chop_whitespace(str8_skip(rest, fits)).size != 0;
      if(fits == 0 && rests && x > x0) { x = x0; y += step; continue; }
      String8 piece = rests ? str8_prefix(rest, fits ? fits : str8_find_needle(rest, 1, str8_lit(" "), 0)) : rest;
      F32 w = uishell_text_width(l, l->font, piece);
      if(!measure && piece.size) UI_Parent(p->root) UI_Rect(r2f32p(x, p->y + y, x + w, p->y + y + l->line)) UI_TextPadding(0) UI_TextColor(l->muted)
      {
        UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText|UI_BoxFlag_DisableTextTrunc, "###%S_line_%llu", id, (unsigned long long)pieces);
        ui_box_equip_display_string(box, piece);
      }
      pieces += 1;
      x += w;
      at += piece.size;
      if(rests) { x = x0; y += step; }
    }
  }
  *height_out = y + step;
  return pressed;
}

// Opens the menu of the value `word` names, or what it is typed in.
internal void
uishell_picker_open_word(UIShell_PickerPage *p, const WheelhousePickerWord *word)
{
  WheelhouseText none = {0};
  String8 id = push_str8f(p->scratch, "picker_%S", uishell_sidebar_string(word->key));
  UI_Key key = ui_key_from_string(p->root->key, push_str8f(p->scratch, "###%S_word", id));
  B32 typed = word->typed;
  uishell_picker_act(p, WHEELHOUSE_PICKER_OPEN_WORD, word->key, none);
  if(typed) { uishell_page_focus(&p->v->focus, uishell_text_box_key(id)); }
  else { uishell_menu_from(&p->v->menu, p->root, key, key); }
}

// What Start will open, in one sentence, and the picks it has no place for.
// Returns where what comes after it can go at the least, whatever it says.
internal F32
uishell_picker_sentence(UIShell_PickerPage *p, WheelhousePicker *shown)
{
  UIShell_Look *l = &p->look;
  WheelhouseText none = {0};
  U64 count = shown->word_count + 2;
  WheelhousePickerWord *words = push_array(p->scratch, WheelhousePickerWord, count), *more = &words[count - 1];
  MemoryCopy(words, shown->sentence, shown->word_count*sizeof(*words));
  more[-1].text = more[-1].longest = uishell_sidebar_text(str8_lit(" "));
  *more = (WheelhousePickerWord){.key = uishell_sidebar_text(str8_lit("more")), .text = uishell_sidebar_text(shown->options ? str8_lit("Less") : str8_lit("More…")),
                                 .longest = uishell_sidebar_text(str8_lit("More…")), .steady = 1};
  F32 most = 0, height = 0;
  uishell_picker_words(p, words, count, 0, 1, str8_zero(), &most);
  F32 least = p->y + most;
  U64 pressed = uishell_picker_words(p, words, count, shown->asking, 0, str8_lit("picker_sentence"), &height);
  p->y += height;
  if(pressed == count - 1) { uishell_picker_act(p, WHEELHOUSE_PICKER_TOGGLE_OPTIONS, none, none); }
  else if(pressed < count) { uishell_picker_open_word(p, &words[pressed]); }
  if(shown->picked_count)
  {
    pressed = uishell_picker_words(p, shown->picked, shown->picked_count, shown->asking, 0, str8_lit("picker_picked"), &height);
    p->y += height;
    if(pressed < shown->picked_count) { uishell_picker_open_word(p, &shown->picked[pressed]); }
  }
  return least;
}

// A line that says something, with a link after it when it has one.
internal B32
uishell_picker_said(UIShell_PickerPage *p, String8 text, Vec4F32 color, String8 link, String8 id)
{
  UIShell_Look *l = &p->look;
  Vec2F32 end = {0};
  F32 x0 = p->x0;
  p->y += l->space_s;
  p->y += uishell_text(l, p->root, v2f32(x0, p->y), p->x1 - x0, text, color, id, &end);
  return link.size && uishell_link(l, p->root, &end, x0, p->x1, &p->y, link, id);
}

// Why a start would be refused: the line that says it, a link to what stands
// behind that and one that mends it, and under them what stands behind it.
internal void
uishell_picker_trouble(UIShell_PickerPage *p, WheelhousePickerTrouble *trouble, B32 retry, String8 id)
{
  UIShell_Look *l = &p->look;
  WheelhouseText none = {0};
  Vec2F32 end = {0};
  F32 x0 = p->x0;
  String8 fix = retry ? str8_lit("Try again") : uishell_sidebar_string(trouble->fix);
  p->y += l->space_s;
  p->y += uishell_text(l, p->root, v2f32(x0, p->y), p->x1 - x0, uishell_sidebar_string(trouble->text), l->refusal, id, &end);
  if(trouble->why.len && uishell_link(l, p->root, &end, x0, p->x1, &p->y, trouble->why_open ? str8_lit("Hide") : str8_lit("Why?"), push_str8f(p->scratch, "%S_why", id)))
  { uishell_picker_act(p, WHEELHOUSE_PICKER_TOGGLE_WHY, none, trouble->text); }
  if(fix.size && uishell_link(l, p->root, &end, x0, p->x1, &p->y, fix, id))
  { uishell_picker_act(p, retry ? WHEELHOUSE_PICKER_RETRY : WHEELHOUSE_PICKER_UNDO, retry ? none : trouble->undo, none); }
  if(trouble->why_open)
  { p->y += uishell_text(l, p->root, v2f32(x0, p->y), p->x1 - x0, uishell_sidebar_string(trouble->why), l->muted, push_str8f(p->scratch, "%S_behind", id), 0); }
}

// The box a text row is typed in: read again when the core changed it. A row
// no longer shown gives its box up.
internal UIShell_TextBox *
uishell_picker_field(UIShell_PickerViewState *v, WheelhousePicker *shown, WheelhousePickerRow *row)
{
  U64 key = u64_hash_from_str8(uishell_sidebar_string(row->key));
  UIShell_PickerField *field = 0;
  for(UIShell_PickerField *f = v->first_field; f; f = f->next)
  {
    if(f->row == key) { field = f; break; }
    B32 used = 0;
    for(U64 i = 0; i < shown->row_count && !used; i += 1) { used = f->row == u64_hash_from_str8(uishell_sidebar_string(shown->rows[i].key)); }
    if(!used) { field = f; }
  }
  if(!field)
  {
    field = push_array(v->arena, UIShell_PickerField, 1);
    SLLStackPush(v->first_field, field);
  }
  if(field->row != key || field->texts != shown->texts)
  {
    field->row = key;
    field->texts = shown->texts;
    uishell_text_box_set(&field->box, uishell_sidebar_string(row->value));
  }
  return &field->box;
}

// The options' card: each value and where it comes from.
internal void
uishell_picker_rows(UIShell_PickerPage *p, WheelhousePicker *shown)
{
  UIShell_PickerViewState *v = p->v;
  UIShell_Look *l = &p->look;
  WheelhouseText none = {0};
  F32 w = p->x1 - p->x0;
  UI_Box *list = &ui_nil_box;
  p->y += l->space_s;
  Rng2F32 rect = r2f32p(p->x0, p->y, p->x1, p->y);
  UI_Parent(p->root) { list = uishell_card(l, p->root, rect, l->surface, str8_lit("picker_options"), 0); }
  list->fixed_size.x = w;
  F32 y = l->space_xs;
  for(U64 i = 0; i < shown->row_count; i += 1)
  {
    WheelhousePickerRow *row = (WheelhousePickerRow *)&shown->rows[i];
    String8 id = push_str8f(p->scratch, "picker_%S", uishell_sidebar_string(row->key));
    UIShell_Setting setting = {
      .label = uishell_sidebar_string(row->label),
      .value = uishell_sidebar_string(row->value),
      .source = uishell_sidebar_string(row->source),
      .own = row->own,
      .waiting = shown->asking,
    };
    if(row->kind == WHEELHOUSE_PICKER_TEXT)
    {
      UIShell_TextBox *box = uishell_picker_field(v, shown, row);
      U64 before = u64_hash_from_str8(uishell_text_box_text(box));
      UIShell_TextBoxParams params = {
        .id = id,
        .focus = p->root->key,
        .width = uishell_setting_text_width(l, w),
        .max_lines = 4,
        .placeholder = uishell_sidebar_string(row->placeholder),
        .page = &v->focus,
      };
      UIShell_TextBoxFrame field = uishell_text_box_keys(l, box, &params, p->scratch);
      setting.value = str8_zero();
      if(uishell_setting_text(l, list, &y, &setting, box, &field, id)) { uishell_picker_act(p, WHEELHOUSE_PICKER_UNDO, row->key, none); continue; }
      if(u64_hash_from_str8(uishell_text_box_text(box)) != before)
      { uishell_picker_act(p, WHEELHOUSE_PICKER_TYPE, row->key, uishell_sidebar_text(uishell_text_box_text(box))); }
      continue;
    }
    UIShell_SettingSignal sig = uishell_setting(l, list, &y, &setting, id, row->open);
    if(sig.undone) { uishell_picker_act(p, WHEELHOUSE_PICKER_UNDO, row->key, none); }
    if(sig.clicked)
    {
      uishell_picker_act(p, WHEELHOUSE_PICKER_TOGGLE_ROW, row->key, none);
      uishell_menu_from(&v->menu, p->root, sig.control, sig.at);
    }
  }
  if(shown->options)
  {
    String8 copy = v->copied ? str8_lit("Copied") : str8_lit("Copy as command");
    F32 copy_w = uishell_button_width(l, copy);
    y += l->space_xs;
    UI_Parent(list) if(uishell_button_quiet(l, r2f32p(l->space_xs, y, l->space_xs + copy_w, y + l->control_h), copy, str8_lit("picker_copy")))
    {
      WheelhouseText command = {0};
      if(wheelhouse_picker_command(p->core, p->workspace, uishell_sidebar_text(uishell_text_field_text(&v->message)), &command))
      {
        wm_set_clipboard_text(uishell_sidebar_string(command));
        v->copied = 1;
      }
    }
    y += l->control_h;
  }
  y += l->space_xs;
  list->fixed_size.y = y;
  p->y += y;
}

// The message box: what to do, and Start. Returns whether it was started.
internal B32
uishell_picker_composer(UIShell_PickerPage *p, WheelhousePicker *shown)
{
  UIShell_PickerViewState *v = p->v;
  UIShell_Look *l = &p->look;
  F32 w = p->x1 - p->x0;
  UIShell_TextFieldParams params = {
    .id = str8_lit("picker_message"),
    .focus = p->root->key,
    .width = w - 2*l->space_m,
    .max_lines = 12,
    .page = &v->focus,
  };
  UIShell_TextFieldFrame field = uishell_text_field_keys(l, &v->message, &params);
  B32 ready = shown->ready && str8_skip_chop_whitespace(uishell_text_field_text(&v->message)).size != 0;

  // Three lines at the least, so it reads as the place to write.
  F32 text_h = Max(field.height, 3*l->line), card_h = l->space_m + text_h + l->space_s + l->control_h + l->space_s;
  // Lighter than the page in a light theme too, where a card is darker.
  Vec4F32 fill = uishell_look_luminance(l->background) < 0.2f ? l->surface : l->raised;
  UI_Box *card = uishell_card_of(l, WHEELHOUSE_PART_MESSAGE_BOX, p->root, r2f32p(p->x0, p->y, p->x1, p->y + card_h), fill, str8_lit("picker_message"), 0);
  card->flags |= UI_BoxFlag_DrawDropShadow;
  B32 start = field.enter;
  UI_Parent(card)
  {
    uishell_text_field_build(l, &v->message, &field, r2f32p(l->space_m, l->space_m, l->space_m + params.width, l->space_m + text_h));
    String8 label = str8_lit("Start");
    F32 y = card_h - l->space_s - l->control_h;
    if(uishell_button_primary(l, r2f32p(w - l->space_s - uishell_button_width(l, label), y, w - l->space_s, y + l->control_h), label, str8_lit("picker_start"), !ready)) { start = 1; }
  }
  p->y += card_h;
  return start && ready;
}

// What the workspace started, in place of the picker: what was asked for, how
// it is going, and once it has failed, what can be done.
internal void
uishell_picker_start(UIShell_PickerPage *p, WheelhouseStart *start, void (*wake)(void))
{
  UIShell_Look *l = &p->look;
  String8 message = uishell_sidebar_string(start->message);
  F32 w = p->x1 - p->x0, inner = w - 2*l->space_m;
  UIShell_TextLines lines = uishell_text_lines(p->scratch, message, l->font, l->size, inner);
  F32 card_h = lines.count*l->line + 2*l->space_m;
  UI_Box *card = uishell_card(l, p->root, r2f32p(p->x0, p->y, p->x1, p->y + card_h), l->surface, str8_lit("start_message"), 0);
  uishell_text(l, card, v2f32(l->space_m, l->space_m), inner, message, l->text, str8_lit("start_message_text"), 0);
  p->y += card_h + l->space_l;
  UI_Parent(p->root) UI_Rect(r2f32p(p->x0, p->y, p->x1, p->y + l->line*1.4f)) UI_FontSize(l->size*1.3f) UI_TextPadding(0)
    UI_TextColor(start->over ? l->refusal : l->text)
  {
    ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###start_heading"), uishell_sidebar_string(start->heading));
  }
  p->y += l->line*1.4f + l->space_xs;
  p->y += uishell_text(l, p->root, v2f32(p->x0, p->y), w, uishell_sidebar_string(start->detail), start->over ? l->text : l->muted, str8_lit("start_detail"), 0);
  if(!start->over)
  {
    // What had the keys is gone: Tab starts afresh on what comes once it is over.
    p->root->default_nav_focus_next_hot_key = p->root->default_nav_focus_next_active_key = ui_key_zero();
    return;
  }
  p->y += l->space_m;
  String8 again = str8_lit("Try again"), change = str8_lit("Change something first");
  F32 again_w = uishell_button_width(l, again), change_w = uishell_button_width(l, change), x = p->x0 + again_w + l->space_s;
  B32 retry = 0, edit = 0;
  UI_Parent(p->root)
  {
    retry = uishell_button_primary(l, r2f32p(p->x0, p->y, p->x0 + again_w, p->y + l->control_h), again, str8_lit("start_again"), 0);
    edit = uishell_button_plain(l, r2f32p(x, p->y, x + change_w, p->y + l->control_h), change, str8_lit("start_change"), 0, 0);
  }
  p->y += l->control_h;
  UIShell_PickerViewState *v = p->v;
  if(retry || edit)
  {
    char *error = 0;
    v->refusal_size = 0;
    B32 ok = retry ? wheelhouse_start_retry(p->core, p->workspace, wake, &error) == WHEELHOUSE_INTENT_ACCEPTED :
                     wheelhouse_start_change(p->core, p->workspace, &error);
    if(!ok)
    {
      String8 refusal = str8_cstring(error ? error : "flotilla could not be asked");
      v->refusal_size = Min(refusal.size, sizeof(v->refusal));
      MemoryCopy(v->refusal, refusal.str, v->refusal_size);
    }
    wheelhouse_string_free(error);
    rd_request_frame();
  }
  if(v->refusal_size) { uishell_picker_said(p, str8(v->refusal, v->refusal_size), l->refusal, str8_zero(), str8_lit("start_refused")); }
}

// The picker's page. Returns what was asked to be made here, and in
// `start_out` whether its message was started.
internal UIShell_PickerMake
uishell_picker_page(UIShell_PickerViewState *v, WheelhouseCore *core, WheelhouseWorkspaceId workspace, Vec2F32 dim, void (*wake)(void), B32 *start_out, F32 *height_out)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_PickerMake make = UIShell_PickerMake_Nothing;
  UIShell_PickerPage page = {.look = uishell_look(), .scratch = scratch.arena, .v = v, .core = core, .workspace = workspace}, *p = &page;
  UIShell_Look *l = &p->look;
  WheelhouseText none = {0};
  p->root = uishell_page_begin(l, dim, str8_lit("picker"));
  Rng2F32 column = uishell_page(l, r2f32p(0, 0, dim.x, dim.y), 0).column;
  F32 w = Min(dim_2f32(column).x, floor_f32(l->px*41.25f));
  p->x0 = column.x0 + floor_f32((dim_2f32(column).x - w)/2), p->x1 = p->x0 + w, p->y = column.y0 + l->space_l;

  uishell_picker_dismiss(p);
  WheelhouseText convoy = {0};
  WheelhousePicker shown = {0};
  WheelhouseStart start = {0};
  if(wheelhouse_start_shown(core, workspace, &start)) { v->opened = 0; uishell_picker_start(p, &start, wake); }
  else if(wheelhouse_picker_started_convoy(core, workspace, &convoy))
  {
    WheelhouseText away = {0};
    wheelhouse_picker_started_out_of_reach(core, workspace, &away);
    uishell_picker_said(p, push_str8f(scratch.arena, "Starting %S… %S", uishell_sidebar_string(convoy),
                                      away.len ? uishell_sidebar_string(away) : str8_lit("its workspace opens once flotilla publishes it.")),
                        l->muted, str8_zero(), str8_lit("picker_starting"));
  }
  else if(wheelhouse_picker_show(core, workspace, v->beside, wake, &shown, 0))
  {
    if(!v->opened) { v->opened = 1; uishell_page_focus(&v->focus, uishell_text_box_key(str8_lit("picker_message"))); }
    uishell_picker_menu(p, &shown);
    const WheelhousePickerKind *clicked = 0;
    // Before flotilla first answers there is no kind to name.
    if(shown.kind_count + shown.other_count) { clicked = uishell_picker_kinds(p, &shown); }
    else
    {
      F32 y = p->y;
      if(shown.asking) { uishell_picker_said(p, str8_lit("Asking flotilla what it offers…"), l->muted, str8_zero(), str8_lit("picker_asking")); }
      p->y = y + l->control_h;
    }
    p->y += 2*l->space_l;
    F32 question = l->size*1.5f;
    UIShell_TextLines lines = uishell_text_lines(scratch.arena, uishell_sidebar_string(shown.question), l->font, question, p->x1 - p->x0);
    UI_Parent(p->root) UI_FontSize(question) UI_TextPadding(0) for(U64 i = 0; i < lines.count; i += 1)
    UI_Rect(r2f32p(p->x0, p->y + i*l->line*1.6f, p->x1, p->y + (i + 1)*l->line*1.6f))
    {
      UI_Box *line = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText|UI_BoxFlag_DisableTextTrunc, "###picker_question_%llu", (unsigned long long)i);
      ui_box_equip_display_string(line, str8_substr(uishell_sidebar_string(shown.question), lines.v[i]));
    }
    p->y += Max(lines.count, 1)*l->line*1.6f + l->space_s;
    *start_out = uishell_picker_composer(p, &shown);
    p->y += l->space_m;
    F32 rest = shown.word_count ? uishell_picker_sentence(p, &shown) : p->y;
    if(clicked)
    {
      uishell_picker_act(p, WHEELHOUSE_PICKER_CHOOSE_WORKFLOW, clicked->workflow, none);
      uishell_page_focus(&v->focus, uishell_text_box_key(str8_lit("picker_message")));
      v->refusal_size = 0;
    }
    if(shown.changed.len && uishell_picker_said(p, uishell_sidebar_string(shown.changed), l->muted, str8_lit("Undo"), str8_lit("picker_changed")))
    { uishell_picker_act(p, WHEELHOUSE_PICKER_RESTORE, none, none); }
    for(U64 i = 0; i < shown.trouble_count; i += 1)
    {
      uishell_picker_trouble(p, (WheelhousePickerTrouble *)&shown.troubles[i], shown.unreachable && i == 0,
                             push_str8f(scratch.arena, "picker_trouble_%llu", (unsigned long long)i));
    }
    if(v->message.refused)
    {
      uishell_picker_said(p, push_str8f(scratch.arena, "That would make the message too long, so none of it was put in. It can hold %llu KB.",
                                        (unsigned long long)(UISHELL_TEXT_FIELD_LIMIT/KB(1))), l->refusal, str8_zero(), str8_lit("picker_too_long"));
    }
    WheelhouseText refused = {0};
    if(v->refusal_size) { uishell_picker_said(p, str8(v->refusal, v->refusal_size), l->refusal, str8_zero(), str8_lit("picker_refused")); }
    else if(wheelhouse_picker_start_refusal(core, workspace, &refused))
    { uishell_picker_said(p, push_str8f(scratch.arena, "flotilla refused the start: %S", uishell_sidebar_string(refused)), l->refusal, str8_zero(), str8_lit("picker_refused")); }
    if(shown.row_count || shown.options) { uishell_picker_rows(p, &shown); }
    // Room for a line or two about the sentence, so most leave the rest where it is.
    else { p->y = Max(p->y, rest + 2*(l->space_s + l->line)); }
    p->y += l->space_l;

    WheelhousePickerWord local[] = {
      {.text = uishell_sidebar_text(str8_lit("Or just open "))},
      {.key = uishell_sidebar_text(str8_lit("terminal")), .text = uishell_sidebar_text(str8_lit("a terminal")), .steady = 1},
      {.text = uishell_sidebar_text(str8_lit(" or "))},
      {.key = uishell_sidebar_text(str8_lit("empty")), .text = uishell_sidebar_text(str8_lit("an empty workspace")), .steady = 1},
      {.text = uishell_sidebar_text(str8_lit("."))},
    };
    F32 height = 0;
    U64 made = uishell_picker_words(p, local, ArrayCount(local), 0, 0, str8_lit("picker_local"), &height);
    if(made < ArrayCount(local)) { make = made == 1 ? UIShell_PickerMake_Terminal : UIShell_PickerMake_Workspace; }
    p->y += height;
  }
  *height_out = p->y + l->space_l;
  uishell_page_end(l, p->root, &v->focus, *height_out);
  scratch_end(scratch);
  return make;
}

internal void
uishell_picker_release(void *user_data)
{
  uishell_text_field_release(&((UIShell_PickerViewState *)user_data)->message);
}

WH_VIEW_UI_FUNCTION_DEF(picker)
{
  UIShell_PickerViewState *v = wh_view_state(ctx, UIShell_PickerViewState);
  CFG_Node *window = cfg_node_from_id(uishell_regs()->window);
  UIShell_SidebarState *state = uishell_sidebar_window_state(window);
  if(!state || !state->core || ctx->settings.view.owner != RD_ViewOwnerKind_Workspace)
  {
    UI_TagF("weak") ui_label(str8_lit("Nothing can be started here."));
    return;
  }
  UIShell_WorkspaceId id = ctx->settings.view.id;
  WheelhouseWorkspaceId workspace = uishell_sidebar_workspace(id);
  // Found again with a workspace restored, too.
  UIShell_Picker *picker = uishell_picker_find(window->id, id);
  if(!v->initialized)
  {
    v->initialized = 1;
    v->arena = rd_push_view_arena();
    if(picker)
    {
      uishell_text_field_set(&v->message, picker->text.v);
      picker->text.revision = max_U64;  // another field's
    }
    rd_view_state_from_view(ctx->settings.view)->release_user_data = uishell_picker_release;
    UIShell_PickerDraft *draft = uishell_picker_draft(window->id, 0);
    if(draft && !(picker && picker->text.v.size))
    {
      uishell_text_field_set(&v->message, draft->text.v);
      uishell_picker_text_release(&draft->text);
      draft->window = 0;
    }
  }
  if(picker && picker->started)
  {
    picker->started = 0;
    uishell_text_field_set(&v->message, str8_zero());
  }
  B32 start = 0;
  F32 height = 0;
  B32 held = wheelhouse_start_held(state->core, workspace);
  WheelhouseStart started = {0};
  B32 changing = held && !wheelhouse_start_shown(state->core, workspace, &started);
  WheelhouseText kept = {0};
  if(changing && !v->filled && wheelhouse_start_fill(state->core, workspace, &kept)) { uishell_text_field_set(&v->message, uishell_sidebar_string(kept)); }
  v->filled = changing;
  v->beside = !held && !uishell_picker_alone(uishell_workspace_node_from_id(window, id));
  UIShell_PickerMake make = uishell_picker_page(v, state->core, workspace, dim_2f32(ctx->rect), wm_send_wakeup_event, &start, &height);
  rd_view_fit_height(ctx->settings.view, height);
  String8 message = uishell_text_field_text(&v->message);
  if(picker && !picker->make)
  {
    picker->make = make;
    uishell_picker_text_keep(&picker->text, &v->message);
    if(make) { rd_request_frame(); }
  }
  if(start)
  {
    char *error = 0;
    U64 receipt = 0;
    v->refusal_size = 0;
    if(wheelhouse_picker_start(state->core, workspace, uishell_sidebar_text(message), v->beside, wm_send_wakeup_event, &receipt, &error) == WHEELHOUSE_INTENT_ACCEPTED)
    {
      uishell_sidebar_refresh(state);
    }
    else
    {
      String8 refusal = str8_cstring(error ? error : "flotilla could not be asked to start it");
      v->refusal_size = Min(refusal.size, sizeof(v->refusal));
      MemoryCopy(v->refusal, refusal.str, v->refusal_size);
    }
    wheelhouse_string_free(error);
    rd_request_frame();
  }
}
