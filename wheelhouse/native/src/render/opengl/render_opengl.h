// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef RENDER_OPENGL_H
#define RENDER_OPENGL_H

////////////////////////////////
//~ rjf: Defines

typedef char GLchar;
typedef ptrdiff_t GLsizeiptr;
typedef ptrdiff_t GLintptr;

#define GL_FRAMEBUFFER                    0x8D40
#define GL_FRAMEBUFFER_COMPLETE           0x8CD5
#define GL_FRAMEBUFFER_SRGB               0x8DB9
#define GL_TEXTURE_MAX_LEVEL              0x813D

#define GL_MAP_WRITE_BIT                  0x0002
#define GL_MAP_INVALIDATE_RANGE_BIT       0x0004

#define GL_READ_FRAMEBUFFER               0x8CA8
#define GL_DRAW_FRAMEBUFFER               0x8CA9

#define GL_COLOR_ATTACHMENT0              0x8CE0
#define GL_COLOR_ATTACHMENT1              0x8CE1
#define GL_COLOR_ATTACHMENT2              0x8CE2
#define GL_COLOR_ATTACHMENT3              0x8CE3
#define GL_COLOR_ATTACHMENT4              0x8CE4
#define GL_COLOR_ATTACHMENT5              0x8CE5
#define GL_COLOR_ATTACHMENT6              0x8CE6
#define GL_COLOR_ATTACHMENT7              0x8CE7
#define GL_COLOR_ATTACHMENT8              0x8CE8
#define GL_COLOR_ATTACHMENT9              0x8CE9
#define GL_COLOR_ATTACHMENT10             0x8CEA
#define GL_COLOR_ATTACHMENT11             0x8CEB
#define GL_COLOR_ATTACHMENT12             0x8CEC
#define GL_COLOR_ATTACHMENT13             0x8CED
#define GL_COLOR_ATTACHMENT14             0x8CEE
#define GL_COLOR_ATTACHMENT15             0x8CEF
#define GL_COLOR_ATTACHMENT16             0x8CF0
#define GL_COLOR_ATTACHMENT17             0x8CF1
#define GL_COLOR_ATTACHMENT18             0x8CF2
#define GL_COLOR_ATTACHMENT19             0x8CF3
#define GL_COLOR_ATTACHMENT20             0x8CF4
#define GL_COLOR_ATTACHMENT21             0x8CF5
#define GL_COLOR_ATTACHMENT22             0x8CF6
#define GL_COLOR_ATTACHMENT23             0x8CF7
#define GL_COLOR_ATTACHMENT24             0x8CF8
#define GL_COLOR_ATTACHMENT25             0x8CF9
#define GL_COLOR_ATTACHMENT26             0x8CFA
#define GL_COLOR_ATTACHMENT27             0x8CFB
#define GL_COLOR_ATTACHMENT28             0x8CFC
#define GL_COLOR_ATTACHMENT29             0x8CFD
#define GL_COLOR_ATTACHMENT30             0x8CFE
#define GL_COLOR_ATTACHMENT31             0x8CFF

#define GL_R8                             0x8229
#define GL_RGBA16F                        0x881A
#define GL_HALF_FLOAT                     0x140B
#define GL_UNIFORM_BUFFER                 0x8A11
#define GL_ACTIVE_UNIFORM_BLOCKS          0x8A36
#define GL_INVALID_INDEX                  0xFFFFFFFFu
#define GL_LINK_STATUS                    0x8B82

#define GL_ARRAY_BUFFER                   0x8892
#define GL_STREAM_DRAW                    0x88E0
#define GL_STREAM_READ                    0x88E1
#define GL_STREAM_COPY                    0x88E2
#define GL_STATIC_DRAW                    0x88E4
#define GL_STATIC_READ                    0x88E5
#define GL_STATIC_COPY                    0x88E6
#define GL_DYNAMIC_DRAW                   0x88E8
#define GL_DYNAMIC_READ                   0x88E9
#define GL_DYNAMIC_COPY                   0x88EA

