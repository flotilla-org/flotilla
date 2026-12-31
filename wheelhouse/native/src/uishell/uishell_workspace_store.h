// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Workspace arrangements and Slots, kept by the core (uishell_workspace_store.c).
#ifndef UISHELL_WORKSPACE_STORE_H
#define UISHELL_WORKSPACE_STORE_H

// A View's setting, by its key.
internal String8 uishell_store_setting(CFG_Node *node, String8 key);
internal void uishell_store_set_setting(CFG_Node *node, String8 key, String8 value);
internal void uishell_store_drop_setting(CFG_Node *node, String8 key);

// `window` as this device saves it in the Dashboard's presentation file: each
// workspace whose arrangement the core keeps loses its panel tree and keeps
// only what is this device's (uishell_workspace_store.c, "Device-local"),
// and its sidebar arrangement likewise (uishell_sidebar_store.c).
internal String8 uishell_workspace_store_window_text(Arena *arena, String8 root_path, CFG_Node *window);

// A Slot's View Spec (CONTEXT.md, "View Spec"), as Wheelhouse holds it.
// `content` is an WHEELHOUSE_SLOT_* value.
struct UIShell_ViewSpec
{
  U32 content;
  String8 provider, kind, id, facet;
  // The command line a terminal runs. A spec the core holds as argv keeps
  // it, and command is its line for this host's shell
  // (uishell_store_command_line); a View holds only the line.
  String8 command;
  String8 *argv;
  U64 argc;
  B32 has_cwd;
  String8 cwd, path, url, launcher, endpoint, presentation;
  // A Cleat endpoint's session (WHEELHOUSE_SLOT_CLEAT_BINDING): the Tender
  // publication of its daemon, the Binding's socket on this machine, and the
  // session (docs/design/remote-terminals.md). The transport, host, runtime
  // root and daemon are a view saved before Tender publications (#789); the
  // core opens those through a command.
  String8 cleat_scope, cleat_name, cleat_socket, cleat_session;
  String8 cleat_transport, cleat_host, cleat_runtime_root, cleat_daemon;
  // An agent thread (WHEELHOUSE_SLOT_AGENT_SESSION), watched at `endpoint`: a
  // socket on this machine, whose transport is empty, or a Tender publication
  // when `agent_transport` is "tender". A View saved over ssh, which nothing
  // reads any more, has "ssh" and `agent_host`.
  String8 agent_thread, agent_transport, agent_host;
  // A state document (#700): by key of the thread host Slot `relative_to`
  // shows (WHEELHOUSE_SLOT_HOST_DOCUMENT), or of the agent thread above
  // (WHEELHOUSE_SLOT_AGENT_DOCUMENT).
  // A workspace variable (WHEELHOUSE_SLOT_SELECTION) is named by
  // `relative_to` too, with the Facet it is shown as before others.
  String8 relative_to, document_key, prefer;
  // Markdown by value (WHEELHOUSE_SLOT_TEXT).
  String8 text;
};

// What a Renderer is told about `view`'s Slot: its address, its View Spec
// (zero for a placeholder, whose Slot keeps the spec it was made from),
// status, why its content isn't resolved (with WH_SlotStatus_Waiting or
// _Unverified) and Target Resolution. A View outside a workspace's
// arrangement is not a Slot, and gets only its resolution.
internal void uishell_store_view_slot(Arena *arena, CFG_Node *view, WH_SlotAddress *slot, UIShell_ViewSpec const **spec,
                                      WH_SlotStatus *status, WH_SlotWait *wait, WH_TargetResolution *resolution);

// What a View tells the user about its Slot (uishell_workspace_store.c,
// "Notices"): an update waiting for an answer, a previous instance kept, an
// update that failed, and the Workspace Overlay's flags. Each offers at most
// two actions.
typedef enum UIShell_SlotAction
{
  UIShell_SlotAction_None,
  UIShell_SlotAction_Update,           // apply an `ask` update
  UIShell_SlotAction_Decline,          // decline it
  UIShell_SlotAction_ReleasePrevious,  // close the previous instance kept
  UIShell_SlotAction_Retry,            // retry a failed update
  UIShell_SlotAction_Reattach,         // drop the user's edit: the provider's again
  UIShell_SlotAction_KeepMine,         // keep the user's edit against the provider's change
  UIShell_SlotAction_Remove,           // close the View; a provider's Slot is tombstoned
  UIShell_SlotAction_KeepLayout,       // keep the user's arrangement over the provider's change
  UIShell_SlotAction_FollowLayout,     // follow the provider's arrangement again
  UIShell_SlotAction_COUNT
}
UIShell_SlotAction;

