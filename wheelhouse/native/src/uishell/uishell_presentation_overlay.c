// Native presentation controls. See tools/prism-overview/CONTROL-PARITY.md.
internal B32
wh_requires_prism(WheelhouseText layout)
{
  return wh_style_is(layout,"globe") || wh_style_is(layout,"wall") ||
         wh_style_is(layout,"scatter3d") || wh_style_is(layout,"islands");
}

internal U32
wh_world_mode(UIShell_Overview *o)
{
  if(!o->state->prism_requested){return 0;}
  return wh_style_is(o->style.top,"scatter3d") ? 1 : wh_style_is(o->style.top,"islands") ? 2 : 0;
}

internal U32
wh_document_lens(UIShell_Overview *o,B32 fitted)
{
  if(!o->state->prism_requested){return 0;}
  WheelhouseText layout=fitted ? o->style.inside : o->style.top;
  return wh_style_is(layout,"globe") ? 2 : wh_style_is(layout,"wall") ? 1 : 0;
}

internal UI_Box *
wh_plate(Rng2F32 rect, char *key)
{
  ui_set_next_rect(rect);
  ui_set_next_blur_size(12.f);
  UI_Box *panel=0;
  UI_TagF("floating") UI_CornerRadius(10)
    panel=ui_build_box_from_stringf(UI_BoxFlag_DrawBackgroundBlur|UI_BoxFlag_DrawBackground|
          UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawDropShadow|UI_BoxFlag_Clip|
          UI_BoxFlag_MouseClickable|UI_BoxFlag_Scroll|UI_BoxFlag_ScrollPrecise,"###presentation_%s",key);
  return panel;
}

internal void
wh_plate_input(UI_Box *panel, Rng2F32 rect)
{
  ui_signal_from_box(panel);
  for(UI_Event *e=0;ui_next_event(&e);)
    if(e->kind==UI_EventKind_Magnify && contains_2f32(rect,e->pos)){ui_eat_event(e);}
}

internal void
wh_document_actions(UIShell_SidebarState *s,F32 x,F32 y)
{
  if(wh_adjust_cell(x,y,92,str8_lit("Save copy"),4,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_COPY,0,0);}
  if(wh_adjust_cell(x+96,y,71,str8_lit("Update"),5,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_UPDATE,0,0);}
  if(wh_adjust_cell(x+171,y,71,str8_lit("Revert"),6,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_REVERT,0,0);}
}

