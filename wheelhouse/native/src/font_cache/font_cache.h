// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef FONT_CACHE_H
#define FONT_CACHE_H

////////////////////////////////
//~ rjf: Rasterization Flags

typedef U32 FNT_RasterFlags;
enum
{
  FNT_RasterFlag_Smooth  = (1<<0),
  FNT_RasterFlag_Hinted  = (1<<1),
  FNT_RasterFlag_SinglePiece = (1<<2),
  FNT_RasterFlag_TightBounds = (1<<3),
};

typedef U32 FNT_RasterKind;
enum
{
  FNT_RasterKind_Mask,
  FNT_RasterKind_RGBA,
};

#include "font_cache/font_glyph_cache.h"

////////////////////////////////
//~ rjf: Draw Package Types (For Cache Queries)

typedef struct FNT_Piece FNT_Piece;
struct FNT_Piece
{
  R_Handle texture;
  Rng2S16 subrect;
  // Add to the pen/baseline position to locate the bitmap top-left.
  Vec2F32 offset;
  Vec2F32 draw_dim;
  F32 advance;
  F32 origin_from_left;
  // Logical distance from bitmap top to the drawing baseline, including cropping.
  F32 baseline_from_top;
  U16 decode_size;
  FNT_RasterKind kind;
};

typedef struct FNT_PieceChunkNode FNT_PieceChunkNode;
struct FNT_PieceChunkNode
{
  FNT_PieceChunkNode *next;
  FNT_Piece *v;
  U64 count;
  U64 cap;
};

typedef struct FNT_PieceChunkList FNT_PieceChunkList;
struct FNT_PieceChunkList
{
  FNT_PieceChunkNode *first;
  FNT_PieceChunkNode *last;
  U64 node_count;
  U64 total_piece_count;
};

typedef struct FNT_PieceArray FNT_PieceArray;
struct FNT_PieceArray
{
  FNT_Piece *v;
  U64 count;
};

typedef struct FNT_Run FNT_Run;
struct FNT_Run
{
  FNT_PieceArray pieces;
  Vec2F32 dim;
  F32 ascent;
  F32 descent;
};

////////////////////////////////
//~ rjf: Font Path -> Handle * Metrics * Path Cache Types

typedef struct FNT_FontHashNode FNT_FontHashNode;
struct FNT_FontHashNode
{
  FNT_FontHashNode *hash_next;
  FNT_Tag tag;
  FP_Handle handle;
  FP_Metrics metrics;
  String8 path;
};

typedef struct FNT_FontHashSlot FNT_FontHashSlot;
struct FNT_FontHashSlot
{
  FNT_FontHashNode *first;
  FNT_FontHashNode *last;
};

////////////////////////////////
//~ rjf: Rasterization Cache Types

//- rjf: base glyph rasterization / dimensions cache 

typedef struct FNT_RasterCacheInfo FNT_RasterCacheInfo;
struct FNT_RasterCacheInfo
{
  Rng2S16 subrect;
  Vec2S16 raster_dim;
  Vec2F32 draw_dim;
  // -1 when no atlas had room: the piece draws blank, and rasterizes again
  // on a frame after failed_frame.
  S16 atlas_num;
  // The atlas's generation when this was rasterized into it; a different one
  // means the atlas was evicted since, and the piece is rasterized again.
  U32 atlas_generation;
  U64 failed_frame;
  F32 advance;
  F32 origin_from_left;
  F32 baseline_from_top;
  FNT_RasterKind kind;
};

typedef struct FNT_Hash2InfoRasterCacheNode FNT_Hash2InfoRasterCacheNode;
struct FNT_Hash2InfoRasterCacheNode
{
  FNT_Hash2InfoRasterCacheNode *hash_next;
  FNT_Hash2InfoRasterCacheNode *hash_prev;
  U64 hash;
  FNT_RasterCacheInfo info;
};

typedef struct FNT_Hash2InfoRasterCacheSlot FNT_Hash2InfoRasterCacheSlot;
struct FNT_Hash2InfoRasterCacheSlot
{
  FNT_Hash2InfoRasterCacheNode *first;
  FNT_Hash2InfoRasterCacheNode *last;
};

//- rjf: run cache (arrangements of many glyphs to represent a full string)

typedef struct FNT_RunCacheNode FNT_RunCacheNode;
struct FNT_RunCacheNode
{
  FNT_RunCacheNode *next;
  String8 string;
  FNT_Run run;
  U64 atlas_mask; // the atlases the run's pieces draw from
};

typedef struct FNT_RunCacheSlot FNT_RunCacheSlot;
struct FNT_RunCacheSlot
{
  FNT_RunCacheNode *first;
  FNT_RunCacheNode *last;
};

