#include "jackstay_affordances.h"
#include "jackstay.h"
#include "jackstay_handshake.h"
#include <string.h>

/* Layouts pinned to the same sizes as the Rust definitions (handshake_ffi.rs). */
_Static_assert(sizeof(js_cpu_grant_descriptor) == 120 && sizeof(js_cpu_configuration_descriptor) == 88,
               "CPU descriptor layout");
_Static_assert(sizeof(js_video_form) == 24 && sizeof(js_video_descriptor) == 8 + 8 * 24, "video layout");
_Static_assert(sizeof(js_track_selection) == 24 && sizeof(js_track_admission) == 16 &&
               sizeof(js_track_offer) == 32 + 3 * sizeof(void *) + sizeof(size_t) + sizeof(js_video_descriptor) &&
               sizeof(js_track_notice) == 8 + sizeof(js_track_offer), "track layout");
_Static_assert(sizeof(js_audio_format) == 8 && sizeof(js_audio_descriptor) == 16 &&
               sizeof(js_audio_block) == 48 + sizeof(void *) + sizeof(size_t), "audio layout");

/* Run by acquisition_ffi.rs through this actual C translation unit. The test
 * producer wraps history and destroys its consumer between take and finish. */
js_status jackstay_c_acquisition_take(js_acquisition_consumer *consumer,
                                      js_acquired_frame **out) {
  if (js_abi_version() != JS_ABI_VERSION) return JS_STATUS_ERROR;
  js_acquisition_range range = {0};
  return js_acquisition_acquire(consumer, JS_ACQUIRE_LATEST, 0, out, &range);
}

int jackstay_c_acquisition_finish(js_acquired_frame **frame) {
  js_acquired_frame_descriptor descriptor = {0};
  const uint8_t *bytes = NULL;
  size_t len = 0;
  if (js_acquired_frame_describe(*frame, &descriptor) != JS_STATUS_OK ||
      js_acquired_frame_bytes(*frame, &bytes, &len) != JS_STATUS_OK) return 1;
  int failed = descriptor.sequence != 7 || descriptor.timestamp_ns != 42 ||
      descriptor.cursor != 1 || descriptor.width != 1 || descriptor.height != 1 ||
      descriptor.stride != 4 || descriptor.flags != 0x1234 ||
      len != 4 || bytes == NULL || memcmp(bytes, "abcd", 4) != 0;
#if defined(__APPLE__)
  void *surface = &descriptor;
  void *readiness = &descriptor;
  if (js_acquired_frame_macos_resources(*frame, &surface, &readiness) != JS_STATUS_UNSUPPORTED ||
      surface != NULL || readiness != NULL) failed = 1;
#endif
#if defined(_WIN32) && defined(JACKSTAY_BACKEND_WINDOWS)
  void *texture = &descriptor;
  void *ready = &descriptor;
  if (js_acquired_frame_d3d11_resources(*frame, &texture, &ready) != JS_STATUS_UNSUPPORTED ||
      texture != NULL || ready != NULL) failed = 1;
#endif
  if (js_acquired_frame_release(frame) != JS_STATUS_OK || *frame != NULL) return 1;
  return failed;
}

