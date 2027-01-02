// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Compiled by tools/test-state-behaviour.py from the production amalgamation
// with its entry point replaced, linked against real core and Cleat, with
// the headless WM/renderer/font backends. It builds state through production
// commands and sidebar actions, writes the logical state
// (uishell_logical_state.c), restarts, and writes it again; the script
// compares both with goldens. With --state_phase it runs instead as two
// processes, the second a fresh launch against the files the first left
// (entry_point says how), so nothing in memory survives the restart. Another
// such pair restarts Views' Presentation State (state_views_phase).
//
// A restart is the production one in-process: autosave writes the user file
// and the Dashboard's presentation (rd_autosave), the window state and its
// core are released as a frame does once their config is gone,
// writing its records into the Dashboard directory, the Dashboard is opened
// as --dashboard opens it (uishell_dashboard_open) when the restart names
// one, the initial load reopens the files (UISHELL_APP_INITIAL_LOAD, which
// repairs layouts), and a fresh core runs the sidebar's first-frame path. Config is edited directly only where no command
// or sidebar action exists; each such place says so.
//
// The fixture's producer is the core's patch ABI: the sidebar fixture's facts
// (data/sidebar/fixture.jsonl, as --sidebar_fixture gives them), plus what the
// scenario's producer changes later, in flotillad's tables' vocabulary. A
// restarted producer reports its current state again.
//
// Subscriptions run live: the one to Flotilla's own daemon reads the tables
// of a stand-in for flotillad (--fake_flotillad, written by the script),
// which the scenario starts and stops.

// Facts as JSON, for the patches below. JSON string contents: runs of plain bytes are kept as they are, with only
// quotes, backslashes and control characters escaped.
internal String8
uishell_sidebar_json_text(Arena *arena, String8 text)
{
  String8List parts = {0};
  U64 run = 0;
  for(U64 i = 0; i < text.size; i++)
  {
    U8 c = text.str[i];
    if(c != '"' && c != '\\' && c >= 0x20) { continue; }
    if(i > run) { str8_list_push(arena, &parts, str8(text.str+run, i-run)); }
    if(c < 0x20) { str8_list_pushf(arena, &parts, "\\u%04x", c); }
    else { str8_list_pushf(arena, &parts, "\\%c", c); }
    run = i+1;
  }
  if(parts.node_count == 0) { return text; }
  if(text.size > run) { str8_list_push(arena, &parts, str8(text.str+run, text.size-run)); }
  return str8_list_join(arena, &parts, 0);
}

internal String8
uishell_sidebar_json_fact_text(Arena *arena, String8 key, String8 value)
{
  return push_str8f(arena, "\"%S\":{\"value\":{\"type\":\"text\",\"value\":\"%S\"}}", key, uishell_sidebar_json_text(arena, value));
}

internal String8
uishell_sidebar_json_fact_ref(Arena *arena, String8 key, String8 kind, String8 id)
{
  return push_str8f(arena, "\"%S\":{\"value\":{\"type\":\"entity-refs\",\"value\":[{\"kind\":\"%S\",\"id\":\"%S\"}]}}",
    key, uishell_sidebar_json_text(arena, kind), uishell_sidebar_json_text(arena, id));
}

#define StateCheck(x) do { if(!(x)) { fprintf(stderr, "FAIL state behaviour line %d: %s\n", __LINE__, #x); state_failures++; } } while(0)
global U32 state_failures;
// The fixture's subjects the scenario opens: convoy multi, whose workspace
// the fixture's resources fill; session coder; session reviewer; convoy
// readiness.
#define StateMulti "project:p/convoy:multi"
#define StateCoder "host:h/convoy:multi/role:coder/session:s1"
#define StateChip "host:h/convoy:build/role:reviewer/session:s2"
#define StateReadiness "project:p/convoy:readiness"
// The sessions the scenario's producer publishes: critic and bare.
#define StateCritic "host:h/convoy:build/role:critic/session:c1"
#define StateBareSession "host:h/convoy:build/role:bare/session:b1"
// What the producer reports beyond the fixture: convoy multi's state, and
// session reviewer gone while its workspace is open.
global char *state_multi_state;
global B32 state_chip_gone;
// Session critic, once published: a Suggested Layout of four slots, the
// primary terminal, `partner` (a provider facet keeping its previous
// instance), `watch` (one asking first) and `log` (a local recipe), which it
// arranges side by side, as no Workspace Layout matches it (state_config).
// Each facet's target is "<slot>#<n>", running "attach <slot> <n>"; 0
// publishes nothing.
global U32 state_reviewer_partner, state_reviewer_watch;
// The partner slot's resolution state; and a third agent, `pair`, at target
// `state_reviewer_pair` (0: not in the layout), with its own.
global char *state_reviewer_partner_state = "ready";
global U32 state_reviewer_pair;
global char *state_reviewer_pair_state = "ready";
// The critic's Suggested Layout version: 2 adds slot `notes` beside
// `log`; 3 gives `log` other content and its panel twice the room; 4 drops
// `watch`.
global U32 state_reviewer_version = 1;
// The critic's display label, which its provider may change.
global char *state_reviewer_label = "critic";
// Session `bare` in convoy build, as the producer publishes it.
typedef enum StateBare
{
  StateBare_None,
  StateBare_NoRecipe,  // with no opening recipe
  StateBare_Recipe,    // with the recipe "attach bare"
  StateBare_Retracted, // its facts retracted, then None
}
StateBare;
global StateBare state_bare;

internal String8
state_json_list(Arena *arena, String8 key, char **values, U64 count)
{
  String8List parts = {0};
  for(U64 i = 0; i < count; i++) { str8_list_pushf(arena, &parts, "%s\"%s\"", i ? "," : "", values[i]); }
  return push_str8f(arena, "\"%S\":{\"value\":{\"type\":\"string-list\",\"value\":[%S]}}", key, str8_list_join(arena, &parts, 0));
}

// A provider facet slot of the reviewer's layout, at target `n`.
internal String8
state_reviewer_facet(Arena *arena, char *slot, char *rebind, U32 n)
{
  String8 prefix = push_str8f(arena, "layout.slot.%s.", slot);
  String8 facts[] =
  {
    uishell_sidebar_json_fact_ref(arena, push_str8f(arena, "%Sentity", prefix), str8_lit("session"),
                                  push_str8f(arena, "host:h/convoy:build/role:%s/session:%s", slot, slot)),
    uishell_sidebar_json_fact_text(arena, push_str8f(arena, "%Sfacet", prefix), str8_lit("terminal")),
    uishell_sidebar_json_fact_text(arena, push_str8f(arena, "%Spresentation", prefix), str8_lit("terminal")),
    uishell_sidebar_json_fact_text(arena, push_str8f(arena, "%Srebind", prefix), str8_cstring(rebind)),
    uishell_sidebar_json_fact_text(arena, push_str8f(arena, "%Sstate", prefix),
                                   str8_cstring(strcmp(slot, "partner") == 0 ? state_reviewer_partner_state :
                                                strcmp(slot, "pair") == 0 ? state_reviewer_pair_state : "ready")),
    uishell_sidebar_json_fact_text(arena, push_str8f(arena, "%Starget", prefix), push_str8f(arena, "%s#%u", slot, n)),
    uishell_sidebar_json_fact_text(arena, push_str8f(arena, "%Skind", prefix), str8_lit("command")),
    uishell_sidebar_json_fact_text(arena, push_str8f(arena, "%Scommand", prefix), push_str8f(arena, "attach %s %u", slot, n)),
  };
  StringJoin join = {.sep = str8_lit(",")};
  String8List list = {0};
  for(U64 i = 0; i < ArrayCount(facts); i++) { str8_list_push(arena, &list, facts[i]); }
  return str8_list_join(arena, &list, &join);
}

internal void
state_producer(UIShell_SidebarState *state)
{
  if(state_reviewer_partner)
  {
    Temp scratch = scratch_begin(0, 0);
    Arena *arena = scratch.arena;
    B32 watch = state_reviewer_version < 4;
    char *slots[6] = {0}, *children[] = {"agents", "side"}, *agents[4] = {"primary", "partner"}, *side[] = {"log", "notes"};
    U64 slot_count = 0, agent_count = 2, side_count = state_reviewer_version >= 2 ? 2 : 1;
    slots[slot_count++] = "primary";
    slots[slot_count++] = "partner";
    if(watch) { slots[slot_count++] = agents[agent_count++] = "watch"; }
    if(state_reviewer_pair) { slots[slot_count++] = agents[agent_count++] = "pair"; }
    slots[slot_count++] = "log";
    if(state_reviewer_version >= 2) { slots[slot_count++] = "notes"; }
    String8 facts[] =
    {
      uishell_sidebar_json_fact_text(arena, str8_lit("entity.kind"), str8_lit("session")),
      uishell_sidebar_json_fact_text(arena, str8_lit("entity.id"), str8_lit(StateCritic)),
      uishell_sidebar_json_fact_text(arena, str8_lit("display.label"), str8_cstring(state_reviewer_label)),
      uishell_sidebar_json_fact_ref(arena, str8_lit("subject.parent"), str8_lit("convoy"), str8_lit(UIShell_FixtureBuild)),
      uishell_sidebar_json_fact_text(arena, str8_lit("subject.state"), str8_lit("Live")),
      uishell_sidebar_json_fact_text(arena, str8_lit("action.primary.recipe"), str8_lit("exec /bin/sh")),
      uishell_sidebar_json_fact_text(arena, str8_lit("layout.version"), push_str8f(arena, "%u%s", state_reviewer_version, state_reviewer_pair ? "+pair" : "")),
      state_json_list(arena, str8_lit("layout.slots"), slots, slot_count),
      state_reviewer_facet(arena, "partner", "keep-previous", state_reviewer_partner),
      watch ? state_reviewer_facet(arena, "watch", "ask", state_reviewer_watch) : str8_zero(),
      state_reviewer_pair ? state_reviewer_facet(arena, "pair", "replace", state_reviewer_pair) : str8_zero(),
      uishell_sidebar_json_fact_text(arena, str8_lit("layout.slot.log.kind"), str8_lit("command")),
      uishell_sidebar_json_fact_text(arena, str8_lit("layout.slot.log.command"),
                                     state_reviewer_version >= 3 ? str8_lit("tail -f test.log") : str8_lit("tail -f build.log")),
      // Facts for a slot the layout doesn't list are an error.
      state_reviewer_version >= 2 ? uishell_sidebar_json_fact_text(arena, str8_lit("layout.slot.notes.kind"), str8_lit("command")) : str8_zero(),
      state_reviewer_version >= 2 ? uishell_sidebar_json_fact_text(arena, str8_lit("layout.slot.notes.command"), str8_lit("less NOTES.md")) : str8_zero(),
      push_str8f(arena, "\"layout.panel.side.weight\":{\"value\":{\"type\":\"integer\",\"value\":%u}}", state_reviewer_version >= 3 ? 2 : 1),
      uishell_sidebar_json_fact_text(arena, str8_lit("layout.root"), str8_lit("main")),
      uishell_sidebar_json_fact_text(arena, str8_lit("layout.panel.main.axis"), str8_lit("row")),
      state_json_list(arena, str8_lit("layout.panel.main.children"), children, ArrayCount(children)),
      state_json_list(arena, str8_lit("layout.panel.agents.slots"), agents, agent_count),
      uishell_sidebar_json_fact_text(arena, str8_lit("layout.panel.agents.selected"), str8_lit("primary")),
      state_json_list(arena, str8_lit("layout.panel.side.slots"), side, side_count),
    };
    StringJoin join = {.sep = str8_lit(",")};
    String8List list = {0};
    for(U64 i = 0; i < ArrayCount(facts); i++) { if(facts[i].size) { str8_list_push(arena, &list, facts[i]); } }
    // A slot dropped from the layout goes with its facts.
    String8List unset = {0};
    char *fields[] = {"entity", "facet", "presentation", "rebind", "state", "target", "kind", "command"};
    for(U64 i = 0; i < ArrayCount(fields); i++)
    {
      if(!watch) { str8_list_pushf(arena, &unset, "\"layout.slot.watch.%s\"", fields[i]); }
      if(!state_reviewer_pair) { str8_list_pushf(arena, &unset, "\"layout.slot.pair.%s\"", fields[i]); }
    }
    String8 patch = push_str8f(arena, "{\"target\":{\"kind\":\"entity\",\"value\":{\"kind\":\"session\",\"id\":\"" StateCritic "\"}},"
                                      "\"source_id\":\"flotilla-tables\",\"set\":{%S},\"unset\":[%S]}", str8_list_join(arena, &list, &join),
                               str8_list_join(arena, &unset, &join));
    char *error = 0;
    StateCheck(uishell_sidebar_result(state, wheelhouse_apply_patch_json(state->core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(patch), &error), error));
    scratch_end(scratch);
  }
  if(state_bare)
  {
    Temp scratch = scratch_begin(0, 0);
    String8 recipe = uishell_sidebar_json_fact_text(scratch.arena, str8_lit("action.primary.recipe"), str8_lit("attach bare"));
    // In Sessions, whether or not its project is collapsed.
    String8 set = push_str8f(scratch.arena, "%S,%S,%S,%S,%S%s%S",
      uishell_sidebar_json_fact_text(scratch.arena, str8_lit("entity.kind"), str8_lit("session")),
      uishell_sidebar_json_fact_text(scratch.arena, str8_lit("entity.id"), str8_lit(StateBareSession)),
      uishell_sidebar_json_fact_ref(scratch.arena, str8_lit("subject.parent"), str8_lit("convoy"), str8_lit(UIShell_FixtureBuild)),
      uishell_sidebar_json_fact_text(scratch.arena, str8_lit("subject.state"), str8_lit("Live")),
      uishell_sidebar_json_fact_text(scratch.arena, str8_lit("display.label"), str8_lit("Bare session")),
      state_bare == StateBare_Recipe ? "," : "", state_bare == StateBare_Recipe ? recipe : str8_zero());
    String8 unset = state_bare == StateBare_Retracted ? str8_lit("\"entity.kind\",\"entity.id\",\"subject.parent\",\"subject.state\",\"display.label\",\"action.primary.recipe\"") :
                    state_bare == StateBare_NoRecipe ? str8_lit("\"action.primary.recipe\"") : str8_zero();
    String8 patch = push_str8f(scratch.arena, "{\"target\":{\"kind\":\"entity\",\"value\":{\"kind\":\"session\",\"id\":\"" StateBareSession "\"}},"
                                              "\"source_id\":\"flotilla-tables\",\"set\":{%S},\"unset\":[%S]}", state_bare == StateBare_Retracted ? str8_zero() : set, unset);
    char *error = 0;
    StateCheck(uishell_sidebar_result(state, wheelhouse_apply_patch_json(state->core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(patch), &error), error));
    if(state_bare == StateBare_Retracted) { state_bare = StateBare_None; }
    scratch_end(scratch);
  }
  if(state_multi_state)
  {
    WheelhouseFact facts[1] = {0};
    facts[0].key = uishell_sidebar_text(str8_lit("subject.state"));
    facts[0].kind = WHEELHOUSE_FACT_TEXT;
    facts[0].text = uishell_sidebar_text(str8_cstring(state_multi_state));
    char *error = 0;
    StateCheck(uishell_sidebar_result(state, wheelhouse_apply_entity(state->core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(str8_lit("convoy")),
      uishell_sidebar_text(str8_lit(StateMulti)), uishell_sidebar_text(str8_lit("flotilla-tables")), facts, ArrayCount(facts), &error), error));
  }
  if(state_chip_gone)
  {
    // Every fact its row gave goes, as the provider unsets them.
    String8 retract = str8_lit("{\"target\":{\"kind\":\"entity\",\"value\":{\"kind\":\"session\",\"id\":\"" StateChip "\"}},\"source_id\":\"flotilla-tables\",\"set\":{},"
      "\"unset\":[\"action.primary.facet\",\"action.primary.label\",\"action.primary.recipe\",\"card.badges\",\"display.label\",\"entity.id\",\"entity.kind\","
      "\"layout.slot.terminal.argv.0\",\"layout.slot.terminal.argv.1\",\"layout.slot.terminal.argv.2\",\"layout.slot.terminal.entity\",\"layout.slot.terminal.facet\","
      "\"layout.slot.terminal.kind\",\"layout.slot.terminal.state\",\"layout.slot.terminal.target\",\"layout.slots\",\"layout.version\",\"subject.parent\",\"subject.state\"]}");
    char *error = 0;
    StateCheck(uishell_sidebar_result(state, wheelhouse_apply_patch_json(state->core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(retract), &error), error));
  }
}

// Runs queued commands, and those they queue, through the registered command
// packs as rd_frame_build's top-level command loop does, then repairs layouts as it
// does after the loop.
internal void
state_pump(void)
{
  UIShell_Cmd *cmd = 0;
  for(;uishell_next_cmd(&cmd);) UIShell_RegsScope()
  {
    MemoryCopyStruct(uishell_regs(), cmd->regs);
    for(UIShell_CmdPack *pack = rd_state->first_cmd_pack; pack != 0; pack = pack->next)
    { if(pack->dispatch != 0 && pack->dispatch(cmd->name)) { break; } }
  }
  arena_clear(rd_state->cmds_arenas[0]);
  MemoryZeroStruct(&rd_state->cmds[0]);
  rd_dock_restore_layouts();
}

// What a frame does for the sidebar between commands: the workspace path
// observes the window's workspaces, and the sidebar's layout reconciles
// its docked sections against the snapshot. Then, as a frame does before
// Views build, the states of Views that left a live place are released.
internal void
state_frame(RD_WindowState *ws)
{
  state_pump();
  Temp scratch = scratch_begin(0, 0);
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, cfg_node_from_id(ws->cfg_id));
  uishell_sidebar_observe(ws->sidebar, &split);
  uishell_sidebar_refresh(ws->sidebar);
  uishell_sidebar_dock_layout(&split);
  scratch_end(scratch);
  rd_dock_restore_layouts();
  rd_view_states_release_unowned();
  // As rd_frame_build does once it has submitted.
  rd_view_states_free_released();
}

// Set: a window's first frame draws its sidebar before anything else
// observes the window, as a frame does when the title bar has no room for
// the workspace path (whose build otherwise observes first).
global B32 state_draw_sidebar;

// The sidebar's draw, as the window frame makes it: its panel tree, with each
// docked section's View rendered in it. A section View's render observes the
// window, and so syncs the arrangement stores, while the tree is drawn.
internal void
state_sidebar_draw(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, cfg_node_from_id(ws->cfg_id));
  UI_IconInfo icons = {0}; UI_AnimationInfo animation = {0}; UI_EventList events = {0};
  fnt_frame();
  dr_begin_frame(rd_font_from_slot(RD_FontSlot_Icons));
  ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
  UIShell_RegsScope(.window = ws->cfg_id) UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(11)
  { uishell_control_surface_ui(r2f32p(0, 0, 320, 600), &split); }
  ui_end_build();
  scratch_end(scratch);
}

// A whole window frame, as rd_frame_build runs one. The theme it makes lives in
// its scratch; the harness's own builds keep theirs.
internal void
state_window_frame(RD_WindowState *ws)
{
  state_pump();
  UI_Theme *theme = ws->theme;
  fnt_frame();
  dr_begin_frame(rd_font_from_slot(RD_FontSlot_Icons));
  UIShell_RegsScope(.window = ws->cfg_id) { rd_window_frame(); }
  ws->theme = theme;
  rd_dock_restore_layouts();
}

internal void
state_show_workspace(RD_WindowState *ws, CFG_ID workspace)
{
  uishell_cmd("select_workspace", .window = ws->cfg_id, .cfg = workspace);
  state_pump();
  state_frame(ws);
}

internal String8
state_place_showing(RD_ViewState *vs)
{
  for(U64 i = 0; i < vs->place_count; i += 1) { if(vs->places[i].current) { return vs->places[i].key; } }
  return str8_zero();
}

internal String8
state_strip_entries(Arena *arena, CFG_Node *workspace)
{
  String8List keys = {0};
  const WheelhouseStrip *strip = uishell_store_strip(workspace);
  for(U64 s = 0; strip && s < strip->section_count; s += 1)
  {
    for(U64 i = 0; i < strip->sections[s].entry_count; i += 1)
    { str8_list_pushf(arena, &keys, "%S;", uishell_sidebar_string(strip->sections[s].entries[i].key)); }
  }
  return str8_list_join(arena, &keys, 0);
}

// A window's first frame: a new window state and the core (fixture
// facts, and the window's records imported), what the producer reports now,
// then the sidebar's first build: observe and reconcile docked sections.
// The daily driver with a shell in a session's workspace, unplaced until
// shown: a Slot its Workspace Layout declares, which the daily driver's
// kinds don't yet have. The layout is the one for a session opened by its
// terminal Facet, as the fixture's are; one with none, as the producer's
// critic, is arranged by its Suggested Layout.
// Set: the template declares no inbox section, as an older build's didn't.
global B32 state_without_inbox;
// Templates its configuration adds.
global String8 state_changed_template;

internal String8
state_config(Arena *arena)
{
  String8 daily = str8_cstring((char *)uishell_sidebar_daily_config);
  if(state_without_inbox)
  {
    U64 at = str8_find_needle(daily, 0, str8_lit("\nregion \"inbox\""), 0);
    U64 end = str8_find_needle(daily, at+1, str8_lit("\n"), 0);
    StateCheck(at < daily.size && end < daily.size);
    daily = push_str8f(arena, "%S%S", str8_prefix(daily, at), str8_skip(daily, end));
  }
  String8 kind = str8_lit("workspace kind=\"session\" {\n"), layout = str8_lit("  layout \"agent-and-files\" {\n");
  U64 at = str8_find_needle(daily, 0, kind, 0);
  U64 layout_at = str8_find_needle(daily, at, layout, 0);
  StateCheck(at < daily.size && layout_at < daily.size);
  if(at >= daily.size || layout_at >= daily.size) { return daily; }
  at += kind.size; layout_at += layout.size;
  return push_str8f(arena, "%S  slot \"shell\" role=\"shell\" kind=\"command\" command=\"exec \\\"$SHELL\\\" -l\"\n%S"
    "    when { match \"action.primary.facet\" value=\"terminal\"; };\n    hide { slots role=\"shell\"; };\n%S\n%S",
    str8_prefix(daily, at), str8_substr(daily, r1u64(at, layout_at)), str8_skip(daily, layout_at), state_changed_template);
}

internal RD_WindowState *
state_open_window(UI_Theme *theme)
{
  Temp scratch = scratch_begin(0, 0);
  CFG_NodePtrList windows = cfg_node_top_level_list_from_string(scratch.arena, str8_lit("window"));
  StateCheck(windows.count == 1);
  CFG_Node *window = windows.first->v;
  RD_WindowState *ws = rd_window_state_from_cfg(window);
  ws->theme = theme;
  ui_select_state(ws->ui);
  UI_IconInfo icons = {0}; UI_AnimationInfo animation = {0}; UI_EventList events = {0};
  ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
  ui_end_build();
  // The core places the sections it starts with, so an older build's starts
  // with that build's template.
  uishell_sidebar_live = state_without_inbox;
  uishell_sidebar_live_config = state_without_inbox ? state_config(scratch.arena) : str8_zero();
  UIShell_SidebarState *state = uishell_sidebar_init(ws);
  uishell_sidebar_live = 0;
  StateCheck(state->core != 0 && wheelhouse_configure(state->core, uishell_sidebar_text(state_config(scratch.arena)), 0));
  uishell_sidebar_refresh(state);
  StateCheck(uishell_sidebar_viewing(state));
  state_producer(state);
  if(state_draw_sidebar)
  {
    state_sidebar_draw(ws);
    state_window_frame(ws);
  }
  else
  {
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_observe(state, &split);
    uishell_sidebar_refresh(state);
  }
  scratch_end(scratch);
  state_frame(ws);
  return ws;
}

// Quitting, as the exit command does: Presentation State saved and the
// user and project files written; then the frame that sees the quit
// releases the window state and its core, writing its records.
internal void
state_quit(RD_WindowState *ws)
{
  uishell_cmd("exit");
  state_pump();
  StateCheck(rd_state->quit);
  rd_window_state_release(ws);
}

// The production restart: autosave writes the user file and presentation,
// the window state and its core are released (writing its
// records), the process opens `dashboard` if given (a launch with
// --dashboard:<dashboard>), else the same Dashboard, and the initial load
// reopens the files for a new window state and core.
internal RD_WindowState *
state_restart(RD_WindowState *ws, UI_Theme *theme, String8 dashboard)
{
  Temp scratch = scratch_begin(0, 0);
  // Nothing may have changed since the last autosave.
  rd_autosave();
  state_pump();
  rd_window_state_release(ws);
  if(dashboard.size) { uishell_dashboard_open(dashboard, str8_chop_last_slash(rd_state->user_path)); }
  String8 user_path = push_str8_copy(scratch.arena, rd_state->user_path);
  String8 project_path = push_str8_copy(scratch.arena, rd_state->project_path);
  UISHELL_APP_INITIAL_LOAD(user_path, project_path);
  state_pump();
  ws = state_open_window(theme);
  scratch_end(scratch);
  return ws;
}

// What Workspace Settings does when a setting is edited: it writes the
// setting; empty removes it.
internal void
state_setting_edit(CFG_Node *cfg, String8 key, String8 value)
{
  rd_cfg_setting_write(cfg, key, value);
}

// Whether `workspace` is drawn in the theme named `name`; none draws the
// window's.
internal B32
state_drawn_in(CFG_Node *workspace, String8 name)
{
  Temp scratch = scratch_begin(0, 0);
  UI_Theme window_theme = {0};
  UI_Theme *drawn = rd_workspace_theme_from_cfg(workspace, (RD_ThemeColorArray){0}, &window_theme);
  UI_Theme *named = name.size ? rd_theme_from_name_and_colors(name, (RD_ThemeColorArray){0}, 0) : &window_theme;
  B32 result = named && (name.size ? drawn != &window_theme && drawn->hash == named->hash : drawn == &window_theme);
  scratch_end(scratch);
  return result;
}

internal B32
state_find(UIShell_SidebarState *state, String8 kind, String8 id, UIShell_SidebarNode *out)
{
  for(U64 i = 0; uishell_sidebar_viewing(state) && i < uishell_sidebar_node_count(state); i++)
  {
    UIShell_SidebarNode node = {0};
    uishell_sidebar_node(state, i, &node);
    if(!node.is_section && str8_match(uishell_sidebar_string(node.entity.kind), kind, 0) &&
       (!id.size || str8_match(uishell_sidebar_string(node.entity.id), id, 0)))
    { *out = node; return 1; }
  }
  return 0;
}

// The row of a local workspace, by its label.
internal U64
state_find_local(UIShell_SidebarState *state, String8 label)
{
  for(U64 i = 0; uishell_sidebar_viewing(state) && i < uishell_sidebar_node_count(state); i++)
  {
    UIShell_SidebarNode node = {0};
    uishell_sidebar_node(state, i, &node);
    if(str8_match(uishell_sidebar_string(node.entity.kind), str8_lit(".workspace"), 0) &&
       str8_match(uishell_sidebar_string(node.label), label, 0)) { return i; }
  }
  return WHEELHOUSE_NONE;
}

// The key of the section titled `title`.
internal String8
state_section_key(Arena *arena, UIShell_SidebarState *state, String8 title)
{
  for(U64 i = 0; i < uishell_sidebar_node_count(state); i++)
  {
    UIShell_SidebarNode node = {0};
    uishell_sidebar_node_at(state, i, &node);
    if(node.is_section && str8_match(uishell_logical_section_title(state, node), title, 0))
    { return push_str8_copy(arena, uishell_sidebar_string(node.key)); }
  }
  return str8_zero();
}

// A click on a sidebar control, as the sidebar's render takes one.
internal void
state_click(RD_WindowState *ws, UIShell_SidebarIntent action)
{
  StateCheck(action.some);
  Temp scratch = scratch_begin(0, 0);
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, cfg_node_from_id(ws->cfg_id));
  uishell_sidebar_perform(ws->sidebar, &split, action);
  scratch_end(scratch);
  state_frame(ws);
}

// Chooses the item labelled `label` from the view menu of the level under
// a node, as clicking it in the node's menu does.
internal void
state_level_choose(RD_WindowState *ws, String8 kind, String8 id, String8 label)
{
  UIShell_SidebarState *state = ws->sidebar;
  UIShell_SidebarNode node = {0};
  StateCheck(state_find(state, kind, id, &node));
  U64 items = uishell_sidebar_level_menu_read(state, node);
  U64 chosen = items;
  for(U64 i = 0; i < items && chosen == items; i++)
  {
    WheelhouseLevelMenuItem item = {0};
    if(wheelhouse_level_menu_item(state->core, i, &item) && str8_match(uishell_sidebar_string(item.label), label, 0)) { chosen = i; }
  }
  StateCheck(chosen < items && wheelhouse_level_menu_choose(state->core, chosen, 0, 0) == WHEELHOUSE_INTENT_ACCEPTED);
  state_frame(ws);
}

// Opens a subject's workspace from its row, as clicking it does.
internal CFG_Node *
state_open_subject(RD_WindowState *ws, String8 kind, String8 id)
{
  UIShell_SidebarNode node = {0};
  StateCheck(state_find(ws->sidebar, kind, id, &node) && node.state == WHEELHOUSE_LATENT && node.openable);
  state_click(ws, uishell_sidebar_activate_intent(node));
  CFG_Node *workspace = cfg_node_from_id(ws->root_controlled_split_selected_workspace_id);
  StateCheck(str8_match(cfg_node_child_from_string(workspace, str8_lit("sidebar_entity_id"))->first->string, id, 0));
  return workspace;
}

// Rows of entity `kind`/`id` from `provider`, and (optional) whether one of
// them is stale.
internal U64
state_count_from(UIShell_SidebarState *state, String8 kind, String8 id, String8 provider, B32 *stale)
{
  U64 count = 0;
  for(U64 i = 0; uishell_sidebar_viewing(state) && i < uishell_sidebar_node_count(state); i++)
  {
    UIShell_SidebarNode node = {0};
    uishell_sidebar_node(state, i, &node);
    if(node.is_section || !str8_match(uishell_sidebar_string(node.entity.kind), kind, 0) ||
       !str8_match(uishell_sidebar_string(node.entity.id), id, 0) ||
       !str8_match(uishell_sidebar_string(node.entity.provider), provider, 0)) { continue; }
    count++;
    if(stale && node.stale) { *stale = 1; }
  }
  return count;
}

// Frames, with live ingress polled before each as a frame does, until `cond`
// holds or ten seconds pass.
// The stand-in for flotillad (--fake_flotillad, a script the test writes)
// serving its tables on `socket`, once it has hung up on the first
// connection, as one restarting can: Wheelhouse writes its request to a
// closed connection, and must connect again.
internal pid_t
state_flotillad_start(String8 script, String8 socket)
{
  Temp scratch = scratch_begin(0, 0);
  unlink((char *)socket.str);
  char *argv[] = {"/bin/sh", (char *)push_str8_copy(scratch.arena, script).str, (char *)socket.str, 0};
  pid_t pid = 0;
  StateCheck(posix_spawn(&pid, "/bin/sh", 0, 0, argv, environ) == 0);
  scratch_end(scratch);
  return pid;
}

internal void
state_flotillad_stop(pid_t pid)
{
  if(pid <= 0) { return; }
  kill(pid, SIGTERM);
  waitpid(pid, 0, 0);
}

// Tables whose server went away are asked for again after waits that double
// from a second, so the last of several can be over ten seconds coming back.
#define StateWaitFor(ws, cond) do \
{ \
  U64 deadline_ = wheelhouse_ingress_now_ms() + 30000; \
  for(;;) \
  { \
    uishell_sidebar_poll_live(); \
    state_frame(ws); \
    if(cond) { break; } \
    if(wheelhouse_ingress_now_ms() > deadline_) { StateCheck(cond); break; } \
    sleep_ms(20); \
  } \
} while(0)

internal RD_PanelTree
state_panels(Arena *arena, CFG_Node *workspace)
{
  return uishell_workspace_mount_from_owner_cfg(arena, rd_window_from_cfg(workspace), workspace).panel_tree;
}

// The weight of `panel` of its owner's live arrangement.
internal F32
state_weight(RD_PanelAddress panel)
{
  return rd_arrangement_panel_from_id(rd_arrangement_live(panel.owner), panel.id)->weight;
}

internal String8
state_write(String8 dir, char *name)
{
  Temp scratch = scratch_begin(0, 0);
  U64 gen = cfg_change_gen();
  String8 text = uishell_logical_state_text(scratch.arena);
  // Writing the state down must not change it.
  StateCheck(cfg_change_gen() == gen);
  String8 path = push_str8f(scratch.arena, "%S/%s", dir, name);
  StateCheck(write_data_to_file_path(path, text));
  scratch_end(scratch);
  return text;
}

// Each workspace's Workspace ID, one "name id" line each: subject workspaces
// named by subject, local ones by label, the window's own layout as such.
// IDs are not in the logical state, so the restart check compares these.
internal String8List
state_workspace_ids(Arena *arena)
{
  String8List result = {0};
  CFG_NodePtrList windows = cfg_node_top_level_list_from_string(arena, str8_lit("window"));
  for(CFG_NodePtrNode *n = windows.first; n; n = n->next)
  {
    CFG_Node *window = n->v;
    // The window's own Window ID is kept the same way.
    String8 window_id = cfg_node_child_from_string(window, str8_lit("window_id"))->first->string;
    UIShell_WindowId parsed_window_id = {0};
    StateCheck(uishell_workspace_id_from_string(window_id, &parsed_window_id) && (parsed_window_id.v[6] >> 4) == 7);
    str8_list_pushf(arena, &result, "(window ID) %S", window_id);
    if(cfg_node_child_from_string(window, str8_lit("workspace_id")) != &cfg_nil_node)
    { str8_list_pushf(arena, &result, "(window) %S", cfg_node_child_from_string(window, str8_lit("workspace_id"))->first->string); }
    for(CFG_Node *c = window->first; c != &cfg_nil_node; c = c->next)
    {
      if(!str8_match(c->string, str8_lit("workspace"), 0) && !str8_match(c->string, str8_lit("detached_workspace"), 0)) { continue; }
      String8 name = uishell_workspace_cfg_has_subject(c) ?
        push_str8f(arena, "%S/%S", cfg_node_child_from_string(c, str8_lit("sidebar_entity_kind"))->first->string,
                   cfg_node_child_from_string(c, str8_lit("sidebar_entity_id"))->first->string) :
        rd_label_from_cfg(c);
      String8 id = cfg_node_child_from_string(c, str8_lit("workspace_id"))->first->string;
      UIShell_WorkspaceId parsed = {0};
      // Every saved workspace has a UUIDv7, and no two share one.
      StateCheck(uishell_workspace_id_from_string(id, &parsed) && (parsed.v[6] >> 4) == 7 && (parsed.v[8] >> 6) == 2);
      for(String8Node *seen = result.first; seen; seen = seen->next)
      { StateCheck(str8_find_needle(seen->string, 0, id, 0) == seen->string.size); }
      str8_list_pushf(arena, &result, "%S %S", name, id);
    }
  }
  return result;
}

// Whether a saved file holds a workspace's panel tree: since #309 the core's
// workspace records hold arrangements, and the presentation file only this
// device's part of them.
internal B32
state_saves_panel_tree(String8 text)
{
  for(U64 start = 0; start < text.size;)
  {
    U64 end = str8_find_needle(text, start, str8_lit("\n"), 0);
    String8 line = str8_skip_chop_whitespace(str8_substr(text, r1u64(start, end)));
    if(str8_match(str8_prefix(line, 7), str8_lit("panels:"), 0)) { return 1; }
    start = end+1;
  }
  return 0;
}

// The window's workspaces as the logical state shows them.
internal String8
state_workspaces_text(Arena *arena)
{
  String8 text = uishell_logical_state_text(arena);
  U64 start = str8_find_needle(text, 0, str8_lit("\n  workspaces\n"), 0);
  U64 end = str8_find_needle(text, start, str8_lit("\n  sidebar\n"), 0);
  return str8_substr(text, r1u64(start, end));
}

internal CFG_Node *
state_workspace_labelled(CFG_Node *window, String8 label)
{
  for(CFG_Node *c = window->first; c != &cfg_nil_node; c = c->next)
  {
    if(str8_match(c->string, str8_lit("workspace"), 0) && str8_match(rd_label_from_cfg(c), label, 0)) { return c; }
  }
  return &cfg_nil_node;
}

