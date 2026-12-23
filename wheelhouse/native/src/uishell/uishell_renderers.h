// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Wheelhouse's Renderers (CONTEXT.md, "Renderer"): one entry each. Adding a
// Renderer is one entry here and its UI function, `ui(WH_ViewContext *ctx)`
// (shell_core.h, "Renderers"). Docking validity, rendering, the view lister,
// and expand rules all read this list. Its presentation settings are
// wheelhouse-core's settings/table.rs's, by its name; nothing else names
// View kinds. It needs no other types, so the headless docking tests can
// include it (native/src/shell/tests/docking.c).
#ifndef UISHELL_RENDERERS_H
#define UISHELL_RENDERERS_H

// The View Spec content a Renderer can show. The first nine follow
// WHEELHOUSE_SLOT_*'s order (checked in uishell_workspace_store.c).
typedef U32 WH_ContentKinds;
enum
{
  WH_Content_Command   = 1<<0, // local recipe: a command and cwd
  WH_Content_File      = 1<<1, // local recipe: a file
  WH_Content_Url       = 1<<2, // a URL other than this Wheelhouse's own pages
  WH_Content_Jackstay  = 1<<3, // local recipe: a Jackstay launcher
  WH_Content_Facet     = 1<<4, // a provider facet
  WH_Content_CleatSession = 1<<5, // local recipe: a Cleat endpoint's session
  WH_Content_AgentSession = 1<<6, // local recipe: an agent thread's watch stream
  WH_Content_HostDocument = 1<<7, // a state document of the agent thread a host Slot shows
  WH_Content_AgentDocument = 1<<8, // local recipe: a state document of an agent thread
  // `wheelhouse:<kind>`: this frontend's own page of the Renderer's kind.
  WH_Content_Page      = 1<<9,
  // Content no other Renderer here can show, named rather than dropped.
  WH_Content_Unshown   = 1<<10,
  // A control view: the Dashboard's arrangement, not a Slot's content.
  WH_Content_Dashboard = 1<<11,
  // A Rich Text Embed's content, by its media type: an Embedded View.
  WH_Content_Embed     = 1<<12,
};

// Column helpers, so an entry can say it has none.
#define WH_STATE(T) sizeof(T)
#define WH_NO_STATE 0
#define WH_EXPAND(name) EV_EXPAND_RULE_INFO_FUNCTION_NAME(name)
#define WH_NO_EXPAND 0
#define WH_PLACEHOLDER(name) WH_SLOT_PLACEHOLDER_FUNCTION_NAME(name)
#define WH_NO_PLACEHOLDER 0

