// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

////////////////////////////////
//~ rjf: Basic Functions

#if !defined(XXH_IMPLEMENTATION)
# define XXH_IMPLEMENTATION
# define XXH_STATIC_LINKING_ONLY
# include "third_party/xxHash/xxhash.h"
#endif

#include "font_cache/font_glyph_cache.c"

internal U128
fnt_hash_from_string(String8 string)
{
  union
  {
    XXH128_hash_t xxhash;
    U128 u128;
  }
  hash;
  hash.xxhash = XXH3_128bits(string.str, string.size);
  return hash.u128;
}

internal U64
fnt_little_hash_from_string(U64 seed, String8 string)
{
  U64 result = XXH3_64bits_withSeed(string.str, string.size, seed);
  return result;
}

internal Vec2S32
fnt_vertex_from_corner(Corner corner)
{
  Vec2S32 result = {0};
  switch(corner)
  {
    default: break;
    case Corner_00:{result = v2s32(0, 0);}break;
    case Corner_01:{result = v2s32(0, 1);}break;
    case Corner_10:{result = v2s32(1, 0);}break;
    case Corner_11:{result = v2s32(1, 1);}break;
  }
  return result;
}

////////////////////////////////
//~ rjf: Font Tags

internal FNT_Tag
fnt_tag_zero(void)
{
  FNT_Tag result = {0};
  return result;
}

internal B32
fnt_tag_match(FNT_Tag a, FNT_Tag b)
{
  return a.u64[0] == b.u64[0] && a.u64[1] == b.u64[1] && a.face_index == b.face_index;
}

internal FP_Handle
fnt_handle_from_tag(FNT_Tag tag)
{
  ProfBeginFunction();
  U64 slot_idx = tag.u64[1] % fnt_state->font_hash_table_size;
  FNT_FontHashNode *existing_node = 0;
  {
    for(FNT_FontHashNode *n = fnt_state->font_hash_table[slot_idx].first; n != 0 ; n = n->hash_next)
    {
      if(MemoryMatchStruct(&tag, &n->tag))
      {
        existing_node = n;
        break;
      }
    }
  }
  FP_Handle result = {0};
  if(existing_node != 0)
  {
    result = existing_node->handle;
  }
  ProfEnd();
  return result;
}

internal FP_Metrics
fnt_fp_metrics_from_tag(FNT_Tag tag)
{
  ProfBeginFunction();
  U64 slot_idx = tag.u64[1] % fnt_state->font_hash_table_size;
  FNT_FontHashNode *existing_node = 0;
  {
    for(FNT_FontHashNode *n = fnt_state->font_hash_table[slot_idx].first; n != 0 ; n = n->hash_next)
    {
      if(MemoryMatchStruct(&tag, &n->tag))
      {
        existing_node = n;
        break;
      }
    }
  }
  FP_Metrics result = {0};
  if(existing_node != 0)
  {
    result = existing_node->metrics;
  }
  ProfEnd();
  return result;
}

internal B32
fnt_tag_has_codepoint(FNT_Tag tag, U32 codepoint)
{
  FP_Handle handle = fnt_handle_from_tag(tag);
  B32 result = fp_font_has_codepoint(handle, codepoint);
  return result;
}

internal FNT_Tag
fnt_tag_from_path(String8 path)
{
  return fnt_tag_from_path_face(path, 0);
}

internal FNT_Tag
fnt_tag_from_path_face(String8 path, U32 face_index)
{
  ProfBeginFunction();
  
  //- rjf: produce tag from hash of path
  FNT_Tag result = {0};
  {
    U128 hash = fnt_hash_from_string(path);
    MemoryCopy(&result.u64, &hash, sizeof(result.u64));
    result.u64[1] |= bit64;
    result.face_index = face_index;
  }
  
  //- rjf: tag -> slot index
  U64 slot_idx = result.u64[1] % fnt_state->font_hash_table_size;
  
  //- rjf: slot * tag -> existing node
  FNT_FontHashNode *existing_node = 0;
  {
    for(FNT_FontHashNode *n = fnt_state->font_hash_table[slot_idx].first; n != 0 ; n = n->hash_next)
    {
      if(MemoryMatchStruct(&result, &n->tag))
      {
        existing_node = n;
        break;
      }
    }
  }
  
  //- rjf: allocate & push new node if we don't have an existing one
  if(existing_node == 0)
  {
    FP_Handle handle = (face_index == 0 ? fp_font_open(path) : fp_font_open_face(path, face_index));
    FNT_FontHashSlot *slot = &fnt_state->font_hash_table[slot_idx];
    existing_node = push_array(fnt_state->permanent_arena, FNT_FontHashNode, 1);
    existing_node->tag = result;
    existing_node->handle = handle;
    existing_node->metrics = fp_metrics_from_font(existing_node->handle);
    existing_node->path = push_str8_copy(fnt_state->permanent_arena, path);
    SLLQueuePush_N(slot->first, slot->last, existing_node, hash_next);
  }
  
  //- rjf: tag result must be zero if this is not a valid font
  if(fp_handle_match(existing_node->handle, fp_handle_zero()))
  {
    MemoryZeroStruct(&result);
  }
  
  //- rjf: return
  ProfEnd();
  return result;
}

internal FNT_Tag
fnt_tag_from_static_data_string(String8 *data_ptr)
{
  ProfBeginFunction();
  
  //- rjf: produce tag hash of ptr
  FNT_Tag result = {0};
  {
    U128 hash = fnt_hash_from_string(str8((U8 *)&data_ptr, sizeof(String8 *)));
    MemoryCopy(&result.u64, &hash, sizeof(result.u64));
    result.u64[1] &= ~bit64;
  }
  
  //- rjf: tag -> slot index
  U64 slot_idx = result.u64[1] % fnt_state->font_hash_table_size;
  
  //- rjf: slot * tag -> existing node
  FNT_FontHashNode *existing_node = 0;
  {
    for(FNT_FontHashNode *n = fnt_state->font_hash_table[slot_idx].first; n != 0 ; n = n->hash_next)
    {
      if(MemoryMatchStruct(&result, &n->tag))
      {
        existing_node = n;
        break;
      }
    }
  }
  
  //- rjf: allocate & push new node if we don't have an existing one
  FNT_FontHashNode *new_node = 0;
  if(existing_node == 0)
  {
    FNT_FontHashSlot *slot = &fnt_state->font_hash_table[slot_idx];
    new_node = push_array(fnt_state->permanent_arena, FNT_FontHashNode, 1);
    new_node->tag = result;
    new_node->handle = fp_font_open_from_static_data_string(data_ptr);
    new_node->metrics = fp_metrics_from_font(new_node->handle);
    new_node->path = str8_lit("");
    SLLQueuePush_N(slot->first, slot->last, new_node, hash_next);
  }
  
  //- rjf: return
  ProfEnd();
  return result;
}

