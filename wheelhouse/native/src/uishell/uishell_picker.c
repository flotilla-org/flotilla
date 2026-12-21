// The picker (#4962): what + opens, a workspace whose one View chooses what
// to start in it. docs/design/new-picker-mockup.html is the design; the
// core keeps what it remembers and starts convoys (wheelhouse-core picker.rs).

typedef enum UIShell_PickerField
{
  UIShell_PickerField_Message,      // a workflow's first message; a terminal's command; a workspace's name
  UIShell_PickerField_Title,
  UIShell_PickerField_Agent,
  UIShell_PickerField_Placement,
  UIShell_PickerField_Surface,
}
UIShell_PickerField;

// A picker's workspace. Its layout changes between frames, never while its
// View is built: a local kind is made, and a started convoy adopted, by
// uishell_picker_tick.
typedef struct UIShell_Picker UIShell_Picker;
struct UIShell_Picker
{
  CFG_ID window;
  UIShell_WorkspaceId id;
  B32 make;
  B32 waiting;                      // for a convoy it started
  U64 entry;
  U8 text[1024];                    // its message: what a local kind makes, or a draft when left
  U64 size;
};

// Bounded: past it a picker just doesn't vanish when left.
global UIShell_Picker uishell_pickers[16];
global U64 uishell_picker_count;

// What a picker left unstarted had typed, for the window's next one.
typedef struct UIShell_PickerDraft UIShell_PickerDraft;
struct UIShell_PickerDraft
{
  CFG_ID window;
  U8 text[1024];
  U64 size;
};
global UIShell_PickerDraft uishell_picker_drafts[8];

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
  if(make && free_draft) { free_draft->window = window; free_draft->size = 0; }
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

internal CFG_Node *
uishell_picker_open(CFG_Node *window, String8 group, String8 project)
{
  CFG_Node *owner = uishell_new_workspace_in(window, str8_zero(), group, project);
  if(owner == &cfg_nil_node) { return owner; }
  Temp scratch = scratch_begin(0, 0);
  RD_PanelOwner panel_owner = rd_panel_owner_from_host(RD_PanelOwnerKind_Workspace, owner);
  RD_Arrangement *arrangement = rd_arrangement_from_panel_owner(scratch.arena, panel_owner);
  RD_PanelID panel = rd_arrangement_clear(arrangement);
  CFG_Node *view = rd_cfg_from_view(rd_new_view_tab(arrangement, panel, str8_lit("picker"), str8_zero()));
  cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, view, str8_lit("label")), str8_lit("New…"));
  rd_arrangement_set(arrangement);
  rd_panel_focus_mark(rd_panel_address(panel_owner, panel));
  scratch_end(scratch);
  uishell_picker_find(window->id, uishell_workspace_id_from_cfg(owner));
  return owner;
}

// Makes a local kind in the picker's own workspace: a workspace's default
// panels, or a terminal running what was typed.
internal void
uishell_picker_make(CFG_Node *window, CFG_Node *owner, UIShell_SidebarState *state, UIShell_Picker *picker)
{
  Temp scratch = scratch_begin(0, 0);
  WheelhousePickerEntry entry = {0};
  wheelhouse_picker_entry(picker->entry, &entry);
  String8 text = str8_skip_chop_whitespace(str8(picker->text, picker->size));
  if(entry.kind == WHEELHOUSE_PICKER_WORKSPACE)
  {
    uishell_default_workspace_panels(window, owner);
    if(text.size) { uishell_store_send_name(state, owner, str8_lit("label"), text, 0, 0, 0); }
  }
  else
  {
    RD_PanelOwner panel_owner = rd_panel_owner_from_host(RD_PanelOwnerKind_Workspace, owner);
    RD_Arrangement *arrangement = rd_arrangement_from_panel_owner(scratch.arena, panel_owner);
    RD_PanelID panel = rd_arrangement_clear(arrangement);
    rd_new_view_tab(arrangement, panel, str8_lit("terminal"), text);
    rd_arrangement_set(arrangement);
    rd_panel_focus_mark(rd_panel_address(panel_owner, panel));
  }
  wheelhouse_picker_started_local(state->core, uishell_sidebar_workspace(picker->id), picker->entry, 0);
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

// Before each frame: makes what a picker chose, hands a picker's workspace
// to the convoy it started once flotilla publishes it, and closes a picker
// left without starting anything.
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
      if(picker->make) { uishell_picker_make(window, owner, state, picker); done = 1; }
      else if(wheelhouse_picker_started_convoy(state->core, workspace, &convoy))
      {
        picker->waiting = 1;
        if(wheelhouse_picker_started_published(state->core, workspace))
        {
          WheelhouseIntent intent = {.kind = WHEELHOUSE_INTENT_ADOPT_STARTED_CONVOY, .workspace_id = workspace};
          uishell_workspace_lifecycle_apply(window, &intent);
          done = 1;
        }
      }
      // Refused: the composer comes back with its reason.
      else if(picker->waiting) { picker->waiting = 0; rd_request_frame(); }
      else if(!uishell_picker_selected(window, picker->id))
      {
        UIShell_PickerDraft *draft = picker->size ? uishell_picker_draft(picker->window, 1) : 0;
        if(draft) { draft->size = picker->size; MemoryCopy(draft->text, picker->text, picker->size); }
        uishell_workspace_close(window, picker->id, 0);
        done = 1;
      }
    }
    if(done) { uishell_pickers[i] = uishell_pickers[--uishell_picker_count]; }
    else { i++; }
  }
}

