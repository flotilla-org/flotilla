// Spatial overview bridge. See crates/prism-overview/SPATIAL-COMPOSITION.md.
typedef struct {U64 group,cluster,item; F32 x,y;} WH_WorldTarget;
extern _Bool wh_world_pending_focus(void *,U64,U64,U64);
extern U64 wh_world_pick_generation(void *,U64,U32);
extern _Bool wh_world_hit(void *,F32,F32,WH_WorldTarget *);
extern _Bool wh_world_item_anchor(void *,size_t,float,float,WH_WorldTarget *);
extern _Bool wh_world_visible(void *,size_t);
extern int wh_world_label(void *,size_t,WH_WorldTarget *);

internal U64
wh_world_group(WheelhouseOverviewFrame *f,U64 id)
{
  for(U64 i=0;i<f->group_count;i++){if(f->groups[i].group_id==id){return i;}}
  return max_U64;
}

internal void
wh_world_activate(UIShell_Overview *o,UIShell_OverviewMove *move,WH_WorldTarget hit)
{
  WheelhouseDestination dest={0};
  U64 index=wh_world_group(o->frame,hit.group);
  if(index==max_U64 || !wheelhouse_spatial_activate(o->state->core,o->frame->content_version,
                                                       o->inspector,hit.group,hit.cluster,hit.item,&dest)){return;}
  if(o->inspector){wh_pick_group(o->state,dest.branch?dest.branch:(dest.item?hit.cluster:hit.group));}
  else if(dest.branch){wh_world_moved(o->state,dest.branch,o->state->world_pose.branch);}
  else if(dest.item){move->activates=1;move->activate_item=dest.item;}
  else {move->zooms=1;move->zoom_group=index;}
}

// Reserve a single hit rectangle per visible label. Dense projections
// keep the underlying 3D picks even when no adjacent label fits.
internal B32
wh_world_label_place(Vec2F32 dim,Vec2F32 anchor,F32 width,B32 item,B32 focused,Rng2F32 *used,U64 count)
{
  F32 x=anchor.x,y=anchor.y;
  F32 offsets[]={0, width*.5f+34, -width*.5f-34, width*.5f+80, -width*.5f-80};
  // Only displace a focused caption if the usual slots are full. A
  // visible object can outlive its horizontal slot during a resize.
  U64 slots=ArrayCount(offsets);
  for(U64 i=item?1:0;i<slots+(focused?2:0);i++)
  {
    F32 center=i<slots ? x+offsets[i] : x;
    y=anchor.y+(i<slots ? 0 : (i==slots ? 44.f : -44.f));
    Rng2F32 box=r2f32p(center-width*.5f,y,center+width*.5f,y+24);
    if(box.x0<4 || box.x1>dim.x-4 || box.y0<84 || box.y1>dim.y-54){continue;}
    B32 free_slot=1;
    for(U64 j=0;j<count;j++)
    {
      Vec2F32 overlap=dim_2f32(intersect_2f32(pad_2f32(box,3),used[j]));
      if(overlap.x>0 && overlap.y>0){free_slot=0;break;}
    }
    if(!free_slot){continue;}
    if(i)
    {
      if(i<slots)
      {
        F32 edge=center>x ? box.x0 : box.x1;
        ui_set_next_rect(r2f32p(Min(edge,x),y+11,Max(edge,x),y+13));
      }
      else
      {
        F32 edge=y>anchor.y ? box.y0 : box.y1;
        ui_set_next_rect(r2f32p(x-1,Min(edge,anchor.y),x+1,Max(edge,anchor.y)));
      }
      UI_BackgroundColor(ui_color_from_name(str8_lit("text")))
      {ui_build_box_from_key(UI_BoxFlag_DrawBackground,ui_key_zero());}
    }
    used[count]=box;
    ui_set_next_rect(box);
    return 1;
  }
  return 0;
}