// Bytes that outlive the cache, such as a face wh_text_font resolved: its
// identity is where they are, so asking again opens nothing. Bytes freed
// while the cache lives would leave a tag that a later buffer at the same
// address matches, so callers pass only bytes that live as long as fnt.
internal FNT_Tag
fnt_tag_from_memory_face(String8 data, U32 face_index)
{
  FNT_Tag result = {0};
  U64 key[] = {(U64)data.str, data.size};
  U128 hash = fnt_hash_from_string(str8((U8 *)key, sizeof(key)));
  MemoryCopy(&result.u64, &hash, sizeof(result.u64));
  result.u64[1] &= ~bit64;
  result.face_index = face_index;
  U64 slot_idx = result.u64[1] % fnt_state->font_hash_table_size;
  FNT_FontHashNode *existing_node = 0;
  for(FNT_FontHashNode *n = fnt_state->font_hash_table[slot_idx].first; n != 0 ; n = n->hash_next)
  {
    if(MemoryMatchStruct(&result, &n->tag)) { existing_node = n; break; }
  }
  if(existing_node == 0)
  {
    FNT_FontHashSlot *slot = &fnt_state->font_hash_table[slot_idx];
    existing_node = push_array(fnt_state->permanent_arena, FNT_FontHashNode, 1);
    existing_node->tag = result;
    existing_node->handle = fp_font_open_face_from_memory(data, face_index);
    existing_node->metrics = fp_metrics_from_font(existing_node->handle);
    existing_node->path = str8_lit("");
    SLLQueuePush_N(slot->first, slot->last, existing_node, hash_next);
  }
  if(fp_handle_match(existing_node->handle, fp_handle_zero()))
  {
    MemoryZeroStruct(&result);
  }
  return result;
}

// Fallbacks apply to every font's runs; setting them drops what's rasterized
// so far, so cached glyphs never mix the old chain with the new.
internal void
fnt_set_fallbacks(FNT_Tag *tags, U64 count)
{
  fnt_state->fallback_count = Min(count, ArrayCount(fnt_state->fallbacks));
  MemoryCopy(fnt_state->fallbacks, tags, sizeof(FNT_Tag)*fnt_state->fallback_count);
  fnt_reset();
}

internal String8
fnt_path_from_tag(FNT_Tag tag)
{
  //- rjf: tag -> slot index
  U64 slot_idx = tag.u64[1] % fnt_state->font_hash_table_size;
  
  //- rjf: slot * tag -> existing node
  FNT_FontHashNode *existing_node = 0;
  {
    for(FNT_FontHashNode *n = fnt_state->font_hash_table[slot_idx].first; n != 0 ; n = n->hash_next)
    {
      if(MemoryMatchStruct(&tag, &n->tag))
      {
        existing_node = n;
        break;
      }
    }
  }
  
  //- rjf: existing node -> path
  String8 result = {0};
  if(existing_node != 0)
  {
    result = existing_node->path;
  }
  
  return result;
}

////////////////////////////////
//~ rjf: Atlas

internal Rng2S16
fnt_atlas_region_alloc(Arena *arena, FNT_Atlas *atlas, Vec2S16 needed_size)
{
  //- rjf: find node with best-fit size
  Vec2S16 region_p0 = {0};
  Vec2S16 region_sz = {0};
  Corner node_corner = Corner_Invalid;
  FNT_AtlasRegionNode *node = 0;
  {
    Vec2S16 n_supported_size = atlas->root_dim;
    for(FNT_AtlasRegionNode *n = atlas->root, *next = 0; n != 0; n = next, next = 0)
    {
      // rjf: we've traversed to a taken node.
      if(n->flags & FNT_AtlasRegionNodeFlag_Taken)
      {
        break;
      }
      
      // rjf: calculate if this node can be allocated (all children are non-allocated)
      B32 n_can_be_allocated = (n->num_allocated_descendants == 0);
      
      // rjf: fill size
      if(n_can_be_allocated)
      {
        region_sz = n_supported_size;
      }
      
      // rjf: calculate size of this node's children
      Vec2S16 child_size = v2s16(n_supported_size.x/2, n_supported_size.y/2);
      
      // rjf: find best next child
      FNT_AtlasRegionNode *best_child = 0;
      if(child_size.x >= needed_size.x && child_size.y >= needed_size.y)
      {
        for(Corner corner = (Corner)0; corner < Corner_COUNT; corner = (Corner)(corner+1))
        {
          if(n->children[corner] == 0)
          {
            n->children[corner] = push_array(arena, FNT_AtlasRegionNode, 1);
            n->children[corner]->parent = n;
            n->children[corner]->max_free_size[Corner_00] = 
              n->children[corner]->max_free_size[Corner_01] = 
              n->children[corner]->max_free_size[Corner_10] = 
              n->children[corner]->max_free_size[Corner_11] = v2s16(child_size.x/2, child_size.y/2);
          }
          if(n->max_free_size[corner].x >= needed_size.x && 
             n->max_free_size[corner].y >= needed_size.y)
          {
            best_child = n->children[corner];
            node_corner = corner;
            Vec2S32 side_vertex = fnt_vertex_from_corner(corner);
            region_p0.x += side_vertex.x*child_size.x;
            region_p0.y += side_vertex.y*child_size.y;
            break;
          }
        }
      }
      
      // rjf: resolve node to this node if it can be allocated and children
      // don't fit, or keep going to the next best child
      if(n_can_be_allocated && best_child == 0)
      {
        node = n;
      }
      else
      {
        next = best_child;
        n_supported_size = child_size;
      }
    }
  }
  
  //- rjf: we're taking the subtree rooted by `node`. mark up all parents
  // (the root, taken whole, has no corner and no parents, but is still taken)
  if(node != 0 && (node_corner != Corner_Invalid || node == atlas->root))
  {
    node->flags |= FNT_AtlasRegionNodeFlag_Taken;
    if(node->parent != 0)
    {
      MemoryZeroStruct(&node->parent->max_free_size[node_corner]);
    }
    for(FNT_AtlasRegionNode *p = node->parent; p != 0; p = p->parent)
    {
      p->num_allocated_descendants += 1;
      FNT_AtlasRegionNode *parent = p->parent;
      if(parent != 0)
      {
        Corner p_corner = (p == parent->children[Corner_00] ? Corner_00 :
                           p == parent->children[Corner_01] ? Corner_01 :
                           p == parent->children[Corner_10] ? Corner_10 :
                           p == parent->children[Corner_11] ? Corner_11 :
                           Corner_Invalid);
        if(p_corner == Corner_Invalid)
        {
          InvalidPath;
        }
        parent->max_free_size[p_corner].x = Max(Max(p->max_free_size[Corner_00].x,
                                                    p->max_free_size[Corner_01].x),
                                                Max(p->max_free_size[Corner_10].x,
                                                    p->max_free_size[Corner_11].x));
        parent->max_free_size[p_corner].y = Max(Max(p->max_free_size[Corner_00].y,
                                                    p->max_free_size[Corner_01].y),
                                                Max(p->max_free_size[Corner_10].y,
                                                    p->max_free_size[Corner_11].y));
      }
    }
  }
  
  //- rjf: fill rectangular region & return
  Rng2S16 result = {0};
  result.p0 = region_p0;
  result.p1 = add_2s16(region_p0, region_sz);
  return result;
}