internal String8
uishell_picker_text(UIShell_PickerViewState *v, UIShell_PickerField field)
{
  return str8(v->text[field], v->size[field]);
}

internal void
uishell_picker_set_text(UIShell_PickerViewState *v, UIShell_PickerField field, String8 text)
{
  v->size[field] = Min(text.size, sizeof(v->text[field]));
  MemoryCopy(v->text[field], text.str, v->size[field]);
  v->cursor[field] = v->mark[field] = txt_pt(1, 1 + v->size[field]);
}

// A workflow entry opens with the choices last made for it in this project.
internal void
uishell_picker_choose(UIShell_PickerViewState *v, WheelhouseCore *core, WheelhouseWorkspaceId workspace, U64 entry)
{
  v->entry = entry;
  v->refusal_size = 0;
  WheelhousePickerChoices choices = {0};
  if(!wheelhouse_picker_choices(core, workspace, entry, &choices, 0)) { return; }
  uishell_picker_set_text(v, UIShell_PickerField_Agent, uishell_sidebar_string(choices.agent));
  uishell_picker_set_text(v, UIShell_PickerField_Placement, uishell_sidebar_string(choices.placement));
  uishell_picker_set_text(v, UIShell_PickerField_Surface, uishell_sidebar_string(choices.surface));
}

