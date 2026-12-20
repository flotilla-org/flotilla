// Overview presentation trial. The core owns grouping and detail resolution.
internal B32
wh_adjust_cell(F32 x,F32 y,F32 w,String8 title,U32 id,B32 selected)
{
  ui_set_next_rect(r2f32p(x,y,x+w,y+30));
  ui_set_next_background_color(selected ? v4f32(.10f,.32f,.39f,1) : v4f32(.18f,.19f,.21f,1));
  UI_Box *box=0;
  UI_TextAlignment(UI_TextAlign_Center) UI_CornerRadius(5)
    box=ui_build_box_from_stringf(UI_BoxFlag_Clickable|UI_BoxFlag_DrawText|UI_BoxFlag_DrawBackground|
                                  UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects,"###adjust_cell_%u",id);
  ui_box_equip_display_string(box,title);
  return ui_clicked(ui_signal_from_box(box));
}

internal void
wh_adjust_label(F32 y,String8 text,B32 strong)
{
  ui_set_next_rect(r2f32p(14,y,266,y+24));
  ui_set_next_text_color(strong ? v4f32(.95f,.97f,.99f,1) : v4f32(.61f,.72f,.78f,1));
  UI_Box *b=ui_build_box_from_stringf(UI_BoxFlag_DrawText,"###adjust_label_%u",(U32)y);
  ui_box_equip_display_string(b,text);
}

internal B32
wh_adjust_row(F32 y,U32 id,String8 *names,U32 count,U32 *selected)
{
  B32 changed=0;
  F32 step=256.f/count;
  for(U32 i=0;i<count;i++)
  {
    if(id==20 && str8_match(names[i],str8_lit("–"),0)){continue;}
    if(wh_adjust_cell(14+step*i,y,step-4,names[i],id+i,*selected==i))
    { *selected=i; changed=1; }
  }
  return changed;
}