internal void
fnt_atlas_region_release(FNT_Atlas *atlas, Rng2S16 region)
{
  //- rjf: extract region size
  Vec2S16 region_size = v2s16(region.x1 - region.x0, region.y1 - region.y0);
  
  //- rjf: map region to associated node
  Vec2S16 calc_region_size = {0};
  FNT_AtlasRegionNode *node = 0;
  Corner node_corner = Corner_Invalid;
  {
    Vec2S16 n_p0 = v2s16(0, 0);
    Vec2S16 n_sz = atlas->root_dim;
    for(FNT_AtlasRegionNode *n = atlas->root, *next = 0; n != 0; n = next)
    {
      // rjf: is the region within this node's boundaries? (either this node, or a descendant)
      if(n_p0.x <= region.p0.x && region.p0.x < n_p0.x+n_sz.x &&
         n_p0.y <= region.p0.y && region.p0.y < n_p0.y+n_sz.y)
      {
        // rjf: check the region against this node
        if(region.p0.x == n_p0.x && region.p0.y == n_p0.y && 
           region_size.x == n_sz.x && region_size.y == n_sz.y)
        {
          node = n;
          calc_region_size = n_sz;
          break;
        }
        // rjf: check the region against children & iterate
        else
        {
          Vec2S16 r_midpoint = v2s16(region.p0.x + region_size.x/2,
                                     region.p0.y + region_size.y/2);
          Vec2S16 n_midpoint = v2s16(n_p0.x + n_sz.x/2,
                                     n_p0.y + n_sz.y/2);
          Corner next_corner = Corner_Invalid;
          if(r_midpoint.x <= n_midpoint.x && r_midpoint.y <= n_midpoint.y)
          {
            next_corner = Corner_00;
          }
          else if(r_midpoint.x <= n_midpoint.x && n_midpoint.y <= r_midpoint.y)
          {
            next_corner = Corner_01;
          }
          else if(n_midpoint.x <= r_midpoint.x && r_midpoint.y <= n_midpoint.y)
          {
            next_corner = Corner_10;
          }
          else if(n_midpoint.x <= r_midpoint.x && n_midpoint.y <= r_midpoint.y)
          {
            next_corner = Corner_11;
          }
          next = n->children[next_corner];
          node_corner = next_corner;
          n_sz.x /= 2;
          n_sz.y /= 2;
          Vec2S32 side_vertex = fnt_vertex_from_corner(node_corner);
          n_p0.x += side_vertex.x*n_sz.x;
          n_p0.y += side_vertex.y*n_sz.y;
        }
      }
      else
      {
        break; 
      }
    }
  }
  
  //- rjf: free node
  if(node != 0 && node_corner != Corner_Invalid)
  {
    node->flags &= ~FNT_AtlasRegionNodeFlag_Taken;
    if(node->parent != 0)
    {
      node->parent->max_free_size[node_corner] = calc_region_size;
    }
    for(FNT_AtlasRegionNode *p = node->parent; p != 0; p = p->parent)
    {
      p->num_allocated_descendants -= 1;
      FNT_AtlasRegionNode *parent = p->parent;
      if(parent != 0)
      {
        Corner p_corner = (p == parent->children[Corner_00] ? Corner_00 :
                           p == parent->children[Corner_01] ? Corner_01 :
                           p == parent->children[Corner_10] ? Corner_10 :
                           p == parent->children[Corner_11] ? Corner_11 :
                           Corner_Invalid);
        if(p_corner == Corner_Invalid)
        {
          InvalidPath;
        }
        parent->max_free_size[p_corner].x = Max(Max(p->max_free_size[Corner_00].x,
                                                    p->max_free_size[Corner_01].x),
                                                Max(p->max_free_size[Corner_10].x,
                                                    p->max_free_size[Corner_11].x));
        parent->max_free_size[p_corner].y = Max(Max(p->max_free_size[Corner_00].y,
                                                    p->max_free_size[Corner_01].y),
                                                Max(p->max_free_size[Corner_10].y,
                                                    p->max_free_size[Corner_11].y));
      }
    }
  }
}

// Empties an atlas's regions. Its texture keeps the old pixels; each piece
// uploads a clear border around its bitmap, so sampling never reaches them.
internal void
fnt_atlas_clear(FNT_Atlas *atlas)
{
  arena_clear(atlas->arena);
  atlas->root = push_array(atlas->arena, FNT_AtlasRegionNode, 1);
  atlas->root->max_free_size[Corner_00] =
    atlas->root->max_free_size[Corner_01] =
    atlas->root->max_free_size[Corner_10] =
    atlas->root->max_free_size[Corner_11] = v2s16(atlas->root_dim.x/2, atlas->root_dim.y/2);
  fnt_state->atlas_generation_counter += 1;
  atlas->generation = fnt_state->atlas_generation_counter;
}

internal U64
fnt_atlas_use_begin(void)
{
  U64 outer_mask = fnt_state->atlas_use_mask;
  fnt_state->atlas_use_mask = 0;
  return outer_mask;
}

internal void
fnt_atlas_use_end(U64 outer_mask, FNT_AtlasUse *use_out)
{
  MemoryZeroStruct(use_out);
  use_out->mask = fnt_state->atlas_use_mask;
  for EachIndex(idx, fnt_state->atlas_count)
  {
    if(use_out->mask & (1ull<<idx))
    {
      use_out->generations[idx] = fnt_state->atlases[idx].generation;
    }
  }
  // An enclosing recording also sees what this one drew from.
  fnt_state->atlas_use_mask = outer_mask | use_out->mask;
}

internal B32
fnt_atlas_use_keep(FNT_AtlasUse *use)
{
  B32 kept = 1;
  for(U64 idx = 0; idx < FNT_ATLAS_MAX && kept; idx += 1)
  {
    if(use->mask & (1ull<<idx))
    {
      kept = (idx < fnt_state->atlas_count && fnt_state->atlases[idx].generation == use->generations[idx]);
    }
  }
  if(kept)
  {
    for EachIndex(idx, fnt_state->atlas_count)
    {
      if(use->mask & (1ull<<idx))
      {
        fnt_state->atlases[idx].last_used_frame = fnt_state->frame_index;
      }
    }
    fnt_state->atlas_use_mask |= use->mask;
  }
  return kept;
}