internal B32
wh_world_ui(RD_WindowState *ws,UIShell_Overview *o,UI_Box *scene,UIShell_OverviewMove *move,U32 mode)
{
  UIShell_SidebarState *s=o->state;
  WheelhouseOverviewFrame *f=o->frame;
  Arena *a=ui_build_arena();
  Vec2F32 dim=dim_2f32(o->region);
  wh_ensure_prism(s);
  if(!s->prism || dim.x<32 || dim.y<32 || f->group_count>512 || f->tile_count>512 || f->cluster_count>512){return 0;}
  s->lens_mode=0;
  B32 fitted=f->mode==WHEELHOUSE_OVERVIEW_GROUP && f->group<f->group_count;
  WheelhouseSpatialInputs inputs={0};
  if(!wheelhouse_spatial_prepare(s->core,o->style.axis_z.len!=0,&inputs) || inputs.revision!=f->content_version){return 0;}
  U64 group=fitted?f->groups[f->group].group_id:0;
  U32 camera=wheelhouse_spatial_camera(s->core,mode,group,o->now_ms,o->motion,&s->world_pose);
  if(!camera){return 0;}
  if(camera==2){rd_request_frame();}
  WheelhouseSpatialPose pose=s->world_pose;
  U64 n=inputs.tile_count, total=inputs.branch_count;
  U64 parent=pose.branch?pose.branch:pose.target;
  void *raw=0;
  F32 scale=Min(1.f,2048.f/Max(dim.x,dim.y));
  WheelhouseSpatialProgress progress={0};
  // A peer can wake the shell before this window has a drawable.
  const void **output=ws->render_ready?(const void **)&raw:0;
  int result=wheelhouse_spatial_render(s->core,s->prism,dim.x*scale,dim.y*scale,output,s->prism_trace?&progress:0);
  if(result==-3){wh_prism_lost(s);return 0;}
  if(result<0 || (output && wh_prism_silent(s))){return 0;}
  if(result>=2)
  {
    // In the scripted desktop rehearsal, drop a completed camera update.
    if(uishell_overview_benchmark.enabled && s->prism_trace && uishell_overview_benchmark.frame>=401)
    {
      static B32 dropped;
      char *fault=getenv("WH_TEST_PRISM_RETAIN");
      if(fault && (str8_match(str8_cstring(fault),str8_lit("always"),0) ||
                   (!dropped && str8_match(str8_cstring(fault),str8_lit("once"),0))))
      {
        fprintf(stderr,"Reject adoption frame=%u shown=%llu\n",uishell_overview_benchmark.frame,progress.shown);
        raw=0;
        dropped=1;
      }
    }
    if(!wh_prism_adopt(s,raw)){return s->prism_retry && !s->prism_disabled;}
    s->world_image_mode=mode;
  }
  if(s->prism_trace)
  {
    U64 frame=uishell_overview_benchmark.enabled?uishell_overview_benchmark.frame:rd_state->frame_index;
    fprintf(stderr,"World mode=%u placements=%llu focus=%.3f yaw=%.3f zoom=%.3f result=%d "
                   "frame=%llu request=%llu shown=%llu branch=%llu image=%llu blend=%.9g\n",
            mode,n,pose.focus,pose.yaw,pose.zoom,result,frame,progress.requested,progress.shown,
            pose.branch,progress.branch,pose.blend);
  }
  if(s->world_image_mode)
  {
    UIShell_PrismDraw *draw=push_array(a,UIShell_PrismDraw,1);
    draw->image=s->prism_image;
    draw->local=r2f32p(0,0,dim.x,dim.y);
    draw->uv=r2f32p(0,0,1,1);
    ui_box_equip_custom_draw(scene,uishell_prism_draw,draw);
  }

  ui_set_next_rect(r2f32p(16,58,dim.x-16,84));
  String8 depth=o->style.axis_z.len?push_str8f(a,"Z  %S",uishell_overview_text(a,o->style.axis_z)):str8_lit("Island groups");
  ui_labelf("X  %S     Y  %S     %S        %s",
    uishell_overview_text(a,o->style.axis_x),uishell_overview_text(a,o->style.axis_y),depth,
    s->world_image_mode ? "Drag to orbit   /   Scroll to zoom" : "Preparing 3D…");
  Vec2F32 mouse=sub_2f32(ui_mouse(),o->region.p0);
  WH_WorldTarget hover={0};
  // The worker may still be displaying the previous membership or lens.
  U64 generation=wh_world_pick_generation(s->prism,inputs.revision,mode);
  B32 current=generation!=0;
  if(current && !s->world_image_mode && s->prism_trace && uishell_overview_benchmark.enabled)
    fprintf(stderr,"World labels frame=%u mode=%u\n",uishell_overview_benchmark.frame,mode);
  B32 hit=current && s->world_image_mode && wh_world_hit(s->prism,mouse.x/dim.x,mouse.y/dim.y,&hover);
  WH_WorldTarget pointer=hover;
  B32 pointer_hit=hit;
  Rng2F32 *used=push_array(a,Rng2F32,total+n);
  UIShell_OverviewMarks nav=wh_marks(a,total+n);
  WheelhouseOverviewCursor cursor=s->overview_cursor;
  nav.pending=!current && cursor.active && wh_world_pending_focus(s->prism,cursor.group,cursor.cluster,cursor.item);
  U64 labels=0;
  for(U64 i=0;current;i++)
  {
    WH_WorldTarget t={0};
    int ok=wh_world_label(s->prism,i,&t);
    if(ok<0){break;}
    if(!!t.cluster!=fitted){continue;}
    if((fitted && pose.target!=t.group) || (t.item && t.cluster!=parent)){continue;}
    F32 x=t.x*dim.x,y=t.y*dim.y+(t.cluster ? 15 : 12);
    B32 anchored=0;
    if(t.item && (!ok || y<84 || y>dim.y-78))
    {
      anchored=wh_world_item_anchor(s->prism,i,(84-15)/dim.y,(dim.y-78-15)/dim.y,&t);
      if(anchored){x=t.x*dim.x;y=t.y*dim.y+15;}
    }
    if((!ok && !anchored) || y<72 || y>dim.y-28){continue;}
    U64 index=wh_world_group(f,t.group);
    if(index==max_U64){continue;}
    String8 text=str8_zero();
    if(t.item)
    {
      for(U64 j=0;j<f->tile_count;j++)if(f->tiles[j].item_id==t.item && f->tiles[j].group==index)
      {text=uishell_overview_text(a,f->tiles[j].title);break;}
      if(!text.size){continue;}
    }
    else if(t.cluster)
    {
      WheelhouseCaption cap={0};
      if(!wh_world_find(s,t.cluster,&cap) || cap.parent!=parent){continue;}
      text=uishell_overview_text(a,cap.text);
    }
    else
    {
      const WheelhouseOverviewGroup *g=f->groups+index;
      text=push_str8f(a,"%S  ·  %I64u",uishell_overview_text(a,g->heading),(U64)g->count);
    }
    if(!anchored && !wh_world_visible(s->prism,i)){continue;}
    F32 w=Clamp(60.f,fnt_dim_from_tag_size_string(ui_top_font(),ui_top_font_size(),0,0,text).x+20.f,200.f);
    B32 selected=cursor.active && cursor.group==t.group && cursor.cluster==t.cluster && cursor.item==t.item;
    if(labels>=total+n || !wh_world_label_place(dim,v2f32(x,y),w,!!t.item,selected,used,labels)){continue;}
    UI_Signal label={0};
    UI_TextAlignment(UI_TextAlign_Center) UI_CornerRadius(5)
      label=ui_buttonf("%S###world_%I64u_%I64u_%I64u",text,t.group,t.cluster,t.item);
    wh_mark(&nav,dim,used[labels++],t.group,t.cluster,t.item,ws,label.box,text);
    WheelhouseSpatialPick pick={generation,t.group,t.cluster,t.item};
    if(ui_pressed(label)){wheelhouse_spatial_begin_pick(s->core,pick);}
    if(ui_clicked(label) && wheelhouse_spatial_finish_pick(s->core,pick))
    {
      if(s->prism_trace){fprintf(stderr,"World label group=%llu cluster=%llu item=%llu\n",t.group,t.cluster,t.item);}
      wh_world_activate(o,move,t);
    }
  }
  U64 focused=uishell_overview_keyboard(ws,o,move,0,&nav);
  if(focused<nav.count)
  {
    WheelhouseOverviewCursor key=nav.keys[focused];
    hover=(WH_WorldTarget){key.group,key.cluster,key.item,0,0};
    hit=1;
    if(nav.accepted)
    {
      wh_world_activate(o,move,hover);
      if(s->prism_trace && move->activates && key.item)
      {
        for(U64 j=0;j<f->tile_count;j++)if(f->tiles[j].item_id==key.item && f->tiles[j].group==wh_world_group(f,key.group))
        {
          move->keyboard_workspace=uishell_workspace_cfg_id_from_id(uishell_workspace_id_from_core(f->tiles[j].workspace_id));
          break;
        }
      }
    }
  }
  F32 end=dim.x-Max(12.f,o->footer_reserved);
  if(hit && !fitted && end>16)
  {
    U64 i=wh_world_group(f,hover.group);
    if(i!=max_U64)
    {
      WheelhousePlotPoint point={0};
      wheelhouse_presentation_point(s->core,i,&point);
      ui_set_next_rect(r2f32p(16,dim.y-48,end,dim.y-12));
      ui_labelf("%S   ·   %S  %S   ·   %S  %S   ·   %I64u items",
        uishell_overview_text(a,f->groups[i].heading),uishell_overview_text(a,o->style.axis_x),wh_measure(a,point.x),
        uishell_overview_text(a,o->style.axis_y),wh_measure(a,point.y),(U64)f->groups[i].count);
    }
  }
  else if(hit && hover.item && end>16)
  {
    for(U64 i=0;i<f->tile_count;i++)if(f->tiles[i].item_id==hover.item && f->tiles[i].group==wh_world_group(f,hover.group))
    {
      ui_set_next_rect(r2f32p(16,dim.y-48,end,dim.y-12));
      ui_labelf("%S   ·   %S",uishell_overview_text(a,f->tiles[i].title),uishell_overview_text(a,f->tiles[i].status));
      break;
    }
  }
  for(UI_Event *evt=0;ui_next_event(&evt);)
    if(evt->kind==UI_EventKind_Magnify && contains_2f32(o->region,evt->pos))
    {wheelhouse_spatial_zoom(s->core,uishell_overview_scale_from_event(evt));ui_eat_event(evt);rd_request_frame();}
  UI_Signal sig=ui_signal_from_box(scene);
  WheelhouseSpatialPick pick={pointer_hit?generation:0,pointer.group,pointer.cluster,pointer.item};
  if(ui_pressed(sig)){wheelhouse_spatial_begin_pick(s->core,pick);}
  if(ui_dragging(sig))
  {
    Vec2F32 delta=ui_drag_delta();
    if(wheelhouse_spatial_drag(s->core,delta.x,delta.y,dim.x,dim.y)){rd_request_frame();}
  }
  F32 scroll=sig.scroll_px.y+sig.scroll.y*30.f;
  if(scroll!=0){wheelhouse_spatial_zoom(s->core,exp(-scroll*.004));rd_request_frame();}
  if(ui_clicked(sig) && wheelhouse_spatial_finish_pick(s->core,pick))
  {
    if(s->prism_trace){fprintf(stderr,"World hit group=%llu cluster=%llu item=%llu\n",pointer.group,pointer.cluster,pointer.item);}
    wh_world_activate(o,move,pointer);
  }
  return 1;
}
