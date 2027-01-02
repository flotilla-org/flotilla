////////////////////////////////
//~ Themes

// A file whose saved changes are looked for each frame.
typedef struct UIShell_ThemeFile UIShell_ThemeFile;
struct UIShell_ThemeFile
{
  String8 path;
  U128 hash;
};

typedef struct UIShell_ThemeFiles UIShell_ThemeFiles;
struct UIShell_ThemeFiles
{
  Arena *arena;
  String8 folder;
  UIShell_ThemeFile *v;
  U64 count;
  // When a file was last added to the folder, renamed or removed; 0 with no folder.
  U64 folder_modified;
};
global UIShell_ThemeFiles uishell_theme_files;

internal U128
uishell_theme_file_hash(String8 path)
{
  return fs_hash_from_path_range(path, r1u64(0, max_U64), 0);
}

// The person's own themes: every .kdl file in the theme folder.
internal void
uishell_themes_read(void)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_ThemeFiles *files = &uishell_theme_files;
  if(files->arena == 0) { files->arena = arena_alloc(); }
  arena_clear(files->arena);
  String8 folder = push_str8f(files->arena, "%S/themes", rd_app_data_folder(scratch.arena));
  files->folder = folder;
  // Before the names are read, so that one added meanwhile is seen next.
  files->folder_modified = properties_from_file_path(folder).modified;
  String8List names = {0};
  FileIter *it = file_iter_begin(scratch.arena, folder, FileIterFlag_SkipFolders);
  for(FileInfo info = {0}; file_iter_next(scratch.arena, it, &info);)
  { if(str8_match(str8_skip_last_dot(info.name), str8_lit("kdl"), StringMatchFlag_CaseInsensitive)) { str8_list_push(scratch.arena, &names, push_str8_copy(scratch.arena, info.name)); } }
  file_iter_end(it);
  files->v = push_array(files->arena, UIShell_ThemeFile, names.node_count);
  files->count = 0;
  WheelhouseThemeFile *read = push_array(scratch.arena, WheelhouseThemeFile, names.node_count + 1);
  for(String8Node *n = names.first; n != 0; n = n->next, files->count += 1)
  {
    UIShell_ThemeFile *file = &files->v[files->count];
    file->path = push_str8f(files->arena, "%S/%S", folder, n->string);
    file->hash = uishell_theme_file_hash(file->path);
    read[files->count] = (WheelhouseThemeFile){rd_setting_text(n->string), rd_setting_text(data_from_file_path(scratch.arena, file->path))};
  }
  WheelhouseText wrong = wheelhouse_theme_files(rd_state->settings, read, files->count);
  if(wrong.len != 0) { UIShell_NoticesFrom(str8_lit("Themes"), folder) { log_user_error(str8((U8 *)wrong.data, wrong.len)); } }
  scratch_end(scratch);
}

// Before anything is drawn: the theme files as they are saved now.
internal void
uishell_themes_frame(void)
{
  UIShell_ThemeFiles *files = &uishell_theme_files;
  B32 changed = files->arena == 0 || properties_from_file_path(files->folder).modified != files->folder_modified;
  for(U64 i = 0; i < files->count && !changed; i += 1) { changed = !u128_match(uishell_theme_file_hash(files->v[i].path), files->v[i].hash); }
  if(changed) { uishell_themes_read(); }
}

// Before anything reads a setting for a window: those without a value have
// its theme's shape.
internal void
uishell_theme_follow(String8 name)
{
  WheelhouseText missing = wheelhouse_theme_follow(rd_state->settings, rd_setting_text(name));
  if(missing.len != 0) { UIShell_NoticesFrom(str8_lit("Settings"), str8_zero()) { log_user_error(str8((U8 *)missing.data, missing.len)); } }
}

// For checks: draws this device in a theme whose panels meet, square, with a line between
// them, as none of the built-in ones' do.
internal void
uishell_flush_theme_use(void)
{
  uishell_themes_read();
  String8 theme = str8_lit("theme \"Flush\" based-on=\"Default\" {\n"
                           "    shape ground=false corner=0 gap=0 border=1 rounding=0 row-padding=0 section-padding=0 controls=0\n"
                           "    tabs \"body\"\n"
                           "    sidebar \"flat\"\n"
                           "    part \"sidebar\" \"solid\"\n"
                           "}\n");
  WheelhouseThemeFile file = {rd_setting_text(str8_lit("flush.kdl")), rd_setting_text(theme)};
  wheelhouse_theme_files(rd_state->settings, &file, 1);
  rd_device_setting_write(rd_user_cfg(), str8_lit("theme"), str8_lit("Flush (Dark)"));
  uishell_theme_follow(str8_lit("Flush (Dark)"));
}

internal String8Array
uishell_theme_names(Arena *arena)
{
  Temp scratch = scratch_begin(&arena, 1);
  uishell_themes_read();
  String8List names = {0};
  WheelhouseThemeName theme = {0};
  for(U64 i = 0; wheelhouse_theme_name(rd_state->settings, i, &theme); i += 1)
  { str8_list_push(scratch.arena, &names, push_str8_copy(arena, str8((U8 *)theme.label.data, theme.label.len))); }
  String8Array result = str8_array_from_list(arena, &names);
  scratch_end(scratch);
  return result;
}

// A theme's code name, which a workspace's mood holds (`solarized_dark`), for
// its display or code name. Empty for a name that is no theme.
internal String8
uishell_theme_code_from_name(Arena *arena, String8 name)
{
  WheelhouseThemeName theme = {0};
  wheelhouse_theme_named(rd_state->settings, rd_setting_text(name), &theme);
  return push_str8_copy(arena, str8((U8 *)theme.code.data, theme.code.len));
}