/* ABI 0.9 Local Endpoint setup, declared on every platform. */
int jackstay_c_local_endpoint_smoke(void) {
  js_local_endpoint endpoint = {JS_ENDPOINT_SCOPE_SESSION, JS_ENDPOINT_TRANSPORT_LOCAL_STREAM, "smoke"};
  js_peer_identity peer = {0};
  js_os_object none = JS_OS_OBJECT_NONE;
  js_status (*listen_fn)(const js_local_endpoint *, js_local_listener **) = js_local_listener_create;
  js_status (*accept_fn)(const js_local_listener *, js_local_connection **) = js_local_listener_accept;
  js_status (*connect_fn)(const js_local_endpoint *, js_local_connection **) = js_local_connect;
  js_status (*peer_fn)(const js_local_connection *, js_peer_identity *) = js_local_connection_peer;
  js_status (*alive_fn)(const js_local_connection *) = js_local_connection_alive;
  js_status (*write_fn)(js_local_connection *, const uint8_t *, size_t, uint32_t) = js_local_connection_write;
  js_status (*read_until_fn)(js_local_connection *, uint8_t, uint8_t *, size_t, size_t *, uint32_t) =
      js_local_connection_read_until;
  js_status (*serve_fn)(js_cpu_producer *, js_local_connection **, js_cpu_setup_server **) =
      js_cpu_producer_serve_local;
  js_status (*create_fn)(js_local_connection **, js_cpu_acquisition_connection **) =
      js_acquisition_cpu_connection_create_local;
  js_status (*setup_alive_fn)(const js_cpu_acquisition_connection *) = js_acquisition_cpu_connection_alive;
  js_status (*handshake_accept_fn)(js_local_connection **, const char *, uint32_t, const js_track_offer *, size_t,
                                   js_playback *const *, size_t, js_input_target *, js_track_admission *,
                                   size_t *, js_input_server **, js_affordances_producer **,
                                   js_track_notices **) = js_handshake_accept_local;
  js_status (*handshake_connect_fn)(js_local_connection **, js_handshake_offer **) = js_handshake_connect_local;
  js_status (*handshake_describe_fn)(const js_handshake_offer *, const char **, uint32_t *,
                                     const js_track_offer **, size_t *) = js_handshake_offer_describe;
  js_status (*handshake_select_fn)(js_handshake_offer **, const js_track_selection *, size_t, uint32_t,
                                   js_track_admission *, js_local_connection **, js_input_client **,
                                   js_status *, js_affordances_host **, js_playback_ring **,
                                   js_playback_doorbell **, js_tracks **) = js_handshake_select;
  void (*handshake_destroy_fn)(js_handshake_offer **) = js_handshake_offer_destroy;
  js_status (*input_serve_fn)(js_input_target *, js_local_connection **, js_input_server **) =
      js_input_target_serve_local;
  js_status (*input_connect_fn)(js_local_connection **, uint32_t, js_input_client **) =
      js_input_client_connect_local;
  js_status (*import_fn)(const js_cpu_grant_descriptor *, js_os_object[6], js_acquisition_consumer **) =
      js_acquisition_import_cpu;
  js_status (*install_fn)(js_acquisition_consumer *, const js_cpu_configuration_descriptor *, js_os_object[2]) =
      js_acquisition_install_cpu_configuration;
  char rendered[512];
  if (js_local_endpoint_render(&endpoint, rendered, sizeof rendered) != JS_STATUS_OK) return -1;
  return (int)(sizeof peer + (none == JS_OS_OBJECT_NONE) + (listen_fn != NULL) + (accept_fn != NULL) +
               (connect_fn != NULL) + (peer_fn != NULL) + (alive_fn != NULL) + (write_fn != NULL) +
               (read_until_fn != NULL) + (serve_fn != NULL) +
               (create_fn != NULL) + (setup_alive_fn != NULL) + (handshake_accept_fn != NULL) +
               (handshake_connect_fn != NULL) + (handshake_describe_fn != NULL) + (handshake_select_fn != NULL) +
               (handshake_destroy_fn != NULL) + (input_serve_fn != NULL) + (input_connect_fn != NULL) +
               (import_fn != NULL) + (install_fn != NULL) + JS_STATUS_ADDRESS_IN_USE + JS_STATUS_UNTRUSTED_PEER);
}

#if defined(_WIN32)
/* ABI 0.10 D3D11 consumer declarations. The build defines
 * JACKSTAY_BACKEND_WINDOWS when the library has backend-windows, so the entry
 * points are referenced only where they link. */
int jackstay_c_d3d11_smoke(void) {
  js_d3d11_adapter adapter = {0};
  int total = (int)(sizeof adapter + JS_D3D11_ADAPTER_DESCRIPTION_LEN + JS_STATUS_ADAPTER_MISMATCH +
                    JS_NATIVE_HANDLE_D3D11_TEXTURE + JS_NATIVE_SYNC_D3D11_FENCE);
#if defined(JACKSTAY_BACKEND_WINDOWS)
  js_status (*create_fn)(js_local_connection **, js_d3d11_acquisition_connection **) =
      js_acquisition_d3d11_connection_create_local;
  js_status (*alive_fn)(const js_d3d11_acquisition_connection *) = js_acquisition_d3d11_connection_alive;
  void (*cancel_fn)(const js_d3d11_acquisition_connection *) = js_acquisition_d3d11_connection_cancel;
  js_status (*describe_fn)(const js_d3d11_acquisition_connection *, js_d3d11_adapter *) =
      js_acquisition_d3d11_describe;
  js_status (*attach_fn)(const js_d3d11_acquisition_connection *, void *, uint32_t, js_acquisition_consumer **) =
      js_acquisition_d3d11_attach;
  js_status (*install_fn)(const js_d3d11_acquisition_connection *, js_acquisition_consumer *) =
      js_acquisition_d3d11_install_configuration;
  js_status (*register_fn)(const js_d3d11_acquisition_connection *, const js_acquisition_consumer *, void *,
                           js_acquisition_release_timeline **) = js_acquisition_d3d11_register_release;
  void (*destroy_fn)(js_d3d11_acquisition_connection **) = js_acquisition_d3d11_connection_destroy;
  js_status (*resources_fn)(const js_acquired_frame *, void **, void **) = js_acquired_frame_d3d11_resources;
  js_status (*fence_fn)(void *) = js_d3d11_fence_alive;
  total += (create_fn != NULL) + (alive_fn != NULL) + (cancel_fn != NULL) + (describe_fn != NULL) +
           (attach_fn != NULL) + (install_fn != NULL) + (register_fn != NULL) + (destroy_fn != NULL) +
           (resources_fn != NULL) + (fence_fn != NULL);
#endif
  return total;
}
#endif