//- rjf: style hash -> artifacts/metrics cache

typedef struct FNT_Hash2StyleRasterCacheNode FNT_Hash2StyleRasterCacheNode;
struct FNT_Hash2StyleRasterCacheNode
{
  FNT_Hash2StyleRasterCacheNode *hash_next;
  FNT_Hash2StyleRasterCacheNode *hash_prev;
  U64 style_hash;
  F32 ascent;
  F32 descent;
  F32 column_width;
  FNT_RasterCacheInfo *utf8_class1_direct_map;
  U64 utf8_class1_direct_map_mask[4];
  U64 hash2info_slots_count;
  FNT_Hash2InfoRasterCacheSlot *hash2info_slots;
  U64 run_slots_count;
  FNT_RunCacheSlot *run_slots;
  U64 run_slots_frame_index;
};

typedef struct FNT_Hash2StyleRasterCacheSlot FNT_Hash2StyleRasterCacheSlot;
struct FNT_Hash2StyleRasterCacheSlot
{
  FNT_Hash2StyleRasterCacheNode *first;
  FNT_Hash2StyleRasterCacheNode *last;
};

////////////////////////////////
//~ rjf: Atlas Types

typedef U32 FNT_AtlasRegionNodeFlags;
enum
{
  FNT_AtlasRegionNodeFlag_Taken = (1<<0),
};

typedef struct FNT_AtlasRegionNode FNT_AtlasRegionNode;
struct FNT_AtlasRegionNode
{
  FNT_AtlasRegionNode *parent;
  FNT_AtlasRegionNode *children[Corner_COUNT];
  Vec2S16 max_free_size[Corner_COUNT];
  FNT_AtlasRegionNodeFlags flags;
  U64 num_allocated_descendants;
};

// Run pieces live in at most atlas_budget atlases. When none has room, the
// one least recently drawn from (and not this frame) is cleared and reused,
// and its generation moves on so the pieces it held rasterize again.
#define FNT_ATLAS_MAX 64 // at most 64: one bit each in a U64 mask

typedef struct FNT_Atlas FNT_Atlas;
struct FNT_Atlas
{
  // Holds this atlas's region tree, so clearing the atlas frees it.
  Arena *arena;
  R_Handle texture;
  Vec2S16 root_dim;
  FNT_AtlasRegionNode *root;
  U64 last_used_frame;
  U32 generation;
};

// The atlases a retained draw bucket's pieces come from, and their
// generations when it was built (see fnt_atlas_use_begin).
typedef struct FNT_AtlasUse FNT_AtlasUse;
struct FNT_AtlasUse
{
  U64 mask;
  U32 generations[FNT_ATLAS_MAX];
};

typedef struct FNT_AtlasStats FNT_AtlasStats;
struct FNT_AtlasStats
{
  U64 rasterized;
  U64 evictions;
};

////////////////////////////////
//~ Glyphs By Id

typedef struct FNT_GlyphDraw FNT_GlyphDraw;
struct FNT_GlyphDraw
{
  FNT_Glyph glyph;
  R_Handle texture;
};

internal FNT_GlyphDraw fnt_glyph(FNT_GlyphParams *params);
internal FNT_GlyphCache *fnt_glyph_cache(void);

////////////////////////////////
//~ rjf: Metrics

typedef struct FNT_Metrics FNT_Metrics;
struct FNT_Metrics
{
  F32 ascent;
  F32 descent;
  F32 line_gap;
  F32 capital_height;
};

////////////////////////////////
//~ rjf: Main State Type

typedef struct FNT_State FNT_State;
struct FNT_State
{
  Arena *permanent_arena;
  Arena *raster_arena;
  Arena *frame_arena;
  U64 frame_index;
  
  // rjf: font table
  U64 font_hash_table_size;
  FNT_FontHashSlot *font_hash_table;
  
  // rjf: hash -> raster cache table
  U64 hash2style_slots_count;
  FNT_Hash2StyleRasterCacheSlot *hash2style_slots;
  
  // rjf: atlases
  FNT_Atlas atlases[FNT_ATLAS_MAX];
  U64 atlas_count;
  U64 atlas_budget;
  Vec2S16 atlas_dim;
  FNT_AtlasStats atlas_stats;
  // Not reset by fnt_reset, so an atlas made after a reset never takes a
  // generation a retained bucket recorded before it.
  U32 atlas_generation_counter;
  // The atlases drawn from since fnt_atlas_use_begin.
  U64 atlas_use_mask;
  
  // A character a run's font lacks comes from the first of these that has it.
  FNT_Tag fallbacks[8];
  U64 fallback_count;
  
  // Made on first use, so its pages cost nothing until something draws by glyph id.
  FNT_GlyphCache *glyph_cache;
  FNT_GlyphCacheParams glyph_cache_params;
};