// X(name, ui, state, content, traits, minimum_width, default_host, expand, placeholder)
//   name           the View kind, as config and View Specs spell it
//   ui             its UI function, WH_VIEW_UI_FUNCTION_DEF(ui)
//   state          its per-view state type, WH_STATE(T), or WH_NO_STATE; the
//                  size is checked where the state is read (wh_view_state)
//   content        the View Spec content it renders (WH_Content_*)
//   traits         RD_ViewTrait_* (shell_docking.h)
//   minimum_width  the narrowest host it docks in, in pixels (0: any)
//   default_host   RD_DockHostKind_<default_host>
//   expand         its expand rule for evaluated values, or WH_NO_EXPAND
//   placeholder    what its Slot says while it waits for content,
//                  WH_PLACEHOLDER(name) for a WH_SLOT_PLACEHOLDER_FUNCTION_DEF,
//                  or WH_NO_PLACEHOLDER for the Slot Host's generic words
//
// The first five keep the view lister's order. Jackstay and web Views keep
// their sessions in their own map (uishell_jackstay.c), because closing one
// finishes after its View has gone. The terminal fixture is the terminal with
// fixture input. A web View shows a page a Handler's program renders.
#define WH_RENDERERS(X) \
  X(text, shell_text, WH_STATE(UIShell_TextViewState), WH_Content_File|WH_Content_Page|WH_Content_Embed, \
    RD_ViewTrait_Content|RD_ViewTrait_LiveDragPreview|RD_ViewTrait_Visualizer|RD_ViewTrait_LegacyEval|RD_ViewTrait_VersionedSurface|RD_ViewTrait_Listed, \
    0, WorkspaceRegion, WH_EXPAND(shell_text), WH_NO_PLACEHOLDER) \
  X(binary, binary, WH_STATE(UIShell_BinaryViewState), WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_LiveDragPreview|RD_ViewTrait_Visualizer|RD_ViewTrait_ExpressionDrop|RD_ViewTrait_LegacyEval|RD_ViewTrait_Listed, \
    0, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(terminal, terminal, WH_STATE(UIShell_TerminalViewState), WH_Content_Command|WH_Content_Facet|WH_Content_CleatSession|WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_Visualizer|RD_ViewTrait_ExpressionDrop|RD_ViewTrait_VersionedSurface|RD_ViewTrait_Listed, \
    0, WorkspaceRegion, WH_NO_EXPAND, WH_PLACEHOLDER(terminal)) \
  X(terminal_fixture, terminal, WH_STATE(UIShell_TerminalViewState), WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_Visualizer|RD_ViewTrait_ExpressionDrop|RD_ViewTrait_VersionedSurface|RD_ViewTrait_Listed, \
    0, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(scroll_region_fixture, scroll_region_fixture, WH_STATE(UIShell_ScrollRegionFixtureState), WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_Visualizer|RD_ViewTrait_ExpressionDrop|RD_ViewTrait_Listed, \
    128, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(table, table, WH_STATE(UIShell_TableState), WH_Content_Page|WH_Content_Embed, \
    RD_ViewTrait_Content|RD_ViewTrait_Visualizer|RD_ViewTrait_ExpressionDrop|RD_ViewTrait_Listed, \
    128, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(rich_text, rich_text, WH_STATE(UIShell_RichTextState), WH_Content_File|WH_Content_AgentSession|WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_LiveDragPreview|RD_ViewTrait_Visualizer|RD_ViewTrait_VersionedSurface|RD_ViewTrait_Listed, \
    0, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(checklist, checklist, WH_STATE(UIShell_AgentDocumentState), WH_Content_HostDocument|WH_Content_AgentDocument|WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_Visualizer|RD_ViewTrait_Listed, \
    0, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(agent_tasks, agent_tasks, WH_STATE(UIShell_AgentDocumentState), WH_Content_HostDocument|WH_Content_AgentDocument|WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_Visualizer|RD_ViewTrait_Listed, \
    0, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(agent_output, agent_output, WH_STATE(UIShell_AgentDocumentState), WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_Visualizer|RD_ViewTrait_Listed, \
    0, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(jackstay, jackstay, WH_NO_STATE, WH_Content_Jackstay|WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_Visualizer|RD_ViewTrait_ExpressionDrop|RD_ViewTrait_VersionedSurface, \
    0, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(web, web, WH_NO_STATE, WH_Content_Url|WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_Visualizer|RD_ViewTrait_ExpressionDrop|RD_ViewTrait_VersionedSurface, \
    0, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(sessions, sessions, WH_NO_STATE, WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_Section|RD_ViewTrait_Visualizer|RD_ViewTrait_ExpressionDrop, \
    0, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(bitmap, bitmap, WH_NO_STATE, WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_Visualizer|RD_ViewTrait_ExpressionDrop|RD_ViewTrait_LegacyEval, \
    0, WorkspaceRegion, WH_EXPAND(bitmap), WH_NO_PLACEHOLDER) \
  X(color, color, WH_STATE(UIShell_ColorViewState), WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_Visualizer|RD_ViewTrait_ExpressionDrop|RD_ViewTrait_LegacyEval, \
    0, WorkspaceRegion, WH_EXPAND(color), WH_NO_PLACEHOLDER) \
  X(geo3d, geo3d, WH_STATE(UIShell_Geo3DViewState), WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_Visualizer|RD_ViewTrait_ExpressionDrop|RD_ViewTrait_LegacyEval, \
    0, WorkspaceRegion, WH_EXPAND(geo3d), WH_NO_PLACEHOLDER) \
  X(placeholder, placeholder, WH_NO_STATE, WH_Content_Page|WH_Content_Unshown, \
    RD_ViewTrait_Content|RD_ViewTrait_Visualizer|RD_ViewTrait_ExpressionDrop, \
    0, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(getting_started, getting_started, WH_NO_STATE, WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_QueryFocus, \
    0, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(pending, pending, WH_STATE(UIShell_PendingViewState), WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_QueryFocus|RD_ViewTrait_LegacyEval, \
    0, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(picker, picker, WH_STATE(UIShell_PickerViewState), WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_QueryFocus, \
    0, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(watch, watch, WH_STATE(UIShell_WatchViewState), WH_Content_Page, \
    RD_ViewTrait_Content|RD_ViewTrait_QueryFocus, \
    0, WorkspaceRegion, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(sidebar_section, sidebar_section, WH_NO_STATE, WH_Content_Dashboard, \
    RD_ViewTrait_Content|RD_ViewTrait_Section|RD_ViewTrait_ControlSplitScope|RD_ViewTrait_Visualizer|RD_ViewTrait_ExpressionDrop|RD_ViewTrait_Control, \
    0, Sidebar, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(pinned_cards, pinned_cards, WH_NO_STATE, WH_Content_Dashboard, \
    RD_ViewTrait_Content|RD_ViewTrait_Section|RD_ViewTrait_ControlSplitScope|RD_ViewTrait_Visualizer|RD_ViewTrait_ExpressionDrop|RD_ViewTrait_Control, \
    0, Sidebar, WH_NO_EXPAND, WH_NO_PLACEHOLDER) \
  X(workspace_selector, null, WH_NO_STATE, WH_Content_Dashboard, \
    RD_ViewTrait_Content|RD_ViewTrait_Section|RD_ViewTrait_SelectsWorkspaces|RD_ViewTrait_Singleton|RD_ViewTrait_ControlSplitScope|RD_ViewTrait_Control, \
    0, Sidebar, WH_NO_EXPAND, WH_NO_PLACEHOLDER)

// Wheelhouse's Handlers (CONTEXT.md, "Handler"): content another program
// produces, and the Renderer that shows what it publishes. One entry each,
// compiled in; its columns are a future manifest's.
//
// X(name, content, schemes, media, renderer, program, args)
//   name      the Handler; WHEELHOUSE_<NAME> (upper case) names another program
//   content   the View Spec content it takes (WH_Content_*)
//   schemes   the URL schemes it takes, space-separated
//   media     the media types it takes, space-separated (a file's, by its
//             extension: wh_media_type_from_path; an Embed's, as the core
//             names it)
//   renderer  the Renderer whose Views run it
//   program   the program it runs, found on PATH; empty for a Renderer that
//             shows the content itself
//   args      its arguments, space-separated, with {endpoint} (the Local
//             Endpoint Wheelhouse names), {width} and {height} (the View's
//             logical size) and {page} (the URL, or a file's path)
//
// The program is ready when it writes its endpoint as its first stdout line
// (connector.rs, "ready line"). Luchs latches window.ready after its first
// load, and exits if that load fails.
#define WH_HANDLERS(X) \
  X(luchs, WH_Content_Url, "http https file", "", web, "luchs", \
    "--endpoint {endpoint} --size {width}x{height} {page}") \
  X(markdown, WH_Content_File, "", "text/markdown", rich_text, "", "") \
  X(conversation, WH_Content_File, "", WH_CONVERSATION_MEDIA_TYPE, rich_text, "", "") \
  X(table_embed, WH_Content_Embed, "", "application/vnd.flotilla.table", table, "", "") \
  X(code_embed, WH_Content_Embed, "", "application/vnd.flotilla.code", text, "", "") \
  X(checklist, WH_Content_AgentDocument, "", WH_CHECKLIST_MEDIA_TYPE, checklist, "", "") \
  X(agent_tasks, WH_Content_AgentDocument, "", WH_TASKS_MEDIA_TYPE, agent_tasks, "", "")

// Each Renderer's place in the list.
typedef enum WH_RendererIndex
{
#define WH_RENDERER_INDEX(name, ui, state, content, traits, width, host, expand, placeholder) WH_RendererIndex_##name,
  WH_RENDERERS(WH_RENDERER_INDEX)
#undef WH_RENDERER_INDEX
  WH_RendererIndex_COUNT,
} WH_RendererIndex;

#endif // UISHELL_RENDERERS_H
