// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The picker's page (docs/design/new-picker/README.md), headless, over canned
// answers in flotilla's place. With --picker_page_screenshots:DIR it writes
// each of its states as PPMs, light and dark, at a narrow and a wide pane.

typedef struct UIShell_PickerDiag UIShell_PickerDiag;
struct UIShell_PickerDiag
{
  RD_WindowState *ws;
  UI_Theme *theme;
  Vec2F32 dim, mouse;
  UI_AnimationInfo animation;
  F32 font_size;
  // The display scale text is drawn at.
  F32 scale;
  Arena *arena, *view_arena;
  WheelhouseCore *core;
  WheelhouseWorkspaceId workspace;
  UIShell_PickerViewState view;
  UIShell_PickerMake make;
  U64 starts;
};

// What the canned flotilla knows, and a place for its answer.
global struct
{
  B32 unreachable;
  B32 project_names_agent;
  B32 needs_target;
  B32 no_machine;
  // It has yet to answer.
  B32 waiting;
  // Each workflow asks for this many texts of its own.
  U64 texts;
  Arena *arena;
}
uishell_picker_canned;

internal String8
uishell_picker_canned_flag(const WheelhouseText *argv, size_t count, String8 flag)
{
  for(size_t i = 0; i < count; i += 1)
  {
    String8 word = uishell_sidebar_string(argv[i]);
    if(str8_match(str8_prefix(word, flag.size), flag, 0)) { return str8_skip(word, flag.size); }
  }
  return str8_zero();
}

// A field's source, and its value: null for a draw.
internal String8
uishell_picker_canned_field(Arena *arena, char *name, char *label, String8 value, char *source, String8 options)
{
  String8 held = value.size ? push_str8f(arena, "'%S'", value) : str8_lit("null");
  return push_str8f(arena, "{'name':'%s','label':'%s','value':%S,%s,'options':[%S]}", name, label, held, source, options);
}

// `convoy preview` of a fleet with two harnesses, six models, of which one is
// never drawn and two can't be run, and three machines, of which one is full.
internal uint32_t
uishell_picker_canned_preview(const WheelhouseText *argv, size_t count, WheelhouseText *answer)
{
  if(uishell_picker_canned.waiting) { return 2; }
  if(uishell_picker_canned.unreachable)
  {
    *answer = uishell_sidebar_text(str8_lit("no daemon is running"));
    return 0;
  }
  Arena *arena = uishell_picker_canned.arena;
  arena_clear(arena);
  char *request = "'source':{'kind':'request'}";
  String8 project = uishell_picker_canned_flag(argv, count, str8_lit("--project="));
  String8 workflow = uishell_picker_canned_flag(argv, count, str8_lit("--workflow="));
  String8 machine = uishell_picker_canned_flag(argv, count, str8_lit("--fulfilment="));
  String8 target = uishell_picker_canned_flag(argv, count, str8_lit("--input=target="));
  String8 agent = uishell_picker_canned_flag(argv, count, str8_lit("--agent=code="));
  U64 colon = str8_find_needle(agent, 0, str8_lit(":"), 0);
  String8 harness = str8_prefix(agent, colon), model = str8_skip(agent, colon + 1);
  B32 change = str8_match(workflow, str8_lit("change"), 0);

  String8 models[] = {str8_lit("opus"), str8_lit("sonnet"), str8_lit("astra"), str8_lit("fable"), str8_lit("haiku"), str8_lit("lodestar")};
  String8 harnesses[] = {str8_lit("claude-code"), str8_lit("codex")};
  String8 harness_options = {0}, model_options = {0};
  for EachElement(h, harnesses)
  {
    B32 runs = !model.size || (h == 1) == str8_match(model, models[2], 0);
    String8 clash = runs ? str8_zero() : push_str8f(arena, ",'clashes':[{'field':'model','role':'coder','reason':'%S does not run %S'}]", harnesses[h], model);
    harness_options = push_str8f(arena, "%S%s{'value':'%S'%S}", harness_options, h ? "," : "", harnesses[h], clash);
  }
  for EachElement(m, models)
  {
    B32 runs = !harness.size || str8_match(harness, harnesses[m == 2], 0);
    String8 clash = runs ? str8_zero() : push_str8f(arena, ",'clashes':[{'field':'harness','role':'coder','reason':'%S does not run %S'}]", harness, models[m]);
    char *more = m == 3 ? ",'never_drawn':'the dispatch weights give it none for `code`'" :
                 m == 4 ? ",'refused':'no harness that can be used runs it'" :
                 m == 5 ? ",'refused':'no harness that can be used runs it','details':['opencode: no CredentialGrant authorizes an account that supplies `lodestar`']" : "";
    model_options = push_str8f(arena, "%S%s{'value':'%S','harness':'%S'%S%s}", model_options, m ? "," : "", models[m], harnesses[m == 2], clash, more);
  }
  char *of_coder = "'role':'coder','capability':'code'";
  char *harness_source = "'source':{'kind':'draw'},'odds':[{'value':'codex','chance':0.7},{'value':'claude-code','chance':0.3}]";
  char *model_source = "'source':{'kind':'draw'},'odds':[{'value':'astra','chance':0.7},{'value':'opus','chance':0.3}]";
  String8 harness_value = harness, model_value = model;
  if(harness.size) { harness_source = request; }
  if(model.size) { model_source = request; }
  if(uishell_picker_canned.project_names_agent && !harness.size && !model.size)
  {
    harness_value = harnesses[0];
    model_value = models[0];
    harness_source = model_source = "'source':{'kind':'project','name':'flotilla'}";
  }
  else if(harness.size && !model.size)
  {
    model_value = str8_match(harness, harnesses[1], 0) ? models[2] : models[0];
    model_source = "'source':{'kind':'builtin'}";
  }
  else if(model.size && !harness.size)
  {
    harness_value = harnesses[str8_match(model, models[2], 0)];
    harness_source = "'source':{'kind':'draw'},'odds':[{'value':'codex','chance':1}]";
    if(!str8_match(model, models[2], 0)) { harness_source = "'source':{'kind':'draw'},'odds':[{'value':'claude-code','chance':1}]"; }
  }
  B32 full = str8_match(machine, str8_lit("kiwi"), 0);

  String8List fields = {0};
  str8_list_push(arena, &fields, uishell_picker_canned_field(arena, "project", "Project", project.size ? project : str8_lit("flotilla"), request,
                                                             str8_lit("{'value':'flotilla'},{'value':'wheelhouse'}")));
  str8_list_push(arena, &fields, uishell_picker_canned_field(arena, "workflow", "Task", workflow, request, str8_lit(
    "{'value':'talk','label':'Talk it through','help':'One agent, open until you end it','prompt':'What do you want to talk about?','offered':true},"
    "{'value':'change','label':'Make a change','help':'One agent takes it to a pull request','prompt':'What should change?','offered':true},"
    "{'value':'reviewed','label':'Make a change, reviewed','help':'A second agent reviews the first','prompt':'What should change?','offered':true},"
    "{'value':'job','label':'Do a job, report back','help':'One agent, no pull request','prompt':'What do you need done?','offered':true},"
    "{'value':'nightly-sweep','offered':false},{'value':'release-notes','offered':false}")));
  str8_list_push(arena, &fields, uishell_picker_canned_field(arena, "harness", "Harness", harness_value, (char *)push_str8f(arena, "%s,%s", of_coder, harness_source).str, harness_options));
  str8_list_push(arena, &fields, uishell_picker_canned_field(arena, "model", "Model", model_value, (char *)push_str8f(arena, "%s,%s", of_coder, model_source).str, model_options));
  str8_list_push(arena, &fields, uishell_picker_canned_field(arena, "placement", "Machine", machine.size ? machine : str8_lit("feta"),
    machine.size ? request : "'source':{'kind':'computed','reason':'has room'}",
    str8_lit("{'value':'feta'},{'value':'b3','label':'b3 (dedicated box)'},{'value':'kiwi','refused':'no free space for another agent'}")));
  str8_list_push(arena, &fields, uishell_picker_canned_field(arena, "account", "Account", str8_zero(),
    "'role':'coder','source':{'kind':'draw'},'odds':[{'value':'main','chance':0.5},{'value':'second','chance':0.5}]",
    str8_lit("{'value':'main'},{'value':'second'}")));
  if(uishell_picker_canned.needs_target && change)
  {
    str8_list_push(arena, &fields, uishell_picker_canned_field(arena, "inputs.target", "Target platform", target,
      target.size ? "'type':'choice','required':true,'source':{'kind':'request'}" : "'type':'choice','required':true,'source':{'kind':'unset'}",
      str8_lit("{'value':'macos'},{'value':'linux'},{'value':'windows'}")));
  }
  char *unset = "'source':{'kind':'unset'}";
  for(U64 i = 0; i < uishell_picker_canned.texts; i += 1)
  {
    String8 name = push_str8f(arena, "inputs.%S-%llu", workflow, (unsigned long long)i);
    str8_list_push(arena, &fields, uishell_picker_canned_field(arena, (char *)name.str, "Text", str8_zero(), unset, str8_zero()));
  }
  str8_list_push(arena, &fields, uishell_picker_canned_field(arena, "needs", "Needs", str8_zero(), unset, str8_zero()));
  str8_list_push(arena, &fields, uishell_picker_canned_field(arena, "promises", "Promises", change ? str8_lit("pr:change") : str8_zero(),
                                                             change ? "'source':{'kind':'workflow'}" : unset, str8_zero()));
  str8_list_push(arena, &fields, str8_lit("{'name':'features','label':'Features','value':[],'source':{'kind':'unset'},'options':[{'value':'wire'},{'value':'sidebar'}]}"));
  str8_list_push(arena, &fields, uishell_picker_canned_field(arena, "title", "Title", str8_zero(),
                                                             "'source':{'kind':'computed','reason':'the first message, cut short'}", str8_zero()));
  String8List refusals = {0};
  if(full) { str8_list_push(arena, &refusals, str8_lit("{'field':'placement','reason':'kiwi has no free space for another agent.'}")); }
  if(uishell_picker_canned.needs_target && change && !target.size)
  { str8_list_push(arena, &refusals, str8_lit("{'field':'inputs.target','reason':'This workflow needs a target platform.'}")); }
  if(uishell_picker_canned.no_machine)
  {
    str8_list_push(arena, &refusals, str8_lit("{'field':'harness','role':'coder','reason':'no fulfilment kind covers role coder','summary':'No machine here has codex 0.160.0 or newer',"
      "'details':['feta (docker): uncovered `harness:codex>=0.160.0` (observed codex 0.158.0)','feta (host-direct): uncovered `harness:codex>=0.160.0` (observed codex 0.158.0)',"
      "'b3: uncovered `harness:codex>=0.160.0` (observed codex unknown)','kiwi: uncovered `harness:codex>=0.160.0` (observed codex 0.151.2)']}"));
  }
  StringJoin commas = {.sep = str8_lit(",")};
  String8 text = push_str8f(arena, "{'ready':%s,'fields':[%S],'refusals':[%S]}", refusals.node_count ? "false" : "true",
                            str8_list_join(arena, &fields, &commas), str8_list_join(arena, &refusals, &commas));
  for(U64 i = 0; i < text.size; i += 1) { if(text.str[i] == '\'') { text.str[i] = '"'; } }
  *answer = uishell_sidebar_text(text);
  return 1;
}

