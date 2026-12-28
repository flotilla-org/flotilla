// Native projective overview. See tools/prism-overview/README.md.
#if WH_PRISM_PAGES
internal U32
wh_page_frame(void)
{
  return uishell_overview_benchmark.enabled ? uishell_overview_benchmark.frame : (U32)rd_state->frame_index;
}
#endif
typedef struct
{
  Rng2F32 rect, label;
  String8 name,status;
  RD_SurfaceCacheNode *preview;
  B32 wrapper, current, attention;
  U32 probe_slot;
#if WH_PRISM_PAGES
  B32 placed;
#endif
} WH_Cell;

typedef struct
{
  R_Handle atlas, base;
#if WH_PRISM_PAGES
  R_Handle page_image;
  U32 mount_page;
  U32 *draw_frame;
  Rng2F32 *draw_rect;
  B32 trace;
  F32 mount_point[2];
  U32 source;
  U64 revision;
#endif
  B32 globe;
  void *chart;
  R_Handle chart_vertices,chart_indices;
  Mat4x4F32 sphere, focus_mount;
  B32 show_focus;
  Rng2F32 bounds;
  FNT_Tag font;
  WheelhousePanel *patches;
  U64 count;
  WH_Cell *cells;
  U64 used;
} WH_Spatial;

internal Rng2F32
wh_patch_rect(WheelhouseOverviewRect r)
{
  return r2f32p(r.x0,r.y0,r.x1,r.y1);
}

// Replay a pair of opaque overlapping groups in both submission orders.
// Replace only the pose so demand, draw, keyboard and picking share it.
internal void
wh_panel_overlap_fixture(UIShell_Overview *o, U32 frame)
{
  if(o->projection.count<2 || !((frame>=90 && frame<180) || (frame>=390 && frame<450))) {return;}
  // A separate run omits the fully hidden group to check the depth result.
  U64 show=(frame>=390 && getenv("WH_BENCH_PANEL_SOLO")) ? 1 : 2;
  for(U64 i=0;i<o->projection.count;i++)
  {
    WheelhousePanel *p=o->panels+i;
    p->visible=i<show;
    if(!p->visible) {continue;}
    B32 near_panel=i==(frame<180 ? 1 : 0);
    F32 w=near_panel ? 0.75f : 1.5f;
    F32 span=near_panel ? 1.6f : 1.4f;
    F32 x=near_panel && frame<180 ? 0.64f : 0;
    MemoryZero(p->clip,sizeof(p->clip));
    p->clip[0]=p->clip[5]=span*w;
    p->clip[10]=1;
    p->clip[12]=x*w;
    p->clip[14]=0.9f*w-0.025f;
    p->clip[15]=w;
  }
}

// Preview demand precedes UI dispatch. Reuse the projection unless that
// dispatch changes the lens. A fresh allocation preserves queued draws.
internal B32
wh_project_panels(UIShell_Overview *o)
{
  UIShell_SidebarState *s = o->state;
  WheelhouseOverviewFrame *f = o->frame;
  Vec2F32 dim = dim_2f32(o->region);
  if(dim.x<=0 || dim.y<=0 || !f->group_count) {return 0;}
  F32 aspect = dim.x/dim.y;
  B32 nested = s->nested_globe && f->mode==WHEELHOUSE_OVERVIEW_GROUP;
  // Regrouping moves the first page to a different latitude. Fit before
  // preview demand and drawing, unless the user has moved the camera.
  if(s->lens_mode==2 && !s->lens_adjusted)
  {
    U64 n=f->group_count==1 && f->cluster_count>1 ? f->cluster_count : f->group_count;
    s->lens_pitch=nested ? 1.1f : asinf(1.f-1.f/n);
  }
  if(o->panels && o->panel_nested==nested && o->panel_mode==s->lens_mode && o->panel_aspect==aspect &&
     o->panel_yaw==s->lens_yaw && o->panel_pitch==s->lens_pitch && o->panel_zoom==s->lens_zoom)
  {
    return o->projection.count!=0;
  }
  U64 capacity = Max(f->group_count, f->cluster_count);
  o->panels = push_array_no_zero(rd_frame_arena(), WheelhousePanel, capacity);
  o->panel_nested = nested;
  o->panel_mode = s->lens_mode;
  o->panel_aspect = aspect;
  o->panel_yaw = s->lens_yaw;
  o->panel_pitch = s->lens_pitch;
  o->panel_zoom = s->lens_zoom;
  o->projection.count = 0;
  o->panel_previews=0;
  if(!wheelhouse_project_panels(f,nested,s->lens_mode,aspect,s->lens_yaw,s->lens_pitch,s->lens_zoom,
                                o->panels,capacity,&o->projection)) {return 0;}
  UIShell_OverviewBenchmark *b=&uishell_overview_benchmark;
  B32 replay=b->enabled && !b->interactive && !b->live;
  o->chart=0;
  char *mapping=getenv("WH_GLOBE_MAPPING");
  if(s->lens_mode==2 && (!mapping || strcmp(mapping,"tangent")) && !(replay && getenv("WH_BENCH_PANEL_OVERLAP")))
  {
    if(replay && getenv("WH_BENCH_CHART_REBUILD")) {wh_chart_close(s);}
    if(!wheelhouse_chart_prepare(&s->chart,f,&o->projection,o->panels,&o->chart_mesh)) {o->projection.count=0;return 0;}
    o->chart=s->chart;
  }
  if(replay && getenv("WH_BENCH_PANEL_OVERLAP")) {wh_panel_overlap_fixture(o,b->frame);}
  B32 reference=replay && getenv("WH_BENCH_ALL_PREVIEWS");
  if(f->tile_count && !reference)
  {
    U8 *flags=push_array_no_zero(rd_frame_arena(),U8,f->tile_count);
    if(o->chart ? wheelhouse_chart_regions(o->chart,f,&o->projection,flags,0,f->tile_count)
                : wheelhouse_panel_previews(f,&o->projection,o->panels,flags,f->tile_count)) {o->panel_previews=flags;}
  }
  return 1;
}