#define GL_FRAGMENT_SHADER                0x8B30
#define GL_VERTEX_SHADER                  0x8B31
#define GL_TESS_EVALUATION_SHADER         0x8E87
#define GL_TESS_CONTROL_SHADER            0x8E88
#define GL_INFO_LOG_LENGTH                0x8B84

#define GL_TEXTURE_2D_ARRAY               0x8C1A

#define GL_COMPILE_STATUS                 0x8B81

#define GL_TEXTURE0                       0x84C0
#define GL_TEXTURE1                       0x84C1
#define GL_TEXTURE2                       0x84C2
#define GL_TEXTURE3                       0x84C3
#define GL_TEXTURE4                       0x84C4
#define GL_TEXTURE5                       0x84C5
#define GL_TEXTURE6                       0x84C6
#define GL_TEXTURE7                       0x84C7
#define GL_TEXTURE8                       0x84C8
#define GL_TEXTURE9                       0x84C9
#define GL_TEXTURE10                      0x84CA
#define GL_TEXTURE11                      0x84CB
#define GL_TEXTURE12                      0x84CC
#define GL_TEXTURE13                      0x84CD
#define GL_TEXTURE14                      0x84CE
#define GL_TEXTURE15                      0x84CF
#define GL_TEXTURE16                      0x84D0
#define GL_TEXTURE17                      0x84D1
#define GL_TEXTURE18                      0x84D2
#define GL_TEXTURE19                      0x84D3
#define GL_TEXTURE20                      0x84D4
#define GL_TEXTURE21                      0x84D5
#define GL_TEXTURE22                      0x84D6
#define GL_TEXTURE23                      0x84D7
#define GL_TEXTURE24                      0x84D8
#define GL_TEXTURE25                      0x84D9
#define GL_TEXTURE26                      0x84DA
#define GL_TEXTURE27                      0x84DB
#define GL_TEXTURE28                      0x84DC
#define GL_TEXTURE29                      0x84DD
#define GL_TEXTURE30                      0x84DE
#define GL_TEXTURE31                      0x84DF

#define GL_DEBUG_OUTPUT                   0x92E0
#define GL_DEBUG_OUTPUT_SYNCHRONOUS       0x8242
#ifndef GL_ELEMENT_ARRAY_BUFFER
# define GL_ELEMENT_ARRAY_BUFFER          0x8893
#endif
#ifndef GL_DEPTH_ATTACHMENT
# define GL_DEPTH_ATTACHMENT              0x8D00
#endif
#ifndef GL_DEPTH_COMPONENT24
# define GL_DEPTH_COMPONENT24             0x81A6
#endif
#ifndef GL_CLAMP_TO_EDGE
# define GL_CLAMP_TO_EDGE                 0x812F
#endif

////////////////////////////////
//~ rjf: OS Backend Includes

#if OS_WINDOWS
# include "render/opengl/win32/render_opengl_win32.h"
#elif OS_LINUX
# include "render/opengl/linux/render_opengl_linux.h"
#else
# error OS portion of OpenGL rendering backend not defined.
#endif

////////////////////////////////
//~ rjf: Shader Metadata Types

typedef struct R_OGL_Attribute R_OGL_Attribute;
struct R_OGL_Attribute
{
  U64 index;
  String8 name;
  GLenum type;
  U64 count;
};

typedef struct R_OGL_AttributeArray R_OGL_AttributeArray;
struct R_OGL_AttributeArray
{
  R_OGL_Attribute *v;
  U64 count;
};

////////////////////////////////
//~ rjf: Generated Code

#include "render/opengl/generated/render_opengl.meta.h"

////////////////////////////////
//~ rjf: OpenGL Procedure List