// A fresh picker on the flotilla project, whose last start of Make a change
// chose `last_time`: the choices as the dashboard record holds them.
internal B32
uishell_picker_diag_open(UIShell_PickerDiag *d, char *last_time)
{
  Temp scratch = scratch_begin(&d->arena, 1);
  if(d->core) { wheelhouse_destroy(d->core); }
  String8 config = uishell_chip_config(scratch.arena);
  d->core = wheelhouse_create(config.str, config.size, 0);
  wheelhouse_picker_answer_previews(d->core, uishell_picker_canned_preview);
  B32 ok = 1;
  if(last_time)
  {
    WheelhouseText dashboard = uishell_sidebar_text(str8_lit("dashboard"));
    WheelhouseBytes bytes = {0};
    ok = wheelhouse_record_get(d->core, dashboard, &bytes, 0);
    String8 held = str8((U8 *)bytes.data, bytes.len), none = str8_lit("\"chosen\":{}");
    U64 at = str8_find_needle(held, 0, none, 0);
    ok = ok && at < held.size;
    String8 record = push_str8f(scratch.arena, "%S\"chosen\":{\"flotilla\\nchange\":%s}%S", str8_prefix(held, at), last_time, str8_skip(held, at + none.size));
    wheelhouse_bytes_free(bytes);
    ok = ok && wheelhouse_record_put(d->core, dashboard, uishell_sidebar_text(record), 0);
  }
  d->workspace = uishell_sidebar_workspace(uishell_workspace_id_make());
  WheelhouseIntent intent = {.kind = WHEELHOUSE_INTENT_NEW_WORKSPACE, .workspace_id = d->workspace, .project = uishell_sidebar_text(str8_lit("flotilla"))};
  ok = ok && wheelhouse_apply_intent(d->core, &intent, 0, 0) == WHEELHOUSE_INTENT_ACCEPTED;
  uishell_text_field_release(&d->view.message);
  MemoryZeroStruct(&d->view);
  arena_clear(d->view_arena);
  d->view.arena = d->view_arena;
  d->make = 0;
  d->starts = 0;
  d->mouse = v2f32(-100, -100);
  UI_State *fresh = ui_state_alloc();
  ui_state_release(d->ws->ui);
  d->ws->ui = fresh;
  ui_select_state(fresh);
  scratch_end(scratch);
  return ok;
}

internal void
uishell_picker_diag_event(UIShell_PickerDiag *d, UI_Event *event)
{
  UI_EventNode node = {0};
  UI_EventList events = {0};
  if(event) { node.v = *event; events = (UI_EventList){&node, &node, 1}; }
  ui_begin_build(d->ws->os, &events, &d->ws->ui->icon_info, d->theme, &d->animation, 1.f/60, 1.f/60);
  ui_state->mouse = d->mouse;
  // As big as the pane, whatever the window's size.
  ui_state->root->fixed_size = d->dim;
  B32 start = 0;
  dr_set_raster_scale(d->scale);
  UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(d->font_size)
  {
    UIShell_PickerMake make = uishell_picker_page(&d->view, d->core, d->workspace, d->dim, 0, &start);
    if(make) { d->make = make; }
  }
  d->starts += start;
  ui_end_build();
}