internal B32
wh_spatial_visible(UIShell_Overview *o, const WheelhouseOverviewTile *tile)
{
  if(!wh_project_panels(o) || (o->panel_nested && tile->group!=o->frame->group)) {return 0;}
  if(o->panel_previews) {return o->panel_previews[tile-o->frame->tiles];}
  U64 index = o->projection.uses_clusters ? tile->cluster : tile->group;
  return index<o->projection.count && o->panels[index].visible;
}

internal void
wh_patch_label(WH_Spatial *d, Rng2F32 r, String8 text, B32 bright)
{
  Vec2F32 size = dim_2f32(r);
  if(size.y < 6 || size.x < 6 || !text.size) { return; }
  F32 font = Clamp(7.f, size.y*0.65f, 34.f);
  F32 width=fnt_dim_from_tag_size_string(d->font,font,0,0,text).x;
  if(width>size.x-6) {font=Max(font*.7f,font*(size.x-6)/width);}
  DR_ClipScope(r)
  {
    dr_text(d->font, font, 0, 0, rd_raster_flags_from_slot(RD_FontSlot_Main),
            v2f32(r.x0+3, r.y0+size.y*0.5f+font*0.32f),
            bright ? v4f32(1,1,1,1) : v4f32(0.76f,0.81f,0.88f,1), text);
  }
}



// Share one opaque graticule between windows. The slightly smaller radius
// leaves the tangent faces in front of the globe at the centre of each patch.
internal void
wh_globe_draw(Mat4x4F32 transform)
{
  local_persist R_Handle vertices, indices;
  if(r_handle_match(vertices,r_handle_zero()))
  {
    Temp scratch=scratch_begin(0,0);
    enum { cols=192, rows=96 };
    F32 *v=push_array(scratch.arena,F32,(cols+1)*(rows+1)*11);
    U32 *idx=push_array(scratch.arena,U32,cols*rows*6);
    U32 k=0;
    for(U32 j=0;j<=rows;j++) for(U32 i=0;i<=cols;i++)
    {
      F32 u=(F32)i/cols, lat=(F32)j/(2*rows)-.25f;
      F32 x=sin_f32(u)*cos_f32(lat), y=sin_f32(lat), z=cos_f32(u)*cos_f32(lat);
      U32 a=j*(cols+1)+i;
      F32 *p=v+11*a;
      p[0]=.985f*x;p[1]=.985f*y;p[2]=.985f*z;
      F32 light=.4f+.6f*Max(0.f,.8f*y-.48f*x+.32f*z);
      F32 grid=(i%16==0 || j%16==0) ? .09f : 0;
      p[8]=.055f*light+grid*.4f;p[9]=.19f*light+grid;p[10]=.29f*light+grid;
      if(i<cols && j<rows)
      {
        idx[k++]=a;idx[k++]=a+1;idx[k++]=a+cols+1;
        idx[k++]=a+1;idx[k++]=a+cols+2;idx[k++]=a+cols+1;
      }
    }
    vertices=r_buffer_alloc(R_ResourceKind_Static,sizeof(F32)*(cols+1)*(rows+1)*11,v);
    indices=r_buffer_alloc(R_ResourceKind_Static,sizeof(U32)*k,idx);
    scratch_end(scratch);
  }
  dr_mesh(vertices,indices,R_GeoTopologyKind_Triangles,R_GeoVertexFlag_TexCoord|R_GeoVertexFlag_RGB,r_handle_zero(),0,transform);
}

// A faceted pin in local units. The tip sits on the focused triangle.
// Focus changes only the transform, leaving the atlas and chart intact.
static F32 wh_pin_vertices[][11]={
      {0,0,0, 0,1,0, 0,0, 1,.98f,.84f},
      {-.024f,.056f,0, 0,1,0, 0,0, 1,.74f,.15f},
      {0,.056f,.024f, 0,1,0, 0,0, 1,.39f,.05f},
      {.024f,.056f,0, 0,1,0, 0,0, .78f,.18f,.02f},
      {0,.056f,-.024f, 0,1,0, 0,0, 1,.88f,.4f},
      {0,.085f,0, 0,1,0, 0,0, 1,1,.88f},
    };