// A panel's weight as a share of its siblings' total.
internal F64
state_doc_share(WheelhouseArrangementDoc const *doc, U64 index)
{
  F64 total = 0;
  U64 up = doc->panels[index].parent;
  for(U64 i = 0; i < doc->panel_count; i++) { if(doc->panels[i].parent == up) { total += doc->panels[i].weight; } }
  return total > 0 ? doc->panels[index].weight/total : 0;
}

// Every workspace of the window is committed, and its panel tree is the
// document the core keeps: the same panels, weights, tabs by slot key and
// Selected Views, at the generation the window last saw. The core owns it
// once a commit changed its structure; one that changed only weights or
// selections leaves it following the provider (ADR 0013).
// Whether two documents are the same: the same panels, in order, with the
// same parents, tabs and Selected Views; weights as shares of their siblings'
// (the core's are relative: a layout's 3 and 2 are this device's 0.6 and
// 0.4) within rounding, roots' not at all.
internal B32
state_same_doc(WheelhouseArrangementDoc const *a, WheelhouseArrangementDoc const *b)
{
  B32 same = a->panel_count == b->panel_count;
  for(U64 i = 0; same && i < a->panel_count; i++)
  {
    WheelhouseDocPanel const *p = &a->panels[i], *q = &b->panels[i];
    B32 root = p->parent == WHEELHOUSE_NONE;
    same = (str8_match(uishell_sidebar_string(p->id), uishell_sidebar_string(q->id), 0) && p->parent == q->parent && p->kind == q->kind &&
            (p->kind != WHEELHOUSE_PANEL_SPLIT || p->axis == q->axis) &&
            (root || abs_f32((F32)(state_doc_share(a, i)-state_doc_share(b, i))) < 1e-6f) &&
            p->tab_count == q->tab_count && p->selected == q->selected);
    for(U64 t = 0; same && t < p->tab_count; t++) { same = str8_match(uishell_sidebar_string(p->tabs[t]), uishell_sidebar_string(q->tabs[t]), 0); }
  }
  // And the same View Docks: hosts, roots and the slots away from them.
  same = same && a->dock_count == b->dock_count;
  for(U64 d = 0; same && d < a->dock_count; d++)
  {
    WheelhouseViewDock const *x = &a->docks[d], *y = &b->docks[d];
    same = str8_match(uishell_sidebar_string(x->host), uishell_sidebar_string(y->host), 0) && x->root == y->root && x->away_count == y->away_count;
    for(U64 i = 0; same && i < x->away_count; i++) { same = str8_match(uishell_sidebar_string(x->away[i]), uishell_sidebar_string(y->away[i]), 0); }
  }
  return same;
}

internal void
state_check_committed(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_SidebarState *state = ws->sidebar;
  CFG_NodePtrList owners = uishell_store_owners(scratch.arena, cfg_node_from_id(ws->cfg_id));
  StateCheck(owners.count != 0);
  for(CFG_NodePtrNode *n = owners.first; n; n = n->next)
  {
    CFG_Node *owner = n->v;
    UIShell_StoreDoc doc = uishell_store_doc(scratch.arena, rd_arrangement_live(uishell_store_owner(owner)));
    WheelhouseWorkspaceArrangement *stored = wheelhouse_arrangement_get(state->core, uishell_sidebar_workspace(uishell_workspace_id_from_cfg(owner)), 0);
    WheelhouseArrangementDoc ours = uishell_store_doc_out(&doc);
    B32 same = stored && state_same_doc(&stored->doc, &ours) &&
      str8_match(uishell_store_setting(owner, str8_lit("arrangement_generation")), push_str8f(scratch.arena, "%I64u", stored->generation), 0);
    for(U64 i = 0; same && stored && i < stored->note_count; i++) { same = stored->notes[i].kind != WHEELHOUSE_NOTE_GONE; }
    if(!same) { fprintf(stderr, "Workspace %.*s is not the arrangement the core keeps\n", str8_varg(rd_label_from_cfg(owner))); state_failures++; }
    wheelhouse_arrangement_free(stored);
  }
  scratch_end(scratch);
}

// The window's sidebar is the document the core keeps: the same panels,
// tabs by section key, Selected Views and weights, at the generation the
// window last saw; and, when `committed`, the window committed it.
internal void
state_check_sidebar(RD_WindowState *ws, B32 committed)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_SidebarState *state = ws->sidebar;
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  UIShell_SidebarDoc doc = uishell_sidebar_store_doc(scratch.arena, state, window);
  WheelhouseSidebarArrangement *stored = wheelhouse_sidebar_arrangement_get(state->core, 0);
  WheelhouseSidebarDoc ours = uishell_sidebar_store_core_doc(&doc);
  B32 same = stored && (stored->owned || !committed) && state_same_doc(&stored->doc.dock, &ours.dock) &&
    str8_match(uishell_store_setting(window, str8_lit("sidebar_generation")), push_str8f(scratch.arena, "%I64u", stored->generation), 0);
  if(!same) { fprintf(stderr, "The sidebar is not the arrangement the core keeps\n"); state_failures++; }
  wheelhouse_sidebar_arrangement_free(stored);
  scratch_end(scratch);
}

#define state_check_sidebar_committed(ws) state_check_sidebar((ws), 1)

// Whether the window's docked sidebar has a leaf with no tabs.
internal B32
state_sidebar_has_empty_leaf(CFG_Node *window)
{
  RD_Arrangement *sidebar = rd_arrangement_live(rd_panel_owner_from_host(RD_PanelOwnerKind_Sidebar, window));
  B32 empty = 0;
  for(RD_ArrangementPanel *p = sidebar->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(sidebar->root, p))
  { empty |= p != sidebar->root && p->first == &rd_nil_arrangement_panel && p->tab_count == 0; }
  return empty;
}

// The View of Slot `key` in `workspace`, by its address, or nil.
internal CFG_Node *
state_slot_view(CFG_Node *workspace, String8 key)
{
  return rd_cfg_from_view(uishell_store_slot_view(workspace, key, RD_ViewInstance_Current));
}

// The previous instance kept beside Slot `key`'s View, by its address, or nil.
internal CFG_Node *
state_previous_view(CFG_Node *workspace, String8 key)
{
  return rd_cfg_from_view(uishell_store_slot_view(workspace, key, RD_ViewInstance_Previous));
}

// Slot `key`'s plan for what `view` applied: its state, and whether it
// reports a previous instance.
internal uint32_t
state_slot_plan(UIShell_SidebarState *state, CFG_Node *workspace, String8 key, CFG_Node *view, B32 *has_previous)
{
  WheelhouseSlotContent *plan = wheelhouse_slot_plan(state->core, uishell_sidebar_workspace(uishell_workspace_id_from_cfg(workspace)),
    uishell_sidebar_text(key), uishell_sidebar_text(uishell_store_setting(view, str8_lit("applied"))), 0);
  uint32_t result = plan ? plan->state : WHEELHOUSE_CONTENT_UNAVAILABLE;
  if(has_previous) { *has_previous = plan && plan->has_previous; }
  wheelhouse_slot_plan_free(plan);
  return result;
}

// The first notice of `view` offering `action`, if any.
internal B32
state_offers(CFG_Node *view, UIShell_SlotAction action)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_SlotNotice notices[8];
  U64 count = uishell_store_notices(scratch.arena, view, notices, ArrayCount(notices));
  B32 found = 0;
  for(U64 i = 0; i < count && !found; i++) { found = notices[i].actions[0] == action || notices[i].actions[1] == action; }
  scratch_end(scratch);
  return found;
}

// The sidebar's arrangement as the logical state shows it.
internal String8
state_sidebar_text(Arena *arena)
{
  String8 text = uishell_logical_state_text(arena);
  U64 start = str8_find_needle(text, 0, str8_lit("\n  sidebar arrangement\n"), 0);
  U64 end = str8_find_needle(text, start, str8_lit("\npresentation\n"), 0);
  return str8_substr(text, r1u64(start, end));
}

// A terminal View's first build (WH_VIEW_UI_FUNCTION_DEF(terminal)),
// headless: a terminal whose Target Resolution names a session re-attaches
// to it, which needs a Cleat daemon, so the attach is recorded instead; any
// other launches in an in-process Cleat session. Released runtimes are
// counted.
global U32 state_runtimes_released;
global U8 state_attached_buffer[64];
global String8 state_attached;

internal void
state_terminal_release(void *data)
{
  state_runtimes_released++;
  uishell_terminal_runtime_release(data);
}

// Runs `command` in this process, in the View's terminal.
internal void
state_terminal_start(UIShell_TerminalViewState *tv, String8 command)
{
  cleat_session_desc sd = {.cols = 80, .rows = 24, .cell_width_px = 8, .cell_height_px = 16,
    .vt_engine = CLEAT_PROVIDER_VT_GHOSTTY, .command = command.str, .command_len = command.size};
  UIShell_CleatAttachment *attachment = uishell_cleat_session_start((UIShell_CleatRoute){.in_process = 1}, sd);
  tv->shared = attachment ? uishell_cleat_view_acquire(attachment, 80, 24, 8, 16) : 0;
}

internal UIShell_TerminalViewState *
state_terminal(CFG_Node *view)
{
  Temp scratch = scratch_begin(0, 0);
  WH_Renderer *renderer = wh_renderer_from_name(view->string);
  RD_ViewState *vs = rd_view_state_from_view(rd_view_address_from_cfg(view));
  UIShell_TerminalViewState *tv = rd_view_user_data(vs, renderer->state_size);
  if(!tv->initialized)
  {
    WH_ViewContext ctx = wh_view_context_from_view(scratch.arena, rd_view_address_from_cfg(view), renderer, tv, r2f32p(0, 0, 640, 384));
    tv->initialized = 1;
    vs->release_user_data = state_terminal_release;
    if(ctx.resolution.session.size != 0)
    {
      tv->daemon_backend = 1;
      state_attached = str8(state_attached_buffer, Min(ctx.resolution.session.size, sizeof(state_attached_buffer)));
      MemoryCopy(state_attached_buffer, ctx.resolution.session.str, state_attached.size);
    }
    else
    {
      state_terminal_start(tv, str8_lit("/bin/sh -c 'sleep 60'"));
    }
  }
  scratch_end(scratch);
  return tv;
}

// Whether a launched terminal's session is running in-process.
internal B32
state_terminal_running(UIShell_TerminalViewState *tv)
{
  cleat_str hosting = {0};
  return uishell_terminal_session(tv) != 0 && cleat_session_hosting(uishell_terminal_session(tv), &hosting) &&
    str8_match(str8((U8 *)hosting.ptr, hosting.len), str8_lit("in_process"), 0);
}

internal B32
state_has_view_state(RD_ViewAddress view)
{
  for(U64 slot = 0; slot < rd_state->view_state_slots_count; slot++)
  {
    for(RD_ViewState *vs = rd_state->view_state_slots[slot].first; vs; vs = vs->hash_next)
    { if(rd_view_address_match(vs->view, view)) { return 1; } }
  }
  return 0;
}

// Opens session coder's workspace from its row, kept or not.
internal CFG_Node *
state_open_coder(RD_WindowState *ws)
{
  UIShell_SidebarNode node = {0};
  StateCheck(state_find(ws->sidebar, str8_lit("session"), str8_lit(StateCoder), &node) && node.openable);
  state_click(ws, uishell_sidebar_activate_intent(node));
  CFG_Node *workspace = cfg_node_from_id(ws->root_controlled_split_selected_workspace_id);
  StateCheck(str8_match(workspace->string, str8_lit("workspace"), 0) &&
             str8_match(cfg_node_child_from_string(workspace, str8_lit("sidebar_entity_id"))->first->string, str8_lit(StateCoder), 0));
  return workspace;
}

//- View Presentation State across a fresh-process restart
//
// --state_phase:views_save gives two Views Presentation State through the
// View font size commands: a workspace's View and a keep-previous Slot's
// previous instance.
// It writes each View's address with what it set (views.txt) and quits.
// --state_phase:views_restart is the next launch, a fresh process: each
// address finds a View of the same kind again, where it was, with what was
// set.

internal String8
state_view_hex(Arena *arena, RD_ViewAddress view)
{
  String8 bytes = str8_struct(&view);
  String8List parts = {0};
  for(U64 i = 0; i < bytes.size; i++) { str8_list_pushf(arena, &parts, "%02x", (U32)bytes.str[i]); }
  return str8_list_join(arena, &parts, 0);
}

internal RD_ViewAddress
state_view_from_hex(String8 hex)
{
  RD_ViewAddress view = {0};
  U8 *bytes = (U8 *)&view;
  for(U64 i = 0; i < sizeof(view) && 2*i+1 < hex.size; i++) { bytes[i] = (U8)u64_from_str8(str8_substr(hex, r1u64(2*i, 2*i+2)), 16); }
  return view;
}

// Where `view` is: "workspace" or "previous" (a Slot's previous instance).
internal String8
state_view_place(CFG_Node *view)
{
  if(uishell_store_previous_of(view).size) { return str8_lit("previous"); }
  return str8_lit("workspace");
}

// --state_phase:follow has a View follow a table of harbours, which no
// message is about: what is selected changes it in place, a restart brings
// the two back, and it keeps its item when the table closes.

internal U64
state_tab_count(CFG_Node *workspace)
{
  U64 count = 0;
  RD_Arrangement *a = rd_arrangement_live(uishell_store_owner(workspace));
  for(RD_ArrangementPanel *p = a->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(a->root, p))
  { for(RD_ArrangementTab *t = p->first_tab; t; t = t->next) { count += 1; } }
  return count;
}

internal B32
state_shows(CFG_Node *workspace, String8 key, char *text)
{
  String8 markdown = uishell_store_setting(state_slot_view(workspace, key), str8_lit("markdown"));
  return str8_find_needle(markdown, 0, str8_cstring(text), 0) < markdown.size;
}

internal void
state_press(RD_WindowState *ws, Vec2F32 at)
{
  wm_stub_focused = 1;
  wm_stub_mouse = at;
  state_window_frame(ws);
  UI_EventKind kinds[] = {UI_EventKind_Press, UI_EventKind_Release};
  for EachElement(i, kinds)
  {
    ui_event_list_push(rd_frame_arena(), &ws->ui_events, &(UI_Event){.kind = kinds[i], .key = WM_Key_LeftMouseButton, .pos = at});
    state_window_frame(ws);
    MemoryZeroStruct(&ws->ui_events);
  }
  wm_stub_focused = 0;
  wm_stub_mouse = v2f32(0, 0);
}

// The first box drawn with `label`, or nil.
internal UI_Box *
state_box_labelled(RD_WindowState *ws, String8 label)
{
  ui_select_state(ws->ui);
  UI_Box *root = ui_root_from_state(ws->ui);
  for(UI_Box *box = root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, root).next)
  { if(str8_match(ui_box_display_string(box), label, 0)) { return box; } }
  return &ui_nil_box;
}

// Shows beside `view` what is chosen in it: the key of what shows it, the
// newest of its workspace's own.
internal String8
state_follow_beside(Arena *arena, RD_WindowState *ws, RD_ViewAddress view)
{
  uishell_cmd("follow_selection", .window = ws->cfg_id, .view = view);
  state_window_frame(ws);
  CFG_Node *workspace = uishell_follow_slot(view).owner;
  String8 newest = str8_zero();
  for(U64 i = 0; i < 16; i += 1)
  {
    String8 key = push_str8f(arena, "u:%I64u", i);
    if(state_slot_view(workspace, key) != &cfg_nil_node) { newest = key; }
  }
  return newest;
}

internal void
state_follow_phase(CmdLine *cmdline, UI_Theme *theme)
{
  Temp scratch = scratch_begin(0, 0);
  state_pump();
  RD_WindowState *ws = state_open_window(theme);
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  String8 socket = push_str8f(scratch.arena, "%S/flotilla.sock", str8_chop_last_slash(cmd_line_string(cmdline, str8_lit("andamento_socket"))));
  setenv("FLOTILLA_DAEMON_SOCKET", (char *)socket.str, 1);
  pid_t daemon = state_flotillad_start(cmd_line_string(cmdline, str8_lit("fake_flotillad")), socket);

  // The table is read as its View draws.
  rd_state->headless_views = 0;
  // A table's link percent-encodes its socket's path.
  U8 slash = '/';
  String8List socket_parts = str8_split(scratch.arena, str8_skip(socket, 1), &slash, 1, 0);
  str8_list_push_front(scratch.arena, &socket_parts, str8_zero());
  StringJoin percent = {.sep = str8_lit("%2F")};
  CFG_Node *workspace = uishell_new_workspace_in(window, str8_lit("Harbours"), str8_zero(), str8_zero());
  RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, uishell_store_owner(workspace));
  RD_PanelAddress first = rd_fixture_leaf(uishell_store_owner(workspace));
  RD_ViewAddress table = rd_new_view_tab(a, first.id, str8_lit("table"),
                                         push_str8f(scratch.arena, "http+unix://%S/tables/harbours?namespace=flotilla", str8_list_join(scratch.arena, &socket_parts, &percent)));
  rd_arrangement_set(a);
  state_window_frame(ws);
  state_window_frame(ws);
  table = rd_arrangement_panel_from_id(rd_arrangement_live(uishell_store_owner(workspace)), first.id)->last_tab->view;
  String8 list_key = push_str8_copy(scratch.arena, uishell_store_setting(rd_cfg_from_view(table), str8_lit("slot")));
  StateCheck(list_key.size != 0);
  uishell_cmd("follow_selection", .window = window->id, .view = table);
  state_window_frame(ws);
  UIShell_FollowSlot slot = uishell_follow_slot(table);
  RD_ViewAddress follower = uishell_follow_follower(&slot);
  StateCheck(!rd_view_address_is_nil(follower));
  String8 key = push_str8_copy(scratch.arena, uishell_store_setting(rd_cfg_from_view(follower), str8_lit("slot")));
  U64 tabs = state_tab_count(workspace);

#define FollowWaitFor(cond) StateWaitFor(ws, (state_window_frame(ws), (cond)))
  FollowWaitFor(((UIShell_TableState *)rd_view_state_from_view(table)->user_data)->table != 0);
  UIShell_TableState *list = rd_view_state_from_view(table)->user_data;
  wheelhouse_table_select(list->table, uishell_sidebar_text(str8_lit("harbour:leith")));
  FollowWaitFor(state_shows(workspace, key, "Deep water"));
  StateCheck(str8_match(rd_view_label_from_cfg(state_slot_view(workspace, key)), str8_lit("Leith"), 0));
  // Another row changes it in place.
  wheelhouse_table_select(list->table, uishell_sidebar_text(str8_lit("harbour:troon")));
  FollowWaitFor(state_shows(workspace, key, "Tidal"));
  StateCheck(state_tab_count(workspace) == tabs && !state_shows(workspace, key, "Deep water"));
  state_check_committed(ws);

  // Where the two don't fit, choosing puts the item in the list's place.
  {
    UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, workspace);
    RD_PanelNode *left = mount.panel_tree.root->first, *right = left->next;
    F32 both = left->pct_of_parent + right->pct_of_parent;
    uishell_follow_make_room(scratch.arena, &mount, r2f32p(0, 0, 4000, 800));
    StateCheck(left->pct_of_parent > 0 && right->pct_of_parent > 0);
    uishell_follow_make_room(scratch.arena, &mount, r2f32p(0, 0, 200, 800));
    StateCheck(left->pct_of_parent == both && right->pct_of_parent == 0);
    uishell_follow_clicked(table);
    mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, workspace);
    left = mount.panel_tree.root->first; right = left->next;
    uishell_follow_make_room(scratch.arena, &mount, r2f32p(0, 0, 200, 800));
    StateCheck(left->pct_of_parent == 0 && right->pct_of_parent == both);
  }

  // Beside another panel, where one of the two has the room of both (#5390):
  // a boundary dragged stays where it was let go, the same one shows until
  // then however wide it gets, and with room for both again they share it as
  // they did. The arrangement is set directly and put back before a frame.
  {
    RD_PanelOwner owner = uishell_store_owner(workspace);
    RD_Arrangement *original = rd_arrangement_from_panel_owner(scratch.arena, owner);
    Rng2F32 wide = r2f32p(0, 0, 40000, 800), narrow = r2f32p(0, 0, 400, 800);
    // The pair needs 56 ems: the drag that widens it here gives it those.
    Rng2F32 nearly = r2f32p(0, 0, 1.6f*UISHELL_FOLLOW_LEAST_EM*ui_top_font_size(), 800);
    StateCheck(original->root->child_count == 3);
    struct { B32 entered, beside_first, equalize; Rng2F32 area; F32 delta; } drags[] =
    {
      {0, 0, 0, narrow, 0.2f}, {0, 0, 0, narrow, -0.4f}, {1, 0, 0, narrow, 0.2f}, {1, 0, 0, narrow, -0.4f},
      {0, 1, 0, narrow, 0.2f}, {1, 1, 0, narrow, -0.2f}, {0, 0, 0, nearly, 0.3f}, {1, 1, 0, nearly, -0.3f},
      {0, 0, 1, narrow, 0},
    };
    for EachElement(i, drags)
    {
      RD_Arrangement *three = rd_arrangement_copy(scratch.arena, original);
      RD_PanelID list_id = three->root->first->id, follower_id = three->root->first->next->id, beside_id = three->root->last->id;
      if(drags[i].beside_first) { rd_arrangement_reorder(three, beside_id, 0); }
      rd_arrangement_panel_from_id(three, list_id)->weight = 0.2f;
      rd_arrangement_panel_from_id(three, follower_id)->weight = 0.3f;
      rd_arrangement_panel_from_id(three, beside_id)->weight = 0.5f;
      rd_arrangement_set(three);
      wheelhouse_selection_enter(slot.sidebar->core, slot.workspace, uishell_sidebar_text(list_key), drags[i].entered);
      RD_PanelID shown_id = drags[i].entered ? follower_id : list_id, hidden_id = drags[i].entered ? list_id : follower_id;
      RD_PanelID min_id = drags[i].beside_first ? beside_id : shown_id, max_id = drags[i].beside_first ? shown_id : beside_id;
      F32 expected = 0.5f + (drags[i].beside_first ? -drags[i].delta : drags[i].delta);

#define FollowMount(area) (mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, workspace), \
  rd_boundary_resize_show(scratch.arena, &mount), uishell_follow_make_room(scratch.arena, &mount, (area)))
#define FollowShare(panel) (rd_panel_node_from_id(mount.panel_tree.root, (panel))->pct_of_parent)
      UIShell_WorkspaceMount mount = {0};
      FollowMount(drags[i].area);
      StateCheck(FollowShare(shown_id) == 0.5f && FollowShare(hidden_id) == 0);
      RD_PanelNode *min = rd_panel_node_from_id(mount.panel_tree.root, min_id);
      RD_PanelNode *max = rd_panel_node_boundary_partner(mount.panel_tree.root, min);
      StateCheck(max->address.id == max_id);
      if(drags[i].equalize)
      {
        rd_boundary_equalize(&mount, min);
        FollowMount(drags[i].area);
      }
      else
      {
        rd_boundary_resize_begin(ui_key_from_string(ui_key_zero(), str8_lit("state_behaviour_follow_drag")), &mount, min, max);
        rd_state->frame_index += 1;
        rd_boundary_resize_move(drags[i].delta, 0.05f, 1);
        FollowMount(drags[i].area);
        StateCheck(abs_f32(FollowShare(shown_id) - expected) < 0.0001f && FollowShare(hidden_id) == 0);
        rd_boundary_resize_commit();
        FollowMount(drags[i].area);
      }
      StateCheck(abs_f32(FollowShare(list_id) + FollowShare(follower_id) - expected) < 0.0001f);
      StateCheck(abs_f32(FollowShare(beside_id) - (1.f - expected)) < 0.0001f);
      B32 fits = dim_2f32(drags[i].area).x*expected >= UISHELL_FOLLOW_LEAST_EM*ui_top_font_size();
      StateCheck(fits == (drags[i].area.x1 == nearly.x1) && (FollowShare(hidden_id) > 0) == fits);
      FollowMount(wide);
      StateCheck(abs_f32(FollowShare(list_id) - 0.4f*expected) < 0.0001f && abs_f32(FollowShare(follower_id) - 0.6f*expected) < 0.0001f);
    }
    // Both show until a drag that leaves room for one is let go.
    {
      RD_Arrangement *three = rd_arrangement_copy(scratch.arena, original);
      RD_PanelID list_id = three->root->first->id, follower_id = three->root->first->next->id;
      three->root->first->weight = 0.2f;
      three->root->first->next->weight = 0.3f;
      three->root->last->weight = 0.5f;
      rd_arrangement_set(three);
      wheelhouse_selection_enter(slot.sidebar->core, slot.workspace, uishell_sidebar_text(list_key), 0);
      Rng2F32 area = r2f32p(0, 0, 2.4f*UISHELL_FOLLOW_LEAST_EM*ui_top_font_size(), 800);
      UIShell_WorkspaceMount mount = {0};
      FollowMount(area);
      RD_PanelNode *min = rd_panel_node_from_id(mount.panel_tree.root, follower_id);
      rd_boundary_resize_begin(ui_key_from_string(ui_key_zero(), str8_lit("state_behaviour_follow_drag")), &mount, min, min->next);
      rd_state->frame_index += 1;
      rd_boundary_resize_move(-0.2f, 0.05f, 1);
      FollowMount(area);
      StateCheck(abs_f32(FollowShare(list_id) - 0.2f) < 0.0001f && abs_f32(FollowShare(follower_id) - 0.1f) < 0.0001f);
      rd_boundary_resize_commit();
      FollowMount(area);
      StateCheck(abs_f32(FollowShare(list_id) - 0.3f) < 0.0001f && FollowShare(follower_id) == 0);
    }
    rd_arrangement_set(original);
  }

  // A restart brings both back, at the row that was selected.
  ws = state_restart(ws, theme, str8_zero());
  window = cfg_node_from_id(ws->cfg_id);
  workspace = state_workspace_labelled(window, str8_lit("Harbours"));
  uishell_cmd("select_workspace", .window = window->id, .cfg = workspace->id);
  FollowWaitFor(state_shows(workspace, key, "Tidal"));
  StateCheck(state_tab_count(workspace) == tabs);

  // Two panels beside a View that is no table show the cell pressed in it.
  CFG_Node *cells = uishell_new_workspace_in(window, str8_lit("Cells"), str8_zero(), str8_zero());
  a = rd_arrangement_from_panel_owner(scratch.arena, uishell_store_owner(cells));
  RD_ViewAddress grid = rd_new_view_tab(a, rd_fixture_leaf(uishell_store_owner(cells)).id, str8_lit("scroll_region_fixture"), str8_zero());
  rd_arrangement_set(a);
  state_window_frame(ws);
  state_window_frame(ws);
  grid = rd_arrangement_panel_from_id(rd_arrangement_live(uishell_store_owner(cells)), rd_fixture_leaf(uishell_store_owner(cells)).id)->last_tab->view;
  String8 beside[] = {state_follow_beside(scratch.arena, ws, grid), state_follow_beside(scratch.arena, ws, grid)};
  state_window_frame(ws);
  String8 cell = str8_lit("Column 1 / Row 2");
  state_press(ws, center_2f32(state_box_labelled(ws, cell)->rect));
  for EachElement(i, beside)
  {
    FollowWaitFor(state_shows(cells, beside[i], "Column 1 / Row 2"));
    StateCheck(str8_match(rd_view_label_from_cfg(state_slot_view(cells, beside[i])), cell, 0));
  }
  state_check_committed(ws);

  // A harbour's berths, and the berth chosen of them: the second View is
  // narrowed by what the first sets, and sets what the third shows.
  CFG_Node *docks = uishell_new_workspace_in(window, str8_lit("Docks"), str8_zero(), str8_zero());
  RD_PanelOwner docks_owner = uishell_store_owner(docks);
  RD_PanelID leaf = rd_fixture_leaf(docks_owner).id;
  String8 tables = push_str8f(scratch.arena, "http+unix://%S/tables", str8_list_join(scratch.arena, &socket_parts, &percent));
  a = rd_arrangement_from_panel_owner(scratch.arena, docks_owner);
  rd_new_view_tab(a, leaf, str8_lit("table"), push_str8f(scratch.arena, "%S/harbours?namespace=flotilla", tables));
  rd_arrangement_set(a);
  state_window_frame(ws);
  state_window_frame(ws);
  RD_ViewAddress harbours = rd_arrangement_panel_from_id(rd_arrangement_live(docks_owner), leaf)->last_tab->view;
  state_follow_beside(scratch.arena, ws, harbours);
  a = rd_arrangement_from_panel_owner(scratch.arena, docks_owner);
  RD_PanelID below = rd_arrangement_split(a, leaf, Dir2_Down);
  rd_new_view_tab(a, below, str8_lit("table"), push_str8f(scratch.arena, "%S/berths?namespace=flotilla&scope=harbour+==+bind.selection", tables));
  rd_arrangement_set(a);
  state_window_frame(ws);
  state_window_frame(ws);
  RD_ViewAddress berths = rd_arrangement_panel_from_id(rd_arrangement_live(docks_owner), below)->last_tab->view;
  String8 berth = state_follow_beside(scratch.arena, ws, berths);
#define StateRows(view, count) FollowWaitFor((total = max_U64, wheelhouse_table_lines(uishell_table_from_view(view), 0, 0, 0, &total), total == (count)))
  U64 total = 0;
  StateRows(harbours, 2);
  StateRows(berths, 3);
  wheelhouse_table_select(uishell_table_from_view(harbours), uishell_sidebar_text(str8_lit("harbour:leith")));
  StateRows(berths, 2);
  wheelhouse_table_select(uishell_table_from_view(berths), uishell_sidebar_text(str8_lit("berth:2")));
  FollowWaitFor(state_shows(docks, berth, "The long one"));
  // Another harbour chosen changes the berths listed, and not the one chosen.
  wheelhouse_table_select(uishell_table_from_view(harbours), uishell_sidebar_text(str8_lit("harbour:troon")));
  StateRows(berths, 1);
  StateCheck(state_shows(docks, berth, "The long one"));
  state_check_committed(ws);
  uishell_cmd("select_workspace", .window = window->id, .cfg = workspace->id);
  state_window_frame(ws);

  // Its list closed, it keeps the item and follows nothing.
  table = rd_view_address_from_cfg(state_slot_view(workspace, list_key));
  uishell_cmd("close_tab", .window = window->id, .panel = rd_panel_from_view(table), .tab = table);
  state_window_frame(ws);
  state_window_frame(ws);
  UIShell_FollowSlot closed = uishell_follow_slot(rd_view_address_from_cfg(state_slot_view(workspace, key)));
  WheelhouseFollowed followed = {0};
  StateCheck(uishell_follow_read(&closed, &followed) && followed.state == WHEELHOUSE_FOLLOW_CLOSED);
  StateCheck(state_shows(workspace, key, "Tidal"));
  state_check_committed(ws);

  state_flotillad_stop(daemon);
  state_quit(ws);
  scratch_end(scratch);
  fprintf(stderr, "State behaviour (a panel that follows a selection): %u failures\n", state_failures);
  abort_self(state_failures ? 1 : 0);
}

// --state_phase:inbox has a subscription whose daemon says what waits on the
// person reading: the sidebar's summary of it, and the workspace it opens.

internal U64
state_workspace_count(CFG_Node *window)
{
  U64 count = 0;
  for(CFG_Node *n = window->first; n != &cfg_nil_node; n = n->next) { count += str8_match(n->string, str8_lit("workspace"), 0); }
  return count;
}

// A window frame that `event` comes in.
internal void
state_event(RD_WindowState *ws, UI_Event event)
{
  UI_EventNode node = {.v = event};
  ws->ui_events = (UI_EventList){&node, &node, 1};
  state_window_frame(ws);
  ws->ui_events = (UI_EventList){0};
  state_window_frame(ws);
}

internal void
state_type(RD_WindowState *ws, char *text)
{
  state_event(ws, (UI_Event){.kind = UI_EventKind_Text, .string = str8_cstring(text)});
}

internal void
state_enter_key(RD_WindowState *ws)
{
  state_event(ws, (UI_Event){.kind = UI_EventKind_Press, .slot = UI_EventActionSlot_Accept, .key = WM_Key_Return});
}

// The inbox of the crew member `role`, open and read, and the View beside it.
internal UIShell_TableState *
state_inbox_of(RD_WindowState *ws, char *role, UIShell_FollowState **beside)
{
  Temp scratch = scratch_begin(0, 0);
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  String8 address = push_str8f(scratch.arena, "project:fleet/convoy:c1%%231/role:%s", role), name = push_str8f(scratch.arena, "Inbox of %s", role);
  uishell_template_open(window, str8_lit("inbox-of"), address, name, str8_zero());
  RD_ViewAddress opened = rd_view_address_from_cfg(state_slot_view(state_workspace_labelled(window, name), str8_lit("t:list")));
  StateCheck(rd_panel_presentation(rd_panel_from_view(opened)).focused);
  state_window_frame(ws);
  RD_ViewAddress list = rd_view_address_from_cfg(state_slot_view(state_workspace_labelled(window, name), str8_lit("t:list")));
  UIShell_FollowSlot slot = uishell_follow_slot(list);
  *beside = uishell_follow_state(uishell_follow_follower(&slot));
  UIShell_TableState *shown = rd_view_state_from_view(list)->user_data;
  FollowWaitFor((rd_state->frame_index += 1, shown->table != 0 && wheelhouse_table_list_empty(shown->table).len != 0));
  scratch_end(scratch);
  return shown;
}

internal String8
state_written(UIShell_FollowState *beside)
{
  return beside->message.box_cap ? uishell_text_box_text(&beside->message.boxes[0]) : str8_zero();
}

// The inbox section's rows as the window draws them, as a client of the
// Placement Tree reads them, a name each and a space after it.
internal String8
state_inbox_rows(Arena *arena, RD_WindowState *ws, Rng2F32 *first)
{
  uishell_placement_annotating = 1;
  state_window_frame(ws);
  uishell_placement_annotating = 0;
  UI_AnnotatedNodeArray walked = ui_annotated_nodes_from_root(arena, ui_root_from_state(ws->ui));
  String8List names = {0};
  for(U64 i = 0; i < walked.count; i++)
  {
    WheelhouseIngressPlacementNode *node = (WheelhouseIngressPlacementNode *)walked.v[i].annotation->user;
    if(walked.v[i].annotation->kind != WHEELHOUSE_PLACEMENT_ROW || !str8_match(str8((U8 *)node->id.view.key.data, node->id.view.key.len), str8_lit("inbox"), 0)) { continue; }
    if(!names.node_count && first) { *first = walked.v[i].rect; }
    str8_list_pushf(arena, &names, "%.*s;", (int)node->name.len, node->name.data);
  }
  return str8_list_join(arena, &names, 0);
}

// Scrolls what is at `at` by `down` pixels, at once.
internal void
state_scroll(RD_WindowState *ws, Vec2F32 at, F32 down)
{
  // rd_frame sets the rate, and here only its windows are run.
  F32 rate = rd_state->scrolling_animation_rate;
  rd_state->scrolling_animation_rate = 1;
  wm_stub_focused = 1;
  wm_stub_mouse = at;
  state_window_frame(ws);
  ui_event_list_push(rd_frame_arena(), &ws->ui_events, &(UI_Event){.kind = UI_EventKind_Scroll, .pos = at, .delta_2f32 = v2f32(0, down), .scroll_is_precise = 1});
  state_window_frame(ws);
  MemoryZeroStruct(&ws->ui_events);
  state_window_frame(ws);
  rd_state->scrolling_animation_rate = rate;
  wm_stub_focused = 0;
  wm_stub_mouse = v2f32(0, 0);
}

// Where section `key`'s heading is drawn, and its title in it.
internal UI_Key
state_heading_key(String8 key)
{
  return ui_key_from_stringf(ui_key_from_stringf(ui_key_zero(), "wheelhouse_section_%S", key), "###section_header_%S", key);
}

internal Rng2F32
state_title_rect(RD_WindowState *ws, String8 key)
{
  ui_select_state(ws->ui);
  return ui_box_from_key(uishell_sidebar_header_entry_key(state_heading_key(key), uishell_sidebar_region_view(cfg_node_from_id(ws->cfg_id), key)))->rect;
}

