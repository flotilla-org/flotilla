// Presentation edits wait for the next frame because the current one borrows its labels.
internal void
wh_queue_edit(UIShell_SidebarState *s,U32 op,U64 row,U64 group)
{
  s->book_pending=op;
  s->book_row=row;
  s->book_local=group;
  rd_request_frame();
}

internal void
wh_presentation(UIShell_Overview *o)
{
  UIShell_SidebarState *s=o->state;
  WheelhouseOverviewFrame *f=o->frame;
  Arena *a=ui_build_arena();
  F32 height=dim_2f32(o->region).y;
  wh_adjust_label(10,str8_lit("Presentation"),1);
  if(wh_adjust_cell(205,8,61,str8_lit("Done"),1,0)){s->adjust_open=0;rd_request_frame();}
  if(f->view_mode!=WHEELHOUSE_OVERVIEW_GRID)
  {
    wh_adjust_label(55,str8_lit("Select Grid to edit levels"),0);
    return;
  }
  U64 idx=0;
  for(U64 i=0;i<f->group_count;i++)
    if(s->adjust_pinned && s->adjust_group==f->groups[i].group_id){idx=i;}
  if(!s->adjust_pinned)
    for(U64 i=0;i<f->cluster_count;i++) if(f->clusters[i].current){idx=f->clusters[i].group;break;}
  if(f->group_count)
  {
    F32 y=height-171;
    wh_adjust_label(y,str8_lit("Inside this group"),1);
    if(wh_adjust_cell(14,y+28,34,str8_lit("<"),40,0)){idx=(idx+f->group_count-1)%f->group_count;s->adjust_pinned=1;}
    if(wh_adjust_cell(232,y+28,34,str8_lit(">"),41,0)){idx=(idx+1)%f->group_count;s->adjust_pinned=1;}
    const WheelhouseOverviewGroup *g=f->groups+idx;
    s->adjust_group=g->group_id;
    if(wh_adjust_cell(52,y+28,176,uishell_overview_text(a,g->heading),42,0)){wheelhouse_overview_zoom_group(s->core,idx,o->now_ms,0);rd_request_frame();}
    wh_adjust_label(y+63,push_str8f(a,"%I64u workspaces   /   %I64u alerts",(U64)g->count,(U64)g->attention),0);
  }
  WheelhousePresentationRow head={0};
  if(!wheelhouse_presentation_row(s->core,~(U64)0,s->adjust_group,&head)){return;}
  if(wh_adjust_cell(14,46,34,str8_lit("<"),2,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_PREV,0,0);s->book_first=0;}
  if(wh_adjust_cell(232,46,34,str8_lit(">"),3,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_NEXT,0,0);s->book_first=0;}
  ui_set_next_rect(r2f32p(50,46,230,76));
  UI_TextAlignment(UI_TextAlign_Center)
    ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_DrawText,"###book_name"),push_str8f(a,"%S%s",uishell_overview_text(a,head.title),head.edited ? " *":""));
  if(wh_adjust_cell(14,85,80,str8_lit("Save copy"),4,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_COPY,0,0);}
  if(wh_adjust_cell(98,85,84,str8_lit("Update"),5,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_UPDATE,0,0);}
  if(wh_adjust_cell(186,85,80,str8_lit("Revert"),6,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_REVERT,0,0);}
  U64 slots=(U64)Max(1.f,(height-477)/43.f);
  U64 last=head.count>slots ? head.count-slots : 0;
  s->book_first=Min(s->book_first,last);
  wh_adjust_label(130,push_str8f(a,"Levels   %I64u–%I64u of %I64u",s->book_first+1,Min(s->book_first+slots,(U64)head.count),(U64)head.count),1);
  if(last)
  {
    if(wh_adjust_cell(189,126,35,str8_lit("<"),7,0) && s->book_first){s->book_first--;}
    if(wh_adjust_cell(230,126,36,str8_lit(">"),8,0) && s->book_first<last){s->book_first++;}
  }
  wh_adjust_label(159,str8_lit("Group by             Layout"),0);
  F32 y=187;
  for(U64 i=s->book_first;i<head.count && i<s->book_first+slots;i++,y+=43)
  {
    WheelhousePresentationRow row={0};
    wheelhouse_presentation_row(s->core,i,0,&row);
    U32 id=100+(U32)i*4;
    if(wh_adjust_cell(14,y,94,uishell_overview_text(a,row.title),id,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_FIELD,i,0);}
    if(wh_adjust_cell(112,y,80,uishell_overview_text(a,row.profile),id+1,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_PROFILE,i,0);}
    if(i && wh_adjust_cell(196,y,33,str8_lit("↑"),id+2,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_EARLIER,i,0);}
    if(head.count>1 && wh_adjust_cell(233,y,33,str8_lit("−"),id+3,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_REMOVE,i,0);}
  }
  if(wh_adjust_cell(14,y,178,str8_lit("+ Then group by"),9,0))
  {wh_queue_edit(s,WHEELHOUSE_PRESENTATION_ADD,0,0);s->book_first=head.count>=slots ? head.count+1-slots : 0;}
  WheelhousePresentationRow members={0};
  wheelhouse_presentation_row(s->core,head.count,0,&members);
  wh_adjust_label(y+48,str8_lit("Items"),1);
  if(wh_adjust_cell(112,y+44,80,uishell_overview_text(a,members.profile),10,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_PROFILE,head.count,0);}
  if(f->group_count)
  {
    WheelhousePresentationRow inherited={0};
    wheelhouse_presentation_row(s->core,1,0,&inherited);
    String8 name=uishell_overview_text(a,head.profile.len ? head.profile : inherited.profile);
    if(wh_adjust_cell(14,height-78,120,push_str8f(a,"%S%s",name,head.profile.len ? " *":""),11,head.profile.len!=0))
      wh_queue_edit(s,WHEELHOUSE_PRESENTATION_LOCAL,0,s->adjust_group);
    if(wh_adjust_cell(140,height-78,126,str8_lit("Inherit"),12,!head.profile.len))
      wh_queue_edit(s,WHEELHOUSE_PRESENTATION_INHERIT,0,s->adjust_group);
    wh_adjust_label(height-40,str8_lit("Click fields or layouts to cycle"),0);
  }
}