static U32 wh_pin_indices[]={0,1,2,0,2,3,0,3,4,0,4,1,5,2,1,5,3,2,5,4,3,5,1,4};

internal void
wh_focus_draw(Mat4x4F32 transform)
{
  local_persist R_Handle vertices,indices;
  if(r_handle_match(vertices,r_handle_zero()))
  {
    vertices=r_buffer_alloc(R_ResourceKind_Static,sizeof(wh_pin_vertices),wh_pin_vertices);
    indices=r_buffer_alloc(R_ResourceKind_Static,sizeof(wh_pin_indices),wh_pin_indices);
  }
  dr_mesh(vertices,indices,R_GeoTopologyKind_Triangles,R_GeoVertexFlag_TexCoord|R_GeoVertexFlag_RGB,r_handle_zero(),0,transform);
}

internal UI_BOX_CUSTOM_DRAW(wh_spatial_draw)
{
  WH_Spatial *d = user_data;
  Vec2S32 size = r_size_from_tex2d(d->atlas);
  Rng2F32 page = r2f32p(0,0,size.x,size.y);
  dr_surface_begin(d->atlas,page);
  DR_ClipScope(page) DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear)
  {
    dr_rect(page,v4f32(0.035f,0.045f,0.07f,1),0,0,0);
    if(!r_handle_match(d->base,r_handle_zero()))
    {
      Vec2S32 src = r_size_from_tex2d(d->base);
      dr_img(page,r2f32p(0,0,src.x,src.y),d->base,v4f32(1,1,1,1),0,0,0);
    }
    for(U64 i=0; i<d->used; i++)
    {
      WH_Cell *cell = d->cells+i;
      Rng2F32 r = cell->rect;
      if(r.x1>r.x0 && r.y1>r.y0)
      {
        RD_SurfaceCacheNode *n = cell->preview;
        if(cell->probe_slot)
        {
          // Record the revision actually referenced by this draw, even if a newer bucket is ready.
          UIShell_OverviewBenchmark *b=&uishell_overview_benchmark;
          B32 ready=n && !r_handle_match(n->texture,r_handle_zero());
          fprintf(stderr,"Sample frame=%u source=%u slot=%u shell=%llu ready=%d wrapper=%d\n",
                  b->frame,b->source_frame,cell->probe_slot-1,(unsigned long long)(ready ? n->last_render_frame_index : 0),
                  ready,cell->wrapper);
        }
        if(n && !r_handle_match(n->texture,r_handle_zero()))
        {
          dr_surface_img_sub(n->texture,r,cell->wrapper ? n->workspace_content_uv : r2f32p(0,0,1,1),
                             v4f32(1,1,1,1),0,0,0);
        }
        else
        {
          dr_rect(r,v4f32(.10f,.13f,.18f,1),4,0,1);
          Rng2F32 line = r;
          F32 mid = (r.y0+r.y1)*.5f;
          line.y0 = Max(r.y0,mid-18);
          line.y1 = Min(r.y1,mid+18);
          wh_patch_label(d,line,cell->status.size ? cell->status : cell->name,1);
        }
        if(cell->attention || cell->current)
          dr_rect(r,cell->attention ? v4f32(1,.57f,.12f,1) : v4f32(.2f,.98f,.88f,1),2,3,1);
      }
      wh_patch_label(d,cell->label,cell->name,cell->current);
    }
  }
  dr_surface_end();
#if WH_PRISM_PAGES
  if(!r_handle_match(d->page_image,r_handle_zero()))
  {
    Vec2S32 src=r_size_from_tex2d(d->page_image);
    DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear)
    {
      dr_img(box->rect,r2f32p(0,0,src.x,src.y),d->page_image,v4f32(1,1,1,1),0,0,0);
    }
    *d->draw_frame=wh_page_frame();
    *d->draw_rect=box->rect;
    if(d->trace)
      fprintf(stderr,"World page shown frame=%u source=%u revision=%llu extent=%dx%d\n",
              *d->draw_frame,d->source,(unsigned long long)d->revision,src.x,src.y);
    return;
  }
#endif
#if WH_PRISM_PAGES
  // Only a drawn fallback replaces the visible page. A UI update with
  // no drawable must leave the previous pick map in charge.
  if(d->draw_frame) {*d->draw_frame=0;}