// The keys of each of the sidebar's panels, from the top.
internal String8
state_sidebar_keys(Arena *arena, CFG_Node *window)
{
  RD_Arrangement *a = rd_arrangement_live(rd_panel_owner_from_host(RD_PanelOwnerKind_Sidebar, window));
  String8List keys = {0};
  for(RD_ArrangementPanel *p = a->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(a->root, p))
  {
    for(RD_ArrangementTab *t = p->first_tab; t; t = t->next)
    { str8_list_pushf(arena, &keys, "%S%s", uishell_sidebar_section_key(rd_cfg_from_view(t->view)), t->next ? "+" : " "); }
  }
  return str8_list_join(arena, &keys, 0);
}

// Gives the sidebar's panels these shares of it, as dragging a boundary does.
internal void
state_sidebar_size(CFG_Node *window, F32 first)
{
  Temp scratch = scratch_begin(0, 0);
  RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, rd_panel_owner_from_host(RD_PanelOwnerKind_Sidebar, window));
  F32 rest = (1.f-first)/Max(1, a->root->child_count-1);
  for(RD_ArrangementPanel *p = a->root->first; p != &rd_nil_arrangement_panel; p = p->next) { p->weight = p == a->root->first ? first : rest; }
  rd_arrangement_set(a);
  uishell_store_set_setting(window, str8_lit("sidebar_layout_sized"), str8_lit("1"));
  scratch_end(scratch);
}

// How tall section `key` is shown, down to the one after it, `next`.
internal F32
state_section_height(RD_WindowState *ws, String8 key, String8 next)
{
  ui_select_state(ws->ui);
  return ui_box_from_key(state_heading_key(next))->rect.y0 - ui_box_from_key(state_heading_key(key))->rect.y0;
}

// How many labels section `key`'s heading shows, its controls among them.
internal U64
state_heading_labels(RD_WindowState *ws, String8 key)
{
  U64 count = 0;
  ui_select_state(ws->ui);
  UI_Box *heading = ui_box_from_key(state_heading_key(key));
  for(UI_Box *b = heading; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, heading).next) { count += ui_box_display_string(b).size != 0; }
  return count;
}

// Drags the boundary under section `key`, down by `by`. The heading below goes
// with the pointer, in the frame it moves, and shows no more or less for it.
internal void
state_drag_boundary(RD_WindowState *ws, String8 key, String8 next, F32 by)
{
  U64 labels = state_heading_labels(ws, next);
  ui_select_state(ws->ui);
  Rng2F32 below = ui_box_from_key(state_heading_key(next))->rect;
  Vec2F32 at = v2f32(center_2f32(below).x, below.y0 - 1);
  wm_stub_focused = 1;
  for(U32 step = 0; step < 5; step += 1)
  {
    wm_stub_mouse = v2f32(at.x, at.y + by*Clamp(0, (F32)step-1, 2)/2);
    if(step == 1 || step == 4)
    { ui_event_list_push(rd_frame_arena(), &ws->ui_events, &(UI_Event){.kind = step == 1 ? UI_EventKind_Press : UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = wm_stub_mouse}); }
    state_window_frame(ws);
    MemoryZeroStruct(&ws->ui_events);
    ui_select_state(ws->ui);
    F32 behind = wm_stub_mouse.y - (ui_box_from_key(state_heading_key(next))->rect.y0 - 1);
    StateCheck(abs_f32(behind) <= 1 && state_heading_labels(ws, next) == labels);
  }
  wm_stub_focused = 0;
  wm_stub_mouse = v2f32(0, 0);
  state_window_frame(ws);
}

internal void
state_inbox_phase(CmdLine *cmdline, UI_Theme *theme)
{
  Temp scratch = scratch_begin(0, 0);
  state_pump();
  // A Dashboard an older build saved, its sections moved and sized by hand.
  state_without_inbox = 1;
  RD_WindowState *ws = state_open_window(theme);
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  CFG_Node *git = uishell_sidebar_region_view(window, str8_lit("git")), *tree = uishell_sidebar_region_view(window, str8_lit("tree"));
  uishell_cmd("split_panel", .window = window->id, .panel = rd_panel_from_cfg(git), .view = rd_view_address_from_cfg(git),
              .dst_panel = rd_panel_from_cfg(tree), .dir2 = Dir2_Up);
  state_frame(ws);
  state_sidebar_size(window, 0.4f);
  state_frame(ws);
  String8 before = state_sidebar_keys(scratch.arena, window);
  StateCheck(str8_match(str8_prefix(before, 9), str8_lit("git tree "), 0));
  state_without_inbox = 0;
  ws = state_restart(ws, theme, str8_zero());
  window = cfg_node_from_id(ws->cfg_id);
  // It opens with the inbox at the top, and the rest as it was.
  StateCheck(str8_match(state_sidebar_keys(scratch.arena, window), push_str8f(scratch.arena, "inbox %S", before), 0));

  String8 socket = push_str8f(scratch.arena, "%S/flotilla.sock", str8_chop_last_slash(cmd_line_string(cmdline, str8_lit("andamento_socket"))));
  setenv("FLOTILLA_DAEMON_SOCKET", (char *)socket.str, 1);
  pid_t daemon = state_flotillad_start(cmd_line_string(cmdline, str8_lit("fake_flotillad")), socket);
  uishell_subscriptions_go_live();
  uishell_cmd("add_flotilla_subscription", .window = window->id, .string = str8_lit("default"));
  state_pump();
  UIShell_Subscription *s = uishell_subscriptions.first;
  StateCheck(s != 0 && s->tables != 0);
  rd_state->headless_views = 0;

  // It lists what waits on the person, newest first, and no one else's or
  // what is over; and with less height than its rows need, it scrolls.
  // A table that isn't drawn takes in what came once a frame passes it by.
#define InboxWaitFor(cond) FollowWaitFor((rd_state->frame_index += 1, (cond)))
#define InboxShows(expected) InboxWaitFor(str8_match(state_inbox_rows(scratch.arena, ws, 0), str8_lit(expected), 0))
#define InboxRows "Which rope?;A tide table?;Blue or green?;"
  wm_stub_size.y = 1200;
  InboxShows(InboxRows);
  Rng2F32 first = {0};
  state_inbox_rows(scratch.arena, ws, &first);
  F32 heading = dim_2f32(ui_box_from_key(state_heading_key(str8_lit("inbox")))->rect).y;
  // Though the others were sized by hand, nobody has sized it: it is as tall
  // as its rows, after a restart too. Dragged, it is as tall as it is left.
  String8 inbox_key = str8_lit("inbox"), git_key = str8_lit("git");
  F32 needs = heading + 3*dim_2f32(first).y, fits = state_section_height(ws, inbox_key, git_key);
  ws = state_restart(ws, theme, str8_zero());
  window = cfg_node_from_id(ws->cfg_id);
  InboxShows(InboxRows);
  F32 again = state_section_height(ws, inbox_key, git_key);
  state_drag_boundary(ws, inbox_key, git_key, 60);
  F32 dragged = state_section_height(ws, inbox_key, git_key);
  ws = state_restart(ws, theme, str8_zero());
  window = cfg_node_from_id(ws->cfg_id);
  InboxShows(InboxRows);
  F32 kept = state_section_height(ws, inbox_key, git_key);
  fprintf(stderr, "inbox section: its rows need %.1f, it is %.1f, restarted %.1f, dragged by 60 %.1f, restarted %.1f\n", needs, fits, again, dragged, kept);
  StateCheck(fits >= needs && fits < needs + heading && abs_f32(again - fits) < 1);
  StateCheck(dragged > fits + 50 && dragged < fits + 80 && abs_f32(kept - dragged) < 1);
  wm_stub_size.y = 500;
  state_window_frame(ws);
  state_sidebar_size(window, (heading + 1.5f*dim_2f32(first).y)/dim_2f32(ws->sidebar->rect).y);
  InboxShows(InboxRows);
  Rng2F32 unscrolled = {0}, scrolled = {0};
  state_inbox_rows(scratch.arena, ws, &unscrolled);
  state_scroll(ws, center_2f32(unscrolled), 1000);
  state_inbox_rows(scratch.arena, ws, &scrolled);
  F32 up = (unscrolled.y0 - scrolled.y0)/dim_2f32(unscrolled).y;
  fprintf(stderr, "inbox section: with room for under two rows of three, it scrolls %.2f rows\n", up);
  StateCheck(up > 1 && up < 2);
  state_scroll(ws, center_2f32(unscrolled), -1000);

  // Choosing a row opens the inbox at it, what it says beside the list.
  U64 workspaces = state_workspace_count(window);
  CFG_ID home = ws->root_controlled_split_selected_workspace_id;
  state_sidebar_size(window, 0.5f);
  InboxShows(InboxRows);
  state_inbox_rows(scratch.arena, ws, &first);
  state_press(ws, center_2f32(first));
  state_window_frame(ws);
  CFG_Node *workspace = state_workspace_labelled(window, str8_lit("Inbox"));
  StateCheck(workspace != &cfg_nil_node && state_workspace_count(window) == workspaces + 1 && state_tab_count(workspace) == 2);
  RD_ViewAddress list = rd_view_address_from_cfg(state_slot_view(workspace, str8_lit("t:list")));
  UIShell_FollowSlot slot = uishell_follow_slot(list);
  RD_ViewAddress follower = uishell_follow_follower(&slot);
  StateCheck(!rd_view_address_is_nil(list) && !rd_view_address_is_nil(follower));
  String8 key = push_str8_copy(scratch.arena, uishell_store_setting(rd_cfg_from_view(follower), str8_lit("slot")));
  InboxWaitFor(state_shows(workspace, key, "The rest of ropes"));

  // Another is shown in the same workspace.
  uishell_section_table_open(window, str8_lit("inbox"), str8_lit("message:paint"));
  InboxWaitFor(state_shows(workspace, key, "The rest of paint"));
  StateCheck(state_workspace_count(window) == workspaces + 1 && state_tab_count(workspace) == 2);

  // Its heading opens it too, and leaves the section open.
  uishell_cmd("select_workspace", .window = window->id, .cfg = home);
  state_window_frame(ws);
  StateCheck(ws->root_controlled_split_selected_workspace_id == home);
  state_press(ws, center_2f32(state_title_rect(ws, str8_lit("inbox"))));
  state_window_frame(ws);
  StateCheck(ws->root_controlled_split_selected_workspace_id == workspace->id && !uishell_sidebar_section_collapsed(uishell_sidebar_region_view(window, str8_lit("inbox"))));

  // It moves, stacks, closes and reopens as any section does, and a restart
  // keeps where it is.
  CFG_Node *inbox = uishell_sidebar_region_view(window, str8_lit("inbox"));
  tree = uishell_sidebar_region_view(window, str8_lit("tree"));
  uishell_cmd("split_panel", .window = window->id, .panel = rd_panel_from_cfg(inbox), .view = rd_view_address_from_cfg(inbox),
              .dst_panel = rd_panel_from_cfg(tree), .dir2 = Dir2_Down);
  state_frame(ws);
  StateCheck(str8_match(str8_prefix(state_sidebar_keys(scratch.arena, window), 15), str8_lit("git tree inbox "), 0));
  InboxShows(InboxRows);
  uishell_cmd("move_view", .window = window->id, .panel = rd_panel_from_cfg(inbox), .view = rd_view_address_from_cfg(inbox),
              .dst_panel = rd_panel_from_cfg(tree), .prev_tab = rd_view_address_from_cfg(tree));
  state_frame(ws);
  String8 stacked = state_sidebar_keys(scratch.arena, window);
  StateCheck(str8_match(str8_prefix(stacked, 15), str8_lit("git tree+inbox "), 0));
  InboxShows(InboxRows);
  uishell_cmd("focus_tab", .window = window->id, .panel = rd_panel_from_cfg(tree), .tab = rd_view_address_from_cfg(tree), .view = rd_view_address_from_cfg(tree));
  InboxShows("");
  state_check_sidebar_committed(ws);
  ws = state_restart(ws, theme, str8_zero());
  window = cfg_node_from_id(ws->cfg_id);
  StateCheck(str8_match(state_sidebar_keys(scratch.arena, window), stacked, 0));

  inbox = uishell_sidebar_region_view(window, str8_lit("inbox"));
  uishell_cmd("close_tab", .window = window->id, .panel = rd_panel_from_cfg(inbox), .tab = rd_view_address_from_cfg(inbox));
  state_frame(ws);
  StateCheck(str8_match(state_sidebar_keys(scratch.arena, window), before, 0));
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
  StateCheck(uishell_sidebar_bring_back(&split, str8_lit("inbox")));
  state_frame(ws);
  StateCheck(str8_match(state_sidebar_keys(scratch.arena, window), push_str8f(scratch.arena, "inbox %S", before), 0));
  InboxShows(InboxRows);
  state_check_sidebar_committed(ws);

  // An agent's is a workspace of its own, of what waits on it.
  // Its session is known by the host it runs on; its row says where its
  // messages go.
  s = uishell_subscriptions.first;
  workspace = state_workspace_labelled(window, str8_lit("Inbox"));
  WheelhouseEntity session = uishell_sidebar_entity(s->id, str8_lit("session"), str8_lit("host:feta/convoy:c1/role:coder/session:s1"));
  uishell_template_open_inbox_of(ws->sidebar, window, session, str8_lit("coder"));
  state_window_frame(ws);
  CFG_Node *theirs = state_workspace_labelled(window, str8_lit("Inbox of coder"));
  StateCheck(theirs != &cfg_nil_node && theirs != workspace);
  list = rd_view_address_from_cfg(state_slot_view(theirs, str8_lit("t:list")));
  slot = uishell_follow_slot(list);
  key = push_str8_copy(scratch.arena, uishell_store_setting(rd_cfg_from_view(uishell_follow_follower(&slot)), str8_lit("slot")));
  UIShell_TableState *shown = rd_view_state_from_view(list)->user_data;
  InboxWaitFor(shown->table != 0);
  wheelhouse_table_select(shown->table, uishell_sidebar_text(str8_lit("message:charts")));
  InboxWaitFor(state_shows(theirs, key, "The rest of charts"));

  // A box there sends them a message, with nothing in the inbox and by the
  // keys alone: Enter goes to it from the list, and sends what is written.
  // The window is too narrow for both, so the box takes the list's place, at
  // once rather than as frames go by.
  wm_stub_focused = 1;
  rd_state->menu_animation_rate = 1;
  WheelhouseTableActs box = {0};
  WheelhouseText to = {0};
#define StateOffered(t) (wheelhouse_table_message((t)->table, &box, &to) != 0)
  UIShell_FollowState *beside = 0;
  shown = state_inbox_of(ws, "reviewer", &beside);
  InboxWaitFor(StateOffered(shown));
  StateCheck(str8_match(uishell_sidebar_string(box.text), str8_lit("Message reviewer"), 0));
  state_enter_key(ws);
  state_type(ws, "Heave to");
  StateCheck(str8_match(state_written(beside), str8_lit("Heave to"), 0));
  // Refused, it keeps the text and says why.
  state_enter_key(ws);
  InboxWaitFor((StateOffered(shown) && box.acting == WHEELHOUSE_ACTING_FAILED));
  StateCheck(str8_match(uishell_sidebar_string(box.reason), str8_lit("nobody reads it"), 0));
  state_window_frame(ws);
  StateCheck(str8_match(state_written(beside), str8_lit("Heave to"), 0));

  // Sent, the text goes. It is there with a letter chosen too.
  beside = uishell_follow_state(uishell_follow_follower(&slot));
  uishell_cmd("select_workspace", .window = window->id, .cfg = theirs->id);
  state_window_frame(ws);
  shown = rd_view_state_from_view(list)->user_data;
  InboxWaitFor(StateOffered(shown));
  uishell_follow_enter(list);
  state_window_frame(ws);
  state_window_frame(ws);
  state_type(ws, "Mind the shoal");
  StateCheck(str8_match(state_written(beside), str8_lit("Mind the shoal"), 0));
  state_enter_key(ws);
  InboxWaitFor(state_written(beside).size == 0);
  StateCheck(StateOffered(shown) && box.acting != WHEELHOUSE_ACTING_FAILED);

  // There is none where they take no messages, nor in one's own.
  shown = state_inbox_of(ws, "pilot", &beside);
  StateCheck(!StateOffered(shown));
  shown = rd_view_state_from_view(rd_view_address_from_cfg(state_slot_view(workspace, str8_lit("t:list"))))->user_data;
  StateCheck(shown->table != 0 && !StateOffered(shown));
  wm_stub_focused = 0;
  state_check_committed(ws);

  // A template changed while Wheelhouse was away reaches the open inbox, and
  // the sizes the person gave its panels are kept.
  RD_Arrangement *sized = rd_arrangement_from_panel_owner(scratch.arena, uishell_store_owner(workspace));
  sized->root->first->weight = .6f;
  sized->root->last->weight = .4f;
  rd_arrangement_set(sized);
  state_window_frame(ws);
  state_window_frame(ws);
  state_changed_template = str8_lit(
    "workspace kind=\"inbox\" name=\"Inbox\" {\n"
    "  slot \"list\" kind=\"table\" link=\"flotilla:/tables/inbox?namespace=flotilla&rows=list&reader=to\" { sets \"message\" from=\"row\"; }\n"
    "  slot \"crew\" kind=\"table\" link=\"flotilla:/tables/crew?namespace=flotilla\"\n"
    "  slot \"item\" show=\"message\"\n"
    "  layout \"beside\" {\n"
    "    split axis=\"row\" {\n"
    "      tabs id=\"list\" weight=42 { slots key=\"t:list\"; slots key=\"t:crew\"; };\n"
    "      tabs id=\"item\" weight=58 { slots rest=true; };\n"
    "    };\n"
    "  }\n"
    "}\n");
  ws = state_restart(ws, theme, str8_zero());
  window = cfg_node_from_id(ws->cfg_id);
  workspace = state_workspace_labelled(window, str8_lit("Inbox"));
  InboxWaitFor(state_tab_count(workspace) == 3);
  RD_ViewAddress crew = rd_view_address_from_cfg(state_slot_view(workspace, str8_lit("t:crew")));
  list = rd_view_address_from_cfg(state_slot_view(workspace, str8_lit("t:list")));
  StateCheck(rd_panel_address_match(rd_panel_from_view(crew), rd_panel_from_view(list)));
  sized = rd_arrangement_live(uishell_store_owner(workspace));
  StateCheck(abs_f32(sized->root->first->weight - .6f) < .01f);
  // The template back as it was takes its slot away again.
  state_changed_template = str8_zero();
  ws = state_restart(ws, theme, str8_zero());
  window = cfg_node_from_id(ws->cfg_id);
  workspace = state_workspace_labelled(window, str8_lit("Inbox"));
  InboxWaitFor(state_tab_count(workspace) == 2);

  // Closed with one of its own panels closed, it opens again without that
  // panel, at the message chosen, after a restart too.
  RD_ViewAddress item = rd_view_address_from_cfg(state_slot_view(workspace, str8_lit("t:item")));
  uishell_cmd("close_tab", .window = window->id, .panel = rd_panel_from_view(item), .tab = item);
  state_window_frame(ws);
  state_window_frame(ws);
  StateCheck(state_tab_count(workspace) == 1);
  UIShell_WorkspaceId kept_id = uishell_workspace_id_from_cfg(workspace);
  StateCheck(uishell_workspace_close(window, kept_id, 1));
  state_window_frame(ws);
  StateCheck(state_workspace_labelled(window, str8_lit("Inbox")) == &cfg_nil_node);
  ws = state_restart(ws, theme, str8_zero());
  window = cfg_node_from_id(ws->cfg_id);
  uishell_template_open(window, str8_lit("inbox"), str8_zero(), str8_zero(), str8_lit("message:crew"));
  state_window_frame(ws);
  workspace = state_workspace_labelled(window, str8_lit("Inbox"));
  StateCheck(workspace != &cfg_nil_node && state_tab_count(workspace) == 1);
  StateCheck(uishell_workspace_id_match(uishell_workspace_id_from_cfg(workspace), kept_id));
  list = rd_view_address_from_cfg(state_slot_view(workspace, str8_lit("t:list")));
  InboxWaitFor(str8_match(uishell_store_setting(rd_cfg_from_view(list), str8_lit("selected")), str8_lit("message:crew"), 0));
  state_check_committed(ws);

  state_flotillad_stop(daemon);
  state_quit(ws);
  scratch_end(scratch);
  fprintf(stderr, "State behaviour (the inbox): %u failures\n", state_failures);
  abort_self(state_failures ? 1 : 0);
}

internal void
state_views_phase(String8 dir, String8 phase, UI_Theme *theme)
{
  Temp scratch = scratch_begin(0, 0);
  String8 path = push_str8f(scratch.arena, "%S/views.txt", dir);
  // The reviewer's partner Slot has moved on to its second target, keeping
  // the first as its previous instance.
  state_reviewer_partner = 2;
  if(str8_match(phase, str8_lit("views_restart"), 0))
  {
    state_pump();
    RD_WindowState *ws = state_open_window(theme);
    state_frame(ws);
    state_frame(ws);
    String8 text = data_from_file_path(scratch.arena, path);
    StateCheck(text.size != 0);
    U64 count = 0;
    U8 splits[] = {'\n'};
    String8List lines = str8_split(scratch.arena, text, splits, ArrayCount(splits), 0);
    for(String8Node *n = lines.first; n; n = n->next)
    {
      // <address> <kind> <place> <font size>
      U8 space[] = {' '};
      String8List fields = str8_split(scratch.arena, n->string, space, ArrayCount(space), 0);
      if(fields.node_count != 4) { continue; }
      RD_ViewAddress view = state_view_from_hex(fields.first->string);
      String8 kind = fields.first->next->string, place = fields.first->next->next->string, size = fields.last->string;
      CFG_Node *node = rd_cfg_from_view(view);
      B32 found = node != &cfg_nil_node && str8_match(node->string, kind, 0) && str8_match(state_view_place(node), place, 0);
      String8 got = rd_view_setting_from_view(view, str8_lit("font_size"));
      StateCheck(found && str8_match(got, size, 0));
      if(!found || !str8_match(got, size, 0))
      { fprintf(stderr, "View %.*s %.*s: %s, font_size \"%.*s\" for \"%.*s\"\n", str8_varg(kind), str8_varg(place), found ? "found" : "not found", str8_varg(got), str8_varg(size)); }
      count++;
    }
    StateCheck(count == 2);
    state_quit(ws);
    scratch_end(scratch);
    fprintf(stderr, "State behaviour (View Presentation State, fresh-process restart): %u failures\n", state_failures);
    abort_self(state_failures ? 1 : 0);
  }

  state_pump();
  RD_WindowState *ws = state_open_window(theme);
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  uishell_cmd("new_workspace", .window = window->id);
  state_frame(ws);
  CFG_Node *work = cfg_node_from_id(ws->root_controlled_split_selected_workspace_id);
  CFG_Node *views[2] = {&cfg_nil_node, &cfg_nil_node};
  RD_PanelNode *leaf = state_panels(scratch.arena, work).root;
  for(; leaf->first != &rd_nil_panel_node; leaf = leaf->first) {}
  views[0] = rd_cfg_from_view(leaf->tabs.first->v);
  // The reviewer's partner Slot, rebound once.
  {
    state_reviewer_partner = 1;
    UIShell_SidebarState *state = ws->sidebar;
    state_producer(state);
    state_frame(ws);
    CFG_Node *reviewer = state_open_subject(ws, str8_lit("session"), str8_lit(StateCritic));
    state_frame(ws);
    state_frame(ws);
    state_reviewer_partner = 2;
    state_producer(state);
    state_frame(ws);
    state_frame(ws);
    views[1] = state_previous_view(reviewer, str8_lit("partner"));
  }
  // A View's font size command, once for the first and twice larger for the
  // second.
  char *commands[] = {"inc_view_font_size", "inc_view_font_size"};
  U64 times[] = {1, 2};
  String8List lines = {0};
  for(U64 i = 0; i < ArrayCount(views); i++)
  {
    StateCheck(views[i] != &cfg_nil_node);
    if(views[i] == &cfg_nil_node) { continue; }
    RD_ViewAddress view = rd_view_address_from_cfg(views[i]);
    StateCheck(!rd_view_address_is_nil(view) && rd_cfg_from_view(view) == views[i]);
    for(U64 t = 0; t < times[i]; t++)
    {
      uishell_push_stored_cmd(str8_cstring(commands[i]), &(UIShell_Regs){UISHELL_REGS_LIT_INIT_TOP .window = window->id, .view = view});
      state_frame(ws);
    }
    // It is Presentation State, not on the View's node.
    String8 size = push_str8_copy(scratch.arena, rd_view_setting_from_view(view, str8_lit("font_size")));
    StateCheck(size.size != 0 && cfg_node_child_from_string(views[i], str8_lit("font_size")) == &cfg_nil_node);
    str8_list_pushf(scratch.arena, &lines, "%S %S %S %S\n", state_view_hex(scratch.arena, view), views[i]->string, state_view_place(views[i]), size);
  }
  StateCheck(str8_match(state_view_place(views[1]), str8_lit("previous"), 0));
  StateCheck(write_data_to_file_path(path, str8_list_join(scratch.arena, &lines, 0)));
  state_quit(ws);
  scratch_end(scratch);
  fprintf(stderr, "State behaviour (View Presentation State, save for a fresh-process restart): %u failures\n", state_failures);
  abort_self(state_failures ? 1 : 0);
}

// --state_phase:row_menu opens the menus of a fleet's rows, by the pointer and
// the keys, and runs what they offer: a convoy's, and a berth's, a kind no part
// of Wheelhouse names. The stand-in answers each verb.

internal UI_Box *
state_entry(RD_WindowState *ws, UIShell_SidebarNode node)
{
  Temp scratch = scratch_begin(0, 0);
  ui_select_state(ws->ui);
  String8 entry = push_str8f(scratch.arena, "###entry_%S", uishell_sidebar_string(node.key));
  UI_Box *root = ui_root_from_state(ws->ui), *found = &ui_nil_box;
  for(UI_Box *box = root; !ui_box_is_nil(box) && ui_box_is_nil(found); box = ui_box_rec_df_pre(box, root).next)
  { if(!ui_box_is_nil(box->parent) && ui_key_match(box->key, ui_key_from_string(box->parent->key, entry))) { found = box; } }
  scratch_end(scratch);
  return found;
}

// The menu of the row of `kind`/`id`, opened by a right click on it.
internal void
state_row_menu(RD_WindowState *ws, char *kind, char *id)
{
  UIShell_SidebarNode node = {0};
  StateCheck(state_find(ws->sidebar, str8_cstring(kind), str8_cstring(id), &node));
  state_window_frame(ws);
  UI_Box *entry = state_entry(ws, node);
  StateCheck(!ui_box_is_nil(entry));
  wm_stub_mouse = center_2f32(entry->rect);
  UI_EventKind kinds[] = {UI_EventKind_Press, UI_EventKind_Release};
  for EachElement(i, kinds)
  { state_event(ws, (UI_Event){.kind = kinds[i], .key = WM_Key_RightMouseButton, .pos = wm_stub_mouse}); }
  StateCheck(ws->sidebar->row_menu.menu != 0);
}

// What the open menu shows that can be chosen, a name each and a semicolon
// after it, and with a rule between two of its groups.
internal String8
state_menu_shows(Arena *arena, RD_WindowState *ws)
{
  ui_select_state(ws->ui);
  String8List names = {0};
  UI_Box *root = ws->ui->menus[0].root;
  for(UI_Box *box = root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, root).next)
  {
    if(box->parent->parent == root && box->flags & UI_BoxFlag_DrawBackground && ui_key_match(box->key, ui_key_zero())) { str8_list_pushf(arena, &names, "- "); }
    if(box != root && box->flags & UI_BoxFlag_Clickable) { str8_list_pushf(arena, &names, "%S;", ui_box_display_string(box)); }
  }
  return str8_list_join(arena, &names, 0);
}

internal void
state_menu_choose(RD_WindowState *ws, char *label)
{
  ui_select_state(ws->ui);
  UI_Box *root = ws->ui->menus[0].root, *item = &ui_nil_box;
  for(UI_Box *box = root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, root).next)
  { if(box->flags & UI_BoxFlag_Clickable && str8_match(ui_box_display_string(box), str8_cstring(label), 0)) { item = box; } }
  StateCheck(!ui_box_is_nil(item));
  Vec2F32 at = center_2f32(item->rect);
  wm_stub_mouse = at;
  UI_EventKind kinds[] = {UI_EventKind_Press, UI_EventKind_Release};
  for EachElement(i, kinds) { state_event(ws, (UI_Event){.kind = kinds[i], .key = WM_Key_LeftMouseButton, .pos = at}); }
}

internal B32
state_menu_says(RD_WindowState *ws, char *text)
{
  ui_select_state(ws->ui);
  UI_Box *root = ws->ui->menus[0].root;
  for(UI_Box *box = root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, root).next)
  { if(str8_find_needle(ui_box_display_string(box), 0, str8_cstring(text), 0) < ui_box_display_string(box).size) { return 1; } }
  return 0;
}

// The fill of the open form's button that runs it.
internal Vec4F32
state_menu_run_fill(RD_WindowState *ws)
{
  ui_select_state(ws->ui);
  UI_Box *root = ws->ui->menus[0].root;
  for(UI_Box *box = root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, root).next)
  { if(str8_find_needle(box->string, 0, str8_lit("###acts_run_button"), 0) < box->string.size) { return box->background_color; } }
  StateCheck(!"a button that runs it");
  return v4f32(0, 0, 0, 0);
}

internal UIShell_SidebarNode
state_row(RD_WindowState *ws, char *kind, char *id)
{
  UIShell_SidebarNode node = {0};
  StateCheck(state_find(ws->sidebar, str8_cstring(kind), str8_cstring(id), &node));
  return node;
}

// The box of a section's row at `address` whose key starts with `id`, or nil
// where that row isn't built.
internal UI_Box *
state_table_row_box(RD_WindowState *ws, char *id, char *address)
{
  Temp scratch = scratch_begin(0, 0);
  ui_select_state(ws->ui);
  String8 part = push_str8f(scratch.arena, "###%s_%s", id, address);
  UI_Box *root = ui_root_from_state(ws->ui), *found = &ui_nil_box;
  for(UI_Box *box = root; !ui_box_is_nil(box) && ui_box_is_nil(found); box = ui_box_rec_df_pre(box, root).next)
  { if(!ui_box_is_nil(box->parent) && ui_key_match(box->key, ui_key_from_string(box->parent->key, part))) { found = box; } }
  scratch_end(scratch);
  return found;
}

// Opens the menu of a section's row by a right click on it or, `more`, by its ⋯.
internal void
state_table_row_menu(RD_WindowState *ws, char *address, B32 more)
{
  UI_Box *entry = state_table_row_box(ws, "entry", address);
  StateCheck(!ui_box_is_nil(entry));
  StateCheck(ui_box_is_nil(state_table_row_box(ws, "more", address)));
  wm_stub_mouse = center_2f32(entry->rect);
  state_window_frame(ws);
  state_window_frame(ws);
  UI_Box *dots = state_table_row_box(ws, "more", address);
  StateCheck(!ui_box_is_nil(dots));
  if(more) { wm_stub_mouse = center_2f32(dots->rect); }
  UI_EventKind kinds[] = {UI_EventKind_Press, UI_EventKind_Release};
  for EachElement(i, kinds)
  { state_event(ws, (UI_Event){.kind = kinds[i], .key = more ? WM_Key_LeftMouseButton : WM_Key_RightMouseButton, .pos = wm_stub_mouse}); }
  StateCheck(ws->sidebar->row_menu.menu != 0 && str8_match(uishell_sidebar_string(ws->sidebar->row_menu.key), str8_cstring(address), 0));
}

