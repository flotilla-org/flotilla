// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef RENDER_CORE_H
#define RENDER_CORE_H

#define r_hook C_LINKAGE

////////////////////////////////
//~ rjf: Generated Code

#include "generated/render.meta.h"

////////////////////////////////
//~ rjf: Enums

typedef U8 R_ChannelCode; // 3 bits
typedef enum R_ChannelCodeEnum
{
  R_ChannelCode_Null,
  R_ChannelCode_R,
  R_ChannelCode_G,
  R_ChannelCode_B,
  R_ChannelCode_A,
}
R_ChannelCodeEnum;

typedef U8 R_ChannelSizeKind; // 3 bits
typedef enum R_ChannelSizeKindEnum
{
  R_ChannelSizeKind_Null,
  R_ChannelSizeKind_2,
  R_ChannelSizeKind_8,
  R_ChannelSizeKind_10,
  R_ChannelSizeKind_11,
  R_ChannelSizeKind_16,
  R_ChannelSizeKind_24,
  R_ChannelSizeKind_32,
}
R_ChannelSizeKindEnum;

typedef U8 R_ChannelTypeKind; // 3 bits
typedef enum R_ChannelTypeKindEnum
{
  R_ChannelTypeKind_Null,
  R_ChannelTypeKind_UInt,
  R_ChannelTypeKind_SInt,
  R_ChannelTypeKind_UNorm,
  R_ChannelTypeKind_SNorm,
  R_ChannelTypeKind_Float,
}
R_ChannelTypeKindEnum;

typedef U64 R_Tex2DFmt;
//
// set of channels, each channel including {code, size, type kind}, 3 bits each:
//   [0, 3) -> channel code
//   [3, 6) -> channel size
//   [6, 9) -> channel type kind
//
// 9 bits per channel, * number of channels, e.g. 4 channels -> 36 bits

#define R_Channel(channel_idx, code_name, size_kind_name, type_kind_name) ((((U64)(R_ChannelCode_##code_name & 0x7)) | ((U64)(R_ChannelSizeKind_##size_kind_name & 0x7) << 3) | ((U64)(R_ChannelTypeKind_##type_kind_name & 0x7) << 6)) << ((channel_idx)*9))
#define r_code_from_tex2dfmt_channel(fmt, channel_idx) ((R_ChannelCode)(((fmt) & (0x7<<((channel_idx)*9))) >> ((channel_idx)*9)))
#define r_size_kind_from_tex2dfmt_channel(fmt, channel_idx) ((R_ChannelSizeKind)(((fmt) & (0x38<<((channel_idx)*9))) >> ((channel_idx)*9 + 3)))
#define r_type_kind_from_tex2dfmt_channel(fmt, channel_idx) ((R_ChannelTypeKind)(((fmt) & (0x1c0<<((channel_idx)*9))) >> ((channel_idx)*9 + 6)))

#define R_Tex2DFmt_R8    (R_Channel(0, R, 8, UInt))
#define R_Tex2DFmt_RG8   (R_Channel(0, R, 8, UInt) | R_Channel(1, G, 8, UInt))
#define R_Tex2DFmt_RGB8  (R_Channel(0, R, 8, UInt) | R_Channel(1, G, 8, UInt) | R_Channel(2, B, 8, UInt))
#define R_Tex2DFmt_RGBA8 (R_Channel(0, R, 8, UInt) | R_Channel(1, G, 8, UInt) | R_Channel(2, B, 8, UInt) | R_Channel(3, A, 8, UInt))

typedef U32 R_GeoVertexFlags;
enum
{
  R_GeoVertexFlag_TexCoord = (1<<0),
  R_GeoVertexFlag_Normals  = (1<<1),
  R_GeoVertexFlag_RGB      = (1<<2),
  R_GeoVertexFlag_RGBA     = (1<<3),
};

////////////////////////////////
//~ rjf: Handle Type

typedef union R_Handle R_Handle;
union R_Handle
{
  U64 u64[1];
  U32 u32[2];
  U16 u16[4];
};

////////////////////////////////
//~ rjf: Instance Types

typedef struct R_Rect2DInst R_Rect2DInst;
struct R_Rect2DInst
{
  Rng2F32 dst;
  Rng2F32 src;
  Vec4F32 colors[Corner_COUNT];
  F32 corner_radii[Corner_COUNT];
  F32 border_thickness;
  F32 edge_softness;
  F32 white_texture_override;
  F32 shear;
};

