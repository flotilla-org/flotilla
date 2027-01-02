// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// A launcher's picture for the background, on a Mac. See docs/design/ambient.md.
#if OS_MAC && defined(WHEELHOUSE_JACKSTAY)
#include <dispatch/dispatch.h>
#include <sys/socket.h>
#include <fcntl.h>
typedef struct UIShell_AmbientSource UIShell_AmbientSource;
struct UIShell_AmbientSource
{
  char endpoint[128];
  UIShell_JackstayMedia media;
  B32 native;
  B32 stopping;
};
typedef struct UIShell_Ambient UIShell_Ambient;
struct UIShell_Ambient
{
  B32 configured;
  UIShell_AmbientSource live, spare;
  int owner;
  dispatch_source_t owner_read;
  B32 owner_paused;
  U8 serial, accepted;
  char prefix[64];
  char *metal_ids, *metal_token;
};

global UIShell_Ambient uishell_ambient;

// Consume the launcher grant before mac_state caches the child environment.
// A restored workspace can start connectors without ever drawing Welcome.
internal B32
uishell_ambient_capture(void)
{
  UIShell_Ambient *a = &uishell_ambient;
  char *mode = getenv("WHEELHOUSE_AMBIENT");
  char *value = getenv("WH_AMBIENT_OWNER_FD");
  char *ids = getenv("WH_AMBIENT_METAL_IDS");
  char *token = getenv("WH_AMBIENT_METAL_TOKEN");
  if(!mode && !value && !ids && !token) { return 1; }
  uishell_background.launch_override = 1;
  if(mode && !value) { uishell_background_select(&uishell_background, str8_cstring(mode)); }
  if(value)
  {
    char *prefix = mode && !strncmp(mode,"lease2:",7) ? mode+7 : 0;
    char *end = 0;
    long fd = strtol(value, &end, 10);
    int one = 1, kind = 0;
    socklen_t len = sizeof(kind);
    if(!*end && fd >= 3 && fd <= INT_MAX &&
       !getsockopt((int)fd,SOL_SOCKET,SO_TYPE,&kind,&len) && kind == SOCK_STREAM)
    {
      if(!prefix || !*prefix || strlen(prefix) > 56 ||
         strspn(prefix,"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_-") != strlen(prefix) ||
         fcntl((int)fd,F_SETFD,FD_CLOEXEC) < 0 ||
         setsockopt((int)fd,SOL_SOCKET,SO_NOSIGPIPE,&one,sizeof(one)))
      {
        close((int)fd);
      }
      else
      {
        MemoryCopy(a->prefix,prefix,strlen(prefix)+1);
        a->owner = (int)fd;
        if(ids && !(a->metal_ids = strndup(ids,strlen(ids)))) { return 0; }
        if(token && !(a->metal_token = strndup(token,strlen(token)))) { return 0; }
        uishell_background.enabled = 1;
      }
    }
  }
  return !unsetenv("WHEELHOUSE_AMBIENT") && !unsetenv("WH_AMBIENT_OWNER_FD") &&
         !unsetenv("WH_AMBIENT_METAL_IDS") &&
         !unsetenv("WH_AMBIENT_METAL_TOKEN");
}

internal void
uishell_ambient_configure(UIShell_Ambient *a)
{
  a->configured = 1;
  if(!a->owner) { return; }
  int fd = a->owner;
  // A silent or dead publisher cannot wake the UI for its own replacement.
  a->owner_read = dispatch_source_create(DISPATCH_SOURCE_TYPE_READ,fd,0,dispatch_get_main_queue());
  if(a->owner_read)
  {
    dispatch_source_set_event_handler(a->owner_read, ^{
      if(a->owner_read && !a->owner_paused)
      {
        // Readiness is level-triggered. A hidden window or busy spare
        // can defer consumption for many frames.
        dispatch_suspend(a->owner_read);
        a->owner_paused = 1;
        wm_send_wakeup_event();
      }
    });
    dispatch_source_set_cancel_handler(a->owner_read, ^{ close(fd); });
    dispatch_resume(a->owner_read);
  }
}

