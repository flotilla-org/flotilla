/* Real process boundary fixture using only public C ABI channels. */
#define _POSIX_C_SOURCE 200809L
#include "jackstay_handshake.h"
#include "synthetic.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
static void checked(js_status s, const char *operation) {
  if (s != JS_STATUS_OK) { fprintf(stderr, "handshake fixture %s: status=%d\n", operation, s); exit(1); }
}
#define check(status) checked((status), #status)
static void pause_ms(void) { struct timespec t = {0, 16000000}; nanosleep(&t, NULL); }
int main(int argc, char **argv) {
  if (argc != 3 && argc != 4) return 1;
  js_local_endpoint endpoint = {(argc == 4 && !strcmp(argv[3], "session")) ? JS_ENDPOINT_SCOPE_SESSION : JS_ENDPOINT_SCOPE_USER, JS_ENDPOINT_TRANSPORT_LOCAL_STREAM, argv[1]};
  js_local_listener *listener = NULL; js_local_connection *local = NULL;
  js_cpu_producer *producer = NULL; js_cpu_setup_server *server = NULL;
  js_input_server *input = NULL; js_affordances_producer *affordances = NULL;
  js_cpu_producer_config config = {6, 2, 1, 2, STRIDE * HEIGHT, 8 * 1024 * 1024, 5000000000ULL};
  check(js_cpu_producer_create(&config, &producer));
  check(js_local_listener_create(&endpoint, &listener));
  puts("ready"); fflush(stdout);
  check(js_local_listener_accept(listener, &local));
  /* Video 1, input 2 (refused: no target), and affordances 3 when offered. */
  js_track_offer tracks[3] = {{.id = 1, .kind = JS_TRACK_KIND_VIDEO, .label = "default", .direction = JS_TRACK_FROM_SOURCE},
                              {.id = 2, .kind = JS_TRACK_KIND_INPUT, .label = "default", .direction = JS_TRACK_TO_SOURCE},
                              {.id = 3, .kind = JS_TRACK_KIND_AFFORDANCES, .label = "default", .direction = JS_TRACK_BOTH}};
  js_track_admission admissions[3]; size_t count = 0;
  js_status handshake = js_handshake_accept_local(&local, "C fixture", JS_CLOCK_DOMAIN_HOST_TIME, tracks,
                                                  strcmp(argv[2], "offered") ? 2 : 3, NULL, 0, NULL, admissions,
                                                  &count, &input, &affordances, NULL);
  js_local_listener_destroy(&listener);
  /* A viewer requiring absent affordances abandons the offer, ending here. */
  if (handshake != JS_STATUS_OK || (argc == 4 && !strcmp(argv[3], "refusal"))) {
    js_local_connection_destroy(&local); check(js_cpu_producer_destroy(&producer));
    puts("handshake refused"); return 0;
  }
  check(js_cpu_producer_serve_local(producer, &local, &server));
  if (affordances) {
    const char *title = "C handshake fixture";
    js_aff_snapshot snapshot = {.domain = JS_AFF_DOMAIN_WINDOW,
      .window = {.ready = 1, .title = {.present = 1, .value = {(const uint8_t *)title, strlen(title)}}}};
    check(js_affordances_producer_publish(affordances, &snapshot));
  }
  int offered = affordances != NULL;
  int presentation = 0, closed = !affordances;
  uint8_t pixels[STRIDE * HEIGHT];
  for (uint64_t sequence = 1; sequence < 600; sequence++) {
    js_affordances_event *event = NULL;
    while (affordances && js_affordances_producer_poll(affordances, &event) == JS_STATUS_OK) {
      js_aff_event_view view; check(js_affordances_event_view(event, &view));
      /* The host publishes visibility, focus, scale and logical preferred size. */
      if (view.kind == 1 && view.snapshot.domain == JS_AFF_DOMAIN_PRESENTATION) {
        const js_aff_presentation *p = &view.snapshot.presentation;
        if (p->visible != 1 || p->scale != 1 || !p->preferred_size.present || p->preferred_size.width <= 0 || p->preferred_size.height <= 0 || p->focused > 1) return 1;
        presentation = 1;
      }
      if (view.kind == 3) closed = 1;
      js_affordances_event_destroy(&event);
    }
    /* Media and affordances close independently. A media EOF must not race
     * the affordances worker's closure notification (observed on macOS). */
    if (js_cpu_setup_server_poll(server) != JS_STATUS_DRAINING) {
      if (closed) break;
      pause_ms(); continue;
    }
    fill_frame(pixels, sequence);
    js_acquired_frame_descriptor desc = {.sequence = sequence,
      .width = WIDTH, .height = HEIGHT, .stride = STRIDE, .pixel_format = JS_PIXEL_FORMAT_BGRA8_UNORM};
    uint64_t cursor; js_status s = js_cpu_producer_publish(producer, &desc, pixels, sizeof(pixels), &cursor);
    if (s != JS_STATUS_OK && s != JS_STATUS_DROPPED) check(s);
    pause_ms();
  }
  js_affordances_producer_destroy(&affordances);
  js_status setup = js_cpu_setup_server_destroy(&server);
  if (setup != JS_STATUS_OK && setup != JS_STATUS_CANCELLED) check(setup);
  check(js_cpu_producer_destroy(&producer));
  printf("presentation=%d affordances_closed=%d\n", presentation, closed);
  return (offered && (!presentation || !closed)) ? 1 : 0;
}