typedef struct UIShell_SlotNotice UIShell_SlotNotice;
struct UIShell_SlotNotice
{
  // A word for the tab's title; empty for a notice that has none.
  String8 badge;
  String8 text;
  UIShell_SlotAction actions[2];
};

// Opens agent thread `thread`, at the endpoint state document View `from`
// watches, as a conversation beside the host of `from`'s View Dock
// (uishell_workspace_store.c, "Agent state documents").
internal void uishell_store_open_thread(CFG_Node *from, String8 thread);
internal void uishell_store_open_output(CFG_Node *from, String8 task);

internal U64 uishell_store_notices(Arena *arena, CFG_Node *view, UIShell_SlotNotice *out, U64 cap);
internal void uishell_store_act(CFG_Node *view, UIShell_SlotAction action);
// Shows another Facet of the entity `view`'s Slot shows (its `facets`
// setting lists them); the View keeps its address and its View Dock.
internal void uishell_store_switch_facet(CFG_Node *view, String8 facet);
// The first notice's word, for the tab's title; empty for none.
internal String8 uishell_slot_badge(Arena *arena, CFG_Node *view);
// Builds a one-line banner for `view`'s first notice at the top of `rect`,
// and returns what is left of `rect` for the View.
internal Rng2F32 uishell_slot_banner(CFG_Node *view, Rng2F32 rect);
// The height that banner takes; 0 without one.
internal F32 uishell_slot_banner_height(CFG_Node *view);

// A workspace's Workspace Layouts (uishell_workspace_store.c, "Workspace
// Layouts"), in its template's order: none when its subject's kind has no
// template. `current` and `fallback` (the default) index `names`, or are
// `count` for none.
typedef struct UIShell_WorkspaceLayouts UIShell_WorkspaceLayouts;
struct UIShell_WorkspaceLayouts
{
  String8 *names;
  // Each one's `glyph`, empty for none.
  String8 *glyphs;
  U64 count;
  U64 current;
  U64 fallback;
  // The user has rearranged the current layout.
  B32 owned;
  // The user has rearranged or resized it: resetting it does something.
  B32 adjusted;
};

internal UIShell_WorkspaceLayouts uishell_store_layouts(Arena *arena, CFG_Node *owner);
// Shows layout `name`, or (empty) the default.
internal void uishell_store_choose_layout(CFG_Node *owner, String8 name);
internal void uishell_store_reset_layout(CFG_Node *owner);
// The slots the layout leaves out, and showing one in `panel`.
internal String8Array uishell_store_unplaced(Arena *arena, CFG_Node *owner);
internal String8 uishell_store_slot_title(String8 key);
// `panel` 0 shows it where its layout's matchers would (its home panel).
internal void uishell_store_show_slot(CFG_Node *owner, RD_PanelID panel, String8 key);

// The tool strip's Views section (uishell_workspace_store.c, "Tool strip"):
// the workspace's slots in slot order, each with its View while placed.
typedef struct UIShell_StripView UIShell_StripView;
struct UIShell_StripView
{
  String8 key;
  String8 role;
  String8 presentation;
  CFG_Node *view;
};

typedef struct UIShell_StripViews UIShell_StripViews;
struct UIShell_StripViews
{
  UIShell_StripView *v;
  U64 count;
};

internal UIShell_StripViews uishell_store_strip_views(Arena *arena, CFG_Node *owner);
internal B32 uishell_store_strip_shown(CFG_Node *workspace);

// The tool strip's related workspaces and linked items: what the subject
// kind's `strip` lists, in order (docs/core/sidebar-design/tool-strip.md),
// each with the icon and status a chip of it presents, whether or not the
// sidebar shows one. Entities and text are copied into `arena`.
typedef struct UIShell_StripEntry UIShell_StripEntry;
struct UIShell_StripEntry
{
  WheelhouseEntity entity;
  // WHEELHOUSE_STRIP_*.
  U32 section;
  String8 icon;
  String8 status;
};

typedef struct UIShell_StripEntries UIShell_StripEntries;
struct UIShell_StripEntries
{
  UIShell_StripEntry *v;
  U64 count;
};

internal UIShell_StripEntries uishell_store_strip_entries(Arena *arena, CFG_Node *owner);
// The subject of workspace `owner`, copied into `arena`; zero for none.
internal WheelhouseEntity uishell_store_subject(Arena *arena, CFG_Node *owner);

// A workspace's label and theme are the core's name and mood: Workspace
// Settings' edits of them become intents.
internal B32 uishell_store_setting_write(CFG_Node *owner, String8 key, String8 value, B32 has_value);
internal B32 uishell_store_register(UIShell_SidebarState *state, CFG_Node *owner);
#define UISHELL_APP_SETTING_WRITE(cfg, key, value, set) uishell_store_setting_write((cfg), (key), (value), (set))

#endif // UISHELL_WORKSPACE_STORE_H