// The generated rect shader reads an instance as eight float4s (Metal through
// a vertex descriptor, D3D11 and OpenGL through their input layouts).
StaticAssert(sizeof(R_Rect2DInst) == 8*sizeof(Vec4F32), r_rect2d_inst_is_eight_vec4s);

typedef struct R_Mesh3DInst R_Mesh3DInst;
struct R_Mesh3DInst
{
  Mat4x4F32 xform;
  Vec4F32 albedo_tex_remap; // uv' = xy + uv*zw; (0,0,1,1) = whole texture
};

////////////////////////////////
//~ rjf: Batch Types

typedef struct R_Batch R_Batch;
struct R_Batch
{
  U8 *v;
  U64 byte_count;
  U64 byte_cap;
};

typedef struct R_BatchNode R_BatchNode;
struct R_BatchNode
{
  R_BatchNode *next;
  R_Batch v;
};

typedef struct R_BatchList R_BatchList;
struct R_BatchList
{
  R_BatchNode *first;
  R_BatchNode *last;
  U64 batch_count;
  U64 byte_count;
  U64 bytes_per_inst;
};

typedef struct R_BatchGroup2DParams R_BatchGroup2DParams;
struct R_BatchGroup2DParams
{
  R_Handle tex;
  R_Tex2DSampleKind tex_sample_kind;
  Mat3x3F32 xform;
  Rng2F32 clip;
  F32 transparency;
  B32 tex_sample_is_surface; // tex holds premultiplied linear color (a surface), not sRGB image data
  U64 content_version;       // nonzero -> instance bytes are a pure function of this version (see dr_surface_end_cached)
};

typedef struct R_BatchGroup2DNode R_BatchGroup2DNode;
struct R_BatchGroup2DNode
{
  R_BatchGroup2DNode *next;
  R_BatchList batches;
  R_BatchGroup2DParams params;
};

typedef struct R_BatchGroup2DList R_BatchGroup2DList;
struct R_BatchGroup2DList
{
  R_BatchGroup2DNode *first;
  R_BatchGroup2DNode *last;
  U64 count;
};

typedef struct R_BatchGroup3DParams R_BatchGroup3DParams;
struct R_BatchGroup3DParams
{
  R_Handle mesh_vertices;
  R_Handle mesh_indices;
  R_GeoTopologyKind mesh_geo_topology;
  R_GeoVertexFlags mesh_geo_vertex_flags;
  R_Handle albedo_tex;
  R_Tex2DSampleKind albedo_tex_sample_kind;
  B32 albedo_tex_sample_is_surface; // albedo holds premultiplied linear color + coverage (a view surface)
  Mat4x4F32 xform;
};

typedef struct R_BatchGroup3DMapNode R_BatchGroup3DMapNode;
struct R_BatchGroup3DMapNode
{
  R_BatchGroup3DMapNode *next;
  R_BatchGroup3DMapNode *insert_next; // submission order; backends draw in this order (blending needs determinism)
  U64 hash;
  R_BatchList batches;
  R_BatchGroup3DParams params;
};

typedef struct R_BatchGroup3DMap R_BatchGroup3DMap;
struct R_BatchGroup3DMap
{
  R_BatchGroup3DMapNode **slots;
  U64 slots_count;
  R_BatchGroup3DMapNode *insert_first;
  R_BatchGroup3DMapNode *insert_last;
};

////////////////////////////////
//~ rjf: Pass Types

typedef struct R_PassParams_UI R_PassParams_UI;
struct R_PassParams_UI
{
  R_BatchGroup2DList rects;
  R_Handle target;      // zero -> render to the window's stage; nonzero -> render-target texture
  Rng2F32 target_rect;  // window-space rect the target covers, when target is nonzero
  B32 preserve;         // target content is up-to-date; skip rendering this pass entirely
};

typedef struct R_PassParams_Blur R_PassParams_Blur;
struct R_PassParams_Blur
{
  Rng2F32 rect;
  Rng2F32 clip;
  F32 blur_size;
  F32 corner_radii[Corner_COUNT];
  R_Handle target;      // zero -> blur the window's stage; nonzero -> blur this render-target texture in place
  Rng2F32 target_rect;  // window-space rect the target covers, when target is nonzero
  B32 preserve;         // the target's content is up-to-date and already blurred; skip this pass
};

