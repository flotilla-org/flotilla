// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Experimental native macOS media loop for the consumer session. The Mach
// service is explicitly supplied by the launch profile; the session opens
// the optional control link itself.
#pragma push_macro("internal")
#pragma push_macro("global")
#pragma push_macro("FileInfo")
#undef internal
#undef global
#define FileInfo MACOS_SDK_FileInfo
#import <Metal/Metal.h>
#undef FileInfo
#pragma pop_macro("FileInfo")
#pragma pop_macro("global")
#pragma pop_macro("internal")
#if defined(nil)
#undef nil
#endif

static uint64_t wh_js_macos_readiness(void *event) {
  return ((id<MTLSharedEvent>)event).signaledValue;
}

static ft_status wh_js_macos_run(WH_JS_Run *run, ft_local_connection **link,
                                 WH_JS_Gpu gpu, const char *service,
                                 const char *token) {
  if (*link)
    return FT_STATUS_UNSUPPORTED;
  ft_macos_acquisition_connection *connection = 0;
  ft_acquisition_consumer *consumer = 0;
  ft_acquisition_release_timeline *timeline = 0;
  ft_acquisition_cancellation *cancel = 0;
  ft_status result = gpu.device && gpu.release_fence ? FT_STATUS_OK
                                                     : FT_STATUS_UNSUPPORTED;
  if (result == FT_STATUS_OK)
    result = ft_acquisition_macos_connect(service, token && token[0] ? token : 0,
                                          3, &connection, &consumer);
  if (result == FT_STATUS_OK)
    result = ft_acquisition_macos_register_release(
        connection, consumer, gpu.release_fence, &timeline);
  if (result == FT_STATUS_OK)
    result = ft_acquisition_cancellation_create(&cancel);
  if (timeline)
    wh_js_run_timeline(run, &timeline);
  wh_js_run_setup(run, result, WH_JS_PATH_IMPORT, 0,
                  result == FT_STATUS_OK ? "Metal IOSurface import" : 0);
  uint64_t cursor = 0, readiness_id = 0;
  id<MTLSharedEvent> readiness_event = 0;
  while (result == FT_STATUS_OK) {
    if (wh_js_run_stopping(run, true))
      break;
    wh_js_run_tick(run);
    ft_acquisition_events observed = {0};
    result = ft_acquisition_snapshot(consumer, &observed);
    if (result != FT_STATUS_OK || observed.closed)
      break;
    ft_acquired_frame *frame = 0;
    ft_acquisition_range range = {0};
    ft_status status = ft_acquisition_acquire(consumer, FT_ACQUIRE_LATEST,
                                              cursor, &frame, &range);
    if (status == FT_STATUS_OK) {
      ft_acquired_frame_descriptor d = {0};
      void *surface = 0, *readiness = 0;
      result = ft_acquired_frame_describe(frame, &d);
      if (result == FT_STATUS_OK)
        result = ft_acquired_frame_macos_resources(frame, &surface, &readiness);
      if (result == FT_STATUS_OK &&
          (!d.width || !d.height || d.width > 16384 || d.height > 16384))
        result = FT_STATUS_ERROR;
      if (result == FT_STATUS_OK &&
          (!readiness_event || readiness_id != d.fence_id)) {
        [readiness_event release];
        readiness_event = [(id<MTLDevice>)gpu.device
            newSharedEventWithHandle:(MTLSharedEventHandle *)readiness];
        readiness_id = d.fence_id;
        if (!readiness_event)
          result = FT_STATUS_ERROR;
      }
      // Do not submit an unbounded GPU wait on a producer that can die before
      // signalling. Admit only completed copies; the UI still encodes the
      // descriptor's GPU wait before sampling. Bounded/cancellable on this
      // worker.
      if (result == FT_STATUS_OK) {
        ft_status ready =
            wh_js_run_wait_ready(run, wh_js_macos_readiness, readiness_event,
                                 d.fence_value, 1000000);
        if (ready == FT_STATUS_TIMEOUT) {
          // This lease was never submitted to the GPU. Skip just this frame,
          // advancing the cursor so a slow copy cannot force reconnection or
          // repeatedly block input/affordances on the same publication.
          cursor = d.cursor;
          ft_acquired_frame_release(&frame);
          continue;
        }
        result = ready;
      }
      if (result == FT_STATUS_OK) {
        // Presentation can close during the readiness wait. Drain the
        // control track before the mailbox makes its final admission check.
        wh_js_run_tick(run);
        cursor = d.cursor;
        wh_js_run_post_frame(run, &frame, &d, surface, readiness);
      }
      if (frame)
        ft_acquired_frame_release(&frame);
      continue;
    }
    if (status == FT_STATUS_RECONFIGURATION) {
      result = ft_acquisition_relinquish_configuration(consumer);
      if (result == FT_STATUS_OK) {
        status =
            ft_acquisition_macos_install_configuration(connection, consumer);
        if (status != FT_STATUS_OK && status != FT_STATUS_EMPTY &&
            status != FT_STATUS_STALE)
          result = status;
      }
    } else if (status == FT_STATUS_CLOSED) {
      result = status;
      break;
    } else if (status != FT_STATUS_EMPTY && status != FT_STATUS_MISS &&
               status != FT_STATUS_GAP && status != FT_STATUS_HOLDING_LIMIT) {
      result = status;
      break;
    }
    if (result == FT_STATUS_OK) {
      ft_acquisition_events after = {0};
      status = ft_acquisition_wait(consumer, &observed, FT_WAIT_ALL, cancel,
                                   16000000, &after);
      if (status != FT_STATUS_OK && status != FT_STATUS_TIMEOUT)
        result = status;
    }
  }
  [readiness_event release];
  ft_acquisition_consumer_destroy(&consumer);
  ft_acquisition_macos_connection_destroy(&connection);
  ft_acquisition_cancellation_destroy(&cancel);
  return result;
}
