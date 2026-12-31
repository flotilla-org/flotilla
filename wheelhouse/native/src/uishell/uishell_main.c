// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

////////////////////////////////
//~ rjf: Build Options

#define BUILD_TITLE "Wheelhouse"
#define BUILD_VERSION_MAJOR 0
#define BUILD_VERSION_MINOR 1
#define BUILD_VERSION_PATCH 0
#define BUILD_RELEASE_PHASE_STRING_LITERAL "EXPERIMENTAL"
#define BUILD_ISSUES_LINK_STRING_LITERAL "the Wheelhouse project issue tracker"
#define BUILD_IPC_NAME_PREFIX "uishell"
#define BUILD_CRASH_DUMP_FILE_NAME_WIDE L"uishell_crash_dump.dmp"
#define RD_APP_STORAGE_DIR "uishell"
#define RD_APP_CONFIG_MAGIC "// uishell "
#define RD_APP_USER_FILE_NAME "default.uishell_user"
#define RD_APP_PROJECT_FILE_NAME "default.uishell_project"
#define RD_APP_LAST_USER_FILE_NAME "last_user"
#define RD_APP_LOG_FILE_NAME "ui_thread.uishell_log"
#define OS_FEATURE_GRAPHICAL 1

// Keep shell layers under explicit startup control.
#define D_INIT_MANUAL 1
#define WM_INIT_MANUAL 1
#define FP_INIT_MANUAL 1
#define R_INIT_MANUAL 1
#define FNT_INIT_MANUAL 1
#define RD_INIT_MANUAL 1

#define ARENA_TABLE_DEBUG BUILD_DEBUG

////////////////////////////////
//~ rjf: Includes

//- rjf: [h]
#include "base/base_inc.h"
#include "win32/win32_inc.h"
#include "artifact_cache/artifact_cache.h"
#include "mdesk/mdesk.h"
#include "window_manager/window_manager_inc.h"
#include "config/config_inc.h"
#include "content/content.h"
#include "file_stream/file_stream.h"
#include "text/text.h"
#include "font_provider/font_provider_inc.h"
#include "render/render_inc.h"
#include "font_cache/font_cache.h"
#include "draw/draw.h"
#include "ui/ui_inc.h"
#include "shell/shell_inc.h"
#include "uishell/uishell_commands.h"
#include "uishell/uishell_meta.h"
#include "uishell/uishell_lists.h"
#include "uishell/uishell_dashboard.h"
#include "uishell/uishell_you.h"
#include "ingress.h"
#if defined(WHEELHOUSE_ACCESSKIT)
# include "accesskit.h"
#endif
#include "uishell/uishell_subscriptions.h"
#include "uishell/uishell_suite.h"
#include "uishell/uishell_workspace_store.h"
#include "uishell/uishell_dispatch.h"
#include "uishell/uishell_terminal_provider.h"
#include "uishell/uishell_terminal_environment.h"
#include "uishell/uishell_terminal_glyph.h"
#include "uishell/uishell_parts.h"
#include "uishell/uishell_background.h"
#include "uishell/uishell_notices.h"
#include "uishell/uishell_views.h"
#include "uishell/uishell_follow.h"
#include "uishell/uishell_overview_benchmark.h"
#include "uishell/uishell_logical_state.h"

//- rjf: [c]
#if OS_MAC && defined(WHEELHOUSE_JACKSTAY)
internal B32 uishell_ambient_capture(void);
#define MAC_PREPARE_ENVIRONMENT uishell_ambient_capture
#endif
#include "base/base_inc.c"
#include "win32/win32_inc.c"
#include "artifact_cache/artifact_cache.c"
#include "mdesk/mdesk.c"
#include "window_manager/window_manager_inc.c"
#include "config/config_inc.c"
#include "content/content.c"
#include "file_stream/file_stream.c"
#include "text/text.c"
#include "font_provider/font_provider_inc.c"
#include "render/render_inc.c"
#include "font_cache/font_cache.c"
#include "draw/draw.c"
#include "ui/ui_inc.c"
// From here on (shell, uishell, and the harnesses appended after this file's
// includes), brace elision is an error: a scalar given to a struct-typed field,
// such as `.panel = cfg_id` for an RD_PanelAddress, otherwise compiles into the
// struct's first member (#368, #369). The layers above keep RAD's `{x, y}`
// initialisers for the Vec/Rng unions, which the build flags let through.
// Spell those as v2f32()/r2f32p() or designators (.x0 = ...) here. MSVC has no
// equivalent warning; the clang builds (Linux, macOS CI) enforce it.
#if defined(__clang__)
# pragma clang diagnostic error "-Wmissing-braces"
#endif
#include "uishell/uishell_terminal_glyph.c"
#include "uishell/uishell_cleat_attachments.c"
// Before the views: their lists name the items of the overlay they're in.
#include "uishell/uishell_placement.c"
#include "uishell/uishell_views.c"
#include "uishell/uishell_table.c"
#include "uishell/uishell_parts.c"
#include "uishell/uishell_lists.c"
#include "uishell/uishell_rich_text.c"
#include "uishell/uishell_text_field.c"
#include "uishell/uishell_agent_documents.c"
#include "uishell/uishell_jackstay.c"
#include "uishell/uishell_background.c"
#include "uishell/uishell_ambient.c"
#include "shell/shell_inc.c"
#include "uishell/uishell_capture.c"
#include "uishell/uishell_automation.c"
#include "uishell/uishell_accesskit.c"
#include "uishell/uishell_jackstay_diagnostics.c"
#include "uishell/uishell_presentation_diagnostics.c"
#include "uishell/uishell_popup_diagnostics.c"
#include "uishell/uishell_window_manager_diagnostics.c"
#include "uishell/uishell_glass_diagnostics.c"
#include "uishell/uishell_dashboard.c"
#include "uishell/uishell_you.c"
#include "uishell/uishell_subscriptions.c"
#include "uishell/uishell_suite.c"
#include "uishell/uishell_logical_state.c"
#include "uishell/uishell_terminal_clipboard.c"
#include "uishell/uishell_terminal_clipboard_diagnostics.c"
#include "uishell/uishell_glyph_raster_diagnostics.c"
#include "uishell/uishell_terminal_selection_diagnostics.c"
#include "uishell/uishell_edit_diagnostics.c"
#include "uishell/uishell_query_diagnostics.c"
#include "uishell/uishell_scroll_diagnostics.c"
#include "uishell/uishell_tooltip_diagnostics.c"
#include "uishell/uishell_hover_card_diagnostics.c"
#include "uishell/uishell_terminal_link_diagnostics.c"
#include "uishell/uishell_preview_diagnostics.c"
#include "uishell/uishell_sidebar_docking_diagnostics.c"
#include "uishell/uishell_sidebar_benchmark.c"
#include "uishell/uishell_border_diagnostics.c"
#include "uishell/uishell_panel_diagnostics.c"
#include "uishell/uishell_arrange_diagnostics.c"
#include "uishell/uishell_notices_diagnostics.c"
#include "uishell/uishell_touch_diagnostics.c"
#include "uishell/uishell_hosting_diagnostics.c"
#include "uishell/uishell_remote_terminal_diagnostics.c"
#include "uishell/uishell_shared_terminal_diagnostics.c"
#include "uishell/uishell_shared_ui_diagnostics.c"
#include "uishell/uishell_managed_content_diagnostics.c"
#include "uishell/uishell_workspace_lifecycle_diagnostics.c"
#include "uishell/uishell_picker_diagnostics.c"
#include "uishell/uishell_local_groups_diagnostics.c"
#include "uishell/uishell_overview_diagnostics.c"
#include "uishell/uishell_placement_diagnostics.c"
#include "uishell/uishell_automation_diagnostics.c"
#include "uishell/uishell_overview_benchmark.c"
#if WH_INGRESS_REPLAY
#include "../../../tools/prism-overview/ingress-pointer.c"
#endif
#include "uishell/uishell_table_diagnostics.c"
#include "uishell/uishell_rich_text_diagnostics.c"
#include "uishell/uishell_page_still_diagnostics.c"
#include "uishell/uishell_parts_diagnostics.c"
#include "uishell/uishell_tool_strip_diagnostics.c"
#include "uishell/uishell_picker_page_diagnostics.c"
#include "uishell/uishell_connect_diagnostics.c"
#include "uishell/uishell_settings_page_diagnostics.c"
#include "uishell/uishell_text_view_diagnostics.c"
#include "uishell/uishell_menu_diagnostics.c"