internal void
wh_presentations_overlay(UIShell_Overview *o,UIShell_OverviewMove *move)
{
  UIShell_SidebarState *s=o->state;
  WheelhouseOverviewFrame *f=o->frame;
  Rng2F32 r=o->region;
  Vec2F32 dim=dim_2f32(r);
  Arena *a=ui_build_arena();
  B32 fitted=f->mode==WHEELHOUSE_OVERVIEW_GROUP;
  B32 workspace=s->book_workspace;
  WheelhousePresentationRow head={0};
  wheelhouse_presentation_row(s->core,~(U64)0,0,&head);
  B32 wide=dim.x>=510 && !workspace;
  F32 width=Min(dim.x-12,wide ? 506.f : 286.f);
  F32 x=r.x0+floor_f32((dim.x-width)*.5f),y=r.y0+8;
  B32 actions=wide && dim.x>=780;
  F32 extra=actions ? 256 : 0;
  x=Min(x,r.x1-6-width-extra);
  F32 start=wide ? 40 : 6;
  F32 end=width-(wide ? 274 : 90);
  Rng2F32 rect=r2f32p(x,y,x+width+extra,y+42);
  UI_Box *bar=wh_plate(rect,"bar");
  UI_Parent(bar)
  {
    if(actions)
    {
      UI_Rect(r2f32p(width+2,9,width+3,33)) UI_BackgroundColor(ui_color_from_name(str8_lit("border")))
      {ui_build_box_from_key(UI_BoxFlag_DrawBackground,ui_key_zero());}
      wh_document_actions(s,width+8,6);
    }
    String8 name=workspace ? (f->view_mode==WHEELHOUSE_OVERVIEW_ROWS ? str8_lit("Workspace rows") : str8_lit("Workspace grid")) :
      uishell_overview_text(a,head.title);
    if(wh_adjust_cell(start,6,end-start,push_str8f(a,"%S%s  ▾",name,!workspace && head.edited ? " *":""),700,s->book_menu==1))
    {s->book_menu=s->book_menu==1 ? 0 : 1;s->book_page=0;rd_request_frame();}
    if(wide && !workspace)
    {
      if(wh_adjust_cell(6,6,30,str8_lit("‹"),701,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_PREV,0,0);}
      if(wh_adjust_cell(end+4,6,30,str8_lit("›"),702,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_NEXT,0,0);}
      String8 layout=uishell_overview_text(a,o->style.top);
      if(!s->prism_requested && wh_requires_prism(o->style.top)){layout=str8_lit("Flat");}
      if(wh_adjust_cell(end+40,6,146,push_str8f(a,fitted ? "Top · %S  ▾" : "Layout · %S  ▾",layout),703,s->book_menu==2))
      {wh_profile_menu(s,0);}
    }
    if(workspace)
    {
      if(wh_adjust_cell(width-84,6,78,str8_lit("Resume"),704,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_RESUME,0,0);}
    }
    else if(wh_adjust_cell(width-84,6,78,str8_lit("Adjust"),704,s->adjust_open))
    {s->adjust_open=!s->adjust_open;s->adjust_pinned=0;s->book_menu=0;rd_request_frame();}
  }
  wh_plate_input(bar,rect);

  if(s->book_menu)
  {
    B32 names=s->book_menu==1;
    B32 menu_actions=names && !workspace && !actions;
    U64 count=o->style.count;
    if(!names)
    {
      count=0;
      while(wheelhouse_presentation_choice(s->core,s->book_level,count).len){count++;}
    }
    U64 slots=Min(count,(U64)Max(1.f,floor_f32((dim.y-158-(menu_actions ? 40 : 0))/34)));
    U64 pages=slots ? (count+slots-1)/slots : 1;
    if(s->book_page>=pages){s->book_page=0;}
    F32 left=x+floor_f32((width-272)/2),top=y+46;
    rect=r2f32p(left,top,left+272,top+42+34*slots+(names?40:0)+(menu_actions?40:0));
    UI_Box *menu=wh_plate(rect,"choices");
    UI_Parent(menu)
    {
      wh_adjust_label(10,names ? str8_lit("Presentations") :
         (s->book_level==0 ? str8_lit("Group layout") : str8_lit("Member layout")),1);
      if(pages>1)
      {
        if(wh_adjust_cell(185,5,36,str8_lit("‹"),710,0)){s->book_page=(s->book_page+pages-1)%pages;}
        if(wh_adjust_cell(224,5,36,str8_lit("›"),711,0)){s->book_page=(s->book_page+1)%pages;}
      }
      WheelhousePresentationRow current={0};
      if(!names){wheelhouse_presentation_row(s->core,s->book_level,0,&current);}
      for(U64 j=0;j<slots;j++)
      {
        U64 i=slots*s->book_page+j;
        if(i>=count){break;}
        U32 selected=0;
        WheelhouseText t=names ? wheelhouse_presentation_name(s->core,i,&selected) :
                                  wheelhouse_presentation_choice(s->core,s->book_level,i);
        String8 label=uishell_overview_text(a,t);
        if(!names){selected=str8_match(label,uishell_overview_text(a,current.profile),0);}
        if(wh_adjust_cell(9,38+34*j,254,label,800+(U32)i,selected && !workspace))
        {
          s->book_menu=0;
          if(!names){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_CHOOSE_PROFILE,s->book_level,i);}
          else if(!selected){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_SELECT,i,0);}
          else if(workspace){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_RESUME,0,0);}
          rd_request_frame();
        }
      }
      if(menu_actions){wh_document_actions(s,15,82+34*slots);}
      if(names) for(U32 i=0;i<2;i++)
      {
        U32 mode=i ? WHEELHOUSE_OVERVIEW_GRID : WHEELHOUSE_OVERVIEW_ROWS;
        if(wh_adjust_cell(9+129*i,44+34*slots,125,i ? str8_lit("Workspace grid") : str8_lit("Workspace rows"),
                          720+i,workspace && f->view_mode==mode))
        {s->adjust_open=0;wh_queue_edit(s,WHEELHOUSE_PRESENTATION_WORKSPACES,mode,0);}
      }
    }
    wh_plate_input(menu,rect);
    for(UI_Event *e=0;ui_next_event(&e);)
      if(e->kind==UI_EventKind_Press && e->key==WM_Key_LeftMouseButton && !contains_2f32(rect,e->pos))
      {s->book_menu=0;ui_eat_event(e);rd_request_frame();}
  }
  else if(o->inspector && !workspace)
  {
    rect=r2f32p(r.x1-288,r.y0+56,r.x1-8,r.y1-8);
    UI_Box *sheet=wh_plate(rect,"sheet");
    UI_Parent(sheet){wh_presentation(o);}
    wh_plate_input(sheet,rect);
  }
  B32 summary=!workspace && (wh_world_mode(o) || wh_style_is(o->style.top,"table") || wh_style_is(o->style.top,"scatter") || wh_style_is(o->style.top,"bubbles"));
  if((fitted || (!summary && (f->zoomable || (!workspace && wh_document_lens(o,0))))) && !o->inspector)
  {
    F32 w=fitted ? Min(440.f,dim.x-16) : 82;
    // Keep the breadcrumb stationary as the pointer crosses world items.
    if(fitted && !workspace && wh_world_mode(o)){w=Min(w,floor_f32(dim.x*.56f));}
    o->footer_reserved=w+16;
    rect=r2f32p(r.x1-w-8,r.y1-50,r.x1-8,r.y1-8);
    UI_Box *nav=wh_plate(rect,"camera");
    UI_Parent(nav)
    {
      String8 label=str8_lit("Fit all");
      if(fitted && f->group<f->group_count)
        label=push_str8f(a,"‹  Back to %S     /     %S  ·  %I64u items  ·  %S",
                         uishell_overview_text(a,o->style.top),uishell_overview_text(a,f->groups[f->group].heading),
                         (U64)f->groups[f->group].count,wh_world_mode(o) ? str8_lit("3D") : uishell_overview_text(a,o->style.inside));
      WheelhouseCaption active={0};
      if(fitted && wh_world_mode(o) && wh_world_find(s,s->world_pose.branch,&active))
        label=push_str8f(a,"‹  Up     /     %S",uishell_overview_text(a,active.path));
      if(wh_adjust_cell(6,6,w-12,label,705,!fitted && f->fits_all))
      {if(fitted){move->up=1;}else{move->fits_all=1;}}
    }
    wh_plate_input(nav,rect);
  }
  if(fitted && (s->book_pending==WHEELHOUSE_PRESENTATION_SELECT || s->book_pending==WHEELHOUSE_PRESENTATION_WORKSPACES ||
                s->book_pending==WHEELHOUSE_PRESENTATION_NEXT || s->book_pending==WHEELHOUSE_PRESENTATION_PREV ||
                s->book_pending==WHEELHOUSE_PRESENTATION_RESUME)){move->backs=1;}
}