typedef struct R_PassParams_Geo3D R_PassParams_Geo3D;
struct R_PassParams_Geo3D
{
  Rng2F32 viewport;
  Rng2F32 clip;
  Mat4x4F32 view;
  Mat4x4F32 projection;
  R_BatchGroup3DMap mesh_batches;
  R_Handle target;      // zero -> composite to the window's stage; nonzero -> the open surface's texture
  Rng2F32 target_rect;  // window-space rect the target covers, when target is nonzero
  B32 preserve;         // target content is up-to-date; skip rendering this pass entirely
};

// effect contract (native/src/effects/effect_prelude.slang): one fullscreen-triangle
// fragment pass, source texture -> target, premultiplied in & out, no blending
typedef struct R_PassParams_Effect R_PassParams_Effect;
struct R_PassParams_Effect
{
  R_Handle effect;  // from r_effect_alloc
  R_Handle source;  // input texture (a surface or a prior chain link's target)
  R_Handle target;  // output render-target texture
  Vec4F32 params[2];
};

typedef struct R_Pass R_Pass;
struct R_Pass
{
  R_PassKind kind;
  union
  {
    void *params;
    R_PassParams_UI *params_ui;
    R_PassParams_Blur *params_blur;
    R_PassParams_Geo3D *params_geo3d;
    R_PassParams_Effect *params_effect;
  };
};

typedef struct R_PassNode R_PassNode;
struct R_PassNode
{
  R_PassNode *next;
  R_Pass v;
};

typedef struct R_PassList R_PassList;
struct R_PassList
{
  R_PassNode *first;
  R_PassNode *last;
  U64 count;
};

typedef struct R_Readback R_Readback;
struct R_Readback
{
  Vec2S32 size;
  R_Tex2DFormat format;
  String8 data;
};

////////////////////////////////
//~ rjf: Effect Types

// all backends' translations of one effect; each backend picks its own pair
typedef struct R_EffectSources R_EffectSources;
struct R_EffectSources
{
  String8 msl_vs;
  String8 msl_fs;
  String8 glsl_vs;
  String8 glsl_fs;
  String8 hlsl_vs;
  String8 hlsl_fs;
};

////////////////////////////////
//~ Core Shader Uniforms
//
// The uniform blocks of the core shaders, which are generated from
// native/src/shaders/*.slang (tools/generate-shaders.py). Every backend
// fills these same bytes: std140 for OpenGL, a cbuffer for D3D11, a constant
// buffer for Metal.

typedef struct R_CoreRectUniforms R_CoreRectUniforms;
struct R_CoreRectUniforms
{
  Vec2F32 viewport_size;
  F32 opacity;
  F32 sample_is_surface;
  Mat4x4F32 texture_sample_channel_map; // each v[i] is a column
  Vec2F32 texture_size;
  Vec2F32 xform_scale;
  Vec4F32 xform[3];                     // rows
  F32 surface_flip_y;                   // 1 where surface textures are stored bottom-up (OpenGL)
  F32 _padding0_[3];
};
StaticAssert(sizeof(R_CoreRectUniforms) == 160, r_core_rect_uniforms_size);

typedef struct R_CoreBlurUniforms R_CoreBlurUniforms;
struct R_CoreBlurUniforms
{
  Rng2F32 rect;
  Vec4F32 corner_radii;
  Vec2F32 direction;
  Vec2F32 viewport_size;
  U32 blur_count;
  F32 texcoord_flip_y;                  // 1 where the stage is stored bottom-up (OpenGL)
  F32 _padding0_[2];
  Vec4F32 kernel[32];
};
StaticAssert(sizeof(R_CoreBlurUniforms) == 576, r_core_blur_uniforms_size);

typedef struct R_CoreMeshUniforms R_CoreMeshUniforms;
struct R_CoreMeshUniforms
{
  Mat4x4F32 view_projection;            // each v[i] is a column
};
StaticAssert(sizeof(R_CoreMeshUniforms) == 64, r_core_mesh_uniforms_size);

typedef struct R_CoreMeshGroupUniforms R_CoreMeshGroupUniforms;
struct R_CoreMeshGroupUniforms
{
  F32 has_albedo;
  F32 albedo_sample_is_surface;
  F32 _padding0_[2];
};
StaticAssert(sizeof(R_CoreMeshGroupUniforms) == 16, r_core_mesh_group_uniforms_size);