#if !defined(_WIN32)
/* The native attach ABI has no Windows implementation yet (#28). */
int porthole_capture_transfer_c_abi_header_smoke(void) {
  js_native_attach_descriptor descriptor = {
      .struct_size = sizeof(js_native_attach_descriptor),
      .transport_kind = JS_NATIVE_ATTACH_TRANSPORT_UNIX_SOCKET,
      .requested_consumer_id = 0,
      .endpoint = "unused",
      .bearer_token = NULL,
      .flags = 0,
  };
  js_native_grant grant = {
      .struct_size = sizeof(js_native_grant),
  };
  js_native_pool pool = {
      .struct_size = sizeof(js_native_pool),
  };
  js_native_frame frame = {
      .struct_size = sizeof(js_native_frame),
  };
  js_native_release release = {
      .struct_size = sizeof(js_native_release),
      .release_kind = JS_NATIVE_RELEASE_NOW,
  };
  js_native_sync sync = {
      .struct_size = sizeof(js_native_sync),
      .sync_kind = JS_NATIVE_SYNC_DRM_SYNCOBJ_TIMELINE,
  };
  js_native_event event = {
      .struct_size = sizeof(js_native_event),
  };

  js_status (*connect_fn)(const js_native_attach_descriptor *, js_native_attach **) =
      js_native_attach_connect;
  js_status (*grant_fn)(const js_native_attach *, js_native_grant *) =
      js_native_attach_grant;
  js_status (*wait_fn)(js_native_attach *, uint64_t, uint64_t, uint64_t *) =
      js_native_wait_frame;
  js_status (*acquire_fn)(js_native_attach *, uint64_t, js_native_frame *) =
      js_native_acquire_latest;
  js_status (*register_release_sync_fn)(js_native_attach *, const js_native_sync *, uint64_t *) =
      js_native_register_release_sync;
  js_status (*release_fn)(js_native_attach *, const js_native_release *) =
      js_native_release_frame;
  js_status (*poll_fn)(js_native_attach *, js_native_event *) =
      js_native_poll_event;
  js_status (*get_pool_fn)(js_native_attach *, uint64_t, js_native_pool *) =
      js_native_get_pool;
  void (*destroy_fn)(js_native_attach *) = js_native_attach_destroy;

  return (int)(descriptor.struct_size + grant.struct_size + pool.struct_size +
               frame.struct_size + release.struct_size + sync.struct_size +
               event.struct_size + JS_NATIVE_HANDLE_DMABUF +
               JS_NATIVE_SYNC_DRM_SYNCOBJ_TIMELINE + (connect_fn != NULL) +
               (grant_fn != NULL) + (wait_fn != NULL) + (acquire_fn != NULL) +
               (register_release_sync_fn != NULL) + (release_fn != NULL) +
               (poll_fn != NULL) + (get_pool_fn != NULL) +
               (destroy_fn != NULL));
}
#endif

