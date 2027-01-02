// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef UISHELL_DISPATCH_H
#define UISHELL_DISPATCH_H

// The window made because the user file had none to restore (uishell_main.c).
global CFG_ID uishell_opened_afresh;

// Which of a bucket's top-level nodes a file holds. The user file holds this
// device's settings; its windows are the Dashboard's Presentation State,
// in its own file (uishell_dashboard.c).
typedef enum UIShell_ConfigPart
{
  UIShell_ConfigPart_All,
  UIShell_ConfigPart_Settings,
  UIShell_ConfigPart_Windows,
}
UIShell_ConfigPart;

internal B32
uishell_replace_file(Arena *arena, String8 path, String8 data)
{
  B32 exists = (properties_from_file_path(path).created != 0);
  String8 temp_path = push_str8f(arena, "%S.temp", path);
  String8 overwritten_path = push_str8f(arena, "%S.old", path);
  B32 temp_write_good = write_data_to_file_path(temp_path, data);
  B32 old_del_good    = (temp_write_good && delete_file_at_path(overwritten_path));
  B32 old_move_good   = (temp_write_good && (!exists || move_file_path(overwritten_path, path)));
  B32 new_move_good   = (old_move_good && move_file_path(path, temp_path));
  if(new_move_good && exists)
  {
    delete_file_at_path(overwritten_path);
  }
  else if(!new_move_good && old_move_good && exists)
  {
    move_file_path(path, overwritten_path);
  }
  return new_move_good;
}

// `bucket_name`'s `part` as a file at `dst_path` has it.
internal String8
uishell_config_data(Arena *arena, String8 dst_path, String8 bucket_name, UIShell_ConfigPart part)
{
  CFG_Node *tree_root = cfg_node_child_from_string(cfg_node_root(), bucket_name);
  String8List strings = {0};
  for(CFG_Node *child = tree_root->first; child != &cfg_nil_node; child = child->next)
  {
    B32 is_window = str8_match(child->string, str8_lit("window"), 0);
    if((part == UIShell_ConfigPart_Settings && is_window) || (part == UIShell_ConfigPart_Windows && !is_window)) { continue; }
    // The Dashboard's windows leave each workspace's arrangement to
    // the core's records, keeping only this device's part of it.
    String8 root_path = str8_chop_last_slash(dst_path);
    str8_list_push(arena, &strings, part == UIShell_ConfigPart_Windows ?
                   uishell_workspace_store_window_text(arena, root_path, child) :
                   cfg_string_from_tree(arena, root_path, child));
  }
  return str8_list_join(arena, &strings, 0);
}

// Writes `data` to `dst_path` as a `kind` file.
internal void
uishell_write_config_data(Arena *arena, String8 dst_path, String8 kind, String8 data)
{
  if(dst_path.size == 0) { return; }
  uishell_replace_file(arena, dst_path, push_str8f(arena, "%s%s %S file\n\n%S", RD_APP_CONFIG_MAGIC, BUILD_VERSION_STRING_LITERAL, kind, data));
}

// Notes what the user file at `path` has of this device's settings.
internal void
uishell_user_file_note(String8 path, String8 settings)
{
  UIShell_Dashboard *d = &uishell_dashboard;
  if(!d->user_file_arena) { d->user_file_arena = arena_alloc(); }
  arena_clear(d->user_file_arena);
  d->user_file_path = push_str8_copy(d->user_file_arena, path);
  d->user_file_settings = push_str8_copy(d->user_file_arena, settings);
}