typedef struct R_CoreCompositeUniforms R_CoreCompositeUniforms;
struct R_CoreCompositeUniforms
{
  Vec4F32 dst_ndc;                      // x0 y0 x1 y1 in the target's clip space
  Vec4F32 src_uv;                       // x0 y0 x1 y1 in the Geo3D colour texture
};
StaticAssert(sizeof(R_CoreCompositeUniforms) == 32, r_core_composite_uniforms_size);

// The mesh shader reads each vertex as 11 floats (position, normal, texcoord,
// rgb) and each instance as an R_Mesh3DInst: a column-major transform, then
// the albedo uv remap.
#define R_CORE_MESH_VERTEX_STRIDE (11*sizeof(F32))
StaticAssert(sizeof(R_Mesh3DInst) == 5*sizeof(Vec4F32), r_mesh3d_inst_size);

////////////////////////////////
//~ rjf: Helpers

internal U64 r_bytes_per_pixel_from_tex2dfmt(R_Tex2DFmt fmt);
internal Mat4x4F32 r_sample_channel_map_from_tex2dfmt(R_Tex2DFmt fmt);
internal Mat4x4F32 r_sample_channel_map_from_tex2dformat(R_Tex2DFormat fmt);

////////////////////////////////
//~ rjf: Handle Type Functions

internal R_Handle r_handle_zero(void);
internal B32 r_handle_match(R_Handle a, R_Handle b);

////////////////////////////////
//~ rjf: Batch Type Functions

internal R_BatchList r_batch_list_make(U64 instance_size);
internal void *r_batch_list_push_inst(Arena *arena, R_BatchList *list, U64 batch_inst_cap);
internal void *r_batch_list_push_insts(Arena *arena, R_BatchList *list, U64 batch_inst_cap, U64 count, U64 *pushed);

////////////////////////////////
//~ rjf: Pass Type Functions

internal R_Pass *r_pass_push(Arena *arena, R_PassList *list, R_PassKind kind);
internal R_Pass *r_pass_from_kind(Arena *arena, R_PassList *list, R_PassKind kind);

////////////////////////////////
//~ Core Shader Uniform Functions

internal R_CoreRectUniforms r_core_rect_uniforms(Vec2F32 viewport_dim, R_BatchGroup2DParams *group_params, Mat3x3F32 xform,
                                                 R_Tex2DFormat texture_fmt, Vec2S32 texture_size, B32 surface_flip_y);
internal R_CoreBlurUniforms r_core_blur_uniforms(R_PassParams_Blur *params, Vec2F32 viewport_dim, F32 blur_size_texels, B32 texcoord_flip_y);
internal void r_core_blur_pass(R_CoreBlurUniforms *uniforms, R_PassParams_Blur *params, Axis2 axis, Vec2F32 viewport_dim, Vec2S32 pixel_dim);
internal R_PassParams_Blur r_core_blur_params_in_surface(R_PassParams_Blur *params, Vec2S32 target_size, F32 *out_scale);
// Each backend keeps this many surface-blur scratch targets, one per surface
// size, evicting the least recently used. Past it, blurring that many sizes
// every frame reallocates a scratch per blur (still correct, only slower).
// Slots are kept for the session, so a backend holds at most this many
// surface-sized RGBA16F scratch targets: the sizes of the surfaces it blurred.
#define R_BLUR_SCRATCH_SLOT_COUNT 16
internal U64 r_core_blur_scratch_slot(Vec2S32 *sizes, U64 *last_used, U64 *clock, Vec2S32 size, B32 *out_hit);
internal R_CoreCompositeUniforms r_core_composite_uniforms(Rng2F32 viewport, Vec2F32 target_origin, F32 target_scale, Vec2S32 target_size,
                                                           F32 src_scale, Vec2S32 src_size, B32 src_flip_y);

////////////////////////////////
//~ Adapter Identity

// The adapter the renderer's one device runs on. Every window and texture of
// the UI lives on that device, so another process's GPU frames import only
// when they were produced on the same adapter.
typedef struct R_AdapterInfo R_AdapterInfo;
struct R_AdapterInfo
{
  U64 id;               // D3D11: DXGI adapter LUID, (HighPart << 32) | LowPart; 0 when unknown
  B32 software;         // WARP / Basic Render Driver
  B32 shared_timelines; // can import shared textures and wait/signal shared timelines
  U8 description[128];  // UTF-8, NUL-terminated
};