// A region of needed_size in some atlas: one with room, else a new atlas
// while under budget, else the least recently used atlas not drawn from this
// frame, cleared. Returns the atlas index, or -1 when none can be had.
internal S32
fnt_atlas_alloc(Vec2S16 needed_size, Rng2S16 *region_out)
{
  S32 result = -1;
  Rng2S16 region = {0};
  if(needed_size.x <= fnt_state->atlas_dim.x && needed_size.y <= fnt_state->atlas_dim.y)
  {
    for EachIndex(idx, fnt_state->atlas_count)
    {
      FNT_Atlas *atlas = &fnt_state->atlases[idx];
      region = fnt_atlas_region_alloc(atlas->arena, atlas, needed_size);
      if(region.x1 != region.x0)
      {
        result = (S32)idx;
        break;
      }
    }
    if(result < 0 && fnt_state->atlas_count < Min(fnt_state->atlas_budget, FNT_ATLAS_MAX))
    {
      FNT_Atlas *atlas = &fnt_state->atlases[fnt_state->atlas_count];
      MemoryZeroStruct(atlas);
      atlas->arena = arena_alloc();
      atlas->root_dim = fnt_state->atlas_dim;
      atlas->texture = r_tex2d_alloc(R_ResourceKind_Dynamic, v2s32((S32)atlas->root_dim.x, (S32)atlas->root_dim.y), R_Tex2DFormat_RGBA8, 0);
      fnt_atlas_clear(atlas);
      fnt_state->atlas_count += 1;
      region = fnt_atlas_region_alloc(atlas->arena, atlas, needed_size);
      if(region.x1 != region.x0)
      {
        result = (S32)(fnt_state->atlas_count - 1);
      }
    }
    if(result < 0)
    {
      S32 lru = -1;
      for EachIndex(idx, fnt_state->atlas_count)
      {
        FNT_Atlas *atlas = &fnt_state->atlases[idx];
        if(atlas->last_used_frame != fnt_state->frame_index &&
           (lru < 0 || atlas->last_used_frame < fnt_state->atlases[lru].last_used_frame))
        {
          lru = (S32)idx;
        }
      }
      if(lru >= 0)
      {
        FNT_Atlas *atlas = &fnt_state->atlases[lru];
        fnt_atlas_clear(atlas);
        fnt_state->atlas_stats.evictions += 1;
        region = fnt_atlas_region_alloc(atlas->arena, atlas, needed_size);
        if(region.x1 != region.x0)
        {
          result = lru;
        }
      }
    }
  }
  if(result < 0)
  {
    MemoryZeroStruct(&region);
  }
  *region_out = region;
  return result;
}

////////////////////////////////
//~ rjf: Piece Type Functions

internal FNT_Piece *
fnt_piece_chunk_list_push_new(Arena *arena, FNT_PieceChunkList *list, U64 cap)
{
  FNT_PieceChunkNode *node = list->last;
  if(node == 0 || node->count >= node->cap)
  {
    node = push_array(arena, FNT_PieceChunkNode, 1);
    node->v = push_array_no_zero(arena, FNT_Piece, cap);
    node->cap = cap;
    SLLQueuePush(list->first, list->last, node);
    list->node_count += 1;
  }
  FNT_Piece *result = node->v + node->count;
  node->count += 1;
  list->total_piece_count += 1;
  return result;
}

internal void
fnt_piece_chunk_list_push(Arena *arena, FNT_PieceChunkList *list, U64 cap, FNT_Piece *piece)
{
  FNT_Piece *new_piece = fnt_piece_chunk_list_push_new(arena, list, cap);
  MemoryCopyStruct(new_piece, piece);
}

internal FNT_PieceArray
fnt_piece_array_from_chunk_list(Arena *arena, FNT_PieceChunkList *list)
{
  FNT_PieceArray array = {0};
  array.count = list->total_piece_count;
  array.v = push_array_no_zero(arena, FNT_Piece, array.count);
  U64 write_idx = 0;
  for(FNT_PieceChunkNode *node = list->first; node != 0; node = node->next)
  {
    MemoryCopy(array.v + write_idx, node->v, node->count * sizeof(FNT_Piece));
    write_idx += node->count;
  }
  return array;
}

internal FNT_PieceArray
fnt_piece_array_copy(Arena *arena, FNT_PieceArray *src)
{
  FNT_PieceArray dst = {0};
  dst.count = src->count;
  dst.v = push_array_no_zero(arena, FNT_Piece, dst.count);
  MemoryCopy(dst.v, src->v, sizeof(FNT_Piece)*dst.count);
  return dst;
}

////////////////////////////////
//~ rjf: Cache Usage

internal FNT_Hash2StyleRasterCacheNode *
fnt_hash2style_from_tag_size_raster_scale_flags(FNT_Tag tag, F32 size, F32 raster_scale, FNT_RasterFlags flags)
{
  raster_scale = ClampBot(1.f, raster_scale);

  //- rjf: tag * size -> style hash
  U64 style_hash = {0};
  {
    // Read the F64 bits through unions; a U64 pointer to an F64 breaks strict aliasing.
    union { F64 f64; U64 u64; } size_bits = {.f64 = (F64)size};
    union { F64 f64; U64 u64; } raster_scale_bits = {.f64 = (F64)raster_scale};
    U64 buffer[] =
    {
      tag.u64[0],
      tag.u64[1],
      size_bits.u64,
      raster_scale_bits.u64,
      (U64)flags,
    };
    style_hash = fnt_little_hash_from_string(5381, str8((U8 *)buffer, sizeof(buffer)));
  }
  
  //- rjf: style hash -> style node
  FNT_Hash2StyleRasterCacheNode *hash2style_node = 0;
  {
    U64 slot_idx = style_hash%fnt_state->hash2style_slots_count;
    FNT_Hash2StyleRasterCacheSlot *slot = &fnt_state->hash2style_slots[slot_idx];
    for(FNT_Hash2StyleRasterCacheNode *n = slot->first;
        n != 0;
        n = n->hash_next)
    {
      if(n->style_hash == style_hash)
      {
        hash2style_node = n;
        break;
      }
    }
    if(Unlikely(hash2style_node == 0))
    {
      FNT_Metrics metrics = fnt_metrics_from_tag_size(tag, size);
      hash2style_node = push_array(fnt_state->raster_arena, FNT_Hash2StyleRasterCacheNode, 1);
      DLLPushBack_NP(slot->first, slot->last, hash2style_node, hash_next, hash_prev);
      hash2style_node->style_hash = style_hash;
      hash2style_node->ascent   = metrics.ascent;
      hash2style_node->descent  = metrics.descent;
      hash2style_node->utf8_class1_direct_map = push_array_no_zero(fnt_state->raster_arena, FNT_RasterCacheInfo, 256);
      hash2style_node->hash2info_slots_count = 1024;
      hash2style_node->hash2info_slots = push_array(fnt_state->raster_arena, FNT_Hash2InfoRasterCacheSlot, hash2style_node->hash2info_slots_count);
    }
  }
  
  return hash2style_node;
}