internal B32
uishell_dispatch_config_command(String8 name)
{
  B32 result = 1;
  
  if(str8_match(name, str8_lit("user_settings"), 0)) { uishell_template_show(str8_lit("settings"), str8_lit("t:settings")); }
  else if(str8_match(name, str8_lit("project_settings"), 0))
  { uishell_view_place_go(uishell_template_show(str8_lit("settings"), str8_lit("t:settings")), str8_lit("project")); }
  else if(str8_match(name, str8_lit("find_setting"), 0))
  {
    UIShell_RegsScope(.expr = str8_lit("query:user_settings"), .do_big_rows = 1, .do_lister = 1)
    {
      uishell_push_cmd_current(str8_lit("push_query"));
    }
  }
  else if(str8_match(name, str8_lit("add_flotilla_subscription"), 0))
  {
    String8 publication = str8_skip_chop_whitespace(uishell_regs()->string);
    if(str8_match(publication, str8_lit("default"), 0)) { publication = str8_zero(); }
    if(str8_find_needle(publication, 0, str8_lit("://"), 0) < publication.size)
    { log_user_errorf("Wheelhouse no longer reads a daemon over ssh: subscribe to its host's Tender publication, tender/<fingerprint>:flotilla/http/<fleet>/<home>, instead."); }
    else if(uishell_subscription_from_text(publication.size ? publication : str8_lit("default")))
    { log_user_errorf("The Dashboard already subscribes to %S.", publication.size ? publication : str8_lit("Flotilla's own daemon")); }
    else { uishell_subscription_add(str8_lit("flotilla"), publication); }
  }
  else if(str8_match(name, str8_lit("connect"), 0))
  {
    uishell_template_show(str8_lit("settings"), str8_lit("t:fleets"));
  }
  else if(str8_match(name, str8_lit("install_command_line_tools"), 0))
  {
    uishell_suite_link_tools();
  }
  else if(str8_match(name, str8_lit("retry_subscriptions"), 0))
  {
    uishell_subscriptions_retry();
  }
  else if(str8_match(name, str8_lit("remove_subscription"), 0))
  {
    UIShell_Subscription *subscription = uishell_subscription_from_text(uishell_regs()->string);
    if(subscription) { uishell_subscription_remove(subscription); }
    else { log_user_errorf("The Dashboard has no subscription \"%S\".", uishell_regs()->string); }
  }
  else if(str8_match(name, str8_lit("open_recent_project"), 0))
  {
    CFG_Node *cfg = cfg_node_from_id(uishell_regs()->cfg);
    CFG_Node *path = cfg_node_child_from_string(cfg, str8_lit("path"));
    if(str8_match(cfg->string, str8_lit("recent_project"), 0) &&
       path->first->string.size != 0)
    {
      UIShell_RegsScope(.file_path = path->first->string)
      {
        uishell_push_cmd_current(str8_lit("open_project"));
      }
    }
  }
  else if(str8_match(name, str8_lit("open_user"), 0) ||
          str8_match(name, str8_lit("open_project"), 0))
  {
    Temp scratch = scratch_begin(0, 0);
    B32 is_user = str8_match(name, str8_lit("open_user"), 0);
    B32 is_project = str8_match(name, str8_lit("open_project"), 0);
    String8 file_root_key = is_user ? str8_lit("user") : is_project ? str8_lit("project") : str8_lit("other");
    CFG_Node *file_root = cfg_node_child_from_string(cfg_node_root(), file_root_key);
    
    String8 file_path = uishell_regs()->file_path;
    String8 file_data = data_from_file_path(scratch.arena, file_path);
    FileProperties file_props = properties_from_file_path(file_path);
    
    B32 file_is_okay = 0;
    {
      String8 stored_path = is_user ? rd_state->user_path : rd_state->project_path;
      String8 app_cfg_magic = str8_lit(RD_APP_CONFIG_MAGIC);
      file_is_okay = ((file_props.size == 0 && file_props.created == 0) ||
                      str8_match(file_path, stored_path, 0) ||
                      stored_path.size == 0 ||
                      str8_match(str8_prefix(file_data, app_cfg_magic.size), app_cfg_magic, 0));
    }
    
    String8 file_version = {0};
    if(file_is_okay && file_props.size != 0)
    {
      file_version = str8_skip(file_data, 10);
      U64 line_end = str8_find_needle(file_version, 0, str8_lit("\n"), 0);
      file_version = str8_prefix(file_version, line_end);
      U64 first_space = str8_find_needle(file_version, 0, str8_lit(" "), 0);
      file_version = str8_prefix(file_version, first_space);
      file_version = str8_skip_chop_whitespace(file_version);
    }
    
    if(!file_is_okay)
    {
      log_user_errorf("\"%S\" appears to refer to an existing file which is not a uishell config file. This would overwrite the file.", file_path);
    }
    
    if(file_is_okay)
    {
      cfg_node_release_all_children(rd_state->cfg, file_root);
    }
    
    CFG_NodePtrList file_cfg_list = {0};
    if(file_is_okay)
    {
      file_cfg_list = cfg_node_ptr_list_from_string(scratch.arena, rd_state->cfg, str8_chop_last_slash(file_path), file_data);
    }
    
    if(file_is_okay)
    {
      if(is_user)
      {
        arena_clear(rd_state->user_path_arena);
        rd_state->user_path = str8_copy(rd_state->user_path_arena, file_path);
      }
      else if(is_project)
      {
        arena_clear(rd_state->project_path_arena);
        rd_state->project_path = str8_copy(rd_state->project_path_arena, file_path);
      }
    }
    
    if(file_is_okay)
    {
      for(CFG_NodePtrNode *n = file_cfg_list.first; n != 0; n = n->next)
      {
        cfg_node_insert_child(rd_state->cfg, file_root, file_root->last, n->v);
      }
    }
    if(file_is_okay && is_user)
    {
      uishell_you_open(file_root);
      uishell_dashboard_load_windows(file_root, file_path);
      uishell_user_file_note(file_path, uishell_config_data(scratch.arena, file_path, file_root_key, UIShell_ConfigPart_Settings));
    }
    
    // Repair loaded placements before selection/layout readers retain nodes.
    if(file_is_okay) { rd_dock_restore_layouts(); }

    if(file_is_okay && is_user)
    {
      CFG_NodePtrList all_user_windows = cfg_node_child_list_from_string(scratch.arena, file_root, str8_lit("window"));
      if(all_user_windows.count == 0)
      {
        WM_Monitor monitor   = wm_primary_monitor();
        Vec2F32 monitor_dim  = wm_dim_from_monitor(monitor);
        F32 monitor_dpi      = wm_dpi_from_monitor(monitor);
        Vec2F32 window_dim   = v2f32(monitor_dim.x*4/5, monitor_dim.y*4/5);
        if(window_dim.x == 0 || window_dim.y == 0)
        {
          window_dim = v2f32(1280, 720);
        }
        CFG_Node *new_window = cfg_node_new(rd_state->cfg, file_root, str8_lit("window"));
        CFG_Node *size = cfg_node_new(rd_state->cfg, new_window, str8_lit("size"));
        cfg_node_newf(rd_state->cfg, size, "%f", window_dim.x);
        cfg_node_newf(rd_state->cfg, size, "%f", window_dim.y);
        F32 line_height_guess = 11.f * (monitor_dpi / 96.f);
        F32 num_lines_in_monitor_height = monitor_dim.y / line_height_guess;
        String8 reset_cmd = num_lines_in_monitor_height < 100 ? str8_lit("reset_to_compact_panels") : str8_lit("reset_to_default_panels");
        uishell_opened_afresh = new_window->id;
        UIShell_RegsScope(.window = new_window->id)
        {
          uishell_push_cmd_current(reset_cmd);
        }
      }
    }
    
    if(file_is_okay && is_user && !uishell_regs()->non_graphical)
    {
      uishell_push_cmd_current(str8_lit("record_user_as_last_opened"));
    }
    
    if(file_is_okay && is_project)
    {
      uishell_push_cmd_current(str8_lit("record_project_in_user"));
    }
    
    if(file_is_okay && is_project)
    {
      CFG_NodePtrList windows = cfg_node_top_level_list_from_string(scratch.arena, str8_lit("window"));
      for(CFG_NodePtrNode *n = windows.first; n != 0; n = n->next)
      {
        UIShell_ControlledSplit root_controlled_split = uishell_root_controlled_split_from_window(scratch.arena, n->v);
        UIShell_WorkspaceMount *workspace_mount = uishell_controlled_split_selected_mount(&root_controlled_split);
        RD_PanelTree panels = workspace_mount->panel_tree;
        for(RD_PanelNode *panel = panels.root; panel != &rd_nil_panel_node; panel = rd_panel_node_rec__depth_first_pre(panels.root, panel).next)
        {
          if(rd_view_is_project_filtered(panel->selected_tab))
          {
            RD_ViewAddress fallback_tab = rd_nil_view_address;
            for(RD_ViewAddressNode *tab_n = panel->tabs.first; tab_n != 0; tab_n = tab_n->next)
            {
              if(!rd_view_is_project_filtered(tab_n->v))
              {
                fallback_tab = tab_n->v;
                break;
              }
            }
            UIShell_RegsScope(.panel = panel->address, .tab = fallback_tab)
            {
              uishell_push_cmd_current(str8_lit("focus_tab"));
            }
          }
        }
      }
    }
    
    if(is_project)
    {
      String8 new_current_dir = str8_chop_last_slash(uishell_regs()->file_path);
      if(new_current_dir.size != 0)
      {
        UIShell_RegsScope(.file_path = new_current_dir)
        {
          uishell_push_cmd_current(str8_lit("set_current_path"));
        }
      }
    }
    scratch_end(scratch);
  }
  else if(str8_match(name, str8_lit("new_user"), 0))
  {
    UIShell_RegsScope(.file_path = str8_zero())
    {
      uishell_push_cmd_current(str8_lit("open_user"));
    }
  }
  else if(str8_match(name, str8_lit("new_project"), 0))
  {
    UIShell_RegsScope(.file_path = str8_zero())
    {
      uishell_push_cmd_current(str8_lit("open_project"));
    }
  }
  else if(str8_match(name, str8_lit("save_user"), 0) ||
          str8_match(name, str8_lit("save_project"), 0))
  {
    B32 is_user = str8_match(name, str8_lit("save_user"), 0);
    String8 new_path = uishell_regs()->file_path;
    B32 file_will_be_overwritten = (properties_from_file_path(new_path).created != 0);
    UI_Key key = ui_key_from_string(ui_key_zero(), str8_lit("save_config_overwrite_confirm"));
    if(file_will_be_overwritten && !uishell_regs()->force_confirm && !ui_key_match(rd_state->popup_key, key))
    {
      rd_state->popup_key = key;
      rd_state->popup_active = 1;
      arena_clear(rd_state->popup_arena);
      MemoryZeroStruct(&rd_state->popup_cmds);
      rd_state->popup_title = push_str8f(rd_state->popup_arena, "Are you sure you want to save to this path?");
      rd_state->popup_desc = push_str8f(rd_state->popup_arena, "The existing file at '%S' will be overwritten.", new_path);
      UIShell_Regs regs = uishell_regs_copy(rd_state->popup_arena, uishell_regs());
      regs.force_confirm = 1;
      uishell_cmd_list_push_new(rd_state->popup_arena, &rd_state->popup_cmds, name, &regs);
    }
    else if(is_user)
    {
      arena_clear(rd_state->user_path_arena);
      rd_state->user_path = push_str8_copy(rd_state->user_path_arena, new_path);
      uishell_push_cmd_current(str8_lit("write_user_data"));
      uishell_push_cmd_current(str8_lit("record_user_as_last_opened"));
    }
    else
    {
      arena_clear(rd_state->project_path_arena);
      rd_state->project_path = push_str8_copy(rd_state->project_path_arena, new_path);
      uishell_push_cmd_current(str8_lit("write_project_data"));
      uishell_push_cmd_current(str8_lit("record_project_in_user"));
    }
  }
  else if(str8_match(name, str8_lit("record_project_in_user"), 0))
  {
    Temp scratch = scratch_begin(0, 0);
    if(uishell_regs()->file_path.size != 0)
    {
      String8 file_path = uishell_regs()->file_path;
      CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
      CFG_NodePtrList recent_projects = cfg_node_child_list_from_string(scratch.arena, user, str8_lit("recent_project"));
      CFG_Node *recent_project = &cfg_nil_node;
      for(CFG_NodePtrNode *n = recent_projects.first; n != 0; n = n->next)
      {
        if(path_match_normalized(rd_path_from_cfg(n->v), file_path))
        {
          recent_project = n->v;
          break;
        }
      }
      if(recent_project == &cfg_nil_node)
      {
        recent_project = cfg_node_new(rd_state->cfg, user, str8_lit("recent_project"));
        CFG_Node *path_root = cfg_node_new(rd_state->cfg, recent_project, str8_lit("path"));
        cfg_node_new(rd_state->cfg, path_root, file_path);
      }
      {
        CFG_Node *root = cfg_node_root();
        CFG_Node *project = cfg_node_child_from_string(root, s("project"));
        CFG_Node *project_name = cfg_node_child_from_string(project, s("name"));
        CFG_Node *recent_project_name_root = cfg_node_child_from_string_or_alloc(rd_state->cfg, recent_project, s("name"));
        cfg_node_new_replace(rd_state->cfg, recent_project_name_root, project_name->first->string);
      }
      cfg_node_unhook(rd_state->cfg, user, recent_project);
      cfg_node_insert_child(rd_state->cfg, user, &cfg_nil_node, recent_project);
      recent_projects = cfg_node_child_list_from_string(scratch.arena, user, str8_lit("recent_project"));
      if(recent_projects.count > 32)
      {
        cfg_node_release(rd_state->cfg, recent_projects.last->v);
      }
    }
    scratch_end(scratch);
  }
  else if(str8_match(name, str8_lit("record_user_as_last_opened"), 0))
  {
    Temp scratch = scratch_begin(0, 0);
    String8 file_path = uishell_regs()->file_path;
    // an explicit --user skips creating the app data folder at startup, so make
    // sure it exists before recording a later interactive open
    String8 app_data_folder = rd_app_data_folder(scratch.arena);
    make_directory(app_data_folder);
    String8 last_user_path = str8f(scratch.arena, "%S/%s", app_data_folder, RD_APP_LAST_USER_FILE_NAME);
    write_data_to_file_path(last_user_path, file_path);
    scratch_end(scratch);
  }
  else if(str8_match(name, str8_lit("write_user_data"), 0))
  {
    Temp scratch = scratch_begin(0, 0);
    UIShell_Dashboard *dashboard = &uishell_dashboard;
    B32 has_dashboard = dashboard->presentation_path.size != 0;
    uishell_you_save();
    String8 settings = uishell_config_data(scratch.arena, rd_state->user_path, str8_lit("user"),
                                           has_dashboard ? UIShell_ConfigPart_Settings : UIShell_ConfigPart_All);
    // An older build may still open the file, so it isn't touched for nothing.
    if(!has_dashboard || !str8_match(dashboard->user_file_path, rd_state->user_path, 0) || !str8_match(dashboard->user_file_settings, settings, 0) ||
       properties_from_file_path(rd_state->user_path).created == 0)
    {
      uishell_write_config_data(scratch.arena, rd_state->user_path, str8_lit("user"), push_str8f(scratch.arena, "%S%S", settings, dashboard->user_file_windows));
      uishell_user_file_note(rd_state->user_path, settings);
    }
    if(has_dashboard)
    {
      uishell_dashboard_save_identity();
      // The presentation file saves none of what nothing has: the windows'
      // and their open workspaces' orphaned Presentation State goes first.
      CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
      for(CFG_Node *window = user->first; window != &cfg_nil_node; window = window->next)
      {
        if(!str8_match(window->string, str8_lit("window"), 0)) { continue; }
        rd_presentation_sweep(window);
        for(CFG_Node *c = window->first; c != &cfg_nil_node; c = c->next) { rd_presentation_sweep(c); }
      }
      uishell_write_config_data(scratch.arena, dashboard->presentation_path, str8_lit("presentation"),
                                uishell_config_data(scratch.arena, dashboard->presentation_path, str8_lit("user"), UIShell_ConfigPart_Windows));
    }
    scratch_end(scratch);
  }
  else if(str8_match(name, str8_lit("write_project_data"), 0))
  {
    Temp scratch = scratch_begin(0, 0);
    uishell_write_config_data(scratch.arena, rd_state->project_path, str8_lit("project"),
                              uishell_config_data(scratch.arena, rd_state->project_path, str8_lit("project"), UIShell_ConfigPart_All));
    scratch_end(scratch);
  }
  else
  {
    result = 0;
  }
  
  return result;
}