////////////////////////////////
//~ rjf: Top-Level Execution Types

typedef enum ExecMode
{
  ExecMode_Normal,
  ExecMode_Help,
}
ExecMode;

////////////////////////////////
//~ rjf: Per-Frame Entry Point

typedef struct UIShell_Turn UIShell_Turn;
struct UIShell_Turn
{
  RD_Turn rd;
  B32 begun;      // and not yet built
  B32 closing;    // the app quit before it began: only cleanup is left
  B32 accessible;
  U64 first_frame;
};

global UIShell_Turn uishell_turn_state;
global B32 uishell_turn_running;  // on the stack, not waiting for events
global B32 uishell_live_frame_due; // asked for while one ran

// With nothing to restore it opens to Home, in place of the workspace a new
// window begins with. Otherwise Wheelhouse.app with no fleet says how to connect
// one, as Home does itself.
internal void
uishell_open_afresh(void)
{
  local_persist B32 opened = 0;
  if(opened || !uishell_sidebar_live || rd_state->frame_diagnostic || !rd_state->user_path.size) { return; }
  CFG_Node *window = cfg_node_from_id(uishell_opened_afresh);
  RD_WindowState *ws = window != &cfg_nil_node ? rd_window_state_from_cfg__existing(window) : &rd_nil_window_state;
  if(uishell_opened_afresh && ws == &rd_nil_window_state) { return; }
  opened = 1;
  if(!uishell_opened_afresh)
  {
    if(uishell_suite.handle && uishell_subscriptions.first == 0) { uishell_cmd("connect"); }
    return;
  }
  Temp scratch = scratch_begin(0, 0);
  UIShell_WorkspaceId first = uishell_workspace_id_from_cfg(uishell_workspace_mount_from_window(scratch.arena, window).owner_cfg);
  uishell_template_open(window, str8_lit("home"), str8_zero(), str8_zero(), str8_zero());
  if(ws->root_controlled_split_selected_workspace_id != uishell_workspace_cfg_id_from_id(first)) { uishell_workspace_close(window, first, 0); }
  scratch_end(scratch);
}

// Between frames, when what is waited for is due (rd_state->idle_poll).
internal void
uishell_idle_poll(void)
{
  uishell_sidebar_poll_live();
  uishell_cleat_screen_settle();
}

// The one way into a frame: begins one, takes its events, and builds it when
// it is due. Answers when to call next; it never waits itself.
internal WM_Wait
uishell_turn(UIShell_Turn *turn, WM_EventList *events)
{
  WM_Wait wait = {0};
  uishell_turn_running = 1;
  if(!turn->begun)
  {
    B32 live = turn->rd.live;
    MemoryZeroStruct(turn);
    turn->rd.live = live;
    turn->begun = 1;
    turn->first_frame = rd_state->frame_index;
    update_tick();
    // SIGTERM, SIGINT or SIGHUP quit as Exit does, so the Dashboard's
    // connectors are stopped below entry_point's loop (quit.rs).
    local_persist B32 quit_signalled = 0;
    if(!rd_state->quit && !quit_signalled && wheelhouse_quit_signalled())
    {
      quit_signalled = 1;
      uishell_cmd("exit");
      // An idle Wheelhouse waits for an event: the frame that runs it is one.
      rd_request_frame();
    }
    // A frame's build destroys window/UI state on quit. Keep turning for
    // asynchronous session cleanup without building another from that
    // retired state.
    turn->closing = rd_state->quit;
    if(!turn->closing)
    {
      uishell_sidebar_poll_live();
      uishell_picker_tick();
      uishell_open_afresh();
      uishell_jackstay_tick(1,0);
      uishell_overview_benchmark_begin();
      uishell_terminal_retire_gestures(0);
      // Boxes are annotated for the Placement Tree only while a client, or an
      // assistive tool, wants it.
      turn->accessible = uishell_accesskit_frame_begin();
      uishell_placement_annotating = (turn->accessible || (uishell_ingress != 0 && wheelhouse_ingress_automation_placement_wanted(uishell_ingress)));
#if WH_PRISM
      if(uishell_overview_benchmark.enabled && getenv("WH_BENCH_PLACEMENT")) {uishell_placement_annotating=1;}
#endif
      // Forgotten at frame end too; here as well, so no path that skipped
      // that end leaves walks into an arena since cleared.
      uishell_placement_walks = 0;
      // A read is answered by a built frame, and a bare wake builds none.
      if(uishell_ingress != 0 && wheelhouse_ingress_automation_read_pending(uishell_ingress)) { rd_request_frame(); }
      uishell_capture_frame_begin();
      rd_frame_begin(&turn->rd);
    }
  }
  if(turn->closing || turn->rd.live || rd_frame_due(&turn->rd, events, now_time_us(), &wait))
  {
    if(!turn->closing)
    {
      rd_frame_build(&turn->rd);
      uishell_terminal_retire_gestures(1);
      uishell_cleat_attachments_end_frame();
      uishell_automation_frame_end();
      uishell_accesskit_frame_end(uishell_placement_annotating);
      // The walks point into this frame's arena: none outlives the frame.
      uishell_placement_walks = 0;
      uishell_overview_benchmark_end();
    }
    uishell_jackstay_tick(0,rd_state->quit);
    B32 background_pending = uishell_background_end(turn->first_frame, rd_state->quit);
    turn->begun = 0;
    B32 done = rd_state->quit && !background_pending && !uishell_jackstay_pending();
    wait = (WM_Wait){done ? WM_WaitKind_Stop : WM_WaitKind_Now};
  }
  uishell_turn_running = 0;
  return wait;
}