internal FNT_Run
fnt_run_from_string_scaled(FNT_Tag tag, F32 size, F32 raster_scale, F32 base_align_px, F32 tab_size_px, FNT_RasterFlags flags, String8 string)
{
  raster_scale = ClampBot(1.f, raster_scale);
  F32 inv_raster_scale = 1.f/raster_scale;

  //- rjf: map tag/size to style node
  FNT_Hash2StyleRasterCacheNode *hash2style_node = fnt_hash2style_from_tag_size_raster_scale_flags(tag, size, raster_scale, flags);
  
  //- rjf: set up this style's run cache if needed
  if(hash2style_node->run_slots_frame_index != fnt_state->frame_index)
  {
    hash2style_node->run_slots_count = 1024;
    hash2style_node->run_slots = push_array(fnt_state->frame_arena, FNT_RunCacheSlot, hash2style_node->run_slots_count);
    hash2style_node->run_slots_frame_index = fnt_state->frame_index;
  }
  
  //- rjf: unpack run params
  U64 run_hash = fnt_little_hash_from_string(5381, string);
  U64 run_slot_idx = run_hash%hash2style_node->run_slots_count;
  FNT_RunCacheSlot *run_slot = &hash2style_node->run_slots[run_slot_idx];
  
  //- rjf: find existing run node for this string
  FNT_RunCacheNode *run_node = 0;
  {
    for(FNT_RunCacheNode *n = run_slot->first; n != 0; n = n->next)
    {
      if(str8_match(n->string, string, 0))
      {
        run_node = n;
        break;
      }
    }
  }
  
  //- rjf: no run node? -> cache miss - compute & build & fill node if possible
  B32 run_is_cacheable = 1;
  FNT_Run run = {0};
  U64 run_atlas_mask = 0;
  if(run_node)
  {
    run = run_node->run;
    run_atlas_mask = run_node->atlas_mask;
  }
  else
  {
    //- rjf: decode string & produce run pieces
    FNT_PieceChunkList piece_chunks = {0};
    Vec2F32 dim = {0};
    B32 font_handle_mapped_on_miss = 0;
    FP_Handle font_handle = {0};
    U64 piece_substring_start_idx = 0;
    U64 piece_substring_end_idx = 0;
    for(U64 idx = 0; idx <= string.size;)
    {
      //- rjf: decode next codepoint & get piece substring, or continuation rule
      B32 single_piece = !!(flags & FNT_RasterFlag_SinglePiece);
      U8 byte = (idx < string.size ? string.str[idx] : 0);
      B32 need_another_codepoint = 0;
      if(single_piece)
      {
        if(idx == 0 && string.size != 0)
        {
          idx = string.size;
          piece_substring_end_idx = string.size;
        }
        else
        {
          idx += 1;
        }
      }
      else if(byte == 0)
      {
        idx += 1;
      }
      else switch(utf8_class[byte>>3])
      {
        case 1:
        {
          idx += 1;
          piece_substring_end_idx += 1;
          need_another_codepoint = 0;
        }break;
        default:
        {
          UnicodeDecode decode = utf8_decode(string.str+idx, string.size-idx);
          idx += decode.inc;
          piece_substring_end_idx += decode.inc;
          need_another_codepoint = 0;
        }break;
      }
      
      //- rjf: need another codepoint, or have no substring? -> continue
      if(need_another_codepoint || piece_substring_end_idx == piece_substring_start_idx)
      {
        continue;
      }
      
      //- rjf: do not need another codepoint? -> grab substring, bump piece start idx
      String8 piece_substring = str8_substr(string, r1u64(piece_substring_start_idx, piece_substring_end_idx));
      piece_substring_start_idx = idx;
      piece_substring_end_idx = idx;
      
      //- rjf: determine if this piece is a tab - if so, use space info to draw
      B32 is_tab = (piece_substring.size == 1 && piece_substring.str[0] == '\t');
      if(is_tab)
      {
        run_is_cacheable = 0;
        piece_substring = str8_lit(" ");
      }
      
      //- rjf: piece substring -> raster cache info
      FNT_RasterCacheInfo *info = 0;
      U64 piece_hash = 0;
      {
        // rjf: fast path for utf8 class 1 -> direct map
        if(piece_substring.size == 1 && hash2style_node->utf8_class1_direct_map_mask[piece_substring.str[0]/64] & (1ull<<(piece_substring.str[0]%64)))
        {
          info = &hash2style_node->utf8_class1_direct_map[piece_substring.str[0]];
        }
        
        // rjf: more general, slower path for other glyphs
        if(piece_substring.size > 1)
        {
          piece_hash = fnt_little_hash_from_string(5381, piece_substring);
          U64 slot_idx = piece_hash%hash2style_node->hash2info_slots_count;
          FNT_Hash2InfoRasterCacheSlot *slot = &hash2style_node->hash2info_slots[slot_idx];
          for(FNT_Hash2InfoRasterCacheNode *node = slot->first; node != 0; node = node->hash_next)
          {
            if(node->hash == piece_hash)
            {
              info = &node->info;
              break;
            }
          }
        }
      }
      
      // A piece whose atlas was evicted since, or which found no atlas room
      // on an earlier frame, rasterizes again into the same info.
      FNT_RasterCacheInfo *stale_info = 0;
      if(info != 0)
      {
        B32 failed = (info->atlas_num < 0 && info->failed_frame != fnt_state->frame_index);
        B32 evicted = (info->atlas_num >= 0 && info->subrect.x1 != info->subrect.x0 &&
                       fnt_state->atlases[info->atlas_num].generation != info->atlas_generation);
        if(failed || evicted)
        {
          stale_info = info;
          info = 0;
        }
      }
      
      //- rjf: no info found -> miss... fill this hash in the cache
      if(info == 0)
      {
        Temp scratch = scratch_begin(0, 0);
        
        // rjf: grab font handle for this tag if we don't have one already
        if(font_handle_mapped_on_miss == 0)
        {
          font_handle_mapped_on_miss = 1;
          
          // rjf: tag -> font slot index
          U64 font_slot_idx = tag.u64[1] % fnt_state->font_hash_table_size;
          
          // rjf: tag * slot -> existing node
          FNT_FontHashNode *existing_node = 0;
          {
            for(FNT_FontHashNode *n = fnt_state->font_hash_table[font_slot_idx].first; n != 0 ; n = n->hash_next)
            {
              if(MemoryMatchStruct(&n->tag, &tag))
              {
                existing_node = n;
                break;
              }
            }
          }
          
          // rjf: existing node -> font handle
          if(existing_node != 0)
          {
            font_handle = existing_node->handle;
          }
        }
        
        // A character this font lacks comes from the first fallback that has
        // it; the piece's own baseline keeps it on the run's line.
        FP_Handle piece_font_handle = font_handle;
        if(!single_piece && fnt_state->fallback_count != 0)
        {
          U32 codepoint = utf8_decode(piece_substring.str, piece_substring.size).codepoint;
          if(!fp_font_has_codepoint(font_handle, codepoint))
          {
            for(U64 fallback_idx = 0; fallback_idx < fnt_state->fallback_count; fallback_idx += 1)
            {
              FP_Handle fallback = fnt_handle_from_tag(fnt_state->fallbacks[fallback_idx]);
              if(fp_font_has_codepoint(fallback, codepoint))
              {
                piece_font_handle = fallback;
                break;
              }
            }
          }
        }
        
        // rjf: call into font provider to rasterize this substring
        FP_RasterResult raster = {0};
        if(size > 0)
        {
          FP_RasterFlags fp_flags = 0;
          if(flags & FNT_RasterFlag_Smooth) { fp_flags |= FP_RasterFlag_Smooth; }
          if(flags & FNT_RasterFlag_Hinted) { fp_flags |= FP_RasterFlag_Hinted; }
          if(flags & FNT_RasterFlag_TightBounds) { fp_flags |= FP_RasterFlag_TightBounds; }
          raster = fp_raster(scratch.arena, piece_font_handle, floor_f32(size)*raster_scale, fp_flags, piece_substring);
        }
        
        // rjf: allocate portion of an atlas to upload the rasterization
        S16 chosen_atlas_num = 0;
        FNT_Atlas *chosen_atlas = 0;
        Rng2S16 chosen_atlas_region = {0};
        B32 needs_atlas = (raster.atlas_dim.x != 0 && raster.atlas_dim.y != 0);
        if(needs_atlas)
        {
          fnt_state->atlas_stats.rasterized += 1;
          S32 atlas_idx = fnt_atlas_alloc(v2s16(raster.atlas_dim.x + 2, raster.atlas_dim.y + 2), &chosen_atlas_region);
          if(atlas_idx >= 0)
          {
            chosen_atlas = &fnt_state->atlases[atlas_idx];
            chosen_atlas_num = (S16)atlas_idx;
          }
        }
        
        // rjf: upload rasterization to allocated region of atlas texture memory
        // The bitmap goes one texel in, inside a clear border: an evicted
        // atlas keeps its old pixels, and filtering at the bitmap's edge
        // must not reach them.
        if(chosen_atlas != 0)
        {
          S32 bordered_w = raster.atlas_dim.x + 2;
          S32 bordered_h = raster.atlas_dim.y + 2;
          U8 *bordered = push_array(scratch.arena, U8, (U64)bordered_w*(U64)bordered_h*4);
          for(S32 y = 0; y < raster.atlas_dim.y; y += 1)
          {
            MemoryCopy(bordered + ((U64)(y + 1)*(U64)bordered_w + 1)*4,
                       (U8 *)raster.atlas + (U64)y*(U64)raster.atlas_dim.x*4,
                       (U64)raster.atlas_dim.x*4);
          }
          Rng2S32 subregion =
          {
            chosen_atlas_region.x0,
            chosen_atlas_region.y0,
            chosen_atlas_region.x0 + bordered_w,
            chosen_atlas_region.y0 + bordered_h
          };
          r_fill_tex2d_region(chosen_atlas->texture, subregion, bordered);
        }
        
        // rjf: allocate & fill & push node
        {
          if(stale_info != 0)
          {
            info = stale_info;
          }
          else if(piece_substring.size == 1)
          {
            info = &hash2style_node->utf8_class1_direct_map[piece_substring.str[0]];
            hash2style_node->utf8_class1_direct_map_mask[piece_substring.str[0]/64] |= (1ull<<(piece_substring.str[0]%64));
          }
          else
          {
            U64 slot_idx = piece_hash%hash2style_node->hash2info_slots_count;
            FNT_Hash2InfoRasterCacheSlot *slot = &hash2style_node->hash2info_slots[slot_idx];
            FNT_Hash2InfoRasterCacheNode *node = push_array_no_zero(fnt_state->raster_arena, FNT_Hash2InfoRasterCacheNode, 1);
            DLLPushBack_NP(slot->first, slot->last, node, hash_next, hash_prev);
            node->hash = piece_hash;
            info = &node->info;
          }
          if(info != 0)
          {
            B32 tight_bounds = !!(flags & FNT_RasterFlag_TightBounds);
            info->subrect    = chosen_atlas_region;
            info->atlas_num  = chosen_atlas_num;
            info->atlas_generation = chosen_atlas ? chosen_atlas->generation : 0;
            B32 fits = (raster.atlas_dim.x + 2 <= fnt_state->atlas_dim.x && raster.atlas_dim.y + 2 <= fnt_state->atlas_dim.y);
            if(needs_atlas && chosen_atlas == 0 && fits)
            {
              // No room this frame: blank now, tried again next frame. One
              // larger than an atlas stays blank, as it always would.
              info->atlas_num = -1;
              info->failed_frame = fnt_state->frame_index;
            }
            info->raster_dim = raster.atlas_dim;
            info->draw_dim   = v2f32((F32)raster.atlas_dim.x*inv_raster_scale, (F32)raster.atlas_dim.y*inv_raster_scale);
            info->advance    = raster.advance*inv_raster_scale;
            // Provider baselines already include bitmap padding and any crop.
            info->baseline_from_top = raster.baseline_from_top*inv_raster_scale;
            if(tight_bounds)
            {
              F32 crop_offset_x = (raster.face_box_origin_from_left - raster.origin_from_left)*inv_raster_scale;
              info->origin_from_left = -crop_offset_x;
            }
            else
            {
              info->origin_from_left = 0;
            }
            info->kind       = (raster.kind == FP_RasterKind_RGBA ? FNT_RasterKind_RGBA : FNT_RasterKind_Mask);
          }
        }
        
        scratch_end(scratch);
      }
      
      //- rjf: push piece for this raster portion
      if(info != 0)
      {
        // rjf: find atlas
        FNT_Atlas *atlas = 0;
        if(info->atlas_num >= 0 && info->subrect.x1 != info->subrect.x0)
        {
          atlas = &fnt_state->atlases[info->atlas_num];
          atlas->last_used_frame = fnt_state->frame_index;
          run_atlas_mask |= (1ull<<info->atlas_num);
        }
        
        // rjf: on tabs -> expand advance
        F32 advance = info->advance;
        if(is_tab)
        {
          advance = floor_f32(tab_size_px) - mod_f32(floor_f32(base_align_px), floor_f32(tab_size_px));
        }
        
        // rjf: push piece
        {
          FNT_Piece *piece = fnt_piece_chunk_list_push_new(fnt_state->frame_arena, &piece_chunks, string.size);
          {
            piece->texture = atlas ? atlas->texture : r_handle_zero();
            piece->subrect = r2s16p(info->subrect.x0 + 1,
                                    info->subrect.y0 + 1,
                                    info->subrect.x0 + 1 + info->raster_dim.x,
                                    info->subrect.y0 + 1 + info->raster_dim.y);
            piece->advance = advance;
            piece->draw_dim = info->draw_dim;
            piece->origin_from_left = info->origin_from_left;
            piece->baseline_from_top = info->baseline_from_top;
            piece->decode_size = piece_substring.size;
            piece->kind = info->kind;
            piece->offset = v2f32(-info->origin_from_left,
                                  -info->baseline_from_top);
          }
          base_align_px += advance;
          dim.x += piece->advance;
          dim.y = Max(dim.y, info->draw_dim.y);
        }
      }
    }
    
    //- rjf: tighten & fill
    {
      if(piece_chunks.node_count == 1)
      {
        run.pieces.v = piece_chunks.first->v;
        run.pieces.count = piece_chunks.first->count;
      }
      else
      {
        run.pieces = fnt_piece_array_from_chunk_list(fnt_state->frame_arena, &piece_chunks);
      }
      run.dim = dim;
      run.ascent  = hash2style_node->ascent;
      run.descent = hash2style_node->descent;
    }
  }
  
  //- rjf: build node for cacheable runs
  if(run_is_cacheable)
  {
    run_node = push_array(fnt_state->frame_arena, FNT_RunCacheNode, 1);
    SLLQueuePush(run_slot->first, run_slot->last, run_node);
    run_node->string = push_str8_copy(fnt_state->frame_arena, string);
    run_node->run = run;
    run_node->atlas_mask = run_atlas_mask;
  }
  fnt_state->atlas_use_mask |= run_atlas_mask;
  
  return run;
}