internal B32
uishell_dispatch_file_command(String8 name)
{
  B32 result = 1;
  
  if(str8_match(name, str8_lit("set_current_path"), 0))
  {
    CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
    CFG_Node *current_path = cfg_node_child_from_string_or_alloc(rd_state->cfg, user, str8_lit("current_path"));
    cfg_node_new_replace(rd_state->cfg, current_path, uishell_regs()->file_path);
  }
  else if(str8_match(name, str8_lit("open"), 0))
  {
    Temp scratch = scratch_begin(0, 0);
    String8 path = path_absolute_dst_from_relative_dst_src(scratch.arena, uishell_regs()->file_path, get_current_path(scratch.arena));
    FileProperties props = properties_from_file_path(path);
    if(props.created != 0)
    {
      String8 expr = rd_expr_from_file_path(scratch.arena, path);
      UIShell_RegsScope(.string = str8_lit("pending"), .expr = expr)
      {
        uishell_push_cmd_current(str8_lit("build_tab"));
      }
    }
    else
    {
      log_user_errorf("Couldn't open file at \"%S\".", path);
    }
    scratch_end(scratch);
  }
  else if(str8_match(name, str8_lit("show_file_in_explorer"), 0))
  {
    if(uishell_regs()->file_path.size != 0)
    {
      wm_show_in_filesystem_ui(uishell_regs()->file_path);
    }
  }
  else
  {
    result = 0;
  }
  
  return result;
}