internal void
frame_live(void)
{
  // A frame that changes a window can be called back for one before it is
  // done (Windows sends WM_SIZE inside the call): it comes right after.
  if(uishell_turn_running) { uishell_live_frame_due = 1; return; }
  UIShell_Turn turn = {.rd = {.live = 1}};
  uishell_turn(&turn, 0);
  // Asked for again by this one: frame() builds it once its wait ends.
  if(uishell_live_frame_due) { wm_send_wakeup_event(); }
}

internal void
uishell_live_frame_when_due(void)
{
  if(!uishell_live_frame_due) { return; }
  uishell_live_frame_due = 0;
  if(!rd_state->quit) { update_live(); }
}

// The app's loop, and all of it that waits. One call builds one frame, so
// the entry point's diagnostics can look between two.
internal B32
frame(void)
{
  // A frame's events live until it is built.
  Temp scratch = scratch_begin(0, 0);
  UIShell_Turn *turn = &uishell_turn_state;
  WM_Wait wait = uishell_turn(turn, 0);
  uishell_live_frame_when_due();
  for(;turn->begun;)
  {
    WM_EventList events = wm_next_events(scratch.arena, wait);
    uishell_live_frame_when_due();
    wait = uishell_turn(turn, &events);
    uishell_live_frame_when_due();
  }
  scratch_end(scratch);
  return wait.kind == WM_WaitKind_Stop;
}

// The user's automation setting (`automation: off | observe | full`),
// read from the user file itself: it loads in the first frame, and the
// Automation Endpoint and WHEELHOUSE_SOCKET are settled before any terminal
// opens. Only a missing value, observe or full turns it on: a mistyped off
// stays off.
internal B32
uishell_automation_enabled(void)
{
  Temp scratch = scratch_begin(0, 0);
  String8 text = uishell_launch_user_path.size ? data_from_file_path(scratch.arena, uishell_launch_user_path) : str8_zero();
  MD_Node *root = md_tree_from_string(scratch.arena, text);
  String8 value = raw_from_escaped_str8(scratch.arena, md_child_from_string(root, str8_lit("automation"), 0)->first->string);
  B32 enabled = (value.size == 0 || str8_match(value, str8_lit("observe"), StringMatchFlag_CaseInsensitive) ||
                 str8_match(value, str8_lit("full"), StringMatchFlag_CaseInsensitive));
  if(value.size && !enabled && !str8_match(value, str8_lit("off"), StringMatchFlag_CaseInsensitive))
  { fprintf(stderr, "Unknown automation setting \"%.*s\" (off, observe or full); taking it as off\n", str8_varg(value)); }
  scratch_end(scratch);
  return enabled;
}

////////////////////////////////
//~ rjf: Entry Point

