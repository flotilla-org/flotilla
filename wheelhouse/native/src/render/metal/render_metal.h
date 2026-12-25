// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef RENDER_METAL_H
#define RENDER_METAL_H

#pragma push_macro("internal")
#pragma push_macro("global")
#pragma push_macro("FileInfo")
#undef internal
#undef global
#define FileInfo MACOS_SDK_FileInfo
#if !OS_IOS
# import <AppKit/NSView.h>
#endif
#import <Metal/Metal.h>
#if OS_IOS
# import <IOSurface/IOSurfaceRef.h>
#else
# import <IOSurface/IOSurface.h>
#endif
#import <QuartzCore/CAMetalLayer.h>
#import <QuartzCore/CAMetalDisplayLink.h>
#undef FileInfo
#pragma pop_macro("FileInfo")
#pragma pop_macro("global")
#pragma pop_macro("internal")
#if defined(nil)
# undef nil
#endif


typedef struct R_MTL_Window R_MTL_Window;
@interface R_MTL_DisplayDelegate : NSObject<CAMetalDisplayLinkDelegate>
{
@public
  R_MTL_Window *window;
}
@end

// How long the shell waits for a visible window's display link before it
// builds without a drawable: a few display frames at any rate.
#define R_MTL_DISPLAY_WAIT_LIMIT_US 100000
// A link that stopped firing may never fire again (after the screen locks,
// say), so a stalled window replaces it, at most this often while it stalls.
#define R_MTL_DISPLAY_RELINK_INTERVAL_US 1000000

struct R_MTL_Window
{
  R_MTL_Window *next;
  WM_Window os_window;
  // A popup's window: transparent where nothing draws, so its stage keeps
  // coverage in alpha and the finalize pass passes it on.
  B32 transparent;
  CAMetalLayer *layer;
  CAMetalDisplayLink *display_link;
  R_MTL_DisplayDelegate *display_delegate;
  id<CAMetalDrawable> ready_drawable; // one retained opportunity, main thread only
  CFTimeInterval target_presentation_time;
  B32 frame_requested;
  U64 pending_since_us; // when the requested frame began waiting for a drawable; 0 if it isn't
  U64 link_heard_us; // when display_link was made, unpaused, or last gave a drawable
  S32 display_hz;
  id<MTLTexture> stage_color;
  id<MTLTexture> stage_scratch_color;
  id<MTLTexture> geo3d_color;
  id<MTLTexture> geo3d_depth;
  MTLRenderPassDescriptor *stage_clear_pass;
  MTLRenderPassDescriptor *stage_pass;
  MTLRenderPassDescriptor *blur_pass;
  MTLRenderPassDescriptor *geo_pass;
  MTLRenderPassDescriptor *composite_pass;
  MTLRenderPassDescriptor *final_pass;
  Vec2S32 drawable_size;
  F32 contents_scale;
};

typedef struct R_MTL_Tex2D R_MTL_Tex2D;
struct R_MTL_Tex2D
{
  R_MTL_Tex2D *next;
  id<MTLTexture> texture;
  // Retaining an imported Metal object does not stop its owner overwriting it.
  const void *read_lease;
  void (*hold_read)(const void *);
  void (*end_read)(const void *);
  R_ResourceKind kind;
  R_Tex2DFormat format;
  Vec2S32 size;
};

typedef struct R_MTL_Buffer R_MTL_Buffer;
struct R_MTL_Buffer
{
  R_MTL_Buffer *next;
  id<MTLBuffer> buffer;
  R_ResourceKind kind;
  U64 size;
};

typedef struct R_MTL_RetiredObject R_MTL_RetiredObject;
struct R_MTL_RetiredObject
{
  R_MTL_RetiredObject *next;
  id object;
};

// mirrors EffectUniforms in native/src/effects/effect_prelude.slang
typedef struct R_MTL_EffectUniforms R_MTL_EffectUniforms;
struct R_MTL_EffectUniforms
{
  Vec2F32 source_size_px;
  Vec2F32 output_size_px;
  Vec4F32 params0;
  Vec4F32 params1;
};

// a runtime-compiled effect pipeline (one fullscreen texture->texture link)
typedef struct R_MTL_Effect R_MTL_Effect;
struct R_MTL_Effect
{
  id<MTLRenderPipelineState> pipeline;
};

// The rect shader reads its instances as vertex attributes from this buffer;
// its uniforms (R_CoreRectUniforms) and the blur's are at buffer 0.
#define R_MTL_CORE_RECT_INSTANCE_BUFFER 30
// The mesh shader reads its vertices and instances as attributes from these.
#define R_MTL_CORE_MESH_VERTEX_BUFFER 30
#define R_MTL_CORE_MESH_INSTANCE_BUFFER 29

// Surface targets a submission has drawn to: the first pass into each clears it.
typedef struct R_MTL_TouchedTargets R_MTL_TouchedTargets;
struct R_MTL_TouchedTargets
{
  R_MTL_Tex2D *v[64];
  U64 count;
};