internal void uishell_rt_toggle_source(RD_ViewAddress view);
internal void uishell_rt_open_thread(RD_ViewAddress view, String8 thread);
internal void uishell_follow_beside(RD_ViewAddress view);
internal void uishell_terminal_open_view(RD_ViewAddress view);
internal void uishell_table_open_workspace(CFG_Node *window, String8 link);
internal void uishell_template_open(CFG_Node *window, String8 kind, String8 id, String8 name, String8 item);

internal B32
uishell_dispatch_viewer_command(String8 name)
{
  B32 result = 1;

  if(str8_match(name, str8_lit("output"), 0))
  {
    UIShell_RegsScope(.string = str8_lit("text"), .expr = str8_lit("query:output"))
    {
      uishell_push_cmd_current(str8_lit("build_tab"));
    }
  }
  else if(str8_match(name, str8_lit("text"), 0))
  {
    UIShell_RegsScope(.string = str8_lit("text"), .expr = str8_zero())
    {
      uishell_push_cmd_current(str8_lit("build_tab"));
    }
  }
  else if(str8_match(name, str8_lit("binary"), 0))
  {
    UIShell_RegsScope(.string = str8_lit("binary"), .expr = str8_zero())
    {
      uishell_push_cmd_current(str8_lit("build_tab"));
    }
  }
  else if(str8_match(name, str8_lit("terminal"), 0))
  {
    UIShell_RegsScope(.string = str8_lit("terminal"), .expr = str8_zero())
    {
      uishell_push_cmd_current(str8_lit("build_tab"));
    }
  }
  else if(str8_match(name, str8_lit("jackstay"), 0))
  {
    UIShell_RegsScope(.string = str8_lit("jackstay"), .expr = str8_zero())
    {
      uishell_push_cmd_current(str8_lit("build_tab"));
    }
  }
  // A web tab's expression is the page it opens (build_tab): none for the
  // start page, or the address typed, made a URL.
  else if(str8_match(name, str8_lit("web"), 0) || str8_match(name, str8_lit("open_url"), 0))
  {
    Temp scratch = scratch_begin(0, 0);
    String8 url = str8_zero();
    if(str8_match(name, str8_lit("open_url"), 0)) { url = wh_url_from_address(scratch.arena, uishell_regs()->string); }
    UIShell_RegsScope(.string = str8_lit("web"), .expr = url)
    {
      uishell_push_cmd_current(str8_lit("build_tab"));
    }
    scratch_end(scratch);
  }
  else if(str8_match(name, str8_lit("open_table"), 0))
  {
    UIShell_RegsScope(.string = str8_lit("table"), .expr = uishell_regs()->string)
    {
      uishell_push_cmd_current(str8_lit("build_tab"));
    }
  }
  else if(str8_match(name, str8_lit("open_table_workspace"), 0))
  {
    uishell_table_open_workspace(cfg_node_from_id(uishell_regs()->window), uishell_regs()->string);
  }
  else if(str8_match(name, str8_lit("open_home"), 0))
  {
    uishell_template_open(cfg_node_from_id(uishell_regs()->window), str8_lit("home"), str8_zero(), str8_zero(), str8_zero());
  }
  else if(str8_match(name, str8_lit("open_inbox"), 0))
  {
    uishell_template_open(cfg_node_from_id(uishell_regs()->window), str8_lit("inbox"), str8_zero(), str8_zero(), str8_zero());
  }
  else if(str8_match(name, str8_lit("follow_selection"), 0))
  {
    uishell_follow_beside(uishell_regs()->view);
  }
  else if(str8_match(name, str8_lit("terminal_open_view"), 0))
  {
    uishell_terminal_open_view(uishell_regs()->view);
  }
  else if(str8_match(name, str8_lit("toggle_markdown_source"), 0))
  {
    uishell_rt_toggle_source(uishell_regs()->view);
  }
  else if(str8_match(name, str8_lit("open_conversation_thread"), 0))
  {
    uishell_rt_open_thread(uishell_regs()->view, uishell_regs()->string);
  }
  else if(str8_match(name, str8_lit("scroll_region_fixture"), 0))
  {
    UIShell_RegsScope(.string = str8_lit("scroll_region_fixture"), .expr = str8_zero())
    {
      uishell_push_cmd_current(str8_lit("build_tab"));
    }
  }
  else if(str8_match(name, str8_lit("terminal_fixture"), 0))
  {
    UIShell_RegsScope(.string = str8_lit("terminal_fixture"), .expr = str8_zero())
    {
      uishell_push_cmd_current(str8_lit("build_tab"));
    }
  }
  else
  {
    result = 0;
  }

  return result;
}