internal FNT_Run
fnt_run_from_string(FNT_Tag tag, F32 size, F32 base_align_px, F32 tab_size_px, FNT_RasterFlags flags, String8 string)
{
  FNT_Run result = fnt_run_from_string_scaled(tag, size, 1.f, base_align_px, tab_size_px, flags, string);
  return result;
}

internal String8List
fnt_wrapped_string_lines_from_font_size_string_max(Arena *arena, FNT_Tag font, F32 size, F32 base_align_px, F32 tab_size_px, String8 string, F32 max)
{
  String8List list = {0};
  {
    Temp scratch = scratch_begin(&arena, 1);
    FNT_Run run = fnt_run_from_string(font, size, base_align_px, tab_size_px, 0, string);
    F32 off_px = 0;
    U64 off_bytes = 0;
    U64 line_start_off_bytes = 0;
    U64 line_end_off_bytes = 0;
    B32 seeking_word_end = 0;
    F32 word_start_off_px = 0;
    FNT_Piece *last_word_start_piece = 0;
    U64 last_word_start_off_bytes = 0;
    FNT_Piece *pieces_first = run.pieces.v;
    FNT_Piece *pieces_opl = run.pieces.v + run.pieces.count;
    for(FNT_Piece *piece = pieces_first, *next = 0; piece != 0 && piece <= pieces_opl; piece = next)
    {
      if(piece != 0) {next = piece+1;}
      
      // rjf: gather info
      U8 byte         = off_bytes < string.size ? string.str[off_bytes] : 0;
      F32 advance     = (piece != 0) ? piece->advance : 0;
      U64 decode_size = (piece != 0) ? piece->decode_size : 0;
      
      // rjf: find start/end of words
      B32 is_first_byte_of_word = 0;
      B32 is_first_space_after_word = 0;
      if(!seeking_word_end && !char_is_space(byte))
      {
        seeking_word_end = 1;
        is_first_byte_of_word = 1;
        last_word_start_off_bytes = off_bytes;
        last_word_start_piece = piece;
        word_start_off_px = off_px;
      }
      else if(seeking_word_end && char_is_space(byte))
      {
        seeking_word_end = 0;
        is_first_space_after_word = 1;
      }
      else if(seeking_word_end && byte == 0)
      {
        is_first_space_after_word = 1;
      }
      
      // rjf: determine properties of this advance
      B32 is_illegal = (off_px >= max);
      B32 is_next_illegal = (off_px + advance >= max);
      B32 is_end = (byte == 0);
      
      // rjf: legal word end -> extend line
      if(is_first_space_after_word && !is_illegal)
      {
        line_end_off_bytes = off_bytes;
      }
      
      // rjf: illegal mid-word split -> wrap mid-word
      if(is_next_illegal && word_start_off_px == 0)
      {
        String8 line = str8(string.str + line_start_off_bytes, off_bytes - line_start_off_bytes);
        line = str8_skip_chop_whitespace(line);
        if(line.size != 0)
        {
          str8_list_push(arena, &list, line);
        }
        off_px = advance;
        line_start_off_bytes = off_bytes;
        line_end_off_bytes = off_bytes;
        word_start_off_px = 0;
        last_word_start_piece = piece;
        last_word_start_off_bytes = off_bytes;
        off_bytes += decode_size;
      }
      
      // rjf: illegal word end -> wrap line
      else if(is_first_space_after_word && (is_illegal || is_end))
      {
        String8 line = str8(string.str + line_start_off_bytes, line_end_off_bytes - line_start_off_bytes);
        line = str8_skip_chop_whitespace(line);
        if(line.size != 0)
        {
          str8_list_push(arena, &list, line);
        }
        line_start_off_bytes = line_end_off_bytes;
        if(is_illegal)
        {
          off_px = 0;
          word_start_off_px = 0;
          off_bytes = last_word_start_off_bytes;
          next = last_word_start_piece;
        }
      }
      
      // rjf: advance offsets otherwise
      else
      {
        off_px += advance;
        off_bytes += decode_size;
      }
      
      // rjf: 0 piece and 0 next -> done
      if(piece == 0 && next == 0)
      {
        break;
      }
    }
    scratch_end(scratch);
  }
  return list;
}