////////////////////////////////
//~ rjf: Globals

global FNT_State *fnt_state = 0;

////////////////////////////////
//~ rjf: Basic Functions

internal U128 fnt_hash_from_string(String8 string);
internal U64 fnt_little_hash_from_string(U64 seed, String8 string);
internal Vec2S32 fnt_vertex_from_corner(Corner corner);

////////////////////////////////
//~ rjf: Font Tags

internal FNT_Tag fnt_tag_zero(void);
internal B32 fnt_tag_match(FNT_Tag a, FNT_Tag b);
internal FP_Handle fnt_handle_from_tag(FNT_Tag tag);
internal FP_Metrics fnt_fp_metrics_from_tag(FNT_Tag tag);
internal B32 fnt_tag_has_codepoint(FNT_Tag tag, U32 codepoint);
internal FNT_Tag fnt_tag_from_path(String8 path);
internal FNT_Tag fnt_tag_from_path_face(String8 path, U32 face_index);
internal FNT_Tag fnt_tag_from_memory_face(String8 data, U32 face_index);
internal FNT_Tag fnt_tag_from_static_data_string(String8 *data_ptr);
internal String8 fnt_path_from_tag(FNT_Tag tag);
internal void fnt_set_fallbacks(FNT_Tag *tags, U64 count);

////////////////////////////////
//~ rjf: Atlas

internal Rng2S16 fnt_atlas_region_alloc(Arena *arena, FNT_Atlas *atlas, Vec2S16 needed_size);
internal void fnt_atlas_region_release(FNT_Atlas *atlas, Rng2S16 region);

// A draw bucket kept across frames holds pieces whose atlases the cache
// doesn't see used when the bucket is drawn again. Bracket its build with
// begin/end to record them; each frame it is reused, fnt_atlas_use_keep marks
// them used, or returns 0 when one was evicted (or reset) since, and the
// bucket must be built again.
internal U64 fnt_atlas_use_begin(void);
internal void fnt_atlas_use_end(U64 outer_mask, FNT_AtlasUse *use_out);
internal B32 fnt_atlas_use_keep(FNT_AtlasUse *use);

////////////////////////////////
//~ rjf: Piece Type Functions

internal FNT_Piece *fnt_piece_chunk_list_push_new(Arena *arena, FNT_PieceChunkList *list, U64 cap);
internal void fnt_piece_chunk_list_push(Arena *arena, FNT_PieceChunkList *list, U64 cap, FNT_Piece *piece);
internal FNT_PieceArray fnt_piece_array_from_chunk_list(Arena *arena, FNT_PieceChunkList *list);
internal FNT_PieceArray fnt_piece_array_copy(Arena *arena, FNT_PieceArray *src);

////////////////////////////////
//~ rjf: Cache Usage

//- rjf: base cache lookups
internal FNT_Hash2StyleRasterCacheNode *fnt_hash2style_from_tag_size_raster_scale_flags(FNT_Tag tag, F32 size, F32 raster_scale, FNT_RasterFlags flags);
internal FNT_Run fnt_run_from_string_scaled(FNT_Tag tag, F32 size, F32 raster_scale, F32 base_align_px, F32 tab_size_px, FNT_RasterFlags flags, String8 string);
internal FNT_Run fnt_run_from_string(FNT_Tag tag, F32 size, F32 base_align_px, F32 tab_size_px, FNT_RasterFlags flags, String8 string);

//- rjf: helpers
internal String8List fnt_wrapped_string_lines_from_font_size_string_max(Arena *arena, FNT_Tag font, F32 size, F32 base_align_px, F32 tab_size_px, String8 string, F32 max);
internal Vec2F32 fnt_dim_from_tag_size_string(FNT_Tag tag, F32 size, F32 base_align_px, F32 tab_size_px, String8 string);
internal Vec2F32 fnt_dim_from_tag_size_string_list(FNT_Tag tag, F32 size, F32 base_align_px, F32 tab_size_px, String8List list);
internal F32 fnt_column_size_from_tag_size(FNT_Tag tag, F32 size);
internal U64 fnt_char_pos_from_tag_size_string_p(FNT_Tag tag, F32 size, F32 base_align_px, F32 tab_size_px, String8 string, F32 p);

////////////////////////////////
//~ rjf: Metrics

internal FNT_Metrics fnt_metrics_from_tag_size(FNT_Tag tag, F32 size);
internal F32 fnt_line_height_from_metrics(FNT_Metrics *metrics);

////////////////////////////////
//~ rjf: Main Calls

internal void fnt_init(void);
internal void fnt_reset(void);
internal void fnt_frame(void);

#endif // FONT_CACHE_H