// The name settings and the picker show for a theme's code name, or the code
// itself where there is no such theme.
internal String8
uishell_theme_name_from_code(Arena *arena, String8 code)
{
  WheelhouseThemeName theme = {0};
  if(!wheelhouse_theme_named(rd_state->settings, rd_setting_text(code), &theme)) { return code; }
  return push_str8_copy(arena, str8((U8 *)theme.label.data, theme.label.len));
}

////////////////////////////////
//~ Rows

internal String8
uishell_list_string(WheelhouseText text)
{
  return str8((U8 *)text.data, text.len);
}

internal WheelhouseListItem
uishell_list_item(U64 owner, String8 id, String8 label, String8 about)
{
  WheelhouseListItem item = {.owner = owner, .id = rd_setting_text(id), .label = rd_setting_text(label), .about = rd_setting_text(about)};
  return item;
}

internal void
uishell_list_saved(void *cfg, WheelhouseText name, WheelhouseSettingQuery *query)
{
  *query = rd_setting_query_from_cfg(uishell_list_string(name), cfg);
}

internal void
uishell_list_add_commands(UIShell_List *list, UIShell_CmdFlags flags)
{
  for(UIShell_CmdPack *pack = rd_state->first_cmd_pack; pack != 0; pack = pack->next)
  {
    U64 count = pack->cmd_count != 0 && pack->cmd_info_from_index != 0 ? pack->cmd_count() : 0;
    for(U64 idx = 0; idx < count; idx += 1)
    {
      UIShell_AppCmdInfo info = pack->cmd_info_from_index(idx);
      if((info.flags & flags) != flags) { continue; }
      Temp scratch = scratch_begin(0, 0);
      CFG_KeyMapNodePtrList bindings = cfg_key_map_node_ptr_list_from_name(scratch.arena, rd_state->key_map, info.string);
      WheelhouseText *texts = push_array(scratch.arena, WheelhouseText, bindings.count);
      U64 text_count = 0;
      for(CFG_KeyMapNodePtr *n = bindings.first; n != 0; n = n->next)
      { texts[text_count++] = rd_setting_text(wm_string_from_modifiers_key(scratch.arena, n->v->binding.modifiers, n->v->binding.key)); }
      WheelhouseListItem item = uishell_list_item(0, info.string, rd_display_from_code_name(info.string), info.description);
      wheelhouse_list_command(list->core, &item, rd_setting_text(info.search_tags), texts, text_count);
      scratch_end(scratch);
    }
  }
}

internal void
uishell_list_add_settings(UIShell_List *list, CFG_Node *cfg)
{
  if(cfg == &cfg_nil_node) { return; }
  if(str8_match(cfg->string, str8_lit("user"), 0))
  {
    String8 report = uishell_you_report();
    if(report.size != 0)
    {
      U64 line = str8_find_needle(report, 0, str8_lit("\n"), 0);
      WheelhouseListItem item = uishell_list_item(0, str8_lit(UISHELL_YOU_FILE_NAME), str8_prefix(report, line), str8_skip(report, line+1));
      wheelhouse_list_item(list->core, WHEELHOUSE_LIST_NOTICE, &item);
    }
    for(RD_TweakNode *tweak = rd_state->first_tweak; tweak != 0; tweak = tweak->order_next)
    {
      WheelhouseSettingQuery saved = rd_setting_query_from_cfg(tweak->name, cfg);
      String8 label = rd_display_from_code_name(tweak->name);
      WheelhouseListItem item = uishell_list_item(cfg->id, tweak->name, label.size != 0 ? label : tweak->name, str8_zero());
      F32 range[] = {tweak->range_min, tweak->range_max};
      wheelhouse_list_declared(list->core, rd_state->settings, &item, tweak->default_value, tweak->has_range ? range : 0, &saved);
    }
  }
  wheelhouse_list_settings(list->core, rd_state->settings, rd_setting_text(cfg->string), cfg->id, uishell_list_saved, cfg);
}

internal void
uishell_list_add_projects(UIShell_List *list)
{
  Temp scratch = scratch_begin(0, 0);
  CFG_NodePtrList projects = cfg_node_top_level_list_from_string(scratch.arena, str8_lit("recent_project"));
  for EachNode(n, CFG_NodePtrNode, projects.first)
  {
    if(rd_cfg_is_project_filtered(n->v)) { continue; }
    String8 path = rd_path_from_cfg(n->v), name = rd_name_from_cfg(n->v), file = str8_skip_last_slash(path);
    WheelhouseListItem item = uishell_list_item(n->v->id, path, name.size != 0 ? push_str8f(scratch.arena, "%S  %S", name, file) : file, str8_zero());
    wheelhouse_list_item(list->core, WHEELHOUSE_LIST_PROJECT, &item);
  }
  scratch_end(scratch);
}

// The folder a path being typed is in: a path's own when it ends in a slash.
internal String8
uishell_list_folder_from_path(String8 path)
{
  String8 folder = str8_chop_last_slash(path);
  // An empty parent is the POSIX root, but the Windows drive list. On Unix
  // this also covers a relative path; on Windows only a Unix one.
  if(folder.size == 0 && (PathStyle_SystemAbsolute == PathStyle_UnixAbsolute || path_style_from_str8(path) == PathStyle_UnixAbsolute))
  { folder = str8_lit("/"); }
  return folder;
}

internal U64
uishell_list_folders_modified(UIShell_List *list)
{
  U64 result = 0;
  for EachNode(n, String8Node, list->folders.first) 
  {
    U64 modified = properties_from_file_path(n->string).modified;
    result = u64_hash_from_seed_str8(result, str8_struct(&modified));
  }
  return result;
}

