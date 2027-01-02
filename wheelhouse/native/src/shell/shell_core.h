// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef SHELL_CORE_H
#define SHELL_CORE_H

////////////////////////////////
//~ Renderers (uishell/uishell_renderers.h)

#include "shell_workspace_id.h"
#include "shell_arrangement.h"
#include "shell_docking.h"

// Where a Slot is: its workspace's ID and its slot key. Zero for a View that
// is not a Slot: a control view, a Floating Panel's View, a query or palette.
typedef struct WH_SlotAddress WH_SlotAddress;
struct WH_SlotAddress
{
  UIShell_WorkspaceId workspace;
  String8 key;
};

typedef U32 WH_SlotStatus;
enum
{
  // The address names a Slot.
  WH_SlotStatus_Slot = 1<<0,
  // The Slot is in its provider's baseline and not detached, so it follows
  // the provider. The core's detached flag reaches Views only this way for
  // now (uishell_workspace_store.c, "follows_provider").
  WH_SlotStatus_FollowsProvider = 1<<1,
  // Content this Wheelhouse can't show; the Slot keeps its View Spec.
  WH_SlotStatus_Placeholder = 1<<2,
  // Built for an immediate tree: the palette or a query.
  WH_SlotStatus_Floating = 1<<3,
  // The Slot has no instance yet and its content isn't resolved, so the Slot
  // Host draws a placeholder instead of the Renderer (wh_slot_host_ui).
  WH_SlotStatus_Waiting = 1<<4,
  // The Slot shows a live instance its provider no longer resolves: it stays
  // as it is, marked unverified, until the content resolves again.
  WH_SlotStatus_Unverified = 1<<5,
};

// Why a Slot's content isn't resolved: its plan's state as this View last
// saw it (uishell_workspace_store.c, "content_state").
typedef enum WH_SlotWait
{
  WH_SlotWait_None,
  // Its provider hasn't said what it is, or how to reach it, yet.
  WH_SlotWait_Unavailable,
  // Its provider is holding it.
  WH_SlotWait_Held,
  // Updating to it failed; it waits for the user to retry.
  WH_SlotWait_Failed,
}
WH_SlotWait;

// How this device last reached the Slot's content (CONTEXT.md, "Target
// Resolution"): disposable, and never part of its View Spec. A Cleat daemon
// session (`session`, `daemon_name`) and the page a web View reached
// (`web_url`) are portable and saved with the Slot in the core; the rest are
// machine-local (uishell_workspace_store.c).
typedef struct WH_TargetResolution WH_TargetResolution;
struct WH_TargetResolution
{
  String8 session;
  String8 daemon_name;
  String8 attach_token;
  String8 managed_target;
  String8 porthole_session;
  String8 web_url;
};

// A View's presentation settings, read through wh_view_setting*: its own,
// then its Renderer's defaults.
typedef struct WH_ViewSettings WH_ViewSettings;
struct WH_ViewSettings
{
  RD_ViewAddress view;
};

// Defined by the store that produces it (uishell_workspace_store.h).
typedef struct UIShell_ViewSpec UIShell_ViewSpec;

// Somewhere within a View that it can be asked to go to, which a tool strip
// can list (wh_view_places).
typedef struct WH_ViewPlace WH_ViewPlace;
struct WH_ViewPlace
{
  // Which place it is, whatever it is called.
  String8 key;
  String8 name;
  // A symbolic name or a glyph; empty for none.
  String8 icon;
  // What the places from here are under; empty for the same as the last.
  String8 heading;
  B32 current;
};

// Everything a Renderer's `ui` is given for one View this frame.
typedef struct WH_ViewContext WH_ViewContext;
struct WH_ViewContext
{
  WH_SlotAddress slot;
  // Read-only; zero for a View that isn't a Slot or is a placeholder.
  UIShell_ViewSpec const *spec;
  WH_SlotStatus status;
  // Set with WH_SlotStatus_Waiting or _Unverified.
  WH_SlotWait wait;
  WH_TargetResolution resolution;
  // The Renderer's state for this View, of its registered size; read it
  // with wh_view_state. Zero for a Renderer without state.
  void *state;
  U64 state_size;
  WH_ViewSettings settings;
  Rng2F32 rect;
};

#define WH_VIEW_UI_FUNCTION_SIG(name) void name(WH_ViewContext *ctx)
#define WH_VIEW_UI_FUNCTION_NAME(name) wh_view_ui__##name
#define WH_VIEW_UI_FUNCTION_DEF(name) internal WH_VIEW_UI_FUNCTION_SIG(WH_VIEW_UI_FUNCTION_NAME(name))
typedef WH_VIEW_UI_FUNCTION_SIG(WH_ViewUIFunctionType);

// What a waiting Slot's placeholder says (wh_slot_host_ui): a line saying
// what it waits for, and a line more about it (either may be empty: the
// Slot Host's generic words stand in).
typedef struct WH_SlotPlaceholder WH_SlotPlaceholder;
struct WH_SlotPlaceholder
{
  String8 title;
  String8 detail;
};

// A Renderer's placeholder hook: what its waiting Slot says, from what the
// Slot Host knows (ctx->wait, ctx->spec, ctx->resolution). It draws nothing.
#define WH_SLOT_PLACEHOLDER_FUNCTION_SIG(name) void name(Arena *arena, WH_ViewContext *ctx, WH_SlotPlaceholder *out)
#define WH_SLOT_PLACEHOLDER_FUNCTION_NAME(name) wh_slot_placeholder__##name
#define WH_SLOT_PLACEHOLDER_FUNCTION_DEF(name) internal WH_SLOT_PLACEHOLDER_FUNCTION_SIG(WH_SLOT_PLACEHOLDER_FUNCTION_NAME(name))
typedef WH_SLOT_PLACEHOLDER_FUNCTION_SIG(WH_SlotPlaceholderFunctionType);

// One registry entry (WH_RENDERERS), with docking's part of it.
typedef struct WH_Renderer WH_Renderer;
struct WH_Renderer
{
  String8 name;
  WH_ViewUIFunctionType *ui;
  U64 state_size;
  WH_ContentKinds content;
  // Zero: the Slot Host's generic placeholder.
  WH_SlotPlaceholderFunctionType *placeholder;
  RD_ViewRegistration *registration;
};

// One Handler (WH_HANDLERS): the program behind some content's Views.
typedef struct WH_Handler WH_Handler;
struct WH_Handler
{
  String8 name;
  WH_ContentKinds content;
  String8 schemes;
  String8 media;
  String8 renderer;
  String8 program;
  String8 args;
};

////////////////////////////////
//~ rjf: Drag/Drop Types

typedef enum RD_DragDropState
{
  RD_DragDropState_Null,
  RD_DragDropState_Dragging,
  RD_DragDropState_Dropping,
  RD_DragDropState_COUNT
}
RD_DragDropState;

////////////////////////////////
//~ rjf: Shell Command Metadata Types

typedef U32 UIShell_QueryFlags;
enum
{
  UIShell_QueryFlag_AllowFiles       = (1<<0),
  UIShell_QueryFlag_AllowFolders     = (1<<1),
  UIShell_QueryFlag_CodeInput        = (1<<2),
  UIShell_QueryFlag_KeepOldInput     = (1<<3),
  UIShell_QueryFlag_SelectOldInput   = (1<<4),
  UIShell_QueryFlag_Floating         = (1<<5),
  UIShell_QueryFlag_Required         = (1<<6),
  // Its list's rows are tall enough for what each says under its name.
  UIShell_QueryFlag_BigRows          = (1<<7),
};

typedef U32 UIShell_CmdFlags;
enum
{
  UIShell_CmdFlag_ListInUI      = (1<<0),
  UIShell_CmdFlag_ListInTab     = (1<<2),
  UIShell_CmdFlag_ListInTextPt  = (1<<3),
  UIShell_CmdFlag_ListInTextRng = (1<<4),
  UIShell_CmdFlag_GlobalShortcut = (1<<5), // Binding precedes embedded content.
  // The Automation Endpoint lists it, and may invoke it, though the palette
  // doesn't list it (ADR 0014).
  UIShell_CmdFlag_Automation     = (1<<6),
  // It is about focus, so an invocation of it may move focus (ADR 0014).
  UIShell_CmdFlag_Focus          = (1<<7),
};

typedef enum UIShell_AppRegSlot
{
  UIShell_AppRegSlot_Null,
  UIShell_AppRegSlot_Window,
  UIShell_AppRegSlot_Panel,
  UIShell_AppRegSlot_Tab,
  UIShell_AppRegSlot_View,
  UIShell_AppRegSlot_PrevTab,
  UIShell_AppRegSlot_DstPanel,
  UIShell_AppRegSlot_Cfg,
  UIShell_AppRegSlot_CfgList,
  UIShell_AppRegSlot_FilePath,
  UIShell_AppRegSlot_Cursor,
  UIShell_AppRegSlot_Mark,
  UIShell_AppRegSlot_TextKey,
  UIShell_AppRegSlot_LangKind,
  UIShell_AppRegSlot_Vaddr,
  UIShell_AppRegSlot_Expr,
  UIShell_AppRegSlot_UIKey,
  UIShell_AppRegSlot_OffPx,
  UIShell_AppRegSlot_RegSlot,
  UIShell_AppRegSlot_ForceConfirm,
  UIShell_AppRegSlot_ForceFocus,
  UIShell_AppRegSlot_DoLister,
  UIShell_AppRegSlot_DoBigRows,
  UIShell_AppRegSlot_NonGraphical,
  UIShell_AppRegSlot_PreferNewTab,
  UIShell_AppRegSlot_ActivateWithSingleClick,
  UIShell_AppRegSlot_Dir2,
  UIShell_AppRegSlot_String,
  UIShell_AppRegSlot_CmdName,
  UIShell_AppRegSlot_WMEvent,
  UIShell_AppRegSlot_COUNT
}
UIShell_AppRegSlot;

////////////////////////////////
//~ rjf: Autocompletion Cursor Info Type

////////////////////////////////
//~ rjf: Shell Context Register Types

typedef enum UIShell_ContextRegSlot
{
  UIShell_ContextRegSlot_Null,
  UIShell_ContextRegSlot_Window,
  UIShell_ContextRegSlot_Panel,
  UIShell_ContextRegSlot_Tab,
  UIShell_ContextRegSlot_View,
  UIShell_ContextRegSlot_PrevTab,
  UIShell_ContextRegSlot_DstPanel,
  UIShell_ContextRegSlot_Cfg,
  UIShell_ContextRegSlot_CfgList,
  UIShell_ContextRegSlot_FilePath,
  UIShell_ContextRegSlot_Cursor,
  UIShell_ContextRegSlot_Mark,
  UIShell_ContextRegSlot_TextKey,
  UIShell_ContextRegSlot_LangKind,
  UIShell_ContextRegSlot_Vaddr,
  UIShell_ContextRegSlot_Expr,
  UIShell_ContextRegSlot_UIKey,
  UIShell_ContextRegSlot_OffPx,
  UIShell_ContextRegSlot_RegSlot,
  UIShell_ContextRegSlot_ForceConfirm,
  UIShell_ContextRegSlot_ForceFocus,
  UIShell_ContextRegSlot_DoLister,
  UIShell_ContextRegSlot_DoBigRows,
  UIShell_ContextRegSlot_NonGraphical,
  UIShell_ContextRegSlot_PreferNewTab,
  UIShell_ContextRegSlot_ActivateWithSingleClick,
  UIShell_ContextRegSlot_Dir2,
  UIShell_ContextRegSlot_String,
  UIShell_ContextRegSlot_CmdName,
  UIShell_ContextRegSlot_WMEvent,
  UIShell_ContextRegSlot_COUNT,
}
UIShell_ContextRegSlot;

