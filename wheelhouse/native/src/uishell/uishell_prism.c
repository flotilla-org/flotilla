// Optional Metal underlay. The shell keeps the camera, previews and input.
typedef struct UIShell_PrismTile UIShell_PrismTile;
struct UIShell_PrismTile
{
  F32 rect[4];
  U64 group;
  U32 current, attention, summary_count;
};

extern void *wh_prism_new(void);
extern int wh_prism_step(void *, UIShell_PrismTile *, size_t, U32, U32, void **);
extern void wh_prism_free(void *);

internal R_Handle
uishell_prism_retain(void *raw)
{
  id<MTLTexture> image = (id<MTLTexture>)raw;
  R_Handle handle = {0};
  if(!image || image.device != r_mtl_state->device) { return handle; }
  MutexScopeW(r_mtl_state->device_rw_mutex)
  {
    R_MTL_Tex2D *tex = r_mtl_state->free_tex2d;
    if(tex) { SLLStackPop(r_mtl_state->free_tex2d); }
    else { tex = push_array_no_zero(r_mtl_state->arena, R_MTL_Tex2D, 1); }
    MemoryZeroStruct(tex);
    tex->texture = [image retain];
    tex->kind = R_ResourceKind_Dynamic;
    tex->format = R_Tex2DFormat_RGBA8;
    tex->size = v2s32(image.width, image.height);
    handle = r_mtl_handle_from_tex2d(tex);
  }
  return handle;
}

typedef struct { R_Handle image; Rng2F32 local; } UIShell_PrismDraw;

internal UI_BOX_CUSTOM_DRAW(uishell_prism_draw)
{
  UIShell_PrismDraw *draw = user_data;
  R_Handle *handle = &draw->image;
  Rng2F32 dst = r2f32(add_2f32(draw->local.p0,box->rect.p0),add_2f32(draw->local.p1,box->rect.p0));
  Vec2S32 size = r_size_from_tex2d(*handle);
  DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear)
  {
    dr_img(dst, r2f32p(0, 0, size.x, size.y), *handle, v4f32(1,1,1,1), 0,0,0);
  }
}

internal void
uishell_prism_layer(UIShell_Overview *o, Arena *arena, UI_Box *scene)
{
  UIShell_SidebarState *s = o->state;
  WheelhouseOverviewFrame *f = o->frame;
  if(!s->prism && !s->prism_disabled)
  {
    char *flag = getenv("WHEELHOUSE_PRISM");
    if(flag && flag[0] == '1')
    {
      s->prism_trace = getenv("WHEELHOUSE_PRISM_TRACE") != 0;
      s->prism_pending_since = now_time_us();
      s->prism = wh_prism_new();
    }
    s->prism_disabled = !s->prism;
  }
  if(s->prism_disabled || f->tile_count > 512) { return; }
  U64 count = f->tile_count;
  for(U64 i = 0; i < f->cluster_count; i++)
  {
    if(!f->clusters[i].open) { count++; }
  }
  if(!count || count > 512) { return; }
  WheelhouseOverviewRect bounds = f->bounds;
  F64 w = bounds.x1 - bounds.x0, h = bounds.y1 - bounds.y0;
  if(!(w > 0 && h > 0)) { return; }
  UIShell_PrismTile *parts = push_array(arena, UIShell_PrismTile, count);
  U64 live = 0, cards = 0;
  for(U64 i = 0; i < f->tile_count; i++)
  {
    const WheelhouseOverviewTile *tile = &f->tiles[i];
    if(tile->group >= f->group_count) { return; }
    live += tile->view == WHEELHOUSE_ITEM_VIEW_LIVE_PREVIEW;
    cards += tile->view == WHEELHOUSE_ITEM_VIEW_CARD;
    WheelhouseOverviewRect r = tile->rect;
    parts[i] = (UIShell_PrismTile){{(r.x0-bounds.x0)/w, (r.y0-bounds.y0)/h,
                                    (r.x1-bounds.x0)/w, (r.y1-bounds.y0)/h},
                                   f->groups[tile->group].group_id, tile->current, tile->attention, 0};
  }
  U64 next = f->tile_count;
  for(U64 i = 0; i < f->cluster_count; i++)
  {
    const WheelhouseOverviewCluster *cluster = &f->clusters[i];
    if(cluster->open) { continue; }
    if(cluster->group >= f->group_count) { return; }
    WheelhouseOverviewRect r = cluster->bounds;
    parts[next++] = (UIShell_PrismTile){{(r.x0-bounds.x0)/w, (r.y0-bounds.y0)/h,
                                         (r.x1-bounds.x0)/w, (r.y1-bounds.y0)/h},
                                        f->groups[cluster->group].group_id, cluster->current,
                                        cluster->attention != 0, (U32)Min(cluster->count, 8)};
  }
  F64 scale = 1536./Max(w,h);
  void *raw = 0;
  int result = wh_prism_step(s->prism, parts, count, Max(32,w*scale), Max(32,h*scale), &raw);
  if(s->prism_trace)
  {
    fprintf(stderr, "Prism frame=%llu version=%llu result=%d live=%llu card=%llu chip=%llu closed=%llu flying=%u\n",
            (unsigned long long)rd_state->frame_index, (unsigned long long)f->content_version, result,
            (unsigned long long)live, (unsigned long long)cards, (unsigned long long)(f->tile_count-live-cards),
            (unsigned long long)(count-f->tile_count), f->flying);
  }
  if(result == 1)
  {
    if(!s->prism_pending_since) { s->prism_pending_since = now_time_us(); }
    rd_request_frame();
    return;
  }
  if(result == 2)
  {
    R_Handle handle = uishell_prism_retain(raw);
    if(!r_handle_match(s->prism_image, r_handle_zero())) { r_tex2d_release(s->prism_image); }
    s->prism_image = handle;
    if(s->prism_trace && !r_handle_match(handle, r_handle_zero()))
    {
      fprintf(stderr, "Prism Metal tiles=%llu wait_us=%llu frame=%llu\n", (unsigned long long)f->tile_count,
              (unsigned long long)(now_time_us()-s->prism_pending_since), (unsigned long long)rd_state->frame_index);
    }
    s->prism_pending_since = 0;
  }
  if(result < 0 || r_handle_match(s->prism_image, r_handle_zero()))
  {
    s->prism_disabled = 1;
    return;
  }
  UIShell_PrismDraw *draw = push_array(ui_build_arena(), UIShell_PrismDraw, 1);
  draw->image = s->prism_image;
  draw->local = uishell_overview_rect(o,bounds);
  ui_box_equip_custom_draw(scene, uishell_prism_draw, draw);
}