#define R_OGL_ProcedureXList \
X(glGenBuffers, void, (GLsizei n, GLuint *buffers))\
X(glBindBuffer, void, (GLenum target, GLuint buffer))\
X(glDeleteBuffers, void, (GLsizei n, GLuint *buffers))\
X(glGenVertexArrays, void, (GLsizei n, GLuint *arrays))\
X(glBindVertexArray, void, (GLuint array))\
X(glGenFramebuffers, void, (GLsizei n, GLuint *fbos))\
X(glDeleteFramebuffers, void, (GLsizei n, GLuint *fbos))\
X(glCreateProgram, GLuint, (void))\
X(glCreateShader, GLuint, (GLenum type))\
X(glShaderSource, void, (GLuint shader, GLsizei count, char **string, GLint *length))\
X(glCompileShader, void, (GLuint shader))\
X(glGetShaderiv, void, (GLuint shader, GLenum pname, GLint *params))\
X(glGetShaderInfoLog, void, (GLuint shader, GLsizei bufSize, GLsizei *length, char *infoLog))\
X(glGetProgramiv, void, (GLuint program, GLenum pname, GLint *params))\
X(glGetProgramInfoLog, void, (GLuint program, GLsizei bufSize, GLsizei *length, char *infoLog))\
X(glAttachShader, void, (GLuint program, GLuint shader))\
X(glLinkProgram, void, (GLuint program))\
X(glValidateProgram, void, (GLuint program))\
X(glDeleteShader, void, (GLuint shader))\
X(glUseProgram, void, (GLuint program))\
X(glGetUniformLocation, GLint, (GLuint program, char *name))\
X(glGetAttribLocation, GLint, (GLuint program, char *name))\
X(glEnableVertexAttribArray, void, (GLuint index))\
X(glVertexAttribPointer, void, (GLuint index, GLint size, GLenum type, GLboolean normalized, GLsizei stride, const void *pointer))\
X(glBufferData, void, (GLenum target, ptrdiff_t size, void *data, GLenum usage))\
X(glBufferSubData, void, (GLenum target, ptrdiff_t offset, ptrdiff_t size, const void *data))\
X(glMapBufferRange, void *, (GLenum target, GLintptr offset, GLsizeiptr length, GLbitfield access))\
X(glUnmapBuffer, GLboolean, (GLenum target))\
X(glBlendFuncSeparate, void, (GLenum sfactorRGB, GLenum dfactorRGB, GLenum sfactorAlpha, GLenum dfactorAlpha))\
X(glUniform1f, void, (GLint location, GLfloat v0))\
X(glUniform2f, void, (GLint location, GLfloat v0, GLfloat v1))\
X(glUniform3f, void, (GLint location, GLfloat v0, GLfloat v1, GLfloat v2))\
X(glUniform4f, void, (GLint location, GLfloat v0, GLfloat v1, GLfloat v2, GLfloat v3))\
X(glUniform4fv, void, (GLint location, GLsizei count, const GLfloat *value))\
X(glUniformMatrix3fv, void, (GLint location, GLsizei count, GLboolean transpose, const GLfloat *value))\
X(glUniformMatrix4fv, void, (GLint location, GLsizei count, GLboolean transpose, const GLfloat *value))\
X(glUniform1i, void, (GLint location, GLint v0))\
X(glTexImage3D, void, (GLenum target, GLint level, GLint internalformat, GLsizei width, GLsizei height, GLsizei depth, GLint border, GLenum format, GLenum type, const void *pixels))\
X(glTexSubImage3D, void, (GLenum target, GLint level, GLint xoffset, GLint yoffset, GLint zoffset, GLsizei width, GLsizei height, GLsizei depth, GLenum format, GLenum type, const void *pixels))\
X(glGenerateMipmap, void, (GLenum target))\
X(glBindAttribLocation, void, (GLuint programObj, GLuint index, char *name))\
X(glBindFragDataLocation, void, (GLuint program, GLuint color, char *name))\
X(glBindFramebuffer, void, (GLenum target, GLuint fbo))\
X(glActiveTexture, void, (GLenum texture))\
X(glVertexAttribDivisor, void, (GLuint index, GLuint divisor))\
X(glDrawArraysInstanced, void, (GLenum mode, GLint first, GLsizei count, GLsizei instancecount))\
X(glDrawElementsInstanced, void, (GLenum mode, GLsizei count, GLenum type, const void *indices, GLsizei instancecount))\
X(glDebugMessageCallback, void, (void (*)(GLenum source, GLenum type, GLuint id, GLenum severity, GLsizei length, const GLchar *message, const void *userParam), void *user_data))\
X(glFramebufferTexture2D, void, (GLenum target, GLenum attachment, GLenum textarget, GLuint texture, GLint level))\
X(glCheckFramebufferStatus, GLenum, (GLenum target))\
X(glBlitFramebuffer, void, (GLint srcX0, GLint srcY0, GLint srcX1, GLint srcY1, GLint dstX0, GLint dstY0, GLint dstX1, GLint dstY1, GLbitfield mask, GLenum filter))\
X(glGetUniformBlockIndex, GLuint, (GLuint program, const GLchar *uniformBlockName))\
X(glUniformBlockBinding, void, (GLuint program, GLuint uniformBlockIndex, GLuint uniformBlockBinding))\
X(glBindBufferBase, void, (GLenum target, GLuint index, GLuint buffer))\