internal void
uishell_ambient_stop(UIShell_AmbientSource *a)
{
  if(!a->media.session) { uishell_jackstay_release_gpu(&a->media); }
  else if(!a->stopping)
  {
    wh_js_present(a->media.session, 640, 360, 1, false, false);
    uishell_jackstay_drop_frames(&a->media);
    wh_js_stop(a->media.session);
    a->stopping = 1;
  }

  a->media.version = 0;
}

internal U8
uishell_ambient_receive(UIShell_AmbientSource *a, U64 now)
{
  if(a->stopping) { return 0; }
  if(!a->media.session)
  {
    WH_JS_Endpoint ep = {a->endpoint, "", true, WH_JS_MEDIA_AMBIENT_LEASED, 0, 0};
    WH_JS_Gpu gpu = {0};
    if(a->native)
    {
      ep.kind = WH_JS_MEDIA_AMBIENT_METAL;
      ep.input = a->endpoint;
      ep.token = uishell_ambient.metal_token;
      if(!ep.token || !ep.token[0]) { return 'D'; }
      gpu = uishell_jackstay_gpu(&a->media);
      if(!gpu.device || !gpu.release_fence)
      {
        uishell_ambient_stop(a);
        return 'D';
      }
    }
    a->media.session = wh_js_create(ep, gpu, uishell_jackstay_wake, 0);
    if(!a->media.session) { uishell_ambient_stop(a); return 'D'; }
    wh_js_connect(a->media.session, false);
    wh_js_present(a->media.session, 640, 360, 1, true, false);
  }
  WH_JS_State state = {0};
  WH_JS_Frame frame = {0};
  U64 remaining = wh_js_snapshot_remaining_us(a->media.session, &state, &frame, a->media.version);
  if(frame.native || frame.pixels)
  {
    if(frame.version && frame.width && frame.height &&
       frame.width <= 640 && frame.height <= 360)
    {
      if(!uishell_jackstay_take_frame(&a->media, &frame))
      {
        uishell_ambient_stop(a);
        return 'D';
      }
    }
    else
    {
      if(frame.native) { wh_js_frame_release(a->media.session,&frame,0); }
      else { wh_js_pixels_free(frame.pixels); }
      uishell_ambient_stop(a);
      return 'D';
    }
  }
  if(state.stopped || !remaining)
  {
    uishell_ambient_stop(a);
    return state.stopped ? 'D' : 'T';
  }
  rd_request_frame_at(now + remaining);
  return 0;
}

internal B32
uishell_ambient_reap(UIShell_AmbientSource *source)
{
  if(!source->stopping) { return 0; }
  if(!wh_js_destroy(&source->media.session)) { return 1; }
  uishell_jackstay_release_gpu(&source->media);
  MemoryZeroStruct(&source->media);
  source->stopping = 0;
  rd_request_frame();
  return 0;
}

internal void
uishell_ambient_revoke(UIShell_Ambient *a)
{
  if(a->owner_read)
  {
    dispatch_source_cancel(a->owner_read);
    if(a->owner_paused) { dispatch_resume(a->owner_read); }
    dispatch_release(a->owner_read);
    a->owner_read = 0;
    a->owner_paused = 0;
  }
  else if(a->owner) { close(a->owner); }
  a->owner = 0;
  if(a->metal_token)
  {
    for(volatile char *p = a->metal_token; *p; ++p) { *p = 0; }
    free(a->metal_token);
    a->metal_token = 0;
  }
  free(a->metal_ids);
  a->metal_ids = 0;
  a->live.endpoint[0] = a->spare.endpoint[0] = 0;
  uishell_ambient_stop(&a->live);
  uishell_ambient_stop(&a->spare);
}

internal void
uishell_ambient_report(UIShell_Ambient *a, U8 kind, U8 generation)
{
  U8 event[2] = {kind, generation};
  if(send(a->owner, event, sizeof(event), MSG_DONTWAIT) != (ssize_t)sizeof(event))
  {
    uishell_ambient_revoke(a);
  }
}