typedef struct UIShell_Regs UIShell_Regs;
struct UIShell_Regs
{
  CFG_ID window;
  RD_PanelAddress panel;
  RD_ViewAddress tab;
  RD_ViewAddress view;
  RD_ViewAddress prev_tab;
  RD_PanelAddress dst_panel;
  CFG_ID cfg;
  CFG_IDList cfg_list;
  String8 file_path;
  TxtPt cursor;
  TxtPt mark;
  C_Key text_key;
  TXT_LangKind lang_kind;
  U64 vaddr;
  String8 expr;
  UI_Key ui_key;
  UI_Key edit_owner_key; // captured semantic-command owner, separate from UI navigation
  B32 edit_owner_captured;
  Vec2F32 off_px;
  UIShell_ContextRegSlot reg_slot;
  B32 force_confirm;
  B32 force_focus;
  B32 do_lister;
  B32 do_big_rows;
  B32 non_graphical;
  B32 prefer_new_tab;
  B32 activate_with_single_click;
  Dir2 dir2;
  String8 string;
  String8 cmd_name;
  WM_Event *wm_event;
  // The Automation Endpoint invocation this runs for (uishell_automation.c),
  // or 0; what it pushes runs for it too.
  U64 automation;
};

#define UISHELL_REGS_LIT_INIT_TOP \
.window = uishell_regs()->window,\
.panel = uishell_regs()->panel,\
.tab = uishell_regs()->tab,\
.view = uishell_regs()->view,\
.prev_tab = uishell_regs()->prev_tab,\
.dst_panel = uishell_regs()->dst_panel,\
.cfg = uishell_regs()->cfg,\
.cfg_list = uishell_regs()->cfg_list,\
.file_path = uishell_regs()->file_path,\
.cursor = uishell_regs()->cursor,\
.mark = uishell_regs()->mark,\
.text_key = uishell_regs()->text_key,\
.lang_kind = uishell_regs()->lang_kind,\
.vaddr = uishell_regs()->vaddr,\
.expr = uishell_regs()->expr,\
.ui_key = uishell_regs()->ui_key,\
.edit_owner_key = uishell_regs()->edit_owner_key,\
.edit_owner_captured = uishell_regs()->edit_owner_captured,\
.off_px = uishell_regs()->off_px,\
.reg_slot = uishell_regs()->reg_slot,\
.force_confirm = uishell_regs()->force_confirm,\
.force_focus = uishell_regs()->force_focus,\
.do_lister = uishell_regs()->do_lister,\
.do_big_rows = uishell_regs()->do_big_rows,\
.non_graphical = uishell_regs()->non_graphical,\
.prefer_new_tab = uishell_regs()->prefer_new_tab,\
.activate_with_single_click = uishell_regs()->activate_with_single_click,\
.dir2 = uishell_regs()->dir2,\
.string = uishell_regs()->string,\
.cmd_name = uishell_regs()->cmd_name,\
.wm_event = uishell_regs()->wm_event,\
.automation = uishell_regs()->automation,

#include "generated/shell.meta.h"

typedef struct RD_VocabInfo RD_VocabInfo;
struct RD_VocabInfo
{
  String8 code_name;
  String8 code_name_plural;
  String8 display_name;
  String8 display_name_plural;
  RD_IconKind icon_kind;
};

////////////////////////////////
//~ rjf: App Menu Specs

typedef struct RD_AppMenuItemSpec RD_AppMenuItemSpec;
struct RD_AppMenuItemSpec
{
  B32 separator;
  String8 command_name;
  U32 codepoint;
};

typedef struct RD_AppMenuSpec RD_AppMenuSpec;
struct RD_AppMenuSpec
{
  String8 label;
  U32 codepoint;
  WM_Key key;
  U64 item_count;
  RD_AppMenuItemSpec *items;
};

typedef struct RD_AppMenuSpecList RD_AppMenuSpecList;
struct RD_AppMenuSpecList
{
  U64 count;
  RD_AppMenuSpec *v;
};

////////////////////////////////
//~ rjf: View State Types

typedef struct RD_ArenaExt RD_ArenaExt;
struct RD_ArenaExt
{
  RD_ArenaExt *next;
  Arena *arena;
};

typedef struct RD_ViewState RD_ViewState;
struct RD_ViewState
{
  // rjf: hash links & key
  RD_ViewState *hash_next;
  RD_ViewState *hash_prev;
  RD_ViewAddress view;

  // rjf: touch info
  U64 last_frame_index_touched;
  U64 last_frame_index_built;

  // rjf: loading indicator info
  F32 loading_t;
  F32 loading_t_target;
  U64 loading_progress_v;
  U64 loading_progress_v_target;

  // rjf: scroll position
  UI_ScrollPt2 scroll_pos;

  // rjf: view-lifetime allocation & user data extensions
  Arena *arena;
  U64 arena_reset_pos;
  RD_ArenaExt *first_arena_ext;
  RD_ArenaExt *last_arena_ext;
  void *user_data;
  U64 user_data_size;
  void (*release_user_data)(void *);
  // How tall what it shows is, where the View says (rd_view_fit_height), and
  // whether its panel is that tall, among others.
  F32 fit_height;
  B32 stacked;
  // Builds the View's part of its query row, after the field (a table's
  // find count and toggles), from user_data. The View sets it as it builds.
  void (*query_extras)(void *);

  // Commands sent to the View while its Slot waits for content, held by the
  // Slot Host until it shows the Renderer (wh_slot_host_ui).
  Arena *held_cmd_arena;
  struct UIShell_CmdList *held_cmds;

  // The places it last said it has, the one it has been asked to go to and
  // not yet taken, and whether a strip was listing them.
  Arena *places_arena;
  WH_ViewPlace *places;
  U64 place_count;
  Arena *place_asked_arena;
  String8 place_asked;
  B32 places_listed;

  // rjf: query state
  B32 query_is_open;
  TxtPt query_cursor;
  TxtPt query_mark;
  U8 query_buffer[KB(1)];
  U64 query_string_size;

  // rjf: contents are focused (disables query focus)
  B32 contents_are_focused;
};

typedef struct RD_ViewStateSlot RD_ViewStateSlot;
struct RD_ViewStateSlot
{
  RD_ViewState *first;
  RD_ViewState *last;
};

// A View Address resolved to its node (rd_cfg_from_view), trusted while the
// config tree is as it was then (cfg_tree_gen), else checked again.
typedef struct RD_ViewCfgCacheSlot RD_ViewCfgCacheSlot;
struct RD_ViewCfgCacheSlot
{
  RD_ViewAddress view;
  CFG_Ctx *ctx;
  CFG_ID cfg;
  U64 tree_gen;
};

// An owner's live arrangement (shell_core.c, "Live arrangements"), in an
// arena of its own, and the version it was last set at.
// A View Dock's owner and the View it is the dock of.
typedef struct RD_DockHostNode RD_DockHostNode;
struct RD_DockHostNode
{
  RD_DockHostNode *next;
  RD_PanelOwner owner;
  RD_ViewAddress host;
  // Where it was last drawn, which docking measures widths in.
  Rng2F32 rect;
};

typedef struct RD_LiveArrangement RD_LiveArrangement;
struct RD_LiveArrangement
{
  RD_LiveArrangement *next;
  Arena *arena;
  RD_Arrangement *arrangement;
  U64 version;
};

////////////////////////////////
//~ rjf: Vocabulary Map

typedef struct RD_VocabInfoMapNode RD_VocabInfoMapNode;
struct RD_VocabInfoMapNode
{
  RD_VocabInfoMapNode *single_next;
  RD_VocabInfoMapNode *plural_next;
  RD_VocabInfo v;
};

typedef struct RD_VocabInfoMapSlot RD_VocabInfoMapSlot;
struct RD_VocabInfoMapSlot
{
  RD_VocabInfoMapNode *first;
  RD_VocabInfoMapNode *last;
};

typedef struct RD_VocabInfoMap RD_VocabInfoMap;
struct RD_VocabInfoMap
{
  U64 single_slots_count;
  RD_VocabInfoMapSlot *single_slots;
  U64 plural_slots_count;
  RD_VocabInfoMapSlot *plural_slots;
};

////////////////////////////////
//~ rjf: Structured Locations, Parsed From Config Trees

typedef struct RD_Location RD_Location;
struct RD_Location
{
  String8 file_path;
  TxtPt pt;
  String8 expr;
};

////////////////////////////////
//~ rjf: Command Types

typedef struct UIShell_Cmd UIShell_Cmd;
struct UIShell_Cmd
{
  String8 name;
  UIShell_Regs *regs;
};

typedef struct UIShell_CmdNode UIShell_CmdNode;
struct UIShell_CmdNode
{
  UIShell_CmdNode *next;
  UIShell_CmdNode *prev;
  UIShell_Cmd cmd;
};

typedef struct UIShell_CmdList UIShell_CmdList;
struct UIShell_CmdList
{
  UIShell_CmdNode *first;
  UIShell_CmdNode *last;
  U64 count;
};

typedef struct UIShell_AppCmdInfo UIShell_AppCmdInfo;
struct UIShell_AppCmdInfo
{
  String8 string;
  String8 display_name;
  RD_IconKind icon_kind;
  String8 description;
  String8 search_tags;
  String8 ctx_filter;
  UIShell_CmdFlags flags;
  UIShell_QueryFlags query_flags;
  UIShell_AppRegSlot query_slot;
  String8 query_expr;
  String8 query_view_name;
};

typedef U64 UIShell_CmdPackCmdCountFunction(void);
typedef UIShell_AppCmdInfo UIShell_CmdPackCmdInfoFromIndexFunction(U64 idx);
typedef UIShell_AppCmdInfo UIShell_CmdPackCmdInfoFromStringFunction(String8 string);
typedef RD_AppMenuSpecList UIShell_CmdPackMenuSpecsFunction(void);
typedef B32 UIShell_CmdPackDispatchFunction(String8 name);

typedef struct UIShell_CmdPack UIShell_CmdPack;
struct UIShell_CmdPack
{
  UIShell_CmdPack *next;
  UIShell_CmdPack *prev;
  String8 name;
  UIShell_CmdPackCmdCountFunction *cmd_count;
  UIShell_CmdPackCmdInfoFromIndexFunction *cmd_info_from_index;
  UIShell_CmdPackCmdInfoFromStringFunction *cmd_info_from_string;
  UIShell_CmdPackMenuSpecsFunction *menu_specs;
  UIShell_CmdPackDispatchFunction *dispatch;
};

////////////////////////////////
//~ rjf: Context Register Types

typedef struct UIShell_RegsNode UIShell_RegsNode;
struct UIShell_RegsNode
{
  UIShell_RegsNode *next;
  UIShell_Regs v;
};

////////////////////////////////
//~ rjf: Structured Theme Types, Parsed From Config

typedef enum RD_FontSlot
{
  RD_FontSlot_Main,
  RD_FontSlot_MainSemibold,
  RD_FontSlot_Code,
  RD_FontSlot_Icons,
  RD_FontSlot_COUNT
}
RD_FontSlot;

////////////////////////////////
//~ rjf: Per-Window State

typedef struct RD_DropCompletionTask RD_DropCompletionTask;
struct RD_DropCompletionTask
{
  RD_DropCompletionTask *next;
  B32 exe;
  B32 dbg;
  B32 cfg;
  String8List paths;
};

// background workspace surfaces rendered per window per frame
#define RD_WORKSPACE_SURFACE_ADMISSIONS 4