internal void
uishell_register_app_cmd_packs(void)
{
  local_persist UIShell_CmdPack app_file_pack =
  {
    .name = str8_lit_comp("app_file"),
    .cmd_count = uishell_app_file_cmd_pack_cmd_count,
    .cmd_info_from_index = uishell_app_file_cmd_pack_cmd_info_from_index,
    .cmd_info_from_string = uishell_app_file_cmd_pack_cmd_info_from_string,
    .menu_specs = uishell_app_file_menu_specs,
    .dispatch = uishell_dispatch_file_command,
  };
  local_persist UIShell_CmdPack app_config_pack =
  {
    .name = str8_lit_comp("app_config"),
    .cmd_count = uishell_app_config_cmd_pack_cmd_count,
    .cmd_info_from_index = uishell_app_config_cmd_pack_cmd_info_from_index,
    .cmd_info_from_string = uishell_app_config_cmd_pack_cmd_info_from_string,
    .dispatch = uishell_dispatch_config_command,
  };
  local_persist UIShell_CmdPack app_viewer_pack =
  {
    .name = str8_lit_comp("app_viewer"),
    .cmd_count = uishell_app_viewer_cmd_pack_cmd_count,
    .cmd_info_from_index = uishell_app_viewer_cmd_pack_cmd_info_from_index,
    .cmd_info_from_string = uishell_app_viewer_cmd_pack_cmd_info_from_string,
    .dispatch = uishell_dispatch_viewer_command,
  };

  uishell_register_cmd_pack(&app_file_pack);
  uishell_register_cmd_pack(&app_config_pack);
  uishell_register_cmd_pack(&app_viewer_pack);
}

