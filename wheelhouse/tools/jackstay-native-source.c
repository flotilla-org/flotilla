// Independent instrumented source for native view input tests. The first byte
// on stdin releases admission; later bytes request an execution-state report.
#include <assert.h>
#include <jackstay_handshake.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>
static void ok(js_status status)
{
  assert(status == JS_STATUS_OK);
}
int main(int argc, char **argv)
{
  assert(argc == 2 && js_abi_version() == JS_ABI_VERSION);
  signal(SIGPIPE, SIG_IGN);
  umask(0077);
  setbuf(stdout, NULL);
  struct sockaddr_un addr = {.sun_family = AF_UNIX};
  assert(strlen(argv[1]) < sizeof(addr.sun_path));
  strcpy(addr.sun_path, argv[1]);
  int listener = socket(AF_UNIX, SOCK_STREAM, 0);
  assert(listener >= 0 &&
         !bind(listener, (struct sockaddr *)&addr, sizeof(addr)) &&
         !listen(listener, 1));
  enum
  {
    W = 320,
    H = 180,
    N = W * H * 4
  };
  js_cpu_producer_config mc = {6, 2, 1, 2, N, 8 * 1024 * 1024, 5000000000ull};
  js_cpu_producer *producer = NULL;
  js_cpu_setup_server *media = NULL;
  js_input_config ic;
  js_input_config_default(&ic);
  ic.independent_contributions = 1;
  ic.interaction_cancel = 1;
  js_input_target *target = NULL;
  js_input_server *input = NULL;
  ok(js_cpu_producer_create(&mc, &producer));
  ok(js_input_target_create(&ic, &target));
  puts("ready");
  int fd = accept(listener, NULL, NULL);
  assert(fd >= 0);
  puts("accepted");
  assert(getchar() != EOF);
  // The v3 track handshake: video, and input this source authorizes.
  js_local_connection *connection = NULL;
  js_track_offer tracks[2] = {
      {.id = 1, .kind = JS_TRACK_KIND_VIDEO, .label = "default", .direction = JS_TRACK_FROM_SOURCE},
      {.id = 2, .kind = JS_TRACK_KIND_INPUT, .label = "default", .direction = JS_TRACK_TO_SOURCE}};
  js_track_admission admissions[2];
  size_t admitted = 0;
  js_affordances_producer *affordances = NULL;
  ok(js_local_connection_adopt(&fd, &connection));
  ok(js_handshake_accept_local(&connection, "native input fixture", JS_CLOCK_DOMAIN_UNKNOWN, tracks, 2,
                               NULL, 0, target, admissions, &admitted, &input, &affordances, NULL));
  ok(js_cpu_producer_serve_local(producer, &connection, &media));
  close(listener);
  unlink(argv[1]);
  puts("connected");
  // Wire fields for both state and snapshot: downs ups buttons held cleanup keys text.
  unsigned downs = 0, ups = 0, buttons = 0, held = 0, cleanup = 0, keys = 0,
           text = 0;
  int done = 0;
  unsigned char pixels[N];
  for (int i = 0; i < N; i += 4)
  {
    pixels[i] = 40;
    pixels[i + 1] = 70;
    pixels[i + 2] = 95;
    pixels[i + 3] = 255;
  }
  for (uint64_t sequence = 1; !done; ++sequence)
  {
    js_input_work *work = NULL;
    while (js_input_target_next(target, &work) == JS_STATUS_OK)
    {
      js_input_operation op;
      ok(js_input_work_describe(work, &op));
      js_input_event *e = &op.event;
      if (e->kind == JS_INPUT_BUTTON)
      {
        if (e->action == JS_INPUT_DOWN)
        {
          downs++;
          buttons |= 1u << e->button;
        }
        else
        {
          ups++;
          buttons &= ~(1u << e->button);
        }
      }
      if (e->kind == JS_INPUT_KEY)
      {
        if (e->action == JS_INPUT_DOWN)
        {
          held++;
          keys++;
        }
        else if (e->action == JS_INPUT_UP && held)
          held--;
      }
      if (e->kind == JS_INPUT_TEXT)
        text += (unsigned)e->text_len;
      if (e->kind == JS_INPUT_CLEANUP)
      {
        buttons = 0;
        if (op.scope == JS_INPUT_SCOPE_ALL)
          held = 0;
        cleanup++;
        if (op.reason != JS_INPUT_REASON_FOCUS &&
            op.reason != JS_INPUT_REASON_GEOMETRY)
          done = 1;
      }
      ok(js_input_work_complete(&work, JS_INPUT_EXECUTED));
      printf("state %u %u %u %u %u %u %u\n", downs, ups, buttons, held, cleanup,
             keys, text);
    }
    struct pollfd p = {.fd = STDIN_FILENO, .events = POLLIN};
    if (poll(&p, 1, 0) > 0 && (p.revents & POLLIN))
    {
      char c;
      if (read(0, &c, 1) == 1)
        printf("snapshot %u %u %u %u %u %u %u\n", downs, ups, buttons, held,
               cleanup, keys, text);
    }
    js_acquired_frame_descriptor desc = {.sequence = sequence,
                                         .width = W,
                                         .height = H,
                                         .stride = W * 4,
                                         .pixel_format =
                                             JS_PIXEL_FORMAT_RGBA8_UNORM};
    uint64_t cursor;
    js_status status =
        js_cpu_producer_publish(producer, &desc, pixels, N, &cursor);
    assert(status == JS_STATUS_OK || status == JS_STATUS_DROPPED);
    usleep(16000);
  }
  for (int i = 0; i < 2000 && js_input_server_poll(input) == JS_STATUS_EMPTY;
       i++)
    usleep(1000);
  js_input_server_destroy(&input);
  ok(js_input_target_destroy(&target));
  js_cpu_setup_server_destroy(&media);
  for (int i = 0; i < 2000; i++)
  {
    js_status s = js_cpu_producer_destroy(&producer);
    if (s == JS_STATUS_OK)
      return 0;
    assert(s == JS_STATUS_DRAINING);
    usleep(5000);
  }
  return 1;
}