internal Vec2F32
fnt_dim_from_tag_size_string(FNT_Tag tag, F32 size, F32 base_align_px, F32 tab_size_px, String8 string)
{
  Temp scratch = scratch_begin(0, 0);
  Vec2F32 result = {0};
  FNT_Run run = fnt_run_from_string(tag, size, base_align_px, tab_size_px, 0, string);
  result = run.dim;
  scratch_end(scratch);
  return result;
}

internal Vec2F32
fnt_dim_from_tag_size_string_list(FNT_Tag tag, F32 size, F32 base_align_px, F32 tab_size_px, String8List list)
{
  Vec2F32 sum = {0};
  for(String8Node *n = list.first; n != 0; n = n->next)
  {
    Vec2F32 str_dim = fnt_dim_from_tag_size_string(tag, size, base_align_px, tab_size_px, n->string);
    sum.x += str_dim.x;
    sum.y = Max(sum.y, str_dim.y);
  }
  return sum;
}

internal F32
fnt_column_size_from_tag_size(FNT_Tag tag, F32 size)
{
  F32 result = fnt_dim_from_tag_size_string(tag, size, 0, 0, str8_lit("H")).x;
  return result;
}

internal U64
fnt_char_pos_from_tag_size_string_p(FNT_Tag tag, F32 size, F32 base_align_px, F32 tab_size_px, String8 string, F32 p)
{
  Temp scratch = scratch_begin(0, 0);
  U64 best_offset_bytes = 0;
  F32 best_offset_px = inf32();
  U64 offset_bytes = 0;
  F32 offset_px = 0.f;
  FNT_Run run = fnt_run_from_string(tag, size, base_align_px, tab_size_px, 0, string);
  for(U64 idx = 0; idx <= run.pieces.count; idx += 1)
  {
    F32 this_piece_offset_px = abs_f32(offset_px - p);
    if(this_piece_offset_px < best_offset_px)
    {
      best_offset_bytes = offset_bytes;
      best_offset_px = this_piece_offset_px;
    }
    if(idx < run.pieces.count)
    {
      FNT_Piece *piece = &run.pieces.v[idx];
      offset_px += piece->advance;
      offset_bytes += piece->decode_size;
    }
  }
  scratch_end(scratch);
  return best_offset_bytes;
}