// An edit as its command sends it: addressed to the text that has the edits.
internal void
uishell_picker_diag_edit(UIShell_PickerDiag *d, UI_Event event)
{
  event.edit_owner_key = ui_state->edit_owner_key.u64[0];
  uishell_picker_diag_event(d, &event);
}

internal void
uishell_picker_diag_frames(UIShell_PickerDiag *d, U32 count)
{
  for(U32 i = 0; i < count; i += 1) { uishell_picker_diag_event(d, 0); }
}

internal void
uishell_picker_diag_key(UIShell_PickerDiag *d, WM_Key key, WM_Modifiers modifiers)
{
  UI_EventActionSlot slot = key == WM_Key_Return ? UI_EventActionSlot_Accept : key == WM_Key_Esc ? UI_EventActionSlot_Cancel : UI_EventActionSlot_Null;
  uishell_picker_diag_event(d, &(UI_Event){.kind = UI_EventKind_Press, .key = key, .slot = slot, .modifiers = modifiers});
  uishell_picker_diag_frames(d, 3);
}

internal void
uishell_picker_diag_type(UIShell_PickerDiag *d, String8 text)
{
  uishell_picker_diag_event(d, &(UI_Event){.kind = UI_EventKind_Text, .string = text});
  uishell_picker_diag_frames(d, 2);
}

internal B32
uishell_picker_diag_click(UIShell_PickerDiag *d, String8 id)
{
  UI_Box *box = uishell_parts_diag_box(id);
  if(ui_box_is_nil(box)) { return 0; }
  // Scrolled into sight first, as a person would.
  UI_Box *root = uishell_parts_diag_box(str8_lit("###picker_page"));
  F32 below = box->rect.y1 - d->dim.y, above = -box->rect.y0;
  if(below > 0 || above > 0)
  {
    root->view_off_target.y += below > 0 ? below : -above;
    root->view_off.y = root->view_off_target.y;
    uishell_picker_diag_frames(d, 2);
    box = uishell_parts_diag_box(id);
  }
  d->mouse = center_2f32(box->rect);
  uishell_picker_diag_frames(d, 1);
  uishell_picker_diag_event(d, &(UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = d->mouse});
  uishell_picker_diag_event(d, &(UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = d->mouse});
  d->mouse = v2f32(-100, -100);
  uishell_picker_diag_frames(d, 3);
  return 1;
}

// Opens the menu of `id` and chooses the one labelled `label` from it.
internal B32
uishell_picker_diag_choose(UIShell_PickerDiag *d, String8 id, String8 label)
{
  if(!uishell_picker_diag_click(d, id)) { return 0; }
  for(U64 i = 0;; i += 1)
  {
    UI_Box *held = uishell_parts_diag_box(push_str8f(d->arena, "###picker_%llu_choice_label", (unsigned long long)i));
    if(ui_box_is_nil(held)) { return 0; }
    if(str8_match(ui_box_display_string(held), label, 0)) { return uishell_picker_diag_click(d, push_str8f(d->arena, "###picker_%llu_choice", (unsigned long long)i)); }
  }
}

internal B32
uishell_picker_diag_shows(String8 text)
{
  for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
  { if(str8_match(ui_box_display_string(b), text, 0)) { return 1; } }
  return 0;
}

// The page's box the keyboard has reached.
internal UI_Box *
uishell_picker_diag_reached(void)
{
  UI_Box *root = uishell_parts_diag_box(str8_lit("###picker_page"));
  return ui_box_from_key(root->default_nav_focus_next_hot_key);
}

// Tab until `id` is reached.
internal B32
uishell_picker_diag_tab_to(UIShell_PickerDiag *d, String8 id)
{
  for(U32 i = 0; i < 64; i += 1)
  {
    UI_Box *box = uishell_parts_diag_box(id);
    if(!ui_box_is_nil(box) && uishell_picker_diag_reached() == box) { return 1; }
    uishell_picker_diag_key(d, WM_Key_Tab, 0);
  }
  return 0;
}

// Each state the sketches in docs/design/new-picker show.
typedef enum UIShell_PickerShot
{
  UIShell_PickerShot_First,
  UIShell_PickerShot_Chosen,
  UIShell_PickerShot_More,
  UIShell_PickerShot_NothingChosen,
  UIShell_PickerShot_ProjectSays,
  UIShell_PickerShot_LastTime,
  UIShell_PickerShot_CannotStart,
  UIShell_PickerShot_ChoseHarness,
  UIShell_PickerShot_Clashing,
  UIShell_PickerShot_Swapped,
  UIShell_PickerShot_NeedsInput,
  UIShell_PickerShot_NoMachine,
  UIShell_PickerShot_NoMachineWhy,
  UIShell_PickerShot_Unreachable,
  UIShell_PickerShot_ModelPicked,
  UIShell_PickerShot_ModelMenu,
  UIShell_PickerShot_HarnessMenu,
  UIShell_PickerShot_MachineMenu,
  UIShell_PickerShot_Asking,
  UIShell_PickerShot_COUNT,
}
UIShell_PickerShot;

global char *uishell_picker_shot_names[] =
{
  "first-screen", "work-chosen", "more", "nothing-chosen", "project-says", "chose-last-time", "cannot-start", "chose-harness", "clashing-choice",
  "clash-swapped", "needs-input", "no-machine", "no-machine-why", "unreachable",
  "model-picked", "model-menu", "harness-menu", "machine-menu", "asking",
};