/* C/Rust layout parity: sizes, alignments and every field offset. */
size_t jackstay_c_affordances_layout(uint32_t index) {
  switch (index) {
    case 0: return sizeof(js_aff_string);
    case 1: return _Alignof(js_aff_string);
    case 2: return offsetof(js_aff_string, data);
    case 3: return offsetof(js_aff_string, len);
    case 4: return sizeof(js_aff_optional_string);
    case 5: return _Alignof(js_aff_optional_string);
    case 6: return offsetof(js_aff_optional_string, present);
    case 7: return offsetof(js_aff_optional_string, value);
    case 8: return sizeof(js_aff_optional_number);
    case 9: return _Alignof(js_aff_optional_number);
    case 10: return offsetof(js_aff_optional_number, present);
    case 11: return offsetof(js_aff_optional_number, value);
    case 12: return sizeof(js_aff_size);
    case 13: return _Alignof(js_aff_size);
    case 14: return offsetof(js_aff_size, present);
    case 15: return offsetof(js_aff_size, width);
    case 16: return offsetof(js_aff_size, height);
    case 17: return sizeof(js_aff_artwork);
    case 18: return _Alignof(js_aff_artwork);
    case 19: return offsetof(js_aff_artwork, kind);
    case 20: return offsetof(js_aff_artwork, value);
    case 21: return sizeof(js_aff_media);
    case 22: return _Alignof(js_aff_media);
    case 23: return offsetof(js_aff_media, status);
    case 24: return offsetof(js_aff_media, position);
    case 25: return offsetof(js_aff_media, rate);
    case 26: return offsetof(js_aff_media, duration);
    case 27: return offsetof(js_aff_media, title);
    case 28: return offsetof(js_aff_media, artwork);
    case 29: return offsetof(js_aff_media, capabilities);
    case 30: return sizeof(js_aff_navigation);
    case 31: return _Alignof(js_aff_navigation);
    case 32: return offsetof(js_aff_navigation, url);
    case 33: return offsetof(js_aff_navigation, title);
    case 34: return offsetof(js_aff_navigation, can_go_back);
    case 35: return offsetof(js_aff_navigation, can_go_forward);
    case 36: return offsetof(js_aff_navigation, loading);
    case 37: return offsetof(js_aff_navigation, capabilities);
    case 38: return sizeof(js_aff_axis);
    case 39: return _Alignof(js_aff_axis);
    case 40: return offsetof(js_aff_axis, scrollable);
    case 41: return offsetof(js_aff_axis, content_length);
    case 42: return offsetof(js_aff_axis, viewport_length);
    case 43: return offsetof(js_aff_axis, position);
    case 44: return sizeof(js_aff_scroll);
    case 45: return _Alignof(js_aff_scroll);
    case 46: return offsetof(js_aff_scroll, x);
    case 47: return offsetof(js_aff_scroll, y);
    case 48: return offsetof(js_aff_scroll, capabilities);
    case 49: return sizeof(js_aff_window);
    case 50: return _Alignof(js_aff_window);
    case 51: return offsetof(js_aff_window, title);
    case 52: return offsetof(js_aff_window, requested_size);
    case 53: return offsetof(js_aff_window, ready);
    case 54: return sizeof(js_aff_presentation);
    case 55: return _Alignof(js_aff_presentation);
    case 56: return offsetof(js_aff_presentation, visible);
    case 57: return offsetof(js_aff_presentation, preferred_size);
    case 58: return offsetof(js_aff_presentation, scale);
    case 59: return offsetof(js_aff_presentation, focused);
    case 60: return sizeof(js_aff_snapshot);
    case 61: return _Alignof(js_aff_snapshot);
    case 62: return offsetof(js_aff_snapshot, domain);
    case 63: return offsetof(js_aff_snapshot, withdrawn);
    case 64: return offsetof(js_aff_snapshot, media);
    case 65: return offsetof(js_aff_snapshot, navigation);
    case 66: return offsetof(js_aff_snapshot, cursor);
    case 67: return offsetof(js_aff_snapshot, scroll);
    case 68: return offsetof(js_aff_snapshot, window);
    case 69: return offsetof(js_aff_snapshot, presentation);
    case 70: return sizeof(js_aff_verb);
    case 71: return _Alignof(js_aff_verb);
    case 72: return offsetof(js_aff_verb, domain);
    case 73: return offsetof(js_aff_verb, verb);
    case 74: return offsetof(js_aff_verb, number);
    case 75: return offsetof(js_aff_verb, url);
    case 76: return offsetof(js_aff_verb, axis);
    case 77: return offsetof(js_aff_verb, step);
    case 78: return offsetof(js_aff_verb, direction);
    case 79: return sizeof(js_aff_event_view);
    case 80: return _Alignof(js_aff_event_view);
    case 81: return offsetof(js_aff_event_view, kind);
    case 82: return offsetof(js_aff_event_view, snapshot);
    case 83: return offsetof(js_aff_event_view, verb);
    default: return (size_t)-1;
  }
}

/* Real C constructs typed input and calls the Rust-backed implementation. */
js_status jackstay_c_affordances_publish(js_affordances_producer *producer) {
  js_aff_snapshot snapshot = {0};
  snapshot.domain = JS_AFF_DOMAIN_WINDOW;
  snapshot.window.ready = 1;
  snapshot.window.title.present = 1;
  snapshot.window.title.value.data = (const uint8_t *)"C producer";
  snapshot.window.title.value.len = 10;
  return js_affordances_producer_publish(producer, &snapshot);
}
