// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

////////////////////////////////
//~ rjf: Generated Code

#define DR_StackPushImpl(name_upper, name_lower, type, val) \
DR_Bucket *bucket = dr_top_bucket();\
type old_val = bucket->top_##name_lower->v;\
DR_##name_upper##Node *node = push_array(dr_thread_ctx->arena, DR_##name_upper##Node, 1);\
node->v = (val);\
SLLStackPush(bucket->top_##name_lower, node);\
return old_val

#define DR_StackPopImpl(name_upper, name_lower, type) \
DR_Bucket *bucket = dr_top_bucket();\
type popped_val = bucket->top_##name_lower->v;\
SLLStackPop(bucket->top_##name_lower);\
return popped_val

#define DR_StackTopImpl(name_upper, name_lower, type) \
DR_Bucket *bucket = dr_top_bucket();\
type top_val = bucket->top_##name_lower->v;\
return top_val

#include "generated/draw.meta.c"

////////////////////////////////
//~ rjf: Basic Helpers

internal U64
dr_hash_from_string(String8 string)
{
  U64 result = 5381;
  for(U64 i = 0; i < string.size; i += 1)
  {
    result = ((result << 5) + result) + string.str[i];
  }
  return result;
}

////////////////////////////////
//~ rjf: Fancy String Type Functions

internal void
dr_fstrs_push_front(Arena *arena, DR_FStrList *list, DR_FStr *str)
{
  DR_FStrNode *n = push_array_no_zero(arena, DR_FStrNode, 1);
  MemoryCopyStruct(&n->v, str);
  SLLQueuePushFront(list->first, list->last, n);
  list->node_count += 1;
  list->total_size += str->string.size;
}

internal void
dr_fstrs_push(Arena *arena, DR_FStrList *list, DR_FStr *str)
{
  DR_FStrNode *n = push_array_no_zero(arena, DR_FStrNode, 1);
  MemoryCopyStruct(&n->v, str);
  SLLQueuePush(list->first, list->last, n);
  list->node_count += 1;
  list->total_size += str->string.size;
}

internal void
dr_fstrs_push_new_(Arena *arena, DR_FStrList *list, DR_FStrParams *params, DR_FStrParams *overrides, String8 string)
{
  DR_FStr fstr = {string, *params};
  if(!fnt_tag_match(fnt_tag_zero(), overrides->font))
  {
    fstr.params.font = overrides->font;
  }
  if(overrides->raster_flags != 0)
  {
    fstr.params.raster_flags = overrides->raster_flags;
  }
  if(overrides->color.x != 0 || overrides->color.y != 0 || overrides->color.z != 0 || overrides->color.w != 0)
  {
    fstr.params.color = overrides->color;
  }
  if(overrides->size != 0)
  {
    fstr.params.size = overrides->size;
  }
  if(overrides->underline_thickness != 0)
  {
    fstr.params.underline_thickness = overrides->underline_thickness;
  }
  if(overrides->strikethrough_thickness != 0)
  {
    fstr.params.strikethrough_thickness = overrides->strikethrough_thickness;
  }
  dr_fstrs_push(arena, list, &fstr);
}

internal void
dr_fstrs_concat_in_place(DR_FStrList *dst, DR_FStrList *to_push)
{
  if(dst->last != 0 && to_push->first != 0)
  {
    dst->last->next = to_push->first;
    dst->last = to_push->last;
    dst->node_count += to_push->node_count;
    dst->total_size += to_push->total_size;
  }
  else if(to_push->first != 0)
  {
    MemoryCopyStruct(dst, to_push);
  }
  MemoryZeroStruct(to_push);
}

internal DR_FStrList
dr_fstrs_copy(Arena *arena, DR_FStrList *src)
{
  DR_FStrList dst = {0};
  for(DR_FStrNode *src_n = src->first; src_n != 0; src_n = src_n->next)
  {
    DR_FStr fstr = src_n->v;
    fstr.string = push_str8_copy(arena, fstr.string);
    dr_fstrs_push(arena, &dst, &fstr);
  }
  return dst;
}

internal String8
dr_string_from_fstrs(Arena *arena, DR_FStrList *list)
{
  String8 result = {0};
  {
    Temp scratch = scratch_begin(&arena, 1);
    String8List parts = {0};
    for(DR_FStrNode *n = list->first; n != 0; n = n->next)
    {
      if(!fnt_tag_match(n->v.params.font, dr_thread_ctx->icon_font))
      {
        str8_list_push(scratch.arena, &parts, n->v.string);
      }
    }
    result = str8_list_join(arena, &parts, 0);
    result = str8_skip_chop_whitespace(result);
    scratch_end(scratch);
  }
  return result;
}

internal FuzzyMatchRangeList
dr_fuzzy_match_find_from_fstrs(Arena *arena, DR_FStrList *fstrs, String8 needle)
{
  Temp scratch = scratch_begin(&arena, 1);
  String8 fstrs_string = {0};
  fstrs_string.size = fstrs->total_size;
  fstrs_string.str = push_array(arena, U8, fstrs_string.size);
  {
    // TODO(rjf): the fact that we only increment on non-icon portions is super weird?
    // we are only doing that because of the rendering of the fuzzy matches, so maybe
    // once that is straightened out, we can fix the code here too...
    U64 off = 0;
    for(DR_FStrNode *n = fstrs->first; n != 0; n = n->next)
    {
      if(!fnt_tag_match(n->v.params.font, dr_thread_ctx->icon_font))
      {
        MemoryCopy(fstrs_string.str + off, n->v.string.str, n->v.string.size);
        off += n->v.string.size;
      }
    }
  }
  FuzzyMatchRangeList ranges = fuzzy_match_find(arena, needle, fstrs_string);
  scratch_end(scratch);
  return ranges;
}

internal F32
dr_raster_scale(void)
{
  F32 result = dr_thread_ctx ? dr_thread_ctx->raster_scale : 1.f;
  result = result == 0 ? 1.f : result;
  return result;
}

internal void
dr_set_raster_scale(F32 raster_scale)
{
  if(dr_thread_ctx != 0)
  {
    dr_thread_ctx->raster_scale = ClampBot(1.f, raster_scale);
  }
}

internal FNT_Run
dr_fnt_run_from_string(FNT_Tag font, F32 size, F32 base_align_px, F32 tab_size_px, FNT_RasterFlags flags, String8 string)
{
  FNT_Run result = fnt_run_from_string_scaled(font, size, dr_raster_scale(), base_align_px, tab_size_px, flags, string);
  return result;
}

internal DR_FRunList
dr_fruns_from_fstrs(Arena *arena, F32 tab_size_px, DR_FStrList *strs)
{
  DR_FRunList run_list = {0};
  F32 base_align_px = 0;
  for(DR_FStrNode *n = strs->first; n != 0; n = n->next)
  {
    DR_FRunNode *dst_n = push_array(arena, DR_FRunNode, 1);
    dst_n->v.run = fnt_run_from_string_scaled(n->v.params.font, n->v.params.size, dr_raster_scale(), base_align_px, tab_size_px, n->v.params.raster_flags, n->v.string);
    dst_n->v.color = n->v.params.color;
    dst_n->v.underline_thickness = n->v.params.underline_thickness;
    dst_n->v.strikethrough_thickness = n->v.params.strikethrough_thickness;
    dst_n->v.icon = (fnt_tag_match(n->v.params.font, dr_thread_ctx->icon_font));
    SLLQueuePush(run_list.first, run_list.last, dst_n);
    run_list.node_count += 1;
    run_list.dim.x += dst_n->v.run.dim.x;
    run_list.dim.y = Max(run_list.dim.y, dst_n->v.run.dim.y);
    base_align_px += dst_n->v.run.dim.x;
  }
  return run_list;
}

internal Vec2F32
dr_dim_from_fstrs(F32 tab_size_px, DR_FStrList *fstrs)
{
  Temp scratch = scratch_begin(0, 0);
  DR_FRunList fruns = dr_fruns_from_fstrs(scratch.arena, tab_size_px, fstrs);
  Vec2F32 dim = fruns.dim;
  scratch_end(scratch);
  return dim;
}

////////////////////////////////
//~ rjf: Top-Level API
//
// (Frame boundaries)

internal void
dr_begin_frame(FNT_Tag icon_font)
{
  if(dr_thread_ctx == 0)
  {
    // Grow in blocks instead of reserving 64 GiB, so capped native runs can start.
    Arena *arena = arena_alloc(.reserve_size = MB(64), .commit_size = MB(8));
    dr_thread_ctx = push_array(arena, DR_ThreadCtx, 1);
    dr_thread_ctx->arena = arena;
    dr_thread_ctx->arena_frame_start_pos = arena_pos(arena);
  }
  arena_pop_to(dr_thread_ctx->arena, dr_thread_ctx->arena_frame_start_pos);
  dr_thread_ctx->free_bucket_selection = 0;
  dr_thread_ctx->top_bucket = 0;
  dr_thread_ctx->icon_font = icon_font;
  dr_thread_ctx->raster_scale = 1.f;
}

internal void
dr_submit_bucket(WM_Window os_window, R_Handle r_window, DR_Bucket *bucket)
{
  r_window_submit(os_window, r_window, &bucket->passes);
}

////////////////////////////////
//~ rjf: Bucket Construction & Selection API
//
// (Bucket: Handle to sequence of many render passes, constructed by this layer)

internal DR_Bucket *
dr_bucket_make(void)
{
  DR_Bucket *bucket = push_array(dr_thread_ctx->arena, DR_Bucket, 1);
  DR_BucketStackInits(bucket);
  return bucket;
}

internal DR_Bucket *
dr_bucket_make_on(Arena *arena)
{
  DR_Bucket *bucket = push_array(arena, DR_Bucket, 1);
  bucket->arena = arena;
  DR_BucketStackInits(bucket);
  return bucket;
}

internal void
dr_push_bucket(DR_Bucket *bucket)
{
  DR_BucketSelectionNode *node = dr_thread_ctx->free_bucket_selection;
  if(node)
  {
    SLLStackPop(dr_thread_ctx->free_bucket_selection);
  }
  else
  {
    node = push_array(dr_thread_ctx->arena, DR_BucketSelectionNode, 1);
  }
  SLLStackPush(dr_thread_ctx->top_bucket, node);
  node->bucket = bucket;
}

internal void
dr_pop_bucket(void)
{
  DR_BucketSelectionNode *node = dr_thread_ctx->top_bucket;
  SLLStackPop(dr_thread_ctx->top_bucket);
  SLLStackPush(dr_thread_ctx->free_bucket_selection, node);
}

internal DR_Bucket *
dr_top_bucket(void)
{
  DR_Bucket *bucket = 0;
  if(dr_thread_ctx->top_bucket != 0)
  {
    bucket = dr_thread_ctx->top_bucket->bucket;
  }
  return bucket;
}

////////////////////////////////
//~ rjf: Bucket Stacks
//
// (Pushing/popping implicit draw parameters)

// NOTE(rjf): (The implementation of the push/pop/top functions is auto-generated)

////////////////////////////////
//~ rjf: Draw Calls
//
// (Apply to the calling thread's currently selected bucket)

//- rjf: rectangles

// NOTE: a fresh UI pass minted mid-surface-bracket (after a non-UI pass like a
// blur or an effect link) must inherit the open surface's target, or its draws
// would escape to the stage
internal R_Pass *
dr_ui_pass(DR_Bucket *bucket, Arena *arena)
{
  B32 was_last_ui = (bucket->passes.last != 0 && bucket->passes.last->v.kind == R_PassKind_UI);
  R_Pass *pass = r_pass_from_kind(arena, &bucket->passes, R_PassKind_UI);
  if(!was_last_ui && bucket->top_surface != 0)
  {
    pass->params_ui->target = bucket->top_surface->target;
    pass->params_ui->target_rect = bucket->top_surface->rect;
  }
  return pass;
}

// Whether the next rect can join the bucket's last batch group: nothing has
// forced a split since its last command (stack_gen), & the state a group
// carries - sample kind, transform, clip, transparency, content version - is
// what is on top of the stacks now. Pushing & popping back to the same value
// keeps one group, so nesting alone doesn't cost draw calls.
internal B32
dr_batch_group_continues(DR_Bucket *bucket, R_BatchGroup2DNode *node)
{
  return (node != 0 &&
          bucket->stack_gen == bucket->last_cmd_stack_gen &&
          node->params.tex_sample_kind == bucket->top_tex2d_sample_kind->v &&
          MemoryMatchStruct(&node->params.xform, &bucket->top_xform2d->v) &&
          MemoryMatchStruct(&node->params.clip, &bucket->top_clip->v) &&
          node->params.transparency == bucket->top_transparency->v &&
          node->params.content_version == bucket->content_version);
}

internal inline R_Rect2DInst *
dr_rect(Rng2F32 dst, Vec4F32 color, F32 corner_radius, F32 border_thickness, F32 edge_softness)
{
  DR_Bucket *bucket = dr_top_bucket();
  Arena *arena = (bucket->arena != 0 ? bucket->arena : dr_thread_ctx->arena);
  R_Pass *pass = dr_ui_pass(bucket, arena);
  R_PassParams_UI *params = pass->params_ui;
  R_BatchGroup2DList *rects = &params->rects;
  R_BatchGroup2DNode *node = rects->last;
  if(!dr_batch_group_continues(bucket, node))
  {
    node = push_array(arena, R_BatchGroup2DNode, 1);
    SLLQueuePush(rects->first, rects->last, node);
    rects->count += 1;
    node->batches = r_batch_list_make(sizeof(R_Rect2DInst));
    node->params.tex = r_handle_zero();
    node->params.tex_sample_kind = bucket->top_tex2d_sample_kind->v;
    node->params.xform           = bucket->top_xform2d->v;
    node->params.clip            = bucket->top_clip->v;
    node->params.transparency    = bucket->top_transparency->v;
    node->params.content_version = bucket->content_version;
  }
  R_Rect2DInst *inst = (R_Rect2DInst *)r_batch_list_push_inst(arena, &node->batches, 256);
  inst->dst = dst;
  inst->src = r2f32p(0, 0, 0, 0);
  inst->colors[Corner_00] = color;
  inst->colors[Corner_01] = color;
  inst->colors[Corner_10] = color;
  inst->colors[Corner_11] = color;
  inst->corner_radii[Corner_00] = corner_radius;
  inst->corner_radii[Corner_01] = corner_radius;
  inst->corner_radii[Corner_10] = corner_radius;
  inst->corner_radii[Corner_11] = corner_radius;
  inst->border_thickness = border_thickness;
  inst->edge_softness = edge_softness;
  inst->white_texture_override = 1.f;
  inst->shear = 0.f;
  bucket->last_cmd_stack_gen = bucket->stack_gen;
  return inst;
}

//- rjf: images

internal inline R_Rect2DInst *
dr_img(Rng2F32 dst, Rng2F32 src, R_Handle texture, Vec4F32 color, F32 corner_radius, F32 border_thickness, F32 edge_softness)
{
  DR_Bucket *bucket = dr_top_bucket();
  Arena *arena = (bucket->arena != 0 ? bucket->arena : dr_thread_ctx->arena);
  R_Pass *pass = dr_ui_pass(bucket, arena);
  R_PassParams_UI *params = pass->params_ui;
  R_BatchGroup2DList *rects = &params->rects;
  R_BatchGroup2DNode *node = rects->last;
  B32 continues = dr_batch_group_continues(bucket, node);
  if(continues && r_handle_match(node->params.tex, r_handle_zero()))
  {
    node->params.tex = texture;
  }
  else if(!continues || !r_handle_match(texture, node->params.tex))
  {
    node = push_array(arena, R_BatchGroup2DNode, 1);
    SLLQueuePush(rects->first, rects->last, node);
    rects->count += 1;
    node->batches = r_batch_list_make(sizeof(R_Rect2DInst));
    node->params.tex             = texture;
    node->params.tex_sample_kind = bucket->top_tex2d_sample_kind->v;
    node->params.xform           = bucket->top_xform2d->v;
    node->params.clip            = bucket->top_clip->v;
    node->params.transparency    = bucket->top_transparency->v;
    node->params.content_version = bucket->content_version;
  }
  R_Rect2DInst *inst = (R_Rect2DInst *)r_batch_list_push_inst(arena, &node->batches, 256);
  inst->dst = dst;
  inst->src = src;
  inst->colors[Corner_00] = color;
  inst->colors[Corner_01] = color;
  inst->colors[Corner_10] = color;
  inst->colors[Corner_11] = color;
  inst->corner_radii[Corner_00] = corner_radius;
  inst->corner_radii[Corner_01] = corner_radius;
  inst->corner_radii[Corner_10] = corner_radius;
  inst->corner_radii[Corner_11] = corner_radius;
  inst->border_thickness = border_thickness;
  inst->edge_softness = edge_softness;
  inst->white_texture_override = 0.f;
  inst->shear = 0.f;
  bucket->last_cmd_stack_gen = bucket->stack_gen;
  return inst;
}

//- rjf: effect passes

internal R_PassParams_Effect *
dr_effect(R_Handle effect, R_Handle source, R_Handle target, Vec4F32 params0, Vec4F32 params1)
{
  DR_Bucket *bucket = dr_top_bucket();
  Arena *arena = (bucket->arena != 0 ? bucket->arena : dr_thread_ctx->arena);
  R_Pass *pass = r_pass_push(arena, &bucket->passes, R_PassKind_Effect);
  R_PassParams_Effect *params = pass->params_effect;
  params->effect = effect;
  params->source = source;
  params->target = target;
  params->params[0] = params0;
  params->params[1] = params1;
  return params;
}

//- rjf: blurs

internal R_PassParams_Blur *
dr_blur(Rng2F32 rect, F32 blur_size, F32 corner_radius)
{
  DR_Bucket *bucket = dr_top_bucket();
  Arena *arena = (bucket->arena != 0 ? bucket->arena : dr_thread_ctx->arena);
  R_Pass *pass = r_pass_from_kind(arena, &bucket->passes, R_PassKind_Blur);
  R_PassParams_Blur *params = pass->params_blur;
  params->rect = rect;
  params->clip = dr_top_clip();
  params->blur_size = blur_size;
  params->corner_radii[Corner_00] = corner_radius;
  params->corner_radii[Corner_01] = corner_radius;
  params->corner_radii[Corner_10] = corner_radius;
  params->corner_radii[Corner_11] = corner_radius;
  // blur the open surface in place, if any (otherwise the window's stage);
  // the next draw's UI pass carries on into that surface (dr_ui_pass)
  if(bucket->top_surface != 0)
  {
    params->target = bucket->top_surface->target;
    params->target_rect = bucket->top_surface->rect;
  }
  return params;
}

//- rjf: 3d rendering pass params

internal R_PassParams_Geo3D *
dr_geo3d_begin(Rng2F32 viewport, Mat4x4F32 view, Mat4x4F32 projection)
{
  DR_Bucket *bucket = dr_top_bucket();
  Arena *arena = (bucket->arena != 0 ? bucket->arena : dr_thread_ctx->arena);
  R_Pass *pass = r_pass_from_kind(arena, &bucket->passes, R_PassKind_Geo3D);
  R_PassParams_Geo3D *params = pass->params_geo3d;
  params->viewport = viewport;
  params->view = view;
  params->projection = projection;
  // composite into the open surface, if any (otherwise the window's stage)
  if(bucket->top_surface != 0)
  {
    params->target = bucket->top_surface->target;
    params->target_rect = bucket->top_surface->rect;
  }
  return params;
}

//- rjf: meshes

internal R_Mesh3DInst *
dr_mesh(R_Handle mesh_vertices, R_Handle mesh_indices, R_GeoTopologyKind mesh_geo_topology, R_GeoVertexFlags mesh_geo_vertex_flags, R_Handle albedo_tex, B32 albedo_tex_sample_is_surface, Mat4x4F32 inst_xform)
{
  DR_Bucket *bucket = dr_top_bucket();
  Arena *arena = (bucket->arena != 0 ? bucket->arena : dr_thread_ctx->arena);
  R_Pass *pass = r_pass_from_kind(arena, &bucket->passes, R_PassKind_Geo3D);
  R_PassParams_Geo3D *params = pass->params_geo3d;
  
  // rjf: mesh batch map not made yet -> make
  if(params->mesh_batches.slots_count == 0)
  {
    params->mesh_batches.slots_count = 64;
    params->mesh_batches.slots = push_array(arena, R_BatchGroup3DMapNode *, params->mesh_batches.slots_count);
  }
  
  // rjf: hash batch group 3d params
  U64 hash = 0;
  U64 slot_idx = 0;
  {
    U64 buffer[] =
    {
      mesh_vertices.u64[0],
      mesh_indices.u64[0],
      (U64)mesh_geo_topology,
      (U64)mesh_geo_vertex_flags,
      albedo_tex.u64[0],
      (U64)dr_top_tex2d_sample_kind(),
      (U64)albedo_tex_sample_is_surface,
    };
    hash = dr_hash_from_string(str8((U8 *)buffer, sizeof(buffer)));
    slot_idx = hash%params->mesh_batches.slots_count;
  }
  
  // rjf: map hash -> existing batch group node
  R_BatchGroup3DMapNode *node = 0;
  {
    for(R_BatchGroup3DMapNode *n = params->mesh_batches.slots[slot_idx]; n != 0; n = n->next)
    {
      if(n->hash == hash)
      {
        node = n;
        break;
      }
    }
  }
  
  // rjf: no batch group node? -> make one
  if(node == 0)
  {
    node = push_array(arena, R_BatchGroup3DMapNode, 1);
    SLLStackPush(params->mesh_batches.slots[slot_idx], node);
    SLLQueuePush_N(params->mesh_batches.insert_first, params->mesh_batches.insert_last, node, insert_next);
    node->hash = hash;
    node->batches = r_batch_list_make(sizeof(R_Mesh3DInst));
    node->params.mesh_vertices = mesh_vertices;
    node->params.mesh_indices = mesh_indices;
    node->params.mesh_geo_topology = mesh_geo_topology;
    node->params.mesh_geo_vertex_flags = mesh_geo_vertex_flags;
    node->params.albedo_tex = albedo_tex;
    node->params.albedo_tex_sample_kind = dr_top_tex2d_sample_kind();
    node->params.albedo_tex_sample_is_surface = albedo_tex_sample_is_surface;
    node->params.xform = mat_4x4f32(1.f);
  }
  
  // rjf: push new instance to batch group
  R_Mesh3DInst *inst = (R_Mesh3DInst *)r_batch_list_push_inst(arena, &node->batches, 256);
  inst->xform = inst_xform;
  inst->albedo_tex_remap = v4f32(0, 0, 1, 1);
  return inst;
}

//- rjf: collating one pre-prepped bucket into parent bucket

internal void
dr_sub_bucket(DR_Bucket *bucket)
{
  DR_Bucket *src = bucket;
  DR_Bucket *dst = dr_top_bucket();
  Arena *arena = (dst->arena != 0 ? dst->arena : dr_thread_ctx->arena);
  Rng2F32 dst_clip = dr_top_clip();
  B32 dst_clip_is_set = !(dst_clip.x0 == 0 && dst_clip.x1 == 0 &&
                          dst_clip.y0 == 0 && dst_clip.y1 == 0);
  for(R_PassNode *n = src->passes.first; n != 0; n = n->next)
  {
    R_Pass *src_pass = &n->v;
    R_Pass *dst_pass = r_pass_from_kind(arena, &dst->passes, src_pass->kind);
    switch(dst_pass->kind)
    {
      default:{dst_pass->params = src_pass->params;}break;
      case R_PassKind_UI:
      {
        R_PassParams_UI *src_ui = src_pass->params_ui;
        R_PassParams_UI *dst_ui = dst_pass->params_ui;
        for(R_BatchGroup2DNode *src_group_n = src_ui->rects.first;
            src_group_n != 0;
            src_group_n = src_group_n->next)
        {
          R_BatchGroup2DNode *dst_group_n = push_array(arena, R_BatchGroup2DNode, 1);
          SLLQueuePush(dst_ui->rects.first, dst_ui->rects.last, dst_group_n);
          dst_ui->rects.count += 1;
          MemoryCopyStruct(&dst_group_n->params, &src_group_n->params);
          dst_group_n->batches = src_group_n->batches;
          dst_group_n->params.xform = dr_top_xform2d();
          B32 clip_is_set = !(dst_group_n->params.clip.x0 == 0 &&
                              dst_group_n->params.clip.y0 == 0 &&
                              dst_group_n->params.clip.x1 == 0 &&
                              dst_group_n->params.clip.y1 == 0);
          if(clip_is_set)
          {
            Rng2F32 og_clip = dst_group_n->params.clip;
            Mat3x3F32 xform = dst_group_n->params.xform;
            dst_group_n->params.clip = r2f32(xform_3f32(v3f32(og_clip.x0, og_clip.y0, 1), xform).xy,
                                             xform_3f32(v3f32(og_clip.x1, og_clip.y1, 1), xform).xy);
          }
          if(dst_clip_is_set)
          {
            dst_group_n->params.clip = clip_is_set ? intersect_2f32(dst_clip, dst_group_n->params.clip) : dst_clip;
          }
        }
      }break;
    }
  }
  // The groups above share src's batches. A rect joining the last of them
  // would be written into src's memory, and a retained src (a Rich Text
  // Block's) would keep it, or a link to this frame's arena, from then on.
  dst->stack_gen += 1;
}

//- re-emitting a retained bucket's instances

// Copies a retained bucket's UI instances into the top bucket, moved by
// offset, as though its draws were made here: each of its batch groups joins
// the top bucket's last group when their state matches and their textures
// can share it, the rule dr_rect and dr_img follow, so appending many small
// buckets costs no more draw calls than drawing their contents directly.
// Build the source under the default draw state: its groups keep their own
// texture, sample kind, transparency and clip (moved by offset, within the
// current clip) and take the current transform.
internal void
dr_append_bucket(DR_Bucket *src, Vec2F32 offset)
{
  dr_append_bucket_(src, offset, 0);
}

// As dr_append_bucket, unmoved, but the top bucket's batches point at src's
// instances rather than copying them. src's instances must stay as they are
// for as long as the top bucket is drawn: a bucket retained alongside the
// one it is appended to, and rebuilt only when that one is.
internal void
dr_append_bucket_retained(DR_Bucket *src)
{
  dr_append_bucket_(src, v2f32(0, 0), 1);
}

internal void
dr_append_bucket_(DR_Bucket *src, Vec2F32 offset, B32 by_reference)
{
  DR_Bucket *dst = dr_top_bucket();
  Arena *arena = (dst->arena != 0 ? dst->arena : dr_thread_ctx->arena);
  Rng2F32 dst_clip = dst->top_clip->v;
  B32 dst_clip_is_set = !(dst_clip.x0 == 0 && dst_clip.x1 == 0 && dst_clip.y0 == 0 && dst_clip.y1 == 0);
  B32 moved = (offset.x != 0 || offset.y != 0);
  for(R_PassNode *pass_n = src->passes.first; pass_n != 0; pass_n = pass_n->next)
  {
    if(pass_n->v.kind != R_PassKind_UI) { continue; }
    R_PassParams_UI *src_ui = pass_n->v.params_ui;
    for(R_BatchGroup2DNode *src_group = src_ui->rects.first; src_group != 0; src_group = src_group->next)
    {
      if(src_group->batches.byte_count == 0) { continue; }
      R_BatchGroup2DParams params = src_group->params;
      params.xform = dst->top_xform2d->v;
      params.content_version = dst->content_version;
      B32 clip_is_set = !(params.clip.x0 == 0 && params.clip.x1 == 0 && params.clip.y0 == 0 && params.clip.y1 == 0);
      if(clip_is_set && moved) { params.clip = shift_2f32(params.clip, offset); }
      if(dst_clip_is_set) { params.clip = clip_is_set ? intersect_2f32(dst_clip, params.clip) : dst_clip; }
      R_PassParams_UI *dst_ui = dr_ui_pass(dst, arena)->params_ui;
      R_BatchGroup2DNode *node = dst_ui->rects.last;
      B32 joins = (node != 0 &&
                   dst->stack_gen == dst->last_cmd_stack_gen &&
                   node->params.tex_sample_kind == params.tex_sample_kind &&
                   MemoryMatchStruct(&node->params.xform, &params.xform) &&
                   MemoryMatchStruct(&node->params.clip, &params.clip) &&
                   node->params.transparency == params.transparency &&
                   node->params.content_version == params.content_version &&
                   (r_handle_match(params.tex, r_handle_zero()) ||
                    r_handle_match(node->params.tex, r_handle_zero()) ||
                    r_handle_match(node->params.tex, params.tex)));
      if(joins)
      {
        if(r_handle_match(node->params.tex, r_handle_zero())) { node->params.tex = params.tex; }
      }
      else
      {
        node = push_array(arena, R_BatchGroup2DNode, 1);
        SLLQueuePush(dst_ui->rects.first, dst_ui->rects.last, node);
        dst_ui->rects.count += 1;
        node->batches = r_batch_list_make(sizeof(R_Rect2DInst));
        node->params = params;
      }
      for(R_BatchNode *batch_n = src_group->batches.first; batch_n != 0 && by_reference; batch_n = batch_n->next)
      {
        if(batch_n->v.byte_count == 0) { continue; }
        // Full, so nothing pushed after it can write into src's memory.
        R_BatchNode *ref = push_array(arena, R_BatchNode, 1);
        ref->v = batch_n->v;
        ref->v.byte_cap = ref->v.byte_count;
        SLLQueuePush(node->batches.first, node->batches.last, ref);
        node->batches.batch_count += 1;
        node->batches.byte_count += ref->v.byte_count;
      }
      for(R_BatchNode *batch_n = src_group->batches.first; batch_n != 0 && !by_reference; batch_n = batch_n->next)
      {
        R_Rect2DInst *src_insts = (R_Rect2DInst *)batch_n->v.v;
        U64 count = batch_n->v.byte_count/sizeof(R_Rect2DInst);
        for(U64 done = 0, pushed = 0; done < count; done += pushed)
        {
          R_Rect2DInst *insts = (R_Rect2DInst *)r_batch_list_push_insts(arena, &node->batches, 256, count - done, &pushed);
          MemoryCopy(insts, src_insts + done, pushed*sizeof(R_Rect2DInst));
          if(moved)
          {
            for(U64 idx = 0; idx < pushed; idx += 1) { insts[idx].dst = shift_2f32(insts[idx].dst, offset); }
          }
        }
      }
      dst->last_cmd_stack_gen = dst->stack_gen;
    }
  }
}

//- surfaces (redirecting draws into a render-target texture, then compositing it back)

internal void
dr_surface_begin(R_Handle target, Rng2F32 target_rect)
{
  DR_Bucket *bucket = dr_top_bucket();
  Arena *arena = (bucket->arena != 0 ? bucket->arena : dr_thread_ctx->arena);
  DR_SurfaceNode *node = bucket->free_surface;
  if(node != 0)
  {
    SLLStackPop(bucket->free_surface);
  }
  else
  {
    node = push_array(arena, DR_SurfaceNode, 1);
  }
  node->target = target;
  node->rect = target_rect;
  SLLStackPush(bucket->top_surface, node);
  R_Pass *pass = r_pass_push(arena, &bucket->passes, R_PassKind_UI);
  pass->params_ui->target = target;
  pass->params_ui->target_rect = target_rect;
  node->first_pass = bucket->passes.last;
}

internal void
dr_surface_end(void)
{
  DR_Bucket *bucket = dr_top_bucket();
  Arena *arena = (bucket->arena != 0 ? bucket->arena : dr_thread_ctx->arena);
  DR_SurfaceNode *node = bucket->top_surface;
  if(node != 0)
  {
    SLLStackPop(bucket->top_surface);
    SLLStackPush(bucket->free_surface, node);

    //- resume drawing to the parent target (the stage if the stack is now empty)
    DR_SurfaceNode *parent = bucket->top_surface;
    R_Pass *pass = r_pass_push(arena, &bucket->passes, R_PassKind_UI);
    if(parent != 0)
    {
      pass->params_ui->target = parent->target;
      pass->params_ui->target_rect = parent->rect;
    }
  }
}

internal void
dr_surface_end_composite(void)
{
  DR_Bucket *bucket = dr_top_bucket();
  DR_SurfaceNode *node = bucket->top_surface;
  if(node != 0)
  {
    R_Handle target = node->target;
    Rng2F32 target_rect = node->rect;
    dr_surface_end();
    dr_surface_img(target, target_rect, v4f32(1, 1, 1, 1), 0, 0, 0);
  }
}

internal B32
dr_surface_end_cached(U64 *io_content_hash, B32 force_render, B32 shape_only, U64 extra_version)
{
  DR_Bucket *bucket = dr_top_bucket();
  DR_SurfaceNode *node = bucket->top_surface;
  B32 changed = 1;
  if(node != 0)
  {
    //- hash this bracket's content: every pass part targeting this surface,
    // group params + raw instance bytes. textures that can mutate behind a stable
    // handle (Stream kind) force a render, as do re-rendered child surfaces
    // (their composite bytes don't change when their content does) via force_render.
    B32 has_mutable_tex = 0;
    U64 hash = u64_hash_from_seed_str8(5381, str8_struct(&extra_version));
    for(R_PassNode *pass_n = node->first_pass; pass_n != 0; pass_n = pass_n->next)
    {
      //- geo3d passes compositing into this surface: hash camera/viewport +
      // group params + instance transforms; surface-sampling albedos mutate
      // behind stable handles, so they always render (like Stream textures)
      if(pass_n->v.kind == R_PassKind_Geo3D &&
         r_handle_match(pass_n->v.params_geo3d->target, node->target))
      {
        R_PassParams_Geo3D *geo_params = pass_n->v.params_geo3d;
        hash = u64_hash_from_seed_str8(hash, str8_struct(&geo_params->viewport));
        hash = u64_hash_from_seed_str8(hash, str8_struct(&geo_params->clip));
        hash = u64_hash_from_seed_str8(hash, str8_struct(&geo_params->view));
        hash = u64_hash_from_seed_str8(hash, str8_struct(&geo_params->projection));
        for(U64 geo_slot_idx = 0; geo_slot_idx < geo_params->mesh_batches.slots_count; geo_slot_idx += 1)
        {
          for(R_BatchGroup3DMapNode *group_n = geo_params->mesh_batches.slots[geo_slot_idx]; group_n != 0; group_n = group_n->next)
          {
            if(group_n->params.albedo_tex_sample_is_surface)
            {
              has_mutable_tex = 1;
            }
            hash = u64_hash_from_seed_str8(hash, str8_struct(&group_n->params));
            for(R_BatchNode *batch_n = group_n->batches.first; batch_n != 0; batch_n = batch_n->next)
            {
              hash = u64_hash_from_seed_str8(hash, str8(batch_n->v.v, batch_n->v.byte_count));
            }
          }
        }
        continue;
      }
      //- blurs of this surface: what's behind them is the surface's own
      // content, hashed with it, so only where and how much they blur
      if(pass_n->v.kind == R_PassKind_Blur &&
         r_handle_match(pass_n->v.params_blur->target, node->target))
      {
        R_PassParams_Blur *blur_params = pass_n->v.params_blur;
        hash = u64_hash_from_seed_str8(hash, str8_struct(&blur_params->rect));
        hash = u64_hash_from_seed_str8(hash, str8_struct(&blur_params->clip));
        hash = u64_hash_from_seed_str8(hash, str8_struct(&blur_params->blur_size));
        hash = u64_hash_from_seed_str8(hash, str8_struct(&blur_params->corner_radii));
        continue;
      }
      if(pass_n->v.kind != R_PassKind_UI)
      {
        continue;
      }
      R_PassParams_UI *params = pass_n->v.params_ui;
      if(!r_handle_match(params->target, node->target))
      {
        continue;
      }
      for(R_BatchGroup2DNode *group_n = params->rects.first; group_n != 0; group_n = group_n->next)
      {
        // NOTE: only Stream textures mutate in place behind a stable handle.
        // Dynamic covers incremental-append atlases (e.g. the glyph atlas), whose
        // already-referenced subrects are content-stable: changed subrect assignments
        // show up in the instance bytes, so the hash catches them.
        if(!r_handle_match(group_n->params.tex, r_handle_zero()) &&
           !group_n->params.tex_sample_is_surface &&
           r_kind_from_tex2d(group_n->params.tex) == R_ResourceKind_Stream)
        {
          has_mutable_tex = 1;
        }
        hash = u64_hash_from_seed_str8(hash, str8_struct(&group_n->params));
        if(group_n->params.content_version != 0 || shape_only)
        {
          // producer-versioned (or declared-version, shape_only) content:
          // instance bytes are a pure function of versions already mixed in,
          // so skip hashing them; byte count + first-instance bytes cheaply
          // catch repositioning & restructuring
          hash = u64_hash_from_seed_str8(hash, str8_struct(&group_n->batches.byte_count));
          if(group_n->batches.first != 0 && group_n->batches.first->v.byte_count != 0)
          {
            U64 first_size = Min(group_n->batches.first->v.byte_count, (U64)group_n->batches.bytes_per_inst);
            hash = u64_hash_from_seed_str8(hash, str8(group_n->batches.first->v.v, first_size));
          }
        }
        else
        {
          for(R_BatchNode *batch_n = group_n->batches.first; batch_n != 0; batch_n = batch_n->next)
          {
            hash = u64_hash_from_seed_str8(hash, str8(batch_n->v.v, batch_n->v.byte_count));
          }
        }
      }
    }

    //- unchanged -> mark all of this bracket's pass parts preserved, so the
    // backend skips rendering them & the target keeps its prior contents
    changed = (force_render || has_mutable_tex || io_content_hash == 0 || hash != *io_content_hash);
    if(!changed)
    {
      for(R_PassNode *pass_n = node->first_pass; pass_n != 0; pass_n = pass_n->next)
      {
        if(pass_n->v.kind == R_PassKind_UI && r_handle_match(pass_n->v.params_ui->target, node->target))
        {
          pass_n->v.params_ui->preserve = 1;
        }
        if(pass_n->v.kind == R_PassKind_Geo3D && r_handle_match(pass_n->v.params_geo3d->target, node->target))
        {
          pass_n->v.params_geo3d->preserve = 1;
        }
        // the preserved content is already blurred; blurring it again would
        // blur it more each frame
        if(pass_n->v.kind == R_PassKind_Blur && r_handle_match(pass_n->v.params_blur->target, node->target))
        {
          pass_n->v.params_blur->preserve = 1;
        }
      }
    }
    if(io_content_hash != 0)
    {
      *io_content_hash = hash;
    }
  }
  dr_surface_end();
  return changed;
}

internal B32
dr_surface_end_composite_cached(U64 *io_content_hash, B32 force_render)
{
  DR_Bucket *bucket = dr_top_bucket();
  DR_SurfaceNode *node = bucket->top_surface;
  R_Handle target = r_handle_zero();
  Rng2F32 target_rect = {0};
  if(node != 0)
  {
    target = node->target;
    target_rect = node->rect;
  }
  B32 changed = dr_surface_end_cached(io_content_hash, force_render, 0, 0);
  if(node != 0)
  {
    dr_surface_img(target, target_rect, v4f32(1, 1, 1, 1), 0, 0, 0);
  }
  return changed;
}

internal B32
dr_surface_is_active(void)
{
  DR_Bucket *bucket = dr_top_bucket();
  return bucket->top_surface != 0;
}

internal R_Rect2DInst *
dr_surface_img(R_Handle target, Rng2F32 dst, Vec4F32 color, F32 corner_radius, F32 border_thickness, F32 edge_softness)
{
  return dr_surface_img_sub(target, dst, r2f32p(0, 0, 1, 1), color, corner_radius, border_thickness, edge_softness);
}

internal R_Rect2DInst *
dr_surface_img_sub(R_Handle target, Rng2F32 dst, Rng2F32 src_uv, Vec4F32 color, F32 corner_radius, F32 border_thickness, F32 edge_softness)
{
  DR_Bucket *bucket = dr_top_bucket();
  bucket->stack_gen += 1; // force a split: the surface sample gets its own batch group
  Vec2S32 size_px = r_size_from_tex2d(target);
  Rng2F32 src_px = r2f32p(src_uv.x0*(F32)size_px.x, src_uv.y0*(F32)size_px.y,
                          src_uv.x1*(F32)size_px.x, src_uv.y1*(F32)size_px.y);
  R_Rect2DInst *inst = dr_img(dst, src_px, target, color, corner_radius, border_thickness, edge_softness);
  R_PassParams_UI *params = bucket->passes.last->v.params_ui;
  params->rects.last->params.tex_sample_is_surface = 1;
  bucket->stack_gen += 1;
  return inst;
}

////////////////////////////////
//~ rjf: Draw Call Helpers

//- rjf: text

internal void
dr_truncated_fancy_run_list(Vec2F32 p, DR_FRunList *list, F32 max_x, FNT_Run trailer_run)
{
  //- rjf: total advance > max? -> enable trailer
  B32 trailer_enabled = (list->dim.x > max_x && trailer_run.dim.x < max_x);
  
  //- rjf: draw runs
  F32 advance = 0;
  B32 trailer_found = 0;
  Vec4F32 last_color = {0};
  U64 byte_off = 0;
  for(DR_FRunNode *n = list->first; n != 0; n = n->next)
  {
    DR_FRun *fr = &n->v;
    Rng1F32 pixel_range = {0};
    {
      pixel_range.min = 100000;
      pixel_range.max = 0;
    }
    FNT_Piece *piece_first = fr->run.pieces.v;
    FNT_Piece *piece_opl = piece_first + fr->run.pieces.count;
    F32 pre_advance = advance;
    last_color = fr->color;
    for(FNT_Piece *piece = piece_first;
        piece < piece_opl;
        piece += 1)
    {
      if(trailer_enabled && advance + piece->advance > (max_x - trailer_run.dim.x))
      {
        trailer_found = 1;
        break;
      }
      if(!trailer_enabled && advance + piece->advance > max_x)
      {
        goto end_draw;
      }
      R_Handle texture = piece->texture;
      Rng2F32 src = r2f32p((F32)piece->subrect.x0, (F32)piece->subrect.y0, (F32)piece->subrect.x1, (F32)piece->subrect.y1);
      Vec2F32 size = piece->draw_dim;
      Rng2F32 dst = r2f32p(p.x + piece->offset.x + advance,
                           p.y + piece->offset.y,
                           p.x + piece->offset.x + advance + size.x,
                           p.y + piece->offset.y + size.y);
      if(!r_handle_match(texture, r_handle_zero()))
      {
        Vec4F32 piece_color = (piece->kind == FNT_RasterKind_RGBA ? v4f32(1, 1, 1, fr->color.w) : fr->color);
        dr_img(dst, src, texture, piece_color, 0, 0, 0);
        // dr_rect(dst, v4f32(0, 1, 0, 0.5f), 0, 1.f, 0.f);
      }
      advance += piece->advance;
      pixel_range.min = Min(pre_advance, pixel_range.min);
      pixel_range.max = Max(advance, pixel_range.max);
    }
    if(fr->underline_thickness > 0)
    {
      dr_rect(r2f32p(p.x + pixel_range.min,
                     p.y+fr->run.descent/8,
                     p.x + pixel_range.max,
                     p.y+fr->run.descent/8+fr->underline_thickness),
              fr->color, 0, 0, 0.8f);
    }
    if(fr->strikethrough_thickness > 0)
    {
      dr_rect(r2f32p(p.x+pre_advance, p.y - fr->run.ascent/2, p.x+advance, p.y - fr->run.ascent/2 + fr->strikethrough_thickness), fr->color, 0, 0, 1.f);
    }
    if(trailer_found)
    {
      break;
    }
  }
  end_draw:;
  
  //- rjf: draw trailer
  if(trailer_found)
  {
    FNT_Piece *piece_first = trailer_run.pieces.v;
    FNT_Piece *piece_opl = piece_first + trailer_run.pieces.count;
    F32 pre_advance = advance;
    Vec4F32 trailer_piece_color = last_color;
    for(FNT_Piece *piece = piece_first;
        piece < piece_opl;
        piece += 1)
    {
      R_Handle texture = piece->texture;
      Rng2F32 src = r2f32p((F32)piece->subrect.x0, (F32)piece->subrect.y0, (F32)piece->subrect.x1, (F32)piece->subrect.y1);
      Vec2F32 size = piece->draw_dim;
      Rng2F32 dst = r2f32p(p.x + piece->offset.x + advance,
                           p.y + piece->offset.y,
                           p.x + piece->offset.x + advance + size.x,
                           p.y + piece->offset.y + size.y);
      if(!r_handle_match(texture, r_handle_zero()))
      {
        Vec4F32 piece_color = (piece->kind == FNT_RasterKind_RGBA ? v4f32(1, 1, 1, trailer_piece_color.w) : trailer_piece_color);
        dr_img(dst, src, texture, piece_color, 0, 0, 0);
        trailer_piece_color.w *= 0.5f;
      }
      advance += piece->advance;
    }
  }
}

internal void
dr_truncated_fancy_run_fuzzy_matches(Vec2F32 p, DR_FRunList *list, F32 max_x, FuzzyMatchRangeList *ranges, Vec4F32 color)
{
  for(FuzzyMatchRangeNode *match_n = ranges->first; match_n != 0; match_n = match_n->next)
  {
    Rng1U64 byte_range = match_n->range;
    Rng1F32 pixel_range = {0};
    {
      pixel_range.min = 100000;
      pixel_range.max = 0;
    }
    F32 last_piece_end_pad = 0;
    U64 byte_off = 0;
    F32 advance = 0;
    F32 ascent = 0;
    F32 descent = 0;
    for(DR_FRunNode *fr_n = list->first; fr_n != 0; fr_n = fr_n->next)
    {
      DR_FRun *fr = &fr_n->v;
      FNT_Run *run = &fr->run;
      ascent = run->ascent;
      descent = run->descent;
      for(U64 piece_idx = 0; piece_idx < run->pieces.count; piece_idx += 1)
      {
        FNT_Piece *piece = &run->pieces.v[piece_idx];
        if(contains_1u64(byte_range, byte_off))
        {
          F32 pre_advance  = advance + piece->offset.x;
          F32 post_advance = advance + piece->advance;
          pixel_range.min = Min(pre_advance,  pixel_range.min);
          pixel_range.max = Max(post_advance, pixel_range.max);
        }
        if(!fr->icon)
        {
          byte_off += piece->decode_size;
        }
        advance += piece->advance;
      }
    }
    if(pixel_range.min < pixel_range.max)
    {
      Rng2F32 rect = r2f32p(p.x + pixel_range.min - ascent/4.f,
                            p.y - descent - ascent - ascent/8.f,
                            p.x + pixel_range.max + ascent/4.f,
                            p.y - descent - ascent + ascent/8.f + list->dim.y);
      rect.x0 = Min(rect.x0, p.x+max_x);
      rect.x1 = Min(rect.x1, p.x+max_x);
      dr_rect(rect, color, (descent+ascent)/4.f, 0, 1.f);
    }
  }
}

internal void
dr_text_run(Vec2F32 p, Vec4F32 color, FNT_Run run)
{
  F32 advance = 0;
  FNT_Piece *piece_first = run.pieces.v;
  FNT_Piece *piece_opl = piece_first + run.pieces.count;
  for(FNT_Piece *piece = piece_first;
      piece < piece_opl;
      piece += 1)
  {
    R_Handle texture = piece->texture;
    Rng2F32 src = r2f32p((F32)piece->subrect.x0, (F32)piece->subrect.y0, (F32)piece->subrect.x1, (F32)piece->subrect.y1);
    Vec2F32 size = piece->draw_dim;
    Rng2F32 dst = r2f32p(p.x + piece->offset.x + advance,
                         p.y + piece->offset.y,
                         p.x + piece->offset.x + advance + size.x,
                         p.y + piece->offset.y + size.y);
    if(size.x != 0 && size.y != 0 && !r_handle_match(texture, r_handle_zero()))
    {
      Vec4F32 piece_color = (piece->kind == FNT_RasterKind_RGBA ? v4f32(1, 1, 1, color.w) : color);
      dr_img(dst, src, texture, piece_color, 0, 0, 0);
    }
    advance += piece->advance;
  }
}

internal void
dr_text(FNT_Tag font, F32 size, F32 base_align_px, F32 tab_size_px, FNT_RasterFlags flags, Vec2F32 p, Vec4F32 color, String8 string)
{
  Temp scratch = scratch_begin(0, 0);
  FNT_Run run = dr_fnt_run_from_string(font, size, base_align_px, tab_size_px, flags, string);
  dr_text_run(p, color, run);
  scratch_end(scratch);
}