#endif
  R_Handle card, reflection, indices;
  rd_coverflow_meshes(&card,&reflection,&indices);
  R_PassParams_Geo3D *pass = dr_geo3d_begin(box->rect,mat_4x4f32(1),mat_4x4f32(1));
  pass->clip = box->rect;
  if(d->globe) {wh_globe_draw(d->sphere);}
  if(d->chart)
  {
    if(!r_handle_match(d->chart_indices,r_handle_zero()))
    {
      // Reconstruct the same perspective depth as the graticule.
      F32 cols[16]={1,0,0,0, 0,1,0,0, 0,0,-.9f,-1, 0,0,-.025f,0};
      Mat4x4F32 clip;
      MemoryCopy(&clip,cols,sizeof(clip));
      DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear)
      {
        dr_mesh(d->chart_vertices,d->chart_indices,R_GeoTopologyKind_Triangles,
                R_GeoVertexFlag_TexCoord|R_GeoVertexFlag_RGB,d->atlas,1,clip);
      }
    }
    if(d->show_focus) {wh_focus_draw(d->focus_mount);}
    return;
  }
  Vec2F32 span = dim_2f32(d->bounds);
  DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear)
  {
    for(U64 i=0; i<d->count; i++)
    {
      WheelhousePanel *p = d->patches+i;
      if(!p->visible) { continue; }
      Mat4x4F32 clip;
      MemoryCopy(&clip, p->clip, sizeof(clip));
      Rng2F32 rect = r2f32p(p->bounds[0], p->bounds[1], p->bounds[2], p->bounds[3]);
      R_Mesh3DInst *inst = dr_mesh(card,indices,R_GeoTopologyKind_Triangles,
         R_GeoVertexFlag_TexCoord|R_GeoVertexFlag_RGB,d->atlas,1,clip);
      Vec2F32 delta = sub_2f32(rect.p0,d->bounds.p0), extent = dim_2f32(rect);
      inst->albedo_tex_remap = v4f32(delta.x/span.x,delta.y/span.y,extent.x/span.x,extent.y/span.y);
    }
  }
}

internal Rng2F32
wh_page_rect(WH_Spatial *d, WheelhouseOverviewRect rect)
{
  Vec2F32 scale = dim_2f32(d->bounds);
  Vec2S32 size = r_size_from_tex2d(d->atlas);
  Rng2F32 r = wh_patch_rect(rect);
  return r2f32p((r.x0-d->bounds.x0)*size.x/scale.x,(r.y0-d->bounds.y0)*size.y/scale.y,
                (r.x1-d->bounds.x0)*size.x/scale.x,(r.y1-d->bounds.y0)*size.y/scale.y);
}

internal void
wh_lens_reset(UIShell_SidebarState *s, U32 mode)
{
  s->lens_mode=mode;
  s->lens_yaw=0;
  s->lens_pitch=0;
  s->lens_zoom=1;
  s->lens_adjusted=0;
}

internal B32
wh_lens_switch(UIShell_Overview *o, F32 right)
{
  UIShell_SidebarState *s=o->state;
  if(!s->lens_init)
  {
    char *mode=getenv("WHEELHOUSE_PRISM_SURFACE");
    s->lens_enabled=mode && s->prism_requested;
    wh_lens_reset(s,mode && !strcmp(mode,"globe") ? 2 : mode && !strcmp(mode,"wall") ? 1 : 0);
    s->lens_init=1;
  }
  if(!s->lens_enabled || o->frame->mode!=WHEELHOUSE_OVERVIEW_OVERVIEW) { return 0; }
  String8 labels[]={str8_lit("Flat"),str8_lit("Wall"),str8_lit("Globe")};
  F32 width=Min(60.f,(right-8)/3);
  if(width<30) {return 0;}
  for(U32 i=0;i<3;i++)
  {
    F32 x=right-(3-i)*width;
    ui_set_next_rect(r2f32p(x,7,x+width-1,35));
    UI_TagF(i==s->lens_mode ? "active" : "inactive") UI_TextAlignment(UI_TextAlign_Center)
    {
      if(i==s->lens_mode) {ui_set_next_background_color(uishell_sidebar_selection_fill(1));}
      UI_Box *b=ui_build_box_from_stringf(UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawText|UI_BoxFlag_DrawHotEffects,"###lens_%u",i);
      ui_box_equip_display_string(b,labels[i]);
      if(ui_clicked(ui_signal_from_box(b))) { wh_lens_reset(s,i); rd_request_frame(); }
    }
  }
  return s->lens_mode!=0;
}

internal U64
wh_surface_pick(WH_Spatial *d, F32 x, F32 y, F32 *hit)
{
  return d->chart ? wheelhouse_chart_pick(d->chart,x,y,hit) : wheelhouse_pick_panel(d->patches,d->count,x,y,hit);
}

// Signed replay only. Project interior points of a live tile, then ask the
// pointer path which occurrence is in front. Never use samples for culling.
internal void
wh_probe_preview(WH_Spatial *d, U64 index, U64 tile, WheelhouseOverviewRect rect, B32 requested)
{
  WheelhousePanel *p=d->patches+index;
  F32 *b=p->bounds, *m=p->clip;
  U32 front=0,covered=0,outside=0,miss=0;
  F32 steps[]={0.002f,0.25f,0.5f,0.75f,0.998f};
  for(U32 y=0;y<ArrayCount(steps);y++) for(U32 x=0;x<ArrayCount(steps);x++)
  {
    F32 u=(F32)(rect.x0+steps[x]*(rect.x1-rect.x0));
    F32 v=(F32)(rect.y0+steps[y]*(rect.y1-rect.y0));
    F32 a=(u-b[0])/(b[2]-b[0])-0.5f;
    F32 h=0.5f-(v-b[1])/(b[3]-b[1]);
    if(a < -0.5f || a > 0.5f || h < -0.5f || h > 0.5f) {outside++; continue;}
    F32 xy[2];
    if(d->chart && !wheelhouse_chart_project(d->chart,index,u,v,xy)) {outside++;continue;}
    F32 w=d->chart ? 1 : m[3]*a+m[7]*h+m[15];
    F32 sx=d->chart ? xy[0] : (m[0]*a+m[4]*h+m[12])/w;
    F32 sy=d->chart ? xy[1] : (m[1]*a+m[5]*h+m[13])/w;
    if(w<=0 || sx < -1 || sx > 1 || sy < -1 || sy > 1) {outside++; continue;}
    F32 hit[2];
    U64 owner=wh_surface_pick(d,sx,sy,hit);
    if(owner>=d->count) {miss++;}
    else if(owner!=index) {covered++;}
    else if(contains_2f32(wh_patch_rect(rect),v2f32(hit[0],hit[1]))) {front++;}
    else {miss++;}
  }
  fprintf(stderr,"Probe frame=%u panel=%llu tile=%llu request=%d front=%u covered=%u outside=%u miss=%u\n",
          uishell_overview_benchmark.frame,index,tile,requested,front,covered,outside,miss);
}

