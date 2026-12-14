// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef RENDER_D3D11_H
#define RENDER_D3D11_H

#include <combaseapi.h>
#include <dcommon.h>
#include <initguid.h>
#include <windows.h>
#include <d3d11_4.h>
#include <dxgi1_2.h>
#include <d3dcompiler.h>

#pragma comment(lib, "user32")
#pragma comment(lib, "d3d11")
#pragma comment(lib, "dxgi")
#pragma comment(lib, "d3dcompiler")

////////////////////////////////
//~ rjf: Generated Code

#include "generated/render_d3d11.meta.h"

////////////////////////////////
//~ rjf: Main State Types

// mirrors EffectUniforms in native/src/effects/effect_prelude.slang
typedef struct R_D3D11_EffectUniforms R_D3D11_EffectUniforms;
struct R_D3D11_EffectUniforms
{
  Vec2F32 source_size_px;
  Vec2F32 output_size_px;
  Vec4F32 params0;
  Vec4F32 params1;
};

// a runtime-compiled effect pipeline (one fullscreen texture->texture link)
typedef struct R_D3D11_Effect R_D3D11_Effect;
struct R_D3D11_Effect
{
  ID3D11VertexShader *vshad;
  ID3D11PixelShader *pshad;
};

typedef struct R_D3D11_Tex2D R_D3D11_Tex2D;
struct R_D3D11_Tex2D
{
  R_D3D11_Tex2D *next;
  U64 generation;
  ID3D11Texture2D *texture;
  ID3D11ShaderResourceView *view;
  ID3D11RenderTargetView *rtv; // non-zero only for render-target textures (surfaces)
  R_ResourceKind kind;
  Vec2S32 size;
  R_Tex2DFormat format;
};

typedef struct R_D3D11_Buffer R_D3D11_Buffer;
struct R_D3D11_Buffer
{
  R_D3D11_Buffer *next;
  U64 generation;
  ID3D11Buffer *buffer;
  R_ResourceKind kind;
  U64 size;
};

typedef struct R_D3D11_Window R_D3D11_Window;
struct R_D3D11_Window
{
  R_D3D11_Window *next;
  U64 generation;
  
  // rjf: swapchain/framebuffer
  IDXGISwapChain1        *swapchain;
  ID3D11Texture2D        *framebuffer;
  ID3D11RenderTargetView *framebuffer_rtv;
  
  // rjf: staging buffer
  ID3D11Texture2D *stage_color;
  ID3D11RenderTargetView *stage_color_rtv;
  ID3D11ShaderResourceView *stage_color_srv;
  ID3D11Texture2D *stage_scratch_color;
  ID3D11RenderTargetView *stage_scratch_color_rtv;
  ID3D11ShaderResourceView *stage_scratch_color_srv;
  
  // rjf: geo3d buffer
  ID3D11Texture2D *geo3d_color;
  ID3D11RenderTargetView *geo3d_color_rtv;
  ID3D11ShaderResourceView *geo3d_color_srv;
  ID3D11Texture2D *geo3d_depth;
  ID3D11DepthStencilView *geo3d_depth_dsv;
  ID3D11ShaderResourceView *geo3d_depth_srv;
  
  // rjf: last state
  Vec2S32 last_resolution;

  // A popup's window: transparent where nothing draws. Its swap chain is
  // premultiplied and shown through DirectComposition, as a window's own
  // swap chain can't be transparent.
  B32 transparent;
  IUnknown *dcomp_device;
  IUnknown *dcomp_target;
  IUnknown *dcomp_visual;
};

typedef struct R_D3D11_FlushBuffer R_D3D11_FlushBuffer;
struct R_D3D11_FlushBuffer
{
  R_D3D11_FlushBuffer *next;
  ID3D11Buffer *buffer;
};

// Surface targets a submission has drawn to: the first pass into each clears it.
typedef struct R_D3D11_TouchedTargets R_D3D11_TouchedTargets;
struct R_D3D11_TouchedTargets
{
  ID3D11RenderTargetView *v[64];
  U64 count;
};

typedef struct R_D3D11_State R_D3D11_State;
struct R_D3D11_State
{
  // rjf: state
  Arena *arena;
  U64 window_count;
  R_D3D11_Window *first_free_window;
  R_D3D11_Tex2D *first_free_tex2d;
  R_D3D11_Buffer *first_free_buffer;
  R_D3D11_Tex2D *first_to_free_tex2d;
  R_D3D11_Buffer *first_to_free_buffer;
  RWMutex device_rw_mutex;
  
  // rjf: base d3d11 objects
  ID3D11Device            *base_device;
  ID3D11DeviceContext     *base_device_ctx;
  ID3D11Device1           *device;
  ID3D11DeviceContext1    *device_ctx;
  ID3D11Device5           *device5;     // zero without shared fence support
  ID3D11DeviceContext4    *device_ctx4; // zero without shared fence support
  R_AdapterInfo            adapter;
  IDXGIDevice1            *dxgi_device;
  IDXGIAdapter            *dxgi_adapter;
  IDXGIFactory2           *dxgi_factory;
  ID3D11RasterizerState1  *main_rasterizer;
  ID3D11RasterizerState1  *mesh_rasterizer; // no culling: a mirrored mesh (a reflection) winds the other way
  ID3D11RasterizerState1  *effect_rasterizer;
  ID3D11BlendState        *main_blend_state;
  ID3D11BlendState        *surface_blend_state;
  ID3D11Buffer            *effect_uniforms_buffer;
  ID3D11BlendState        *no_blend_state;
  ID3D11SamplerState      *samplers[R_Tex2DSampleKind_COUNT];
  ID3D11DepthStencilState *noop_depth_stencil;
  ID3D11DepthStencilState *plain_depth_stencil;
  ID3D11Buffer            *instance_scratch_buffer_64kb;
  