////////////////////////////////
//~ rjf: Backend Hooks

//- rjf: top-level layer initialization
r_hook void              r_init(CmdLine *cmdln);

//- rjf: window setup/teardown
r_hook R_Handle          r_window_equip(WM_Window window);
r_hook void              r_window_unequip(WM_Window window, R_Handle window_equip);

//- rjf: effects (runtime-compiled fullscreen passes; sources are the
// per-backend translations of one Slang effect - see tools/generate-shaders.py)
r_hook R_Handle          r_effect_alloc(String8 name, R_EffectSources *sources);

//- rjf: textures
r_hook R_Handle          r_tex2d_alloc(R_ResourceKind kind, Vec2S32 size, R_Tex2DFormat format, void *data);
r_hook R_Handle          r_tex2d_alloc_render_target(Vec2S32 size);
r_hook void              r_tex2d_release(R_Handle texture);
r_hook R_ResourceKind    r_kind_from_tex2d(R_Handle texture);
r_hook Vec2S32           r_size_from_tex2d(R_Handle texture);
r_hook R_Tex2DFormat     r_format_from_tex2d(R_Handle texture);
r_hook void              r_fill_tex2d_region(R_Handle texture, Rng2S32 subrect, void *data);

//- rjf: buffers
r_hook R_Handle          r_buffer_alloc(R_ResourceKind kind, U64 size, void *data);
r_hook void              r_buffer_release(R_Handle buffer);

// Presentation admission, on the UI thread. Request before pumping OS events;
// readiness wakes that pump without being an input/content-change event. Build
// with the newest external images only when ready, then submit/end that window.
// Cancelling pauses native callbacks and releases an unused opportunity.
// Backends without asynchronous admission are immediately ready.
r_hook void              r_window_request_frame(WM_Window window, R_Handle window_equip, B32 requested);
r_hook B32               r_window_frame_ready(WM_Window window, R_Handle window_equip);
// A requested frame that is not ready yet, but will be: the display will offer
// it. Wait for it rather than build a frame that cannot be presented. A hidden
// or minimized window's frame is never pending. Backends that are always
// ready return 0: build now. A pending frame stops being pending after a few
// display frames, and the backend wakes the event pump when it does.
r_hook B32               r_window_frame_pending(WM_Window window, R_Handle window_equip);

//- rjf: frame markers
r_hook void              r_begin_frame(void);
r_hook void              r_end_frame(void);
r_hook void              r_window_begin_frame(WM_Window window, R_Handle window_equip);
r_hook void              r_window_end_frame(WM_Window window, R_Handle window_equip);

//- rjf: render pass submission
r_hook void              r_window_submit(WM_Window window, R_Handle window_equip, R_PassList *passes);
r_hook R_Readback        r_pass_list_readback(Arena *arena, Vec2S32 size, R_PassList *passes);

//- adapter identity and frames shared by other processes
// The adapter is chosen once, at r_init (D3D11: --render_adapter:<LUID hex>,
// warp or default). Shared textures and timelines are NT handles on D3D11;
// Metal uses IOSurfaceRef textures and MTLSharedEventHandle timelines.
// Backends without sharing return zero handles and zeroed info.
r_hook R_AdapterInfo     r_adapter_info(void);
r_hook void *            r_native_device(void);                      // borrowed (ID3D11Device* / id<MTLDevice>)
r_hook R_Handle          r_tex2d_open_shared(void *os_handle);       // release with r_tex2d_release
r_hook R_Handle          r_timeline_alloc_shared(void);
r_hook R_Handle          r_timeline_open_shared(void *os_handle);
r_hook void              r_timeline_release(R_Handle timeline);
r_hook void *            r_native_timeline(R_Handle timeline);       // borrowed (ID3D11Fence* / MTLSharedEventHandle*)
// Queue-ordered: GPU work submitted after a wait starts once the timeline
// reaches value; a signal completes once work submitted before it has.
r_hook B32               r_queue_wait(R_Handle timeline, U64 value);
r_hook B32               r_queue_signal(R_Handle timeline, U64 value);

#endif // RENDER_CORE_H