// the most often frames build while no window can present them
#define RD_UNSEEN_FRAME_INTERVAL_US 100000
#define RD_IDLE_POLL_EARLY_US 20000
// how long a change waits to be saved, and a launch's first ones
#define RD_AUTOSAVE_DELAY_US 5000000
#define RD_FIRST_AUTOSAVE_DELAY_US 500000

typedef struct RD_WorkspaceSurfaceEntry RD_WorkspaceSurfaceEntry;
struct RD_WorkspaceSurfaceEntry
{
  U64 box_key;
  U64 workspace_id;
  B32 composite; // visible workspace composites to the stage; preview-scale ones render offscreen only
  B32 full_res;  // non-composite, but rendered at full resolution (the selected child in the zoom view, for seamless open/close)
  U64 content_version_accum; // declared view versions, then workspace layout/animation folded in before admission
  B32 defer_render; // frame-local preview admission decision
  B32 has_unversioned_views; // a view without a declared version was built -> shape-only preservation is unsafe; keep byte hashing
};

typedef struct RD_WorkspacePreviewDemand RD_WorkspacePreviewDemand;
struct RD_WorkspacePreviewDemand
{
  RD_WorkspacePreviewDemand *next;
  U64 workspace_id;
  F32 width_pt;          // largest width any consumer wants this preview at
  U64 frame_index;
};

typedef struct RD_SurfaceCacheNode RD_SurfaceCacheNode;
struct RD_SurfaceCacheNode
{
  RD_SurfaceCacheNode *next;
  U64 key;
  R_Handle texture;
  Vec2S32 size;
  U64 last_use_frame_index;
  Rng2F32 workspace_content_uv; // crop belonging to the completed workspace pixels
  U64 workspace_content_version;
  U64 last_render_frame_index;
  U64 rendered_hash;       // content hash of what's in the texture (0 = invalid, must render)
  B32 last_was_preserved;  // dev visibility: last frame skipped the render
  B32 retained;            // survives eviction when undemanded; shows stale content (e.g. workspace previews)
};

////////////////////////////////
//~ rjf: Chrome Placement (ADR-0006)

// Per-window #152 latch distinguishes edit chords (one action per press)
// from shell commands (autorepeat still dispatches); both suppress source text.
// Global commands also own repeats and key-up across content focus changes.
typedef enum UIShell_ConsumedChord
{
  UIShell_ConsumedChord_None,
  UIShell_ConsumedChord_Edit,
  UIShell_ConsumedChord_Command,
  UIShell_ConsumedChord_GlobalCommand,
} UIShell_ConsumedChord;

typedef struct RD_WindowState RD_WindowState;

// Chrome niches: anchored slots across the chrome hosts an element may land in.
// Each belongs to a host (title bar, or the sidebar/control-surface). Hidden is
// the terminal placement.
typedef enum RD_ChromeNiche
{
  RD_ChromeNiche_Hidden,
  RD_ChromeNiche_TitleBarLeading,   // leading buttons ("a")
  RD_ChromeNiche_TitleBarTrailing,  // trailing buttons ("b")
  RD_ChromeNiche_SidebarActions,    // the control surface's action row (relocation fallback)
  RD_ChromeNiche_SectionHeader,     // the Workspaces group's entry row in the sidebar (named for its first home)
  RD_ChromeNiche_COUNT
}
RD_ChromeNiche;

typedef enum RD_ChromeElementKind
{
  RD_ChromeElementKind_Menu,         // the main menus' button, where the system has no menu bar of its own
  RD_ChromeElementKind_SidebarCollapse,
  RD_ChromeElementKind_NewWorkspace,
  RD_ChromeElementKind_WorkspacePath,
  RD_ChromeElementKind_OverviewToggle,
  RD_ChromeElementKind_RevealWorkspace,
  RD_ChromeElementKind_Arrange,
  RD_ChromeElementKind_NoticeCount,  // only while the sidebar, whose footer has it, is hidden
  RD_ChromeElementKind_COUNT
}
RD_ChromeElementKind;

// a chrome element as fed to resolution: its measured width, its priority
// (lowest sheds first when a host overflows), and its placement chain (ordered
// candidate niches, walked on overflow; the last should be a terminal the host
// can always accept — a roomy host like the sidebar, or Hidden).
typedef struct RD_ChromeElement RD_ChromeElement;
struct RD_ChromeElement
{
  RD_ChromeElementKind kind;
  F32 width_px;
  S32 priority;
  RD_ChromeNiche chain[RD_ChromeNiche_COUNT];
  U64 chain_count;
};

internal RD_ChromeNiche rd_chrome_niche_host_is_title_bar(RD_ChromeNiche niche);
// resolves elements into niches (written to niche_out, indexed by element kind),
// given each host's width budget (indexed by a host id derived from niche).
internal void rd_chrome_resolve(RD_ChromeElement *elements, U64 count, F32 title_bar_budget_px, RD_ChromeNiche *niche_out);
// element build callbacks — emit the control under the current UI parent &
// return its signal (title-bar callers register the rect as custom-title-bar
// client area so the window manager doesn't eat clicks as window drags)
internal UI_Signal rd_chrome_build_new_workspace(CFG_Node *owner_cfg);
internal UI_Signal rd_chrome_build_overview_toggle(RD_WindowState *ws);
internal UI_Signal rd_chrome_build_reveal_workspace(CFG_Node *owner_cfg);
// the detach glyph: a plug pulled apart, drawn in the box's text colour
internal UI_BOX_CUSTOM_DRAW(rd_workspace_detach_icon_draw);
internal UI_Signal rd_chrome_build_sidebar_collapse(CFG_Node *owner_cfg);
internal UI_Signal rd_chrome_build_menu_button(RD_WindowState *ws);
internal UI_Key rd_app_menus_list_key(UI_Key button);
internal void rd_app_menus_ui(RD_WindowState *ws, UI_Key list_key);
internal String8 rd_path_fit(Arena *arena, FNT_Tag font, F32 size, String8Array parts, F32 width);

typedef struct UIShell_SidebarState UIShell_SidebarState;

typedef enum UIShell_TerminalPageOwner
{
  UIShell_TerminalPageOwner_None,
  UIShell_TerminalPageOwner_Up,
  UIShell_TerminalPageOwner_Down,
  UIShell_TerminalPageOwner_Application,
  UIShell_TerminalPageOwner_Cancelled,
} UIShell_TerminalPageOwner;

struct RD_WindowState
{
  // rjf: links & metadata
  RD_WindowState *order_next;
  RD_WindowState *order_prev;
  RD_WindowState *hash_next;
  RD_WindowState *hash_prev;
  // The Active Panel.
  RD_PanelAddress active_panel;
  CFG_ID cfg_id;
  // What is behind it, this frame (uishell_background.h).
  struct UIShell_Behind *behind;
  U64 frames_alive;
  U64 last_frame_index_touched;

  // rjf: top-level info & handles
  Arena *arena;
  WM_Window os;
  R_Handle r;
  UI_State *ui;
  F32 last_layout_scale;
  F32 last_backing_scale;
  B32 window_temporarily_focused_ipc;
  B32 window_layout_reset;
  B32 render_pending;
  B32 render_ready;
  Rng2F32 last_window_rect;

  // rjf: theme (recomputed each frame)
  UI_Theme *theme;

  // rjf: font raster flags (recomputed each frame)
  FNT_RasterFlags font_slot_raster_flags[RD_FontSlot_COUNT];

  // rjf: dev interface state
  B32 dev_menu_is_open;

  // rjf: chrome placement (recomputed each frame, before the title bar & the
  // control surface build, so both read the same resolution) — ADR-0006
  RD_ChromeNiche chrome_niche[RD_ChromeElementKind_COUNT];
  U64 chrome_section_header_frame; // 1 + last frame the sidebar built the Workspaces entry niche; 0 = never
  F32 chrome_leading_px;  // pixel extent of the title bar's left zone (decorations + leading buttons)
  F32 chrome_trailing_px; // pixel extent of the right zone (trailing buttons + window controls)
  // Whether the visible workspace shows its tool strip, as this frame began.
  B32 tool_strip_shown;
  // The tool strip has the keys, as the menu bar may (rd_window_chrome_has_keys).
  B32 tool_strip_focused;

  // rjf: menu bar state
  UIShell_ConsumedChord edit_chord_held[WM_Key_COUNT];
  B32 menu_bar_focused;
  B32 menu_button_had_keys;
  // The last frame ended with a key that may open a menu.
  B32 key_may_open_menu;
  // The main menu to open once their list is: one past its index, or 0.
  U64 menu_requested;

  // What the system's text input writes in, and whether it asked again this
  // frame (rd_claim_text_input).
  WM_TextInput text_input;
  B32 text_input_claimed;

  // Arrange mode, and what the core says of it for this frame.
  WheelhouseArrange *arrange;
  WheelhouseArrangeState arrange_state;

  // What this frame shows of the notices (uishell_notices.c).
  WheelhouseNoticesShown notices;
  // The sidebar, whose footer has the count, is hidden.
  B32 notices_in_title_bar;
  Rng2F32 notices_popup_rect;

  // Its fingers, once one has touched it, and the pointer they leave behind.
  WheelhouseTouch *touch;
  B32 touch_pointing;
  B32 touch_leaving;
  Vec2F32 touch_pointer;

  // The panel menu (#827): the View it was opened for, and a request from
  // the `panel_menu` command for the frame to open it.
  RD_ViewAddress panel_menu_view;
  RD_PanelAddress panel_menu_request;
  B32 panel_menu_requested;
  B32 menu_bar_focused_on_press;
  B32 menu_bar_focus_press_started;

  // Page ownership belongs to the native window through matching release.
  UIShell_TerminalPageOwner terminal_page_keys[WM_Key_COUNT];
  RD_ViewAddress terminal_page_views[WM_Key_COUNT];
  // The terminal View that owns semantic edits, while the UI's edit owner is
  // a terminal (ui->edit_owner_terminal).
  RD_ViewAddress edit_owner_view;

  // rjf: root controlled split runtime state
  UIShell_SidebarState *sidebar;
  B32 root_controlled_split_initialized;
  CFG_ID root_controlled_split_selected_workspace_id;


  // rjf: drop-completion state
  Arena *drop_completion_arena;
  RD_PanelAddress drop_completion_panel;
  RD_DropCompletionTask *top_drop_completion_task;

  // rjf: query state
  B32 query_is_active;
  Arena *query_arena;
  UIShell_Regs *query_regs;
  CFG_ID query_view_id;
  CFG_ID query_last_view_id;

  // The field being completed, last set in `completion_frame`: the names
  // `completion_sources` lists for what is typed.
  U64 completion_frame;
  Arena *completion_arena;
  UI_Key completion_field;
  String8 completion_sources;
  String8 completion_query;

  // rjf: per-frame ui events state
  UI_EventList ui_events;

  // rjf: per-frame drawing state
  DR_Bucket *draw_bucket;
  // Popup windows, each showing a group of this window's
  // UI parts (a menu, a tooltip, a card). Made on first use and kept, hidden,
  // for reuse; popups_probed once the window manager was asked whether it has
  // popups at all.
  struct
  {
    UI_Key group;
    U32 layer;
    WM_Window os;
    R_Handle r;
    DR_Bucket *bucket; // this frame's drawing, or 0
    Rng2F32 requested_rect;
    Rng2F32 actual_rect;
    B32 shown;
  } popups[8];
  B32 popups_probed;
  B32 popups_supported;

  // surface render-target cache, keyed by content (box key); see
  // UI_BoxFlag_RenderToSurface & the draw-walk surface bracketing
  RD_SurfaceCacheNode *first_surface_cache_node;
  RD_SurfaceCacheNode *free_surface_cache_node;

