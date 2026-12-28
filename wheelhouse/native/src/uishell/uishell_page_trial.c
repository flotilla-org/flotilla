// Opt-in native observer and isolated signed replay. See tools/prism-overview/SPATIAL-COMPOSITION.md.
typedef struct
{
  U64 revision,content;
  size_t group;
  U32 mode,extent[2],mount_page;
  F32 mount_point[2];
} WH_PageView;

typedef struct
{
  U32 size[2],frame;
  WH_PageView view;
  F32 lens[4],bounds[4];
  size_t count;
  F32 (*panels)[4];
  F32 (*vertices)[11];
  U32 *indices;
  U32 foreground;
  void (*wake)(void);
  U32 waiting;
} WH_PageCapture;

extern const void *wh_pages_take(void **,const WH_PageCapture *,const void **);
extern const void *wh_pages_poll(void *,U32,const WH_PageView *,U32 *);
extern const void *wh_pages_acquire_image(void *);
extern void wh_pages_hold_image(const void *);
extern void wh_pages_release_image(const void *);
extern void wh_pages_hold(const void *);
extern void wh_pages_release(const void *);
extern void wh_pages_result(const void *,U32);

extern size_t wh_pages_pick(void *,U32,const WH_PageView *,F32,F32,F32 *,U32 *);

internal WH_PageView
wh_page_view(UIShell_Overview *o, WH_Spatial *d)
{
  Vec2F32 dim=dim_2f32(o->region);
  return (WH_PageView){o->chart_mesh.revision,o->frame->content_version,o->frame->group,o->frame->mode,
                    {(U32)(dim.x+.5f),(U32)(dim.y+.5f)},d->mount_page,{d->mount_point[0],d->mount_point[1]}};
}