// Folders first, then files.
internal void
uishell_list_add_folder(UIShell_List *list, String8 folder, String8 needle, U32 depth)
{
  Temp scratch = scratch_begin(0, 0);
  str8_list_push(list->arena, &list->folders, push_str8_copy(list->arena, folder));
  char *separator = folder.size != 0 && !char_is_slash(folder.str[folder.size-1]) ? "/" : "";
  for EachIndex(pass, 2)
  {
    B32 folders = pass == 0;
    FileIter *it = file_iter_begin(scratch.arena, folder, folders ? FileIterFlag_SkipFiles : FileIterFlag_SkipFolders);
    for(FileInfo info = {0}; file_iter_next(scratch.arena, it, &info);)
    {
      String8 path = push_str8f(scratch.arena, "%S%s%S", folder, separator, info.name);
      WheelhouseListItem item = uishell_list_item(0, path, info.name, str8_zero());
      if(wheelhouse_list_file(list->core, folders ? WHEELHOUSE_LIST_FOLDER : WHEELHOUSE_LIST_FILE, &item, rd_setting_text(needle), depth))
      { uishell_list_add_folder(list, path, str8_zero(), depth + 1); }
    }
    file_iter_end(it);
  }
  scratch_end(scratch);
}

////////////////////////////////
//~ Tables

// Moves whenever a subscription lists other tables, or says something else
// of why it lists none.
internal U64
uishell_list_tables_gen(void)
{
  U64 result = 0;
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next)
  {
    U64 listings = wheelhouse_tables_provider_listings(s->tables);
    result = u64_hash_from_seed_str8(result, str8_struct(&listings));
    result = u64_hash_from_seed_str8(result, s->id);
    if(listings == 0) { result = u64_hash_from_seed_str8(result, s->status); }
  }
  return result;
}

// The links of the tables the selected workspace shows.
internal String8List
uishell_list_open_tables(Arena *arena)
{
  String8List links = {0};
  Temp scratch = scratch_begin(&arena, 1);
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, cfg_node_from_id(uishell_regs()->window));
  CFG_Node *workspace = split.inventory.selected ? cfg_node_from_id(split.inventory.selected->id) : &cfg_nil_node;
  if(workspace != &cfg_nil_node)
  {
    RD_Arrangement *a = rd_arrangement_live(uishell_store_owner(workspace));
    for(RD_ArrangementPanel *p = a->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(a->root, p))
    {
      for(RD_ArrangementTab *t = p->first_tab; t; t = t->next)
      {
        CFG_Node *view = rd_cfg_from_view(t->view);
        if(str8_match(view->string, str8_lit("table"), 0)) { str8_list_push(arena, &links, push_str8_copy(arena, rd_expr_from_cfg(view))); }
      }
    }
  }
  scratch_end(scratch);
  return links;
}

// Each subscription's tables, under its name. A link names the first
// subscription by none, so it opens on any device that follows the fleet.
internal void
uishell_list_add_tables(UIShell_List *list)
{
  Temp scratch = scratch_begin(0, 0);
  String8List links = uishell_list_open_tables(scratch.arena);
  WheelhouseText *open = push_array(scratch.arena, WheelhouseText, links.node_count);
  U64 count = 0, owner = 1;
  for EachNode(n, String8Node, links.first) { open[count++] = rd_setting_text(n->string); }
  if(uishell_subscriptions.first == 0)
  {
    WheelhouseListItem item = uishell_list_item(0, str8_lit("tables"), str8_lit("No fleet to read tables from"), str8_lit("Connect to Your Fleet adds one."));
    wheelhouse_list_item(list->core, WHEELHOUSE_LIST_NOTICE, &item);
  }
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next, owner += 1)
  {
    String8 source = s == uishell_subscriptions.first ? str8_zero() : s->id;
    if(wheelhouse_tables_provider_offer(s->tables, rd_setting_text(source), owner, open, count, list->core)) { continue; }
    WheelhouseListItem item = uishell_list_item(owner, s->id, push_str8f(scratch.arena, "%S hasn't said which tables it has", uishell_subscription_name(s)), s->status);
    wheelhouse_list_item(list->core, WHEELHOUSE_LIST_NOTICE, &item);
  }
  scratch_end(scratch);
}

internal String8
uishell_list_subscription_name(U64 owner)
{
  UIShell_Subscription *s = uishell_subscriptions.first;
  for(U64 i = 1; s && i < owner; i += 1) { s = s->next; }
  return s ? uishell_subscription_name(s) : str8_zero();
}

////////////////////////////////
//~ Sources

// `sources` names what is listed, in order: "query:commands, query:themes".
internal String8List
uishell_list_split_sources(Arena *arena, String8 sources)
{
  String8List result = str8_split(arena, sources, (U8 *)",", 1, 0);
  for EachNode(n, String8Node, result.first)
  {
    n->string = str8_skip_chop_whitespace(n->string);
    String8 prefix = str8_lit("query:");
    if(str8_match(str8_prefix(n->string, prefix.size), prefix, 0)) { n->string = str8_skip(n->string, prefix.size); }
  }
  return result;
}

// `config.$<id>`: the config node whose settings it lists.
internal B32
uishell_list_cfg_from_source(String8 source, CFG_Node **cfg)
{
  String8 prefix = str8_lit("config.$");
  B32 result = str8_match(str8_prefix(source, prefix.size), prefix, 0);
  if(result) { *cfg = cfg_node_from_id(u64_from_str8(str8_skip(source, prefix.size), 16)); }
  return result;
}

internal B32
uishell_list_sources_gone(String8 sources)
{
  Temp scratch = scratch_begin(0, 0);
  String8List names = uishell_list_split_sources(scratch.arena, sources);
  CFG_Node *cfg = &cfg_nil_node;
  B32 result = names.first != 0 && uishell_list_cfg_from_source(names.first->string, &cfg) && cfg == &cfg_nil_node;
  scratch_end(scratch);
  return result;
}