  // workspace surfaces: one entry per workspace built this frame (frame-arena
  // array, sized to the inventory) - the visible child composites to the
  // stage; the others build offscreen at reduced resolution & are visible at
  // preview scale (sidebar rows, zoom view)
  RD_WorkspaceSurfaceEntry *workspace_surface_entries;
  U64 workspace_surface_entry_count;
#if WH_PRISM_PAGES
  U64 workspace_observe_tick, workspace_change_tick;
#endif
  RD_WorkspaceSurfaceEntry *active_workspace_surface_entry; // entry being built right now; views declare versions into it
  // previews the scheduler admits first next frame, chosen when it admits this
  // frame's, so their views can build what will be drawn (rd_workspace_surface_admitted)
  U64 workspace_surface_admit_keys[RD_WORKSPACE_SURFACE_ADMISSIONS];
  U64 workspace_surface_admit_count;
  U64 workspace_surface_admit_frame;

  // workspace zoom view: the controlled split presenting all children as tiles.
  // zoom_t animates open/close; the selected child's composite interpolates
  // between the full workspace presentation & its tile
  B32 workspace_zoom_open;
  F32 workspace_zoom_t;
  F32 workspace_coverflow_t; // cover flow row position, eased toward the selected child's index
  Rng2F32 workspace_content_uv; // workspace-region subrect of the wrapper surfaces, uv space; consumers crop with it

  // preview size demands: consumers register the size they show a workspace
  // preview at; the preview surface is allocated for the largest demand
  RD_WorkspacePreviewDemand *first_workspace_preview_demand;
};

typedef struct RD_WindowStateSlot RD_WindowStateSlot;
struct RD_WindowStateSlot
{
  RD_WindowState *first;
  RD_WindowState *last;
};

////////////////////////////////
//~ rjf: Tweaks

// a code-declared setting: rd_tweak_f32("name", default) is an ordinary
// setting whose default (& metadata) come from the C call site instead of the
// core's table. The settings list shows them with the user's; values are
// ordinary cfg settings, written wherever the list writes. the one extra affordance
// is write-back: a diverged value can be written to the call site as the new
// compiled default (the unique name string anchors the site)

typedef struct RD_TweakNode RD_TweakNode;
struct RD_TweakNode
{
  RD_TweakNode *hash_next;
  RD_TweakNode *order_next;   // registration order; the order lists show
  String8 name;
  String8 file;               // __FILE__ of the call site
  F32 default_value;          // the literal at the call site, as-compiled
  B32 has_range;              // a slider edits it
  F32 range_min;
  F32 range_max;
  U64 last_use_frame_index;   // stamped when the call site runs
};

////////////////////////////////
//~ rjf: Main Per-Process Graphical State

typedef struct RD_AmbiguousPathNode RD_AmbiguousPathNode;
struct RD_AmbiguousPathNode
{
  RD_AmbiguousPathNode *next;
  String8 name;
  String8List paths;
};

// Optional caller-owned measurements. The collector resets these at frame start;
// ordinary rendering only accumulates them when a collector is attached.
typedef struct RD_FrameMetrics RD_FrameMetrics;
struct RD_FrameMetrics
{
  U64 begin_us, build_us, window_us, event_wait_us;
  U64 surface_us, surface_allocations;
  U64 surface_admissions, surface_deferred, background_surface_redraws;
};

// A replay can control time/input and prepare window state without teaching the
// shell about a particular workload. Zero fields preserve normal interaction.
typedef struct RD_FrameReplay RD_FrameReplay;
struct RD_FrameReplay
{
  F32 fixed_dt;
  B32 suppress_input;
  void (*prepare_window)(RD_WindowState *ws);
  void (*inspect_window)(RD_WindowState *ws);
  // The time notices are kept and shown by, in place of the clocks'.
  WheelhouseNoticeTime notice_time;
  // A diagnostic's pointer: the frame reads `events` and `mouse` instead of
  // the window's own.
  B32 inject_input;
  Vec2F32 mouse;
  UI_EventList events;
  // `mouse` alone: the events are the window's.
  B32 inject_pointer;
  // Builds in the window, before its title bar.
  void (*build_window)(RD_WindowState *ws);
  // What the title says, outermost first, in place of where the workspace is.
  String8Array title_path;
  // Come after the window manager's own, for one frame.
  WM_EventList wm_events;
  // No window has a drawable or one coming, as when each is covered or its
  // display asleep: every frame builds unpresented.
  B32 no_presentation;
};

// A panel boundary drag in flight (ADR 0012: an arrangement is committed
// when its gesture ends). Rendering shows `live`, the owner's arrangement
// with the drag applied; the arrangement is set once, when the drag ends.
typedef struct RD_BoundaryResize RD_BoundaryResize;
struct RD_BoundaryResize
{
  Arena *arena;
  UI_Key key;              // the boundary's box; zero when no drag is in flight
  RD_PanelOwner owner;     // the arrangement's
  RD_PanelID panel;        // the boundary is after this panel
  F32 delta;               // moved by, and held at least `floor` from either end
  F32 floor;
  Vec2F32 laid_out;        // both sides' laid out shares as the drag began
  B32 moved;               // the boundary has moved since the press
  // The column the boundary is in, where it was laid out to fit what its
  // panels show (rd_panel_tree_fit), and the shares they had: once moved, they
  // are its sizes.
  RD_PanelID column;
  RD_PanelID *fitted_panels;
  F32 *fitted_shares;
  U64 fitted_count;
  // Which hidden panels' room others hold (UIShell_WorkspaceMount.held), as
  // the drag began: until it ends the same panels show, so its boundary stays.
  WheelhouseHeldRoom *held;
  U64 held_count;
  U64 held_pos;            // of `arena`, after `held`
  // The owner's arrangement, and a copy with the drag applied.
  RD_Arrangement *base;
  U64 base_pos;
  RD_Arrangement *live;
  U64 version;             // the version of the arrangement `base` copies
  U64 frame_index;         // the last frame the drag was seen
};

// One frame, from its beginning to its build (rd_frame_begin).
typedef struct RD_Turn RD_Turn;
struct RD_Turn
{
  // The window manager asked for it in the middle of a wait (a live resize).
  // It takes no events, runs no commands, saves nothing, and leaves those to
  // the frame that is waiting.
  B32 live;
  B32 pumped;     // it has had a batch of events since it began or last polled
  B32 polls_next; // the wait it last asked for ends at the idle poll's time
  B32 was_idle;   // nothing had asked for it when it began
  B32 allow_text_hotkeys;
  WM_EventList events;
};

typedef struct RD_State RD_State;
struct RD_State
{
  // rjf: basics
  Arena *arena;
  B32 quit;
  B32 quit_after_success;
  // The command waiting for the system's file dialog, and what it was asked
  // with, in its own arena. One waits at a time.
  U64 file_request;
  Arena *file_request_arena;
  UIShell_Regs *file_request_regs;
  // One-shot native diagnostics that need a live frame.
  B32 (*frame_diagnostic)(RD_WindowState *ws);
  U32 frame_diagnostic_defer; // set by a diagnostic to run again that many frames on
  B32 palette_at_launch;
  RD_FrameMetrics *frame_metrics;
  RD_FrameReplay frame_replay;
  B32 glass_software_renderer; // GL rasterizes on the CPU (r_adapter_info, read once at launch)
  B32 preview_render_budget;
  B32 preview_surface_budget;
  B32 preview_refresh_budget; // terminal previews rebuild at render admission's rate
  B32 terminal_glyph_trace_enabled;
  B32 terminal_glyph_trace_all_rows;
  U64 terminal_glyph_trace_row;
  // The immediate trees used since the last frame's end, which keeps them.
  // Held outside the config so that using a tree doesn't move its
  // generation every frame. One past the capacity keeps them all.
  CFG_ID hot_immediates[32];
  U64 hot_immediates_count;

  // rjf: config bucket paths
  Arena *user_path_arena;
  String8 user_path;
  Arena *project_path_arena;
  String8 project_path;
  Arena *theme_path_arena;
  String8 theme_path;

  // rjf: unpacked settings (cached, because they need to be used
  // earlier in a frame than they are read)
  B32 alt_menu_bar_enabled;

  // rjf: animation rates
  F32 catchall_animation_rate;
  F32 menu_animation_rate;
  F32 menu_animation_rate__slow;
  F32 entity_alive_animation_rate;
  F32 rich_hover_animation_rate;
  F32 scrolling_animation_rate;
  F32 tooltip_animation_rate;

  // rjf: serialized config debug string keys
  C_Key user_cfg_string_key;
  C_Key project_cfg_string_key;
  C_Key cmdln_cfg_string_key;
  C_Key transient_cfg_string_key;
  C_Key shell_output_key;

  // rjf: vocab table
  RD_VocabInfoMap vocab_info_map;

  // rjf: code-declared settings registry
  RD_TweakNode *tweak_slots[64];
  RD_TweakNode *first_tweak;
  RD_TweakNode *last_tweak;
  // Counts what is declared, or has another default.
  U64 tweak_gen;

  // rjf: log
  Log *log;
  // The command being run, for what it logs; 0 outside one.
  UIShell_Cmd *running_cmd;
  String8 log_path;

  // rjf: frame history info
  U64 frame_index;
  Arena *frame_arenas[2];
  U64 frame_time_us_history[64];
  U64 num_frames_requested;
  // Who last asked for frames (rd_request_frame), and the last command run.
  char *frame_requester_file;
  U32 frame_requester_line;
  U8 frame_command[64];
  U64 frame_deadline_us; // the earliest rd_request_frame_at, or 0
  // Work between frames that runs on a clock: when idle_poll_due_us comes
  // with nothing else to do, the pump runs idle_poll, if the app has one, and
  // the autosave, and builds no frame unless one is asked for
  // (rd_request_idle_poll_at).
  void (*idle_poll)(void);
  U64 idle_poll_due_us;
  // wm_wakeups_sent when the pump last ended to build: a wake counted later
  // hasn't been answered by a build. Its byte or message may already have
  // been drained by a wait that saw no change in the count.
  U64 wakeups_built;
  F64 time_in_seconds;
  U64 time_in_us;

  // rjf: frame parameters
  F32 frame_dt;
  U64 frame_last_time_us;
  Access *frame_access;
  String8 last_window_title;

  WheelhouseSettings *settings;

  // rjf: ambiguous path table (constructed from-scratch each frame)
  U64 ambiguous_path_slots_count;
  RD_AmbiguousPathNode **ambiguous_path_slots;

  // rjf: key map (constructed from-scratch each frame)
  // The shortcuts by name and by keys, built again when You's generation moves.
  Arena *key_map_arena;
  CFG_KeyMap *key_map;
  U64 key_map_generation;

  // rjf: slot -> font tag map (constructed from-scratch each frame)
  FNT_Tag font_slot_table[RD_FontSlot_COUNT];

  // Tests that build panels without the renderer stack: Visualizers draw
  // nothing (native/src/shell/tests, native/src/uishell/tests), except sidebar sections
  // where headless_sections is set (native/src/uishell/tests/state_behaviour.c).
  B32 headless_views;
  B32 headless_sections;
  U64 docking_restore_gen;

  // rjf: registers stack
  UIShell_RegsNode base_regs;
  UIShell_RegsNode *top_regs;

  // rjf: autosave state
  U64 autosave_due_us; // on now_time_us's clock, or 0 while nothing can have changed
  U64 autosave_change_gen; // config generation the last autosave wrote

  // rjf: commands
  UIShell_CmdPack *first_cmd_pack;
  UIShell_CmdPack *last_cmd_pack;
  Arena *cmds_arenas[2];