internal void
wh_adjust_panel(UIShell_Overview *o)
{
  UIShell_SidebarState *s=o->state;
  WheelhouseOverviewFrame *f=o->frame;
  Arena *a=ui_build_arena();
  F32 x=o->region.x1;
  ui_set_next_rect(r2f32p(x,o->region.y0,x+280,o->region.y1));
  ui_set_next_background_color(v4f32(.11f,.12f,.14f,1));
  UI_Box *panel=ui_build_box_from_stringf(UI_BoxFlag_Clip|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder,"###presentation_inspector");
  UI_Parent(panel)
  {
    wh_adjust_label(10,str8_lit("Overview profiles"),1);
    if(wh_adjust_cell(205,8,61,str8_lit("Done"),1,0)){s->adjust_open=0;rd_request_frame();}
    U64 count=0,alerts=0,idx=0;
    for(U64 i=0;i<f->group_count;i++)
    {
      count+=f->groups[i].count; alerts+=f->groups[i].attention;
      if(s->adjust_pinned && s->adjust_group==f->groups[i].group_id){idx=i;}
    }
    if(!s->adjust_pinned)
      for(U64 i=0;i<f->cluster_count;i++) {if(f->clusters[i].current){idx=f->clusters[i].group;break;}}
    U32 preset=100*s->adjust_outer+10*s->adjust_inner+s->adjust_detail;
    U32 profiles[]={2,122,311};
    String8 names[]={str8_lit("Projects"),str8_lit("Roles"),str8_lit("Triage")};
    B32 changed=0;
    for(U32 i=0;i<3;i++)
    {
      if(wh_adjust_cell(14+85*i,45,82,names[i],70+i,preset==profiles[i]))
      {
        preset=profiles[i];
        s->adjust_outer=preset/100;s->adjust_inner=preset/10%10;s->adjust_detail=preset%10;
        s->adjust_pinned=0;changed=1;
      }
    }
    String8 outer[]={str8_lit("Tree"),str8_lit("Kind"),str8_lit("Status"),str8_lit("Alerts")};
    String8 inner[]={s->adjust_outer ? str8_lit("Items") : str8_lit("Branch"),str8_lit("Kind"),str8_lit("Status"),str8_lit("Alerts")};
    String8 detail[]={str8_lit("Chip"),str8_lit("Card"),str8_lit("Live"),str8_lit("Inherit")};
    U32 prev=s->adjust_outer;
    wh_adjust_label(77,str8_lit("Group by"),1);
    changed|=wh_adjust_row(104,10,outer,4,&s->adjust_outer);
    wh_adjust_label(143,str8_lit("Inside each group"),1);
    if(s->adjust_outer){inner[s->adjust_outer]=str8_lit("–");}
    changed|=wh_adjust_row(170,20,inner,4,&s->adjust_inner);
    if(s->adjust_inner==s->adjust_outer){s->adjust_inner=0;}
    if(prev!=s->adjust_outer){s->adjust_pinned=0;}
    wh_adjust_label(210,str8_lit("Default preview limit"),1);
    changed|=wh_adjust_row(237,30,detail,3,&s->adjust_detail);
    wh_adjust_label(270,str8_lit("Current workspace stays live"),0);
    if(f->group_count && idx<f->group_count)
    {
      if(wh_adjust_cell(14,313,34,str8_lit("<"),40,0))
      {idx=(idx+f->group_count-1)%f->group_count;s->adjust_pinned=1;rd_request_frame();}
      if(wh_adjust_cell(232,313,34,str8_lit(">"),41,0))
      {idx=(idx+1)%f->group_count;s->adjust_pinned=1;rd_request_frame();}
      const WheelhouseOverviewGroup *g=f->groups+idx;
      s->adjust_group=g->group_id;
      if(wh_adjust_cell(52,313,176,push_str8f(a,"Group %I64u of %I64u",idx+1,(U64)f->group_count),42,0))
      {wheelhouse_overview_zoom_group(s->core,idx,o->now_ms,0);rd_request_frame();}
      wh_adjust_label(349,uishell_overview_text(a,g->heading),1);
      wh_adjust_label(373,push_str8f(a,"%I64u workspaces   /   %I64u alerts",(U64)g->count,(U64)g->attention),0);
      U32 local=wheelhouse_overview_detail(s->core,g->group_id);
      wh_adjust_label(408,local==WHEELHOUSE_DETAIL_INHERIT ? push_str8f(a,"Inherited   /   %S",detail[s->adjust_detail]) : str8_lit("This group only   *"),1);
      if(wh_adjust_row(435,50,detail,4,&local))
      {
        wheelhouse_overview_set_detail(s->core,g->group_id,local,o->now_ms,0);
        if(s->prism_trace){fprintf(stderr,"Adjust group=%llu detail=%u\n",(unsigned long long)g->group_id,local);}
        rd_request_frame();
      }
    }
    if(wh_adjust_cell(14,486,124,str8_lit("Reset view"),60,0))
    {s->adjust_outer=0;s->adjust_inner=0;s->adjust_detail=2;s->adjust_pinned=0;changed=1;}
    if(wh_adjust_cell(142,486,124,str8_lit("Save default"),61,0))
    {
      CFG_Node *user=cfg_node_child_from_string(cfg_node_root(),str8_lit("user"));
      if(user!=&cfg_nil_node)
      {
        CFG_Node *node=cfg_node_child_from_string_or_alloc(rd_state->cfg,user,str8_lit("overview_presentation"));
        cfg_node_new_replacef(rd_state->cfg,node,"%u",100*s->adjust_outer+10*s->adjust_inner+s->adjust_detail);
        s->adjust_saved=1;rd_request_frame();
      }
    }
    if(changed)
    {
      s->adjust_saved=0;
      wheelhouse_overview_present(s->core,s->adjust_outer,s->adjust_inner,s->adjust_detail,o->now_ms,0);
      if(s->prism_trace){fprintf(stderr,"Adjust outer=%u inner=%u detail=%u\n",s->adjust_outer,s->adjust_inner,s->adjust_detail);}
      rd_request_frame();
    }
    F32 height=dim_2f32(o->region).y;
    if(height>=640)
    {
      wh_adjust_label(568,push_str8f(a,"%I64u workspaces   /   %I64u alerts",count,alerts),1);
      F32 y=600;
      for(U64 i=0;i<f->cluster_count;i++)
      {
        const WheelhouseOverviewCluster *c=f->clusters+i;
        if(c->group!=idx){continue;}
        if(y+24>height){break;}
        wh_adjust_label(y,push_str8f(a,"%I64u   %S%s",(U64)c->count,uishell_overview_text(a,c->label),
                                     c->attention ? "   !" : ""),c->current);
        y+=26;
      }
    }
    wh_adjust_label(523,s->adjust_saved ? str8_lit("Default saved") : str8_lit("Group overrides last this session"),0);
  }
}