#define X(name, r, p) typedef r name##_FunctionType p;
R_OGL_ProcedureXList
#undef X
#define X(name, r, p) global name##_FunctionType *name = 0;
R_OGL_ProcedureXList
#undef X

////////////////////////////////
//~ rjf: State Types

typedef struct R_OGL_FormatInfo R_OGL_FormatInfo;
struct R_OGL_FormatInfo
{
  GLint internal_format;
  GLenum format;
  GLenum base_type;
};

typedef struct R_OGL_Tex2D R_OGL_Tex2D;
struct R_OGL_Tex2D
{
  R_OGL_Tex2D *next;
  GLuint id;
  R_ResourceKind resource_kind;
  R_Tex2DFormat fmt;
  Vec2S32 size;
};

typedef struct R_OGL_Buffer R_OGL_Buffer;
struct R_OGL_Buffer
{
  R_OGL_Buffer *next;
  GLuint id;
  R_ResourceKind resource_kind;
  U64 size;
};

// Instance data streams through one buffer: each upload is appended at the
// cursor, into a range no draw has read, mapped with its old contents
// invalidated. Not unsynchronized: NVIDIA writes such a range through a staging
// copy that later draws didn't wait for, so they drew from stale data or none.
// When it is full, the storage is orphaned (re-specified),
// so draws still in flight keep reading the old one, and the cursor restarts.
// A frame needing more than the capacity grows it.
typedef struct R_OGL_InstanceRing R_OGL_InstanceRing;
struct R_OGL_InstanceRing
{
  GLuint buffer;
  U64 capacity;
  U64 cursor;
  U64 orphans;
  U64 grows;
};

typedef struct R_OGL_InstanceUpload R_OGL_InstanceUpload;
struct R_OGL_InstanceUpload
{
  GLuint buffer;
  U64 offset;
};

typedef struct R_OGL_RenderTarget R_OGL_RenderTarget;
struct R_OGL_RenderTarget
{
  GLuint fbo;
  GLuint color_texture;
};

// a runtime-compiled effect program (one fullscreen texture->texture link)
typedef struct R_OGL_Effect R_OGL_Effect;
struct R_OGL_Effect
{
  GLuint program;
};

// mirrors EffectUniforms in native/src/effects/effect_prelude.wgsl (std140)
typedef struct R_OGL_EffectUniforms R_OGL_EffectUniforms;
struct R_OGL_EffectUniforms
{
  Vec2F32 source_size_px;
  Vec2F32 output_size_px;
  Vec4F32 params0;
  Vec4F32 params1;
};

typedef struct R_OGL_Window R_OGL_Window;
struct R_OGL_Window
{
  R_OGL_Window *next;
  R_Handle os;
  // The window's size in points, and its targets' in pixels: points times
  // the backing scale, which is 1 except on Wayland's high-density outputs.
  Vec2F32 last_client_rect_dim;
  Vec2S32 last_pixel_dim;
  F32 last_backing_scale;
  B32 transparent;
  B32 opaque_wayland;
  B32 x11_popup;
  R_OGL_RenderTarget stage_target;
  R_OGL_RenderTarget stage_scratch_target;
  R_OGL_RenderTarget geo3d_target; // Geo3D passes draw here, then composite into the stage or a surface
  GLuint geo3d_depth_texture;
};