  // Input that waits for a menu (rd_input_waits_for_menu), for the next
  // frame: the lists take turns, as that frame may hold some of it again.
  Arena *held_arenas[2];
  WM_EventList held_events;
  UIShell_CmdList cmds[2];
  U64 cmds_gen;
  Arena *cmd_output_arena;
  String8List cmd_outputs;

  // rjf: popup state
  UI_Key popup_key;
  B32 popup_active;
  F32 popup_t;
  Arena *popup_arena;
  UIShell_CmdList popup_cmds;
  String8 popup_title;
  String8 popup_desc;

  // rjf: text editing mode state
  B32 text_edit_mode;

  // rjf: contextual hover info
  UIShell_Regs *hover_regs;
  UIShell_ContextRegSlot hover_regs_slot;
  UIShell_Regs *next_hover_regs;
  UIShell_ContextRegSlot next_hover_regs_slot;

  // rjf: icon texture
  R_Handle icon_texture;

  // rjf: fixed ui keys
  UI_Key drop_completion_key;
  UI_Key ctx_menu_key;

  // rjf: drag/drop state
  Arena *drag_drop_arena;
  UIShell_Regs *drag_drop_regs;
  UIShell_ContextRegSlot drag_drop_regs_slot;
  RD_DragDropState drag_drop_state;
  // Creation drags share panel sites without allocating a saved View until drop.
  String8 drag_drop_creation_name;
  void (*drag_drop_commit)(RD_PanelAddress destination, Dir2 direction, RD_ViewAddress previous_tab);
  RD_BoundaryResize boundary_resize;
  // A side tab strip's divider being dragged: the width it shows, set in
  // the panel's Presentation State when the drag ends.
  struct { B32 active; RD_PanelAddress panel; F32 em; } tab_strip_drag;
  // A dragged View brings the rest of its panel's tabs.
  B32 drag_drop_whole_panel;
  // A View Dock's seam dragged while arranging: the share it shows, set in
  // the host's Presentation State when the drag ends.
  struct { B32 active; RD_ViewAddress host; F32 share; } dock_seam_drag;

  // rjf: cfg state
  CFG_State *cfg;

  // rjf: window state cache
  U64 window_state_slots_count;
  RD_WindowStateSlot *window_state_slots;
  RD_WindowState *free_window_state;
  CFG_ID last_focused_window;
  RD_WindowState *first_window_state;
  RD_WindowState *last_window_state;
  CFG_ID window_state_last_accessed_id;
  RD_WindowState *window_state_last_accessed;

  // rjf: view state cache
  U64 view_state_slots_count;
  RD_ViewStateSlot *view_state_slots;
  RD_ViewState *free_view_state;
  // Released this frame: freed once it is submitted (rd_view_state_release).
  RD_ViewState *released_view_state;
  RD_ViewState *view_state_last_accessed;
  // View Address -> node (rd_cfg_from_view), checked on each hit, and ->
  // its Presentation State (rd_view_presentation_from_view).
  RD_ViewCfgCacheSlot view_cfg_cache[256];
  RD_ViewCfgCacheSlot view_presentation_cache[256];
  // Each owner's live arrangement, and the last version any was set at.
  Arena *live_arrangement_arena;
  RD_LiveArrangement *first_live_arrangement;
  RD_LiveArrangement *free_live_arrangement;
  // Each View Dock's host, by its owner (rd_dock_owner_from_view).
  RD_DockHostNode *first_dock_host;
  // While arrangements are set together, the Views their tabs hold, which
  // no one of them releases (rd_arrangements_set).
  RD_Arrangement **arrangements_setting;
  U64 arrangements_setting_count;
  // How the dock being drawn draws its panels: 0 tab strips with the
  // workspace's borders, 1 a pill per section, 2 one sectioned pill.
  U32 dock_style;
  U64 arrangement_version;
  U64 docking_restore_version;

  // rjf: bind change
  Arena *bind_change_arena;
  B32 bind_change_active;
  // The keys being changed, or none for a new shortcut.
  CFG_Binding bind_change_binding;
  String8 bind_change_cmd_name;
};

////////////////////////////////
//~ rjf: Globals

read_only global RD_VocabInfo rd_nil_vocab_info = {0};

WH_VIEW_UI_FUNCTION_DEF(null);
read_only global RD_ViewRegistration rd_nil_view_registration = {0};
read_only global WH_Renderer wh_nil_renderer =
{
  {0},
  WH_VIEW_UI_FUNCTION_NAME(null),
  0, 0, 0,
  &rd_nil_view_registration,
};

read_only global RD_ViewState rd_nil_view_state =
{
  &rd_nil_view_state,
  &rd_nil_view_state,
};

read_only global RD_WindowState rd_nil_window_state =
{
  &rd_nil_window_state,
  &rd_nil_window_state,
  &rd_nil_window_state,
  &rd_nil_window_state,
};

global RD_State *rd_state = 0;

////////////////////////////////
//~ rjf: Workspace Runtime Types

typedef struct UIShell_WorkspaceMount UIShell_WorkspaceMount;
struct UIShell_WorkspaceMount
{
  // The workspace (or the window, for its own panels or its sidebar).
  CFG_Node *owner_cfg;
  CFG_Node *window_cfg;
  CFG_Node *workspace_cfg;
  // A copy of the owner's arrangement. Commands may edit and set it;
  // `panel_tree` stays as it was.
  RD_Arrangement *arrangement;
  // The renderer's view of `arrangement`, its panels addressed as `owner`'s.
  RD_PanelOwner owner;
  RD_PanelTree panel_tree;
  // Both show a boundary drag in flight, not the live arrangement
  // (rd_boundary_resize_show).
  B32 resizing;
  // The panels hidden for want of space, and which has the room of each in
  // `panel_tree` (uishell_follow_make_room). `arrangement` has the sizes saved.
  WheelhouseHeldRoom *held;
  U64 held_count;
  // Where its panels are laid out while a drag shows them somewhere else.
  // Empty: where they are shown.
  Rng2F32 laid_out;
};

typedef struct UIShell_MaterializedWorkspace UIShell_MaterializedWorkspace;
struct UIShell_MaterializedWorkspace
{
  UIShell_MaterializedWorkspace *next;
  UIShell_MaterializedWorkspace *prev;
  CFG_ID id;
  UIShell_WorkspaceId workspace_id;
  String8 display_name;
  UIShell_WorkspaceMount mount;
};

typedef struct UIShell_MaterializedWorkspaceInventory UIShell_MaterializedWorkspaceInventory;
struct UIShell_MaterializedWorkspaceInventory
{
  UIShell_MaterializedWorkspace *first;
  UIShell_MaterializedWorkspace *last;
  UIShell_MaterializedWorkspace *selected;
  U64 count;
};

typedef struct UIShell_ControlledSplit UIShell_ControlledSplit;
struct UIShell_ControlledSplit
{
  CFG_Node *owner_cfg;
  UIShell_MaterializedWorkspaceInventory inventory;
};

////////////////////////////////
//~ rjf: Registers Type Functions

internal void uishell_regs_copy_contents(Arena *arena, UIShell_Regs *dst, UIShell_Regs *src);

////////////////////////////////
//~ rjf: Commands Type Functions

internal void uishell_cmd_list_push_new(Arena *arena, UIShell_CmdList *cmds, String8 name, UIShell_Regs *regs);

////////////////////////////////
//~ Renderer Functions

internal void rd_dock_restore_layouts(void);

// The Renderer for View kind `name`, or &wh_nil_renderer.
internal WH_Renderer *wh_renderer_from_name(String8 name);
// The first Renderer showing any of `content`, or &wh_nil_renderer.
internal WH_Renderer *wh_renderer_from_content(WH_ContentKinds content);
internal WH_Handler *wh_handler_from_url(String8 url);
// A conversation's contract JSON Lines (wheelhouse#548): `*.events.jsonl`.
#define WH_CONVERSATION_MEDIA_TYPE "application/vnd.wheelhouse.conversation+jsonl"
// An agent thread's state documents (#700), as the conversation contract names them.
#define WH_CHECKLIST_MEDIA_TYPE "application/vnd.flotilla.checklist+json"
#define WH_TASKS_MEDIA_TYPE "application/vnd.flotilla.tasks+json"
internal String8 wh_media_type_from_path(String8 path);
internal WH_Handler *wh_handler_from_media_type(WH_ContentKinds content, String8 media_type);
internal String8 wh_url_from_address(Arena *arena, String8 address);
internal String8 wh_path_from_file_url(Arena *arena, String8 url);
internal String8List wh_handler_arguments(Arena *arena, WH_Handler *handler, String8 (*values)[2], U64 count);
internal WH_Renderer *wh_renderer_from_index(U64 idx);
// The Visualizer for `name`, or
// &wh_nil_renderer; always nil in headless tests.
internal WH_Renderer *wh_visualizer_from_name(String8 name);
internal B32 wh_renderer_has_trait(WH_Renderer *renderer, RD_ViewTraits traits);

// The context for building `view` in `rect` this frame, with `state` its
// Renderer's state (sized by the caller from the registry).
internal WH_ViewContext wh_view_context_from_view(Arena *arena, RD_ViewAddress view, WH_Renderer *renderer, void *state, Rng2F32 rect);
// Builds `view` with `renderer` through its Slot Host, without rd_view_ui's
// container and query bar: for diagnostics that drive one Renderer.
internal void wh_view_ui_direct(WH_Renderer *renderer, RD_ViewAddress view, Rng2F32 rect);
// Draws a View through its Slot Host: its Renderer, or the placeholder of a
// Slot still waiting for content (shell_core.c, "Slot Host").
internal void wh_slot_host_ui(WH_Renderer *renderer, WH_ViewContext *ctx, RD_ViewState *vs);
// The ctx's state, checked to be a `size`-byte state: wh_view_state(ctx, T).
internal void *wh_view_state_checked(WH_ViewContext *ctx, U64 size);
#define wh_view_state(ctx, T) ((T *)wh_view_state_checked((ctx), sizeof(T)))
// Presentation settings: the View's own, else its Renderer's default.
internal String8 wh_view_setting(WH_ViewContext *ctx, String8 name);
internal B32 wh_view_setting_b32(WH_ViewContext *ctx, String8 name);
internal U64 wh_view_setting_u64(WH_ViewContext *ctx, String8 name);

////////////////////////////////
//~ rjf: Global Cross-Window UI Interaction State Functions

internal B32 rd_drag_is_active(void);
internal void rd_drag_refuse(String8 reason);
internal String8 rd_drag_refusal(void);
internal String8 rd_drag_refusal_text(Arena *arena);
internal Vec4F32 rd_drag_refusal_color(void);
internal void rd_drag_refusal_badge_ui(Rng2F32 anchor);
internal UI_Key rd_panel_catchall_drop_site_key(RD_PanelAddress panel);
internal void rd_panel_drag_drop(RD_PanelAddress destination, Dir2 direction, RD_ViewAddress previous_tab);
// A borderless button of size w x h that hovers as a circle of diameter d,
// centred in it.
#define RD_RoundButtonStyle(w, h, d) UI_TagF("implicit") UI_CornerRadius((d)*0.5f) \
  UI_VisualMarginX(Max(0.f, ((w)-(d))*0.5f)) UI_VisualMarginY(Max(0.f, ((h)-(d))*0.5f))