internal void
uishell_list_add_source(UIShell_List *list, String8 source, String8 query)
{
  CFG_Node *cfg = &cfg_nil_node;
  if(uishell_list_cfg_from_source(source, &cfg)) { uishell_list_add_settings(list, cfg); }
  else if(str8_match(source, str8_lit("commands"), 0))     { uishell_list_add_commands(list, UIShell_CmdFlag_ListInUI); }
  else if(str8_match(source, str8_lit("tab_commands"), 0)) { uishell_list_add_commands(list, UIShell_CmdFlag_ListInUI|UIShell_CmdFlag_ListInTab); }
  else if(str8_match(source, str8_lit("user_settings"), 0) || str8_match(source, str8_lit("project_settings"), 0))
  { uishell_list_add_settings(list, cfg_node_child_from_string(cfg_node_root(), str8_chop(source, str8_lit("_settings").size))); }
  else if(str8_match(source, str8_lit("recent_projects"), 0)) { uishell_list_add_projects(list); }
  else if(str8_match(source, str8_lit("tables"), 0)) { uishell_list_add_tables(list); }
  else if(str8_match(source, str8_lit("files"), 0))
  {
    String8 folder = uishell_list_folder_from_path(query);
    String8 needle = str8_match(folder, str8_lit("/"), StringMatchFlag_SlashInsensitive) ? query : str8_skip(query, folder.size);
    uishell_list_add_folder(list, folder, str8_skip_chop_slashes(needle), 0);
  }
  else if(str8_match(source, str8_lit("themes"), 0))
  {
    Temp scratch = scratch_begin(0, 0);
    String8Array names = uishell_theme_names(scratch.arena);
    for EachIndex(i, names.count)
    {
      WheelhouseListItem item = uishell_list_item(0, names.v[i], names.v[i], str8_zero());
      wheelhouse_list_item(list->core, WHEELHOUSE_LIST_THEME, &item);
    }
    scratch_end(scratch);
  }
  else if(str8_match(source, str8_lit("views"), 0))
  {
    for EachIndex(i, WH_RendererIndex_COUNT)
    {
      WH_Renderer *renderer = wh_renderer_from_index(i);
      if(!wh_renderer_has_trait(renderer, RD_ViewTrait_Listed)) { continue; }
      WheelhouseListItem item = uishell_list_item(0, renderer->name, renderer->name, str8_zero());
      wheelhouse_list_item(list->core, WHEELHOUSE_LIST_VIEW, &item);
    }
  }
}

internal void
uishell_list_fill(UIShell_List *list, String8 sources, String8 query)
{
  Temp scratch = scratch_begin(0, 0);
  arena_clear(list->arena);
  MemoryZeroStruct(&list->folders);
  list->sources = push_str8_copy(list->arena, sources);
  list->query = push_str8_copy(list->arena, query);
  list->cfg_gen = cfg_tree_gen();
  list->you_gen = wheelhouse_you_generation(rd_state->settings);
  list->code_defaults_gen = rd_state->tweak_gen;
  list->tables_gen = uishell_list_tables_gen();
  list->stale = 0;
  wheelhouse_list_begin(list->core, rd_setting_text(query));
  String8List names = uishell_list_split_sources(scratch.arena, sources);
  for EachNode(n, String8Node, names.first) { uishell_list_add_source(list, n->string, query); }
  list->folders_modified = uishell_list_folders_modified(list);
  scratch_end(scratch);
}

internal void
uishell_list_release(void *state)
{
  UIShell_List *list = state;
  if(list->core == 0) { return; }
  wheelhouse_list_free(list->core);
  arena_release(list->arena);
  arena_release(list->edit_arena);
  MemoryZeroStruct(list);
}

internal UIShell_List *
uishell_list_from_view(CFG_Node *view)
{
  RD_ViewState *vs = rd_view_state_from_view(rd_view_address_from_cfg(view));
  UIShell_List *list = rd_view_user_data(vs, sizeof(UIShell_List));
  if(list->core == 0)
  {
    list->core = wheelhouse_list_new();
    list->arena = arena_alloc();
    list->edit_arena = arena_alloc();
    list->stale = 1;
    vs->release_user_data = uishell_list_release;
  }
  String8 sources = rd_expr_from_cfg(view);
  if(sources.size == 0) { sources = str8_lit("query:views"); }
  String8 query = cfg_node_child_from_string(cfg_node_child_from_string(view, str8_lit("query")), str8_lit("input"))->first->string;
  if(list->stale || list->cfg_gen != cfg_tree_gen() || list->you_gen != wheelhouse_you_generation(rd_state->settings) ||
     list->code_defaults_gen != rd_state->tweak_gen || !str8_match(list->sources, sources, 0) || !str8_match(list->query, query, 0) ||
     list->folders_modified != uishell_list_folders_modified(list) || list->tables_gen != uishell_list_tables_gen())
  {
    uishell_list_fill(list, sources, query);
  }
  return list;
}

internal CFG_Node *
uishell_list_first_cfg(String8 sources, String8 query)
{
  UIShell_List list = {.core = wheelhouse_list_new(), .arena = arena_alloc(), .edit_arena = arena_alloc()};
  uishell_list_fill(&list, sources, query);
  WheelhouseListRow row = {0};
  wheelhouse_list_row(list.core, 0, &row);
  CFG_Node *result = cfg_node_from_id(row.owner);
  uishell_list_release(&list);
  return result;
}

////////////////////////////////
//~ Editing settings in place

internal B32
uishell_list_row_edits(WheelhouseListRow *row)
{
  return row->control == WHEELHOUSE_LIST_TEXT || row->control == WHEELHOUSE_LIST_SWITCH || row->control == WHEELHOUSE_LIST_SLIDER;
}

internal UIShell_ListEdit *
uishell_list_edit_from_key(UIShell_List *list, U64 key)
{
  for EachIndex(i, list->edit_count) { if(list->edits[i].key == key) { return &list->edits[i]; } }
  return 0;
}