// Surface targets a submission has drawn to: the first pass into each clears it.
typedef struct R_OGL_TouchedTargets R_OGL_TouchedTargets;
struct R_OGL_TouchedTargets
{
  GLuint v[64];
  U64 count;
};

typedef struct R_OGL_State R_OGL_State;
struct R_OGL_State
{
  Arena *arena;
  R_OGL_Window *free_window;
  R_OGL_Tex2D *free_tex2d;
  GLuint shaders[R_OGL_ShaderKind_COUNT];
  GLuint popup_present;
  GLuint all_purpose_vao;
  GLuint white_texture;
  GLuint surface_fbo; // shared fbo for surface render targets; the target texture is attached per-pass
  GLuint effect_ubo;  // scratch uniform buffer for effect passes
  GLuint core_ubo;    // scratch uniform buffer for the core shaders, binding point 0
  GLuint core_ubo1;   // scratch uniform buffer for the core shaders, binding point 1 (the mesh shader's group block)
  GLuint mesh_vao;    // the mesh pass's vertex and instance attributes
  R_OGL_Buffer *free_buffer;
  R_OGL_InstanceRing instance_ring;
  GLuint blur_surface_fbo; // a surface target attached for a blur pass to write back to
  R_OGL_RenderTarget blur_scratch[R_BLUR_SCRATCH_SLOT_COUNT]; // a surface blur's scratch, one per surface size
  Vec2S32 blur_scratch_size[R_BLUR_SCRATCH_SLOT_COUNT];
  U64 blur_scratch_used[R_BLUR_SCRATCH_SLOT_COUNT];
  U64 blur_scratch_clock;
  R_AdapterInfo adapter; // GL_RENDERER, read once at r_init
};

////////////////////////////////
//~ rjf: Globals

global R_OGL_State *r_ogl_state = 0;

////////////////////////////////
//~ rjf: Helpers

internal R_Handle r_ogl_handle_from_tex2d(R_OGL_Tex2D *t);
internal R_OGL_Tex2D *r_ogl_tex2d_from_handle(R_Handle h);
internal R_OGL_FormatInfo r_ogl_format_info_from_tex2dformat(R_Tex2DFormat fmt);
internal R_OGL_InstanceUpload r_ogl_instance_upload(R_BatchList *batches);
internal void r_ogl_debug_message_callback(GLenum source, GLenum type, GLuint id, GLenum severity, GLsizei length, const GLchar *message, const void *userParam);

#define glUseProgramScope(...)              DeferLoop(glUseProgram(__VA_ARGS__), glUseProgram(0))
#define glBindVertexArrayScope(...)         DeferLoop(glBindVertexArray(__VA_ARGS__), glBindVertexArray(0))
#define glBindFramebufferScope(target, ...) DeferLoop(glBindFramebuffer((target), __VA_ARGS__), glBindFramebuffer((target), 0))
#define glBindTextureScope(target, ...)     DeferLoop(glBindTexture((target), __VA_ARGS__), glBindTexture((target), 0))
#define glEnableScope(...)                  DeferLoop(glEnable(__VA_ARGS__), glDisable(__VA_ARGS__))

////////////////////////////////
//~ rjf: OS-Specific Hooks

internal VoidProc *r_ogl_os_load_procedure(char *name);
internal void r_ogl_os_init(CmdLine *cmdln);
internal R_Handle r_ogl_os_window_equip(WM_Window window);
internal void r_ogl_os_window_unequip(WM_Window os, R_Handle r);
internal void r_ogl_os_select_window(WM_Window os, R_Handle r);
internal void r_ogl_os_window_swap(WM_Window os, R_Handle r);
internal B32 r_ogl_os_window_frame_ready(WM_Window os);
internal Vec2S32 r_ogl_pixel_size_from_window(WM_Window os);
internal B32 r_ogl_os_window_frame_pending(WM_Window os);

#endif // RENDER_OPENGL_H