// Title-bar chrome buttons, w x h: borderless, hovering as a circle.
#define RD_TitleBarButtonStyle(w, h) RD_RoundButtonStyle((w), (h), Min((w), (h)) - ui_top_font_size()*0.8f)
internal Vec4F32 rd_accent_color(void);
internal Vec4F32 rd_drop_accent(F32 alpha);
internal void rd_boundary_highlight(UI_Signal sig, Axis2 split_axis, Rng2F32 hit_rect);
internal F32 rd_hover_alpha(Vec4F32 hover, Vec4F32 under, F32 step);
// How far hover moves the visible (sRGB) brightness of what's under it.
#define RD_HoverBrightnessStep 0.06f
internal B32 uishell_dispatch_tab_command(String8 name);
internal B32 uishell_dispatch_panel_command(String8 name);
internal void rd_drag_begin(UIShell_ContextRegSlot slot);
internal B32 rd_drag_drop(void);
internal void rd_drag_kill(void);

internal void rd_set_hover_regs(UIShell_ContextRegSlot slot);

////////////////////////////////
//~ rjf: Config Functions

internal B32 rd_cfg_is_project_filtered(CFG_Node *cfg);
internal B32 rd_view_is_project_filtered(RD_ViewAddress view);
// The visibility rule docking gives the arrangement (RD_ArrangementTabRule):
// a tab is shown unless its View is filtered out of the current project.
internal B32 rd_tab_is_shown(RD_ViewAddress view);

internal Vec4F32 rd_hsva_from_cfg(CFG_Node *cfg);
internal Vec4F32 rd_color_from_cfg(CFG_Node *cfg);

internal B32 rd_disabled_from_cfg(CFG_Node *cfg);
internal RD_Location rd_location_from_cfg(CFG_Node *cfg);
internal String8 rd_name_from_cfg(CFG_Node *cfg);
internal String8 rd_label_from_cfg(CFG_Node *cfg);
internal String8 rd_expr_from_cfg(CFG_Node *cfg);
internal String8 rd_path_from_cfg(CFG_Node *cfg);

internal String8 rd_setting_from_name(String8 name);
internal B32 rd_setting_b32_from_name(String8 name);
internal WheelhouseText rd_setting_text(String8 string);
internal WheelhouseSettingQuery rd_setting_query_from_cfg(String8 name, CFG_Node *cfg);
internal WheelhouseSettingValue rd_setting_read(WheelhouseSettingQuery *query, U32 want);
internal RD_GlassLevel rd_glass_level(UI_Theme *theme);
internal CFG_Node *rd_user_cfg(void);
internal String8 rd_device_setting(CFG_Node *user, String8 name);
internal void rd_device_setting_write(CFG_Node *user, String8 name, String8 value);
internal void rd_user_setting_differs(CFG_Node *user, String8 name, B32 differs);
internal String8 rd_user_setting(String8 name);
internal B32 rd_user_setting_b32(String8 name);
internal void rd_shortcut_change(String8 command, CFG_Binding was, CFG_Binding now);
internal void rd_key_map_refresh(void);
internal U64 rd_setting_u64_from_name(String8 name);
internal F32 rd_setting_f32_from_name(String8 name);

internal RD_TweakNode *rd_tweak_node_from_name(String8 name, F32 default_value, String8 file);
internal RD_TweakNode *rd_tweak_node_lookup(String8 name);
internal F32 rd_tweak_f32_value(String8 name, F32 default_value, String8 file);
internal F32 rd_tweak_f32_range_value(String8 name, F32 default_value, F32 range_min, F32 range_max, String8 file);
internal B32 rd_tweak_write_default_to_source(RD_TweakNode *tweak, F32 value);
#define rd_tweak_f32(name, default_value) rd_tweak_f32_value(str8_lit(name), (default_value), str8_lit(__FILE__))
#define rd_tweak_f32_range(name, default_value, range_min, range_max) rd_tweak_f32_range_value(str8_lit(name), (default_value), (range_min), (range_max), str8_lit(__FILE__))

internal CFG_Node *rd_immediate_cfg_from_key(String8 string);
internal CFG_Node *rd_immediate_cfg_from_keyf(char *fmt, ...);
internal void rd_immediate_cfg_mark_hot(CFG_Node *immediate);

////////////////////////////////
//~ View Sources (docs/design/view-sources.md)

typedef struct RD_Source RD_Source;
struct RD_Source
{
  // WHEELHOUSE_SOURCE_*
  U32 kind;
  // The path of a file or folder, or the name of a query.
  String8 name;
};
internal RD_Source rd_source_from_expr(Arena *arena, String8 expr);
internal String8 rd_file_path_from_expr(Arena *arena, String8 expr);
internal String8 rd_expr_from_file_path(Arena *arena, String8 path);
// The content of a source's `range`; the output log's is always all of it.
internal C_Key rd_key_from_source_range(RD_Source source, Rng1U64 range);

////////////////////////////////
//~ rjf: View Functions

//- View Addresses (shell_arrangement.h). A View's config node, which holds
// its logical settings, is kept in its owner's namespace: a workspace's (or
// a window's own panels') `views`, a window's `window_views`.
#define RD_VIEW_PRESENTATION_ROOT str8_lit("view_presentation")
// `view`'s address: a View of an owner's namespace, or of an immediate
// tree; nil for any other node, and for a View without a key.
internal RD_ViewAddress rd_view_address_from_cfg(CFG_Node *view);
// The node of the View at `view`, or nil.
internal CFG_Node *rd_cfg_from_view(RD_ViewAddress view);
// The key saved on a View node, and its instance; empty when it has none.
internal String8 rd_view_key_from_cfg(CFG_Node *view, RD_ViewInstance *instance_out);
// Which owner's namespace `view` is in, and the node that keeps it (its
// workspace, or a window). Null outside one.
internal RD_ViewOwnerKind rd_view_owner_kind_from_cfg(CFG_Node *view, CFG_Node **host_out);
// The Views of `host`'s namespace for `owner`.
internal CFG_NodePtrList rd_view_namespace_views(Arena *arena, CFG_Node *host, RD_ViewOwnerKind owner);
// The highest n of a "u:<n>" key among `host`'s Views of `owner` and the
// Presentation State it keeps for them; 0 for none.
internal U64 rd_view_user_number_max(CFG_Node *host, RD_ViewOwnerKind owner);
// A new View of kind `kind` showing `expr`, in the namespace of the Views
// `owner`'s panels have, with the next free "u:<n>" key there. It is in no
// panel until an arrangement takes it.
internal CFG_Node *rd_view_alloc(RD_PanelOwner owner, String8 kind, String8 expr);
// The View owner, and the node keeping its namespace, that a View in
// `owner`'s panels belongs to (a section in a window's is the Dashboard's).
internal RD_ViewOwnerKind rd_view_owner_kind_from_panel_owner(RD_PanelOwner owner, CFG_Node *view, CFG_Node **host_out);
// The seed of every UI key of `view`'s boxes and animations.
internal UI_Key rd_view_ui_key(RD_ViewAddress view);
//- View Presentation State: a View's settings that aren't logical, kept by
// its address in its owner's host (shell_core.c, "View Presentation State").
internal B32 rd_view_setting_is_logical(String8 name);
// The record of `view`'s Presentation State, or nil; one made if it has none.
internal CFG_Node *rd_view_presentation_from_view(RD_ViewAddress view);
internal CFG_Node *rd_view_presentation_alloc(RD_ViewAddress view);
// The View at `from` is now at `to`: its Presentation State goes with it.
internal void rd_view_presentation_readdress(RD_ViewAddress from, RD_ViewAddress to);
internal void rd_view_presentation_release(RD_ViewAddress view);
// Drops `host`'s (a window's, or an open workspace's) Presentation State
// records whose View or panel is nowhere, before they are saved.
internal void rd_presentation_sweep(CFG_Node *host);
// `view`'s own setting `name` (its Presentation State's, then its node's),
// else its Renderer's default.
internal String8 rd_view_setting_from_view(RD_ViewAddress view, String8 name);
internal B32 rd_view_setting_b32_from_view(RD_ViewAddress view, String8 name);
internal U64 rd_view_setting_u64_from_view(RD_ViewAddress view, String8 name);
internal F32 rd_view_setting_f32_from_view(RD_ViewAddress view, String8 name);
internal String8 rd_view_label_from_cfg(CFG_Node *view);
// Sets `view`'s setting `name` where it lives: a logical one on its node,
// any other in its Presentation State (a transient View's on its node).
internal void rd_view_setting_set(RD_ViewAddress view, String8 name, String8 value);
internal void rd_view_setting_clear(RD_ViewAddress view, String8 name);
// A config node's setting as the settings editor reads and writes it: a
// View's presentation settings are its Presentation State's.
internal CFG_Node *rd_cfg_setting_child(CFG_Node *cfg, String8 name);
internal CFG_Node *rd_cfg_setting_home(CFG_Node *cfg, String8 name);
internal B32 rd_cfg_setting_write(CFG_Node *cfg, String8 name, String8 value);
internal B32 rd_cfg_setting_change(CFG_Node *cfg, String8 name, U32 change, String8 value);
internal String8 rd_setting_key(CFG_Node *cfg, String8 name);
internal String8 rd_setting_held(String8 key);
internal B32 rd_setting_change(String8 key, U32 change, String8 value);
internal B32 rd_setting_choose_saved_theme(String8 name);
internal WheelhouseText rd_setting_held_text(void *host, WheelhouseText key);
// The nil state if nothing has asked for the View's yet: this makes none.
internal RD_ViewState *rd_view_state_from_view__existing(RD_ViewAddress view);
internal RD_ViewState *rd_view_state_from_view(RD_ViewAddress view);
internal void rd_view_fit_height(RD_ViewAddress view, F32 height);
// `vs`'s Renderer state, `size` bytes, allocated on first use and checked
// against the size it was allocated with.
internal void *rd_view_user_data(RD_ViewState *vs, U64 size);
// Whether a View node is somewhere its state lives: in the config tree, and
// not in a Kept Workspace.
internal B32 rd_view_node_is_live(CFG_Node *view);
internal void rd_view_state_release(RD_ViewState *vs);
// Releases the states of Views that have left a live place. Run once a frame, before Views build.
internal void rd_view_states_release_unowned(void);
// Keeps the states of the View at `from` under `to`.
internal void rd_view_states_rekey(RD_ViewAddress from, RD_ViewAddress to);
// The View at `from` is now at `to` (a move into another owner, a key the
// workspace store gave it, a keep-previous rebind): what is keyed by its
// address follows it.
internal void rd_view_readdress(RD_ViewAddress from, RD_ViewAddress to);
// Releases `view`'s states: another View is taking its address.
internal void rd_view_states_release_view(RD_ViewAddress view);
internal UI_Key rd_view_surface_key(RD_ViewAddress view);
internal B32 rd_view_drag_preview_is_live(CFG_Node *view);
internal void rd_view_ui(Rng2F32 rect);
internal void rd_drag_view_floater_ui(RD_WindowState *ws, RD_ViewAddress view);

////////////////////////////////
//~ rjf: View Building API

//- rjf: view info extraction
internal Arena *rd_view_arena(void);
internal UI_ScrollPt2 rd_view_scroll_pos(void);
internal String8 rd_view_query_cmd(void);
internal String8 rd_view_query_input(void);
internal String8 rd_view_setting_from_name(String8 string);
internal B32 rd_setting_b32_from_string(String8 string);
internal U64 rd_setting_u64_from_string(String8 string);
internal B32 rd_view_setting_b32_from_name(String8 string);
internal U64 rd_view_setting_u64_from_name(String8 string);

// What `ctx`'s View shows.
internal RD_Source wh_view_source(Arena *arena, WH_ViewContext *ctx);

//- rjf: pushing/attaching view resources
internal void *rd_view_state_by_size(U64 size);
#define rd_view_state(T) (T *)rd_view_state_by_size(sizeof(T))
internal Arena *rd_push_view_arena(void);