typedef struct R_MTL_State R_MTL_State;
struct R_MTL_State
{
  Arena *arena;
  B32 legacy_pacing;
  U64 display_wait_deadline_us; // the latest a pending window waits for its drawable; main thread only
  B32 display_wait_wake_armed;
  U64 display_wait_count; // windows waiting for a drawable; main thread only
  int presentation_log_fd; // opt-in, process lifetime; bounded to 600 submissions
  U64 presentation_log_serial;
  RWMutex device_rw_mutex;
  id<MTLDevice> device;
  id<MTLCommandQueue> command_queue;
  void (^command_buffer_completion_handler)(id<MTLCommandBuffer>);
  id<MTLRenderPipelineState> rect_pipeline;
  id<MTLRenderPipelineState> rect_surface_pipeline;
  id<MTLRenderPipelineState> blur_pipeline;
  id<MTLRenderPipelineState> mesh_pipeline;
  id<MTLRenderPipelineState> geo3d_composite_pipeline;
  id<MTLRenderPipelineState> geo3d_composite_surface_pipeline;
  id<MTLRenderPipelineState> finalize_pipeline;
  id<MTLRenderPipelineState> finalize_alpha_pipeline;
  id<MTLDepthStencilState> mesh_depth_stencil;
  id<MTLSamplerState> samplers[R_Tex2DSampleKind_COUNT];
  R_MTL_Tex2D *white_texture;
  id<MTLBuffer> static_upload_buffer;
  U64 static_upload_buffer_cap;
  id<MTLBuffer> upload_buffers[3];
  id<MTLCommandBuffer> upload_buffer_command_buffers[3];
  U64 upload_buffer_caps[3];
  U64 upload_buffer_pos;
  U64 upload_buffer_idx;
  U64 upload_slot_waits_unlogged;
  U64 upload_slot_wait_logged_us;
  R_MTL_Window *free_window;
  R_MTL_Tex2D *free_tex2d;
  R_MTL_Buffer *free_buffer;
  R_MTL_RetiredObject *free_retired_object;
  R_MTL_Tex2D *retired_tex2d[3];
  R_MTL_Buffer *retired_buffer[3];
  R_MTL_RetiredObject *retired_object[3];
  U64 retire_idx;
  id<MTLTexture> blur_scratch[R_BLUR_SCRATCH_SLOT_COUNT]; // a surface blur's scratch, one per surface size
  Vec2S32 blur_scratch_size[R_BLUR_SCRATCH_SLOT_COUNT];
  U64 blur_scratch_used[R_BLUR_SCRATCH_SLOT_COUNT];
  U64 blur_scratch_clock;
};

global R_MTL_State *r_mtl_state = 0;

internal R_Handle r_mtl_handle_from_window(R_MTL_Window *window);
internal R_MTL_Window *r_mtl_window_from_handle(R_Handle handle);
internal R_Handle r_mtl_handle_from_tex2d(R_MTL_Tex2D *texture);
internal R_MTL_Tex2D *r_mtl_tex2d_from_handle(R_Handle handle);
internal R_Handle r_mtl_handle_from_buffer(R_MTL_Buffer *buffer);
internal R_MTL_Buffer *r_mtl_buffer_from_handle(R_Handle handle);
internal MTLPixelFormat r_mtl_pixel_format_from_tex2d_format(R_Tex2DFormat format);
internal U64 r_mtl_bytes_per_pixel_from_tex2d_format(R_Tex2DFormat format);
internal NSUInteger r_mtl_resource_options_from_kind(R_ResourceKind kind);
internal U64 r_mtl_blit_texture_bytes_per_row(U64 row_bytes);
internal id<MTLBuffer> r_mtl_static_upload_buffer_from_size(U64 size);
internal void r_mtl_log_ns_error(char *context, NSError *error);
internal id<MTLRenderPipelineState> r_mtl_render_pipeline_from_library(id<MTLLibrary> library, NSString *vertex_name, NSString *fragment_name, MTLPixelFormat pixel_format);
internal id<MTLRenderPipelineState> r_mtl_render_pipeline_from_library_ex(id<MTLLibrary> library, NSString *vertex_name, NSString *fragment_name, MTLPixelFormat color_pixel_format, MTLPixelFormat depth_pixel_format, B32 blend, B32 coverage_alpha);
internal void r_mtl_retire_object(id object);
internal void r_mtl_drain_retired_slot(U64 slot_idx);
internal void r_mtl_window_set_pending_since(R_MTL_Window *window, U64 since_us);
internal void r_mtl_window_resize_targets(R_MTL_Window *window);
internal id<MTLBuffer> r_mtl_upload_buffer(void *data, U64 size, U64 align, U64 *out_offset);
internal F32 r_mtl_contents_scale_from_window(WM_Window window);
internal Vec2S32 r_mtl_drawable_size_from_window(WM_Window window);
internal B32 r_mtl_scissor_from_clip(Rng2F32 clip, Vec2S32 drawable_size, F32 scale, MTLScissorRect *out);

#endif // RENDER_METAL_H