internal void
uishell_list_begin_edit(UIShell_List *list)
{
  arena_clear(list->edit_arena);
  list->edits = 0;
  list->edit_count = 0;
  WheelhouseListSelection selection = {0};
  if(!wheelhouse_list_selected(list->core, &selection)) { return; }
  list->edits = push_array(list->edit_arena, UIShell_ListEdit, selection.end - selection.first);
  list->edit_themes = uishell_theme_names(list->edit_arena);
  for(U64 i = selection.first; i < selection.end; i += 1)
  {
    WheelhouseListRow row = {0};
    if(!wheelhouse_list_row(list->core, i, &row) || !uishell_list_row_edits(&row)) { continue; }
    UIShell_ListEdit *edit = &list->edits[list->edit_count++];
    String8 typed = uishell_list_string(row.typed);
    edit->key = row.key;
    CFG_Node *owner = cfg_node_from_id(row.owner);
    String8 name = uishell_list_string(row.id), was = rd_cfg_setting_child(owner, name)->first->string;
    if(owner == rd_user_cfg())
    {
      was = rd_device_setting(owner, name);
      edit->differed = was.size != 0;
      if(was.size == 0) { was = uishell_list_string(wheelhouse_setting_yours(rd_state->settings, row.id)); }
    }
    edit->was = push_str8_copy(list->edit_arena, was);
    edit->size = Min(typed.size, sizeof(edit->buffer));
    MemoryCopy(edit->buffer, typed.str, edit->size);
    edit->cursor = txt_pt(1, edit->size + 1);
    edit->mark = txt_pt(1, 1);
  }
}

typedef enum UIShell_ListEditEnd
{
  UIShell_ListEditEnd_None,
  UIShell_ListEditEnd_Finish,
  UIShell_ListEditEnd_Cancel,
}
UIShell_ListEditEnd;

// Saves what is typed as it is typed, where it can be; or `end` puts back
// what was there, or leaves the last of it.
internal void
uishell_list_save_edits(UIShell_List *list, UIShell_ListEditEnd end)
{
  Temp scratch = scratch_begin(0, 0);
  WheelhouseText *themes = push_array(scratch.arena, WheelhouseText, list->edit_themes.count);
  for EachIndex(i, list->edit_themes.count) { themes[i] = rd_setting_text(list->edit_themes.v[i]); }
  for EachIndex(i, wheelhouse_list_count(list->core))
  {
    WheelhouseListRow row = {0};
    wheelhouse_list_row(list->core, i, &row);
    UIShell_ListEdit *edit = uishell_list_edit_from_key(list, row.key);
    if(edit == 0) { continue; }
    WheelhouseText saves = {0};
    CFG_Node *owner = cfg_node_from_id(row.owner);
    if(end == UIShell_ListEditEnd_Cancel)
    {
      // What was typed may have been kept here alone, as a theme's file is.
      if(owner == rd_user_cfg() && !edit->differed) { rd_user_setting_differs(owner, uishell_list_string(row.id), 0); }
      rd_cfg_setting_change(owner, uishell_list_string(row.id), edit->saved ? WHEELHOUSE_CHANGE_ALONG : WHEELHOUSE_CHANGE_TO, edit->was);
    }
    else if(wheelhouse_list_typed(list->core, i, rd_setting_text(str8(edit->buffer, edit->size)), end == UIShell_ListEditEnd_Finish,
                                  themes, list->edit_themes.count, &saves))
    {
      B32 can = rd_cfg_setting_change(owner, uishell_list_string(row.id), edit->saved ? WHEELHOUSE_CHANGE_ALONG : WHEELHOUSE_CHANGE_TO, uishell_list_string(saves));
      edit->saved = edit->saved || can;
      if(!can && end == UIShell_ListEditEnd_Finish) { log_user_errorf("%S can't be \"%S\", so it is as it was.", uishell_list_string(row.label), uishell_list_string(saves)); }
    }
  }
  if(end != UIShell_ListEditEnd_None)
  {
    list->edit_count = 0;
    list->edits = 0;
  }
  scratch_end(scratch);
}

// Returns whether the edits took `evt`.
internal B32
uishell_list_edit_event(UIShell_List *list, UI_Event *evt)
{
  UIShell_ListEditEnd end = UIShell_ListEditEnd_None;
  if(evt->kind == UI_EventKind_Press && evt->slot == UI_EventActionSlot_Cancel) { end = UIShell_ListEditEnd_Cancel; }
  else if((evt->kind == UI_EventKind_Press && evt->slot == UI_EventActionSlot_Accept) ||
          (evt->kind == UI_EventKind_Navigate && evt->delta_2s32.y != 0)) { end = UIShell_ListEditEnd_Finish; }
  B32 types = (evt->kind == UI_EventKind_Edit || evt->kind == UI_EventKind_Navigate || evt->kind == UI_EventKind_Text) && evt->delta_2s32.y == 0;
  if(end == UIShell_ListEditEnd_None && !types) { return 0; }
  Temp scratch = scratch_begin(0, 0);
  String8 completed = evt->slot == UI_EventActionSlot_Accept ? ui_autocomplete_string() : str8_zero();
  for EachIndex(i, list->edit_count)
  {
    UIShell_ListEdit *edit = &list->edits[i];
    if(end == UIShell_ListEditEnd_None)
    {
      UI_TxtOp op = ui_single_line_txt_op_from_event(scratch.arena, evt, str8(edit->buffer, edit->size), edit->cursor, edit->mark);
      if(list->edit_count > 1) { op.flags &= ~UI_TxtOpFlag_Copy; }
      ui_apply_text_edit_op(scratch.arena, op, edit->buffer, sizeof(edit->buffer), &edit->size, &edit->cursor, &edit->mark);
    }
    else if(completed.size != 0)
    {
      edit->size = Min(completed.size, sizeof(edit->buffer));
      MemoryCopy(edit->buffer, completed.str, edit->size);
    }
  }
  uishell_list_save_edits(list, end);
  scratch_end(scratch);
  return 1;
}

////////////////////////////////
//~ Choosing a row