internal void
wh_page_trial(RD_WindowState *ws, UIShell_Overview *o, WH_Spatial *d, Vec2S32 size)
{
  UIShell_SidebarState *s=o->state;
  if(!r_handle_match(s->page_loan,r_handle_zero()))
  {
    r_tex2d_release(s->page_loan);
    s->page_loan=r_handle_zero();
  }
  U32 frame=wh_page_frame();
  B32 waiting=0,prepare_only=0;
  B32 interactive=!uishell_overview_benchmark.enabled || uishell_overview_benchmark.interactive;
  B32 foreground=interactive || getenv("WH_BENCH_PAGE_PRESENT")!=0;
  WH_PageView view=wh_page_view(o,d);
  if(!o->chart_mesh.index_count || !view.extent[0] || !view.extent[1] ||
     view.extent[0]>8192 || view.extent[1]>8192) {return;}
  // Background surfaces can change even on builds with no window draw.
  // Subscribe before deciding whether this window can consume a ticket.
  if(interactive && !o->frame->flying) {ws->workspace_observe_tick=rd_state->frame_index+1;}
  // A worker wake can build UI without a drawable. Keep both the displayed
  // pick map and the writable ticket intact until Metal can use them.
  if(foreground && !ws->render_ready)
  {
    if(!s->page_trial || r_handle_match(s->page_image,r_handle_zero()) ||
       s->page_source<s->page_dirty_frame || view.revision!=s->page_revision ||
       view.content!=s->page_content || ws->workspace_change_tick!=s->page_generation)
    {
      // The legacy pump may already have a drawable and no next event.
      // Schedule one draw, unless the shell already awaits presentation.
      if(!ws->render_pending) {rd_request_frame_at(now_time_us());}
      if(s->prism_trace) {fprintf(stderr,"World page deferred frame=%u\n",frame);}
    }
    return;
  }
  if(foreground)
  {
    U32 source=0;
    const void *shown=wh_pages_poll(s->page_trial,frame,&view,&source);
    if(!shown || source!=s->page_source || r_handle_match(s->page_image,r_handle_zero()))
    {
      if(!r_handle_match(s->page_image,r_handle_zero())) {r_tex2d_release(s->page_image);}
      const void *lease=shown ? wh_pages_acquire_image(s->page_trial) : 0;
      s->page_image=lease ? uishell_prism_import((void *)shown,lease,wh_pages_hold_image,wh_pages_release_image)
                          : r_handle_zero();
      s->page_source=source;
    }
    if(!o->frame->flying && !r_handle_match(s->page_image,r_handle_zero()))
    {
      d->page_image=s->page_image;
      d->source=source;
      d->draw_rect=&s->page_draw_rect;
      d->trace=s->prism_trace;
      d->revision=view.revision;
    }
    if(o->frame->flying) {return;}
    if(interactive)
    {
      // UI frames can stop as soon as the last terminal becomes quiet.
      // Arm a worker wake only while visible content is outstanding.
      // Delivery itself must never count as new demand.
      U64 generation=ws->workspace_change_tick;
      if(generation!=s->page_generation || view.revision!=s->page_revision || view.content!=s->page_content)
      {
        s->page_generation=generation;
        s->page_revision=view.revision;
        s->page_content=view.content;
        s->page_dirty_frame=frame;
        if(s->prism_trace)
          fprintf(stderr,"World dirty frame=%u generation=%llu revision=%llu\n",frame,
                  (unsigned long long)generation,(unsigned long long)view.revision);
      }
      waiting=!shown || source<s->page_dirty_frame;
    }
  }
  else if(frame%90<72) {return;}
  else if(getenv("WH_BENCH_PANEL_DRAIN") && getenv("WH_BENCH_PANEL_AGE"))
  {
    // A settled snapshot needs the last visible glyph builds in the actual
    // wrappers. A free GPU ticket says nothing about host render admission.
    UIShell_OverviewBenchmark *b=&uishell_overview_benchmark;
    prepare_only=b->source_frame==frame;
    for(U64 i=0;!prepare_only && i<d->used;i++)
    {
      WH_Cell *cell=d->cells+i;
      // Probe slots also include culled cells. Their wrappers may
      // intentionally never be built, even in a fully settled view.
      if(!cell->placed || !cell->probe_slot) {continue;}
      U32 slot=cell->probe_slot-1;
      if(!cell->wrapper || !cell->preview ||
         cell->preview->last_render_frame_index<b->bucket_frame[slot])
      {
        fprintf(stderr,"World page awaiting wrapper frame=%u slot=%u\n",frame,slot);
        prepare_only=1;
      }
    }
  }
  F32 (*pages)[4]=(F32 (*)[4])push_array_no_zero(ui_build_arena(),F32,4*d->count);
  for(U64 i=0;i<d->count;i++) {MemoryCopy(pages[i],d->patches[i].bounds,sizeof(pages[i]));}
  WH_PageCapture c={{size.x,size.y},frame,view,
                    {o->panel_aspect,o->panel_yaw,o->panel_pitch,o->panel_zoom},
                    {d->bounds.x0,d->bounds.y0,d->bounds.x1,d->bounds.y1},d->count,prepare_only ? 0 : pages,wh_pin_vertices,wh_pin_indices,foreground,
                    interactive ? wm_send_wakeup_event : 0,(U32)waiting};
  const void *raw=0;
  const void *ticket=wh_pages_take(&s->page_trial,&c,&raw);
  if(!ticket) {return;}
  id<MTLTexture> image=(id<MTLTexture>)raw;
  if(!image || image.device!=r_mtl_state->device || image.pixelFormat!=MTLPixelFormatRGBA16Float)
  {
    wh_pages_release(ticket);
    return;
  }
  MutexScopeW(r_mtl_state->device_rw_mutex)
  {
    R_MTL_Tex2D *tex=r_mtl_state->free_tex2d;
    if(tex) {SLLStackPop(r_mtl_state->free_tex2d);}
    else {tex=push_array_no_zero(r_mtl_state->arena,R_MTL_Tex2D,1);}
    MemoryZeroStruct(tex);
    tex->texture=[image retain];
    tex->kind=R_ResourceKind_Static;
    tex->format=R_Tex2DFormat_RGBA16;
    tex->size=size;
    tex->read_lease=ticket;
    tex->hold_read=wh_pages_hold;
    tex->end_read=wh_pages_release;
    tex->read_result=wh_pages_result;
    d->atlas=s->page_loan=r_mtl_handle_from_tex2d(tex);
  }
  if(s->prism_trace) {fprintf(stderr,"World page lent frame=%u revision=%llu count=%llu\n",frame,(unsigned long long)c.view.revision,(unsigned long long)d->count);}
}