//- rjf: storing view-attached state
internal void rd_store_view_expr_string(String8 string);
internal void rd_store_view_loading_info(B32 is_loading, U64 progress_u64, U64 progress_u64_target);
internal void rd_store_view_scroll_pos(UI_ScrollPt2 pos);
internal void rd_store_view_param(String8 key, String8 value);
internal void rd_store_view_paramf(String8 key, char *fmt, ...);
#define rd_store_view_param_f32(key, f32) rd_store_view_paramf((key), "%ff", (f32))
#define rd_store_view_param_s64(key, s64) rd_store_view_paramf((key), "%I64d", (s64))
#define rd_store_view_param_u64(key, u64) rd_store_view_paramf((key), "0x%I64x", (u64))

////////////////////////////////
//~ rjf: Window Functions

internal String8 rd_push_window_title(Arena *arena);
internal CFG_Node *rd_window_from_cfg(CFG_Node *cfg);
internal RD_WindowState *rd_window_state_from_cfg__existing(CFG_Node *cfg);
// The menu bar or the tool strip has the keys, not a panel.
internal B32 rd_window_chrome_has_keys(RD_WindowState *ws);
internal RD_WindowState *rd_window_state_from_cfg(CFG_Node *cfg);
internal RD_SurfaceCacheNode *rd_window_surface_node_from_key(RD_WindowState *ws, U64 key, Vec2S32 size);
internal RD_SurfaceCacheNode *rd_window_surface_node_lookup(RD_WindowState *ws, U64 key);
internal U64 rd_workspace_preview_surface_key(U64 workspace_id);
internal RD_WorkspaceSurfaceEntry *rd_workspace_surface_entry_from_box_key(RD_WindowState *ws, U64 box_key);
internal B32 rd_workspace_surface_admitted(RD_WindowState *ws, RD_WorkspaceSurfaceEntry *entry);
internal void rd_workspace_preview_demand_push(RD_WindowState *ws, U64 workspace_id, F32 width_pt);
internal void rd_workspace_surface_contribute_version(U64 version);
internal void rd_workspace_surface_mark_unversioned_view(void);
internal F32 rd_workspace_preview_demand_width(RD_WindowState *ws, U64 workspace_id);
internal void rd_window_surface_cache_evict(RD_WindowState *ws);
internal RD_WindowState *rd_window_state_from_os_handle(WM_Window os);
internal Vec2F32 uishell_pointer_from_window(RD_WindowState *ws);
internal CFG_Node *uishell_workspace_cfg_from_cfg(CFG_Node *cfg);

//- Panel addresses (shell_arrangement.h)
// The owner of `host`'s arrangement of `kind`: a window hosts its sidebar; a
// workspace's panels, or a window's own, are a Workspace's.
internal RD_PanelOwner rd_panel_owner_from_host(RD_PanelOwnerKind kind, CFG_Node *host);
internal RD_PanelOwner rd_dock_owner_from_view(RD_ViewAddress host);
internal RD_ViewAddress rd_dock_host_from_owner_id(RD_PanelOwner owner);
internal B32 rd_dock_return(RD_ViewAddress view);
internal B32 rd_dock_hosted_by(RD_PanelOwner owner, RD_ViewAddress view);
internal B32 rd_view_has_dock(RD_ViewAddress view);
internal RD_ViewAddress rd_view_dock_host(RD_ViewAddress view);
internal RD_ViewAddress rd_tab_duplicate(RD_ViewAddress tab);
internal B32 rd_view_dock_collapsed(RD_ViewAddress host);
internal void rd_view_dock_set_collapsed(RD_ViewAddress host, B32 collapsed);
internal String8List rd_view_facets(Arena *arena, RD_ViewAddress host);
internal B32 rd_view_dock_fits(RD_ViewAddress host, F32 width);
internal F32 rd_view_dock_share(RD_ViewAddress host);
internal void rd_view_dock_seam_drag(RD_ViewAddress host, F32 width);
internal F32 rd_view_dock_width(RD_ViewAddress host, F32 width, F32 share);
internal void rd_view_dock_ui(RD_ViewAddress host, Rng2F32 laid_out, Rng2F32 shown);
internal void rd_panel_menu_items(RD_PanelNode *panel, U64 panel_count, RD_ViewAddress view, B32 has_strip, UI_Key anchor);
internal U64 rd_panel_leaf_count(RD_PanelTree *tree);
internal void rd_view_dock_edge_drop_ui(RD_ViewAddress host, Rng2F32 rect);
internal B32 uishell_route_command_activation(Arena *arena, RD_WindowState *ws, WM_Event *event, B32 terminal, B32 allow_text);
internal void rd_arrangements_set(RD_Arrangement **arrangements, U64 count);
// The owner's host: a window or a workspace node.
internal CFG_Node *rd_cfg_from_panel_owner(RD_PanelOwner owner);
// Whether `panel` is a panel of its owner's live arrangement.
internal B32 rd_panel_exists(RD_PanelAddress panel);
//- Live arrangements (shell_core.c): each owner's arrangement, as the
// renderer shows it and the core is sent it.
// A copy of `owner`'s live arrangement, to edit and set; an empty one of its
// own when it has none.
internal RD_Arrangement *rd_arrangement_from_panel_owner(Arena *arena, RD_PanelOwner owner);
// `owner`'s live arrangement itself, to read and not keep: setting any
// arrangement may replace it. A nil one when it has none.
internal RD_Arrangement *rd_arrangement_live(RD_PanelOwner owner);
// The version `owner`'s live arrangement was last set at; 0 for none.
internal U64 rd_arrangement_version(RD_PanelOwner owner);
// Makes `arrangement` its owner's live arrangement. A View one of its tabs
// brings from another owner moves into this owner's namespace, keeping
// what is keyed by its address under the address the move gives it (and a
// tab of it, anywhere, follows); the Views of tabs it removed go, but those
// an arrangement has; a lifted panel takes its Presentation State along,
// and a panel it no longer has loses its own. An emptied Floating Panel
// goes, and those after it in its host move up. Setting what it has
// already changes nothing.
internal void rd_arrangement_set(RD_Arrangement *arrangement);
// Arrangement intents (#516): the one way a command or gesture changes an
// arrangement. The core applies the intent (arrangement::Intent, by its
// WHEELHOUSE_INTENT_* kind) to a copy of its owner's live arrangement, by the
// shell's rule for which tabs count (rd_tab_is_shown), and the result is set.
// A drop whose View is in another owner's arrangement (the sidebar's) edits
// that one too, in the same intent. Until the stores take intents (#441,
// step 4) they apply here, to the live copies.
typedef struct RD_ArrangementIntentResult RD_ArrangementIntentResult;
struct RD_ArrangementIntentResult
{
  B32 applied;
  // The panel made or landed in, the panel a drop left (in the intent's
  // arrangement), and the leaf that takes focus after a close.
  RD_PanelID panel;
  RD_PanelID source;
  RD_PanelID heir;
  // A moved View's address after the intent (a drop or move into another
  // owner can change it); otherwise the intent's View as it was.
  RD_ViewAddress moved;
};
// An intent of `kind` on `owner`'s arrangement, its other fields empty.
internal WheelhouseArrangementIntent rd_arrangement_intent(U32 kind, RD_PanelOwner owner);
internal void rd_arrangement_intent_tab(WheelhouseArrangementIntent *intent, RD_ViewAddress tab);
internal void rd_arrangement_intent_after(WheelhouseArrangementIntent *intent, RD_ViewAddress after);
internal RD_ArrangementIntentResult rd_arrangement_apply_intent(WheelhouseArrangementIntent intent);
// Gives `panel` of its owner's live arrangement `weight` without setting it:
// this device's size for it, which commits leave out, as the sidebar's sizes
// from content are.
internal void rd_arrangement_present_weight(RD_PanelAddress panel, F32 weight);
internal void rd_column_sized_set(RD_PanelAddress column, B32 on);
internal B32 rd_column_sized(RD_PanelAddress column);
internal void rd_columns_fit(RD_PanelOwner owner);
// The live arrangements of owners that have gone go too.
internal void rd_arrangements_release_unowned(void);
// The View of `view`, released, with its Presentation State unless another
// View there has its address.
internal void rd_view_release(CFG_Node *view);
// Gives `view` the key (`slot`) `key`: what is keyed by its address, and
// every tab of it, follows it to its new address.
internal void rd_view_rekey(CFG_Node *view, String8 key);
// The namespace `host` keeps its Views of `owner` in, made if it has none.
internal CFG_Node *rd_view_namespace(CFG_Node *host, RD_ViewOwnerKind owner);
// Gives `view` a free "u:<n>" key of its namespace when it has none or,
// with `unique`, when another View there has its key. Returns whether it did.
internal B32 rd_view_key_assign(CFG_Node *view, B32 unique);
internal RD_DockHost rd_dock_host_from_owner(RD_PanelOwner owner, F32 width);
internal void rd_dock_restore_window(CFG_Node *window);
//- Fixtures (shell_core.c): arrangements diagnostics and tests build.
internal RD_PanelOwner rd_fixture_owner(CFG_Node *host);
internal RD_PanelAddress rd_fixture_leaf(RD_PanelOwner owner);
internal CFG_Node *rd_fixture_view(RD_PanelAddress panel, String8 kind, String8 expr, B32 select);
internal RD_PanelAddress rd_fixture_split(RD_PanelAddress panel, Dir2 dir);
internal U64 rd_fixture_count(RD_PanelOwner owner, String8 kind);
internal CFG_Node *rd_fixture_find(RD_PanelOwner owner, String8 kind);
internal void rd_fixture_remove(CFG_Node *view);
internal void rd_fixture_select(CFG_Node *view, B32 on);
internal void rd_fixture_remove_panel(RD_PanelAddress panel);
// A fixture of its own for `owner`: its arrangement, Views and Presentation
// State set aside (rd_fixture_isolate) and put back (rd_fixture_restore).
typedef struct RD_FixtureSaved RD_FixtureSaved;
struct RD_FixtureSaved
{
  RD_Arrangement *layout;
  CFG_Node *host;
  CFG_Node *views;
  CFG_Node *panel_presentation;
  CFG_Node *view_presentation;
};
internal RD_FixtureSaved rd_fixture_isolate(Arena *arena, RD_PanelOwner owner);
internal void rd_fixture_restore(RD_FixtureSaved saved);
internal U32 rd_dock_instances(CFG_ID controlled_split, RD_ViewRegistration *registration);
// A panel's Presentation State (shell_core.c, "Panel Presentation State"):
// its record, which a panel without any has none of; a flag of it, such as
// `section_collapsed`, or a value, such as `tab_edge`, which setting makes a
// record for; and the focus mark, which one panel of its arrangement has.
#define RD_PANEL_PRESENTATION_ROOT str8_lit("panel_presentation")
internal CFG_Node *rd_panel_presentation_from_panel(RD_PanelAddress panel);
internal B32 rd_panel_flag(RD_PanelAddress panel, String8 name);
internal void rd_panel_flag_set(RD_PanelAddress panel, String8 name, B32 on);
internal String8 rd_panel_value(RD_PanelAddress panel, String8 name);
internal void rd_panel_value_set(RD_PanelAddress panel, String8 name, String8 value);
internal void rd_panel_presentation_migrate(CFG_Node *record);
// A panel's tab edge, and a side strip's width in ems (0: the default).
internal void rd_panel_tab_edge_set(RD_PanelAddress panel, RD_TabEdge edge);
internal void rd_panel_tab_strip_set(RD_PanelAddress panel, F32 em);
internal void rd_panel_focus_mark(RD_PanelAddress panel);
internal RD_PanelPresentation rd_panel_presentation(RD_PanelAddress panel);
// The panel that has View `cfg`, or `view`, as a tab.
internal RD_PanelAddress rd_panel_from_cfg(CFG_Node *cfg);
internal RD_PanelAddress rd_panel_from_view(RD_ViewAddress view);
// Whether `view` is its panel's Selected View. (A transient View's tree
// marks its own `selected`.)
internal B32 rd_view_is_selected(RD_ViewAddress view);
// The seed of every UI key of `panel`'s boxes and animations.
internal UI_Key rd_panel_ui_key(RD_PanelAddress panel);
internal UI_Key rd_panel_menu_key(RD_PanelAddress panel);
internal RD_DockHost rd_dock_host_from_panel(RD_PanelAddress panel, F32 width);
internal RD_DockView rd_dock_view_from_address(RD_ViewAddress view);