// Gives the row to the command whose argument is asked for, or runs or opens
// it when none is.
internal void
uishell_list_choose(UIShell_List *list, WheelhouseListRow *row)
{
  Temp scratch = scratch_begin(0, 0);
  String8 id = push_str8_copy(scratch.arena, uishell_list_string(row->id));
  B32 asked = rd_view_query_cmd().size != 0;
  switch(row->kind)
  {
    default:{}break;
    case WHEELHOUSE_LIST_COMMAND:
    {
      UIShell_RegsScope(.cmd_name = id)
      {
        // A palette is a temporary View: a View's command runs on the one it
        // was opened from, as complete_query does.
        CFG_Node *view = rd_cfg_from_view(uishell_regs()->view);
        RD_WindowState *ws = rd_window_state_from_cfg(cfg_node_from_id(uishell_regs()->window));
        if(!asked && cfg_node_child_from_string(view, str8_lit("lister")) != &cfg_nil_node && ws->query_regs != 0)
        { uishell_regs()->view = ws->query_regs->view; }
        if(!asked) { uishell_cmd("run_command"); }
        else { uishell_cmd("complete_query"); }
      }
      if(!asked) { uishell_cmd("complete_query"); }
    }break;
    case WHEELHOUSE_LIST_PROJECT:
    {
      UIShell_RegsScope(.cfg = row->owner) { if(asked) { uishell_cmd("complete_query"); } else { uishell_cmd("open_recent_project"); } }
      if(!asked) { uishell_cmd("complete_query"); }
    }break;
    case WHEELHOUSE_LIST_FOLDER:
    {
      UIShell_RegsScope(.string = push_str8f(scratch.arena, "%S/", id)) { uishell_cmd("update_query"); }
    }break;
    case WHEELHOUSE_LIST_FILE:
    {
      UIShell_RegsScope(.file_path = id) { if(asked) { uishell_cmd("complete_query"); } else { uishell_cmd("open"); } }
      if(!asked) { uishell_cmd("complete_query"); }
    }break;
    case WHEELHOUSE_LIST_THEME:
    case WHEELHOUSE_LIST_VIEW:
    case WHEELHOUSE_LIST_TABLE:
    if(asked)
    {
      UIShell_RegsScope(.string = id) { uishell_cmd("complete_query"); }
    }break;
  }
  scratch_end(scratch);
}

////////////////////////////////
//~ The `watch` View

// What a row is as an item of the overlay it is in: what it stands for,
// never what it displays (docs/protocol/automation-endpoint.md).
internal String8
uishell_list_item_key(Arena *arena, WheelhouseListRow *row)
{
  String8 id = uishell_list_string(row->id);
  switch(row->kind)
  {
    default:
    case WHEELHOUSE_LIST_COMMAND: { return push_str8f(arena, "command/%S", id); }
    case WHEELHOUSE_LIST_SETTING: { return push_str8f(arena, "setting/%S/%S", cfg_node_from_id(row->owner)->string, id); }
    case WHEELHOUSE_LIST_PROJECT: { return push_str8f(arena, "project/%S", id); }
    case WHEELHOUSE_LIST_NOTICE:  { return push_str8f(arena, "notice/%S", id); }
    case WHEELHOUSE_LIST_THEME:   { return push_str8f(arena, "theme/%S", id); }
    case WHEELHOUSE_LIST_VIEW:    { return push_str8f(arena, "view/%S", id); }
    case WHEELHOUSE_LIST_TABLE:   { return push_str8f(arena, "table/%S", id); }
    case WHEELHOUSE_LIST_FOLDER:
    case WHEELHOUSE_LIST_FILE:    { return push_str8f(arena, "file/%S", id); }
  }
}

internal UIShell_ListRow
uishell_list_row_parts(Arena *arena, WheelhouseListRow *row, String8 query)
{
  UIShell_ListRow parts =
  {
    .label = uishell_list_string(row->label),
    .about = uishell_list_string(row->about),
    .value = uishell_list_string(row->value),
    .query = query,
    .depth = row->depth,
    .open = row->open,
    .code = row->code,
    .along = row->along,
    .from = uishell_list_string(row->from),
    .here = (UIShell_ListHere)row->here,
    .reverts = row->reverts,
    .writes_code_default = row->declared && row->reverts,
  };
  String8 id = uishell_list_string(row->id);
  switch(row->kind)
  {
    default:{}break;
    case WHEELHOUSE_LIST_COMMAND:
    {
      parts.icon = rd_icon_kind_from_code_name(id);
      parts.bindings = id;
    }break;
    case WHEELHOUSE_LIST_THEME: { parts.icon = RD_IconKind_Palette; }break;
    case WHEELHOUSE_LIST_TABLE:
    {
      parts.icon = RD_IconKind_Grid;
      parts.detail = uishell_list_subscription_name(row->owner);
      parts.opens_apart = str8_match(rd_view_query_cmd(), str8_lit("open_table"), 0);
    }break;
    case WHEELHOUSE_LIST_NOTICE: { parts.icon = RD_IconKind_WarningBig; parts.bad = 1; }break;
    case WHEELHOUSE_LIST_PROJECT: { parts.icon = rd_icon_kind_from_code_name(str8_lit("recent_project")); }break;
    case WHEELHOUSE_LIST_FOLDER:
    case WHEELHOUSE_LIST_FILE:
    {
      parts.icon = row->kind == WHEELHOUSE_LIST_FOLDER ? RD_IconKind_FolderClosedFilled : RD_IconKind_FileOutline;
      parts.opens = row->kind == WHEELHOUSE_LIST_FOLDER;
      parts.detail = str8_chop_last_slash(id);
      parts.query = str8_skip_last_slash(query);
    }break;
  }
  switch(row->control)
  {
    default:{}break;
    case WHEELHOUSE_LIST_TEXT:   { parts.control = UIShell_ListControl_Text; }break;
    case WHEELHOUSE_LIST_SWITCH: { parts.control = UIShell_ListControl_Switch; }break;
    case WHEELHOUSE_LIST_SLIDER: { parts.control = UIShell_ListControl_Slider; }break;
    case WHEELHOUSE_LIST_FROM_HOST:
    {
      parts.label = push_str8f(arena, "%S: %S", parts.label, uishell_runtime_setting(arena, cfg_node_from_id(row->owner), uishell_list_string(row->host)).value);
    }break;
    case WHEELHOUSE_LIST_HOST_ACTION:
    {
      UIShell_RuntimeSetting setting = uishell_runtime_setting(arena, cfg_node_from_id(row->owner), uishell_list_string(row->host));
      parts.control = UIShell_ListControl_Action;
      parts.action = setting.action;
      parts.refused = setting.command.size == 0;
    }break;
  }
  return parts;
}