internal B32
uishell_picker_diag_state(UIShell_PickerDiag *d, UIShell_PickerShot shot)
{
  String8 change = str8_lit("###picker_work_1_tile"), options = str8_lit("###picker_options_chip"), model = str8_lit("###picker_model=code_setting"),
          harness = str8_lit("###picker_harness=code_setting");
  uishell_picker_canned.unreachable = uishell_picker_canned.waiting = 0;
  uishell_picker_canned.project_names_agent = shot == UIShell_PickerShot_ProjectSays;
  uishell_picker_canned.needs_target = shot == UIShell_PickerShot_NeedsInput;
  uishell_picker_canned.no_machine = shot == UIShell_PickerShot_NoMachine || shot == UIShell_PickerShot_NoMachineWhy;
  char *last_time = shot == UIShell_PickerShot_LastTime ? "{\"model=code\":[\"sonnet\"]}" :
                    shot == UIShell_PickerShot_CannotStart ? "{\"placement\":[\"kiwi\"]}" : 0;
  B32 ok = uishell_picker_diag_open(d, last_time);
  uishell_picker_diag_frames(d, 3);
  if(shot == UIShell_PickerShot_First) { return ok; }
  if(shot == UIShell_PickerShot_More) { return ok && uishell_picker_diag_click(d, str8_lit("###picker_more_chip")); }
  ok = ok && uishell_picker_diag_click(d, change);
  if(shot == UIShell_PickerShot_Chosen || shot == UIShell_PickerShot_NeedsInput || shot == UIShell_PickerShot_NoMachine) { return ok; }
  if(shot == UIShell_PickerShot_NoMachineWhy) { return ok && uishell_picker_diag_click(d, str8_lit("###picker_trouble_0_why_link")); }
  if(shot == UIShell_PickerShot_Unreachable)
  {
    uishell_picker_canned.unreachable = 1;
    return ok && uishell_picker_diag_click(d, str8_lit("###picker_work_3_tile"));
  }
  if(shot == UIShell_PickerShot_ModelMenu) { return ok && uishell_picker_diag_click(d, str8_lit("###picker_model=code_chip")); }
  ok = ok && uishell_picker_diag_click(d, options);
  if(shot >= UIShell_PickerShot_ModelPicked)
  {
    if(shot == UIShell_PickerShot_MachineMenu) { return ok && uishell_picker_diag_click(d, str8_lit("###picker_placement_setting")); }
    uishell_picker_canned.waiting = shot == UIShell_PickerShot_Asking;
    ok = ok && uishell_picker_diag_choose(d, model, str8_lit("opus"));
    if(shot == UIShell_PickerShot_HarnessMenu) { ok = ok && uishell_picker_diag_click(d, harness); }
    return ok;
  }
  if(shot >= UIShell_PickerShot_ChoseHarness)
  {
    ok = ok && uishell_picker_diag_choose(d, harness, str8_lit("claude-code"));
    if(shot == UIShell_PickerShot_ChoseHarness) { return ok && uishell_picker_diag_click(d, model); }
    ok = ok && uishell_picker_diag_choose(d, model, str8_lit("opus"));
    if(shot == UIShell_PickerShot_Clashing) { return ok && uishell_picker_diag_click(d, model); }
    return ok && uishell_picker_diag_choose(d, model, str8_lit("astra"));
  }
  if(shot == UIShell_PickerShot_LastTime) { ok = ok && uishell_picker_diag_click(d, harness); }
  return ok;
}

// Holds the page to the checks every page is held to (uishell_diag_*), in
// each of its states and through its menus and a wait for flotilla.
internal void
uishell_picker_diag_layout(UIShell_PickerDiag *d, U64 *cut, U64 *moved)
{
  Temp scratch = scratch_begin(&d->arena, 1);
  UIShell_Look look = {0};
  String8 page = str8_lit("###picker_page");
  for(U32 shot = 0; shot < UIShell_PickerShot_COUNT; shot += 1)
  {
    uishell_picker_diag_state(d, shot);
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(d->font_size) { look = uishell_look(); }
    *cut += uishell_diag_labels_cut(&look, uishell_parts_diag_box(page), uishell_picker_shot_names[shot]);
  }
  uishell_picker_diag_state(d, UIShell_PickerShot_NothingChosen);
  UIShell_DiagPlaces still = uishell_diag_places(scratch.arena, uishell_parts_diag_box(page));
  char *opens[] = {"More", "project_chip", "model=code_chip", "project_setting", "harness=code_setting", "model=code_setting", "placement_setting", "features_setting"};
  for EachElement(i, opens)
  {
    String8 id = i == 0 ? str8_lit("###picker_more_chip") : push_str8f(scratch.arena, "###picker_%s", opens[i]);
    if(!uishell_picker_diag_click(d, id)) { *moved += 1; fprintf(stderr, "  no %s\n", opens[i]); continue; }
    *moved += uishell_diag_places_moved(still, uishell_parts_diag_box(page), &ui_nil_box, (char *)push_str8f(scratch.arena, "with %s open", opens[i]).str);
    uishell_picker_diag_click(d, id);
  }
  // A pick of each kind and its Undo, before and after flotilla answers,
  // refuses or can't be reached. Only the model may move, and only as another
  // project is picked before it.
  struct { char *row; char *choice; char *what; } picks[] =
  {
    {"project", "wheelhouse", "a project"},
    {"model=code", "opus", "a model"},
    {"harness=code", "claude-code", "a harness"},
    {"placement", "b3 (dedicated box)", "a machine"},
  };
  for EachElement(i, picks) for EachIndex(how, 3)
  {
    uishell_picker_diag_state(d, UIShell_PickerShot_NothingChosen);
    still = uishell_diag_places(scratch.arena, uishell_parts_diag_box(page));
    char *steps[] = {"picked", "undone"}, *says[] = {"answers", "refuses", "is unreachable"};
    for EachElement(s, steps)
    {
      uishell_picker_canned.waiting = 1;
      uishell_picker_canned.no_machine = how == 1 && s == 0;
      B32 done = s == 0 ? uishell_picker_diag_choose(d, push_str8f(scratch.arena, "###picker_%s_setting", picks[i].row), str8_cstring(picks[i].choice))
                        : uishell_picker_diag_click(d, push_str8f(scratch.arena, "###picker_%s_undo_link", picks[i].row));
      if(!done) { *moved += 1; fprintf(stderr, "  %s can't be %s\n", picks[i].what, steps[s]); }
      UI_Box *asked = i == 0 ? uishell_parts_diag_box(str8_lit("###picker_model=code_chip")) : &ui_nil_box;
      *moved += uishell_diag_places_moved(still, uishell_parts_diag_box(page), asked, (char *)push_str8f(scratch.arena, "%s %s, flotilla asked", picks[i].what, steps[s]).str);
      still = uishell_diag_places(scratch.arena, uishell_parts_diag_box(page));
      uishell_picker_canned.waiting = 0;
      uishell_picker_canned.unreachable = how == 2 && s == 0;
      uishell_picker_diag_frames(d, 3);
      *moved += uishell_diag_places_moved(still, uishell_parts_diag_box(page), &ui_nil_box, (char *)push_str8f(scratch.arena, "%s %s, flotilla %s", picks[i].what, steps[s], says[s == 0 ? how : 0]).str);
    }
  }
  uishell_picker_canned.no_machine = 0;
  scratch_end(scratch);
}

#define PageCheck(condition, label) do { if(!(condition)) { fprintf(stderr, "FAIL picker page: %s (line %d)\n", label, __LINE__); failures++; } \
                                         else { fprintf(stderr, "PASS picker page: %s\n", label); } } while(0)

global String8 uishell_picker_diag_screenshots_dir;
global String8 uishell_picker_diag_message = str8_lit_comp("Keep the sidebar's width when the window is made narrower.\n\nThe names in it should wrap instead of being cut off, and a crew's row should still say how many agents it has.\n- try \xe6\x97\xa5\xe6\x9c\xac\xe8\xaa\x9e and \xf0\x9f\x87\xac\xf0\x9f\x87\xa7");

