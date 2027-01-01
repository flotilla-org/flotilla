/* A synthetic publication for the viewer's audio: numbered video frames plus
 * a 440 Hz stereo tone labelled "tone", in 10 ms blocks stamped with host
 * time. --late offers the tone only after the viewer attaches; --skew-ppm runs
 * the tone's clock fast or slow against host time; --readd replaces it after
 * half a second with track 3 of the same label. It serves until the
 * viewer leaves. */
#if !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif
#include "host_time.h"
#include "jackstay_handshake.h"
#include "synthetic.h"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static void checked(js_status s, const char *operation) {
  if (s != JS_STATUS_OK) { fprintf(stderr, "audio source %s: status=%d\n", operation, s); exit(1); }
}
#define check(status) checked((status), #status)
static void pause_2ms(void) {
#if defined(_WIN32)
  Sleep(2);
#else
  struct timespec t = {0, 2000000};
  nanosleep(&t, NULL);
#endif
}
enum { RATE = 48000, BLOCK = 480 };
int main(int argc, char **argv) {
  int late = 0, readd = 0;
  double skew = 0;
  for (int i = 2; i < argc; i++) {
    if (!strcmp(argv[i], "--late")) late = 1;
    else if (!strcmp(argv[i], "--readd")) readd = 1;
    else if (!strcmp(argv[i], "--skew-ppm") && i + 1 < argc) skew = atof(argv[++i]) / 1e6;
    else return 1;
  }
  if (argc < 2) { fprintf(stderr, "usage: audio-source-fixture ENDPOINT [--late] [--readd] [--skew-ppm PPM]\n"); return 1; }
  js_local_endpoint endpoint = {JS_ENDPOINT_SCOPE_USER, JS_ENDPOINT_TRANSPORT_LOCAL_STREAM, argv[1]};
  js_local_listener *listener = NULL; js_local_connection *local = NULL;
  js_cpu_producer *producer = NULL; js_cpu_setup_server *server = NULL;
  js_input_server *input = NULL; js_affordances_producer *affordances = NULL; js_track_notices *notices = NULL;
  js_playback_writer *writer = NULL, *replaced = NULL; js_playback *playback = NULL, *replaced_playback = NULL;
  /* Retains 133 ms of video, beyond the viewer's default latency target. */
  js_cpu_producer_config config = {12, 8, 1, 2, STRIDE * HEIGHT, 8 * 1024 * 1024, 5000000000ULL};
  const js_audio_format format = {RATE, 2, JS_AUDIO_LAYOUT_STEREO, JS_AUDIO_SAMPLE_S16};
  check(js_cpu_producer_create(&config, &producer));
  check(js_playback_writer_create(2, &format, BLOCK, 250000000ULL, &writer, &playback));
  check(js_local_listener_create(&endpoint, &listener));
  puts("ready"); fflush(stdout);
  check(js_local_listener_accept(listener, &local));
  js_track_offer tracks[2] = {{.id = 1, .kind = JS_TRACK_KIND_VIDEO, .label = "default", .direction = JS_TRACK_FROM_SOURCE},
                              {.id = 2, .kind = JS_TRACK_KIND_PLAYBACK, .label = "tone", .direction = JS_TRACK_FROM_SOURCE}};
  check(js_playback_writer_descriptor(writer, &tracks[1].audio));
  js_track_admission admissions[2]; size_t count = 0;
  check(js_handshake_accept_local(&local, "audio fixture", JS_CLOCK_DOMAIN_HOST_TIME, tracks, late ? 1 : 2,
                                  &playback, late ? 0 : 1, NULL, admissions, &count, &input, &affordances, &notices));
  js_local_listener_destroy(&listener);
  check(js_cpu_producer_serve_local(producer, &local, &server));
  if (late) check(js_track_notices_add(notices, &tracks[1], playback));
  static uint8_t pixels[STRIDE * HEIGHT];
  int16_t samples[BLOCK * 2];
  uint64_t written = 0, frames = 0, start = host_time_ns(), next_frame = start;
  const double rate = RATE * (1 + skew);
  while (js_cpu_setup_server_poll(server) == JS_STATUS_DRAINING) {
    if (notices) {
      js_status served = js_track_notices_serve(notices, 0);
      if (served != JS_STATUS_OK && served != JS_STATUS_EMPTY) js_track_notices_destroy(&notices);
    }
    uint64_t now = host_time_ns();
    /* Each block is written once its last frame has played at the skewed rate. */
    while (start + (written + BLOCK) * 1e9 / rate <= now) {
      for (int i = 0; i < BLOCK; i++)
        samples[i * 2] = samples[i * 2 + 1] = (int16_t)(8000 * sin(2 * 3.14159265358979 * 440 * (double)(written + i) / RATE));
      check(js_playback_writer_write(writer, samples, sizeof samples, start + (uint64_t)(written * 1e9 / rate), NULL));
      written += BLOCK;
    }
    if (readd && frames == 30 && notices) {
      readd = 0;
      replaced = writer, replaced_playback = playback, writer = NULL, playback = NULL;
      check(js_track_notices_remove(notices, 2));
      check(js_playback_writer_create(3, &format, BLOCK, 250000000ULL, &writer, &playback));
      tracks[1].id = 3;
      check(js_track_notices_add(notices, &tracks[1], playback));
    }
    if (now >= next_frame) {
      fill_frame(pixels, ++frames);
      js_acquired_frame_descriptor desc = {.sequence = frames, .width = WIDTH, .height = HEIGHT, .stride = STRIDE,
                                           .pixel_format = JS_PIXEL_FORMAT_BGRA8_UNORM};
      uint64_t cursor;
      js_status s = js_cpu_producer_publish(producer, &desc, pixels, sizeof pixels, &cursor);
      if (s != JS_STATUS_OK && s != JS_STATUS_DROPPED) check(s);
      next_frame += 16666667;
    }
    pause_2ms();
  }
  js_track_notices_destroy(&notices);
  js_status setup = js_cpu_setup_server_destroy(&server);
  if (setup != JS_STATUS_OK && setup != JS_STATUS_CANCELLED) check(setup);
  check(js_cpu_producer_destroy(&producer));
  js_playback_writer_destroy(&writer);
  js_playback_destroy(&playback);
  js_playback_writer_destroy(&replaced);
  js_playback_destroy(&replaced_playback);
  printf("audio_blocks=%llu\n", (unsigned long long)(written / BLOCK));
  return 0;
}
