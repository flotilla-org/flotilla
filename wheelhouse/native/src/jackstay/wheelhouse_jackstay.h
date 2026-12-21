// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef WHEELHOUSE_JACKSTAY_H
#define WHEELHOUSE_JACKSTAY_H
#include <jackstay_handshake.h>
#include <stdbool.h>
/* Thread-safe session owner. No shell configuration lives here, and the only
   GPU objects are the ones a D3D11 source needs (Windows).
   Returned pixels are caller-owned. CPU leases stay on the worker; a D3D11
   frame for import moves to the caller, who hands it back with
   wh_js_frame_release. Built on RAD's base layer: include base_inc.h before
   this header. */
typedef struct WH_Jackstay WH_Jackstay;
/* What an address publishes. */
typedef enum {
  WH_JS_MEDIA_CPU,      /* Jackstay CPU setup (combined or separate endpoints) */
  WH_JS_MEDIA_D3D11,    /* Jackstay D3D11 setup (Windows) */
  WH_JS_MEDIA_MACOS,    /* experimental macOS native acquisition Mach service */
  WH_JS_MEDIA_PORTHOLE, /* a Porthole native capture session: attach token,
                           then the D3D11 or CPU setup the reply names */
} WH_JS_Media;
/* Addresses are Local Endpoint names (ADR 0011), optionally prefixed
   "session:" for a session-scoped endpoint ("user:", the default scope, is
   also accepted). A Porthole endpoint is always session-scoped. On POSIX an
   absolute socket path is also accepted for existing path-bound CPU
   publications. session/token identify a Porthole capture session. */
typedef struct {
  const char *media, *input;
  bool handshake; /* a combined source endpoint: the v3 track handshake */
  WH_JS_Media kind;
  const char *session, *token;
} WH_JS_Endpoint;
/* The renderer that samples frames. D3D11 frames are imported on the GUI
   thread only when the producer's adapter is this adapter and the renderer
   has a shared release fence; otherwise the worker reads them back on the
   producer's adapter and they take the CPU path. On macOS these are an
   MTLDevice and MTLSharedEventHandle. Immutable after session creation; the
   caller retains the borrowed objects until the session is destroyed.
   Zeroed: CPU path only. */
typedef struct {
  uint64_t adapter;    /* LUID, (HighPart << 32) | LowPart */
  void *device;        /* borrowed ID3D11Device* */
  void *release_fence; /* borrowed shared ID3D11Fence*, signalled after use */
} WH_JS_Gpu;
typedef enum {
  WH_JS_PATH_NONE,
  WH_JS_PATH_CPU,      /* CPU publication */
  WH_JS_PATH_IMPORT,   /* D3D11 textures imported on the renderer's device */
  WH_JS_PATH_READBACK, /* D3D11 frames read back to the CPU */
} WH_JS_Path;
typedef struct {
  bool connected, connecting, control, resetting, stopped;
  bool cleanup_confirmed;
  ft_input_config input;
  char media_status[128], input_status[128];
  /* How frames arrive and the producer's adapter, e.g. "D3D11 import on
     00000000:00009fe5 AMD Radeon(TM) Graphics". Empty before setup. */
  char path_status[256];
  WH_JS_Path path;
  uint64_t producer_adapter;
  uint64_t frame_version, input_epoch, pointer_epoch;
  uint32_t width, height;
  bool frame_pending; /* A frame remains in the mailbox after this snapshot. */
  /* What the producer reports through its affordances track, when it offers
     one (combined endpoints only). Text is copied, cut at a UTF-8 boundary to
     fit. affordance_version changes whenever any of it does. */
  bool affordances, ready, loading, can_go_back, can_go_forward;
  uint32_t navigation_capabilities; /* bits 1u << (FT_AFF_NAVIGATION_* - 1) */
  char window_title[256], page_title[256], url[2048];
  uint64_t affordance_version;
} WH_JS_State;
typedef struct {
  /* CPU frames: packed pixels in pixel_format, caller-owned (free pixels). */
  uint8_t *pixels;
  uint32_t width, height;
  uint64_t version;
  /* Producer host clock and publication cursor, preserved across CPU copies. */
  uint64_t timestamp_ns, cursor;
  /* Import frames (pixels == 0): an owned frame whose texture and readiness
     fence handles are borrowed until wh_js_frame_release. Import them, check
     wh_js_readiness_alive, queue a GPU wait for fence_value, sample, then
     signal the release fence and release with that value. Cache imports by
     (incarnation, pool_id, slot_id) and (incarnation, fence_id). */
  ft_acquired_frame *native;
  void *texture, *readiness;
  uint64_t incarnation, pool_id, fence_id, fence_value;
  uint32_t slot_id, pixel_format;
} WH_JS_Frame;
WH_Jackstay *wh_js_create(WH_JS_Endpoint endpoint, WH_JS_Gpu gpu,
                          void (*wake)(void *), void *context);
void wh_js_connect(WH_Jackstay *session, bool request_control);
void wh_js_focus(WH_Jackstay *session, bool focused);
/* How the View shows the producer: its size in logical units, the display's
   pixels per unit, whether it is shown, and whether it has focus. Sent to a
   producer that takes affordances when it changes, and after reconnecting. */
void wh_js_present(WH_Jackstay *session, uint32_t width, uint32_t height,
                   double scale, bool visible, bool focused);
/* Ask the producer to navigate: FT_AFF_NAVIGATION_BACK, _FORWARD, _RELOAD,
   _STOP, or _LOAD with url. False when it doesn't advertise that verb. The
   latest request wins if one is still waiting to be sent. */
bool wh_js_navigate(WH_Jackstay *session, uint32_t verb, const char *url);
bool wh_js_send(WH_Jackstay *session, const ft_input_event *event);
/* Take the latest pending frame once. Passing frame == 0 only reads state.
   Ownership transfers without a second CPU image copy. */
void wh_js_snapshot(WH_Jackstay *session, WH_JS_State *state,
                    WH_JS_Frame *frame, uint64_t after);
/* Return an import frame. release_value names the caller's release fence
   value signalled after every GPU use of it; 0 means no GPU work used it. */
void wh_js_frame_release(WH_Jackstay *session, WH_JS_Frame *frame,
                         uint64_t release_value);
/* False when the frame's readiness fence was abandoned: its producer died
   and the copy may never have run. Discard such a frame. */
bool wh_js_readiness_alive(void *readiness_fence);
/* The caller could not import this producer's frames: reconnect and read
   them back instead. */
void wh_js_refuse_import(WH_Jackstay *session, const char *reason);
void wh_js_stop(WH_Jackstay *session);
/* Only succeeds after both workers finish; never blocks a GUI thread. */
bool wh_js_destroy(WH_Jackstay **session);
#endif