internal B32
uishell_picker_page_diagnostics(RD_WindowState *ws)
{
  U32 failures = 0;
  Arena *arena = arena_alloc();
  UI_State *saved_ui = ui_state, *saved_window_ui = ws->ui;
  ws->ui = ui_state_alloc();
  uishell_picker_canned.arena = arena_alloc();
  UIShell_PickerDiag diag = {.ws = ws, .theme = ws->theme, .dim = v2f32(960, 700), .arena = arena, .view_arena = arena_alloc(), .animation = {.scroll_animation_rate = 1}, .font_size = 12, .scale = 1}, *d = &diag;
  String8 start = str8_lit("###picker_start_button");

  PageCheck(uishell_picker_diag_state(d, UIShell_PickerShot_First) && uishell_picker_diag_shows(str8_lit("New in flotilla")) &&
            uishell_picker_diag_shows(str8_lit("Make a change")) && uishell_picker_diag_shows(str8_lit("One agent takes it to a pull request")) &&
            ui_box_is_nil(uishell_parts_diag_box(str8_lit("###picker_message_text"))), "it opens on flotilla's workflows as tiles, with no message box");
  uishell_picker_diag_click(d, str8_lit("###picker_local_0_tile"));
  PageCheck(d->make == UIShell_PickerMake_Terminal && d->starts == 0, "Terminal opens straight away");

  uishell_picker_diag_state(d, UIShell_PickerShot_Chosen);
  PageCheck(uishell_picker_diag_shows(str8_lit("What should change?")), "a work tile opens the message box, asking what its workflow asks");
  uishell_picker_diag_key(d, WM_Key_Return, 0);
  PageCheck(d->starts == 0, "nothing starts without a message");
  uishell_picker_diag_type(d, str8_lit("Fix the resize"));
  uishell_picker_diag_key(d, WM_Key_Return, 0);
  PageCheck(d->starts == 1, "Enter in the message box, which has the keys, starts it");

  uishell_picker_diag_state(d, UIShell_PickerShot_CannotStart);
  uishell_picker_diag_click(d, str8_lit("###picker_message_text"));
  uishell_picker_diag_type(d, str8_lit("Fix the resize"));
  uishell_picker_diag_click(d, start);
  PageCheck(d->starts == 0 && uishell_picker_diag_shows(str8_lit("kiwi has no free space for another agent.")), "a start flotilla would refuse says why, and is not made");
  uishell_picker_diag_click(d, str8_lit("###picker_trouble_0_link"));
  uishell_picker_diag_click(d, start);
  PageCheck(d->starts == 1, "its fix makes it one that can be");

  {
    String8 behind = str8_lit("kiwi: uncovered `harness:codex>=0.160.0` (observed codex 0.151.2)");
    uishell_picker_diag_state(d, UIShell_PickerShot_NoMachine);
    B32 brief = uishell_picker_diag_shows(str8_lit("No machine here has codex 0.160.0 or newer")) && !uishell_picker_diag_shows(behind);
    uishell_picker_diag_click(d, str8_lit("###picker_trouble_0_why_link"));
    B32 told = uishell_picker_diag_shows(behind);
    uishell_picker_diag_click(d, str8_lit("###picker_trouble_0_why_link"));
    PageCheck(brief && told && !uishell_picker_diag_shows(behind), "a refusal says what is missing in one line, and each machine's reason only when asked why");
  }

  uishell_picker_diag_state(d, UIShell_PickerShot_Swapped);
  PageCheck(uishell_picker_diag_shows(str8_lit("Changed harness to codex: claude-code does not run astra.")), "a clashing choice is made, and says what it changed");
  uishell_picker_diag_click(d, str8_lit("###picker_changed_link"));
  PageCheck(uishell_parts_diag_same_color(uishell_parts_diag_box(str8_lit("###picker_harness=code_setting_value"))->text_color, uishell_parts_diag_text(str8_lit("Make a change"))->text_color) &&
            str8_match(ui_box_display_string(uishell_parts_diag_box(str8_lit("###picker_model=code_setting_value"))), str8_lit("opus"), 0), "Undo restores both choices");

  uishell_picker_diag_state(d, UIShell_PickerShot_ModelMenu);
  UI_Box *undrawn = uishell_parts_diag_box(str8_lit("###picker_3_line_0"));
  B32 says_never = str8_find_needle(ui_box_display_string(undrawn), 0, str8_lit("never drawn, only chosen"), 0) == 0;
  uishell_picker_diag_click(d, str8_lit("###picker_3_choice"));
  uishell_picker_diag_click(d, str8_lit("###picker_message_text"));
  uishell_picker_diag_type(d, str8_lit("Fix the resize"));
  uishell_picker_diag_click(d, start);
  PageCheck(says_never && d->starts == 1 && uishell_picker_diag_shows(str8_lit("fable")),
            "a model that is never drawn says so, and can be chosen and started");

  uishell_picker_diag_state(d, UIShell_PickerShot_ModelPicked);
  {
    UI_Box *model = uishell_parts_diag_box(str8_lit("###picker_model=code_setting_value")), *harness = uishell_parts_diag_box(str8_lit("###picker_harness=code_setting_value"));
    B32 stands_out = fnt_tag_match(model->font, rd_font_from_slot(RD_FontSlot_MainSemibold)) && !fnt_tag_match(harness->font, model->font) && !uishell_parts_diag_same_color(model->text_color, harness->text_color);
    B32 undo = !ui_box_is_nil(uishell_parts_diag_box(str8_lit("###picker_model=code_undo_link"))) && ui_box_is_nil(uishell_parts_diag_box(str8_lit("###picker_harness=code_undo_link")));
    PageCheck(stands_out && undo && uishell_picker_diag_shows(str8_lit("goes with opus")), "a pick is heavier than a default and has an Undo, and the harness it brings is a default");
    UI_Box *chip = uishell_parts_diag_box(str8_lit("###picker_model=code_chip")), *said = chip->first;
    for(; !ui_box_is_nil(said) && !(said->flags & UI_BoxFlag_DrawText); said = said->next) {}
    PageCheck(str8_match(ui_box_display_string(said), str8_lit("opus"), 0) && fnt_tag_match(said->font, model->font) && uishell_parts_diag_same_color(said->text_color, model->text_color) &&
              fnt_tag_match(said->next->font, rd_font_from_slot(RD_FontSlot_Icons)), "under the message box a picked model is heavier, with no words after it");
    uishell_picker_diag_click(d, str8_lit("###picker_model=code_undo_link"));
    PageCheck(!uishell_picker_diag_shows(str8_lit("your pick")) && uishell_picker_diag_shows(str8_lit("Usually astra")), "Undo leaves the model to flotilla");
  }

  uishell_picker_diag_state(d, UIShell_PickerShot_NothingChosen);
  {
    char *projects[] = {"flotilla", "wheelhouse"};
    B32 beside = 1;
    for EachElement(i, projects)
    {
      if(i == 1) { uishell_picker_diag_choose(d, str8_lit("###picker_project_setting"), str8_cstring(projects[i])); uishell_picker_diag_frames(d, 3); }
      UI_Box *project = uishell_parts_diag_box(str8_lit("###picker_project_chip")), *model = uishell_parts_diag_box(str8_lit("###picker_model=code_chip"));
      F32 gap = model->rect.x0 - project->rect.x1;
      beside &= project->rect.y0 == model->rect.y0 && gap >= 0 && gap <= d->font_size;
    }
    PageCheck(beside, "the model is right after the project, whichever is picked");
  }

  uishell_picker_diag_state(d, UIShell_PickerShot_NothingChosen);
  {
    UIShell_EditClipboard clip = {0};
    WM_ClipboardIO saved_clip = wm_clipboard_io;
    wm_clipboard_io = (WM_ClipboardIO){&clip, uishell_edit_clip_write, uishell_edit_clip_read};
    uishell_picker_diag_click(d, str8_lit("###picker_message_text"));
    uishell_picker_diag_type(d, str8_lit("Fix the resize"));
    uishell_picker_diag_click(d, str8_lit("###picker_copy_button"));
    wm_clipboard_io = saved_clip;
    PageCheck(str8_find_needle(str8(clip.bytes, clip.size), 0, str8_lit("Fix the resize"), 0) < clip.size, "Copy as command copies the start, with its message");
  }

  //- Menus: over the page, closed by a choice, Escape or a press elsewhere.
  {
    String8 chip = str8_lit("###picker_model=code_chip"), menu = str8_lit("###picker_menu");
    Vec2F32 full = d->dim;
    d->dim.y = 900;
    uishell_picker_diag_state(d, UIShell_PickerShot_ModelMenu);
    Rng2F32 at = uishell_parts_diag_box(chip)->rect, rect = uishell_parts_diag_box(menu)->rect;
    B32 under = rect.y0 >= at.y1 && rect.y1 <= d->dim.y;
    uishell_picker_diag_key(d, WM_Key_Esc, 0);
    B32 escaped = ui_box_is_nil(uishell_parts_diag_box(menu));
    uishell_picker_diag_click(d, chip);
    uishell_picker_diag_click(d, chip);
    B32 again = ui_box_is_nil(uishell_parts_diag_box(menu));
    uishell_picker_diag_click(d, chip);
    uishell_picker_diag_click(d, str8_lit("###picker_work_3_tile"));
    B32 elsewhere = ui_box_is_nil(uishell_parts_diag_box(menu)) && uishell_picker_diag_shows(str8_lit("What do you need done?"));
    PageCheck(under && escaped && again && elsewhere, "a menu lies under its chip, and Escape, its chip or a press elsewhere closes it, which still does what it does there");
    d->dim.y = at.y1 + 2*d->font_size;
    uishell_picker_diag_state(d, UIShell_PickerShot_ModelMenu);
    PageCheck(uishell_parts_diag_box(menu)->rect.y1 <= uishell_parts_diag_box(chip)->rect.y0 && uishell_parts_diag_box(menu)->rect.y0 >= 0, "with no room under its chip it goes over it");
    d->dim = full;
  }

  uishell_picker_diag_state(d, UIShell_PickerShot_ModelMenu);
  uishell_picker_diag_click(d, str8_lit("###picker_0_choice"));
  uishell_picker_diag_type(d, str8_lit("Fix it"));
  PageCheck(str8_match(uishell_text_field_text(&d->view.message), str8_lit("Fix it"), 0), "after a choice by mouse, typing goes on in the message box");

  //- The message box: long text whole or not at all, undone and redone, and
  // half-typed text in place.
  {
    UIShell_TextField *t = &d->view.message;
    UIShell_EditClipboard clip = {0};
    WM_ClipboardIO saved_clip = wm_clipboard_io;
    wm_clipboard_io = (WM_ClipboardIO){&clip, uishell_edit_clip_write, uishell_edit_clip_read};
    UI_Event undo = {.kind = UI_EventKind_Edit, .flags = UI_EventFlag_Undo}, redo = {.kind = UI_EventKind_Edit, .flags = UI_EventFlag_Redo};
    uishell_picker_diag_state(d, UIShell_PickerShot_Chosen);
    uishell_picker_diag_click(d, str8_lit("###picker_message_text"));
    uishell_picker_diag_type(d, str8_lit("Fix"));
    String8 most = {push_array(arena, U8, UISHELL_TEXT_FIELD_LIMIT), UISHELL_TEXT_FIELD_LIMIT - 3};
    MemorySet(most.str, 'x', most.size);
    UI_Event paste = {.kind = UI_EventKind_Text, .flags = UI_EventFlag_Paste, .string = most};
    uishell_picker_diag_edit(d, paste);
    PageCheck(uishell_text_field_text(t).size == UISHELL_TEXT_FIELD_LIMIT && !t->refused, "a long paste goes in whole");
    B32 can_undo = ui_state->edit_owner_undo && !ui_state->edit_owner_redo;
    uishell_picker_diag_edit(d, undo);
    B32 undone = str8_match(uishell_text_field_text(t), str8_lit("Fix"), 0);
    uishell_picker_diag_edit(d, undo);
    undone = undone && uishell_text_field_text(t).size == 0 && !ui_state->edit_owner_undo && ui_state->edit_owner_redo;
    uishell_picker_diag_edit(d, redo);
    PageCheck(can_undo && undone && str8_match(uishell_text_field_text(t), str8_lit("Fix"), 0), "undo takes back the paste, then the typing, and redo puts it back");
    uishell_picker_diag_type(d, str8_lit("ed"));
    uishell_picker_diag_edit(d, paste);
    uishell_picker_diag_frames(d, 2);
    PageCheck(str8_match(uishell_text_field_text(t), str8_lit("Fixed"), 0) && !ui_box_is_nil(uishell_parts_diag_box(str8_lit("###picker_too_long_line_0"))),
              "a paste past the limit leaves the text as it was, and says so");
    uishell_picker_diag_type(d, str8_lit(" it"));
    PageCheck(ui_box_is_nil(uishell_parts_diag_box(str8_lit("###picker_too_long_line_0"))), "typing on clears that");

    // As an input method does it, between frames.
    Rng1U64 none = r1u64(max_U64, max_U64), actual = {0};
    uishell_text_field_input_mark(t, str8_lit("\xe3\x81\xab\xe3\x81\xbb"), r1u64(2, 2), r1u64(0, 1), none);
    WM_TextInputState state = uishell_text_field_input_state(t);
    Rng2F32 field = ui_box_from_key(t->key)->rect;
    Rng2F32 marked = uishell_text_field_input_rect(t, state.marked, &actual);
    B32 there = state.count == 10 && state.marked.min == 8 && state.marked.max == 10 && state.selected.min == 10 && actual.min == 8 && actual.max == 10;
    PageCheck(there && contains_2f32(field, center_2f32(marked)) && uishell_text_field_input_index_at(t, v2f32(marked.x0, marked.y0 + 1)) == 8,
              "half-typed text is in the text, and its place is where it shows");
    uishell_text_field_input_insert(t, str8_lit("\xe6\x97\xa5\xe6\x9c\xac"), none);
    uishell_picker_diag_frames(d, 1);
    B32 typed = str8_match(uishell_text_field_text(t), str8_lit("Fixed it\xe6\x97\xa5\xe6\x9c\xac"), 0) && uishell_text_field_input_state(t).marked.min == max_U64;
    uishell_picker_diag_edit(d, undo);
    PageCheck(typed && str8_match(uishell_text_field_text(t), str8_lit("Fixed it"), 0), "what it became is one step to undo");

    uishell_picker_diag_event(d, &(UI_Event){.kind = UI_EventKind_Navigate, .flags = UI_EventFlag_KeepMark, .delta_unit = UI_EventDeltaUnit_Word, .delta_2s32 = v2s32(-1, 0)});
    uishell_picker_diag_edit(d, (UI_Event){.kind = UI_EventKind_Edit, .flags = UI_EventFlag_Copy|UI_EventFlag_Delete});
    B32 cut = str8_match(uishell_text_field_text(t), str8_lit("Fixed "), 0) && str8_match(str8(clip.bytes, clip.size), str8_lit("it"), 0);
    uishell_picker_diag_edit(d, (UI_Event){.kind = UI_EventKind_Edit, .flags = UI_EventFlag_Copy|UI_EventFlag_Delete});
    PageCheck(cut && str8_match(uishell_text_field_text(t), str8_lit("Fixed "), 0), "cut takes the selection, and nothing without one");
    UI_Event elsewhere = {.kind = UI_EventKind_Text, .flags = UI_EventFlag_Paste, .string = str8_lit("no"), .edit_owner_key = t->key.u64[0] + 1};
    uishell_picker_diag_event(d, &elsewhere);
    PageCheck(str8_match(uishell_text_field_text(t), str8_lit("Fixed "), 0), "a paste for other text is not this one's");
    // Its menu is about what is selected, or else the place clicked.
    B32 kept = 0;
    for(U32 selected = 0; selected < 2; selected += 1)
    {
      if(selected) { uishell_picker_diag_edit(d, (UI_Event){.kind = UI_EventKind_Navigate, .flags = UI_EventFlag_KeepMark, .delta_unit = UI_EventDeltaUnit_Word, .delta_2s32 = v2s32(+1, 0)}); }
      d->mouse = uishell_text_field_input_rect(t, r1u64(2, 3), &actual).p0;
      d->mouse.y += 1;
      uishell_picker_diag_event(d, &(UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_RightMouseButton, .pos = d->mouse});
      uishell_picker_diag_event(d, &(UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_RightMouseButton, .pos = d->mouse});
      Rng1U64 now = uishell_text_field_input_state(t).selected;
      kept = t->menu_wanted && now.min == 2 && (selected ? now.max > 3 : now.max == 2);
      t->menu_wanted = 0;
      if(!kept) { break; }
    }
    d->mouse = v2f32(-100, -100);
    PageCheck(kept, "a right click asks for the menu, and moves the caret there unless it is on the selection");
    uishell_picker_diag_event(d, &(UI_Event){.kind = UI_EventKind_Navigate, .delta_unit = UI_EventDeltaUnit_Whole, .delta_2s32 = v2s32(0, +1)});
    uishell_picker_diag_key(d, WM_Key_Return, WM_Modifier_Shift);
    uishell_picker_diag_key(d, WM_Key_J, WM_Modifier_Ctrl);
    PageCheck(str8_match(uishell_text_field_text(t), str8_lit("Fixed \n\n"), 0), "Shift+Enter and Ctrl+J break the line");
    U64 starts = d->starts;
    uishell_picker_diag_key(d, WM_Key_Return, 0);
    PageCheck(d->starts == starts + 1, "Enter starts it");
    wm_clipboard_io = saved_clip;

#if OS_MAC
    // The same through the window itself, as the system's text input has it.
    uishell_picker_diag_state(d, UIShell_PickerShot_Chosen);
    uishell_picker_diag_type(d, str8_lit("Fix "));
    NSWindow *window = mac_wm_window_from_handle(ws->os)->ns_window;
    MAC_WM_ContentView *view = (MAC_WM_ContentView *)[window contentView];
    wm_window_set_text_input(ws->os, &ws->text_input);
    B32 has_keys = ws->text_input_claimed && ws->text_input.user == t && [window firstResponder] == view;
    [view setMarkedText:@"\u306b\u307b" selectedRange:NSMakeRange(2, 0) replacementRange:NSMakeRange(NSNotFound, 0)];
    uishell_picker_diag_frames(d, 1);
    B32 half = [view markedRange].location == 4 && str8_match(uishell_text_field_text(t), str8_lit("Fix \xe3\x81\xab\xe3\x81\xbb"), 0);
    NSRect rect = [window convertRectFromScreen:[view firstRectForCharacterRange:NSMakeRange(4, 1) actualRange:0]];
    Rng2F32 shown = ui_box_from_key(t->key)->rect;
    F32 top = (F32)([view bounds].size.height - rect.origin.y - rect.size.height);
    B32 placed = rect.size.width > 0 && rect.origin.x > shown.x0 && rect.origin.x < shown.x1 && top >= shown.y0 && top < shown.y1;
    [view insertText:@"\u65e5\u672c" replacementRange:NSMakeRange(NSNotFound, 0)];
    uishell_picker_diag_frames(d, 1);
    PageCheck(has_keys && half && placed && str8_match(uishell_text_field_text(t), str8_lit("Fix \xe6\x97\xa5\xe6\x9c\xac"), 0),
              "an input method composes in the message box, where it shows");
    uishell_text_field_release(t);
    PageCheck([window firstResponder] == window && [view selectedRange].location == NSNotFound, "a message box that goes takes its text input with it");
#endif
  }

  uishell_picker_diag_state(d, UIShell_PickerShot_NothingChosen);
  uishell_picker_canned.texts = 14;
  uishell_picker_diag_click(d, str8_lit("###picker_work_0_tile"));
  B32 every_text = 1;
  for EachIndex(w, 2)
  {
    char *workflow = w == 0 ? "talk" : "change";
    uishell_picker_diag_click(d, push_str8f(arena, "###picker_work_%llu_tile", (unsigned long long)w));
    for(U64 i = 0; i < uishell_picker_canned.texts; i += 1)
    { every_text &= !ui_box_is_nil(uishell_parts_diag_box(push_str8f(arena, "###picker_inputs.%s-%llu_setting_box", workflow, (unsigned long long)i))); }
  }
  PageCheck(every_text, "every text a workflow asks for has its box, however many, after another workflow's");
  uishell_picker_canned.texts = 0;

  uishell_picker_diag_state(d, UIShell_PickerShot_Unreachable);
  PageCheck(!uishell_picker_diag_shows(str8_lit("Usually astra")) && uishell_picker_diag_shows(str8_lit("…")), "with flotilla unreachable no value is shown");
  uishell_picker_canned.unreachable = 0;
  uishell_picker_diag_click(d, str8_lit("###picker_trouble_0_link"));
  PageCheck(uishell_picker_diag_shows(str8_lit("Usually astra")), "Try again asks again");

  //- The keyboard alone: a tile, the message, a choice and the start.
  uishell_picker_diag_state(d, UIShell_PickerShot_First);
  B32 reached = uishell_picker_diag_tab_to(d, str8_lit("###picker_work_1_tile"));
  UI_Box *ringed = uishell_picker_diag_reached();
  PageCheck(reached && (ringed->flags & UI_BoxFlag_DrawBorder), "Tab reaches a tile, and shows it has");
  uishell_picker_diag_key(d, WM_Key_Return, 0);
  uishell_picker_diag_type(d, str8_lit("Fix the resize"));
  B32 chosen = uishell_picker_diag_tab_to(d, str8_lit("###picker_options_chip"));
  uishell_picker_diag_key(d, WM_Key_Return, 0);
  chosen = chosen && uishell_picker_diag_tab_to(d, str8_lit("###picker_harness=code_setting"));
  uishell_picker_diag_key(d, WM_Key_Return, 0);
  UI_Box *in[4] = {0};
  for EachElement(i, in) { in[i] = uishell_picker_diag_reached(); uishell_picker_diag_key(d, WM_Key_Tab, 0); }
  PageCheck(chosen && in[0]->parent == uishell_parts_diag_box(str8_lit("###picker_menu")) && in[1] != in[0] && in[2] == in[0] && in[3] == in[1], "the keyboard goes around in the menu it opened");
  chosen = chosen && uishell_picker_diag_tab_to(d, str8_lit("###picker_0_choice"));
  uishell_picker_diag_key(d, WM_Key_Return, 0);
  chosen = chosen && uishell_picker_diag_reached() == uishell_parts_diag_box(str8_lit("###picker_harness=code_setting"));
  PageCheck(chosen && str8_match(ui_box_display_string(uishell_parts_diag_box(str8_lit("###picker_harness=code_setting_value"))), str8_lit("claude-code"), 0),
            "it chooses one, and goes on from its row");
  {
    // From the top, Tab reaches each box once in order, and Shift+Tab goes back.
    UI_Box *root = uishell_parts_diag_box(str8_lit("###picker_page"));
    uishell_page_focus(&d->view.focus, uishell_parts_diag_box(str8_lit("###picker_local_0_tile"))->key);
    uishell_picker_diag_frames(d, 3);
    UI_Key order[64] = {0};
    U64 count = 0;
    for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
    { if(b != root && (b->flags & UI_BoxFlag_Clickable) && count < ArrayCount(order)) { order[count++] = b->key; } }
    B32 forward = count > 10, back = 1, seen = 1;
    for(U64 i = 1; i < count; i += 1)
    {
      uishell_picker_diag_key(d, WM_Key_Tab, 0);
      UI_Box *box = uishell_picker_diag_reached();
      forward &= ui_key_match(box->key, order[i]);
      uishell_picker_diag_frames(d, 40);
      seen &= box->rect.y0 >= 0 && box->rect.y1 <= d->dim.y;
    }
    for(U64 i = count - 1; i > 0; i -= 1)
    {
      uishell_picker_diag_key(d, WM_Key_Tab, WM_Modifier_Shift);
      back &= ui_key_match(uishell_picker_diag_reached()->key, order[i - 1]);
    }
    PageCheck(forward && back, "Tab and Shift+Tab reach every box in order, through the text boxes");
    PageCheck(seen, "what the keyboard reaches scrolls into sight");
  }
  uishell_picker_diag_key(d, WM_Key_Tab, 0);
  chosen = uishell_picker_diag_tab_to(d, start);
  U64 before = d->starts;
  uishell_picker_diag_key(d, WM_Key_Return, 0);
  PageCheck(chosen && d->starts == before + 1, "the keyboard starts it");

  //- At a narrow and a wide pane, at two sizes of text, and where a display
  // scale gives text a fraction of a pixel.
  {
    F32 widths[] = {420, 960}, sizes[] = {12, 16}, scales[] = {1, 1.25f};
    U64 cut = 0, moved = 0;
    for EachElement(wi, widths) for EachElement(zi, sizes) for EachElement(si, scales)
    {
      d->dim = v2f32(widths[wi], 900), d->font_size = sizes[zi], d->scale = scales[si];
      fprintf(stderr, "picker page: %.0f wide, text %.0f, scale %.2f\n", widths[wi], sizes[zi], scales[si]);
      uishell_picker_diag_layout(d, &cut, &moved);
    }
    d->font_size = 12, d->scale = 1;
    PageCheck(cut == 0, "no label is cut off while its row has room for it");
    PageCheck(moved == 0, "a menu, a pick, a wait and an answer leave every other box where it was");
  }

  //- Every state, light and dark, narrow and wide.
  if(uishell_picker_diag_screenshots_dir.size)
  {
    struct { char *theme; char *name; } themes[] = {{"Default (Dark)", "dark"}, {"Default (Light)", "light"}};
    F32 widths[] = {420, 960};
    Access *access = access_open();
    for EachElement(t, themes) for EachElement(wi, widths) for(U32 shot = 0; shot < UIShell_PickerShot_COUNT; shot += 1)
    {
      Temp scratch = scratch_begin(&arena, 1);
      d->theme = rd_theme_from_name_and_colors(arena, access, str8_cstring(themes[t].theme), (RD_ThemeColorArray){0}, 1);
      d->dim = v2f32(widths[wi], wi == 0 ? 1240 : 900);
      B32 made = uishell_picker_diag_state(d, shot);
      uishell_picker_diag_frames(d, 40);
      String8 path = push_str8f(scratch.arena, "%S/%s-%s-%s.ppm", uishell_picker_diag_screenshots_dir, uishell_picker_shot_names[shot], themes[t].name, wi == 0 ? "narrow" : "wide");
      PageCheck(made && uishell_diag_screenshot(r2f32p(0, 0, d->dim.x, d->dim.y), ui_state->root, path), uishell_picker_shot_names[shot]);
      scratch_end(scratch);
    }
    //- The message box: empty, with several lines, some selected, and half-typed.
    for EachElement(t, themes) for(U32 state = 0; state < 4; state += 1)
    {
      char *names[] = {"empty", "lines", "selected", "marked"};
      d->theme = rd_theme_from_name_and_colors(arena, access, str8_cstring(themes[t].theme), (RD_ThemeColorArray){0}, 1);
      d->dim = v2f32(700, 560);
      uishell_picker_diag_state(d, UIShell_PickerShot_Chosen);
      uishell_picker_diag_click(d, str8_lit("###picker_message_text"));
      if(state >= 1) { uishell_picker_diag_type(d, uishell_picker_diag_message); }
      if(state == 2)
      {
        for(U32 i = 0; i < 2; i += 1)
        { uishell_picker_diag_event(d, &(UI_Event){.kind = UI_EventKind_Navigate, .flags = UI_EventFlag_KeepMark, .delta_unit = UI_EventDeltaUnit_Char, .delta_2s32 = v2s32(0, -1)}); }
      }
      if(state == 3)
      {
        // "Japanese input", as half-typed, its second word being converted.
        uishell_text_field_input_mark(&d->view.message, str8_lit("\xe6\x97\xa5\xe6\x9c\xac\xe8\xaa\x9e\xe5\x85\xa5\xe5\x8a\x9b"), r1u64(5, 5), r1u64(3, 5), r1u64(max_U64, max_U64));
      }
      uishell_picker_diag_frames(d, 40);
      String8 path = push_str8f(arena, "%S/message-%s-%s.ppm", uishell_picker_diag_screenshots_dir, names[state], themes[t].name);
      PageCheck(uishell_diag_screenshot(r2f32p(0, 0, d->dim.x, d->dim.y), ui_state->root, path), (char *)push_str8f(arena, "message box, %s", names[state]).str);
    }
    access_close(access);
  }

  fprintf(stderr, "picker page diagnostics %s (%u failures)\n", failures == 0 ? "passed" : "failed", failures);
  uishell_text_field_release(&d->view.message);
  wheelhouse_destroy(d->core);
  ui_state_release(ws->ui);
  ws->ui = saved_window_ui;
  ui_select_state(saved_ui);
  arena_release(uishell_picker_canned.arena);
  arena_release(diag.view_arena);
  arena_release(arena);
  return failures == 0;
}
#undef PageCheck