internal void
entry_point(CmdLine *cmd_line)
{
  if(!uishell_prepare_terminal_environment() || !uishell_background_capture()) { abort_self(1); }
  // Headless diagnostics read panels' focus before rd_init.
  rd_panel_presentation_hook = rd_panel_presentation;
#if defined(WHEELHOUSE_JACKSTAY)
  if(cmd_line_has_flag(cmd_line, str8_lit("jackstay_geometry_diagnostics")))
  { abort_self(uishell_jackstay_geometry_diagnostics() ? 0 : 1); }
#endif
  if(cmd_line_has_flag(cmd_line, str8_lit("terminal_clipboard_diagnostics")))
  { abort_self(uishell_terminal_clipboard_diagnostics() ? 0 : 1); }
  if(cmd_line_has_flag(cmd_line, str8_lit("glyph_raster_diagnostics")))
  { abort_self(uishell_glyph_raster_diagnostics() ? 0 : 1); }
  // Pure terminal model checks also run in headless build environments.
  if(cmd_line_has_flag(cmd_line, str8_lit("terminal_link_diagnostics")))
  { abort_self(uishell_terminal_link_diagnostics() ? 0 : 1); }
  // Cell selection diagnostics need only the base layer, so run headlessly.
  if(cmd_line_has_flag(cmd_line, str8_lit("terminal_selection_diagnostics")))
  {
    B32 ok = uishell_terminal_selection_diagnostics();
    ok = uishell_terminal_selection_lifetime_diagnostics() && ok;
    ok = uishell_terminal_override_diagnostics() && ok;
    ok = uishell_edit_command_diagnostics(0) && ok;
    fprintf(stderr, "terminal selection diagnostics %s\n", ok ? "passed" : "failed");
    abort_self(ok ? 0 : 1);
  }
  if(cmd_line_has_flag(cmd_line, str8_lit("edit_command_diagnostics")))
  { abort_self(uishell_edit_command_diagnostics(0) ? 0 : 1); }
  if(cmd_line_has_flag(cmd_line, str8_lit("section_placement_diagnostics")))
  { abort_self(uishell_section_placement_diagnostics(cmd_line_string(cmd_line, str8_lit("andamento_config"))) ? 0 : 1); }
  ExecMode exec_mode = ExecMode_Normal;
  if(cmd_line_has_flag(cmd_line, str8_lit("?")) ||
     cmd_line_has_flag(cmd_line, str8_lit("help")))
  {
    exec_mode = ExecMode_Help;
  }

  switch(exec_mode)
  {
    default:
    case ExecMode_Normal:
    {
      wm_init(cmd_line);
      if(!wheelhouse_quit_signals_install(wm_send_wakeup_event))
      { fprintf(stderr, "Quit signals could not be handled; they end Wheelhouse without stopping its connectors\n"); }
      fp_init();
      r_init(cmd_line);
      fnt_init();
      rd_init(cmd_line);
      rd_state->idle_poll = uishell_idle_poll;
      uishell_overview_benchmark_init(cmd_line);
#if WH_INGRESS_REPLAY
      wh_trial_init(cmd_line);
#endif
      rd_state->preview_render_budget = !cmd_line_has_flag(cmd_line, str8_lit("no_preview_render_budget"));
      rd_state->preview_surface_budget = !cmd_line_has_flag(cmd_line, str8_lit("no_preview_surface_budget"));
      rd_state->preview_refresh_budget = !cmd_line_has_flag(cmd_line, str8_lit("no_preview_refresh_budget"));
      if(cmd_line_has_flag(cmd_line, str8_lit("overview_clock_speed")))
      {
        uishell_overview_clock_speed = (F32)f64_from_str8(cmd_line_string(cmd_line, str8_lit("overview_clock_speed")));
      }
      if(cmd_line_has_flag(cmd_line, str8_lit("overview_readable_width")))
      {
        uishell_overview_readable_width = f64_from_str8(cmd_line_string(cmd_line, str8_lit("overview_readable_width")));
      }
      uishell_hover_cards_outside = cmd_line_has_flag(cmd_line, str8_lit("hover_cards_outside"));
      uishell_sidebar_fixture = cmd_line_has_flag(cmd_line, str8_lit("sidebar_fixture")) ||
        cmd_line_has_flag(cmd_line, str8_lit("sidebar_diagnostics"));

      // The Local Endpoint, which is also the Automation Endpoint (#554):
      // --automation_socket or --andamento_socket name it, else each instance
      // listens at its own default address. With automation off there is no
      // default listener, and terminals are told of none.
      uishell_suite_start();
      String8 socket_path = cmd_line_string(cmd_line, str8_lit("andamento_socket"));
      String8 endpoint = cmd_line_string(cmd_line, str8_lit("automation_socket"));
      String8 endpoint_file = cmd_line_string(cmd_line, str8_lit("automation_socket_file"));
      B32 automation = uishell_automation_enabled();
      B32 default_endpoint = 0;
      if(socket_path.size != 0 && endpoint.size != 0 && !str8_match(socket_path, endpoint, 0))
      {
        fprintf(stderr, "--andamento_socket and --automation_socket name different endpoints\n");
        abort_self(1);
      }
      if(endpoint.size == 0) { endpoint = socket_path; }
      if(endpoint.size == 0 && automation)
      {
        U8 address[512] = {0};
        if(wheelhouse_ingress_default_address(address, sizeof(address)))
        {
          endpoint = push_str8_copy(rd_state->arena, str8_cstring((char *)address));
          default_endpoint = 1;
        }
        else
        { fprintf(stderr, "Automation Endpoint: %s; continuing without one\n", address); }
      }
      // Wheelhouse.app is live with no arguments: its producers use the
      // instance's own endpoint, and its sidebar is the one built in.
      if(socket_path.size != 0 || uishell_suite.handle)
      {
        String8 config_path = cmd_line_string(cmd_line, str8_lit("andamento_config"));
        uishell_sidebar_live_config = config_path.size || !uishell_suite.handle ? data_from_file_path(rd_state->arena, config_path) :
          str8_cstring((char *)uishell_sidebar_daily_config);
        uishell_sidebar_live = 1;
        if(uishell_sidebar_live_config.size == 0)
        {
          fprintf(stderr, "Live sidebar requires --andamento_config:<KDL file>\n");
          abort_self(1);
        }
        // Validate configuration before accepting producers, even before a window opens.
        char *config_error = 0;
        WheelhouseCore *probe = wheelhouse_create(uishell_sidebar_live_config.str, uishell_sidebar_live_config.size, &config_error);
        if(probe == 0)
        {
          fprintf(stderr, "Invalid live sidebar configuration: %s\n", config_error ? config_error : "unknown error");
          wheelhouse_string_free(config_error);
          abort_self(1);
        }
        wheelhouse_destroy(probe);
      }
      // Before the listener's thread and any terminal: a terminal's shell
      // inherits this instance's endpoint, never an enclosing one's.
      if(!uishell_advertise_automation_endpoint(automation ? (char *)push_str8_copy(rd_state->arena, endpoint).str : 0)) { abort_self(1); }
      if(endpoint.size != 0)
      {
        U8 error[512] = {0};
        String8 recording_path = str8_zero();
        U64 recording_bytes = 4*1024*1024, recording_files = 4;
        if(cmd_line_has_flag(cmd_line, str8_lit("ingress_record")))
        {
          recording_path = push_str8f(rd_state->arena, "%S/ingress.jsonl", str8_chop_last_slash(rd_state->log_path));
          String8 bytes = cmd_line_string(cmd_line, str8_lit("ingress_record_bytes"));
          String8 files = cmd_line_string(cmd_line, str8_lit("ingress_record_files"));
          if(bytes.size) { recording_bytes = str8_is_integer(bytes, 10) ? u64_from_str8(bytes, 10) : 0; }
          if(files.size) { recording_files = str8_is_integer(files, 10) ? u64_from_str8(files, 10) : 0; }
        }
        uishell_ingress = wheelhouse_ingress_start_recorded(endpoint.str, endpoint.size, wm_send_wakeup_event,
          recording_path.str, recording_path.size, recording_bytes, recording_files, error, sizeof(error));
        // A launcher that named the endpoint relies on it; the default one is
        // a convenience.
        if(uishell_ingress == 0 && !default_endpoint) { fprintf(stderr, "Sidebar ingress: %s\n", error); abort_self(1); }
        if(uishell_ingress == 0)
        {
          fprintf(stderr, "Automation Endpoint: %s; continuing without one\n", error);
          endpoint = str8_zero();
          if(!uishell_advertise_automation_endpoint(0)) { abort_self(1); }
        }
      }
      // A launcher reads where this instance listens from the file it named:
      // empty for nowhere.
      if(endpoint_file.size != 0)
      {
        U8 error[512] = {0};
        if(!wheelhouse_ingress_write_address_file((WheelhouseIngressText){endpoint_file.str, endpoint_file.size},
                                                  (WheelhouseIngressText){endpoint.str, endpoint.size}, error, sizeof(error)))
        { fprintf(stderr, "--automation_socket_file: %s\n", error); abort_self(1); }
        endpoint_file = push_str8_copy(rd_state->arena, endpoint_file);
      }
      // The Dashboard gains the Flotilla subscription a launcher asks for
      // (for its daemon, or Flotilla's default) unless it has one already.
      if(cmd_line_has_flag(cmd_line, str8_lit("flotilla_subscription")))
      { uishell_subscription_ensure(str8_lit("flotilla"), cmd_line_string(cmd_line, str8_lit("flotilla_subscription"))); }
      if(uishell_sidebar_live) { uishell_subscriptions_go_live(); }
#if OS_MAC || OS_LINUX
      if(cmd_line_has_flag(cmd_line, str8_lit("managed_content_diagnostics")))
      { rd_state->frame_diagnostic = uishell_managed_content_diagnostics; }
#endif
      if(cmd_line_has_flag(cmd_line, str8_lit("shared_ui_diagnostics")))
      {
        uishell_import_fixture_dir = cmd_line_string(cmd_line, str8_lit("shared_ui_fixture_dir"));
        if(uishell_import_fixture_dir.size == 0)
        { fprintf(stderr, "shared UI diagnostics require --shared_ui_fixture_dir:DIR\n"); abort_self(1); }
        rd_state->frame_diagnostic = uishell_shared_ui_diagnostics;
      }
      if(cmd_line_has_flag(cmd_line, str8_lit("hosting_diagnostics")))
      { rd_state->frame_diagnostic = uishell_hosting_diagnostics; }
      if(cmd_line_has_flag(cmd_line, str8_lit("remote_terminal_diagnostics")))
      { rd_state->frame_diagnostic = uishell_remote_terminal_diagnostics; }
      if(cmd_line_has_flag(cmd_line, str8_lit("shared_terminal_diagnostics")))
      { rd_state->frame_diagnostic = uishell_shared_terminal_diagnostics; }
#if defined(WHEELHOUSE_JACKSTAY)
      if(cmd_line_has_flag(cmd_line, str8_lit("jackstay_input_diagnostics")))
      { rd_state->frame_diagnostic = uishell_jackstay_input_diagnostics; }
#endif
      if(cmd_line_has_flag(cmd_line, str8_lit("panel_diagnostics")))
      {
        rd_state->frame_diagnostic = uishell_panel_diagnostics;
        uishell_panel_flush = cmd_line_has_flag(cmd_line, str8_lit("panel_flush"));
      }
      if(cmd_line_has_flag(cmd_line, str8_lit("placement_diagnostics")))
      { rd_state->frame_diagnostic = uishell_placement_diagnostics; }
      if(cmd_line_has_flag(cmd_line, str8_lit("automation_diagnostics")))
      { rd_state->frame_diagnostic = uishell_automation_diagnostics; }
      if(cmd_line_has_flag(cmd_line, str8_lit("tab_edge_diagnostics")))
      {
        rd_state->frame_diagnostic = uishell_tab_edge_diagnostics;
        uishell_tab_edge_phase = cmd_line_string(cmd_line, str8_lit("tab_edge_phase"));
      }
      if(cmd_line_has_flag(cmd_line, str8_lit("preview_diagnostics")))
      { rd_state->frame_diagnostic = uishell_preview_diagnostics; }
      if(cmd_line_has_flag(cmd_line, str8_lit("table_diagnostics")))
      { rd_state->frame_diagnostic = uishell_table_diagnostics; }
      if(cmd_line_has_flag(cmd_line, str8_lit("rich_text_diagnostics")))
      { rd_state->frame_diagnostic = uishell_rich_text_diagnostics; }
      if(cmd_line_has_flag(cmd_line, str8_lit("rich_text_queue_diagnostics")))
      {
        rd_state->frame_diagnostic = uishell_rich_text_queue_diagnostics;
        uishell_rt_diag_screenshot_path = cmd_line_string(cmd_line, str8_lit("rich_text_screenshot"));
      }
      if(cmd_line_has_flag(cmd_line, str8_lit("page_parts_diagnostics")))
      {
        rd_state->frame_diagnostic = uishell_page_parts_diagnostics;
        uishell_parts_diag_screenshots_dir = cmd_line_string(cmd_line, str8_lit("page_parts_screenshots"));
      }
      if(cmd_line_has_flag(cmd_line, str8_lit("tool_strip_diagnostics"))) { rd_state->frame_diagnostic = uishell_tool_strip_diagnostics; }
      if(cmd_line_has_flag(cmd_line, str8_lit("picker_page_diagnostics")))
      {
        rd_state->frame_diagnostic = uishell_picker_page_diagnostics;
        uishell_picker_diag_screenshots_dir = cmd_line_string(cmd_line, str8_lit("picker_page_screenshots"));
      }
      if(cmd_line_has_flag(cmd_line, str8_lit("settings_page_diagnostics")))
      {
        rd_state->frame_diagnostic = uishell_settings_page_diagnostics;
        uishell_settings_diag_screenshots_dir = cmd_line_string(cmd_line, str8_lit("settings_page_screenshots"));
      }
      if(cmd_line_has_flag(cmd_line, str8_lit("connect_page_diagnostics")))
      {
        rd_state->frame_diagnostic = uishell_connect_page_diagnostics;
        uishell_connect_diag_screenshots_dir = cmd_line_string(cmd_line, str8_lit("connect_page_screenshots"));
      }
      uishell_rt_diag_screenshots_dir = cmd_line_string(cmd_line, str8_lit("agent_view_screenshots"));
      if(uishell_rt_diag_screenshots_dir.size) { rd_state->frame_diagnostic = uishell_agent_view_screenshots; }
      if(cmd_line_has_flag(cmd_line, str8_lit("text_view_diagnostics")))
      { rd_state->frame_diagnostic = uishell_text_view_diagnostics; }
      uishell_table_screenshot_path = cmd_line_string(cmd_line, str8_lit("table_screenshot"));
      if(uishell_table_screenshot_path.size != 0) { uishell_table_screenshot_hook = uishell_table_screenshot; }
      String8 table_menu = cmd_line_string(cmd_line, str8_lit("table_menu"));
      if(table_menu.size != 0) { uishell_table_screenshot_menu = u64_from_str8(table_menu, 10) + 1; }
      B32 run_scroll_diagnostics = cmd_line_has_flag(cmd_line, str8_lit("scroll_region_diagnostics"));
      if(cmd_line_has_flag(cmd_line, str8_lit("tooltip_diagnostics")))
      { rd_state->frame_diagnostic = uishell_tooltip_and_card_diagnostics; }
      B32 run_sidebar_diagnostics = cmd_line_has_flag(cmd_line, str8_lit("sidebar_diagnostics"));
      uishell_sidebar_layout_screenshots_dir = cmd_line_string(cmd_line, str8_lit("sidebar_screenshots"));
      B32 run_terminal_glyph_diagnostics = cmd_line_has_flag(cmd_line, str8_lit("terminal_glyph_diagnostics"));
      String8 terminal_glyph_fixture_ppm_path = cmd_line_string(cmd_line, str8_lit("terminal_glyph_fixture_ppm"));
      if(cmd_line_has_flag(cmd_line, str8_lit("sidebar_benchmark")))
      {
        String8 issues = cmd_line_string(cmd_line, str8_lit("sidebar_benchmark_issues"));
        if(issues.size && (!try_u64_from_str8_c_rules(issues, &uishell_sidebar_benchmark_issues) ||
                          uishell_sidebar_benchmark_issues > 1000))
        { fprintf(stderr, "sidebar benchmark issue count must be 0..1000\n"); abort_self(1); }
        uishell_sidebar_benchmark_uncached = cmd_line_has_flag(cmd_line, str8_lit("sidebar_benchmark_uncached"));
        rd_state->frame_diagnostic = uishell_sidebar_benchmark;
      }
      for(B32 quit = 0; !quit;)
      {
        quit = update();
        if(cmd_line_has_flag(cmd_line, str8_lit("live_resize_diagnostics")))
        { abort_self(uishell_live_resize_diagnostics() ? 0 : 1); }
        if(cmd_line_has_flag(cmd_line, str8_lit("window_manager_diagnostics")))
        { abort_self(uishell_window_manager_diagnostics() ? 0 : 1); }
        if(cmd_line_has_flag(cmd_line, str8_lit("presentation_diagnostics")))
        { abort_self(uishell_presentation_diagnostics() ? 0 : 1); }
        if(cmd_line_has_flag(cmd_line, str8_lit("skipped_frame_diagnostics")))
        { abort_self(uishell_skipped_frame_diagnostics() ? 0 : 1); }
        if(cmd_line_has_flag(cmd_line, str8_lit("unseen_frame_diagnostics")))
        { abort_self(uishell_unseen_frame_diagnostics() ? 0 : 1); }
        if(cmd_line_has_flag(cmd_line, str8_lit("idle_frame_diagnostics")))
        { abort_self(uishell_idle_frame_diagnostics() ? 0 : 1); }
        if(cmd_line_has_flag(cmd_line, str8_lit("popup_windows_diagnostics")))
        { abort_self(uishell_popup_windows_diagnostics() ? 0 : 1); }
        if(cmd_line_has_flag(cmd_line, str8_lit("glass_diagnostics")))
        { abort_self(uishell_glass_diagnostics(cmd_line) ? 0 : 1); }
        if(cmd_line_has_flag(cmd_line, str8_lit("arrange_diagnostics")))
        { abort_self(uishell_arrange_diagnostics() ? 0 : 1); }
        if(cmd_line_has_flag(cmd_line, str8_lit("notices_diagnostics")))
        {
          uishell_notices_diag_screenshots_dir = cmd_line_string(cmd_line, str8_lit("notices_screenshots"));
          abort_self(uishell_notices_diagnostics() ? 0 : 1);
        }
        if(cmd_line_has_flag(cmd_line, str8_lit("touch_diagnostics")))
        { abort_self(uishell_touch_diagnostics() ? 0 : 1); }
        if(cmd_line_has_flag(cmd_line, str8_lit("menu_diagnostics")))
        {
          uishell_menu_diag_screenshots_dir = cmd_line_string(cmd_line, str8_lit("menu_screenshots"));
          abort_self(uishell_menu_diagnostics() ? 0 : 1);
        }
        if(run_scroll_diagnostics)
        {
          RD_WindowState *ws = rd_state->first_window_state;
          B32 ok = ws != &rd_nil_window_state && uishell_scroll_region_diagnostics(ws);
          abort_self(ok ? 0 : 1);
        }
        if(run_sidebar_diagnostics)
        {
          RD_WindowState *ws = rd_state->first_window_state;
          // These build UI after the last frame is done. Settings are read where
          // the registers point.
          uishell_regs()->window = ws->cfg_id;
          B32 ok = ws != &rd_nil_window_state && uishell_sidebar_diagnostics(cfg_node_from_id(ws->cfg_id));
          ok = ws != &rd_nil_window_state && uishell_workspace_lifecycle_diagnostics(cfg_node_from_id(ws->cfg_id)) && ok;
          ok = ws != &rd_nil_window_state && uishell_local_groups_diagnostics(cfg_node_from_id(ws->cfg_id)) && ok;
          ok = ws != &rd_nil_window_state && uishell_overview_diagnostics(cfg_node_from_id(ws->cfg_id)) && ok;
          ok = ws != &rd_nil_window_state && uishell_picker_diagnostics(cfg_node_from_id(ws->cfg_id)) && ok;
          abort_self(ok ? 0 : 1);
        }
        if(run_terminal_glyph_diagnostics || terminal_glyph_fixture_ppm_path.size != 0)
        {
          FNT_Tag primary_font = fnt_tag_from_static_data_string(&rd_default_code_font_bytes);
          FNT_Tag main_fallback_font = fnt_tag_from_static_data_string(&rd_default_main_font_bytes);
          String8 *embedded_terminal_color_emoji_fallbacks[] =
          {
            &rd_terminal_noto_color_emoji_font_bytes,
          };
          String8 *embedded_terminal_fallbacks[] =
          {
            &rd_terminal_noto_emoji_font_bytes,
            &rd_terminal_noto_symbols_font_bytes,
            &rd_terminal_noto_symbols_2_font_bytes,
            &rd_terminal_noto_math_font_bytes,
          };
          B32 ok = 1;
          log_scope_begin();
          if(run_terminal_glyph_diagnostics)
          {
            ok = ok && uishell_terminal_glyph_diagnostics(primary_font,
                                                          main_fallback_font,
                                                          16.f,
                                                          FNT_RasterFlag_Smooth|FNT_RasterFlag_Hinted,
                                                          embedded_terminal_color_emoji_fallbacks,
                                                          ArrayCount(embedded_terminal_color_emoji_fallbacks),
                                                          embedded_terminal_fallbacks,
                                                          ArrayCount(embedded_terminal_fallbacks));
          }
          if(terminal_glyph_fixture_ppm_path.size != 0)
          {
            ok = ok && uishell_terminal_write_fixture_ppm(terminal_glyph_fixture_ppm_path,
                                                          primary_font,
                                                          main_fallback_font,
                                                          16.f,
                                                          FNT_RasterFlag_Smooth|FNT_RasterFlag_Hinted,
                                                          embedded_terminal_color_emoji_fallbacks,
                                                          ArrayCount(embedded_terminal_color_emoji_fallbacks),
                                                          embedded_terminal_fallbacks,
                                                          ArrayCount(embedded_terminal_fallbacks));
          }
          {
            Temp log_scratch = scratch_begin(0, 0);
            LogScopeResult log = log_scope_end(log_scratch.arena);
            fprintf(stderr, "%.*s\n%.*s\n", (int)log.strings[LogMsgKind_Info].size, log.strings[LogMsgKind_Info].str,
                    (int)log.strings[LogMsgKind_UserError].size, log.strings[LogMsgKind_UserError].str);
            fflush(stderr);
            scratch_end(log_scratch);
          }
          abort_self(ok ? 0 : 1);
        }
      }
      // Every way out of the loop (Exit, the last window closed, Quit on
      // macOS, a quit signal) comes here: connectors stop before Wheelhouse
      // exits. Should it end otherwise, they end with it (connector.rs).
#if R_BACKEND == R_BACKEND_METAL
      U64 ended = r_mtl_finish_retired_reads();
      if(uishell_overview_benchmark.live && getenv("WH_BENCH_PANEL_AGE"))
      { fprintf(stderr,"Quit retired reads=%llu\n",(unsigned long long)ended); }
#endif
      uishell_subscriptions_close();
      uishell_suite_stop();
      wheelhouse_ingress_stop(uishell_ingress);
      uishell_ingress = 0;
      // The address is good only while Wheelhouse runs.
      if(endpoint_file.size != 0) { remove((char *)endpoint_file.str); }
      // A logout or shutdown that asked Wheelhouse to quit waits for this.
      wm_quit_finished();
    }break;

    case ExecMode_Help:
    {
      wm_graphical_message(0,
                           str8_lit("Wheelhouse - Help"),
                           str8_lit("Wheelhouse composes workspaces from tabbed panels and embedded views.\n\n"
                                    "--dashboard:<name|path>\n"
                                    "Open this Dashboard: its workspaces, sidebar and windows. A name is a directory under dashboards/ in the "
                                    "platform's config folder (beside an explicit --user file). Without it, the Dashboard opened last, else \"default\".\n\n"
                                    "--user:<path>\n"
                                    "Use to specify the location of a user file for this device's keybinding, theme, font, and visual settings.\n\n"
                                    "--project:<path>\n"
                                    "Use to specify the location of a project file for app-specific settings.\n\n"
                                    "--andamento_socket:<path> --andamento_config:<KDL path>\n"
                                    "Accept live metadata over HTTP/UDS using the specified sidebar template, and read each of the Dashboard's "
                                    "subscriptions: Flotilla's own daemon's described tables.\n\n"
                                    "--automation_socket:<path> --automation_socket_file:<path>\n"
                                    "Listen at this Automation Endpoint (by default each instance has its own, under the runtime directory), "
                                    "and write where it listens to the file, empty for nowhere. Terminals get it as WHEELHOUSE_SOCKET.\n\n"
                                    "--flotilla_subscription[:<publication>]\n"
                                    "Add a Flotilla subscription to this Tender publication (tender/<fingerprint>:flotilla/http/<fleet>/<home>; "
                                    "default: Flotilla's own daemon on this machine) to the Dashboard unless it has one.\n\n"
                                    "--scroll_region_fixture\nOpen the two-axis scrollbar fixture.\n\n"
                                    "--palette\nOpen the command palette on startup.\n\n"
                                    "--table[:<name>]\nOpen a table tab over a canned table (records, huge or live), the debug table of the workspace subjects (subjects), or a described table by its link (http://host:port/tables/<table>?namespace=<ns>).\n\n"
                                    "--managed_content_diagnostics\nRun managed terminal reconciliation checks and exit (Unix).\n\n"
                                    "--shared_ui_diagnostics --shared_ui_fixture_dir:DIR\nRun config, file-picker and blur regressions using an empty temporary directory.\n\n"
                                    "--panel_diagnostics [--panel_flush]\nRun panel drop and layout checks, in a theme with flush panels or else the user's, and exit.\n\n"
                                    "--jackstay_geometry_diagnostics\nCheck logical viewport and backing-pixel sizes and exit.\n\n"
                                    "--live_resize_diagnostics\nCheck Metal presentation during the native resize tracking loop and exit.\n\n"
                                    "--window_manager_diagnostics\nCount frames and wake-ups, idle and under made-up input, and exit (macOS).\n\n"
                                    "--skipped_frame_diagnostics\nCheck that every built frame is presented, or leaves no surface marked drawn, and exit (macOS).\n\n"
                                    "--unseen_frame_diagnostics\nCheck that frames no window can present build paced, not back to back, and exit.\n\n"
                                    "--idle_frame_diagnostics\nCheck that an idle window builds no frames until something changes, and exit.\n\n"
                                    "--glass_diagnostics [--glass_expect_software:0|1]\nCheck that a menu draws as each glass level and cap says, that the renderer's cap is the expected one, and that old background keys load as glass, and exit.\n\n"
                                    "--arrange_diagnostics\nCheck that a panel's controls stay off its content, and that Arrange mode shows them without resizing a terminal, and exit.\n\n"
                                    "--touch_diagnostics\nCheck what fingers on a screen do to a window, and exit.\n\n"
                                    "--menu_diagnostics [--menu_screenshots:DIR]\nCheck the menus and the title bar with keys, pointer and touch, write pictures of them into DIR, and exit.\n\n"
                                    "--popup_windows_diagnostics\nCheck that a menu past the window's edge shows in a popup window and takes clicks there (Windows), or is see-through and passes clicks on its shadow to what lies below (macOS), and exit.\n\n"
                                    "--jackstay_input_diagnostics\nCheck web address focus and global shortcut routing and exit.\n\n"
                                    "--scroll_region_diagnostics\nRun scroll layout and interaction checks and exit.\n\n"
                                    "--preview_diagnostics\nCheck workspace preview isolation and dimming and exit.\n\n"
                                    "--placement_diagnostics\nCheck the Placement Tree's box annotations and walk on a seeded workspace and the overview, and exit.\n\n"
                                    "--automation_diagnostics\nCheck that idle frames with an event stream open build no Semantic Tree and that each edit sends one event, print the idle frame_end cost over 20 workspaces, and exit (Linux, macOS).\n\n"
                                    "--table_diagnostics\nCheck the table View over the canned tables, print TABLE_BENCH frame costs, and exit.\n\n"
                                    "--rich_text_diagnostics\nCheck the Rich Text View over synthetic markdown and a conversation, print RICH_TEXT_BENCH layout costs for the 10k-line document and RICH_TEXT_CONVERSATION_BENCH for the 35 MB transcript, and exit.\n\n"
                                    "--rich_text_queue_diagnostics [--rich_text_screenshot:PATH]\nCheck prompts steering a running turn and queued behind it (#864), write the View to a PPM at PATH, and exit.\n\n"
                                    "--agent_view_screenshots:DIR\nWrite the Agent View as PPMs into DIR: a conversation, wide and narrow, the composer with one line and with many, and the completion popup; then the same in the light theme. Fails if the conversation is not evenly spaced.\n\n"
                                    "--notices_diagnostics [--notices_screenshots:DIR]\nCheck the notices' count and list and the sidebar's footer, write each state into DIR, and exit.\n\n"
                                    "--tool_strip_diagnostics\nCheck that the tool strip's names fit and its entries stay where they are, narrow and wide, light and dark, and exit.\n\n"
                                    "--page_parts_diagnostics [--page_parts_screenshots:DIR]\nCheck the page parts on a sample page, write it light and dark at a narrow and a wide pane into DIR, and exit.\n\n"
                                    "--picker_page_diagnostics [--picker_page_screenshots:DIR]\nCheck the picker's page over canned answers, write each of its states light and dark at a narrow and a wide pane into DIR, and exit.\n\n"
                                    "--settings_page_diagnostics [--settings_page_screenshots:DIR]\nCheck each of Settings' pages, light and dark at a narrow and a wide pane, write some of them into DIR, and exit.\n\n"
                                    "--connect_page_diagnostics [--connect_page_screenshots:DIR]\nCheck the connecting screen in each state, write each light and dark at a narrow and a wide pane into DIR, and exit.\n\n"
                                    "--text_view_diagnostics\nCheck the text view's token lookup, print TEXT_VIEW_BENCH frame costs scrolling a 10k-line file, and exit.\n\n"
                                    "--table:<name> --table_screenshot:PATH [--table_menu:KEY]\nWrite the window to a PPM once the table has painted, and exit (macOS); with --table_menu, the column with that Key has its menu open.\n\n"
                                    "--overview_benchmark:DIR --overview_benchmark_count:1|16|48\nRun isolated macOS overview replay (use tools/benchmark-overview.py).\n\n"
                                    "--no_preview_render_budget\nDisable background provider and workspace render admission limits.\n\n"
                                    "--no_preview_surface_budget\nDisable demand-sized workspace preview surfaces.\n\n"
                                    "--no_preview_refresh_budget\nRebuild terminal previews on every content change, not at render admission's rate.\n\n"
                                    "--overview_clock_speed:N\nRun the overview's flights at N times their speed.\n\n"
                                    "--overview_readable_width:N\nZoom the overview's grid in on tiles narrower than N points (160).\n\n"
                                    "--tooltip_diagnostics\nCheck tooltip sizing and window-edge placement and exit.\n\n"
                                    "--sidebar_fixture\nOpen the daily-driver sidebar with the fixture's subjects instead of the local workspace sidebar.\n\n"
                                    "--sidebar_diagnostics [--sidebar_screenshots:DIR]\n"
                                    "Check the fixture sidebar workspace bridge, write its headers, a long inbox and a row's drag as PPMs into DIR, light and dark, narrow and wide, and exit (use temporary user/project files).\n\n"
                                    "--terminal_fixture\n"
                                    "Open the deterministic terminal glyph fixture on startup.\n\n"
                                    "--terminal_clipboard_diagnostics\nCheck live clipboard effect policy, ownership, bounds and consumption with fake sinks and exit.\n\n"
                                    "--glyph_raster_diagnostics\nRasterize glyphs by id into CPU buffers through this OS's font provider, check them and exit.\n\n"
                                    "--terminal_selection_diagnostics\nCheck terminal selection bounds, lifetime, Copy and gesture traces and exit.\n\n"
                                    "--terminal_glyph_diagnostics\n"
                                    "Run terminal glyph placement diagnostics and exit.\n\n"
                                    "--terminal_glyph_fixture_ppm:<path>\n"
                                    "Render the deterministic terminal glyph fixture through backend readback and write a PPM image.\n\n"
                                    "--terminal_glyph_trace\n"
                                    "Log live terminal glyph placement when terminal render generations update. Defaults to all rows.\n\n"
                                    "--terminal_glyph_trace_row:<n|all>\n"
                                    "Limit --terminal_glyph_trace to one visible row, or use all rows.\n\n"));
    }break;
  }
}
