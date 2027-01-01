// Default low-contrast frame-coherence fixture. Every frame must be uniformly grey;
// mixed rows/blocks are a presentation or ownership error, not source content.
#include <assert.h>
#include <jackstay_handshake.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>

int main(int argc, char **argv) {
  // The lease test gates first publication after attach, using colour to
  // distinguish two generations even when their sequence numbers match.
  int channel = -1;
  if (argc == 3 && !strcmp(argv[2], "--gate-red"))
    channel = 0;
  if (argc == 3 && !strcmp(argv[2], "--gate-blue"))
    channel = 2;
  if ((argc != 2 && channel < 0) || js_abi_version() != JS_ABI_VERSION)
    return 2;
  signal(SIGPIPE, SIG_IGN);
  struct sockaddr_un address = {.sun_family = AF_UNIX};
  if (strlen(argv[1]) >= sizeof(address.sun_path))
    return 2;
  strcpy(address.sun_path, argv[1]);
  umask(0077);
  int listener = socket(AF_UNIX, SOCK_STREAM, 0);
  if (listener < 0 ||
      bind(listener, (struct sockaddr *)&address, sizeof(address)) ||
      listen(listener, 1)) {
    perror("source socket (must not already exist)");
    return 1;
  }
  enum { WIDTH = 320, HEIGHT = 180, SIZE = WIDTH * HEIGHT * 4 };
  js_cpu_producer_config config = {
      6, 2, 1, 2, SIZE, 8 * 1024 * 1024, 5000000000ull};
  js_cpu_producer *producer = 0;
  js_cpu_setup_server *server = 0;
  js_input_server *input = 0;
  assert(js_cpu_producer_create(&config, &producer) == JS_STATUS_OK);
  puts("ready");
  fflush(stdout);
  int fd = accept(listener, 0, 0);
  assert(fd >= 0);
  if (channel >= 0) {
    puts("connected");
    fflush(stdout);
  }
  // The v3 track handshake: video only.
  js_local_connection *connection = 0;
  js_track_offer video = {.id = 1, .kind = JS_TRACK_KIND_VIDEO, .label = "default", .direction = JS_TRACK_FROM_SOURCE};
  js_track_admission admission;
  size_t admitted = 0;
  js_affordances_producer *affordances = 0;
  assert(js_local_connection_adopt(&fd, &connection) == JS_STATUS_OK);
  assert(js_handshake_accept_local(&connection, "frame-coherence fixture", JS_CLOCK_DOMAIN_UNKNOWN,
                                   &video, 1, 0, 0, 0, &admission, &admitted, &input,
                                   &affordances, 0) == JS_STATUS_OK);
  assert(!input && !affordances);
  assert(js_cpu_producer_serve_local(producer, &connection, &server) == JS_STATUS_OK);
  close(listener);
  unlink(argv[1]);
  if (channel >= 0) {
    puts("attached");
    fflush(stdout);
    if (getchar() != 'G')
      return 2;
  }
  uint8_t *pixels = malloc(SIZE);
  assert(pixels);
  for (uint64_t sequence = 1;
       js_cpu_setup_server_poll(server) == JS_STATUS_DRAINING; ++sequence) {
    uint8_t level = sequence % 2 ? 104 : 96;
    for (size_t i = 0; i < SIZE; i += 4) {
      pixels[i] = pixels[i + 1] = pixels[i + 2] = level;
      if (channel >= 0)
        pixels[i + channel] = 245;
      pixels[i + 3] = 255;
    }
    js_acquired_frame_descriptor desc = {.sequence = sequence,
                                         .width = WIDTH,
                                         .height = HEIGHT,
                                         .stride = WIDTH * 4,
                                         .pixel_format =
                                             JS_PIXEL_FORMAT_RGBA8_UNORM};
    uint64_t cursor;
    js_status status =
        js_cpu_producer_publish(producer, &desc, pixels, SIZE, &cursor);
    assert(status == JS_STATUS_OK || status == JS_STATUS_DROPPED);
    usleep(16000);
  }
  free(pixels);
  js_cpu_setup_server_destroy(&server);
  for (int i = 0; i < 2000; ++i) {
    js_status status = js_cpu_producer_destroy(&producer);
    if (status == JS_STATUS_OK)
      return 0;
    if (status != JS_STATUS_DRAINING)
      return 1;
    usleep(5000);
  }
  fputs("source drain unconfirmed\n", stderr);
  return 1;
}