internal void
uishell_ambient_offer(UIShell_Ambient *a, U64 now)
{
  UIShell_AmbientSource *next = &a->spare;
  U8 id = 0;
  B32 busy = next->endpoint[0] || next->stopping;
  ssize_t n = recv(a->owner, &id, 1, MSG_DONTWAIT | (busy ? MSG_PEEK : 0));
  if(n == 0 || (n < 0 && errno != EAGAIN && errno != EINTR) ||
     (n > 0 && (!id || id <= a->serial)))
  {
    uishell_ambient_revoke(a);
    return;
  }
  // Re-arm after a consumed offer or an empty read (a previous tick
  // may already have consumed the byte). Never re-arm on a peek.
  if(a->owner_paused && (!busy || n < 0))
  {
    a->owner_paused = 0;
    dispatch_resume(a->owner_read);
  }
  if(n > 0 && !busy)
  {
    a->serial = id;
    snprintf(next->endpoint, sizeof(next->endpoint), "%s-%u", a->prefix, (unsigned)id);
    // Explicit local experiment. Generation routing remains with the owner.
    const char *ids = a->metal_ids;
    char match[8];
    snprintf(match,sizeof(match),",%u,",(unsigned)id);
    next->native = ids && strstr(ids,match) != 0;
  }
  if(!next->endpoint[0]) { return; }
  uishell_ambient_receive(next, now);
  if(!next->media.version && next->media.session && !next->stopping) { return; }

  // One outstanding offer. The owner keeps both processes until we can draw
  // the new texture. A failed candidate never modifies the current receiver.
  U8 reply = next->media.version ? a->serial : 0;
  if(reply)
  {
    UIShell_AmbientSource old = a->live;
    a->accepted = reply;
    a->live = *next;
    *next = old;
  }
  uishell_ambient_stop(next);
  next->endpoint[0] = 0;
  uishell_ambient_report(a, reply ? 'A' : 'R', a->serial);
}

// Whether the picture is another than it was.
internal B32
uishell_ambient_poll(U64 now)
{
  UIShell_Ambient *a = &uishell_ambient;
  if(!a->configured) { uishell_ambient_configure(a); }
  U64 prior = a->live.media.version;
  WH_Jackstay *peer = a->live.media.session;
  if(a->live.endpoint[0])
  {
    U8 loss = uishell_ambient_receive(&a->live, now);
    if(loss && a->owner)
    {
      // One terminal event per accepted generation. A late publisher
      // must not resurrect its slot while the owner decides what to do.
      a->live.endpoint[0] = 0;
      uishell_ambient_report(a, loss, a->accepted);
    }
  }
  else if(a->live.media.session) { uishell_ambient_stop(&a->live); }
  if(a->owner) { uishell_ambient_offer(a, now); }
  // Producer versions are local and can repeat on handover.
  return peer != a->live.media.session || prior != a->live.media.version;
}

// Zero without one.
internal R_Handle
uishell_ambient_picture(void)
{
  UIShell_Ambient *a = &uishell_ambient;
  return a->live.media.version ? a->live.media.texture : r_handle_zero();
}

internal void
uishell_ambient_hide(B32 quit)
{
  UIShell_Ambient *a = &uishell_ambient;
  uishell_ambient_stop(&a->live);
  uishell_ambient_stop(&a->spare);
  if(quit && a->owner) { uishell_ambient_revoke(a); }
  if(a->owner && a->spare.endpoint[0])
  {
    a->spare.endpoint[0] = 0;
    uishell_ambient_report(a, 'R', a->serial);
  }
}

// Whether a session is still ending.
internal B32
uishell_ambient_reap_pending(void)
{
  B32 pending = uishell_ambient_reap(&uishell_ambient.live);
  pending |= uishell_ambient_reap(&uishell_ambient.spare);
  return pending;
}
#else
internal B32 uishell_ambient_poll(U64 now) { (void)now; return 0; }
internal R_Handle uishell_ambient_picture(void) { return r_handle_zero(); }
internal void uishell_ambient_hide(B32 quit) { (void)quit; }
internal B32 uishell_ambient_reap_pending(void) { return 0; }
#endif