internal void
state_row_menu_phase(CmdLine *cmdline, UI_Theme *theme)
{
  Temp scratch = scratch_begin(0, 0);
  state_pump();
  RD_WindowState *ws = state_open_window(theme);
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  String8 socket = push_str8f(scratch.arena, "%S/flotilla.sock", str8_chop_last_slash(cmd_line_string(cmdline, str8_lit("andamento_socket"))));
  setenv("FLOTILLA_DAEMON_SOCKET", (char *)socket.str, 1);
  pid_t daemon = state_flotillad_start(cmd_line_string(cmdline, str8_lit("fake_flotillad")), socket);
  uishell_subscriptions_go_live();
  uishell_cmd("add_flotilla_subscription", .window = window->id, .string = str8_lit("default"));
  state_pump();
  rd_state->headless_views = 0;
  rd_state->menu_animation_rate = 1;
  wm_stub_size.y = 1200;
  wm_stub_focused = 1;
  char *going = "project:fleet/convoy:going", *berth = "project:fleet/berth:north";
#define MenuWaitFor(cond) FollowWaitFor((rd_state->frame_index += 1, (cond)))
#define MenuShows(expected) MenuWaitFor(str8_match(state_menu_shows(scratch.arena, ws), str8_lit(expected), 0))
#define MenuClosed() MenuWaitFor(ws->sidebar->row_menu.menu == 0)
#define RowIs(kind, id, how) MenuWaitFor(state_row(ws, kind, id).acting == (how))
  UIShell_SidebarNode found = {0};
  MenuWaitFor(state_find(ws->sidebar, str8_lit("berth"), str8_cstring(berth), &found) && state_find(ws->sidebar, str8_lit("convoy"), str8_cstring(going), &found));

  //- One that is going has what its phase allows, the destructive last. The
  // first menu to open has the catalogue read.
  state_row_menu(ws, "convoy", going);
  MenuShows("Open;Open in split;- Rename…;- Halt…;");
  state_event(ws, (UI_Event){.kind = UI_EventKind_Press, .slot = UI_EventActionSlot_Cancel, .key = WM_Key_Esc});
  MenuClosed();

  //- Open in split puts it beside what the shown workspace has.
  {
    CFG_ID shown = uishell_new_workspace_in(window, str8_lit("Desk"), str8_zero(), str8_zero())->id;
    state_window_frame(ws);
    U64 tabs = state_tab_count(cfg_node_from_id(shown));
    RD_PanelTree panels = state_panels(scratch.arena, cfg_node_from_id(shown));
    U64 leaves = rd_panel_leaf_count(&panels);
    state_row_menu(ws, "convoy", going);
    state_menu_choose(ws, "Open in split");
    MenuClosed();
    StateCheck(uishell_root_controlled_split_from_window(scratch.arena, window).inventory.selected->id == shown);
    StateCheck(state_tab_count(cfg_node_from_id(shown)) == tabs+1);
    panels = state_panels(scratch.arena, cfg_node_from_id(shown));
    StateCheck(rd_panel_leaf_count(&panels) == leaves+1);
    state_check_committed(ws);
  }

  //- One that asks puts its form where the menu was: what it does, to what,
  // and the owner's question. Cancel does nothing.
  state_row_menu(ws, "convoy", going);
  state_menu_choose(ws, "Halt…");
  MenuShows("Cancel;Halt;");
  StateCheck(state_menu_says(ws, "Halt") && state_menu_says(ws, "Fix the pump") && state_menu_says(ws, "Halt going? Its crew stops."));
  StateCheck(!state_menu_says(ws, "Stops the crew at once"));
  Vec4F32 halt_fill = state_menu_run_fill(ws);
  state_menu_choose(ws, "Cancel");
  MenuClosed();
  StateCheck(state_row(ws, "convoy", going).acting == WHEELHOUSE_ACTING_IDLE);

  //- Refused, its row says why, under it, until the person has read it.
  state_row_menu(ws, "convoy", going);
  state_menu_choose(ws, "Halt…");
  MenuShows("Cancel;Halt;");
  state_menu_choose(ws, "Halt");
  MenuClosed();
  RowIs("convoy", going, WHEELHOUSE_ACTING_FAILED);
  StateCheck(str8_match(uishell_sidebar_string(state_row(ws, "convoy", going).refusal), str8_lit("the tide is out"), 0));
  state_window_frame(ws);
  state_window_frame(ws);
  UI_Box *said = state_box_labelled(ws, str8_lit("the tide is out"));
  StateCheck(!ui_box_is_nil(said) && said->rect.y0 >= state_entry(ws, state_row(ws, "convoy", going))->rect.y1);
  // Its form, asked again, has it too.
  state_row_menu(ws, "convoy", going);
  state_menu_choose(ws, "Halt…");
  MenuShows("Cancel;Halt;");
  StateCheck(state_menu_says(ws, "the tide is out"));
  state_menu_choose(ws, "Cancel");
  MenuClosed();
  ui_select_state(ws->ui);
  {
    UI_Box *root = ui_root_from_state(ws->ui), *read = &ui_nil_box;
    for(UI_Box *box = root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, root).next)
    { if(str8_find_needle(box->string, 0, str8_lit("###said_read_"), 0) < box->string.size) { read = box; } }
    StateCheck(!ui_box_is_nil(read));
    state_press(ws, center_2f32(read->rect));
    wm_stub_focused = 1;
  }
  RowIs("convoy", going, WHEELHOUSE_ACTING_IDLE);
  state_window_frame(ws);
  StateCheck(ui_box_is_nil(state_box_labelled(ws, str8_lit("the tide is out"))));

  //- One with fields: its first has the keys, and Enter runs it. What was
  // typed is dropped once it is done, and not before.
  state_row_menu(ws, "convoy", going);
  state_menu_choose(ws, "Rename…");
  MenuShows(";Cancel;Rename;");
  StateCheck(state_menu_says(ws, "Title") && state_menu_says(ws, "Gives it another title"));
  Vec4F32 rename_fill = state_menu_run_fill(ws);
  StateCheck(!MemoryMatchStruct(&halt_fill, &rename_fill));
  state_window_frame(ws);
  state_type(ws, "Mend the pump");
  state_event(ws, (UI_Event){.kind = UI_EventKind_Press, .slot = UI_EventActionSlot_Cancel, .key = WM_Key_Esc});
  MenuClosed();
  state_row_menu(ws, "convoy", going);
  state_menu_choose(ws, "Rename…");
  StateCheck(str8_match(uishell_text_box_text(&ws->sidebar->row_menu.acts.boxes[0]), str8_lit("Mend the pump"), 0));
  state_window_frame(ws);
  state_enter_key(ws);
  MenuClosed();
  RowIs("convoy", going, WHEELHOUSE_ACTING_IDLE);
  state_row_menu(ws, "convoy", going);
  state_menu_choose(ws, "Rename…");
  StateCheck(uishell_text_box_text(&ws->sidebar->row_menu.acts.boxes[0]).size == 0);
  state_menu_choose(ws, "Cancel");
  MenuClosed();

  //- A kind Wheelhouse has never heard of has its own; one that asks nothing
  // runs at once, and a destructive one with no question asks with its help.
  state_row_menu(ws, "berth", berth);
  MenuShows("Dredge;- Scuttle…;");
  state_menu_choose(ws, "Dredge");
  MenuClosed();
  RowIs("berth", berth, WHEELHOUSE_ACTING_IDLE);
  state_row_menu(ws, "berth", berth);
  state_menu_choose(ws, "Scuttle…");
  MenuShows("Cancel;Scuttle;");
  StateCheck(state_menu_says(ws, "Sinks what is moored there"));
  state_menu_choose(ws, "Cancel");
  MenuClosed();

  //- A section that lists a table: its rows' menus have the verbs of what they
  // list, and not those of the convoy it is about. The section is short, and
  // scrolled.
  {
    MenuWaitFor(!ui_box_is_nil(state_table_row_box(ws, "entry", "message:q01")) || !ui_box_is_nil(state_table_row_box(ws, "entry", "message:q14")));
    Rng2F32 first = {0};
    state_inbox_rows(scratch.arena, ws, &first);
    F32 row = dim_2f32(first).y;
    state_scroll(ws, center_2f32(first), 5.5f*row);
    wm_stub_focused = 1;
    // Two rows in the middle of those in view.
    char *all[] = {"message:q01", "message:q02", "message:q03", "message:q04", "message:q05", "message:q06", "message:q07", "message:q08",
                   "message:q09", "message:q10", "message:q11", "message:q12", "message:q13", "message:q14"};
    char *shown[ArrayCount(all)] = {0};
    U64 count = 0;
    for EachElement(i, all)
    {
      UI_Box *entry = state_table_row_box(ws, "entry", all[i]);
      if(!ui_box_is_nil(entry) && entry->rect.y0 > first.y0 + row) { shown[count++] = all[i]; }
    }
    StateCheck(count >= 3 && count < ArrayCount(all));
    char *asked = shown[0], *other = shown[1];
    if(state_table_row_box(ws, "entry", asked)->rect.y0 > state_table_row_box(ws, "entry", other)->rect.y0) { Swap(char *, asked, other); }
    CFG_ID home = ws->root_controlled_split_selected_workspace_id;

    state_table_row_menu(ws, other, 1);
    MenuShows("Open;- Answer…;Shred;");
    // Right-aligned to its ⋯.
    StateCheck(abs_f32(ws->ui->menus[0].root->rect.x1 - state_table_row_box(ws, "more", other)->rect.x1) <= 1.f);
    state_event(ws, (UI_Event){.kind = UI_EventKind_Press, .slot = UI_EventActionSlot_Cancel, .key = WM_Key_Esc});
    MenuClosed();
    StateCheck(ws->root_controlled_split_selected_workspace_id == home);

    // Refused, its row says why under it, and the next row is moved down.
    state_table_row_menu(ws, asked, 0);
    MenuShows("Open;- Answer…;Shred;");
    state_menu_choose(ws, "Answer…");
    MenuShows(";Cancel;Answer;");
    StateCheck(state_menu_says(ws, "Your answer") && state_menu_says(ws, "Says what you decided") && state_menu_says(ws, "Question "));
    state_window_frame(ws);
    state_type(ws, "The blue one");
    state_menu_choose(ws, "Answer");
    MenuClosed();
    MenuWaitFor(!ui_box_is_nil(state_box_labelled(ws, str8_lit("nobody waits for it"))));
    state_window_frame(ws);
    Rng2F32 said = state_box_labelled(ws, str8_lit("nobody waits for it"))->rect;
    StateCheck(said.y0 >= state_table_row_box(ws, "entry", asked)->rect.y1 && said.y1 <= state_table_row_box(ws, "entry", other)->rect.y0);
    // Its form has it, and what was typed.
    state_table_row_menu(ws, asked, 1);
    state_menu_choose(ws, "Answer…");
    MenuShows(";Cancel;Answer;");
    StateCheck(state_menu_says(ws, "nobody waits for it"));
    StateCheck(str8_match(uishell_text_box_text(&ws->sidebar->row_menu.acts.boxes[0]), str8_lit("The blue one"), 0));
    state_menu_choose(ws, "Cancel");
    MenuClosed();
    state_press(ws, center_2f32(state_table_row_box(ws, "said_read", asked)->rect));
    wm_stub_focused = 1;
    MenuWaitFor(ui_box_is_nil(state_box_labelled(ws, str8_lit("nobody waits for it"))));

    // One that asks nothing runs at once.
    state_table_row_menu(ws, asked, 0);
    state_menu_choose(ws, "Shred");
    MenuClosed();
    UIShell_SectionTable *table = uishell_section_tables;
    MenuWaitFor(wheelhouse_table_acting(table->table, uishell_sidebar_text(str8_cstring(asked)), 0) == WHEELHOUSE_ACTING_IDLE);
    StateCheck(ui_box_is_nil(state_table_row_box(ws, "said", asked)));

    // Open does what a click on the row does.
    state_table_row_menu(ws, other, 0);
    state_menu_choose(ws, "Open");
    MenuClosed();
    CFG_Node *opened = state_workspace_labelled(window, str8_lit("Inbox"));
    StateCheck(opened != &cfg_nil_node && ws->root_controlled_split_selected_workspace_id == opened->id);
    uishell_cmd("select_workspace", .window = window->id, .cfg = home);
    state_window_frame(ws);
  }

  //- With its fleet away the menu still opens, and what it runs is refused on
  // the row.
  state_open_subject(ws, str8_lit("convoy"), str8_cstring(going));
  state_flotillad_stop(daemon);
  MenuWaitFor(uishell_subscriptions.first->stale);
  state_row_menu(ws, "berth", berth);
  MenuShows("Dredge;- Scuttle…;");
  state_menu_choose(ws, "Dredge");
  MenuClosed();
  RowIs("berth", berth, WHEELHOUSE_ACTING_FAILED);
  StateCheck(state_row(ws, "berth", berth).refusal.len != 0);

  // A form is open on a message that will be gone when the fleet is back.
  {
    ui_select_state(ws->ui);
    Rng2F32 heading = ui_box_from_key(state_heading_key(str8_lit("inbox")))->rect;
    Vec2F32 at = v2f32(center_2f32(heading).x, heading.y1 + dim_2f32(heading).y);
    state_scroll(ws, at, -1000);
    if(ui_box_is_nil(state_table_row_box(ws, "entry", "message:q14"))) { state_scroll(ws, at, 1000); }
  }
  wm_stub_focused = 1;
  state_table_row_menu(ws, "message:q14", 0);
  state_menu_choose(ws, "Answer…");
  MenuShows(";Cancel;Answer;");
  state_window_frame(ws);
  state_type(ws, "Neither");

  //- Back, the convoy has landed: its workspace keeps its row, which can go.
  daemon = state_flotillad_start(cmd_line_string(cmdline, str8_lit("later_flotillad")), socket);
  // Its streams wait up to ten seconds between tries, which a person needn't.
  while(access((char *)socket.str, F_OK) != 0 && waitpid(daemon, 0, WNOHANG) == 0) { sleep_ms(5); }
  uishell_cmd("retry_subscriptions", .window = window->id);
  MenuWaitFor(!uishell_subscriptions.first->stale);
  MenuWaitFor(state_menu_says(ws, "It can't be done any more"));
  StateCheck(ui_box_is_nil(state_table_row_box(ws, "entry", "message:q14")));
  StateCheck(str8_match(uishell_text_box_text(&ws->sidebar->row_menu.acts.boxes[0]), str8_lit("Neither"), 0));
  state_menu_choose(ws, "Cancel");
  MenuClosed();
  state_row_menu(ws, "convoy", going);
  MenuShows("Open;Open in split;- Remove from sidebar;");
  state_menu_choose(ws, "Remove from sidebar");
  MenuClosed();
  MenuWaitFor(!state_find(ws->sidebar, str8_lit("convoy"), str8_cstring(going), &found));
  state_flotillad_stop(daemon);

  state_quit(ws);
  scratch_end(scratch);
  fprintf(stderr, "State behaviour (a row's menu): %u failures\n", state_failures);
  abort_self(state_failures ? 1 : 0);
}

#include "uishell/tests/home.c"