#define UISHELL_APP_SAVE_BEFORE_EXIT() do \
{ \
  uishell_push_cmd_current(str8_lit("write_user_data")); \
  uishell_push_cmd_current(str8_lit("write_project_data")); \
} while(0)

// Writes at once, not by commands: a command asks for frames, and nothing
// drawn changes as the files are written (#5391).
#define UISHELL_APP_AUTOSAVE() do \
{ \
  uishell_dispatch_config_command(str8_lit("write_user_data")); \
  uishell_dispatch_config_command(str8_lit("write_project_data")); \
} while(0)

#define UISHELL_APP_OPEN_DASHBOARD(cmd_line) uishell_dashboard_open_from_cmd_line(cmd_line)

// The user file a launch opens; its settings load in the first frame, but
// the Automation Endpoint is settled before then (uishell_main.c).
global String8 uishell_launch_user_path;

#define UISHELL_APP_INITIAL_LOAD(user_path, project_path) do \
{ \
  uishell_launch_user_path = push_str8_copy(rd_state->arena, (user_path)); \
  uishell_cmd("open_user", .file_path = (user_path), .non_graphical = 1); \
  if((project_path).size != 0) \
  { \
    uishell_cmd("open_project", .file_path = (project_path)); \
  } \
} while(0)

#define UISHELL_APP_REGISTER_CMD_PACKS() uishell_register_app_cmd_packs()

// Invocations over the Automation Endpoint (uishell_automation.c).
internal B32 uishell_automation_admit(String8 name, UIShell_Regs *regs);
internal void uishell_automation_ran(U64 ticket, String8 errors);
#define UISHELL_APP_AUTOMATION_ADMIT(name, regs) uishell_automation_admit((name), (regs))
#define UISHELL_APP_AUTOMATION_RAN(ticket, errors) uishell_automation_ran((ticket), (errors))

#endif // UISHELL_DISPATCH_H
