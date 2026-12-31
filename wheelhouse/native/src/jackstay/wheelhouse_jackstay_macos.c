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

static js_status wh_js_macos_run(WH_JS_Run *run, js_local_connection **link,
                                 WH_JS_Gpu gpu, const char *service,
                                 const char *token) {
  if (*link)
    return JS_STATUS_UNSUPPORTED;
  js_macos_acquisition_connection *connection = 0;
  js_acquisition_consumer *consumer = 0;
  js_acquisition_release_timeline *timeline = 0;
  js_acquisition_cancellation *cancel = 0;
  js_status result = gpu.device && gpu.release_fence ? JS_STATUS_OK
                                                     : JS_STATUS_UNSUPPORTED;
  if (result == JS_STATUS_OK)
    result = js_acquisition_macos_connect(service, token && token[0] ? token : 0,
                                          3, &connection, &consumer);
  if (result == JS_STATUS_OK)
    result = js_acquisition_macos_register_release(
        connection, consumer, gpu.release_fence, &timeline);
  if (result == JS_STATUS_OK)
    result = js_acquisition_cancellation_create(&cancel);
  if (timeline)
    wh_js_run_timeline(run, &timeline);
  wh_js_run_setup(run, result, WH_JS_PATH_IMPORT, 0,
                  result == JS_STATUS_OK ? "Metal IOSurface import" : 0);
  uint64_t cursor = 0, readiness_id = 0;
  id<MTLSharedEvent> readiness_event = 0;
  while (result == JS_STATUS_OK) {
    if (wh_js_run_stopping(run, true))
      break;
    wh_js_run_tick(run);
    js_acquisition_events observed = {0};
    result = js_acquisition_snapshot(consumer, &observed);
    if (result != JS_STATUS_OK || observed.closed)
      break;
    js_acquired_frame *frame = 0;
    js_acquisition_range range = {0};
    js_status status = js_acquisition_acquire(consumer, JS_ACQUIRE_LATEST,
                                              cursor, &frame, &range);
    if (status == JS_STATUS_OK) {
      js_acquired_frame_descriptor d = {0};
      void *surface = 0, *readiness = 0;
      result = js_acquired_frame_describe(frame, &d);
      if (result == JS_STATUS_OK)
        result = js_acquired_frame_macos_resources(frame, &surface, &readiness);
      if (result == JS_STATUS_OK &&
          (!d.width || !d.height || d.width > 16384 || d.height > 16384))
        result = JS_STATUS_ERROR;
      if (result == JS_STATUS_OK &&
          (!readiness_event || readiness_id != d.fence_id)) {
        [readiness_event release];
        readiness_event = [(id<MTLDevice>)gpu.device
            newSharedEventWithHandle:(MTLSharedEventHandle *)readiness];
        readiness_id = d.fence_id;
        if (!readiness_event)
          result = JS_STATUS_ERROR;
      }
      // Do not submit an unbounded GPU wait on a producer that can die before
      // signalling. Admit only completed copies; the UI still encodes the
      // descriptor's GPU wait before sampling. Bounded/cancellable on this
      // worker.
      if (result == JS_STATUS_OK) {
        js_status ready =
            wh_js_run_wait_ready(run, wh_js_macos_readiness, readiness_event,
                                 d.fence_value, 1000000);
        if (ready == JS_STATUS_TIMEOUT) {
          // This lease was never submitted to the GPU. Skip just this frame,
          // advancing the cursor so a slow copy cannot force reconnection or
          // repeatedly block input/affordances on the same publication.
          cursor = d.cursor;
          js_acquired_frame_release(&frame);
          continue;
        }
        result = ready;
      }
      if (result == JS_STATUS_OK) {
        // Presentation can close during the readiness wait. Drain the
        // control track before the mailbox makes its final admission check.
        wh_js_run_tick(run);
        cursor = d.cursor;
        wh_js_run_post_frame(run, &frame, &d, surface, readiness);
      }
      if (frame)
        js_acquired_frame_release(&frame);
      continue;
    }
    if (status == JS_STATUS_RECONFIGURATION) {
      result = js_acquisition_relinquish_configuration(consumer);
      if (result == JS_STATUS_OK) {
        status =
            js_acquisition_macos_install_configuration(connection, consumer);
        if (status != JS_STATUS_OK && status != JS_STATUS_EMPTY &&
            status != JS_STATUS_STALE)
          result = status;
      }
    } else if (status == JS_STATUS_CLOSED) {
      result = status;
      break;
    } else if (status != JS_STATUS_EMPTY && status != JS_STATUS_MISS &&
               status != JS_STATUS_GAP && status != JS_STATUS_HOLDING_LIMIT) {
      result = status;
      break;
    }
    if (result == JS_STATUS_OK) {
      js_acquisition_events after = {0};
      status = js_acquisition_wait(consumer, &observed, JS_WAIT_ALL, cancel,
                                   16000000, &after);
      if (status != JS_STATUS_OK && status != JS_STATUS_TIMEOUT)
        result = status;
    }
  }
  [readiness_event release];
  js_acquisition_consumer_destroy(&consumer);
  js_acquisition_macos_connection_destroy(&connection);
  js_acquisition_cancellation_destroy(&cancel);
  return result;
}