internal UI_Signal
uishell_picker_field(UIShell_PickerViewState *v, UIShell_PickerField field, String8 key)
{
  return ui_line_edit(&v->cursor[field], &v->mark[field], v->text[field], sizeof(v->text[field]), &v->size[field],
                      uishell_picker_text(v, field), key);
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
  Temp scratch = scratch_begin(0, 0);
  WheelhouseCore *core = state->core;
  UIShell_WorkspaceId id = ctx->settings.view.id;
  WheelhouseWorkspaceId workspace = uishell_sidebar_workspace(id);
  // A picker restored with its workspace vanishes when left, as a new one does.
  UIShell_Picker *picker = uishell_picker_find(window->id, id);
  if(!v->initialized)
  {
    v->initialized = 1;
    for EachElement(i, v->cursor) { v->cursor[i] = v->mark[i] = txt_pt(1, 1); }
    uishell_picker_choose(v, core, workspace, wheelhouse_picker_opening_entry(core, workspace, 0));
    WheelhouseText project = {0};
    if(wheelhouse_picker_project(core, workspace, &project, 0))
    {
      String8 name = uishell_sidebar_string(project);
      v->project_size = Min(name.size, sizeof(v->project));
      MemoryCopy(v->project, name.str, v->project_size);
    }
    UIShell_PickerDraft *draft = uishell_picker_draft(window->id, 0);
    if(draft)
    {
      uishell_picker_set_text(v, UIShell_PickerField_Message, str8(draft->text, draft->size));
      draft->window = 0;
    }
  }
  WheelhouseText convoy = {0};
  B32 starting = wheelhouse_picker_started_convoy(core, workspace, &convoy);
  WheelhousePickerEntry entry = {0};
  wheelhouse_picker_entry(v->entry, &entry);
  B32 workflow = entry.kind == WHEELHOUSE_PICKER_WORKFLOW;
  String8 project_name = str8(v->project, v->project_size);
  UI_Key menu = ui_key_from_stringf(ui_active_seed_key(), "picker_kinds");
  B32 start = 0;
  UI_WidthFill UI_HeightFill UI_Column UI_Padding(ui_em(2.f, 1.f)) UI_Focus(UI_FocusKind_Null) UI_PrefHeight(ui_em(2.f, 1.f))
  {
    if(starting)
    {
      UI_TagF("weak") ui_labelf("Starting %S… its workspace opens here once flotilla publishes it.",
                                uishell_sidebar_string(convoy));
    }
    else
    {
      UI_Row UI_PrefWidth(ui_text_dim(10, 1))
      {
        UI_Signal kind = ui_button(push_str8f(scratch.arena, "%S ▼###picker_kind", uishell_sidebar_string(entry.label)));
        if(ui_clicked(kind)) { ui_ctx_menu_open(menu, kind.box->key, v2f32(0, dim_2f32(kind.box->rect).y)); }
        UI_TagF("weak")
        {
          ui_label(uishell_sidebar_string(entry.detail));
          if(workflow) { ui_labelf(" · in %S", project_name); }
        }
      }
      UI_CtxMenu(menu) UI_PrefWidth(ui_em(28.f, 1)) UI_PrefHeight(ui_em(1.8f, 1)) UI_TextAlignment(UI_TextAlign_Left)
      {
        for(U64 i = 0; i < wheelhouse_picker_entry_count(); i++)
        {
          WheelhousePickerEntry choice = {0};
          if(!wheelhouse_picker_entry(i, &choice)) { continue; }
          if(ui_clicked(ui_buttonf("%S — %S###picker_entry_%I64u", uishell_sidebar_string(choice.label),
                                   uishell_sidebar_string(choice.detail), i)))
          {
            uishell_picker_choose(v, core, workspace, i);
            ui_ctx_menu_close();
          }
        }
      }
      // The composer sits at the bottom, as a conversation's does.
      ui_spacer(ui_pct(1, 0));
      UI_PrefWidth(ui_pct(1, 0))
      {
        String8 prompt = workflow ? str8_lit("Message") :
          entry.kind == WHEELHOUSE_PICKER_TERMINAL ? str8_lit("Command (empty: a shell)") : str8_lit("Name (empty: the next Workspace N)");
        UI_TagF("weak") ui_label(prompt);
        start = ui_committed(uishell_picker_field(v, UIShell_PickerField_Message, str8_lit("###picker_message")));
      }
      UI_Row UI_PrefWidth(ui_text_dim(10, 1))
      {
        if(workflow)
        {
          // Chips: empty leaves each to flotilla (the title, the brief cut short).
          String8 labels[] = {str8_lit("Title"), str8_lit("Agent"), str8_lit("Placement"), str8_lit("Surface")};
          for EachElement(i, labels)
          {
            UI_TagF("weak") ui_label(labels[i]);
            UI_PrefWidth(ui_em(9.f, 1))
            { uishell_picker_field(v, UIShell_PickerField_Title + i, push_str8f(scratch.arena, "###picker_chip_%I64u", (U64)i)); }
            ui_spacer(ui_em(0.5f, 1));
          }
        }
        ui_spacer(ui_pct(1, 0));
        String8 verb = workflow ? str8_lit("Start###picker_start") :
          entry.kind == WHEELHOUSE_PICKER_TERMINAL ? str8_lit("Open terminal###picker_start") : str8_lit("Create workspace###picker_start");
        // A workflow waits for its first message.
        B32 ready = !workflow || str8_skip_chop_whitespace(uishell_picker_text(v, UIShell_PickerField_Message)).size != 0;
        UI_Signal button = {0};
        UI_TagF(ready ? "" : "weak") { button = ui_button(verb); }
        start = ready && (ui_clicked(button) || start);
      }
      WheelhouseText refused = {0};
      if(v->refusal_size) UI_TagF("bad") { ui_label(str8(v->refusal, v->refusal_size)); }
      else if(wheelhouse_picker_start_refusal(core, workspace, &refused))
        UI_TagF("bad") { ui_label(uishell_sidebar_string(refused)); }
    }
  }
  if(picker && !picker->make)
  {
    String8 text = uishell_picker_text(v, UIShell_PickerField_Message);
    picker->size = Min(text.size, sizeof(picker->text));
    MemoryCopy(picker->text, text.str, picker->size);
  }
  if(start && !workflow && picker)
  {
    String8 text = uishell_picker_text(v, UIShell_PickerField_Message);
    picker->make = 1;
    picker->entry = v->entry;
    picker->size = Min(text.size, sizeof(picker->text));
    MemoryCopy(picker->text, text.str, picker->size);
    rd_request_frame();
  }
  else if(start && workflow)
  {
    WheelhousePickerStart request = {
      .workspace_id = workspace,
      .entry = v->entry,
      .brief = uishell_sidebar_text(uishell_picker_text(v, UIShell_PickerField_Message)),
      .title = uishell_sidebar_text(uishell_picker_text(v, UIShell_PickerField_Title)),
      .choices = {
        .agent = uishell_sidebar_text(uishell_picker_text(v, UIShell_PickerField_Agent)),
        .placement = uishell_sidebar_text(uishell_picker_text(v, UIShell_PickerField_Placement)),
        .surface = uishell_sidebar_text(uishell_picker_text(v, UIShell_PickerField_Surface)),
      },
      .wake = wm_send_wakeup_event,
    };
    char *error = 0;
    U64 receipt = 0;
    if(wheelhouse_picker_start_convoy(core, &request, &receipt, &error) == WHEELHOUSE_INTENT_ACCEPTED)
    {
      v->refusal_size = 0;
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
  scratch_end(scratch);
}