internal void
entry_point(CmdLine *cmdline)
{
  String8 dir = cmd_line_string(cmdline, str8_lit("state_dir"));
  if(!dir.size) { fprintf(stderr, "state behaviour needs --state_dir:DIR --user:FILE --dashboard:DIR\n"); abort_self(2); }
  // As --sidebar_fixture: the daily-driver sidebar with fixture facts.
  uishell_sidebar_fixture = 1;
  wm_init(cmdline); fp_init(); r_init(cmdline); fnt_init(); rd_init(cmdline);
  // Every registered Renderer except visualizers renders, and so do docked
  // sections when the sidebar is drawn (state_sidebar_draw).
  rd_state->headless_views = 1;
  rd_state->headless_sections = 1;
  Temp scratch = scratch_begin(0, 0);
  UI_Theme theme = {0};

  // --state_phase:save runs the scenario to its restart, saves as the
  // process does when it quits, and exits; --state_phase:restart is the
  // next launch, a fresh process against the same files, which writes the
  // state it opens with (fresh_restart.txt) and checks each workspace kept
  // the ID the save wrote (workspace_ids.txt).
  String8 phase = cmd_line_string(cmdline, str8_lit("state_phase"));
  String8 ids_path = push_str8f(scratch.arena, "%S/workspace_ids.txt", dir);
  StringJoin lines = {.sep = str8_lit("\n")};
  if(str8_match(phase, str8_lit("views_save"), 0) || str8_match(phase, str8_lit("views_restart"), 0))
  { state_views_phase(dir, phase, &theme); }
  if(str8_match(phase, str8_lit("restart"), 0))
  {
    // The producer, another process, reports what it did when the first
    // one quit.
    state_multi_state = "Landed"; state_chip_gone = 1;
    state_pump();
    RD_WindowState *ws = state_open_window(&theme);
    state_write(dir, "fresh_restart.txt");
    String8List ids_after = state_workspace_ids(scratch.arena);
    String8 ids = str8_list_join(scratch.arena, &ids_after, &lines);
    String8 saved = data_from_file_path(scratch.arena, ids_path);
    StateCheck(saved.size != 0);
    if(!str8_match(ids, saved, 0))
    { fprintf(stderr, "Workspace IDs changed across a fresh-process restart:\n%.*s\n->\n%.*s\n", str8_varg(saved), str8_varg(ids)); state_failures++; }
    state_quit(ws);
    scratch_end(scratch);
    fprintf(stderr, "State behaviour (fresh-process restart): %u failures\n", state_failures);
    abort_self(state_failures ? 1 : 0);
  }

  // --state_phase:migrate opens a profile as main wrote it before the core
  // kept workspaces' Life (#631): `lives_in` and `lives_with` on workspace
  // nodes, a `detached_workspace` node, and records without Life. It
  // writes the state it opens with (migrated.txt), which must be what main
  // opens it with, then quits, saving it.
  if(str8_match(phase, str8_lit("migrate"), 0))
  {
    state_multi_state = "Landed"; state_chip_gone = 1;
    state_pump();
    RD_WindowState *ws = state_open_window(&theme);
    state_write(dir, "migrated.txt");
    state_quit(ws);
    scratch_end(scratch);
    fprintf(stderr, "State behaviour (a profile from before Life): %u failures\n", state_failures);
    abort_self(state_failures ? 1 : 0);
  }

  if(str8_match(phase, str8_lit("follow"), 0)) { state_follow_phase(cmdline, &theme); }
  if(str8_match(phase, str8_lit("inbox"), 0)) { state_inbox_phase(cmdline, &theme); }
  if(str8_match(phase, str8_lit("row_menu"), 0)) { state_row_menu_phase(cmdline, &theme); }
  if(str8_match(phase, str8_lit("home"), 0)) { state_home_phase(cmdline, &theme); }

  //- First launch: rd_init queued the initial load of the (new) --user file.
  state_pump();
  RD_WindowState *ws = state_open_window(&theme);
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  UIShell_SidebarState *state = ws->sidebar;

  //- Local workspaces, one renamed, one with a terminal split beside its
  // editor and the output tab moved in with it.
  uishell_cmd("new_workspace", .window = window->id);
  uishell_cmd("new_workspace", .window = window->id);
  state_frame(ws);
  CFG_NodePtrList locals = cfg_node_child_list_from_string(scratch.arena, window, str8_lit("workspace"));
  StateCheck(locals.count == 2);
  CFG_Node *work = locals.first->v, *notes = locals.last->v;
  // No command renames a workspace; Workspace Settings sends its label.
  state_setting_edit(notes, str8_lit("label"), str8_lit("Notes"));
  RD_PanelTree tree = state_panels(scratch.arena, work);
  RD_PanelAddress editor_panel = tree.root->first->address, output_panel = tree.root->last->address;
  CFG_Node *output = rd_cfg_from_view(tree.root->last->tabs.first->v);
  uishell_cmd("build_tab", .window = window->id, .panel = editor_panel, .string = str8_lit("terminal"), .expr = str8_lit("make test"));
  state_frame(ws);
  // A new tab is the panel's last; its node sits among the panel's tabs.
  tree = state_panels(scratch.arena, work);
  CFG_Node *terminal = rd_cfg_from_view(rd_panel_node_from_id(tree.root, editor_panel.id)->tabs.last->v);
  StateCheck(str8_match(terminal->string, str8_lit("terminal"), 0));
  // A launch directory comes from a provider's recipe or hand editing; no
  // command sets one.
  cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, terminal, str8_lit("cwd")), str8_lit("/src/wheelhouse"));
  uishell_cmd("split_panel", .window = window->id, .panel = editor_panel, .view = rd_view_address_from_cfg(terminal),
              .dst_panel = editor_panel, .dir2 = Dir2_Down);
  state_frame(ws);
  RD_PanelAddress terminal_panel = rd_panel_from_cfg(terminal);
  StateCheck(!rd_panel_address_match(terminal_panel, editor_panel));
  // Moving the last tab out of a panel closes it.
  uishell_cmd("move_view", .window = window->id, .panel = output_panel, .view = rd_view_address_from_cfg(output),
              .dst_panel = terminal_panel, .prev_tab = rd_view_address_from_cfg(terminal));
  state_frame(ws);
  StateCheck(rd_panel_address_match(rd_panel_from_cfg(output), terminal_panel));
  // A Jackstay View in the other one.
  RD_PanelAddress notes_panel = state_panels(scratch.arena, notes).root->first->address;
  uishell_cmd("build_tab", .window = window->id, .panel = notes_panel, .string = str8_lit("jackstay"));
  state_frame(ws);
  tree = state_panels(scratch.arena, notes);
  CFG_Node *jackstay = rd_cfg_from_view(rd_panel_node_from_id(tree.root, notes_panel.id)->tabs.last->v);
  StateCheck(str8_match(jackstay->string, str8_lit("jackstay"), 0));
  // Its address field saves the endpoint on Connect; no command does.
  cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, jackstay, str8_lit("source_endpoint")), str8_lit("porthole-demo"));

  //- Subject workspaces opened from their rows: one whose layout the person
  // changes and whose subject then ends, one closed but kept, and one whose
  // subject the producer stops reporting while it is open.
  CFG_Node *multi = state_open_subject(ws, str8_lit("convoy"), str8_lit(StateMulti));
  tree = state_panels(scratch.arena, multi);
  CFG_Node *tools = rd_cfg_from_view(tree.root->last->tabs.last->v);
  uishell_cmd("focus_tab", .window = window->id, .panel = rd_panel_from_cfg(tools), .tab = rd_view_address_from_cfg(tools));
  state_frame(ws);
  CFG_Node *kept = state_open_subject(ws, str8_lit("session"), str8_lit(StateCoder));
  uishell_cmd("detach_workspace", .window = window->id, .cfg = kept->id);
  state_frame(ws);
  StateCheck(str8_match(kept->string, str8_lit("detached_workspace"), 0));
  CFG_Node *chip = state_open_subject(ws, str8_lit("session"), str8_lit(StateChip));
  state_frame(ws);

  //- Workspace Layouts (daily-driver.kdl): a session's agent on the left, its
  // shell left out until + shows it; closing the shell's tab leaves it out
  // again, its slot kept. A convoy has two layouts to choose between.
  {
    WheelhouseWorkspaceId chip_id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(chip));
    WheelhouseWorkspaceArrangement *arranged = wheelhouse_arrangement_get(state->core, chip_id, 0);
    StateCheck(arranged && arranged->has_layout && str8_match(uishell_sidebar_string(arranged->layout), str8_lit("agent-and-files"), 0));
    wheelhouse_arrangement_free(arranged);
    StateCheck(uishell_store_layouts(scratch.arena, chip).count == 1);
    String8Array unplaced = uishell_store_unplaced(scratch.arena, chip);
    StateCheck(unplaced.count == 1 && str8_match(unplaced.v[0], str8_lit("t:shell"), 0));
    StateCheck(str8_match(uishell_store_slot_title(unplaced.v[0]), str8_lit("shell"), 0));
    // The layout's weights (agents 3, files 2) are relative: the panels
    // share the workspace rather than spanning five times its width. The
    // files panel has no tab yet, so it takes none of it.
    {
      RD_Arrangement *layout = rd_arrangement_from_panel_owner(scratch.arena, rd_panel_owner_from_host(RD_PanelOwnerKind_Workspace, chip));
      StateCheck(rd_arrangement_problem(scratch.arena, layout).size == 0);
      StateCheck(layout->root->child_count == 2 &&
                 abs_f32(layout->root->first->weight - 1.f) < 0.0001f && layout->root->last->weight == 0);
    }
    // Its home, where showing it with no panel puts it (the tool strip's
    // click), is the files panel: its matchers' but for `hide`.
    arranged = wheelhouse_arrangement_get(state->core, chip_id, 0);
    B32 home_files = 0;
    for(U64 i = 0; arranged && i < arranged->note_count; i++)
    {
      WheelhouseNote *note = &arranged->notes[i];
      home_files |= note->kind == WHEELHOUSE_NOTE_UNPLACED && str8_match(uishell_sidebar_string(note->key), str8_lit("t:shell"), 0) &&
        str8_match(uishell_sidebar_string(note->panel), str8_lit("files"), 0);
    }
    StateCheck(home_files);
    wheelhouse_arrangement_free(arranged);
    // Shown in its home, the files panel, then closed: the layout planned
    // that panel, so it stays, empty, as the layout first made it (#445).
    RD_PanelID agents = rd_panel_from_cfg(state_slot_view(chip, str8_lit("primary"))).id;
    StateCheck(agents != 0);
    uishell_store_show_slot(chip, 0, str8_lit("t:shell"));
    state_frame(ws);
    CFG_Node *shell = state_slot_view(chip, str8_lit("t:shell"));
    StateCheck(shell != &cfg_nil_node);
    RD_PanelID files = rd_panel_from_cfg(shell).id;
    StateCheck(files != 0 && files != agents);
    StateCheck(uishell_store_unplaced(scratch.arena, chip).count == 0);
    state_check_committed(ws);
    uishell_store_remove(shell);
    state_frame(ws);
    state_frame(ws);
    StateCheck(state_slot_view(chip, str8_lit("t:shell")) == &cfg_nil_node);
    StateCheck(uishell_store_unplaced(scratch.arena, chip).count == 1);
    {
      RD_Arrangement *kept = rd_arrangement_live(uishell_store_owner(chip));
      RD_ArrangementPanel *files_panel = rd_arrangement_panel_from_id(kept, files);
      StateCheck(files_panel != &rd_nil_arrangement_panel && files_panel->tab_count == 0 && str8_match(files_panel->doc_id, str8_lit("files"), 0));
      StateCheck(rd_arrangement_panel_from_id(kept, agents) != &rd_nil_arrangement_panel);
    }
    state_check_committed(ws);
    WheelhouseSlots *chip_slots = wheelhouse_slots_get(state->core, chip_id, 0);
    StateCheck(uishell_store_slot_find(chip_slots, str8_lit("t:shell"), 0));
    wheelhouse_slots_free(chip_slots);
    state_check_committed(ws);

    //- The tool strip's layouts menu: "Reset layout" is offered when the
    // arrangement is only resized as well as when it is owned (#485), and
    // gives the layout's declared arrangement back either way.
    {
      // Resized: a soft weight override on the layout's agents panel, no
      // structural change, committed as the host does for a divider drag.
      uishell_store_reset_layout(chip);
      state_frame(ws);
      state_frame(ws);
      UIShell_WorkspaceLayouts layouts = uishell_store_layouts(scratch.arena, chip);
      StateCheck(!layouts.adjusted && !layouts.owned);
      WheelhouseWorkspaceArrangement *declared = wheelhouse_arrangement_get(state->core, chip_id, 0);
      StateCheck(declared && declared->doc.panel_count == 3 && !declared->owned && declared->flags == 0);
      WheelhouseDocPanel resized[3];
      for(U64 i = 0; declared && i < 3 && i < declared->doc.panel_count; i++) { resized[i] = declared->doc.panels[i]; }
      F64 declared_weight = resized[1].weight;
      resized[1].weight = declared_weight + 1.0;
      resized[2].weight = 1.0;
      WheelhouseArrangementDoc resized_doc = {resized, 3, 0, 0};
      char *resize_error = 0;
      WheelhouseWorkspaceArrangement *committed = wheelhouse_arrangement_commit(state->core, chip_id, &resized_doc, declared ? declared->generation : 0, &resize_error);
      StateCheck(committed && committed->status == WHEELHOUSE_COMMITTED && !committed->owned &&
                 (committed->flags & WHEELHOUSE_ARRANGEMENT_FLAG_RESIZED));
      wheelhouse_string_free(resize_error);
      wheelhouse_arrangement_free(committed);
      // The menu offers Reset for a resize alone (#485): `adjusted` without `owned`.
      layouts = uishell_store_layouts(scratch.arena, chip);
      StateCheck(layouts.adjusted && !layouts.owned);
      uishell_store_reset_layout(chip);
      WheelhouseWorkspaceArrangement *stored = wheelhouse_arrangement_get(state->core, chip_id, 0);
      StateCheck(stored && !stored->owned && !(stored->flags & WHEELHOUSE_ARRANGEMENT_FLAG_RESIZED) &&
                 stored->doc.panel_count == 3 && stored->doc.panels[1].weight == declared_weight);
      wheelhouse_arrangement_free(stored);
      wheelhouse_arrangement_free(declared);
      layouts = uishell_store_layouts(scratch.arena, chip);
      StateCheck(!layouts.adjusted && !layouts.owned);
      state_frame(ws);
      state_frame(ws);
      state_check_committed(ws);

      // Rearranged: the shell, shown, moves to the agents' panel.
      uishell_store_show_slot(chip, 0, str8_lit("t:shell"));
      state_frame(ws);
      state_frame(ws);
      CFG_Node *shell_view = state_slot_view(chip, str8_lit("t:shell"));
      StateCheck(shell_view != &cfg_nil_node);
      RD_PanelAddress agents_panel = state_panels(scratch.arena, chip).root->first->address;
      RD_PanelAddress files_panel = state_panels(scratch.arena, chip).root->last->address;
      CFG_Node *primary = state_slot_view(chip, str8_lit("primary"));
      uishell_cmd("move_view", .window = window->id, .panel = rd_panel_from_cfg(shell_view), .view = rd_view_address_from_cfg(shell_view),
                  .dst_panel = agents_panel, .prev_tab = rd_view_address_from_cfg(primary));
      state_frame(ws);
      state_frame(ws);
      shell_view = state_slot_view(chip, str8_lit("t:shell"));
      StateCheck(rd_panel_address_match(rd_panel_from_cfg(shell_view), agents_panel));

      // A panel added: the primary terminal splits out into a panel of its
      // own, and the person closes the empty files panel, the shell's home.
      uishell_cmd("split_panel", .window = window->id, .panel = agents_panel, .view = rd_view_address_from_cfg(primary),
                  .dst_panel = agents_panel, .dir2 = Dir2_Down);
      state_frame(ws);
      state_frame(ws);
      uishell_cmd("close_panel", .window = window->id, .panel = files_panel);
      state_frame(ws);
      state_frame(ws);
      stored = wheelhouse_arrangement_get(state->core, chip_id, 0);
      StateCheck(stored && stored->owned);
      wheelhouse_arrangement_free(stored);
      layouts = uishell_store_layouts(scratch.arena, chip);
      StateCheck(layouts.owned && layouts.adjusted);
      StateCheck(rd_arrangement_panel_from_id(rd_arrangement_live(uishell_store_owner(chip)), files_panel.id) == &rd_nil_arrangement_panel);
      primary = state_slot_view(chip, str8_lit("primary"));
      RD_PanelAddress extra_panel = rd_panel_from_cfg(primary);
      StateCheck(!rd_panel_address_match(extra_panel, agents_panel));

      // A Slot whose home panel is gone is shown in the first tabs panel,
      // though another remains: the agents' panel (the shell leaves it empty)
      // is first, the primary's the last.
      shell_view = state_slot_view(chip, str8_lit("t:shell"));
      StateCheck(rd_panel_address_match(rd_panel_from_cfg(shell_view), agents_panel));
      uishell_store_remove(shell_view);
      state_frame(ws);
      state_frame(ws);
      StateCheck(state_slot_view(chip, str8_lit("t:shell")) == &cfg_nil_node && uishell_store_unplaced(scratch.arena, chip).count == 1);
      {
        RD_Arrangement *two = rd_arrangement_live(uishell_store_owner(chip));
        U64 leaves = 0;
        RD_PanelID first_leaf = 0;
        for(RD_ArrangementPanel *p = two->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(two->root, p))
        {
          if(p->child_count != 0) { continue; }
          first_leaf = first_leaf ? first_leaf : p->id;
          leaves += 1;
        }
        StateCheck(leaves == 2 && first_leaf == agents_panel.id && rd_arrangement_panel_from_id(two, extra_panel.id)->tab_count == 1);
      }
      uishell_store_show_slot(chip, 0, str8_lit("t:shell"));
      state_frame(ws);
      state_frame(ws);
      shell_view = state_slot_view(chip, str8_lit("t:shell"));
      StateCheck(shell_view != &cfg_nil_node && rd_panel_address_match(rd_panel_from_cfg(shell_view), agents_panel));
      StateCheck(uishell_store_unplaced(scratch.arena, chip).count == 0);

      // Reset restores the declared arrangement: two panels, the shell
      // unplaced again, the files panel empty as the layout first made it.
      uishell_store_reset_layout(chip);
      state_frame(ws);
      state_frame(ws);
      stored = wheelhouse_arrangement_get(state->core, chip_id, 0);
      StateCheck(stored && !stored->owned && !(stored->flags & WHEELHOUSE_ARRANGEMENT_FLAG_RESIZED));
      wheelhouse_arrangement_free(stored);
      layouts = uishell_store_layouts(scratch.arena, chip);
      StateCheck(!layouts.owned && !layouts.adjusted);
      RD_Arrangement *reset = rd_arrangement_live(uishell_store_owner(chip));
      StateCheck(reset->root->child_count == 2);
      RD_ArrangementPanel *reset_files = rd_arrangement_panel_from_id(reset, reset->root->last->id);
      StateCheck(reset_files != &rd_nil_arrangement_panel && reset_files->tab_count == 0 && str8_match(reset_files->doc_id, str8_lit("files"), 0));
      StateCheck(state_slot_view(chip, str8_lit("t:shell")) == &cfg_nil_node && uishell_store_unplaced(scratch.arena, chip).count == 1);
      state_check_committed(ws);
    }

    CFG_Node *convoy = state_open_subject(ws, str8_lit("convoy"), str8_lit(UIShell_FixtureBuild));
    state_frame(ws);
    UIShell_WorkspaceLayouts layouts = uishell_store_layouts(scratch.arena, convoy);
    StateCheck(layouts.count == 2 && layouts.current == 0 && layouts.fallback == 0 && !layouts.owned);
    StateCheck(layouts.count == 2 && str8_match(layouts.names[1], str8_lit("live-only"), 0));
    uishell_cmd("next_workspace_layout", .window = window->id, .cfg = convoy->id);
    state_frame(ws);
    state_frame(ws);
    layouts = uishell_store_layouts(scratch.arena, convoy);
    StateCheck(layouts.current == 1);
    state_check_committed(ws);
    uishell_cmd("default_workspace_layout", .window = window->id, .cfg = convoy->id);
    state_frame(ws);
    state_frame(ws);
    StateCheck(uishell_store_layouts(scratch.arena, convoy).current == 0);
    state_check_committed(ws);
    // Chosen by name, then the empty name for the default, directly as the
    // layouts menu calls it.
    // (current == 1 fails if the name is ignored; current == 0 below, if the
    // empty name doesn't select the default.)
    uishell_store_choose_layout(convoy, str8_lit("live-only"));
    state_frame(ws);
    state_frame(ws);
    layouts = uishell_store_layouts(scratch.arena, convoy);
    StateCheck(layouts.current == 1 && layouts.fallback == 0);
    state_check_committed(ws);
    uishell_store_choose_layout(convoy, str8_zero());
    state_frame(ws);
    state_frame(ws);
    layouts = uishell_store_layouts(scratch.arena, convoy);
    StateCheck(layouts.current == 0 && layouts.fallback == 0);
    state_check_committed(ws);
    uishell_cmd("close_workspace", .window = window->id, .cfg = convoy->id);
    state_frame(ws);
  }
  state_multi_state = "Landed"; state_chip_gone = 1;
  state_producer(state);
  state_frame(ws);

  //- Sidebar: a convoy's issues hidden from its view menu, a project
  // collapsed, and the Workspaces group's rows reordered.
  {
    state_level_choose(ws, str8_lit("convoy"), str8_lit("project:p/convoy:build"), str8_lit("Show issues"));
    UIShell_SidebarNode project = {0};
    StateCheck(state_find(state, str8_lit("project"), str8_lit("project:p"), &project) && !project.collapsed);
    state_click(ws, uishell_sidebar_toggle_intent(project));
    // Row drops commit once the render ends: each row dropped first, in
    // turn, reverses the run, and the run's order is saved.
    U64 row = state_find_local(state, str8_lit("Notes"));
    StateCheck(row != WHEELHOUSE_NONE);
    String8 loop = push_str8_copy(scratch.arena, uishell_sidebar_loop_key(state, row));
    WheelhouseEntity *siblings = 0;
    U64 count = uishell_sidebar_siblings(scratch.arena, state, loop, &siblings);
    StateCheck(count >= 2);
    // Copied: each commit refreshes the model the run was read from.
    for(U64 i = 0; i < count; i++) { siblings[i] = uishell_sidebar_card_entity_copy(scratch.arena, siblings[i]); }
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_publish(state, &split);
    for(U64 i = 0; i < count; i++)
    {
      state->order_pending = 1;
      state->order_loop = loop;
      state->order_row = siblings[i];
      state->order_at = 1;
      state->order_index = 0;
      uishell_sidebar_order_commit(state);
    }
    state_frame(ws);
  }

  //- A section of one's own, with a workspace living in its group and a
  // pinned project.
  {
    CFG_Node *view = uishell_sidebar_new_section(state, window);
    StateCheck(view != &cfg_nil_node);
    String8 section = push_str8_copy(scratch.arena, uishell_sidebar_local_key_id(uishell_sidebar_section_key(view)));
    // Its name field opened; typing a name and Enter applies it.
    uishell_sidebar_local_rename_section(window, section, str8_lit("Builds"));
    state->rename_node = 0;
    UIShell_LocalGroup *group = uishell_sidebar_local_only_group(uishell_sidebar_local_section(window, section));
    StateCheck(group != 0);
    String8 group_id = push_str8_copy(scratch.arena, group->id);
    uishell_sidebar_make(window, (UIShell_MakeAction){UIShell_Make_Workspace, str8_lit("New workspace"), group_id}, str8_lit("Build logs"));
    state_frame(ws);
    // Pin on the project's hover card.
    UIShell_HoverCard card = {.subject = uishell_sidebar_entity(uishell_sidebar_host_provider, str8_lit("project"), str8_lit("project:p")),
                              .retained_label = str8_lit("Example project")};
    UIShell_LocalPin *pin = uishell_sidebar_card_pin(ws, &card, 0);
    StateCheck(pin && str8_match(pin->group->id, group_id, 0));
    state_frame(ws);
  }

  //- Docked sections: Git closed, Sessions collapsed.
  {
    String8 git = state_section_key(scratch.arena, state, str8_lit("Git"));
    CFG_Node *view = uishell_sidebar_region_view(window, git);
    StateCheck(view != &cfg_nil_node);
    RD_PanelAddress git_panel = rd_panel_from_cfg(view);
    uishell_cmd("close_tab", .window = window->id, .panel = rd_panel_from_cfg(view), .tab = rd_view_address_from_cfg(view));
    state_frame(ws);
    StateCheck(uishell_sidebar_region_view(window, git) == &cfg_nil_node);
    // Its panel went with it, and the core keeps the sidebar without it
    // (#358).
    StateCheck(!rd_panel_exists(git_panel) && !state_sidebar_has_empty_leaf(window));
    state_check_sidebar_committed(ws);
    // An empty leaf (a record from an older build) goes on the next frame,
    // and the commit after drops it too. No command makes one; the
    // arrangement is set directly.
    {
      RD_Arrangement *dock = rd_arrangement_from_panel_owner(scratch.arena, rd_panel_owner_from_host(RD_PanelOwnerKind_Sidebar, window));
      rd_arrangement_add(dock, dock->root->id, 0.1f);
      rd_arrangement_set(dock);
      StateCheck(state_sidebar_has_empty_leaf(window));
      state_frame(ws);
      state_frame(ws);
      StateCheck(!state_sidebar_has_empty_leaf(window));
      state_check_sidebar_committed(ws);
    }
    CFG_Node *attention = uishell_sidebar_region_view(window, state_section_key(scratch.arena, state, str8_lit("Builds")));
    StateCheck(attention != &cfg_nil_node);
    // The section header's disclosure.
    uishell_sidebar_section_set_collapsed(attention, 1);
    state_frame(ws);
    // The sidebar's panel tree, as its render builds and sizes it, sees the
    // collapse: Builds' leaf keeps only its header, and the leaves still
    // fill the sidebar.
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_dock_layout(&split);
    UIShell_WorkspaceMount mount = uishell_workspace_mount_from_sidebar(scratch.arena, window);
    RD_PanelNode *leaf = &rd_nil_panel_node;
    F32 sum = 0, header_h = 0;
    B32 collapsed = 0;
    UI_IconInfo icons = {0}; UI_AnimationInfo animation = {0}; UI_EventList events = {0};
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    UI_FontSize(11)
    {
      uishell_sidebar_size_panels(&split, &mount, r2f32p(0, 0, 300, 600));
      for(RD_PanelNode *p = mount.panel_tree.root->first; p != &rd_nil_panel_node; p = p->next)
      {
        sum += p->pct_of_parent;
        if(rd_view_address_match(p->selected_tab, rd_view_address_from_cfg(attention))) { leaf = p; }
      }
      collapsed = uishell_sidebar_panel_collapsed(leaf, uishell_sidebar_row_height(), &header_h);
    }
    ui_end_build();
    StateCheck(leaf != &rd_nil_panel_node && collapsed);
    StateCheck(abs_f32(leaf->pct_of_parent*600.f - header_h) < 1.f && abs_f32(sum-1.f) < .001f);
  }

  //- Presentation: the split local workspace visible, its terminal focused.
  uishell_cmd("select_workspace", .window = window->id, .cfg = work->id);
  uishell_cmd("focus_panel", .window = window->id, .panel = terminal_panel);
  state_frame(ws);
  state_write(dir, "before_restart.txt");
  String8List ids_before = state_workspace_ids(scratch.arena);
  StateCheck(ids_before.node_count == 8);
  if(str8_match(phase, str8_lit("save"), 0))
  {
    StateCheck(write_data_to_file_path(ids_path, str8_list_join(scratch.arena, &ids_before, &lines)));
    state_quit(ws);
    scratch_end(scratch);
    fprintf(stderr, "State behaviour (save for a fresh-process restart): %u failures\n", state_failures);
    abort_self(state_failures ? 1 : 0);
  }

  //- Restart.
  ws = state_restart(ws, &theme, str8_zero());
  state_write(dir, "after_restart.txt");

  //- The restart read every arrangement from the core's workspace records:
  // the presentation file it read holds no panel tree, only this device's
  // part of each (focus, labels, Target Resolutions), and each panel tree is
  // the document the core keeps.
  {
    String8 presentation = data_from_file_path(scratch.arena, uishell_dashboard.presentation_path);
    StateCheck(!state_saves_panel_tree(presentation));
    StateCheck(str8_find_needle(presentation, 0, str8_lit("arrangement_presentation"), 0) < presentation.size);
    state_check_committed(ws);
  }

  //- The sidebar's arrangement came back from the dashboard record: the
  // presentation file holds no dock and no closed sections, only this
  // device's part (collapse, sizes, focus), and the dock is the document
  // the core keeps.
  {
    String8 presentation = data_from_file_path(scratch.arena, uishell_dashboard.presentation_path);
    StateCheck(str8_find_needle(presentation, 0, str8_lit("control_views"), 0) == presentation.size);
    StateCheck(str8_find_needle(presentation, 0, str8_lit("section_positions"), 0) == presentation.size);
    StateCheck(str8_find_needle(presentation, 0, str8_lit("sidebar_presentation"), 0) < presentation.size);
    StateCheck(str8_find_needle(presentation, 0, str8_lit("section_collapsed"), 0) < presentation.size);
    state_check_sidebar_committed(ws);
  }

  //- Presentation State whose View or panel is nowhere (an older build's,
  // a hand edit's) isn't saved again; what Views and panels have is.
  {
    window = cfg_node_from_id(ws->cfg_id);
    CFG_Node *views = cfg_node_child_from_string_or_alloc(rd_state->cfg, window, RD_VIEW_PRESENTATION_ROOT);
    CFG_Node *stray_view = cfg_node_new(rd_state->cfg, views, str8_lit("window"));
    cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, stray_view, str8_lit("key")), str8_lit("u:9999"));
    cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, stray_view, str8_lit("label")), str8_lit("Stray view record"));
    CFG_Node *panels = cfg_node_child_from_string_or_alloc(rd_state->cfg, window, RD_PANEL_PRESENTATION_ROOT);
    CFG_Node *stray_panel = cfg_node_new(rd_state->cfg, panels, str8_lit("sidebar"));
    cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, stray_panel, str8_lit("panel")), str8_lit("9999"));
    cfg_node_new(rd_state->cfg, stray_panel, str8_lit("tabs_on_bottom"));
    rd_autosave();
    state_pump();
    String8 presentation = data_from_file_path(scratch.arena, uishell_dashboard.presentation_path);
    StateCheck(str8_find_needle(presentation, 0, str8_lit("Stray view record"), 0) == presentation.size);
    StateCheck(str8_find_needle(presentation, 0, str8_lit("panel: 9999"), 0) == presentation.size);
    StateCheck(str8_find_needle(presentation, 0, str8_lit("section_collapsed"), 0) < presentation.size);
  }

  //- A sidebar arrangement set and set back is no change: nothing is
  // committed, and a document the core moved meanwhile is followed, not
  // committed over.
  {
    window = cfg_node_from_id(ws->cfg_id);
    UIShell_SidebarState *state = ws->sidebar;
    RD_PanelOwner owner = rd_panel_owner_from_host(RD_PanelOwnerKind_Sidebar, window);
    state_frame(ws);
    U64 commits = state->sidebar_commits;
    RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, owner);
    RD_ArrangementPanel *p = a->root->first;
    StateCheck(p != &rd_nil_arrangement_panel);
    F32 weight = p->weight;
    for(U32 moved = 0; moved < 2 && p != &rd_nil_arrangement_panel; moved++)
    {
      p->weight = weight*0.5f;
      rd_arrangement_set(a);
      p->weight = weight;
      rd_arrangement_set(a);
      if(moved)
      {
        // The core's document moves: the same sections, two swapped.
        WheelhouseSidebarArrangement *stored = wheelhouse_sidebar_arrangement_get(state->core, 0);
        StateCheck(stored != 0);
        if(!stored) { break; }
        WheelhouseSidebarDoc doc = stored->doc;
        WheelhouseDocPanel *panels = push_array(scratch.arena, WheelhouseDocPanel, doc.dock.panel_count);
        MemoryCopy(panels, doc.dock.panels, sizeof(WheelhouseDocPanel)*doc.dock.panel_count);
        B32 swapped = 0;
        for(U64 i = 0; i < doc.dock.panel_count && !swapped; i++)
        for(U64 j = i+1; j < doc.dock.panel_count && !swapped; j++)
        {
          if(panels[i].kind != WHEELHOUSE_PANEL_TABS || panels[j].kind != WHEELHOUSE_PANEL_TABS || panels[i].parent != panels[j].parent ||
             panels[i].parent == WHEELHOUSE_NONE) { continue; }
          WheelhouseDocPanel t = panels[i]; panels[i] = panels[j]; panels[j] = t;
          swapped = 1;
        }
        StateCheck(swapped);
        doc.dock.panels = panels;
        char *error = 0;
        WheelhouseSidebarArrangement *after = wheelhouse_sidebar_arrangement_commit(state->core, &doc, stored->generation, &error);
        StateCheck(after && after->status == WHEELHOUSE_COMMITTED);
        wheelhouse_string_free(error);
        wheelhouse_sidebar_arrangement_free(after);
        wheelhouse_sidebar_arrangement_free(stored);
      }
      state_frame(ws);
      StateCheck(state->sidebar_commits == commits);
      state_check_sidebar_committed(ws);
    }
  }

  //- Every workspace, kept ones included, has the ID it had.
  String8List ids_after = state_workspace_ids(scratch.arena);
  StateCheck(ids_after.node_count == ids_before.node_count);
  for(String8Node *a = ids_before.first, *b = ids_after.first; a && b; a = a->next, b = b->next)
  {
    if(!str8_match(a->string, b->string, 0))
    { fprintf(stderr, "Workspace ID changed across restart: %.*s -> %.*s\n", str8_varg(a->string), str8_varg(b->string)); state_failures++; }
  }

  //- A divider drag reaches the core once, when it ends: no call while it
  // is in flight, one commit after, which is the one call committing the
  // workspace makes.
  {
    state = ws->sidebar;
    window = cfg_node_from_id(ws->cfg_id);
    CFG_Node *workspace = state_workspace_labelled(window, str8_lit("Workspace 1"));
    UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, workspace);
    RD_PanelNode *first = mount.panel_tree.root->first;
    RD_PanelAddress first_panel = first->address;
    F32 weight_before = state_weight(first_panel);
    U64 calls = state->store_calls, commits = state->store_commits;
    U64 owner_calls = state->store_owner_calls;
    rd_boundary_resize_begin(ui_key_from_string(ui_key_zero(), str8_lit("state_behaviour_drag")), &mount, first, first->next);
    for(U32 step = 1; step <= 4; step++)
    {
      rd_state->frame_index += 1;
      rd_boundary_resize_move(0.05f*step, 0.05f, 1);
      state_frame(ws);
      StateCheck(state->store_calls == calls && state->store_commits == commits);
    }
    rd_state->frame_index += 1;
    rd_boundary_resize_commit();
    state_frame(ws);
    StateCheck(state->store_commits == commits+1 && state->store_owner_calls == owner_calls+1);
    state_frame(ws);
    StateCheck(state->store_commits == commits+1);
    StateCheck(state_weight(first_panel) != weight_before);
    state_check_committed(ws);
  }

  //- A frame reads no workspace's Life: publishing workspaces follows the
  // core's one generation of them (#631), so frames that change nothing
  // make no call a workspace.
  {
    state = ws->sidebar;
    state_frame(ws);
    U64 reads = state->life_calls;
    for(U32 frame = 0; frame < 3; frame++)
    {
      rd_state->frame_index += 1;
      state_frame(ws);
    }
    StateCheck(state->life_calls == reads);
  }

  //- A layout's empty middle panel (#486) gets no boundary of its own, and
  // the panels either side of it share one: the core pairs each with the
  // next panel that has space, and dragging it moves weight between those two
  // only. The arrangement is set directly and put back before a frame.
  {
    state = ws->sidebar;
    window = cfg_node_from_id(ws->cfg_id);
    CFG_Node *workspace = state_workspace_labelled(window, str8_lit("Workspace 1"));
    RD_PanelOwner owner = rd_panel_owner_from_host(RD_PanelOwnerKind_Workspace, workspace);
    RD_Arrangement *original = rd_arrangement_from_panel_owner(scratch.arena, owner);
    RD_Arrangement *three = rd_arrangement_from_panel_owner(scratch.arena, owner);
    RD_PanelID left = three->root->first->id, right = three->root->last->id;
    StateCheck(three->root->child_count == 2);
    RD_PanelID middle = rd_arrangement_add(three, three->root->id, 0.1f);
    rd_arrangement_reorder(three, middle, left);
    rd_arrangement_panel_from_id(three, left)->weight = 0.5f;
    rd_arrangement_panel_from_id(three, middle)->weight = 0.f;
    rd_arrangement_panel_from_id(three, right)->weight = 0.5f;
    rd_arrangement_set(three);
    UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, workspace);
    RD_PanelNode *root = mount.panel_tree.root;
    RD_PanelNode *first = root->first, *empty = first->next, *last = root->last;
    StateCheck(root->child_count == 3 && first->address.id == left && empty->address.id == middle && last->address.id == right);
    // One boundary, between the outer two; none beside the empty panel.
    StateCheck(rd_panel_node_boundary_partner(root, first) == last);
    StateCheck(rd_panel_node_boundary_partner(root, empty) == &rd_nil_panel_node);
    StateCheck(rd_panel_node_boundary_partner(root, last) == &rd_nil_panel_node);
    rd_boundary_resize_begin(ui_key_from_string(ui_key_zero(), str8_lit("state_behaviour_empty_middle_drag")), &mount, first, last);
    rd_state->frame_index += 1;
    rd_boundary_resize_move(0.2f, 0.05f, 1);
    rd_state->frame_index += 1;
    rd_boundary_resize_commit();
    RD_PanelAddress left_panel = {owner, left}, middle_panel = {owner, middle}, right_panel = {owner, right};
    StateCheck(abs_f32(state_weight(left_panel) - 0.7f) < 0.0001f);
    StateCheck(abs_f32(state_weight(right_panel) - 0.3f) < 0.0001f);
    StateCheck(state_weight(middle_panel) == 0.f);
    rd_arrangement_set(original);
  }

  //- A sidebar divider drag reaches the core once, when it ends, sizes
  // and all: releasing it opts into sizes set by hand, as the boundary does.
  {
    state = ws->sidebar;
    window = cfg_node_from_id(ws->cfg_id);
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_dock_layout(&split);
    UIShell_WorkspaceMount mount = uishell_workspace_mount_from_sidebar(scratch.arena, window);
    RD_PanelNode *first = mount.panel_tree.root->first;
    RD_PanelAddress first_panel = first->address;
    F32 weight_before = state_weight(first_panel);
    U64 calls = state->store_calls, commits = state->sidebar_commits;
    rd_boundary_resize_begin(ui_key_from_string(ui_key_zero(), str8_lit("state_behaviour_sidebar_drag")), &mount, first, first->next);
    for(U32 step = 1; step <= 4; step++)
    {
      rd_state->frame_index += 1;
      rd_boundary_resize_move(0.05f*step, 0.05f, 1);
      state_frame(ws);
      StateCheck(state->store_calls == calls && state->sidebar_commits == commits);
    }
    rd_state->frame_index += 1;
    uishell_sidebar_manual_sizing(window, 1);
    rd_boundary_resize_commit();
    state_frame(ws);
    state_frame(ws);
    StateCheck(state->sidebar_commits == commits+1);
    StateCheck(state_weight(first_panel) != weight_before);
    state_check_sidebar_committed(ws);
  }

  //- A region the template drops (template drift, ADR 0013) keeps its
  // place, flagged, rather than disappearing; once the template has it
  // again, it is where it was.
  {
    state = ws->sidebar;
    window = cfg_node_from_id(ws->cfg_id);
    String8 daily = state_config(scratch.arena);
    U64 at = str8_find_needle(daily, 0, str8_lit("region \"tree\""), 0);
    U64 end = str8_find_needle(daily, at, str8_lit("\n"), 0);
    StateCheck(at < daily.size);
    String8 drifted = push_str8f(scratch.arena, "%S%S", str8_prefix(daily, at), str8_skip(daily, end+1));
    CFG_Node *tree = uishell_sidebar_region_view(window, str8_lit("tree"));
    StateCheck(tree != &cfg_nil_node);
    StateCheck(wheelhouse_configure(state->core, uishell_sidebar_text(drifted), 0));
    uishell_sidebar_refresh(state);
    state_frame(ws);
    StateCheck(uishell_sidebar_region_view(window, str8_lit("tree")) == tree && uishell_sidebar_section_gone(state, str8_lit("tree")));
    String8 text = state_sidebar_text(scratch.arena);
    String8 line = str8_lit("section \"Projects\" view=dashboard:\"tree\" selected");
    U64 shown = str8_find_needle(text, 0, line, 0);
    U64 shown_end = str8_find_needle(text, shown, str8_lit("\n"), 0);
    StateCheck(shown < text.size && str8_find_needle(str8_substr(text, r1u64(shown, shown_end)), 0, str8_lit(" flagged"), 0) < shown_end-shown);
    StateCheck(wheelhouse_configure(state->core, uishell_sidebar_text(daily), 0));
    uishell_sidebar_refresh(state);
    state_frame(ws);
    StateCheck(uishell_sidebar_region_view(window, str8_lit("tree")) == tree && !uishell_sidebar_section_gone(state, str8_lit("tree")));
    state_check_sidebar_committed(ws);
  }

  //- A slot showing a web page another frontend added (which the core
  // places at the next commit) gets its Handler's web View, at that page; one
  // whose content Wheelhouse can't show (a mail address) gets a placeholder
  // naming it. Both keep their View Specs.
  {
    state = ws->sidebar;
    window = cfg_node_from_id(ws->cfg_id);
    CFG_Node *workspace = state_workspace_labelled(window, str8_lit("Workspace 1"));
    WheelhouseWorkspaceId id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(workspace));
    WheelhouseViewSpec web = {0};
    web.content = WHEELHOUSE_SLOT_URL;
    web.url = uishell_sidebar_text(str8_lit("https://example.com/board"));
    web.has_presentation = 1;
    web.presentation = uishell_sidebar_text(str8_lit("web"));
    StateCheck(wheelhouse_slot_set(state->core, id, uishell_sidebar_text(str8_lit("u:web")), &web, WHEELHOUSE_REBIND_REPLACE, 0));
    WheelhouseViewSpec mail = {0};
    mail.content = WHEELHOUSE_SLOT_URL;
    mail.url = uishell_sidebar_text(str8_lit("mailto:team@example.com"));
    StateCheck(wheelhouse_slot_set(state->core, id, uishell_sidebar_text(str8_lit("u:mail")), &mail, WHEELHOUSE_REBIND_REPLACE, 0));
    // Any edit commits: the terminal tab selected.
    RD_PanelTree panels = state_panels(scratch.arena, workspace);
    CFG_Node *make = &cfg_nil_node;
    for(RD_PanelNode *p = panels.root; p != &rd_nil_panel_node; p = rd_panel_node_rec__depth_first_pre(panels.root, p).next)
    { for(RD_ViewAddressNode *t = p->tabs.first; t; t = t->next) { if(str8_match(rd_cfg_from_view(t->v)->string, str8_lit("terminal"), 0)) { make = rd_cfg_from_view(t->v); } } }
    StateCheck(make != &cfg_nil_node);
    uishell_cmd("focus_tab", .window = window->id, .panel = rd_panel_from_cfg(make), .tab = rd_view_address_from_cfg(make));
    state_frame(ws);
    state_frame(ws);
    String8 text = state_workspaces_text(scratch.arena);
    StateCheck(str8_find_needle(text, 0, str8_lit("tab web view=workspace:\"u:web\" url=\"https://example.com/board\""), 0) < text.size);
    StateCheck(str8_find_needle(text, 0, str8_lit("tab placeholder view=workspace:\"u:mail\" content=\"mailto:team@example.com\""), 0) < text.size);
    state_check_committed(ws);
    WheelhouseSlots *slots = wheelhouse_slots_get(state->core, id, 0);
    WheelhouseSlot slot = {0};
    StateCheck(uishell_store_slot_find(slots, str8_lit("u:web"), &slot) && slot.spec.content == WHEELHOUSE_SLOT_URL &&
               str8_match(uishell_sidebar_string(slot.spec.url), str8_lit("https://example.com/board"), 0));
    StateCheck(uishell_store_slot_find(slots, str8_lit("u:mail"), &slot) && slot.spec.content == WHEELHOUSE_SLOT_URL &&
               str8_match(uishell_sidebar_string(slot.spec.url), str8_lit("mailto:team@example.com"), 0));
    wheelhouse_slots_free(slots);
  }

  //- A commit made against a generation that has moved since (here another
  // host committed in between) is made again at the new generation, by the
  // core in the same call: the edit is kept, whole.
  {
    state = ws->sidebar;
    window = cfg_node_from_id(ws->cfg_id);
    CFG_Node *workspace = state_workspace_labelled(window, str8_lit("Workspace 1"));
    WheelhouseWorkspaceId id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(workspace));
    WheelhouseWorkspaceArrangement *stored = wheelhouse_arrangement_get(state->core, id, 0);
    U64 count = stored ? stored->doc.panel_count : 0, children = 0;
    WheelhouseDocPanel *panels = push_array(scratch.arena, WheelhouseDocPanel, count+1);
    for(U64 i = 0; i < count; i++)
    {
      panels[i] = stored->doc.panels[i];
      if(panels[i].parent == 0) { panels[i].weight = 0.5; children++; }
    }
    StateCheck(children == 2);
    WheelhouseWorkspaceArrangement *committed = wheelhouse_arrangement_commit(state->core, id, &(WheelhouseArrangementDoc){panels, count},
                                                                            stored ? stored->generation : 0, 0);
    StateCheck(committed && committed->status == WHEELHOUSE_COMMITTED);
    wheelhouse_arrangement_free(committed);
    wheelhouse_arrangement_free(stored);
    RD_PanelTree tree = state_panels(scratch.arena, workspace);
    RD_PanelAddress first_panel = tree.root->first->address;
    F32 weight = state_weight(first_panel);
    CFG_Node *other = rd_cfg_from_view(rd_view_address_match(tree.root->first->tabs.first->v, tree.root->first->selected_tab) ? tree.root->first->tabs.last->v : tree.root->first->tabs.first->v);
    U64 commits = state->store_commits;
    uishell_cmd("focus_tab", .window = window->id, .panel = first_panel, .tab = rd_view_address_from_cfg(other));
    state_frame(ws);
    StateCheck(state->store_commits == commits+1);
    StateCheck(state_weight(first_panel) == weight && rd_view_is_selected(rd_view_address_from_cfg(other)));
    state_check_committed(ws);
  }

  //- A subject publishing an opening recipe has a Suggested Layout of its
  // own: its terminal is the provider's `primary` slot, which follows the
  // provider, so Wheelhouse never sets its spec and keeps what it runs on
  // this device.
  {
    CFG_Node *governor = state_open_subject(ws, str8_lit("convoy"), str8_lit(StateReadiness));
    state = ws->sidebar;
    state_frame(ws);
    CFG_Node *primary = state_slot_view(governor, str8_lit("primary"));
    StateCheck(primary != &cfg_nil_node);
    StateCheck(cfg_node_child_from_string(primary, str8_lit("follows_provider")) != &cfg_nil_node);
    WheelhouseSlots *slots = wheelhouse_slots_get(state->core, uishell_sidebar_workspace(uishell_workspace_id_from_cfg(governor)), 0);
    WheelhouseSlot slot = {0};
    StateCheck(uishell_store_slot_find(slots, str8_lit("primary"), &slot) && slot.in_baseline && !slot.detached &&
               slot.spec.content == WHEELHOUSE_SLOT_FACET);
    wheelhouse_slots_free(slots);
    state_check_committed(ws);
    // Back to the workspace that was visible.
    window = cfg_node_from_id(ws->cfg_id);
    uishell_cmd("select_workspace", .window = window->id, .cfg = state_workspace_labelled(window, str8_lit("Workspace 1"))->id);
    state_frame(ws);
  }

  //- A subject whose Suggested Layout arranges its workspace: it opens as
  // the provider arranges it, and every slot, not just `primary`, goes
  // through the core's plan: planned, applied, completed.
  CFG_Node *reviewer = &cfg_nil_node;
  {
    state_reviewer_partner = state_reviewer_watch = 1;
    state = ws->sidebar;
    state_producer(state);
    state_frame(ws);
    reviewer = state_open_subject(ws, str8_lit("session"), str8_lit(StateCritic));
    state_frame(ws);
    state_frame(ws);
    String8 text = state_workspaces_text(scratch.arena);
    String8 expected = str8_lit("workspace \"critic\" subject=session/" StateCritic "\n"
                                "      panel split=x\n"
                                "        panel weight=0.50\n"
                                "          tab terminal \"critic\" view=workspace:\"primary\" command=\"exec /bin/sh\" selected\n"
                                "          tab terminal view=workspace:\"partner\" command=\"attach partner 1\"\n"
                                "          tab terminal view=workspace:\"watch\" command=\"attach watch 1\"\n"
                                "          tab terminal \"critic\" view=workspace:\"t:shell\" command=\"exec \\\"$SHELL\\\" -l\"\n"
                                "        panel weight=0.50\n"
                                "          tab terminal view=workspace:\"log\" command=\"tail -f build.log\" selected");
    StateCheck(str8_find_needle(text, 0, expected, 0) < text.size);
    if(str8_find_needle(text, 0, expected, 0) == text.size) { fprintf(stderr, "workspaces:\n%.*s\n", str8_varg(text)); }
    CFG_Node *partner = state_slot_view(reviewer, str8_lit("partner"));
    StateCheck(cfg_node_child_from_string(partner, str8_lit("follows_provider")) != &cfg_nil_node);
    StateCheck(state_slot_plan(state, reviewer, str8_lit("partner"), partner, 0) == WHEELHOUSE_CONTENT_CURRENT);
    StateCheck(state_slot_plan(state, reviewer, str8_lit("log"), state_slot_view(reviewer, str8_lit("log")), 0) == WHEELHOUSE_CONTENT_CURRENT);
    state_check_committed(ws);
  }

  //- A keep-previous slot rebinds to its provider's new target, and the
  // instance it replaced stays reachable, in the tab beside it, until the
  // user releases it.
  {
    state_reviewer_partner = 2;
    state_producer(state);
    state_frame(ws);
    state_frame(ws);
    CFG_Node *partner = state_slot_view(reviewer, str8_lit("partner"));
    CFG_Node *previous = state_previous_view(reviewer, str8_lit("partner"));
    StateCheck(str8_match(rd_expr_from_cfg(partner), str8_lit("attach partner 2"), 0));
    StateCheck(previous != &cfg_nil_node && rd_panel_address_match(rd_panel_from_cfg(previous), rd_panel_from_cfg(partner)) &&
               str8_match(rd_expr_from_cfg(previous), str8_lit("attach partner 1"), 0));
    B32 has_previous = 0;
    StateCheck(state_slot_plan(state, reviewer, str8_lit("partner"), partner, &has_previous) == WHEELHOUSE_CONTENT_CURRENT && has_previous);
    StateCheck(state_offers(previous, UIShell_SlotAction_ReleasePrevious) && state_offers(partner, UIShell_SlotAction_ReleasePrevious));
    // The document has the Slot once: the previous instance isn't one.
    state_check_committed(ws);
    // Rebinding again before the user releases it keeps one previous
    // instance, the one just replaced; the older one closes.
    for(U32 target = 22; target != 0; target = target == 22 ? 2 : 0)
    {
      state_reviewer_partner = target;
      state_producer(state);
      state_frame(ws);
      state_frame(ws);
      U32 shown = 0;
      String8 replaced = target == 22 ? str8_lit("attach partner 2") : str8_lit("attach partner 22");
      partner = state_slot_view(reviewer, str8_lit("partner"));
      previous = state_previous_view(reviewer, str8_lit("partner"));
      StateCheck(str8_match(rd_expr_from_cfg(previous), replaced, 0));
      RD_PanelAddress partner_panel = rd_panel_from_cfg(partner);
      for(RD_ArrangementTab *tab = rd_arrangement_panel_from_id(rd_arrangement_live(partner_panel.owner), partner_panel.id)->first_tab; tab; tab = tab->next)
      { shown += str8_match(uishell_store_previous_of(rd_cfg_from_view(tab->view)), str8_lit("partner"), 0); }
      StateCheck(shown == 1);
    }
    uishell_store_act(previous, UIShell_SlotAction_ReleasePrevious);
    state_frame(ws);
    StateCheck(state_previous_view(reviewer, str8_lit("partner")) == &cfg_nil_node);
    StateCheck(state_slot_plan(state, reviewer, str8_lit("partner"), partner, &has_previous) == WHEELHOUSE_CONTENT_CURRENT && !has_previous);
  }

  //- The Slot Host (docs/design/subject-workspaces.md): a live instance
  // whose content stops resolving keeps running, marked unverified, and is
  // current again once it resolves; a Slot with no instance yet waits, its
  // placeholder drawn instead of its Renderer, and fills in on its own once
  // its content resolves.
  {
    CFG_Node *partner = state_slot_view(reviewer, str8_lit("partner"));
    String8 attached = push_str8_copy(scratch.arena, rd_expr_from_cfg(partner));
    state_reviewer_partner_state = "pending";
    state_producer(state);
    state_frame(ws);
    state_frame(ws);
    partner = state_slot_view(reviewer, str8_lit("partner"));
    WH_ViewContext ctx = wh_view_context_from_view(scratch.arena, rd_view_address_from_cfg(partner), wh_renderer_from_name(partner->string), 0, r2f32p(0, 0, 640, 384));
    StateCheck(str8_match(rd_expr_from_cfg(partner), attached, 0) && state_previous_view(reviewer, str8_lit("partner")) == &cfg_nil_node);
    StateCheck(state_slot_plan(state, reviewer, str8_lit("partner"), partner, 0) == WHEELHOUSE_CONTENT_UNAVAILABLE);
    StateCheck((ctx.status & WH_SlotStatus_Unverified) && !(ctx.status & WH_SlotStatus_Waiting) && ctx.wait == WH_SlotWait_Unavailable);
    StateCheck(str8_match(uishell_slot_badge(scratch.arena, partner), str8_lit("unverified"), 0));
    state_reviewer_partner_state = "ready";
    state_producer(state);
    state_frame(ws);
    state_frame(ws);
    partner = state_slot_view(reviewer, str8_lit("partner"));
    ctx = wh_view_context_from_view(scratch.arena, rd_view_address_from_cfg(partner), wh_renderer_from_name(partner->string), 0, r2f32p(0, 0, 640, 384));
    StateCheck(str8_match(rd_expr_from_cfg(partner), attached, 0) && !(ctx.status & (WH_SlotStatus_Unverified|WH_SlotStatus_Waiting)));
    StateCheck(state_slot_plan(state, reviewer, str8_lit("partner"), partner, 0) == WHEELHOUSE_CONTENT_CURRENT);
    StateCheck(!str8_match(uishell_slot_badge(scratch.arena, partner), str8_lit("unverified"), 0));

    // A Slot whose View has nothing to show yet, a facet its provider hasn't
    // resolved, waits: its placeholder is drawn instead of a terminal.
    state_reviewer_pair = 1;
    state_reviewer_pair_state = "pending";
    state_producer(state);
    state_frame(ws);
    state_frame(ws);
    CFG_Node *pair = state_slot_view(reviewer, str8_lit("pair"));
    RD_ViewAddress pair_address = rd_view_address_from_cfg(pair);
    WH_Renderer *pair_renderer = wh_renderer_from_name(pair->string);
    StateCheck(pair != &cfg_nil_node && str8_match(pair->string, str8_lit("terminal"), 0) && rd_expr_from_cfg(pair).size == 0);
    StateCheck(state_slot_plan(state, reviewer, str8_lit("pair"), pair, 0) == WHEELHOUSE_CONTENT_UNAVAILABLE);
    ctx = wh_view_context_from_view(scratch.arena, pair_address, pair_renderer, 0, r2f32p(0, 0, 640, 384));
    StateCheck((ctx.status & WH_SlotStatus_Waiting) && ctx.wait == WH_SlotWait_Unavailable);
    WH_SlotPlaceholder words = wh_slot_placeholder_from_ctx(scratch.arena, pair_renderer, &ctx);
    StateCheck(str8_match(words.title, str8_lit("This isn't ready yet"), 0));
    // When the core names why it waits, the placeholder says that instead; with
    // no reason the words above stand.
    uishell_store_set_setting(pair, str8_lit("wait_title"), str8_lit("This host doesn't trust this machine"));
    uishell_store_set_setting(pair, str8_lit("wait_detail"), str8_lit("The Tender on feta doesn't trust this machine."));
    words = wh_slot_placeholder_from_ctx(scratch.arena, pair_renderer, &ctx);
    StateCheck(str8_match(words.title, str8_lit("This host doesn't trust this machine"), 0) &&
               str8_find_needle(words.detail, 0, str8_lit("feta"), 0) < words.detail.size);
    uishell_store_drop_setting(pair, str8_lit("wait_title"));
    uishell_store_drop_setting(pair, str8_lit("wait_detail"));
    words = wh_slot_placeholder_from_ctx(scratch.arena, pair_renderer, &ctx);
    StateCheck(str8_match(words.title, str8_lit("This isn't ready yet"), 0));
    // Each wait has its own words; a failed one says how to recover.
    WH_ViewContext waited = ctx;
    waited.wait = WH_SlotWait_Held;
    StateCheck(str8_match(wh_slot_placeholder_from_ctx(scratch.arena, pair_renderer, &waited).title, str8_lit("This terminal is held"), 0));
    waited.wait = WH_SlotWait_Failed;
    words = wh_slot_placeholder_from_ctx(scratch.arena, pair_renderer, &waited);
    StateCheck(str8_match(words.title, str8_lit("This terminal couldn't start"), 0) && str8_find_needle(words.detail, 0, str8_lit("Retry"), 0) < words.detail.size);
    // Commands sent to it are held, and replayed once it shows.
    RD_ViewState *vs = rd_view_state_from_view(pair_address);
    UIShell_CmdList *frame_cmds = &rd_state->cmds[rd_state->cmds_gen%ArrayCount(rd_state->cmds)];
    UIShell_CmdList frame_saved = *frame_cmds;
    MemoryZeroStruct(frame_cmds);
    UIShell_RegsScope(.view = pair_address)
    {
      uishell_cmd_list_push_new(scratch.arena, frame_cmds, str8_lit("page_down"), uishell_regs());
      wh_slot_host_hold_cmds(vs);
    }
    *frame_cmds = frame_saved;
    StateCheck(vs->held_cmds && vs->held_cmds->count == 1);
    // Once its content resolves it fills in, in place, on its own.
    state_reviewer_pair_state = "ready";
    state_producer(state);
    state_frame(ws);
    state_frame(ws);
    pair = state_slot_view(reviewer, str8_lit("pair"));
    ctx = wh_view_context_from_view(scratch.arena, pair_address, pair_renderer, 0, r2f32p(0, 0, 640, 384));
    StateCheck(rd_cfg_from_view(pair_address) == pair && str8_match(rd_expr_from_cfg(pair), str8_lit("attach pair 1"), 0));
    StateCheck(!(ctx.status & (WH_SlotStatus_Waiting|WH_SlotStatus_Unverified)));
    StateCheck(state_slot_plan(state, reviewer, str8_lit("pair"), pair, 0) == WHEELHOUSE_CONTENT_CURRENT);
    U64 queued = rd_state->cmds[0].count;
    wh_slot_host_replay_cmds(vs);
    StateCheck(vs->held_cmds == 0 && rd_state->cmds[0].count == queued+1 &&
               str8_match(rd_state->cmds[0].last->cmd.name, str8_lit("page_down"), 0) &&
               rd_view_address_match(rd_state->cmds[0].last->cmd.regs->view, pair_address));
    // Content of a View's own (a terminal opened from a recipe, as `log`)
    // shows whatever its plan says, as it always has.
    CFG_Node *log = state_slot_view(reviewer, str8_lit("log"));
    StateCheck(!uishell_store_view_unfilled(log));
    state_reviewer_pair = 0;
    state_producer(state);
    state_frame(ws);
    state_frame(ws);
    StateCheck(state_slot_view(reviewer, str8_lit("pair")) == &cfg_nil_node);
    state_check_committed(ws);
  }

  //- A subject's workspace always opens (#415): a session with no opening
  // recipe opens on its primary Slot, which waits rather than start a shell,
  // fills in once the recipe arrives, and stays, unverified, when it goes.
  {
    state_bare = StateBare_NoRecipe;
    state_producer(state);
    state_frame(ws);
    Rng2F32 rect = r2f32p(0, 0, 640, 384);
    CFG_Node *previous = cfg_node_from_id(ws->root_controlled_split_selected_workspace_id);
    // It waits from the frame it opens in, before the store keys its View.
    UIShell_SidebarNode row = {0};
    StateCheck(state_find(state, str8_lit("session"), str8_lit(StateBareSession), &row) && row.state == WHEELHOUSE_LATENT && row.openable);
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_perform(state, &split, uishell_sidebar_activate_intent(row));
    CFG_Node *bare = cfg_node_from_id(ws->root_controlled_split_selected_workspace_id);
    StateCheck(str8_match(cfg_node_child_from_string(bare, str8_lit("sidebar_entity_id"))->first->string, str8_lit(StateBareSession), 0));
    CFG_Node *primary = rd_cfg_from_view(state_panels(scratch.arena, bare).root->tabs.first->v);
    RD_ViewAddress address = rd_view_address_from_cfg(primary);
    WH_Renderer *renderer = wh_renderer_from_name(primary->string);
    WH_ViewContext ctx = wh_view_context_from_view(scratch.arena, address, renderer, 0, rect);
    StateCheck(uishell_store_setting(primary, str8_lit("slot")).size == 0 && (ctx.status & WH_SlotStatus_Waiting));
    state_frame(ws);
    state_frame(ws);
    primary = state_slot_view(bare, str8_lit("primary"));
    address = rd_view_address_from_cfg(primary);
    StateCheck(primary != &cfg_nil_node && rd_expr_from_cfg(primary).size == 0 && uishell_store_view_unfilled(primary));
    StateCheck(state_slot_plan(state, bare, str8_lit("primary"), primary, 0) == WHEELHOUSE_CONTENT_UNAVAILABLE);
    ctx = wh_view_context_from_view(scratch.arena, address, renderer, 0, rect);
    StateCheck((ctx.status & WH_SlotStatus_Waiting) && ctx.wait == WH_SlotWait_Unavailable);
    StateCheck(str8_match(wh_slot_placeholder_from_ctx(scratch.arena, renderer, &ctx).title, str8_lit("This isn't ready yet"), 0));
    state_bare = StateBare_Recipe;
    state_producer(state);
    state_frame(ws);
    state_frame(ws);
    primary = state_slot_view(bare, str8_lit("primary"));
    ctx = wh_view_context_from_view(scratch.arena, address, renderer, 0, rect);
    StateCheck(rd_cfg_from_view(address) == primary && str8_match(rd_expr_from_cfg(primary), str8_lit("attach bare"), 0));
    StateCheck(!(ctx.status & (WH_SlotStatus_Waiting|WH_SlotStatus_Unverified)));
    StateCheck(state_slot_plan(state, bare, str8_lit("primary"), primary, 0) == WHEELHOUSE_CONTENT_CURRENT);
    state_bare = StateBare_NoRecipe;
    state_producer(state);
    state_frame(ws);
    state_frame(ws);
    primary = state_slot_view(bare, str8_lit("primary"));
    ctx = wh_view_context_from_view(scratch.arena, address, renderer, 0, rect);
    StateCheck(str8_match(rd_expr_from_cfg(primary), str8_lit("attach bare"), 0) && (ctx.status & WH_SlotStatus_Unverified));
    uishell_cmd("close_workspace", .window = window->id, .cfg = bare->id);
    state_frame(ws);
    state_bare = StateBare_Retracted;
    state_producer(state);
    state_frame(ws);
    ws->root_controlled_split_selected_workspace_id = previous->id;
    state_frame(ws);
    state_check_committed(ws);
  }

  //- An ask slot waits for the user: the View says what it would show, and
  // updates only when told to; declining keeps what it shows.
  {
    state_reviewer_watch = 2;
    state_producer(state);
    state_frame(ws);
    CFG_Node *watch = state_slot_view(reviewer, str8_lit("watch"));
    StateCheck(str8_match(rd_expr_from_cfg(watch), str8_lit("attach watch 1"), 0));
    StateCheck(str8_match(uishell_store_setting(watch, str8_lit("asks")), str8_lit("attach watch 2"), 0));
    StateCheck(state_offers(watch, UIShell_SlotAction_Update) && state_offers(watch, UIShell_SlotAction_Decline));
    StateCheck(state_slot_plan(state, reviewer, str8_lit("watch"), watch, 0) == WHEELHOUSE_CONTENT_UPDATING);
    uishell_store_act(watch, UIShell_SlotAction_Update);
    state_frame(ws);
    watch = state_slot_view(reviewer, str8_lit("watch"));
    StateCheck(str8_match(rd_expr_from_cfg(watch), str8_lit("attach watch 2"), 0) && !state_offers(watch, UIShell_SlotAction_Update));
    StateCheck(state_slot_plan(state, reviewer, str8_lit("watch"), watch, 0) == WHEELHOUSE_CONTENT_CURRENT);
    state_reviewer_watch = 3;
    state_producer(state);
    state_frame(ws);
    uishell_store_act(watch, UIShell_SlotAction_Decline);
    state_frame(ws);
    StateCheck(str8_match(rd_expr_from_cfg(watch), str8_lit("attach watch 2"), 0) && !state_offers(watch, UIShell_SlotAction_Update));
    StateCheck(state_slot_plan(state, reviewer, str8_lit("watch"), watch, 0) == WHEELHOUSE_CONTENT_FAILED);
  }

  //- A View Spec another host changes reaches the View already open,
  // without a restart.
  {
    window = cfg_node_from_id(ws->cfg_id);
    CFG_Node *workspace = state_workspace_labelled(window, str8_lit("Workspace 1"));
    CFG_Node *make = state_slot_view(workspace, str8_lit("u:3"));
    StateCheck(str8_match(rd_expr_from_cfg(make), str8_lit("make test"), 0));
    WheelhouseViewSpec check = {0};
    check.content = WHEELHOUSE_SLOT_COMMAND;
    check.command = uishell_sidebar_text(str8_lit("make check"));
    check.has_cwd = 1;
    check.cwd = uishell_sidebar_text(str8_lit("/src/wheelhouse"));
    check.has_presentation = 1;
    check.presentation = uishell_sidebar_text(str8_lit("terminal"));
    StateCheck(wheelhouse_slot_set(state->core, uishell_sidebar_workspace(uishell_workspace_id_from_cfg(workspace)),
                                  uishell_sidebar_text(str8_lit("u:3")), &check, WHEELHOUSE_REBIND_REPLACE, 0));
    state_frame(ws);
    StateCheck(state_slot_view(workspace, str8_lit("u:3")) == make && str8_match(rd_expr_from_cfg(make), str8_lit("make check"), 0));
    state_check_committed(ws);
  }

  //- A View Spec's argv reaches the program as it is: the terminal runs the
  // View's command line, as its first build launches it, and the program
  // gets each argument verbatim, shell metacharacters and all. Saving the
  // workspace keeps the slot's argv.
  {
    window = cfg_node_from_id(ws->cfg_id);
    CFG_Node *workspace = state_workspace_labelled(window, str8_lit("Workspace 1"));
    WheelhouseWorkspaceId id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(workspace));
    // The program: its arguments after the first, each ended by a NUL, into
    // the file its first names.
    String8 program = push_str8f(scratch.arena, "%S/print-argv", dir);
    String8 out = push_str8f(scratch.arena, "%S/argv.out", dir);
    write_data_to_file_path(program, str8_lit("#!/bin/sh\nout=$1; shift\nfor a; do printf '%s\\0' \"$a\"; done > \"$out.tmp\" && mv \"$out.tmp\" \"$out\"\n"));
    chmod((char *)push_str8_copy(scratch.arena, program).str, 0755);
    String8 args[] = {program, out, str8_lit("a b"), str8_lit("$HOME"), str8_lit("'q'"), str8_lit(";"), str8_lit("*"),
                      str8_lit("\"x\" \\ y"), str8_lit("`id` $(id) & | < > ( ) # ~ !"), str8_lit("")};
    WheelhouseText argv[ArrayCount(args)];
    for(U64 i = 0; i < ArrayCount(args); i++) { argv[i] = uishell_sidebar_text(args[i]); }
    WheelhouseViewSpec spec = {0};
    spec.content = WHEELHOUSE_SLOT_COMMAND;
    spec.argv = argv;
    spec.argc = ArrayCount(argv);
    spec.has_cwd = 1;
    spec.cwd = uishell_sidebar_text(dir);
    spec.has_presentation = 1;
    spec.presentation = uishell_sidebar_text(str8_lit("terminal"));
    StateCheck(wheelhouse_slot_set(state->core, id, uishell_sidebar_text(str8_lit("u:3")), &spec, WHEELHOUSE_REBIND_REPLACE, 0));
    state_frame(ws);
    CFG_Node *view = state_slot_view(workspace, str8_lit("u:3"));
    String8 command = rd_expr_from_cfg(view), cwd = uishell_store_setting(view, str8_lit("cwd"));
    StateCheck(str8_match(cwd, dir, 0));
    cleat_provider_desc pd = {.abi_version = CLEAT_PROVIDER_ABI_VERSION, .backend = CLEAT_PROVIDER_BACKEND_IN_PROCESS};
    cleat_provider *provider = cleat_provider_open(&pd);
    cleat_session_desc sd = {.cols = 80, .rows = 24, .cell_width_px = 8, .cell_height_px = 16, .vt_engine = CLEAT_PROVIDER_VT_PASSTHROUGH,
                             .command = command.str, .command_len = command.size, .cwd = cwd.str, .cwd_len = cwd.size};
    cleat_session *session = provider ? cleat_session_create(provider, &sd) : 0;
    StateCheck(session != 0);
    String8 got = str8_zero();
    for(U32 attempt = 0; session && attempt < 1000 && !got.size; attempt++)
    {
      got = data_from_file_path(scratch.arena, out);
      if(!got.size) { usleep(10000); }
    }
    String8List expected = {0};
    for(U64 i = 2; i < ArrayCount(args); i++) { str8_list_pushf(scratch.arena, &expected, "%S%c", args[i], 0); }
    String8 want = str8_list_join(scratch.arena, &expected, 0);
    StateCheck(str8_match(got, want, 0));
    if(!str8_match(got, want, 0)) { fprintf(stderr, "command: %.*s\nreceived (NUL as |): ", str8_varg(command));
                                    for(U64 i = 0; i < got.size; i++) { fputc(got.str[i] ? got.str[i] : '|', stderr); } fputc('\n', stderr); }
    if(session) { cleat_session_destroy(session); }
    if(provider) { cleat_provider_close(provider); }
    WheelhouseSlots *slots = wheelhouse_slots_get(state->core, id, 0);
    WheelhouseSlot slot = {0};
    // Its argv kept, and the line the core gives with it is the one the View ran.
    StateCheck(uishell_store_slot_find(slots, str8_lit("u:3"), &slot) && slot.spec.argc == ArrayCount(args) &&
               str8_match(uishell_sidebar_string(slot.spec.command), command, 0));
    wheelhouse_slots_free(slots);
    // Kept by the user, it is still argv.
    uishell_store_keep(view);
    slots = wheelhouse_slots_get(state->core, id, 0);
    StateCheck(uishell_store_slot_find(slots, str8_lit("u:3"), &slot) && slot.spec.argc == ArrayCount(args));
    wheelhouse_slots_free(slots);
    state_check_committed(ws);
    // Back to the command it ran.
    WheelhouseViewSpec check = {0};
    check.content = WHEELHOUSE_SLOT_COMMAND;
    check.command = uishell_sidebar_text(str8_lit("make check"));
    check.has_cwd = 1;
    check.cwd = uishell_sidebar_text(str8_lit("/src/wheelhouse"));
    check.has_presentation = 1;
    check.presentation = uishell_sidebar_text(str8_lit("terminal"));
    StateCheck(wheelhouse_slot_set(state->core, id, uishell_sidebar_text(str8_lit("u:3")), &check, WHEELHOUSE_REBIND_REPLACE, 0));
    state_frame(ws);
    StateCheck(str8_match(rd_expr_from_cfg(state_slot_view(workspace, str8_lit("u:3"))), str8_lit("make check"), 0));
  }

  //- A pure reorder (a tab moved within its panel, which leaves the config
  // generation where it was) is committed.
  {
    window = cfg_node_from_id(ws->cfg_id);
    CFG_Node *workspace = state_workspace_labelled(window, str8_lit("Workspace 1"));
    CFG_Node *make = state_slot_view(workspace, str8_lit("u:3"));
    RD_PanelAddress panel = rd_panel_from_cfg(make);
    RD_Arrangement *arrangement = rd_arrangement_from_panel_owner(scratch.arena, panel.owner);
    RD_ArrangementPanel *leaf = rd_arrangement_panel_from_id(arrangement, panel.id);
    RD_ArrangementTab *make_tab = rd_arrangement_tab_from_view(leaf, rd_view_address_from_cfg(make));
    RD_ViewAddress last = leaf->last_tab ? leaf->last_tab->view : rd_nil_view_address;
    StateCheck(make_tab != 0 && !rd_view_address_match(last, make_tab->view));
    String8 moved = push_str8_copy(scratch.arena, uishell_store_setting(rd_cfg_from_view(last), str8_lit("slot")));
    U64 commits = state->store_commits;
    rd_arrangement_move_tab(arrangement, last, panel.id, make_tab->prev ? make_tab->prev->view : rd_nil_view_address);
    rd_arrangement_select(arrangement, panel.id, leaf->selected);
    rd_arrangement_set(arrangement);
    state_frame(ws);
    StateCheck(state->store_commits == commits+1);
    state_check_committed(ws);
    UIShell_StoreDoc doc = uishell_store_doc(scratch.arena, rd_arrangement_live(uishell_store_owner(workspace)));
    B32 before = 0;
    for(U64 i = 0; i+1 < doc.tab_count; i++) { before = before || (str8_match(doc.keys[i], moved, 0) && str8_match(doc.keys[i+1], str8_lit("u:3"), 0)); }
    StateCheck(before);
  }

  //- A Cleat daemon session is a portable Target Resolution: saved with its
  // Slot in the core rather than in this device's file, tried first after a
  // restart, and cleared when the provider names a new target.
  {
    CFG_Node *partner = state_slot_view(reviewer, str8_lit("partner"));
    WheelhouseWorkspaceId id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(reviewer));
    // The terminal saves these when it starts its session in a daemon.
    uishell_store_set_setting(partner, str8_lit("session"), str8_lit("S1"));
    uishell_store_set_setting(partner, str8_lit("daemon_name"), str8_lit("D1"));
    state_frame(ws);
    WheelhouseSlots *slots = wheelhouse_slots_get(state->core, id, 0);
    WheelhouseSlot slot = {0};
    B32 saved = uishell_store_slot_find(slots, str8_lit("partner"), &slot) && slot.has_saved;
    WheelhouseResolution r = slot.saved;
    StateCheck(saved && str8_match(uishell_sidebar_string(r.kind), str8_lit("cleat-session"), 0) &&
               str8_match(uishell_store_resolution_field(&r, str8_lit("session")), str8_lit("S1"), 0) &&
               str8_match(uishell_store_resolution_field(&r, str8_lit("daemon")), str8_lit("D1"), 0) &&
               str8_match(uishell_store_resolution_field(&r, str8_lit("host")), uishell_store_host(), 0));
    wheelhouse_slots_free(slots);
    rd_autosave();
    state_pump();
    String8 presentation = data_from_file_path(scratch.arena, uishell_dashboard.presentation_path);
    StateCheck(str8_find_needle(presentation, 0, str8_lit("\"S1\""), 0) == presentation.size);
    ws = state_restart(ws, &theme, str8_zero());
    state = ws->sidebar;
    window = cfg_node_from_id(ws->cfg_id);
    reviewer = state_workspace_labelled(window, str8_lit("critic"));
    partner = state_slot_view(reviewer, str8_lit("partner"));
    StateCheck(str8_match(uishell_store_setting(partner, str8_lit("session")), str8_lit("S1"), 0) &&
               str8_match(uishell_store_setting(partner, str8_lit("daemon_name")), str8_lit("D1"), 0));
    StateCheck(state_slot_plan(state, reviewer, str8_lit("partner"), partner, 0) == WHEELHOUSE_CONTENT_CURRENT);
    // The provider names a new target: the saved session is for the old
    // one. The daemon's session stays beside the new View until released.
    state_reviewer_partner = 3;
    state_producer(state);
    state_frame(ws);
    state_frame(ws);
    slots = wheelhouse_slots_get(state->core, id, 0);
    StateCheck(uishell_store_slot_find(slots, str8_lit("partner"), &slot) && !slot.has_saved);
    wheelhouse_slots_free(slots);
    partner = state_slot_view(reviewer, str8_lit("partner"));
    CFG_Node *previous = state_previous_view(reviewer, str8_lit("partner"));
    StateCheck(str8_match(rd_expr_from_cfg(partner), str8_lit("attach partner 3"), 0) && !uishell_store_setting(partner, str8_lit("session")).size);
    StateCheck(str8_match(uishell_store_setting(previous, str8_lit("session")), str8_lit("S1"), 0));
    // The previous instance, with the session it shows, survives a restart
    // until the user releases it.
    rd_autosave();
    state_pump();
    ws = state_restart(ws, &theme, str8_zero());
    state = ws->sidebar;
    window = cfg_node_from_id(ws->cfg_id);
    reviewer = state_workspace_labelled(window, str8_lit("critic"));
    partner = state_slot_view(reviewer, str8_lit("partner"));
    previous = state_previous_view(reviewer, str8_lit("partner"));
    StateCheck(previous != &cfg_nil_node && rd_panel_address_match(rd_panel_from_cfg(previous), rd_panel_from_cfg(partner)) &&
               str8_match(uishell_store_setting(previous, str8_lit("session")), str8_lit("S1"), 0));
    // The core's binding keeps its previous instance in memory only: after
    // the restart it is this device's alone.
    StateCheck(state_slot_plan(state, reviewer, str8_lit("partner"), partner, 0) == WHEELHOUSE_CONTENT_CURRENT);
    StateCheck(state_offers(previous, UIShell_SlotAction_ReleasePrevious));
    uishell_store_act(previous, UIShell_SlotAction_ReleasePrevious);
    state_frame(ws);
    StateCheck(state_previous_view(reviewer, str8_lit("partner")) == &cfg_nil_node);
    // Back to the workspace that was visible.
    uishell_cmd("select_workspace", .window = window->id, .cfg = state_workspace_labelled(window, str8_lit("Workspace 1"))->id);
    state_frame(ws);
  }

  //- The Workspace Overlay (ADR 0013). A divider resize is a soft edit: the
  // arrangement keeps following its provider, whose new slot arrives where
  // it says, and the size stays.
  {
    state = ws->sidebar;
    window = cfg_node_from_id(ws->cfg_id);
    reviewer = state_workspace_labelled(window, str8_lit("critic"));
    WheelhouseWorkspaceId id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(reviewer));
    UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, reviewer);
    RD_PanelNode *first = mount.panel_tree.root->first;
    rd_boundary_resize_begin(ui_key_from_string(ui_key_zero(), str8_lit("state_behaviour_soft_drag")), &mount, first, first->next);
    rd_state->frame_index += 1;
    rd_boundary_resize_move(0.1f, 0.05f, 1);
    state_frame(ws);
    rd_state->frame_index += 1;
    rd_boundary_resize_commit();
    state_frame(ws);
    WheelhouseWorkspaceArrangement *stored = wheelhouse_arrangement_get(state->core, id, 0);
    StateCheck(stored && !stored->owned && stored->flags == (WHEELHOUSE_ARRANGEMENT_FLAG_SOFT | WHEELHOUSE_ARRANGEMENT_FLAG_RESIZED));
    wheelhouse_arrangement_free(stored);
    RD_PanelAddress first_panel = state_panels(scratch.arena, reviewer).root->first->address;
    F32 weight = state_weight(first_panel);
    StateCheck(weight != 1.f);
    state_reviewer_version = 2;
    state_producer(state);
    state_frame(ws);
    state_frame(ws);
    CFG_Node *notes = state_slot_view(reviewer, str8_lit("notes"));
    StateCheck(notes != &cfg_nil_node && rd_panel_address_match(rd_panel_from_cfg(notes), rd_panel_from_cfg(state_slot_view(reviewer, str8_lit("log")))) &&
               str8_match(rd_expr_from_cfg(notes), str8_lit("less NOTES.md"), 0));
    StateCheck(state_weight(state_panels(scratch.arena, reviewer).root->first->address) == weight);
    String8 text = state_workspaces_text(scratch.arena);
    StateCheck(str8_find_needle(text, 0, str8_lit("workspace \"critic\" subject=session/" StateCritic " soft\n"), 0) < text.size);
    state_check_committed(ws);
  }

  //- Closing a provider's slot tombstones it: hidden while its provider
  // keeps it, and still the provider's arrangement.
  {
    CFG_Node *log = state_slot_view(reviewer, str8_lit("log"));
    StateCheck(state_offers(log, UIShell_SlotAction_None) == 0);
    uishell_cmd("close_tab", .window = window->id, .panel = rd_panel_from_cfg(log), .tab = rd_view_address_from_cfg(log));
    state_frame(ws);
    state_frame(ws);
    StateCheck(state_slot_view(reviewer, str8_lit("log")) == &cfg_nil_node);
    WheelhouseWorkspaceId id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(reviewer));
    WheelhouseOverlay *overlay = wheelhouse_overlay_get(state->core, id, 0);
    B32 tombstoned = 0;
    for(U64 i = 0; overlay && i < overlay->note_count; i++)
    {
      WheelhouseOverlayNote *note = &overlay->notes[i];
      tombstoned = tombstoned || (note->kind == WHEELHOUSE_OVERLAY_TOMBSTONED && str8_match(uishell_sidebar_string(note->key), str8_lit("log"), 0));
    }
    StateCheck(overlay && tombstoned && !overlay->owned);
    wheelhouse_overlay_free(overlay);
    String8 text = state_workspaces_text(scratch.arena);
    StateCheck(str8_find_needle(text, 0, str8_lit("      hidden slot=\"log\"\n"), 0) < text.size);
    state_check_committed(ws);
  }

  //- A slot that comes back in the frame the user closes a tab isn't what
  // the user closed: this device never showed it. Reattached elsewhere (as
  // another frontend would), the provider's hint places it, which the core
  // doesn't note as placed.
  {
    WheelhouseWorkspaceId id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(reviewer));
    CFG_Node *watch = state_slot_view(reviewer, str8_lit("watch"));
    StateCheck(watch != &cfg_nil_node && state_slot_view(reviewer, str8_lit("log")) == &cfg_nil_node);
    StateCheck(wheelhouse_slot_reattach(state->core, id, uishell_sidebar_text(str8_lit("log")), 0));
    if(watch != &cfg_nil_node) { uishell_cmd("close_tab", .window = window->id, .panel = rd_panel_from_cfg(watch), .tab = rd_view_address_from_cfg(watch)); }
    state_frame(ws);
    state_frame(ws);
    String8 text = state_workspaces_text(scratch.arena);
    B32 kept = state_slot_view(reviewer, str8_lit("log")) != &cfg_nil_node &&
               str8_find_needle(text, 0, str8_lit("      hidden slot=\"log\"\n"), 0) == text.size;
    StateCheck(kept);
    if(!kept) { fprintf(stderr, "the reattached log was hidden with the closed tab:\n%.*s\n", str8_varg(text)); }
    StateCheck(state_slot_view(reviewer, str8_lit("watch")) == &cfg_nil_node &&
               str8_find_needle(text, 0, str8_lit("      hidden slot=\"watch\"\n"), 0) < text.size);
    // Back as it was: watch shown, log hidden.
    StateCheck(wheelhouse_slot_reattach(state->core, id, uishell_sidebar_text(str8_lit("watch")), 0));
    state_frame(ws);
    state_frame(ws);
    CFG_Node *log = state_slot_view(reviewer, str8_lit("log"));
    if(log != &cfg_nil_node) { uishell_cmd("close_tab", .window = window->id, .panel = rd_panel_from_cfg(log), .tab = rd_view_address_from_cfg(log)); }
    state_frame(ws);
    state_frame(ws);
    StateCheck(state_slot_view(reviewer, str8_lit("watch")) != &cfg_nil_node && state_slot_view(reviewer, str8_lit("log")) == &cfg_nil_node);
    state_check_committed(ws);
  }

  //- A split is structural: the overlay owns the arrangement from then on,
  // and a provider's later change to it is flagged, not applied, until the
  // user keeps theirs or follows the provider's. The provider reusing the
  // tombstoned key for other content shows it again, flagged.
  {
    CFG_Node *notes = state_slot_view(reviewer, str8_lit("notes"));
    uishell_cmd("split_panel", .window = window->id, .panel = rd_panel_from_cfg(notes), .view = rd_view_address_from_cfg(notes),
                .dst_panel = rd_panel_from_cfg(notes), .dir2 = Dir2_Down);
    state_frame(ws);
    state_frame(ws);
    WheelhouseWorkspaceId id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(reviewer));
    WheelhouseWorkspaceArrangement *stored = wheelhouse_arrangement_get(state->core, id, 0);
    StateCheck(stored && stored->owned && stored->flags == 0);
    wheelhouse_arrangement_free(stored);
    String8 before = push_str8_copy(scratch.arena, state_workspaces_text(scratch.arena));
    state_reviewer_version = 3;
    state_producer(state);
    state_frame(ws);
    state_frame(ws);
    stored = wheelhouse_arrangement_get(state->core, id, 0);
    StateCheck(stored && stored->owned && (stored->flags & WHEELHOUSE_ARRANGEMENT_FLAG_PROVIDER_CHANGED));
    wheelhouse_arrangement_free(stored);
    CFG_Node *log = state_slot_view(reviewer, str8_lit("log"));
    StateCheck(str8_match(rd_expr_from_cfg(log), str8_lit("tail -f test.log"), 0));
    StateCheck(state_offers(log, UIShell_SlotAction_Reattach) && state_offers(log, UIShell_SlotAction_Remove));
    String8 text = state_workspaces_text(scratch.arena);
    StateCheck(str8_find_needle(text, 0, str8_lit("workspace \"critic\" subject=session/" StateCritic " provider-changed\n"), 0) < text.size &&
               str8_find_needle(text, 0, str8_lit("tab terminal view=workspace:\"log\" command=\"tail -f test.log\" changed"), 0) < text.size);
    if(str8_find_needle(text, 0, str8_lit(" provider-changed\n"), 0) == text.size) { fprintf(stderr, "before:\n%.*s\nafter:\n%.*s\n", str8_varg(before), str8_varg(text)); }
    // The workspace's notice is on its first panel's Views.
    CFG_Node *primary = state_slot_view(reviewer, str8_lit("primary"));
    StateCheck(state_offers(primary, UIShell_SlotAction_KeepLayout) && state_offers(primary, UIShell_SlotAction_FollowLayout));
    uishell_store_act(primary, UIShell_SlotAction_KeepLayout);
    state_frame(ws);
    stored = wheelhouse_arrangement_get(state->core, id, 0);
    StateCheck(stored && stored->owned && stored->flags == 0);
    wheelhouse_arrangement_free(stored);
    StateCheck(!state_offers(primary, UIShell_SlotAction_KeepLayout));
    // Taking the reused slot as the provider's settles it.
    uishell_store_act(log, UIShell_SlotAction_Reattach);
    state_frame(ws);
    StateCheck(!state_offers(state_slot_view(reviewer, str8_lit("log")), UIShell_SlotAction_Reattach));
    state_check_committed(ws);
  }

  //- A slot its provider removes, which the user never edited, follows its
  // rebind policy: this one (ask) stays until the user closes it, which
  // releases it.
  {
    state_reviewer_version = 4;
    state_producer(state);
    state_frame(ws);
    state_frame(ws);
    CFG_Node *watch = state_slot_view(reviewer, str8_lit("watch"));
    StateCheck(watch != &cfg_nil_node && state_offers(watch, UIShell_SlotAction_Remove));
    uishell_store_act(watch, UIShell_SlotAction_Remove);
    state_frame(ws);
    state_frame(ws);
    StateCheck(state_slot_view(reviewer, str8_lit("watch")) == &cfg_nil_node);
    UIShell_StoreEntry *entry = uishell_store_entry_find(state, uishell_workspace_id_from_cfg(reviewer));
    StateCheck(entry && entry->departed_count == 0);
    state_check_committed(ws);
  }

  //- Editing a provider's slot detaches it from its provider; reattaching
  // drops the edit, and its provider's content comes back.
  {
    CFG_Node *partner = state_slot_view(reviewer, str8_lit("partner"));
    UIShell_RegsScope(.view = rd_view_address_from_cfg(partner)) { rd_store_view_expr_string(str8_lit("htop")); }
    state_frame(ws);
    state_frame(ws);
    partner = state_slot_view(reviewer, str8_lit("partner"));
    StateCheck(str8_match(rd_expr_from_cfg(partner), str8_lit("htop"), 0) && state_offers(partner, UIShell_SlotAction_Reattach));
    String8 text = state_workspaces_text(scratch.arena);
    StateCheck(str8_find_needle(text, 0, str8_lit("view=workspace:\"partner\" command=\"htop\" daemon_name=\"D1\" detached"), 0) < text.size);
    uishell_store_act(partner, UIShell_SlotAction_Reattach);
    state_frame(ws);
    state_frame(ws);
    partner = state_slot_view(reviewer, str8_lit("partner"));
    StateCheck(str8_match(rd_expr_from_cfg(partner), str8_lit("attach partner 3"), 0) && !state_offers(partner, UIShell_SlotAction_Reattach));
    // Its edit was the user's own content, so no previous instance is kept.
    if(state_previous_view(reviewer, str8_lit("partner")) != &cfg_nil_node)
    { uishell_store_act(state_previous_view(reviewer, str8_lit("partner")), UIShell_SlotAction_ReleasePrevious); state_frame(ws); }
    state_check_committed(ws);
  }

  //- A subject workspace's name is its subject's until the user renames it:
  // opening it sets no name of the user's, and it follows the provider's.
  {
    WheelhouseWorkspaceId id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(reviewer));
    WheelhouseOverlay *overlay = wheelhouse_overlay_get(state->core, id, 0);
    StateCheck(overlay && !overlay->has_name);
    wheelhouse_overlay_free(overlay);
    state_reviewer_label = "critic (renamed)";
    state_producer(state);
    state_frame(ws);
    state_frame(ws);
    StateCheck(str8_match(uishell_store_setting(reviewer, str8_lit("label")), str8_lit("critic (renamed)"), 0));
    state_reviewer_label = "critic";
    state_producer(state);
    state_frame(ws);
    state_frame(ws);
    StateCheck(str8_match(uishell_store_setting(reviewer, str8_lit("label")), str8_lit("critic"), 0));
  }

  //- A fact about an entity no workspace's overlay reads (an issue's, as a
  // connector posts all day) is no work for the workspace store: it syncs
  // no workspace (#475). A subject's label is: the test above.
  {
    state = ws->sidebar;
    state_frame(ws);
    state_frame(ws);
    // The sidebar sees a core change after the store syncs, so the store
    // takes it up the frame after: two frames.
    U64 syncs = state->store_syncs;
    String8 patch = str8_lit("{\"target\":{\"kind\":\"entity\",\"value\":{\"kind\":\"issue\",\"id\":\"unrelated-1\"}},"
      "\"source_id\":\"fixture\",\"set\":{\"display.label\":{\"value\":{\"type\":\"text\",\"value\":\"Unrelated\"}}},\"unset\":[]}");
    char *error = 0;
    StateCheck(uishell_sidebar_result(state, wheelhouse_apply_patch_json(state->core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(patch), &error), error));
    U64 revisions = state->revision_count;
    state_frame(ws);
    state_frame(ws);
    StateCheck(state->revision_count == revisions+1);
    StateCheck(state->store_syncs == syncs);
  }

  //- Writing what config already holds is no change. Views store their
  // parameters each frame and a window not fullscreen releases its absent
  // `fullscreen` child each frame; the change generation moving for those
  // ran the workspace store and autosave every frame (#475).
  {
    state = ws->sidebar;
    CFG_Node *label = cfg_node_child_from_string(reviewer, str8_lit("label"));
    String8 held = push_str8_copy(scratch.arena, label->first->string);
    U64 gen = cfg_change_gen();
    cfg_node_new_replace(rd_state->cfg, label, held);
    cfg_node_release(rd_state->cfg, cfg_node_child_from_string(reviewer, str8_lit("no_such_setting")));
    StateCheck(cfg_change_gen() == gen);
    U64 syncs = state->store_syncs;
    state_frame(ws);
    state_frame(ws);
    StateCheck(state->store_syncs == syncs);
    cfg_node_new_replace(rd_state->cfg, label, str8_lit("changed"));
    StateCheck(cfg_change_gen() != gen);
    cfg_node_new_replace(rd_state->cfg, label, held);
    state_frame(ws);
    state_frame(ws);
  }

  //- Renaming a workspace and giving it a mood in Workspace Settings sends
  // them to the core: they are in its record, not this device's file, and
  // survive a restart. The label and the colours follow the core.
  {
    String8 far_manager = str8_lit("Far Manager");
    WheelhouseWorkspaceId id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(reviewer));
    U64 calls = state->store_calls;
    // A settings edit leaves an Automation Endpoint's receipt alone.
    uishell_workspace_lifecycle_request = 0x5eed;
    uishell_workspace_lifecycle_refusal = str8_lit("an endpoint's refusal");
    state_setting_edit(reviewer, str8_lit("label"), str8_lit("Review"));
    state_setting_edit(reviewer, str8_lit("theme"), far_manager);
    StateCheck(state->store_calls > calls);
    StateCheck(uishell_workspace_lifecycle_request == 0x5eed &&
               str8_match(uishell_workspace_lifecycle_refusal, str8_lit("an endpoint's refusal"), 0));
    WheelhouseOverlay *overlay = wheelhouse_overlay_get(state->core, id, 0);
    StateCheck(overlay && overlay->has_name && str8_match(uishell_sidebar_string(overlay->name), str8_lit("Review"), 0) &&
               overlay->has_mood && str8_match(uishell_sidebar_string(overlay->mood), str8_lit("far_manager"), 0));
    wheelhouse_overlay_free(overlay);
    StateCheck(str8_match(uishell_store_setting(reviewer, str8_lit("label")), str8_lit("Review"), 0) &&
               str8_match(uishell_store_setting(reviewer, str8_lit("theme")), far_manager, 0) && state_drawn_in(reviewer, far_manager));
    state_frame(ws);
    // The logical state's mood is the core's code name, not the copy's display name.
    String8 logical = uishell_logical_state_text(scratch.arena);
    StateCheck(str8_find_needle(logical, 0, str8_lit(" mood=\"far_manager\""), 0) < logical.size);
    // A name the core refuses changes nothing: a theme that is none.
    state_setting_edit(reviewer, str8_lit("theme"), str8_lit("No such theme"));
    StateCheck(str8_match(uishell_store_setting(reviewer, str8_lit("theme")), far_manager, 0));
    rd_autosave();
    state_pump();
    String8 presentation = data_from_file_path(scratch.arena, uishell_dashboard.presentation_path);
    StateCheck(str8_find_needle(presentation, 0, str8_lit("Review"), 0) == presentation.size &&
               str8_find_needle(presentation, 0, far_manager, 0) == presentation.size);
    String8 before = push_str8_copy(scratch.arena, state_workspaces_text(scratch.arena));
    ws = state_restart(ws, &theme, str8_zero());
    state = ws->sidebar;
    window = cfg_node_from_id(ws->cfg_id);
    reviewer = state_workspace_labelled(window, str8_lit("Review"));
    StateCheck(reviewer != &cfg_nil_node && str8_match(uishell_store_setting(reviewer, str8_lit("theme")), far_manager, 0) &&
               state_drawn_in(reviewer, far_manager));
    String8 after = state_workspaces_text(scratch.arena);
    StateCheck(str8_match(before, after, 0));
    if(!str8_match(before, after, 0)) { fprintf(stderr, "before:\n%.*s\nafter:\n%.*s\n", str8_varg(before), str8_varg(after)); }
    // Another frontend drops the user's name and mood: the subject's name
    // comes back, the window's colours do, and this one sends nothing.
    id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(reviewer));
    WheelhouseIntent intent = {.kind = WHEELHOUSE_INTENT_RENAME_WORKSPACE, .workspace_id = id};
    StateCheck(wheelhouse_apply_intent(state->core, &intent, 0, 0) == WHEELHOUSE_INTENT_ACCEPTED);
    intent.kind = WHEELHOUSE_INTENT_SET_WORKSPACE_MOOD;
    StateCheck(wheelhouse_apply_intent(state->core, &intent, 0, 0) == WHEELHOUSE_INTENT_ACCEPTED);
    state_frame(ws);
    state_frame(ws);
    StateCheck(str8_match(uishell_store_setting(reviewer, str8_lit("label")), str8_lit("critic"), 0) &&
               cfg_node_child_from_string(reviewer, str8_lit("theme")) == &cfg_nil_node && state_drawn_in(reviewer, str8_zero()));
    overlay = wheelhouse_overlay_get(state->core, id, 0);
    StateCheck(overlay && !overlay->has_name && !overlay->has_mood);
    wheelhouse_overlay_free(overlay);
    // A profile saved before the core kept names has its workspaces' labels
    // and themes in this device's file: each is sent once, as the user's.
    // One whose mood the core already has was sent its theme's display
    // name: it is sent again as the code name.
    String8 solarized = str8_lit("Solarized (Dark)");
    WheelhouseWorkspaceId seeded = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(state_workspace_labelled(window, str8_lit("Workspace 1"))));
    WheelhouseIntent seed = {.kind = WHEELHOUSE_INTENT_SET_WORKSPACE_MOOD, .workspace_id = seeded, .has_value = 1, .value = uishell_sidebar_text(solarized)};
    StateCheck(wheelhouse_apply_intent(state->core, &seed, 0, 0) == WHEELHOUSE_INTENT_ACCEPTED);
    state_frame(ws);
    rd_autosave();
    state_pump();
    presentation = data_from_file_path(scratch.arena, uishell_dashboard.presentation_path);
    String8 id_line = push_str8f(scratch.arena, "workspace_id: \"%S\"", uishell_string_from_workspace_id(scratch.arena, uishell_workspace_id_from_cfg(reviewer)));
    U64 at = str8_find_needle(presentation, 0, id_line, 0);
    StateCheck(at < presentation.size);
    at += id_line.size;
    String8 old = push_str8f(scratch.arena, "%S\nlabel: \"Old review\"\ntheme: \"%S\"%S", str8_prefix(presentation, at),
                             str8_lit("Solarized (Dark)"), str8_skip(presentation, at));
    // A theme file that isn't installed is kept by its name, not dropped.
    CFG_Node *notes_node = state_workspace_labelled(window, str8_lit("Notes"));
    WheelhouseWorkspaceId notes_id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(notes_node));
    String8 notes_line = push_str8f(scratch.arena, "workspace_id: \"%S\"", uishell_string_from_workspace_id(scratch.arena, uishell_workspace_id_from_cfg(notes_node)));
    U64 notes_at = str8_find_needle(old, 0, notes_line, 0);
    StateCheck(notes_at < old.size);
    notes_at += notes_line.size;
    old = push_str8f(scratch.arena, "%S\ntheme: \"gone_theme_file\"%S", str8_prefix(old, notes_at), str8_skip(old, notes_at));
    StateCheck(write_data_to_file_path(uishell_dashboard.presentation_path, old));
    ws = state_restart(ws, &theme, str8_zero());
    state = ws->sidebar;
    window = cfg_node_from_id(ws->cfg_id);
    reviewer = state_workspace_labelled(window, str8_lit("Old review"));
    StateCheck(reviewer != &cfg_nil_node);
    overlay = wheelhouse_overlay_get(state->core, seeded, 0);
    StateCheck(overlay && overlay->has_mood && str8_match(uishell_sidebar_string(overlay->mood), str8_lit("solarized_dark"), 0));
    wheelhouse_overlay_free(overlay);
    CFG_Node *seeded_node = state_workspace_labelled(window, str8_lit("Workspace 1"));
    StateCheck(str8_match(uishell_store_setting(seeded_node, str8_lit("theme")), solarized, 0) && state_drawn_in(seeded_node, solarized));
    state_setting_edit(seeded_node, str8_lit("theme"), str8_zero());
    overlay = wheelhouse_overlay_get(state->core, notes_id, 0);
    StateCheck(overlay && overlay->has_mood && str8_match(uishell_sidebar_string(overlay->mood), str8_lit("gone_theme_file"), 0));
    wheelhouse_overlay_free(overlay);
    notes_node = state_workspace_labelled(window, str8_lit("Notes"));
    StateCheck(str8_match(uishell_store_setting(notes_node, str8_lit("theme")), str8_lit("gone_theme_file"), 0));
    state_setting_edit(notes_node, str8_lit("theme"), str8_zero());
    overlay = wheelhouse_overlay_get(state->core, id, 0);
    StateCheck(overlay && overlay->has_name && str8_match(uishell_sidebar_string(overlay->name), str8_lit("Old review"), 0) &&
               overlay->has_mood && str8_match(uishell_sidebar_string(overlay->mood), str8_lit("solarized_dark"), 0));
    wheelhouse_overlay_free(overlay);
    // Cleared in Workspace Settings: the subject's name again, and no mood.
    state_setting_edit(reviewer, str8_lit("label"), str8_zero());
    state_setting_edit(reviewer, str8_lit("theme"), str8_zero());
    state_frame(ws);
    StateCheck(str8_match(uishell_store_setting(reviewer, str8_lit("label")), str8_lit("critic"), 0) &&
               cfg_node_child_from_string(reviewer, str8_lit("theme")) == &cfg_nil_node);
    // One the core registers only after load has its saved label and theme
    // sent as well, before the presentation file stops keeping them.
    CFG_Node *late = uishell_new_workspace_in(window, str8_lit("Scratch"), str8_zero(), str8_zero());
    StateCheck(late != &cfg_nil_node);
    UIShell_WorkspaceId late_ws = uishell_workspace_id_from_cfg(late);
    WheelhouseWorkspaceId late_id = uishell_sidebar_workspace(late_ws);
    StateCheck(wheelhouse_workspace_forget(state->core, late_id, 0));
    uishell_store_set_setting(late, str8_lit("label"), str8_lit("Late"));
    uishell_store_set_setting(late, str8_lit("theme"), far_manager);
    // Registered by the Automation Endpoint's rename as by Workspace
    // Settings: the saved theme migrates, and the endpoint's name wins.
    WheelhouseIngressIntent rename = {.name = {(U8 *)"rename-workspace", 16}, .has_value = 1, .value = {(U8 *)"Renamed late", 12}};
    MemoryCopy(rename.workspace, late_ws.v, sizeof(rename.workspace));
    WheelhouseIngressIntentApplied applied = {0};
    String8 why = {0};
    StateCheck(uishell_automation_apply_lifecycle(scratch.arena, window, &rename, &applied, &why) == 0);
    overlay = wheelhouse_overlay_get(state->core, late_id, 0);
    StateCheck(overlay && overlay->has_name && str8_match(uishell_sidebar_string(overlay->name), str8_lit("Renamed late"), 0) &&
               overlay->has_mood && str8_match(uishell_sidebar_string(overlay->mood), str8_lit("far_manager"), 0));
    wheelhouse_overlay_free(overlay);
    StateCheck(uishell_workspace_close(window, late_ws, 0));
    state_frame(ws);
    uishell_cmd("select_workspace", .window = window->id, .cfg = state_workspace_labelled(window, str8_lit("Workspace 1"))->id);
    state_frame(ws);
  }

  //- A View Dock (CONTEXT.md, "View Dock") is its workspace's: a View moved
  // into its host's dock keeps its Slot and is there after a restart; moved
  // back out it is away from the dock, after a restart too, and closing it
  // sends it home.
  {
    CFG_Node *dock_ws = state_workspace_labelled(window, str8_lit("critic"));
    CFG_Node *host = state_slot_view(dock_ws, str8_lit("primary"));
    CFG_Node *notes = state_slot_view(dock_ws, str8_lit("notes"));
    StateCheck(host != &cfg_nil_node && notes != &cfg_nil_node);
    RD_PanelAddress main_panel = rd_panel_from_cfg(host);
    RD_PanelOwner dock = rd_dock_owner_from_view(rd_view_address_from_cfg(host));
    RD_PanelAddress dock_panel = rd_fixture_leaf(dock);
    uishell_cmd("move_view", .window = window->id, .panel = rd_panel_from_cfg(notes), .view = rd_view_address_from_cfg(notes),
                .dst_panel = dock_panel, .prev_tab = rd_nil_view_address);
    state_frame(ws);
    state_frame(ws);
    WheelhouseWorkspaceId id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(dock_ws));
    WheelhouseWorkspaceArrangement *stored = wheelhouse_arrangement_get(state->core, id, 0);
    B32 docked = stored && stored->doc.dock_count == 1 && str8_match(uishell_sidebar_string(stored->doc.docks[0].host), str8_lit("primary"), 0) &&
      stored->doc.docks[0].root < stored->doc.panel_count && stored->doc.panels[stored->doc.docks[0].root].tab_count == 1 &&
      str8_match(uishell_sidebar_string(stored->doc.panels[stored->doc.docks[0].root].tabs[0]), str8_lit("notes"), 0);
    StateCheck(docked);
    wheelhouse_arrangement_free(stored);
    state_check_committed(ws);
    ws = state_restart(ws, &theme, str8_zero());
    state = ws->sidebar;
    window = cfg_node_from_id(ws->cfg_id);
    dock_ws = state_workspace_labelled(window, str8_lit("critic"));
    host = state_slot_view(dock_ws, str8_lit("primary"));
    notes = state_slot_view(dock_ws, str8_lit("notes"));
    dock = rd_dock_owner_from_view(rd_view_address_from_cfg(host));
    StateCheck(notes != &cfg_nil_node && rd_panel_owner_match(rd_panel_from_cfg(notes).owner, dock));
    state_check_committed(ws);
    // Out to the host's panel: away from the dock, which keeps it so.
    main_panel = rd_panel_from_cfg(host);
    uishell_cmd("move_view", .window = window->id, .panel = rd_panel_from_cfg(notes), .view = rd_view_address_from_cfg(notes),
                .dst_panel = main_panel, .prev_tab = rd_nil_view_address);
    state_frame(ws);
    state_frame(ws);
    stored = wheelhouse_arrangement_get(state->core, id, 0);
    StateCheck(stored && stored->doc.dock_count == 1 && stored->doc.docks[0].root == WHEELHOUSE_NONE && stored->doc.docks[0].away_count == 1 &&
               str8_match(uishell_sidebar_string(stored->doc.docks[0].away[0]), str8_lit("notes"), 0));
    wheelhouse_arrangement_free(stored);
    state_check_committed(ws);
    ws = state_restart(ws, &theme, str8_zero());
    state = ws->sidebar;
    window = cfg_node_from_id(ws->cfg_id);
    dock_ws = state_workspace_labelled(window, str8_lit("critic"));
    host = state_slot_view(dock_ws, str8_lit("primary"));
    notes = state_slot_view(dock_ws, str8_lit("notes"));
    dock = rd_dock_owner_from_view(rd_view_address_from_cfg(host));
    StateCheck(notes != &cfg_nil_node && rd_panel_from_cfg(notes).owner.kind == RD_PanelOwnerKind_Workspace);
    uishell_cmd("close_tab", .window = window->id, .panel = rd_panel_from_cfg(notes), .tab = rd_view_address_from_cfg(notes));
    state_frame(ws);
    state_frame(ws);
    notes = state_slot_view(dock_ws, str8_lit("notes"));
    StateCheck(notes != &cfg_nil_node && rd_panel_owner_match(rd_panel_from_cfg(notes).owner, dock));
    state_check_committed(ws);
  }

  //- A conversation's View Dock shows a state document of its thread
  // (#700): the slot follows the host, and its plan resolves it to the
  // host's thread, which the dock's Checklist View watches, after a restart
  // too.
  {
    CFG_Node *dock_ws = state_workspace_labelled(window, str8_lit("critic"));
    RD_PanelAddress main_panel = rd_panel_from_cfg(state_slot_view(dock_ws, str8_lit("primary")));
    RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, main_panel.owner);
    CFG_Node *chat = rd_cfg_from_view(rd_new_view_tab(a, main_panel.id, str8_lit("rich_text"), str8_zero()));
    CFG_Node *endpoint = cfg_node_new(rd_state->cfg, chat, str8_lit("agent_endpoint"));
    cfg_node_new(rd_state->cfg, endpoint, str8_lit("/run/agent.sock"));
    CFG_Node *thread = cfg_node_new(rd_state->cfg, chat, str8_lit("agent_thread"));
    cfg_node_new(rd_state->cfg, thread, str8_lit("t1"));
    rd_arrangement_set(a);
    state_frame(ws);
    state_frame(ws);
    String8 chat_key = push_str8_copy(scratch.arena, uishell_store_setting(chat, str8_lit("slot")));
    StateCheck(chat_key.size != 0);
    RD_PanelAddress dock_panel = rd_fixture_leaf(rd_dock_owner_from_view(rd_view_address_from_cfg(chat)));
    uishell_store_show_document(dock_panel, str8_lit("checklist"));
    for(U32 i = 0; i < 4; i++) { state_frame(ws); }
    WheelhouseWorkspaceId id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(dock_ws));
    WheelhouseSlots *slots = wheelhouse_slots_get(state->core, id, 0);
    String8 document_key = str8_zero();
    for(U64 i = 0; slots && i < slots->slot_count; i++)
    {
      WheelhouseViewSpec const *spec = &slots->slots[i].spec;
      if(spec->content == WHEELHOUSE_SLOT_HOST_DOCUMENT && str8_match(uishell_sidebar_string(spec->relative_to), chat_key, 0) &&
         str8_match(uishell_sidebar_string(spec->document_key), str8_lit("checklist"), 0))
      { document_key = push_str8_copy(scratch.arena, uishell_sidebar_string(slots->slots[i].key)); }
    }
    wheelhouse_slots_free(slots);
    StateCheck(document_key.size != 0);
    CFG_Node *checklist = state_slot_view(dock_ws, document_key);
    StateCheck(str8_match(checklist->string, str8_lit("checklist"), 0) &&
               rd_panel_owner_match(rd_panel_from_cfg(checklist).owner, dock_panel.owner) &&
               str8_match(uishell_store_setting(checklist, str8_lit("agent_endpoint")), str8_lit("/run/agent.sock"), 0) &&
               str8_match(uishell_store_setting(checklist, str8_lit("agent_thread")), str8_lit("t1"), 0));
    state_check_committed(ws);
    ws = state_restart(ws, &theme, str8_zero());
    state = ws->sidebar;
    window = cfg_node_from_id(ws->cfg_id);
    dock_ws = state_workspace_labelled(window, str8_lit("critic"));
    for(U32 i = 0; i < 2; i++) { state_frame(ws); }
    checklist = state_slot_view(dock_ws, document_key);
    chat = state_slot_view(dock_ws, chat_key);
    StateCheck(str8_match(checklist->string, str8_lit("checklist"), 0) &&
               rd_panel_owner_match(rd_panel_from_cfg(checklist).owner, rd_dock_owner_from_view(rd_view_address_from_cfg(chat))) &&
               str8_match(uishell_store_setting(checklist, str8_lit("agent_thread")), str8_lit("t1"), 0));
    state_check_committed(ws);

    // A subagent's thread, opened from the docked View, opens beside its host.
    uishell_store_open_thread(checklist, str8_lit("t1-sub"));
    for(U32 i = 0; i < 2; i++) { state_frame(ws); }
    CFG_Node *sub = &cfg_nil_node;
    RD_Arrangement *beside = rd_arrangement_live(rd_panel_from_cfg(chat).owner);
    for(RD_ArrangementTab *t = rd_arrangement_panel_from_id(beside, rd_panel_from_cfg(chat).id)->first_tab; t; t = t->next)
    {
      CFG_Node *v = rd_cfg_from_view(t->view);
      if(str8_match(uishell_store_setting(v, str8_lit("agent_thread")), str8_lit("t1-sub"), 0)) { sub = v; }
    }
    StateCheck(str8_match(sub->string, str8_lit("rich_text"), 0) &&
               str8_match(uishell_store_setting(sub, str8_lit("agent_endpoint")), str8_lit("/run/agent.sock"), 0) &&
               uishell_store_setting(sub, str8_lit("slot")).size != 0);
    state_check_committed(ws);

    // Dragged out of the dock it is pinned (D2): its slot names the thread
    // it shows, no longer its host, after a restart too.
    uishell_cmd("move_view", .window = window->id, .panel = rd_panel_from_cfg(checklist), .view = rd_view_address_from_cfg(checklist),
                .dst_panel = rd_panel_from_cfg(chat), .prev_tab = rd_nil_view_address);
    for(U32 i = 0; i < 4; i++) { state_frame(ws); }
    id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(dock_ws));
    slots = wheelhouse_slots_get(state->core, id, 0);
    B32 pinned = 0;
    for(U64 i = 0; slots && i < slots->slot_count; i++)
    {
      WheelhouseViewSpec const *spec = &slots->slots[i].spec;
      pinned |= str8_match(uishell_sidebar_string(slots->slots[i].key), document_key, 0) && spec->content == WHEELHOUSE_SLOT_AGENT_DOCUMENT &&
                str8_match(uishell_sidebar_string(spec->endpoint), str8_lit("/run/agent.sock"), 0) &&
                str8_match(uishell_sidebar_string(spec->agent_thread), str8_lit("t1"), 0) &&
                str8_match(uishell_sidebar_string(spec->document_key), str8_lit("checklist"), 0);
    }
    wheelhouse_slots_free(slots);
    StateCheck(pinned);
    state_check_committed(ws);

    // A task's output opens beside it, and keeps its thread and task (D4).
    uishell_store_open_output(checklist, str8_lit("b1"));
    for(U32 i = 0; i < 4; i++) { state_frame(ws); }
    state_check_committed(ws);
    ws = state_restart(ws, &theme, str8_zero());
    state = ws->sidebar;
    window = cfg_node_from_id(ws->cfg_id);
    dock_ws = state_workspace_labelled(window, str8_lit("critic"));
    for(U32 i = 0; i < 2; i++) { state_frame(ws); }
    checklist = state_slot_view(dock_ws, document_key);
    StateCheck(str8_match(checklist->string, str8_lit("checklist"), 0) && rd_panel_from_cfg(checklist).owner.kind == RD_PanelOwnerKind_Workspace &&
               str8_match(uishell_store_setting(checklist, str8_lit("agent_thread")), str8_lit("t1"), 0));
    CFG_Node *output = &cfg_nil_node;
    RD_Arrangement *panels = rd_arrangement_live(rd_panel_from_cfg(checklist).owner);
    for(RD_ArrangementPanel *p = panels->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(panels->root, p))
    {
      for(RD_ArrangementTab *t = p->first_tab; t; t = t->next)
      { if(str8_match(rd_cfg_from_view(t->view)->string, str8_lit("agent_output"), 0)) { output = rd_cfg_from_view(t->view); } }
    }
    StateCheck(output != &cfg_nil_node &&
               str8_match(uishell_store_setting(output, str8_lit("task")), str8_lit("b1"), 0) &&
               str8_match(uishell_store_setting(output, str8_lit("agent_thread")), str8_lit("t1"), 0) &&
               str8_match(uishell_store_setting(output, str8_lit("agent_endpoint")), str8_lit("/run/agent.sock"), 0));
    state_check_committed(ws);
  }

  //- A restart restores them all from the workspace records, and the
  // sidebar, the drag's sizes included, from the dashboard record.
  {
    String8 before = state_workspaces_text(scratch.arena);
    String8 sidebar_before = state_sidebar_text(scratch.arena);
    ws = state_restart(ws, &theme, str8_zero());
    String8 after = state_workspaces_text(scratch.arena);
    StateCheck(str8_match(before, after, 0));
    if(!str8_match(before, after, 0)) { fprintf(stderr, "before:\n%.*s\nafter:\n%.*s\n", str8_varg(before), str8_varg(after)); }
    state_check_committed(ws);
    String8 sidebar_after = state_sidebar_text(scratch.arena);
    StateCheck(str8_match(sidebar_before, sidebar_after, 0));
    if(!str8_match(sidebar_before, sidebar_after, 0)) { fprintf(stderr, "before:\n%.*s\nafter:\n%.*s\n", str8_varg(sidebar_before), str8_varg(sidebar_after)); }
    state_check_sidebar_committed(ws);
  }

  //- Idle: once the restart's own changes are saved, frames that change
  // nothing write nothing, and changing only the visible workspace writes.
  rd_autosave();
  state_pump();
  state_frame(ws);
  state_frame(ws);
  StateCheck(!rd_autosave());
  window = cfg_node_from_id(ws->cfg_id);
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
  StateCheck(split.inventory.last != split.inventory.selected);
  uishell_cmd("select_workspace", .window = window->id, .cfg = split.inventory.last->id);
  state_frame(ws);
  // Only rd_autosave sees that change, so the frame alone makes one due; it
  // comes with a poll if no more frames do, and asks for nothing after it
  // (#5396).
  {
    U64 frames = rd_state->num_frames_requested, poll_due_us = rd_state->idle_poll_due_us;
    rd_state->num_frames_requested = rd_state->idle_poll_due_us = rd_state->autosave_due_us = 0;
    U64 saved_gen = rd_state->autosave_change_gen;
    rd_autosave_when_due(1, now_time_us());
    StateCheck(rd_state->autosave_due_us != 0 && rd_state->idle_poll_due_us == rd_state->autosave_due_us);
    rd_state->autosave_due_us = 1;
    rd_state->idle_poll_due_us = 0;
    rd_autosave_when_due(0, now_time_us());
    StateCheck(rd_state->autosave_change_gen != saved_gen && !rd_autosave());
    StateCheck(rd_state->autosave_due_us == 0 && rd_state->idle_poll_due_us == 0 && rd_state->num_frames_requested == 0);
    rd_state->num_frames_requested = frames;
    rd_state->idle_poll_due_us = poll_due_us;
  }
  state_pump();

  //- A change is written a second after it is first seen, not at once.
  {
    state = ws->sidebar;
    String8 path = push_str8f(scratch.arena, "%S/dashboard.record", state->records_dir);
    String8 before = data_from_file_path(scratch.arena, path);
    state_level_choose(ws, str8_lit("project"), str8_lit("project:p"), str8_lit("My own order"));
    U64 now = 1000000;
    // Waiting to write it draws nothing: a poll is due by then, and no frame.
    U64 frames = rd_state->num_frames_requested, poll_due_us = rd_state->idle_poll_due_us;
    rd_state->num_frames_requested = rd_state->idle_poll_due_us = 0;
    U64 written_by_us = now_time_us() + 1000*1000;
    uishell_sidebar_records_save(state, now, 0);
    StateCheck(rd_state->num_frames_requested == 0);
    StateCheck(rd_state->idle_poll_due_us >= written_by_us && rd_state->idle_poll_due_us <= now_time_us() + 1000*1000);
    uishell_sidebar_records_save(state, now+999, 0);
    rd_state->num_frames_requested = frames;
    rd_state->idle_poll_due_us = poll_due_us;
    StateCheck(str8_match(data_from_file_path(scratch.arena, path), before, 0));
    uishell_sidebar_records_save(state, now+1000, 0);
    String8 after = data_from_file_path(scratch.arena, path);
    // Its bytes are the core's; only that they changed is Wheelhouse's to see.
    StateCheck(after.size && !str8_match(after, before, 0));

    // A write that fails (here a directory where the record goes; on
    // Windows, a reader holding the file) is tried again a second later,
    // with nothing else changing.
    state_level_choose(ws, str8_lit("project"), str8_lit("project:p"), str8_lit("Sort by name"));
    delete_file_at_path(path);
    String8 blocker = push_str8f(scratch.arena, "%S/blocker", path);
    make_directory(path);
    write_data_to_file_path(blocker, str8_lit("x"));
    now += 10000;
    uishell_sidebar_records_save(state, now, 0);
    // The next try, too, is a poll and not a frame.
    frames = rd_state->num_frames_requested, poll_due_us = rd_state->idle_poll_due_us;
    rd_state->num_frames_requested = rd_state->idle_poll_due_us = 0;
    written_by_us = now_time_us() + 1000*1000;
    uishell_sidebar_records_save(state, now+1000, 0);
    StateCheck(rd_state->num_frames_requested == 0);
    StateCheck(rd_state->idle_poll_due_us >= written_by_us && rd_state->idle_poll_due_us <= now_time_us() + 1000*1000);
    rd_state->num_frames_requested = frames;
    rd_state->idle_poll_due_us = poll_due_us;
    StateCheck(folder_path_exists(path));
    delete_file_at_path(blocker);
    rmdir((char *)path.str);
    uishell_sidebar_records_save(state, now+1500, 0);
    StateCheck(!file_path_exists(path));
    uishell_sidebar_records_save(state, now+2000, 0);
    String8 retried = data_from_file_path(scratch.arena, path);
    StateCheck(retried.size && !str8_match(retried, after, 0));
  }

  //- The Dashboard directory named on the command line holds the records;
  // this device's area holds its windows, and the user file only settings.
  UIShell_Dashboard *dashboard = &uishell_dashboard;
  String8 dashboard_a = push_str8_copy(scratch.arena, dashboard->dir);
  {
    uishell_cmd("write_user_data");
    state_pump();
    StateCheck(str8_match(dashboard_a, push_str8f(scratch.arena, "%S/dashboard-a", dir), 0));
    StateCheck(str8_match(str8_skip_chop_whitespace(data_from_file_path(scratch.arena, push_str8f(scratch.arena, "%S/id", dashboard_a))),
                          dashboard->id, 0));
    StateCheck(str8_match(dashboard->presentation_path, push_str8f(scratch.arena, "%S/presentation/%S.wheelhouse", dir, dashboard->id), 0));
    String8 presentation = data_from_file_path(scratch.arena, dashboard->presentation_path);
    StateCheck(str8_find_needle(presentation, 0, str8_lit("window:"), 0) < presentation.size);
    // A workspace's name is its record's (an overlay edit), not this device's.
    CFG_Node *notes = state_workspace_labelled(cfg_node_from_id(ws->cfg_id), str8_lit("Notes"));
    String8 record = data_from_file_path(scratch.arena, push_str8f(scratch.arena, "%S/workspace-%S.record", dashboard_a, uishell_workspace_id_text_from_cfg(notes)));
    StateCheck(str8_find_needle(presentation, 0, str8_lit("Notes"), 0) == presentation.size &&
               str8_find_needle(record, 0, str8_lit("Notes"), 0) < record.size);
    StateCheck(file_path_exists(push_str8f(scratch.arena, "%S/dashboard.record", dashboard_a)));
    String8 user = data_from_file_path(scratch.arena, rd_state->user_path);
    StateCheck(user.size != 0 && str8_find_needle(user, 0, str8_lit("keybindings"), 0) == user.size &&
               str8_find_needle(user, 0, str8_lit("\nwindow:"), 0) == user.size);
  }

  //- A Dashboard opened for the first time starts afresh, and two opened
  // alternately keep their own workspaces, sidebars and records.
  {
    String8List ids_a = state_workspace_ids(scratch.arena);
    String8 dashboard_b = push_str8f(scratch.arena, "%S/dashboard-b", dir);
    ws = state_restart(ws, &theme, dashboard_b);
    StateCheck(str8_match(dashboard->dir, dashboard_b, 0));
    StateCheck(state_find_local(ws->sidebar, str8_lit("Notes")) == WHEELHOUSE_NONE);
    window = cfg_node_from_id(ws->cfg_id);
    uishell_cmd("new_workspace", .window = window->id);
    state_frame(ws);
    CFG_Node *only_b = cfg_node_child_list_from_string(scratch.arena, window, str8_lit("workspace")).last->v;
    state_setting_edit(only_b, str8_lit("label"), str8_lit("Only in B"));
    state_frame(ws);
    String8 only_b_id = push_str8_copy(scratch.arena, uishell_workspace_id_text_from_cfg(only_b));
    String8List ids_b = state_workspace_ids(scratch.arena);
    for(String8Node *b = ids_b.first; b; b = b->next)
    {
      String8 id = str8_postfix(b->string, 36);
      for(String8Node *a = ids_a.first; a; a = a->next) { StateCheck(str8_find_needle(a->string, 0, id, 0) == a->string.size); }
    }
    for(U32 round = 0; round < 2; round++)
    {
      ws = state_restart(ws, &theme, dashboard_a);
      StringJoin join = {.sep = str8_lit("\n")};
      String8List ids = state_workspace_ids(scratch.arena);
      StateCheck(str8_match(str8_list_join(scratch.arena, &ids_a, &join), str8_list_join(scratch.arena, &ids, &join), 0));
      StateCheck(state_find_local(ws->sidebar, str8_lit("Notes")) != WHEELHOUSE_NONE);
      StateCheck(state_find_local(ws->sidebar, str8_lit("Only in B")) == WHEELHOUSE_NONE);
      ws = state_restart(ws, &theme, dashboard_b);
      ids = state_workspace_ids(scratch.arena);
      StateCheck(str8_match(str8_list_join(scratch.arena, &ids_b, &join), str8_list_join(scratch.arena, &ids, &join), 0));
      StateCheck(state_find_local(ws->sidebar, str8_lit("Only in B")) != WHEELHOUSE_NONE);
      StateCheck(state_find_local(ws->sidebar, str8_lit("Notes")) == WHEELHOUSE_NONE);
    }
    StateCheck(file_path_exists(push_str8f(scratch.arena, "%S/workspace-%S.record", dashboard_b, only_b_id)));
    StateCheck(!file_path_exists(push_str8f(scratch.arena, "%S/workspace-%S.record", dashboard_a, only_b_id)));
    // Without --dashboard, a launch opens the one opened last.
    rd_autosave();
    state_pump();
    uishell_dashboard_open(str8_zero(), dir);
    StateCheck(str8_match(dashboard->dir, dashboard_b, 0));
  }

  //- A user file saved before Dashboards keeps its windows, unread: no
  // Dashboard imports them, and an older build still finds them.
  {
    rd_autosave();
    state_pump();
    rd_window_state_release(ws);
    String8 user_path = push_str8_copy(scratch.arena, rd_state->user_path);
    StateCheck(append_data_to_file_path(user_path, str8_lit("window:\n{\n size: 900 600\n workspace:\n {\n  label: \"Before Dashboards\"\n }\n}\n")));
    UISHELL_APP_INITIAL_LOAD(user_path, rd_state->project_path);
    state_pump();
    ws = state_open_window(&theme);
    StateCheck(state_find_local(ws->sidebar, str8_lit("Before Dashboards")) == WHEELHOUSE_NONE);
    StateCheck(state_find_local(ws->sidebar, str8_lit("Only in B")) != WHEELHOUSE_NONE);
    uishell_cmd("write_user_data");
    state_pump();
    String8 user = data_from_file_path(scratch.arena, user_path);
    StateCheck(str8_find_needle(user, 0, str8_lit("Before Dashboards"), 0) < user.size);
    String8 presentation = data_from_file_path(scratch.arena, dashboard->presentation_path);
    StateCheck(str8_find_needle(presentation, 0, str8_lit("Before Dashboards"), 0) == presentation.size);
  }

  //- An older build's user file opens with the settings, colors and shortcuts
  // it had, which move to the person's own file. The older build may still
  // open it, so it is byte for byte as it was, and stays so until a setting
  // of this device's changes; then what the older build had is still in it.
  {
    rd_autosave();
    state_pump();
    rd_window_state_release(ws);
    String8 user_path = push_str8_copy(scratch.arena, rd_state->user_path), project_path = push_str8_copy(scratch.arena, rd_state->project_path);
    String8 last_dashboard = push_str8_copy(scratch.arena, dashboard->dir);
    String8 old_dir = push_str8f(scratch.arena, "%S/older", dir), you_path = push_str8f(scratch.arena, "%S/you.kdl", old_dir);
    String8 old_path = push_str8f(scratch.arena, "%S/user", old_dir);
    make_directory(old_dir);
#define StateMain (OS_MAC ? "super" : "ctrl")
    String8 theirs = push_str8f(scratch.arena,
      "theme: \"Solarized (Light)\"\nanimations: 1\ndrop_shadows: 0\npanel_gap: 0.25f\nbackground_blur: 0\ncrt_curvature: 0.25\n"
      "code_font: \"/fonts/mono.ttf\"\nautomation: \"off\"\ntheme_color:\n{\n  tags: \"tab recessed\"\n  value: 0x191919ff\n}\n"
      "keybindings:\n{\n  {open o %s}\n  {goto_line l %s}\n  {fly k %s shift}\n  {accept return}\n}\n", StateMain, StateMain, StateMain);
#undef StateMain
    String8 old = push_str8f(scratch.arena, "%s0.0.1 user file\n\n%S", RD_APP_CONFIG_MAGIC, theirs);
    write_data_to_file_path(old_path, old);
    uishell_dashboard_open(str8_zero(), old_dir);
    UISHELL_APP_INITIAL_LOAD(old_path, str8_zero());
    state_pump();
    ws = state_open_window(&theme);
    CFG_Node *user = rd_user_cfg();
    StateCheck(str8_match(rd_user_setting(str8_lit("theme")), str8_lit("Solarized (Light)"), 0));
    StateCheck(str8_match(rd_user_setting(str8_lit("glass")), str8_lit("tint"), 0));
    StateCheck(str8_match(rd_user_setting(str8_lit("code_font")), str8_lit("/fonts/mono.ttf"), 0));
    StateCheck(str8_match(rd_user_setting(str8_lit("automation")), str8_lit("off"), 0));
    UIShell_RegsScope(.window = ws->cfg_id)
    {
      StateCheck(!rd_setting_b32_from_name(str8_lit("drop_shadows")) && rd_setting_b32_from_name(str8_lit("animations")));
      StateCheck(rd_setting_f32_from_name(str8_lit("panel_gap")) == 0.25f);
    }
    RD_ThemeColorArray colors = rd_theme_colors_from_user_project(scratch.arena);
    StateCheck(colors.count == 1 && str8_match(colors.v[0].tags, str8_lit("tab recessed"), 0) && colors.v[0].rgba == 0x191919ff);
    struct { char *name; CFG_Binding binding; } shortcuts[] =
    {
      {"goto_line", {WM_Key_L, WM_Modifier_Accel}},
      {"fly", {WM_Key_K, WM_Modifier_Accel|WM_Modifier_Shift}},
      // One the file lacks, which can't be told from one that is newer.
      {"goto_line", {WM_Key_G, WM_Modifier_Accel}},
      {"open_palette", {WM_Key_F1, 0}},
    };
    rd_key_map_refresh();
    for EachElement(i, shortcuts)
    {
      WM_Event press = {.kind = WM_EventKind_Press, .key = shortcuts[i].binding.key, .modifiers = shortcuts[i].binding.modifiers};
      StateCheck(str8_match(cfg_command_from_menu_or_binding(scratch.arena, rd_state->key_map, &press), str8_cstring(shortcuts[i].name), 0));
    }
    for(U32 save = 0; save < 2; save += 1)
    {
      rd_autosave();
      state_pump();
      StateCheck(str8_match(data_from_file_path(scratch.arena, old_path), old, 0));
      if(save == 0) { uishell_cmd("write_user_data"); }
    }
    String8 yours = data_from_file_path(scratch.arena, you_path);
    StateCheck(str8_match(yours, str8_lit(
      "// What you've changed in Wheelhouse. Anything not here has its default.\n"
      "theme \"Solarized (Light)\"\ndrop_shadows false\npanel_gap 0.25\ncrt_curvature 0.25\nglass \"tint\"\n"
      "theme_color \"tab recessed\" \"#191919ff\"\n\n"
      "shortcuts {\n    goto_line add=\"main+l\"\n    fly add=\"main+shift+k\"\n}\n"), 0));

    // A setting changed writes its own line, and put back takes it out.
    state_setting_edit(user, str8_lit("tab_style"), str8_lit("line"));
    rd_autosave();
    state_pump();
    String8 changed = data_from_file_path(scratch.arena, you_path);
    StateCheck(changed.size == yours.size + str8_lit("tab_style \"line\"\n").size &&
               str8_find_needle(changed, 0, str8_lit("\ntab_style \"line\"\n"), 0) < changed.size);
    state_setting_edit(user, str8_lit("tab_style"), str8_zero());
    rd_autosave();
    state_pump();
    StateCheck(str8_match(data_from_file_path(scratch.arena, you_path), yours, 0));
    StateCheck(str8_match(data_from_file_path(scratch.arena, old_path), old, 0));

    // On this device only: the user file has it, beside all it had.
    rd_user_setting_differs(user, str8_lit("panel_gap"), 1);
    state_setting_edit(user, str8_lit("panel_gap"), str8_lit("0.5"));
    rd_autosave();
    state_pump();
    String8 device = data_from_file_path(scratch.arena, old_path);
    StateCheck(str8_match(data_from_file_path(scratch.arena, you_path), yours, 0));
    StateCheck(!str8_match(device, old, 0) && str8_find_needle(device, 0, str8_lit("this_device:"), 0) < device.size);
    CFG_NodePtrList was = cfg_node_ptr_list_from_string(scratch.arena, rd_state->cfg, str8_zero(), theirs);
    for EachNode(n, CFG_NodePtrNode, was.first)
    {
      String8 text = str8_skip_chop_whitespace(cfg_string_from_tree(scratch.arena, old_dir, n->v));
      StateCheck(text.size != 0 && str8_find_needle(device, 0, text, 0) < device.size);
      cfg_node_release(rd_state->cfg, n->v);
    }
    // It reads so after a restart, and is the same as everywhere again.
    ws = state_restart(ws, &theme, str8_zero());
    user = rd_user_cfg();
    StateCheck(str8_match(rd_user_setting(str8_lit("panel_gap")), str8_lit("0.5"), 0));
    rd_user_setting_differs(user, str8_lit("panel_gap"), 0);
    StateCheck(str8_match(rd_user_setting(str8_lit("panel_gap")), str8_lit("0.25"), 0));
    rd_autosave();
    state_pump();

    // A mistake made in the file by hand: the rest is in use, and it stays.
    String8 slip = push_str8f(scratch.arena, "%Slook = classic\n", yours);
    write_data_to_file_path(you_path, slip);
    uishell_dashboard_open(dashboard->dir, old_dir);
    UISHELL_APP_INITIAL_LOAD(old_path, str8_zero());
    state_pump();
    StateCheck(str8_find_needle(uishell_you_report(), 0, str8_lit("line 13: \"look = classic\" can't be read."), 0) < uishell_you_report().size);
    StateCheck(str8_match(rd_user_setting(str8_lit("theme")), str8_lit("Solarized (Light)"), 0));
    state_setting_edit(rd_user_cfg(), str8_lit("tab_style"), str8_lit("line"));
    rd_autosave();
    state_pump();
    StateCheck(str8_match(rd_user_setting(str8_lit("tab_style")), str8_lit("line"), 0));
    StateCheck(str8_match(data_from_file_path(scratch.arena, you_path), slip, 0));

    uishell_dashboard_open(last_dashboard, dir);
    UISHELL_APP_INITIAL_LOAD(user_path, project_path);
    state_pump();
    ws = state_open_window(&theme);
  }

  //- A new Dashboard's first frame draws its sidebar before anything else
  // observes it. The core placed the container of local sections, as it
  // does before any are published; with them published, the core drops its
  // tab and the panel that empties when it reconciles. The first
  // observation is a section View's render, in the middle of drawing the
  // sidebar's panel tree: it must not release a panel the tree is walking
  // (whose links are cleared), and there is none to release. The sidebar
  // follows the core's document, which the window has no edit of its own
  // to commit over.
  {
    String8 dashboard_b = push_str8_copy(scratch.arena, dashboard->dir);
    state_draw_sidebar = 1;
    ws = state_restart(ws, &theme, push_str8f(scratch.arena, "%S/dashboard-d", dir));
    state_draw_sidebar = 0;
    window = cfg_node_from_id(ws->cfg_id);
    String8 container = {0};
    for(U64 i = 0; i < uishell_sidebar_node_count(ws->sidebar); i++)
    {
      UIShell_SidebarNode node = {0};
      if(uishell_sidebar_node_at(ws->sidebar, i, &node) == UIShell_SidebarRole_Container)
      { container = push_str8_copy(scratch.arena, uishell_sidebar_string(node.key)); }
    }
    StateCheck(container.size != 0 && uishell_sidebar_region_view(window, container) == &cfg_nil_node);
    StateCheck(uishell_sidebar_region_view(window, uishell_sidebar_local_key(scratch.arena, str8_lit("workspaces"))) != &cfg_nil_node);
    state_window_frame(ws);
    state_check_sidebar(ws, 0);
    ws = state_restart(ws, &theme, dashboard_b);
  }

  //- A sidebar panel shows one of its sections; a section's panel has no tab
  // bar to choose another. The Selected View of a panel holding a second
  // section released with no settle (as a test's cleanup or a hand edit
  // does) leaves the other unselected: the next frame selects it, and
  // the core's record keeps it selected. A record selecting none of a
  // panel's tabs, which the core allows, restores with its first shown,
  // and the section draws its body.
  {
    window = cfg_node_from_id(ws->cfg_id);
    String8 key = state_section_key(scratch.arena, ws->sidebar, str8_lit("Projects"));
    CFG_Node *view = uishell_sidebar_region_view(window, key);
    StateCheck(view != &cfg_nil_node);
    String8 sidebar_before = state_sidebar_text(scratch.arena);
    CFG_Node *added = uishell_sidebar_local_new_view(rd_panel_from_cfg(view), str8_lit("transient"));
    StateCheck(added != &cfg_nil_node && !rd_view_is_selected(rd_view_address_from_cfg(view)));
    cfg_node_release(rd_state->cfg, added);
    state_frame(ws);
    StateCheck(rd_view_is_selected(rd_view_address_from_cfg(view)));
    StateCheck(str8_match(state_sidebar_text(scratch.arena), sidebar_before, 0));
    state_check_sidebar_committed(ws);

    // The core's record, with that panel selecting none of its tabs. The
    // window, unchanged, has nothing to commit over it before the restart.
    UIShell_SidebarDoc doc = uishell_sidebar_store_doc(scratch.arena, ws->sidebar, window);
    StateCheck(uishell_sidebar_store_version(window) == ws->sidebar->sidebar_version);
    U64 unselected = 0;
    for(U64 i = 0; i < doc.panel_count; i++)
    {
      WheelhouseDocPanel *p = &doc.panels[i];
      if(p->kind != WHEELHOUSE_PANEL_TABS || p->tab_count == 0 || !str8_match(uishell_sidebar_string(p->tabs[0]), key, 0)) { continue; }
      p->selected = WHEELHOUSE_NONE;
      unselected += 1;
    }
    StateCheck(unselected == 1);
    String8List placed = {0};
    WheelhouseSidebarArrangement *after = uishell_sidebar_store_commit(scratch.arena, ws->sidebar, &doc, ws->sidebar->sidebar_generation, &placed);
    StateCheck(after && after->status == WHEELHOUSE_COMMITTED);
    U64 committed = after ? after->generation : 0;
    wheelhouse_sidebar_arrangement_free(after);
    ws->sidebar->sidebar_generation = committed;
    uishell_store_set_setting(window, str8_lit("sidebar_generation"), push_str8f(scratch.arena, "%I64u", committed));
    ws = state_restart(ws, &theme, str8_zero());
    window = cfg_node_from_id(ws->cfg_id);
    view = uishell_sidebar_region_view(window, key);
    StateCheck(view != &cfg_nil_node && rd_view_is_selected(rd_view_address_from_cfg(view)));
    String8 sidebar_after = state_sidebar_text(scratch.arena);
    StateCheck(str8_match(sidebar_after, sidebar_before, 0));
    if(!str8_match(sidebar_after, sidebar_before, 0)) { fprintf(stderr, "before:\n%.*s\nafter:\n%.*s\n", str8_varg(sidebar_before), str8_varg(sidebar_after)); }
    state_check_sidebar_committed(ws);
    state_sidebar_draw(ws);
    UI_Key root = ui_key_from_stringf(ui_key_zero(), "wheelhouse_section_%S", key);
    StateCheck(!ui_box_is_nil(ui_box_from_key(ui_key_from_stringf(root, "section_body_%S", key))));
    state_frame(ws);
    state_check_sidebar_committed(ws);
  }

  //- A local workspace saved before Workspace IDs, whose sidebar entity was
  // a GUID of its own: its ID takes the GUID's place wherever the window
  // names it (as a pin's or a saved order's entity, in the keys saved before
  // records, which a new core imports after IDs are given).
  {
    window = cfg_node_from_id(ws->cfg_id);
    String8 guid = str8_lit("0F1E2D3C-4B5A-6978-8796-A5B4C3D2E1F0");
    CFG_Node *legacy = cfg_node_new(rd_state->cfg, window, str8_lit("detached_workspace"));
    cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, legacy, str8_lit("local_entity")), guid);
    CFG_Node *reference = cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, window, str8_lit("sidebar_order")), guid);
    String8 id = push_str8_copy(scratch.arena, uishell_workspace_id_text_from_cfg(legacy));
    StateCheck(id.size == 36 && str8_match(reference->string, id, 0));
    StateCheck(cfg_node_child_from_string(legacy, str8_lit("local_entity")) == &cfg_nil_node);
    StateCheck(uishell_workspace_cfg_id_from_id(uishell_workspace_id_from_cfg(legacy)) == legacy->id);
  }

  //- A window saved before Window IDs, which named its records directory by
  // an ID of its own: that ID becomes its Window ID, so the directory stays
  // its own.
  {
    window = cfg_node_from_id(ws->cfg_id);
    StateCheck(uishell_window_from_id(uishell_window_id_from_cfg(window)) == window);
    String8 records = str8_lit("01890a5d-ac96-774b-bcce-b302099a8057");
    CFG_Node *legacy = cfg_node_new(rd_state->cfg, &cfg_nil_node, str8_lit("window"));
    cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, legacy, str8_lit("wheelhouse_records")), records);
    StateCheck(str8_match(uishell_window_id_text_from_cfg(legacy), records, 0));
    StateCheck(cfg_node_child_from_string(legacy, str8_lit("wheelhouse_records")) == &cfg_nil_node);
    cfg_node_release(rd_state->cfg, legacy);
  }

  //- Subscriptions. A Dashboard without any has only local facts. Adding
  // one saves it in the Dashboard and starts its Content Provider: the one
  // to Flotilla's own daemon reads flotillad's tables, and one to another
  // host's Tender publication, with no Tender here, waits for it and says
  // so. A daemon reached over ssh is no subscription any more.
  {
    StateCheck(uishell_subscriptions.first == 0);
    String8 local = cmd_line_string(cmdline, str8_lit("andamento_socket"));
    StateCheck(local.size != 0);
    String8 flotillad = cmd_line_string(cmdline, str8_lit("fake_flotillad"));
    String8 socket = push_str8f(scratch.arena, "%S/flotilla.sock", str8_chop_last_slash(local));
    setenv("FLOTILLA_DAEMON_SOCKET", (char *)socket.str, 1);
    setenv("TENDER_ROOT", (char *)push_str8f(scratch.arena, "%S/tender", str8_chop_last_slash(local)).str, 1);
    uishell_subscriptions_go_live();
    window = cfg_node_from_id(ws->cfg_id);
    String8 beta_publication = str8_lit("tender/beta:flotilla/http");
    uishell_cmd("add_flotilla_subscription", .window = window->id, .string = str8_lit("default"));
    uishell_cmd("add_flotilla_subscription", .window = window->id, .string = beta_publication);
    // The same publication again adds nothing, nor does a daemon over ssh.
    uishell_cmd("add_flotilla_subscription", .window = window->id, .string = beta_publication);
    uishell_cmd("add_flotilla_subscription", .window = window->id, .string = str8_lit("ssh://beta"));
    state_pump();
    StateCheck(uishell_subscriptions.count == 2);
    UIShell_Subscription *own = uishell_subscription_from_text(str8_lit("default"));
    UIShell_Subscription *beta = uishell_subscription_from_text(beta_publication);
    StateCheck(own && beta && own != beta);
    String8 own_id = push_str8_copy(scratch.arena, own->id), beta_id = push_str8_copy(scratch.arena, beta->id);
    UIShell_WorkspaceId parsed = {0};
    StateCheck(uishell_workspace_id_from_string(own_id, &parsed) && (parsed.v[6] >> 4) == 7);
    String8 saved = data_from_file_path(scratch.arena, push_str8f(scratch.arena, "%S/subscriptions.wheelhouse", dashboard->dir));
    StateCheck(str8_find_needle(saved, 0, push_str8f(scratch.arena, "subscription:\n{\n  id: \"%S\"\n  kind: \"flotilla\"\n  publication: \"%S\"\n}", beta_id, beta_publication), 0) < saved.size);
    StateCheck(str8_find_needle(saved, 0, own_id, 0) < saved.size);
    // Beta reads through its Binding, waiting while no Tender answers here;
    // the failure's details say so, and beta, which has nothing of the
    // fleet's, is stale.
    String8 no_tender = str8_lit("waiting: Tender isn't answering here");
    StateCheck(own->tables != 0 && beta->tables != 0);
    StateWaitFor(ws, str8_match(str8_prefix(beta->status, no_tender.size), no_tender, 0) && beta->stale);
    {
      // Seconds later, as a fleet that has just gone isn't missed yet.
      WheelhouseNoticeTime later = uishell_notices_now();
      later.us += 10000000;
      WheelhouseText name = {0}, why = {0};
      B32 told = 0;
      for(U64 i = 0; wheelhouse_notices_lost(uishell_notices()->store, i, later, &name, &why); i++)
      { told |= str8_match(uishell_sidebar_string(name), beta_publication, 0) && str8_match(uishell_sidebar_string(why), beta->status, 0); }
      StateCheck(told);
    }
    String8 project = str8_lit("project"), fleet = str8_lit("project:fleet"), session = str8_lit("session");
    String8 s1 = str8_lit("host:feta/convoy:c1/role:coder/session:s1");
    // Until flotillad serves its listing, what the provider gives isn't the
    // fleet: it is stale, with nothing.
    StateWaitFor(ws, own->stale);
    StateCheck(state_count_from(ws->sidebar, project, fleet, own_id, 0) == 0);
    pid_t daemon = state_flotillad_start(flotillad, socket);
    StateWaitFor(ws, !own->stale && state_count_from(ws->sidebar, project, fleet, own_id, 0) == 1 &&
                     state_count_from(ws->sidebar, session, s1, own_id, 0) >= 1);
    StateCheck(state_count_from(ws->sidebar, project, fleet, beta_id, 0) == 0);
    // Opening its session opens a workspace on the subscription's entity.
    UIShell_SidebarIntent activate = {0};
    for(U64 i = 0; i < uishell_sidebar_node_count(ws->sidebar); i++)
    {
      UIShell_SidebarNode node = {0};
      uishell_sidebar_node(ws->sidebar, i, &node);
      if(str8_match(uishell_sidebar_string(node.entity.id), s1, 0) && node.openable) { activate = uishell_sidebar_activate_intent(node); break; }
    }
    state_click(ws, activate);
    CFG_Node *opened = cfg_node_from_id(ws->root_controlled_split_selected_workspace_id);
    StateCheck(str8_match(uishell_workspace_cfg_subject_provider(opened), own_id, 0));
    state_write(dir, "subscriptions_two.txt");

    //- flotillad going down makes the provider stale: its rows stay,
    // marked, until its tables are read again.
    state_flotillad_stop(daemon);
    StateWaitFor(ws, own->stale);
    B32 stale = 0;
    StateCheck(state_count_from(ws->sidebar, project, fleet, own_id, &stale) == 1 && stale);
    state_write(dir, "subscriptions_stale.txt");
    daemon = state_flotillad_start(flotillad, socket);
    StateWaitFor(ws, !own->stale);
    stale = 0;
    StateCheck(state_count_from(ws->sidebar, project, fleet, own_id, &stale) == 1 && !stale);
    state_write(dir, "subscriptions_fresh.txt");

    //- A subscription's entity has a hover card, as a local one does: its
    // row's card opens on the entity under the subscription's provider (the
    // same kind and ID from the host's provider is another entity) with its
    // details. Pinned, the pin keeps the provider.
    WheelhouseEntity fleet_own = uishell_sidebar_entity(push_str8_copy(scratch.arena, own_id), project, fleet);
    String8 fleet_pin = str8_zero();
    {
      UIShell_SidebarNode row = {0};
      for(U64 i = 0; i < uishell_sidebar_node_count(ws->sidebar); i++)
      {
        UIShell_SidebarNode node = {0};
        uishell_sidebar_node(ws->sidebar, i, &node);
        if(!node.is_section && uishell_sidebar_card_entity_match(node.entity, fleet_own)) { row = node; break; }
      }
      StateCheck(uishell_sidebar_card_entity_match(row.entity, fleet_own));
      // Hovering the row past the open delay, as the sidebar's render reports it.
      UIShell_HoverCard *card = &ws->sidebar->cards[0];
      UI_Box source = {.key = ui_key_make(0x5eb5), .rect = r2f32p(0, 0, 100, 20)};
      UI_Signal hover = {.box = &source, .f = UI_SignalFlag_Hovering};
      uishell_sidebar_card_source_at(ws->sidebar, row, hover, str8_zero(), 0, 1000000);
      uishell_sidebar_card_source_at(ws->sidebar, row, hover, str8_zero(), 0, 1000000+UIShell_HoverCardOpenDelayUS);
      StateCheck(card->open && uishell_sidebar_card_entity_match(card->subject, fleet_own));
      UIShell_SidebarNode found = {0};
      U64 index = card->open ? uishell_sidebar_card_find(ws->sidebar, card->subject, &found) : WHEELHOUSE_NONE;
      WheelhouseCardInfo detail = {0};
      StateCheck(index != WHEELHOUSE_NONE && uishell_sidebar_card_info(ws->sidebar, index, &detail));
      StateCheck(uishell_sidebar_card_entity_match(detail.entity, fleet_own) && detail.field_count > 0 &&
                 str8_match(uishell_sidebar_string(detail.label), str8_lit("Fleet"), 0));
      StateCheck(uishell_sidebar_card_find(ws->sidebar, uishell_sidebar_entity(uishell_sidebar_host_provider, project, fleet), 0) == WHEELHOUSE_NONE);
      // Pin on its hover card.
      UIShell_LocalPin *pinned = uishell_sidebar_card_pin(ws, card, 0);
      StateCheck(pinned && uishell_sidebar_card_entity_match(uishell_sidebar_pin_entity(pinned), fleet_own));
      fleet_pin = pinned ? push_str8_copy(scratch.arena, pinned->ghost) : str8_zero();
      uishell_sidebar_card_close(card);
      state_frame(ws);
      // Its ghost row offers the subscription entity's card.
      UIShell_SidebarNode ghost = {0};
      StateCheck(state_find(ws->sidebar, str8_lit(".ref"), fleet_pin, &ghost));
    }

    //- A restart opens the Dashboard's subscriptions again and reconnects
    // them. One an older Dashboard saved with a daemon over ssh is kept, and
    // says it isn't read, rather than falling back to anything.
    String8 legacy_id = str8_lit("01900000-0000-7000-8000-000000000001");
    {
      String8 path = push_str8f(scratch.arena, "%S/subscriptions.wheelhouse", dashboard->dir);
      String8 legacy = push_str8f(scratch.arena, "%Ssubscription:\n{\n  id: \"%S\"\n  kind: \"flotilla\"\n  daemon: \"ssh://gamma\"\n}\n",
        data_from_file_path(scratch.arena, path), legacy_id);
      StateCheck(write_data_to_file_path(path, legacy));
    }
    ws = state_restart(ws, &theme, push_str8_copy(scratch.arena, dashboard->dir));
    StateCheck(uishell_subscriptions.count == 3);
    own = uishell_subscription_from_text(own_id);
    beta = uishell_subscription_from_text(beta_id);
    UIShell_Subscription *gamma = uishell_subscription_from_text(str8_lit("ssh://gamma"));
    StateCheck(gamma && str8_match(gamma->id, legacy_id, StringMatchFlag_CaseInsensitive) && gamma->tables == 0 && gamma->stale &&
               str8_find_needle(gamma->status, 0, str8_lit("tender/<fingerprint>:flotilla/http"), 0) < gamma->status.size);
    StateCheck(own && beta);
    StateWaitFor(ws, beta && str8_match(str8_prefix(beta->status, no_tender.size), no_tender, 0));
    StateWaitFor(ws, !own->stale && state_count_from(ws->sidebar, project, fleet, own_id, 0) == 1);
    state_write(dir, "subscriptions_restarted.txt");
    // The pin of the project survives the restart with its provider, and
    // its card, opened from the saved pin, finds its details.
    {
      UIShell_LocalPin *pin = uishell_sidebar_pin_find(cfg_node_from_id(ws->cfg_id), fleet_own);
      StateCheck(pin != 0);
      UIShell_HoverCard *pinned = pin ? uishell_sidebar_saved_card(ws, pin) : 0;
      UIShell_SidebarNode found = {0};
      StateCheck(pinned && uishell_sidebar_card_entity_match(pinned->subject, fleet_own) &&
                 uishell_sidebar_card_find(ws->sidebar, pinned->subject, &found) != WHEELHOUSE_NONE &&
                 str8_match(uishell_sidebar_string(found.label), str8_lit("Fleet"), 0));
      if(pinned) { uishell_sidebar_card_close(pinned); }
      state_frame(ws);
    }

    //- A window opened while another is open gets what the provider has
    // given the first window's core.
    {
      char *error = 0;
      WheelhouseCore *core = wheelhouse_create(uishell_sidebar_live_config.str, uishell_sidebar_live_config.size, &error);
      wheelhouse_string_free(error);
      StateCheck(core != 0);
      if(core)
      {
        uishell_subscriptions_prepare_core(core);
        UIShell_SidebarState other = {.initialized = 1, .core = core};
        uishell_sidebar_refresh(&other);
        StateCheck(state_count_from(&other, project, fleet, own_id, 0) == 1);
        wheelhouse_destroy(core);
      }
    }

    //- Removing a subscription stops its provider and retracts its facts;
    // the workspace open on its session stays, retained.
    window = cfg_node_from_id(ws->cfg_id);
    uishell_cmd("remove_subscription", .window = window->id, .string = own_id);
    state_pump();
    state_frame(ws);
    StateCheck(uishell_subscriptions.count == 2 && uishell_subscription_from_text(own_id) == 0);
    StateCheck(state_count_from(ws->sidebar, session, s1, own_id, 0) >= 1);
    saved = data_from_file_path(scratch.arena, push_str8f(scratch.arena, "%S/subscriptions.wheelhouse", dashboard->dir));
    StateCheck(str8_find_needle(saved, 0, own_id, 0) == saved.size && str8_find_needle(saved, 0, beta_id, 0) < saved.size);
    state_write(dir, "subscriptions_removed.txt");
    uishell_subscriptions_close();
    state_flotillad_stop(daemon);
  }

  //- Settings and Fleets open in the Settings workspace, each in front when it
  // is asked for, and the one open is the one shown.
  {
    window = cfg_node_from_id(ws->cfg_id);
    CFG_ID before = ws->root_controlled_split_selected_workspace_id;
    char *pages[] = {"connect", "user_settings"};
    CFG_ID opened = 0;
    for EachElement(i, pages)
    {
      for(U64 time = 0; time < 2; time += 1)
      {
        state_show_workspace(ws, before);
        if(i == 0) { uishell_cmd("connect", .window = window->id); }
        else       { uishell_cmd("user_settings", .window = window->id); }
        for(U64 f = 0; f < 3; f += 1) { state_window_frame(ws); }
        CFG_Node *workspace = cfg_node_from_id(ws->root_controlled_split_selected_workspace_id);
        StateCheck(workspace->id != before && (!opened || workspace->id == opened));
        opened = workspace->id;
        RD_PanelTree tree = state_panels(scratch.arena, workspace);
        U64 open = 0;
        for(RD_PanelNode *p = tree.root; p != &rd_nil_panel_node; p = rd_panel_node_rec__depth_first_pre(tree.root, p).next)
        {
          for(RD_ViewAddressNode *t = p->tabs.first; t; t = t->next)
          {
            if(!str8_match(rd_cfg_from_view(t->v)->string, str8_cstring(pages[i]), 0)) { continue; }
            open += 1;
            StateCheck(rd_view_address_match(p->selected_tab, t->v));
          }
        }
        StateCheck(open == 1);
      }
    }

    // The Settings workspace's strip lists its pages: the View has no list of
    // its own, and goes to the one chosen there.
    CFG_Node *settings = cfg_node_from_id(opened);
    RD_ViewAddress view = uishell_store_placed_view(settings, str8_lit("t:settings"));
    StateCheck(!rd_view_address_is_nil(view));
    for(U64 i = 0; i < 3; i += 1) { state_window_frame(ws); }
    RD_ViewState *vs = rd_view_state_from_view(view);
    StateCheck(ws->tool_strip_shown && vs->places_listed && vs->place_count > 1);
    StateCheck(str8_match(state_place_showing(vs), str8_lit("theme"), 0));
    uishell_tool_strip_request(ws, str8_lit("place/t:settings/keys"));
    for(U64 i = 0; i < 3; i += 1) { state_window_frame(ws); }
    StateCheck(str8_match(state_place_showing(vs), str8_lit("keys"), 0));

    // Fleets is listed after them, by its slot.
    RD_ViewAddress fleets = uishell_store_placed_view(settings, str8_lit("t:fleets"));
    StateCheck(!rd_view_address_is_nil(fleets) && str8_match(rd_cfg_from_view(fleets)->string, str8_lit("connect"), 0));
    StateCheck(str8_match(rd_view_label_from_cfg(rd_cfg_from_view(fleets)), str8_lit("Fleets"), 0));
    StateCheck(str8_find_needle(state_strip_entries(scratch.arena, settings), 0, str8_lit("t:fleets"), 0) < state_strip_entries(scratch.arena, settings).size);

    // Beside something else it has its own picker, and clicking between the
    // two leaves the strip as it was.
    state_show_workspace(ws, before);
    CFG_Node *workspace = cfg_node_from_id(before);
    RD_PanelTree tree = state_panels(scratch.arena, workspace);
    RD_PanelNode *leaf = tree.root;
    while(leaf->first != &rd_nil_panel_node) { leaf = leaf->first; }
    RD_ViewAddress other = leaf->selected_tab;
    RD_PanelAddress panel = leaf->address;
    uishell_cmd("build_tab", .window = window->id, .panel = panel, .string = str8_lit("user_settings"));
    state_pump();
    for(U64 i = 0; i < 3; i += 1) { state_window_frame(ws); }
    RD_ViewAddress beside = rd_nil_view_address;
    tree = state_panels(scratch.arena, workspace);
    for(RD_PanelNode *p = tree.root; p != &rd_nil_panel_node; p = rd_panel_node_rec__depth_first_pre(tree.root, p).next)
    {
      for(RD_ViewAddressNode *t = p->tabs.first; t; t = t->next)
      { if(str8_match(rd_cfg_from_view(t->v)->string, str8_lit("user_settings"), 0)) { beside = t->v; } }
    }
    StateCheck(!rd_view_address_is_nil(beside) && !rd_view_state_from_view(beside)->places_listed);
    String8 listed = {0};
    RD_ViewAddress each[] = {beside, other};
    for EachElement(i, each)
    {
      UIShell_RegsScope(.window = window->id, .panel = panel, .view = each[i], .tab = each[i]) { uishell_cmd("focus_tab"); }
      state_pump();
      for(U64 f = 0; f < 2; f += 1) { state_window_frame(ws); }
      String8 now = state_strip_entries(scratch.arena, workspace);
      StateCheck(i == 0 || str8_match(now, listed, 0));
      listed = now;
    }
    uishell_cmd("close_tab", .window = window->id, .panel = panel, .tab = beside, .view = beside);
    state_pump();

    uishell_cmd("close_workspace", .window = window->id, .cfg = opened);
    state_pump();
    state_frame(ws);
    state_show_workspace(ws, before);
  }

  //- A View's state lives as long as its Slot does in a materialized
  // workspace, whether or not it is drawn: a terminal in a tab that isn't
  // selected and one filtered out by project, all in a workspace that isn't
  // visible, keep their runtimes however many frames
  // pass. Keeping the workspace releases them; reopening it starts them
  // again, the one with a session re-attaching to it.
  {
    window = cfg_node_from_id(ws->cfg_id);
    // Its convoy has landed with no workspace open, so it has no row: it
    // resumes.
    state_multi_state = "Active";
    state_producer(ws->sidebar);
    state_frame(ws);
    CFG_Node *workspace = state_open_coder(ws);
    RD_PanelTree tree = state_panels(scratch.arena, workspace);
    RD_PanelNode *leaf = tree.root;
    while(leaf->first != &rd_nil_panel_node) { leaf = leaf->first; }
    RD_PanelAddress panel = leaf->address;
    char *commands[] = {"make watch", "tail -f build.log", "htop"};
    CFG_Node *terminals[3] = {0};
    for(U64 i = 0; i < ArrayCount(commands); i++)
    {
      uishell_cmd("build_tab", .window = window->id, .panel = panel, .string = str8_lit("terminal"), .expr = str8_cstring(commands[i]));
      state_frame(ws);
      tree = state_panels(scratch.arena, workspace);
      terminals[i] = rd_cfg_from_view(rd_panel_node_from_id(tree.root, panel.id)->tabs.last->v);
      StateCheck(str8_match(terminals[i]->string, str8_lit("terminal"), 0));
    }
    // A terminal saves its daemon session's ID when it starts one, and a
    // tab's project comes from the file it was saved in; no command sets
    // either.
    CFG_Node *attached = terminals[0], *filtered = terminals[1];
    cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, attached, str8_lit("session")), str8_lit("s-kept"));
    cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, filtered, str8_lit("project")), str8_lit("/elsewhere"));
    StateCheck(rd_cfg_is_project_filtered(filtered));
    tree = state_panels(scratch.arena, workspace);
    StateCheck(rd_view_address_match(rd_panel_node_from_id(tree.root, panel.id)->selected_tab, rd_view_address_from_cfg(terminals[2])));
    state_frame(ws);

    // Each builds once while it is the selected tab; then another
    // workspace becomes visible.
    state_attached = str8_zero();
    UIShell_TerminalViewState *tvs[3] = {0};
    for(U64 i = 0; i < ArrayCount(terminals); i++) { tvs[i] = state_terminal(terminals[i]); }
    StateCheck(str8_match(state_attached, str8_lit("s-kept"), 0) && uishell_terminal_session(tvs[0]) == 0);
    for(U64 i = 1; i < ArrayCount(tvs); i++) { StateCheck(state_terminal_running(tvs[i])); }

    // A terminal's shell, and a command the app starts, have the default
    // SIGPIPE handling, though a closed connection doesn't end the app: one
    // sent SIGPIPE ends before it can say it was ignored.
    {
      String8 paths[] = {push_str8f(scratch.arena, "%S/sigpipe_terminal.txt", dir), push_str8f(scratch.arena, "%S/sigpipe_command.txt", dir)};
      char *script = "{ sh -c 'kill -PIPE $$; echo ignored'; echo end; } > '%S'";
      String8 command = push_str8f(scratch.arena, script, paths[0]);
      cleat_session_desc sd = {.cols = 80, .rows = 24, .cell_width_px = 8, .cell_height_px = 16,
        .vt_engine = CLEAT_PROVIDER_VT_PASSTHROUGH, .command = command.str, .command_len = command.size};
      cleat_session *session = cleat_session_create(tvs[1]->shared->attachment->connection->provider, &sd);
      StateCheck(session != 0);
      char *argv[] = {"/bin/sh", "-c", (char *)push_str8f(scratch.arena, script, paths[1]).str, 0};
      pid_t pid = 0;
      StateCheck(posix_spawn(&pid, argv[0], 0, 0, argv, environ) == 0);
      for(U64 i = 0; i < ArrayCount(paths); i++)
      {
        String8 said = str8_zero();
        StateWaitFor(ws, (said = data_from_file_path(scratch.arena, paths[i]), str8_match(str8_postfix(said, 4), str8_lit("end\n"), 0)));
        StateCheck(str8_match(said, str8_lit("end\n"), 0));
      }
      waitpid(pid, 0, 0);
      if(session) { cleat_session_destroy(session); }
    }
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
    CFG_ID other = split.inventory.first->id != workspace->id ? split.inventory.first->id : split.inventory.last->id;
    StateCheck(other != workspace->id);
    uishell_cmd("select_workspace", .window = window->id, .cfg = other);
    U32 released = state_runtimes_released;
    for(U32 frame = 0; frame < 30; frame++)
    {
      rd_state->frame_index += 1;
      state_frame(ws);
    }
    StateCheck(ws->root_controlled_split_selected_workspace_id == other);
    StateCheck(state_runtimes_released == released);
    for(U64 i = 0; i < ArrayCount(terminals); i++) { StateCheck(rd_view_state_from_view(rd_view_address_from_cfg(terminals[i]))->user_data == tvs[i]); }
    for(U64 i = 1; i < ArrayCount(tvs); i++) { StateCheck(state_terminal_running(tvs[i])); }

    // Closing it and keeping it releases all three runtimes.
    uishell_cmd("detach_workspace", .window = window->id, .cfg = workspace->id);
    state_frame(ws);
    StateCheck(str8_match(workspace->string, str8_lit("detached_workspace"), 0));
    StateCheck(state_runtimes_released == released+3);
    for(U64 i = 0; i < ArrayCount(terminals); i++) { StateCheck(!state_has_view_state(rd_view_address_from_cfg(terminals[i]))); }
    for(U32 frame = 0; frame < 3; frame++)
    {
      rd_state->frame_index += 1;
      state_frame(ws);
    }
    StateCheck(state_runtimes_released == released+3);

    // Reopening it starts them again: the same Views, the one with a
    // session re-attached to it, the others launched afresh.
    StateCheck(state_open_coder(ws) == workspace);
    state_attached = str8_zero();
    for(U64 i = 0; i < ArrayCount(terminals); i++)
    {
      StateCheck(cfg_node_from_id(terminals[i]->id) == terminals[i] && !state_has_view_state(rd_view_address_from_cfg(terminals[i])));
      tvs[i] = state_terminal(terminals[i]);
    }
    StateCheck(str8_match(state_attached, str8_lit("s-kept"), 0) && uishell_terminal_session(tvs[0]) == 0);
    for(U64 i = 1; i < ArrayCount(tvs); i++) { StateCheck(state_terminal_running(tvs[i])); }

    // Closing a tab releases its runtime; closing the workspace, the rest.
    RD_ViewAddress filtered_address = rd_view_address_from_cfg(filtered);
    uishell_cmd("close_tab", .window = window->id, .panel = rd_panel_from_view(filtered_address), .tab = filtered_address);
    state_frame(ws);
    StateCheck(state_runtimes_released == released+4 && !state_has_view_state(filtered_address));
    StateCheck(state_terminal_running(tvs[2]));

    // Its convoy finishes with a terminal of the person's still running:
    // Close all leaves it open. Once that program exits, though it isn't
    // drawn and nothing else changes, Close all closes it, on screen by then,
    // and the frame it was clicked in goes on drawing it.
    RD_ViewAddress attached_address = rd_view_address_from_cfg(attached);
    uishell_cmd("close_tab", .window = window->id, .panel = rd_panel_from_view(attached_address), .tab = attached_address);
    String8 stop = push_str8f(scratch.arena, "%S/stop_terminal", dir);
    String8 command = push_str8f(scratch.arena, "/bin/sh -c 'until [ -e \"%S\" ]; do sleep 0.05; done'", stop);
    uishell_cleat_view_release(tvs[2]->shared);
    state_terminal_start(tvs[2], command);
    state_multi_state = "Landed";
    state_producer(ws->sidebar);
    uishell_cmd("select_workspace", .window = window->id, .cfg = other);
    state_frame(ws);
    UIShell_SidebarNode group = {0};
    for(U64 i = 0; i < uishell_sidebar_node_count(ws->sidebar); i++)
    {
      uishell_sidebar_node(ws->sidebar, i, &group);
      if(str8_match(uishell_sidebar_string(group.entity.kind), str8_lit(".finished"), 0)) { break; }
    }
    UIShell_SidebarIntent close_all = {.some = 1, .kind = WHEELHOUSE_INTENT_CLOSE_FINISHED, .key = push_str8_copy(scratch.arena, uishell_sidebar_string(group.key))};
    state_click(ws, close_all);
    uishell_sidebar_poll_live();
    StateCheck(str8_match(workspace->string, str8_lit("workspace"), 0));
    write_data_to_file_path(stop, str8_lit("stop"));
    for(U32 wait = 0; wait < 500 && uishell_terminal_program_state(tvs[2], 0) == CLEAT_PROGRAM_RUNNING; wait++) { sleep_ms(20); }
    StateCheck(uishell_terminal_program_state(tvs[2], 0) == CLEAT_PROGRAM_EXITED);
    uishell_sidebar_poll_live();
    RD_ViewAddress last_address = rd_view_address_from_cfg(terminals[2]);
    StateCheck(state_has_view_state(last_address));
    uishell_cmd("select_workspace", .window = window->id, .cfg = workspace->id);
    rd_state->headless_views = 0;
    state_window_frame(ws);
    state_window_frame(ws);
    UI_Box *button = state_box_labelled(ws, str8_lit(UIShell_SidebarCloseAll));
    StateCheck(!ui_box_is_nil(button) && ws->root_controlled_split_selected_workspace_id == workspace->id);
    state_press(ws, center_2f32(button->rect));
    StateCheck(ws->sidebar->close_request.some && str8_match(workspace->string, str8_lit("workspace"), 0));
    uishell_sidebar_poll_live();
    state_window_frame(ws);
    rd_state->headless_views = 1;
    state_frame(ws);
    StateCheck(!str8_match(workspace->string, str8_lit("workspace"), 0));
    StateCheck(!state_has_view_state(last_address));
  }

  scratch_end(scratch);
  fprintf(stderr, "State behaviour: %u failures\n", state_failures);
  abort_self(state_failures ? 1 : 0);
}
