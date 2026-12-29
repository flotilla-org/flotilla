/* Closing the viewer delivers the input it has sent, over the real client,
 * socket and target. The executor runs only from the viewer's own delays, so it
 * is stalled until the viewer is inside viewer_input_close. */
#include <SDL.h>
static void executor_step(Uint32 ms);
#define SDL_Delay executor_step
#include "../src/viewer_input.c"
#undef SDL_Delay
#include <stdlib.h>
static void check_line(int value, int line) { if (!value) { fprintf(stderr, "input close contract failed at line %d\n", line); exit(1); } }
#define check(value) check_line((value), __LINE__)
static ft_input_target *target;
static int stalled_steps; /* steps before the executor resumes; negative: never */
static unsigned downs, texts, motions, cleanups;
static void execute(void) {
  ft_input_work *work = NULL;
  while (ft_input_target_next(target, &work) == FT_STATUS_OK) {
    ft_input_operation op; check(ft_input_work_describe(work, &op) == FT_STATUS_OK);
    uint32_t outcome = FT_INPUT_EXECUTED;
    switch (op.event.kind) {
      case FT_INPUT_KEY:
        if (!strcmp(op.event.key, "Escape")) outcome = FT_INPUT_UNSUPPORTED;
        else if (op.event.action == FT_INPUT_DOWN) downs++;
        break;
      case FT_INPUT_TEXT: texts++; break;
      case FT_INPUT_MOTION: motions++; break;
      case FT_INPUT_CLEANUP: cleanups++; break;
      default: check(0);
    }
    check(ft_input_work_complete(&work, outcome) == FT_STATUS_OK);
  }
}
static void executor_step(Uint32 ms) {
  SDL_Delay(ms);
  if (stalled_steps > 0) stalled_steps--;
  else if (stalled_steps == 0) execute();
}
static void key(viewer_input *input, SDL_Window *window, SDL_Scancode code) {
  SDL_Event e = {.key = {.type = SDL_KEYDOWN, .state = SDL_PRESSED, .keysym = {.scancode = code}}};
  viewer_input_event(input, &e, window);
}
enum { DELIVERED, FOCUS_LOST, STOPPED, SOURCE_CLOSED };
static void close_with_input(SDL_Window *window, int scenario) {
  ft_input_config config; ft_input_config_default(&config);
  config.geometry.width = 100; config.geometry.height = 50;
  check(ft_input_target_create(&config, &target) == FT_STATUS_OK);
  int sockets[2]; check(socketpair(AF_UNIX, SOCK_STREAM, 0, sockets) == 0);
  int32_t source = sockets[0], client = sockets[1];
  ft_input_server *server = NULL;
  check(ft_input_target_serve(target, &source, &server) == FT_STATUS_OK);
  viewer_input input = {.mode = FT_INPUT_MODE_COOPERATIVE};
  check(ft_input_client_connect(&client, input.mode, &input.client) == FT_STATUS_OK);
  uint64_t controller, epoch;
  check(ft_input_client_describe(input.client, &input.config, &controller, &epoch) == FT_STATUS_OK);
  downs = texts = motions = cleanups = 0;
  stalled_steps = scenario == STOPPED ? -1 : 50;
  SDL_Event text = {.text = {.type = SDL_TEXTINPUT, .text = "typed"}};
  viewer_input_event(&input, &text, window);
  key(&input, window, SDL_SCANCODE_A);
  /* Every outcome settles a send: executed, unsupported and superseded. */
  key(&input, window, SDL_SCANCODE_ESCAPE);
  for (int x = 1; x <= 20; ++x) {
    SDL_Event motion = {.motion = {.type = SDL_MOUSEMOTION, .x = x, .y = 10}};
    viewer_input_event(&input, &motion, window);
  }
  key(&input, window, SDL_SCANCODE_LSHIFT);
  check(!input.failed);
  if (scenario == FOCUS_LOST) {
    SDL_Event lost = {.window = {.type = SDL_WINDOWEVENT, .event = SDL_WINDOWEVENT_FOCUS_LOST}};
    viewer_input_event(&input, &lost, window);
  }
  if (scenario == SOURCE_CLOSED) {
    /* The source ends the session before the viewer closes it. */
    ft_input_server_destroy(&server);
  }
  Uint32 start = SDL_GetTicks();
  int failed = viewer_input_close(&input);
  check(input.client == NULL);
  if (scenario == DELIVERED) check(!failed && texts == 1 && downs == 2 && motions >= 1 && cleanups == 1);
  /* Losing focus cancels unexecuted input; closing does not wait for it. */
  if (scenario == FOCUS_LOST) check(!failed && !texts && !downs && !motions && cleanups >= 1);
  /* A source that has stopped cannot hold the viewer open or pass as clean. */
  if (scenario == STOPPED) check(failed && !texts && !downs && !motions && !cleanups);
  /* No outcome can arrive any more, so the viewer reports that and does not use up its limit. */
  if (scenario == SOURCE_CLOSED) check(failed && SDL_GetTicks() - start < 3000);
  ft_input_server_destroy(&server);
  execute();
  check(ft_input_target_destroy(&target) == FT_STATUS_OK);
}
int main(void) {
  check(SDL_Init(SDL_INIT_VIDEO) == 0);
  SDL_Window *window = SDL_CreateWindow("input close", 0, 0, 100, 50, 0);
  check(window != NULL);
  close_with_input(window, DELIVERED);
  close_with_input(window, FOCUS_LOST);
  close_with_input(window, STOPPED);
  close_with_input(window, SOURCE_CLOSED);
  SDL_DestroyWindow(window); SDL_Quit();
  return 0;
}