////////////////////////////////
//~ Glyphs By Id

internal FNT_GlyphRaster
fnt_glyph_backend_rasterize(void *user, Arena *arena, FNT_GlyphKey *key, FNT_GlyphParams *params)
{
  FP_GlyphRasterParams fp_params = {0};
  fp_params.glyph_id = key->glyph_id;
  fp_params.size_px = (F32)key->size_64/64.f;
  fp_params.subpixel_x = (F32)key->subpixel_bin/FNT_GLYPH_SUBPIXEL_BINS;
  fp_params.coords = params->coords;
  fp_params.coord_count = params->coord_count;
  fp_params.embolden = !!(key->synthesis & FNT_GlyphSynthesis_Embolden);
  fp_params.smoothed = !!(key->synthesis & FNT_GlyphSynthesis_Smoothed);
  fp_params.skew = (F32)key->skew_64/64.f;
  fp_params.flags = FP_RasterFlag_Smooth | (key->hinting == FNT_GlyphHinting_Vertical ? FP_RasterFlag_Hinted : 0);
  FP_GlyphRaster raster = fp_raster_glyph(arena, fnt_handle_from_tag(key->tag), &fp_params);
  FNT_GlyphRaster result = {0};
  result.kind = (raster.kind == FP_RasterKind_RGBA ? FNT_GlyphKind_Color : FNT_GlyphKind_Mask);
  result.dim = raster.dim;
  result.left = raster.left;
  result.top = raster.top;
  result.pixels = raster.pixels;
  if(result.kind == FNT_GlyphKind_Mask && (key->synthesis & FNT_GlyphSynthesis_Label) && raster.pixels != 0)
  {
    U64 count = (U64)raster.dim.x*(U64)raster.dim.y;
    result.kind = FNT_GlyphKind_Color;
    result.inked = 1;
    result.pixels = push_array(arena, U8, count*4);
    MemorySet(result.pixels, 255, count*4);
    for(U64 i = 0; i < count; i += 1) { result.pixels[i*4 + 3] = raster.pixels[i]; }
  }
  return result;
}

internal U64
fnt_glyph_backend_page_alloc(void *user, FNT_GlyphKind kind, Vec2S16 dim)
{
  R_Tex2DFormat format = (kind == FNT_GlyphKind_Color ? R_Tex2DFormat_RGBA8 : R_Tex2DFormat_R8);
  R_Handle texture = r_tex2d_alloc(R_ResourceKind_Dynamic, v2s32(dim.x, dim.y), format, 0);
  return texture.u64[0];
}

internal void
fnt_glyph_backend_page_fill(void *user, U64 page, FNT_GlyphKind kind, Rng2S16 rect, U8 *pixels)
{
  R_Handle texture = {page};
  r_fill_tex2d_region(texture, r2s32p(rect.x0, rect.y0, rect.x1, rect.y1), pixels);
}

internal FNT_GlyphCache *
fnt_glyph_cache(void)
{
  if(fnt_state->glyph_cache == 0)
  {
    FNT_GlyphBackend backend = {0, fnt_glyph_backend_rasterize, fnt_glyph_backend_page_alloc, fnt_glyph_backend_page_fill};
    fnt_state->glyph_cache = fnt_glyph_cache_alloc(backend, &fnt_state->glyph_cache_params);
  }
  return fnt_state->glyph_cache;
}

internal FNT_GlyphDraw
fnt_glyph(FNT_GlyphParams *params)
{
  FNT_GlyphDraw result = {0};
  result.glyph = fnt_glyph_from_params(fnt_glyph_cache(), params);
  result.texture.u64[0] = result.glyph.page;
  return result;
}

////////////////////////////////
//~ rjf: Metrics

internal FNT_Metrics
fnt_metrics_from_tag_size(FNT_Tag tag, F32 size)
{
  FP_Metrics metrics = fnt_fp_metrics_from_tag(tag);
  FNT_Metrics result = {0};
  if(metrics.design_units_per_em <= 0)
  {
    metrics.design_units_per_em = 1000.f;
    metrics.ascent = 800.f;
    metrics.descent = 200.f;
    metrics.line_gap = 0.f;
    metrics.capital_height = 800.f;
  }
  {
    // Providers rasterize point sizes at 96 DPI. Layout metrics must use the
    // same logical-pixel scale as the glyphs placed on their baselines.
    // The run cache passes floor(size)*raster_scale to fp_raster, so floor
    // before converting points, including for fractional requested sizes.
    F32 pixel_size = floor_f32(size)*(96.f/72.f);
    result.ascent   = pixel_size * metrics.ascent / metrics.design_units_per_em;
    result.descent  = pixel_size * metrics.descent / metrics.design_units_per_em;
    result.line_gap = pixel_size * metrics.line_gap / metrics.design_units_per_em;
    result.capital_height = pixel_size * metrics.capital_height / metrics.design_units_per_em;
  }
  return result;
}

internal F32
fnt_line_height_from_metrics(FNT_Metrics *metrics)
{
  return metrics->ascent + metrics->descent + metrics->line_gap;
}

////////////////////////////////
//~ rjf: Main Calls

internal void
fnt_init(void)
{
  Arena *arena = arena_alloc();
  fnt_state = push_array(arena, FNT_State, 1);
  fnt_state->permanent_arena = arena;
  fnt_state->raster_arena = arena_alloc();
  fnt_state->frame_arena = arena_alloc();
  fnt_state->font_hash_table_size = 64;
  fnt_state->font_hash_table = push_array(fnt_state->permanent_arena, FNT_FontHashSlot, fnt_state->font_hash_table_size);
  fnt_state->glyph_cache_params = fnt_glyph_cache_default_params();
  fnt_state->atlas_dim = v2s16(1024, 1024);
  fnt_state->atlas_budget = 16;
  fnt_reset();
}

internal void
fnt_reset(void)
{
  for EachIndex(idx, fnt_state->atlas_count)
  {
    r_tex2d_release(fnt_state->atlases[idx].texture);
    arena_release(fnt_state->atlases[idx].arena);
  }
  MemoryZeroArray(fnt_state->atlases);
  fnt_state->atlas_count = 0;
  arena_clear(fnt_state->raster_arena);
  fnt_state->hash2style_slots_count = 1024;
  fnt_state->hash2style_slots = push_array(fnt_state->raster_arena, FNT_Hash2StyleRasterCacheSlot, fnt_state->hash2style_slots_count);
}

internal void
fnt_frame(void)
{
  fnt_state->frame_index += 1;
  arena_clear(fnt_state->frame_arena);
  if(fnt_state->glyph_cache != 0)
  {
    fnt_glyph_cache_frame(fnt_state->glyph_cache);
  }
}