WH_VIEW_UI_FUNCTION_DEF(watch)
{
  Rng2F32 rect = ctx->rect;
  Temp scratch = scratch_begin(0, 0);
  CFG_Node *view = rd_cfg_from_view(uishell_regs()->view);
  RD_ViewState *vs = rd_view_state_from_view(uishell_regs()->view);
  UIShell_List *list = uishell_list_from_view(view);
  UI_ScrollPt2 scroll = rd_view_scroll_pos();
  B32 is_lister = (cfg_node_child_from_string(view, str8_lit("lister")) != &cfg_nil_node);
  B32 completes = (cfg_node_child_from_string(view, str8_lit("autocomplete")) != &cfg_nil_node);
  B32 single_click = (cfg_node_child_from_string(view, str8_lit("activate_with_single_click")) != &cfg_nil_node);
  F32 row_height = ui_top_px_height();
  Vec2F32 dim = dim_2f32(rect);
  S64 shown_rows = (S64)(dim.y/row_height);

  //- The keys.
  B32 moved = 0;
  UI_Focus(UI_FocusKind_On) if(ui_is_focus_active())
  {
    for(UI_Event *evt = 0; ui_next_event(&evt);)
    {
      B32 taken = 0;
      size_t chosen = 0;
      WheelhouseListRow row = {0};
      B32 editing = list->edit_count != 0;
      if(!editing && is_lister && evt->kind == UI_EventKind_Press && evt->slot == UI_EventActionSlot_Accept &&
         wheelhouse_list_chosen(list->core, &chosen) && wheelhouse_list_row(list->core, chosen, &row))
      {
        taken = 1;
        uishell_list_choose(list, &row);
      }
      if(!editing && (evt->kind == UI_EventKind_Text || evt->flags & UI_EventFlag_Paste ||
                      (evt->kind == UI_EventKind_Press && evt->slot == UI_EventActionSlot_Edit)))
      {
        uishell_list_begin_edit(list);
      }
      if(list->edit_count != 0)
      {
        rd_state->text_edit_mode = 1;
        taken = uishell_list_edit_event(list, evt) || taken;
        list = uishell_list_from_view(view);
      }
      if(list->edit_count == 0 && !(evt->flags & (UI_EventFlag_Delete|UI_EventFlag_Reorder)))
      {
        B32 extend = !!(evt->flags & UI_EventFlag_KeepMark);
        S64 page = Max(1, shown_rows - 3), delta = evt->delta_2s32.y;
        S64 whole = (S64)wheelhouse_list_count(list->core)*(evt->delta_2s32.x > 0 ? 1 : evt->delta_2s32.x < 0 ? -1 : 0);
        B32 moves = 1;
        switch(evt->delta_unit)
        {
          default: { moves = 0; }break;
          case UI_EventDeltaUnit_Char:  { if(delta != 0) { wheelhouse_list_step(list->core, delta, extend); } }break;
          case UI_EventDeltaUnit_Word:
          case UI_EventDeltaUnit_Line:
          case UI_EventDeltaUnit_Page:  { if(delta != 0) { wheelhouse_list_page(list->core, delta > 0 ? page : -page, extend); } }break;
          case UI_EventDeltaUnit_Whole: { if(whole != 0) { wheelhouse_list_page(list->core, whole, extend); } }break;
        }
        moved |= moves;
        taken |= moves;
      }
      if(taken) { ui_eat_event(evt); }
    }
  }

  //- The selection, kept in sight.
  U64 count = wheelhouse_list_count(list->core);
  WheelhouseListSelection selection = {0};
  wheelhouse_list_selected(list->core, &selection);
  if(moved && selection.end != 0)
  {
    S64 row = (S64)selection.cursor;
    S64 above = Min(0, row - (scroll.y.idx + 1)), below = Max(0, row + 3 - (scroll.y.idx + 1 + shown_rows));
    ui_scroll_pt_target_idx(&scroll.y, (U64)Clamp(0, scroll.y.idx + above + below, (S64)count));
  }
  if(completes && selection.end == selection.first + 1)
  {
    WheelhouseListRow row = {0};
    wheelhouse_list_row(list->core, selection.cursor, &row);
    ui_set_autocomplete_string(push_str8_copy(ui_build_arena(), uishell_list_string(row.label)));
  }

  //- The rows. What one does is kept for after them, as it may change them.
  typedef enum RowAct { RowAct_None, RowAct_Press, RowAct_Choose, RowAct_Open, RowAct_Run, RowAct_Move, RowAct_Revert, RowAct_Here, RowAct_WriteDefault, RowAct_OpenApart } RowAct;
  RowAct act = RowAct_None;
  WheelhouseListRow act_row = {0};
  U64 act_index = 0;
  F32 act_along = 0;
  B32 pressed = 0;
  Rng1S64 visible = {0};
  F32 width = dim_2f32(ui_scroll_region_layout(ui_scroll_region_params(r2f32p(0, 0, dim.x, dim.y), UI_ScrollAxisPolicy_Off, UI_ScrollAxisPolicy_Always)).viewport).x;
  UI_ScrollListParams params = {.flags = UI_ScrollListFlag_All, .row_height_px = row_height, .dim_px = dim, .item_range = r1s64(0, (S64)count)};
  UI_ScrollListSignal scroll_sig = {0};
  UI_Focus(UI_FocusKind_On) UI_ScrollList(&params, &scroll.y, 0, 0, &visible, &scroll_sig) UI_Focus(UI_FocusKind_Null)
  {
    ui_set_next_pref_height(ui_children_sum(1));
    ui_set_next_child_layout_axis(Axis2_Y);
    UI_Parent(ui_build_box_from_string(0, str8_lit("table"))) for(U64 i = (U64)visible.min; i < count && i <= (U64)visible.max; i += 1)
    {
      WheelhouseListRow row = {0};
      wheelhouse_list_row(list->core, i, &row);
      B32 selected = selection.first <= i && i < selection.end;
      UIShell_ListEdit *edit = uishell_list_edit_from_key(list, row.key);
      UIShell_ListRow parts = uishell_list_row_parts(scratch.arena, &row, list->query);
      parts.shaded = i & 1;
      parts.last = i + 1 == count;
      parts.selected = selected;
      if(edit != 0) { parts.field = (UIShell_ListField){edit->buffer, sizeof(edit->buffer), &edit->size, &edit->cursor, &edit->mark}; }
      UIShell_ListRowSignal sig = {0};
      UI_PrefWidth(ui_px(width, 1)) UI_PrefHeight(ui_px(row_height, 1)) { sig = uishell_list_row(&parts, push_str8f(scratch.arena, "row_%I64x", row.key)); }
      uishell_placement_item(uishell_list_item_key(scratch.arena, &row), uishell_list_string(row.label), selected);
      if(edit != 0 && list->edit_count == 1 && str8_match(uishell_list_string(row.id), str8_lit("theme"), 0) && txt_pt_match(edit->cursor, edit->mark))
      { rd_set_completion(sig.field, str8_lit("query:themes"), str8(edit->buffer, edit->size)); }

      RowAct row_act = RowAct_None;
      if(ui_pressed(sig.row)) { pressed = 1; row_act = RowAct_Press; }
      if(ui_double_clicked(sig.row) || (single_click && ui_pressed(sig.row)) || (row.kind == WHEELHOUSE_LIST_COMMAND && !is_lister && ui_clicked(sig.row)) || sig.row.f & UI_SignalFlag_KeyboardPressed || sig.edits) { row_act = RowAct_Choose; }
      if(sig.opens)       { row_act = RowAct_Open; }
      if(sig.runs)        { row_act = RowAct_Run; }
      if(sig.moves)       { row_act = RowAct_Move; }
      if(sig.reverts)     { row_act = RowAct_Revert; }
      if(sig.here)        { row_act = RowAct_Here; }
      if(sig.opens_apart) { row_act = RowAct_OpenApart; }
      if(sig.writes_code_default) { row_act = RowAct_WriteDefault; }
      if(row_act != RowAct_None) { act = row_act; act_row = row; act_index = i; act_along = sig.along; }
    }
  }

  //- What a row did.
  if(act != RowAct_None)
  {
    CFG_Node *owner = cfg_node_from_id(act_row.owner);
    String8 id = push_str8_copy(scratch.arena, uishell_list_string(act_row.id));
    switch(act)
    {
      case RowAct_None:{}break;
      case RowAct_Press:
      case RowAct_Choose:
      {
        if(list->edit_count != 0 && uishell_list_edit_from_key(list, act_row.key) == 0) { uishell_list_save_edits(list, UIShell_ListEditEnd_Finish); }
        if(list->edit_count == 0) { wheelhouse_list_select(list->core, act_index, 0); }
        if(act == RowAct_Choose)
        {
          ui_kill_action();
          if(uishell_list_row_edits(&act_row)) { if(list->edit_count == 0) { uishell_list_begin_edit(list); } }
          // The field that completes from this list takes the row, as from Return.
          else if(completes) { uishell_cmd("accept"); }
          else { uishell_list_choose(list, &act_row); }
        }
      }break;
      case RowAct_Open:
      {
        wheelhouse_list_set_open(list->core, act_row.key, !act_row.open);
        list->stale = 1;
      }break;
      case RowAct_OpenApart:
      {
        uishell_cmd("open_table_workspace", .string = id);
        uishell_cmd("cancel_query");
      }break;
      case RowAct_Run:
      {
        UIShell_RuntimeSetting setting = uishell_runtime_setting(scratch.arena, owner, uishell_list_string(act_row.host));
        UIShell_RegsScope(.tab = rd_view_address_from_cfg(owner), .view = rd_view_address_from_cfg(owner), .cfg = owner->id)
        { uishell_push_cmd_current(setting.command); }
      }break;
      case RowAct_Move:
      {
        WheelhouseText saves = {0};
        if(wheelhouse_list_moved(list->core, act_index, act_along, &saves)) { rd_cfg_setting_change(owner, id, uishell_change_along(), uishell_list_string(saves)); }
      }break;
      case RowAct_Revert: { rd_cfg_setting_write(owner, id, str8_zero()); }break;
      case RowAct_Here: { rd_user_setting_differs(owner, id, act_row.here == WHEELHOUSE_LIST_HERE_CAN_DIFFER); }break;
      case RowAct_WriteDefault:
      {
        RD_TweakNode *tweak = rd_tweak_node_lookup(id);
        WheelhouseSettingQuery query = rd_setting_query_from_cfg(id, owner);
        if(tweak != 0) { query.declared = &tweak->default_value; }
        if(tweak != 0 && rd_tweak_write_default_to_source(tweak, rd_setting_read(&query, WHEELHOUSE_SETTING_AMOUNT).amount))
        { rd_cfg_setting_write(owner, id, str8_zero()); }
      }break;
    }
    rd_request_frame();
  }

  if(pressed) { uishell_cmd("focus_panel"); }
  vs->contents_are_focused = list->edit_count != 0;
  rd_store_view_scroll_pos(scroll);
  scratch_end(scratch);
}