#if WH_PRISM_PAGES
#include "uishell_page_trial.c"
#endif

internal void
wh_spatial_ui(RD_WindowState *ws, UIShell_Overview *o, UI_Box *scene, UIShell_OverviewMove *move)
{
  UIShell_SidebarState *s=o->state;
  WheelhouseOverviewFrame *f=o->frame;
  Vec2F32 dim=dim_2f32(o->region);
  if(dim.x<=0 || dim.y<=0 || !f->group_count) {return;}
  Arena *arena=ui_build_arena();
  WH_Spatial *d=push_array(arena,WH_Spatial,1);
  d->bounds=wh_patch_rect(f->bounds);
  Vec2F32 span=dim_2f32(d->bounds);
  if(span.x<=0 || span.y<=0) {return;}
  d->font=ui_top_font();
  d->globe=s->lens_mode==2;
  if(!wh_project_panels(o)) {return;}
  if(d->globe) {MemoryCopy(&d->sphere, o->projection.sphere, sizeof(d->sphere));}
  F32 scale=(F32)WHEELHOUSE_PANEL_ATLAS_EDGE/Max(span.x,span.y);
  Vec2S32 size=v2s32(Max(64,span.x*scale),Max(64,span.y*scale));
  if(!r_handle_match(s->lens_atlas,r_handle_zero()))
  {
    Vec2S32 old=r_size_from_tex2d(s->lens_atlas);
    if(old.x!=size.x || old.y!=size.y) {r_tex2d_release(s->lens_atlas);s->lens_atlas=r_handle_zero();}
  }
  if(r_handle_match(s->lens_atlas,r_handle_zero())) {s->lens_atlas=r_tex2d_alloc_render_target(size);}
  d->atlas=s->lens_atlas;
  if(r_handle_match(d->atlas,r_handle_zero())) {wh_lens_reset(s,0);rd_request_frame();return;}
  if(scene->custom_draw==uishell_prism_draw) {d->base=s->prism_image;}
  B32 nested=o->panel_nested, single=o->projection.uses_clusters;
  U64 start=o->projection.first_cluster;
  d->count=o->projection.count;
  d->patches=o->panels;
  d->chart=o->chart;
  if(d->chart)
  {
    WheelhouseChartMesh m=o->chart_mesh;
    B32 upload=s->chart_revision!=m.revision;
    if(upload)
    {
      // A queued draw retains its own handles until Metal retires the frame.
      wh_chart_retire(s);
      if(m.index_count)
      {
        s->chart_vertices=r_buffer_alloc(R_ResourceKind_Stream,m.vertex_count*11*sizeof(F32),(void *)m.vertices);
        s->chart_indices=r_buffer_alloc(R_ResourceKind_Stream,m.index_count*sizeof(U32),(void *)m.indices);
      }
      s->chart_revision=m.revision;
    }
    d->chart_vertices=s->chart_vertices;
    d->chart_indices=s->chart_indices;
    if(s->prism_trace && m.index_count && uishell_overview_benchmark.frame%90==0)
    {fprintf(stderr,"Chart vertices=%llu indices=%llu\n",(unsigned long long)m.vertex_count,(unsigned long long)m.index_count);}
    if(s->prism_trace && uishell_overview_benchmark.enabled && getenv("WH_BENCH_CHART_TRACE"))
    {
      fprintf(stderr,"Chart frame=%u revision=%llu upload=%d bytes=%llu\n",uishell_overview_benchmark.frame,
              (unsigned long long)m.revision,upload,(unsigned long long)(m.vertex_count*11*sizeof(F32)+m.index_count*sizeof(U32)));
    }
  }
  U64 captions=single ? 0 : wheelhouse_presentation_caption(s->core,0,0);
  d->cells=push_array(arena,WH_Cell,f->tile_count+f->cluster_count+f->group_count+captions);
  Vec2F32 cursor=sub_2f32(ui_mouse(),o->region.p0);
  F32 hit[2]={0};
  F32 px=2*cursor.x/dim.x-1,py=1-2*cursor.y/dim.y;
  U64 picked;
#if WH_PRISM_PAGES
  // Resolve pointer input before this frame can replace the previous
  // image. Native draws and keyboard navigation retain the host chart.
  U32 blocked=0;
  U32 input_frame=wh_page_frame();
  if(ws->render_ready) {d->draw_frame=&s->page_draw_frame;}
  if(d->chart && s->page_trial && s->page_draw_frame)
  {
    WH_PageView view=wh_page_view(o,d);
    // Input sees the preceding draw. The next layout may already have
    // translated the scene within the window while keeping the same lens.
    Rng2F32 drawn=s->page_draw_rect;
    Vec2F32 span=dim_2f32(drawn);
    Vec2F32 local=sub_2f32(ui_mouse(),drawn.p0);
    px=2*local.x/Max(1.f,span.x)-1;
    py=1-2*local.y/Max(1.f,span.y);
    picked=contains_2f32(drawn,ui_mouse()) ? wh_pages_pick(s->page_trial,s->page_source,&view,px,py,hit,&blocked) : max_U64;
    if(blocked && s->prism_trace)
      fprintf(stderr,"World blocked frame=%u source=%u\n",input_frame,s->page_source);
    if(picked>=d->count) {picked=max_U64;}
    if(s->prism_trace)
      fprintf(stderr,"World pick frame=%u source=%u page=%llu at=%.5f,%.5f hit=%.3f,%.3f\n",
              input_frame,s->page_source,(unsigned long long)picked,px,py,hit[0],hit[1]);
  }
  else
#endif
  {picked=wh_surface_pick(d,px,py,hit);}
  Vec2F32 point=v2f32(hit[0],hit[1]);
  // The page owns its gestures. Placement marks only describe the
  // projected occurrences and never create a second hit-test path.
  if(d->chart && uishell_placement_annotating)
  {
    UIShell_OverviewMarks marks=wh_marks(arena,d->count);
    for(U64 i=0;i<d->count;i++)
    {
      if(!d->patches[i].visible) {continue;}
      const WheelhouseOverviewCluster *cluster=single ? &f->clusters[start+i] : 0;
      const WheelhouseOverviewGroup *group=&f->groups[cluster ? cluster->group : i];
      WheelhouseOverviewRect r={0};
      if(!wheelhouse_chart_target(d->chart,i,cluster ? cluster->bounds : group->bounds,&r)) {continue;}
      Rng2F32 box=r2f32p(r.x0*dim.x,r.y0*dim.y,r.x1*dim.x,r.y1*dim.y);
      String8 title=uishell_overview_text(arena,cluster ? cluster->label : group->heading);
      U64 count=cluster ? cluster->count : group->count;
      ui_set_next_rect(box);
      UI_Box *mark=ui_build_box_from_key(0,ui_key_zero());
      wh_mark(&marks,dim,box,group->group_id,cluster ? cluster->cluster_id : 0,0,ws,mark,
              push_str8f(arena,"%S · %I64u",title,count));
    }
  }
  for(U64 i=0;i<d->count;i++)
  {
    if(!d->patches[i].visible) {continue;}
    if(!single)
    {
      WH_Cell *head=d->cells+d->used++;
      head->label=wh_page_rect(d,f->groups[i].heading_rect);
      head->name=uishell_overview_text(arena,f->groups[i].heading);
      head->current=1;
    }
  }
  for(U64 i=0;i<captions;i++)
  {
    WheelhouseCaption cap={0};
    wheelhouse_presentation_caption(s->core,i,&cap);
    if(cap.group>=d->count || !d->patches[cap.group].visible){continue;}
    WH_Cell *head=d->cells+d->used++;
    head->label=wh_page_rect(d,cap.rect);
    head->name=uishell_overview_text(arena,cap.text);
  }
  // These boxes describe the projected tiles to the Placement Tree. The
  // panel retains all pointer and gesture ownership.
  WheelhouseOverviewRect *targets=0;
  if(!f->tile_count) {s->overview_cursor.active=0;}
  B32 want_targets=uishell_placement_annotating || s->overview_cursor.active;
  for(UI_Event *evt=0; !want_targets && ui_next_event(&evt);)
  {want_targets=evt->kind==UI_EventKind_Navigate || evt->kind==UI_EventKind_Press;}
  if(want_targets && f->tile_count)
  {
    targets=push_array_no_zero(arena,WheelhouseOverviewRect,f->tile_count);
    B32 valid=d->chart ? wheelhouse_chart_regions(d->chart,f,&o->projection,0,targets,f->tile_count)
                       : wheelhouse_panel_targets(f,&o->projection,d->patches,targets,f->tile_count);
    if(!valid) {targets=0;}
  }
  U64 focus_index=targets ? uishell_overview_keyboard(ws,o,move,targets,0) : max_U64;
  U64 eligible=0,requested=0;
  B32 probe=uishell_overview_benchmark.enabled && !uishell_overview_benchmark.live &&
            !uishell_overview_benchmark.interactive && getenv("WH_BENCH_PANEL_PROBES")!=0;
  B32 has_item=0;
  U64 item_index=0;
  for(U64 i=0;i<f->tile_count;i++)
  {
    const WheelhouseOverviewTile *t=f->tiles+i;
    if(nested && t->group!=f->group){continue;}
    U64 index=single ? t->cluster : t->group;
    if(index>=d->count || !d->patches[index].visible) {continue;}
    if(index==picked && (contains_2f32(wh_patch_rect(t->rect),point) || contains_2f32(wh_patch_rect(t->label),point)))
    { has_item=1; item_index=i; }
    WH_Cell *cell=d->cells+d->used++;
    cell->rect=wh_page_rect(d,t->rect);
    cell->label=wh_page_rect(d,t->label);
    cell->name=uishell_overview_text(arena,t->title);
    if(t->view!=WHEELHOUSE_ITEM_VIEW_LIVE_PREVIEW){cell->status=uishell_overview_text(arena,t->status);}
    if(d->chart && i==focus_index && getenv("WH_GLOBE_FOCUS"))
    {
      F32 x=(t->rect.x0+t->rect.x1)*.5f, y=(t->rect.y0+t->rect.y1)*.5f;
      F32 mount[16]={0};
      d->show_focus=wheelhouse_chart_mount(d->chart,index,x,y,mount);
      if(d->show_focus)
      {
        MemoryCopy(&d->focus_mount,mount,sizeof(mount));
#if WH_PRISM_PAGES
        d->mount_page=(U32)index+1;
        d->mount_point[0]=x;
        d->mount_point[1]=y;
#endif
      }
      if(probe)
      {
        fprintf(stderr,"Mount frame=%u tile=%llu page=%llu visible=%d clip=%f,%f,%f\n",
                uishell_overview_benchmark.frame,(unsigned long long)i,(unsigned long long)index,d->show_focus,
                mount[12],mount[13],mount[15]);
      }
    }
    cell->current=t->current;
    cell->attention=t->attention;
    CFG_ID id=uishell_workspace_cfg_id_from_id(uishell_workspace_id_from_core(t->workspace_id));
    if(uishell_placement_annotating && id && targets && targets[i].x1>targets[i].x0 && targets[i].y1>targets[i].y0)
    {
#if WH_PRISM_PAGES
      cell->placed=1;
#endif
      WheelhouseOverviewRect a=targets[i];
      ui_set_next_rect(r2f32p(a.x0*dim.x,a.y0*dim.y,a.x1*dim.x,a.y1*dim.y));
      UI_Box *tile=ui_build_box_from_key(0,ui_key_zero());
      uishell_placement_annotate_tile(tile,cfg_node_from_id(ws->cfg_id),cfg_node_from_id(id),cell->name,
                                      (t->current ? UI_AnnotationFlag_Selected : 0)|(focus_index==i ? UI_AnnotationFlag_Focused : 0));
    }
    if(id && t->view==WHEELHOUSE_ITEM_VIEW_LIVE_PREVIEW)
    {
      UIShell_OverviewBenchmark *b=&uishell_overview_benchmark;
      if(b->enabled && getenv("WH_BENCH_PANEL_AGE"))
      {
        for(U32 j=0;j<b->count;j++) {if(b->owners[j]==id){cell->probe_slot=j+1;break;}}
      }
      eligible++;
      B32 demand=!o->panel_previews || o->panel_previews[i];
      if(probe) {wh_probe_preview(d,index,i,t->rect,demand);}
      if(demand)
      {
        rd_workspace_preview_demand_push(ws,id,Min(dim.x,dim_2f32(cell->rect).x));
        requested++;
      }
      RD_SurfaceCacheNode *n=rd_window_surface_node_lookup(ws,rd_workspace_surface_key(id).u64[0]);
      cell->wrapper=n && n->rendered_hash;
      cell->preview=cell->wrapper ? n : rd_window_surface_node_lookup(ws,rd_workspace_preview_surface_key(id));
    }
  }
  for(U64 i=0;i<f->cluster_count;i++)
  {
    const WheelhouseOverviewCluster *c=f->clusters+i;
    if(nested && c->group!=f->group){continue;}
    U64 index=single ? i-start : c->group;
    if(c->open || index>=d->count || !d->patches[index].visible) {continue;}
    WH_Cell *cell=d->cells+d->used++;
    cell->rect=wh_page_rect(d,c->bounds);
    cell->name=push_str8f(arena,"%I64u  %S",(U64)c->count,uishell_overview_text(arena,c->label));
    cell->attention=c->attention!=0;
  }
  if(s->prism_trace && uishell_overview_benchmark.enabled && getenv("WH_BENCH_PREVIEWS"))
  {
    if(d->globe)
    {
      fprintf(stderr,"Globe frame=%u panels=%llu pitch=%.6f manual=%d\n",
              uishell_overview_benchmark.frame,(unsigned long long)d->count,o->panel_pitch,s->lens_adjusted);
    }
    fprintf(stderr,"Panel frame=%u eligible=%llu requested=%llu built=%llu filtered=%d\n",
            uishell_overview_benchmark.frame,eligible,requested,ws->workspace_surface_entry_count,!!o->panel_previews);
  }
#if WH_PRISM_PAGES
    UIShell_OverviewBenchmark *bench=&uishell_overview_benchmark;
    // Capture paths belong exclusively to scripted replay. Ordinary
    // windows explicitly opt in to the on-device observer.
    const char *pages=getenv("WHEELHOUSE_PRISM_WORLD_PAGES");
    B32 observe=bench->enabled ? (bench->interactive ? getenv("WH_BENCH_LIVE_PAGES")!=0 :
                                 getenv("WH_BENCH_WORLD_PAGES")!=0) : (pages && !strcmp(pages,"1"));
    if(d->chart && observe) { wh_page_trial(ws,o,d,size); }
#endif
  ui_box_equip_custom_draw(scene,wh_spatial_draw,d);
  for(UI_Event *evt=0;ui_next_event(&evt);)
  {
    if(evt->kind==UI_EventKind_Magnify && contains_2f32(o->region,evt->pos))
    {
      s->lens_adjusted=1;
      s->lens_zoom=Clamp(.4f,s->lens_zoom*uishell_overview_scale_from_event(evt),6.f);
      if(s->prism_trace) {fprintf(stderr,"Spatial magnify zoom=%.4f\n",s->lens_zoom);}
      ui_eat_event(evt);rd_request_frame();
    }
  }
  UI_Signal sig=ui_signal_from_box(scene);
  if(ui_pressed(sig)){s->lens_drag=v2f32(s->lens_yaw,s->lens_pitch);s->overview_dragged=0;}
  if(ui_dragging(sig))
  {
    Vec2F32 delta=ui_drag_delta();
    if(Max(abs_f32(delta.x),abs_f32(delta.y))>4){s->overview_dragged=1;}
    if(s->overview_dragged)
    {
      s->lens_adjusted=1;
      s->lens_yaw=s->lens_drag.x-delta.x*2.5f/dim.x/s->lens_zoom;
      s->lens_pitch=s->lens_drag.y-delta.y*2.5f/dim.y/s->lens_zoom;
      rd_request_frame();
    }
  }
  F32 scroll=sig.scroll_px.y+sig.scroll.y*30.f;
  if(scroll!=0)
  {
    s->lens_adjusted=1;
    s->lens_zoom=Clamp(.4f,s->lens_zoom*exp(-scroll*.004),6.f);
    rd_request_frame();
  }
  if(s->lens_mode==1)
  {
    F32 end=Min(.52f,3.864f/d->count)*(d->count-1)*.5f;
    s->lens_yaw=Clamp(-end,s->lens_yaw,end);
  }
  F32 vertical=s->lens_mode==1 ? .55f/s->lens_zoom : 1.57f;
  s->lens_pitch=Clamp(-vertical,s->lens_pitch,vertical);
#if WH_PRISM_PAGES
  // Pressing can clear focus and remove the marker before release.
  // A late surface must never turn a press on empty space or a
  // different tile into a click on the workspace now under the cursor.
  if(ui_pressed(sig))
  {
    s->page_press_active=d->chart && s->page_trial;
    s->page_press_tile=has_item;
    s->page_press_item=has_item ? f->tiles[item_index].item_id : 0;
    s->page_press_blocked=blocked || (s->page_press_active && picked==max_U64);
  }
  if(s->page_press_active && ui_clicked(sig) &&
     (has_item!=s->page_press_tile || (has_item && f->tiles[item_index].item_id!=s->page_press_item)))
  {
    s->page_press_blocked=1;
  }
  if(s->page_press_blocked && ui_clicked(sig))
  {
    picked=max_U64;
    has_item=0;
    if(s->prism_trace){fprintf(stderr,"World blocked release frame=%u\n",input_frame);}
  }
  if(ui_released(sig)){s->page_press_blocked=s->page_press_active=0;}
#endif
  U64 item=has_item ? f->tiles[item_index].item_id : 0;
  if(s->prism_trace && (ui_released(sig) || scroll!=0 || ui_pressed(sig)))
    fprintf(stderr,"Spatial mode=%u yaw=%.4f pitch=%.4f zoom=%.4f drag=%d hit=%d click=%d item=%llu\n",
            s->lens_mode,s->lens_yaw,s->lens_pitch,s->lens_zoom,(int)s->overview_dragged,(int)has_item,
            (int)ui_clicked(sig),(unsigned long long)item);
  if(ui_clicked(sig) && !s->overview_dragged && picked!=max_U64)
  {
    if(has_item)
    {
      move->activates=1;
      move->activate_item=item;
#if WH_PRISM_PAGES
      if(s->prism_trace && uishell_overview_benchmark.enabled)
      {
        move->pointer_workspace=uishell_workspace_cfg_id_from_id(uishell_workspace_id_from_core(f->tiles[item_index].workspace_id));
      }
#endif
    }
    else if(o->catalog && o->inspector)
    {
      U64 id=single ? f->clusters[start+picked].cluster_id : f->groups[picked].group_id;
      for(U64 i=0;i<captions;i++)
      {
        WheelhouseCaption cap={0};
        wheelhouse_presentation_caption(s->core,i,&cap);
        if(cap.group==picked && contains_2f32(wh_patch_rect(cap.rect),point)){id=cap.id;break;}
      }
      wh_pick_group(s,id);
    }
    else {move->zooms=1;move->zoom_group=nested ? f->group : single ? 0 : picked;}
  }
}