  // rjf: backups
  R_Handle backup_texture;
  
  // rjf: vertex shaders
  ID3D11VertexShader *vshads[R_D3D11_VShadKind_COUNT];
  ID3D11InputLayout *ilays[R_D3D11_VShadKind_COUNT];
  ID3D11PixelShader *pshads[R_D3D11_PShadKind_COUNT];
  ID3D11Buffer *core_rect_cbuffer;       // R_CoreRectUniforms, for the rect shader
  ID3D11Buffer *core_blur_cbuffer;       // R_CoreBlurUniforms, for the blur shader
  ID3D11Buffer *core_mesh_cbuffer;       // R_CoreMeshUniforms, b0 of the mesh shader
  ID3D11Buffer *core_mesh_group_cbuffer; // R_CoreMeshGroupUniforms, b1 of the mesh shader
  ID3D11Buffer *core_composite_cbuffer;  // R_CoreCompositeUniforms, for the Geo3D composite
  
  // a surface blur's scratch targets, one per surface size
  ID3D11Texture2D *blur_scratch[R_BLUR_SCRATCH_SLOT_COUNT];
  ID3D11RenderTargetView *blur_scratch_rtv[R_BLUR_SCRATCH_SLOT_COUNT];
  ID3D11ShaderResourceView *blur_scratch_srv[R_BLUR_SCRATCH_SLOT_COUNT];
  Vec2S32 blur_scratch_size[R_BLUR_SCRATCH_SLOT_COUNT];
  U64 blur_scratch_used[R_BLUR_SCRATCH_SLOT_COUNT];
  U64 blur_scratch_clock;
  
  // rjf: buffers to flush at subsequent frame
  Arena *buffer_flush_arena;
  R_D3D11_FlushBuffer *first_buffer_to_flush;
  R_D3D11_FlushBuffer *last_buffer_to_flush;
};

////////////////////////////////
//~ DirectComposition
//
// dcomp.h declares its interfaces for C++ only. These are the methods popups
// use, called through their slots in the vtables dcomp.h declares.

typedef HRESULT (STDMETHODCALLTYPE *R_D3D11_DCompCreateDevice)(IDXGIDevice *dxgi_device, REFIID iid, void **device);
typedef HRESULT (STDMETHODCALLTYPE *R_D3D11_DCompDevice_Commit)(IUnknown *device);
typedef HRESULT (STDMETHODCALLTYPE *R_D3D11_DCompDevice_CreateTargetForHwnd)(IUnknown *device, HWND hwnd, BOOL topmost, IUnknown **target);
typedef HRESULT (STDMETHODCALLTYPE *R_D3D11_DCompDevice_CreateVisual)(IUnknown *device, IUnknown **visual);
typedef HRESULT (STDMETHODCALLTYPE *R_D3D11_DCompTarget_SetRoot)(IUnknown *target, IUnknown *visual);
typedef HRESULT (STDMETHODCALLTYPE *R_D3D11_DCompVisual_SetContent)(IUnknown *visual, IUnknown *content);
#define R_D3D11_DCOMP_DEVICE_COMMIT                 3
#define R_D3D11_DCOMP_DEVICE_CREATE_TARGET_FOR_HWND 6
#define R_D3D11_DCOMP_DEVICE_CREATE_VISUAL          7
#define R_D3D11_DCOMP_TARGET_SET_ROOT               3
#define R_D3D11_DCOMP_VISUAL_SET_CONTENT            15
#define r_d3d11_dcomp_method(object, slot, type) ((type)((*(void ***)(object))[slot]))

////////////////////////////////
//~ rjf: Globals

global R_D3D11_State *r_d3d11_state = 0;
global read_only R_D3D11_Window r_d3d11_window_nil = {&r_d3d11_window_nil};
global read_only R_D3D11_Tex2D r_d3d11_tex2d_nil = {&r_d3d11_tex2d_nil};
global read_only R_D3D11_Buffer r_d3d11_buffer_nil = {&r_d3d11_buffer_nil};

////////////////////////////////
//~ rjf: Helpers

internal R_D3D11_Window *r_d3d11_window_from_handle(R_Handle handle);
internal R_Handle r_d3d11_handle_from_window(R_D3D11_Window *window);
internal R_D3D11_Tex2D *r_d3d11_tex2d_from_handle(R_Handle handle);
internal R_Handle r_d3d11_handle_from_tex2d(R_D3D11_Tex2D *texture);
internal R_D3D11_Buffer *r_d3d11_buffer_from_handle(R_Handle handle);
internal R_Handle r_d3d11_handle_from_buffer(R_D3D11_Buffer *buffer);
internal ID3D11Buffer *r_d3d11_instance_buffer_from_size(U64 size);
internal void r_usage_access_flags_from_resource_kind(R_ResourceKind kind, D3D11_USAGE *out_d3d11_usage, UINT *out_cpu_access_flags);

#endif // RENDER_D3D11_H