// A workspace's panels (a workspace node, or a window for its own), or the
// sidebar's, as a window mounts them.
internal UIShell_WorkspaceMount uishell_workspace_mount_from_owner_cfg(Arena *arena, CFG_Node *window, CFG_Node *owner);
internal UIShell_WorkspaceMount uishell_workspace_mount_from_sidebar(Arena *arena, CFG_Node *window);
internal UIShell_WorkspaceMount uishell_workspace_mount_from_panel_owner(Arena *arena, RD_PanelOwner owner);
internal UIShell_WorkspaceMount uishell_workspace_mount_from_dock(Arena *arena, RD_PanelOwner owner);
internal void rd_drop_preview(Rng2F32 target);
internal void rd_panel_drag_drop(RD_PanelAddress destination, Dir2 direction, RD_ViewAddress previous_tab);
internal B32 rd_panel_drag_target(RD_ViewAddress view, RD_PanelAddress destination, F32 width);
internal void rd_panel_area_ui(Temp scratch, Rng2F32 content_rect, Rng2F32 window_rect, RD_WindowState *ws, UIShell_WorkspaceMount *mount, B32 window_is_focused, B32 query_is_open, F32 tab_strip_inset_left, F32 tab_strip_inset_right, B32 tabs_in_title_bar);
internal UIShell_WorkspaceMount uishell_workspace_mount_from_window(Arena *arena, CFG_Node *window);
internal UIShell_WorkspaceMount uishell_workspace_mount_from_cfg(Arena *arena, CFG_Node *cfg);
internal UIShell_WorkspaceMount uishell_workspace_mount_from_current_regs(Arena *arena);
internal UIShell_ControlledSplit uishell_root_controlled_split_from_window(Arena *arena, CFG_Node *window);
// An image's capture walk (uishell_capture.c). Previews walked in place,
// one inside another, at most this deep.
#define UISHELL_CAPTURE_NEST 4
internal B32 uishell_capture_renders(RD_WindowState *ws, U64 workspace);
internal UI_Box *uishell_capture_begin(RD_WindowState *ws, Vec4F32 background);
internal void uishell_capture_forget(UI_State *ui);
internal void uishell_capture_end(void);
internal B32 uishell_capture_blanks(UI_Box *box, U64 depth);
internal B32 uishell_capture_skips(RD_WindowState *ws, UI_Box *box, UI_Box *walk_root);
internal void uishell_capture_placeholder(UI_Box *box);
internal Rng2F32 uishell_capture_map(Rng2F32 rect);
internal UI_Box *uishell_capture_nest_begin(RD_WindowState *ws, UI_Box *box, U64 depth);
internal void uishell_capture_nest_end(void);
internal void rd_window_save_presentation(RD_WindowState *ws);
internal void rd_window_restore_presentation(RD_WindowState *ws);
internal void rd_save_presentation(void);
internal B32 rd_autosave(void);
internal void rd_autosave_when_due(B32 built, U64 now_us);
internal void uishell_sidebar_reset_regions(CFG_Node *owner);
internal B32 uishell_controlled_split_workspace_can_close(UIShell_ControlledSplit *split, UIShell_MaterializedWorkspace *workspace);
internal B32 uishell_workspace_cfg_has_subject(CFG_Node *workspace);
internal String8 uishell_workspace_cfg_subject_provider(CFG_Node *workspace);
internal UIShell_WorkspaceMount *uishell_controlled_split_selected_mount(UIShell_ControlledSplit *split);
internal Rng2F32 uishell_controlled_split_control_rect(UIShell_ControlledSplit *split, Rng2F32 rect);
internal Rng2F32 uishell_controlled_split_workspace_rect(UIShell_ControlledSplit *split, Rng2F32 rect);
internal void rd_window_frame(void);
// Each build while it has the window's keys, by whatever the system's text
// input writes in; and by it before it goes.
internal void rd_claim_text_input(WM_TextInput *input);
internal void rd_forget_text_input(void *user);

////////////////////////////////
//~ Completion

// Shows, under `field` from the next frame on, what `sources` lists for
// `query`. Call it each frame it should stay.
internal void rd_set_completion(UI_Key field, String8 sources, String8 query);

////////////////////////////////
//~ rjf: Colors, Fonts, Config

//- rjf: colors
// Colors laid over a theme's: the tags a color is for, and 0xrrggbbaa.
typedef struct RD_ThemeColor RD_ThemeColor;
struct RD_ThemeColor
{
  String8 tags;
  U32 rgba;
};

typedef struct RD_ThemeColorArray RD_ThemeColorArray;
struct RD_ThemeColorArray
{
  RD_ThemeColor *v;
  U64 count;
};

internal B32 rd_theme_color_from_cfg(CFG_Node *cfg, RD_ThemeColor *color_out);
internal RD_ThemeColorArray rd_theme_colors_from_user_project(Arena *arena);
internal String8 rd_window_theme_name_from_settings(void);
internal UI_Theme *rd_theme_from_name_and_colors(String8 name, RD_ThemeColorArray colors, B32 instead);
internal UI_Theme *rd_workspace_theme_from_cfg(CFG_Node *workspace_cfg, RD_ThemeColorArray colors, UI_Theme *fallback_theme);
internal Vec4F32 rd_rgba_from_code_color_slot(RD_CodeColorSlot slot);
internal RD_CodeColorSlot rd_code_color_slot_from_txt_token_kind(TXT_TokenKind kind);

//- rjf: fonts
internal F32 rd_font_size(void);
internal FNT_Tag rd_font_from_slot(RD_FontSlot slot);
internal FNT_RasterFlags rd_raster_flags_from_slot(RD_FontSlot slot);

//~ rjf: Vocab Info Lookups

internal RD_VocabInfo *rd_vocab_info_from_code_name(String8 code_name);
internal RD_VocabInfo *rd_vocab_info_from_code_name_plural(String8 code_name_plural);
#define rd_display_from_code_name(code_name) (rd_vocab_info_from_code_name(code_name)->display_name)
#define rd_display_plural_from_code_name(code_name) (rd_vocab_info_from_code_name(code_name)->display_name_plural)
#define rd_icon_kind_from_code_name(code_name) (rd_vocab_info_from_code_name(code_name)->icon_kind)
#define rd_singular_from_code_name_plural(code_name_plural) (rd_vocab_info_from_code_name_plural(code_name_plural)->code_name)

////////////////////////////////
//~ rjf: Auto Watch Computation

internal String8Array rd_gather_auto_exprs(Arena *arena);

////////////////////////////////
//~ rjf: Continuous Frame Requests

// Asks for frames, enough for what changed to settle. The caller is kept, so
// the idle-frame diagnostic can say what woke a window that should be still.
internal void rd_request_frame_from(char *file, U32 line);
#define rd_request_frame() rd_request_frame_from(__FILE__, __LINE__)
internal UI_Key rd_workspace_surface_key(U64 workspace);
internal void rd_request_frame_at(U64 at_us);
internal void rd_request_idle_poll_at(U64 at_us);

////////////////////////////////
//~ rjf: Main State Accessors

//- rjf: per-frame arena
internal Arena *rd_frame_arena(void);

////////////////////////////////
//~ rjf: Registers

#define uishell_regs() (&rd_state->top_regs->v)
#define uishell_base_regs() (&rd_state->base_regs.v)
internal UIShell_Regs *uishell_push_regs_(UIShell_Regs *regs);
#define uishell_push_regs(...) uishell_push_regs_(&(UIShell_Regs){UISHELL_REGS_LIT_INIT_TOP __VA_ARGS__})
internal UIShell_Regs *uishell_pop_regs(void);
#define UIShell_RegsScope(...) DeferLoop(uishell_push_regs(__VA_ARGS__), uishell_pop_regs())
internal void uishell_regs_fill_slot_from_string(UIShell_ContextRegSlot slot, String8 query_expr, String8 string);

////////////////////////////////
//~ rjf: Commands

//- rjf: name -> info
internal void uishell_register_cmd_pack(UIShell_CmdPack *pack);
internal UIShell_AppCmdInfo uishell_app_cmd_info_from_string(String8 string);
internal UIShell_ContextRegSlot uishell_context_reg_slot_from_app_reg_slot(UIShell_AppRegSlot slot);

//- rjf: pushing
internal void uishell_push_stored_cmd(String8 name, UIShell_Regs *regs);
#define uishell_push_cmd_current(name) uishell_push_stored_cmd((name), &(UIShell_Regs){UISHELL_REGS_LIT_INIT_TOP})
// `"" name` only compiles for a string literal; str8_lit of a pointer would
// silently truncate the command name to sizeof(char *)-1 bytes.
#define uishell_cmd(name, ...) uishell_push_stored_cmd(str8_lit("" name), &(UIShell_Regs){UISHELL_REGS_LIT_INIT_TOP __VA_ARGS__})

//- rjf: iterating
internal B32 uishell_next_cmd(UIShell_Cmd **cmd);
internal B32 uishell_next_view_cmd(UIShell_Cmd **cmd);

//- rjf: app menus
internal RD_AppMenuSpecList rd_app_menu_specs(void);
internal void rd_app_menu_buttons(RD_AppMenuSpec *spec);
internal void rd_app_menu_spec_content(RD_AppMenuSpec *spec);
internal String8 rd_app_data_folder(Arena *arena);
// A new View of an immediate tree.
internal CFG_Node *rd_cfg_new_view_tab(CFG_Node *parent, String8 view, String8 expr, B32 selected);
// A new View in `arrangement`'s `panel`, after its last tab.
internal RD_ViewAddress rd_new_view_tab(RD_Arrangement *arrangement, RD_PanelID panel, String8 view, String8 expr);

////////////////////////////////
//~ rjf: Main Layer Top-Level Calls

internal void rd_init(CmdLine *cmdln);
// A frame in three steps, none of which waits or takes events from the
// system: what comes before its events (settling layouts, animating); whether
// to build it yet; and the build. rd_frame_due is called first with no batch,
// then with each batch of events the loop's wait gave. While it returns 0,
// `wait` says when to call it next. A live frame is only begun and built.
internal void rd_frame_begin(RD_Turn *turn);
internal B32 rd_frame_due(RD_Turn *turn, WM_EventList *batch, U64 now_us, WM_Wait *wait);
internal void rd_frame_build(RD_Turn *turn);

internal F32 rd_dock_target_width(Arena *arena, RD_PanelAddress destination, Dir2 dir, RD_ViewAddress view, B32 *unavailable);
internal F32 rd_panel_inset_px(F32 font_size);
// Whether the window shows the theme's ground behind its panels.
internal B32 rd_panels_on_ground(void);

internal B32 rd_dock_move_allowed(Arena *arena, char *operation, RD_ViewAddress view, RD_PanelAddress destination, Dir2 dir);

#endif // SHELL_CORE_H
