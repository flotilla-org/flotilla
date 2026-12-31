/* A linked source in C, written against jackstay_linked.h alone: it includes
 * nothing else of Jackstay's and calls nothing but the host's table.
 * tests/linked_c.rs shows it. It draws into plain memory, a handle kind of
 * that test's own; a real source would take the texture to its GPU. */
#include "jackstay_linked.h"

#include <pthread.h>
#include <stdatomic.h>
#include <string.h>

#define MEMORY_IMAGE 0x7fff0001u  /* width * height RGBA pixels */
#define MEMORY_SIGNAL 0x7fff0002u /* a 64-bit counter */

static struct {
  pthread_mutex_t lock;
  pthread_cond_t changed;
  pthread_t worker;
  const js_linked_host *host;
  js_linked_request next;
  int wanted, stopping;
  uint64_t sequence;
  int broken_line; /* the first check that failed */
} source = {.lock = PTHREAD_MUTEX_INITIALIZER, .changed = PTHREAD_COND_INITIALIZER};

#define CHECK(condition) \
  do { if (!(condition) && source.broken_line == 0) source.broken_line = __LINE__; } while (0)

static void paint(const js_linked_request *request) {
  const js_linked_host *host = source.host;
  js_linked_image image = {.struct_size = 4};
  CHECK(host->begin(host->self, request->generation, &image) == JS_STATUS_INVALID_ARGUMENT);
  image.struct_size = sizeof image;
  if (host->begin(host->self, request->generation, &image) != JS_STATUS_OK) return;
  CHECK(image.handle_kind == MEMORY_IMAGE && image.generation == request->generation);
  CHECK(image.ready.sync_kind == MEMORY_SIGNAL);

  /* The moment asked for, as a shade. */
  size_t bytes = (size_t)request->width * request->height * 4;
  memset(image.texture, (int)(request->source_time_ns & 0xff), bytes);
  atomic_store((_Atomic uint64_t *)image.ready.handle.object, image.ready_value);

  js_linked_frame frame = {
      .struct_size = sizeof frame,
      .image_id = image.image_id,
      .generation = image.generation,
      .sequence = ++source.sequence,
      .source_time_ns = request->source_time_ns,
  };
  /* A refused call leaves the image with the source. */
  js_linked_frame wrong = frame;
  wrong.flags = 1;
  CHECK(host->publish(host->self, &wrong) == JS_STATUS_INVALID_ARGUMENT);
  wrong = frame;
  wrong.image_id += 1000;
  CHECK(host->publish(host->self, &wrong) == JS_STATUS_INVALID_ARGUMENT);
  wrong = frame;
  wrong.struct_size = 8;
  CHECK(host->publish(host->self, &wrong) == JS_STATUS_INVALID_ARGUMENT);
  host->discard(host->self, image.image_id + 1000);

  js_status status = host->publish(host->self, &frame);
  CHECK(status == JS_STATUS_OK || status == JS_STATUS_STALE);
  /* It is the host's now. */
  if (status == JS_STATUS_OK) CHECK(host->publish(host->self, &frame) != JS_STATUS_OK);
}

static void *work(void *unused) {
  (void)unused;
  pthread_mutex_lock(&source.lock);
  while (!source.stopping) {
    if (!source.wanted) {
      pthread_cond_wait(&source.changed, &source.lock);
      continue;
    }
    js_linked_request request = source.next;
    source.wanted = 0;
    pthread_mutex_unlock(&source.lock);
    /* 13 is this source's unlucky moment. */
    if (request.source_time_ns == 13) {
      source.host->failed(source.host->self, JS_STATUS_UNSUPPORTED, "an unlucky moment");
    } else {
      paint(&request);
    }
    pthread_mutex_lock(&source.lock);
  }
  pthread_mutex_unlock(&source.lock);
  return NULL;
}

static js_status start(void *self, const js_linked_host *host) {
  (void)self;
  if (host->struct_size < sizeof *host || host->version != JS_LINKED_VERSION) return JS_STATUS_UNSUPPORTED;
  source.host = host;
  source.wanted = source.stopping = 0;
  source.sequence = 0;
  return pthread_create(&source.worker, NULL, work, NULL) == 0 ? JS_STATUS_OK : JS_STATUS_ERROR;
}

static js_status draw(void *self, const js_linked_request *request) {
  (void)self;
  pthread_mutex_lock(&source.lock);
  source.next = *request;
  source.wanted = 1;
  pthread_cond_signal(&source.changed);
  pthread_mutex_unlock(&source.lock);
  return JS_STATUS_OK;
}

static void idle(void *self) {
  (void)self;
  pthread_mutex_lock(&source.lock);
  source.wanted = 0;
  pthread_mutex_unlock(&source.lock);
}

static void stop(void *self) {
  (void)self;
  pthread_mutex_lock(&source.lock);
  source.stopping = 1;
  pthread_cond_signal(&source.changed);
  pthread_mutex_unlock(&source.lock);
  pthread_join(source.worker, NULL);
}

const js_linked_source *jackstay_c_linked_source(void) {
  static const js_linked_source table = {
      .struct_size = sizeof table,
      .version = JS_LINKED_VERSION,
      .start = start,
      .draw = draw,
      .idle = idle,
      .stop = stop,
  };
  return &table;
}

/* The first check that failed, by line; 0 for none. Read it after stop. */
int jackstay_c_linked_source_broken(void) { return source.broken_line; }
