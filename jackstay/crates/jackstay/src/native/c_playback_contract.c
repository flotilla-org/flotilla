/* The playback track contract through the C ABI: the scenarios of
 * tests/playback.rs, driven by tests/playback_ffi.rs. Each scenario gets one
 * connected Local Endpoint pair and returns 0, or the failing line. */
#include "jackstay_handshake.h"
#include <string.h>
#if defined(_WIN32)
#include <windows.h>
typedef HANDLE thread;
#define THREAD_FN DWORD WINAPI
static int spawn(thread *t, LPTHREAD_START_ROUTINE fn, void *arg) { return (*t = CreateThread(NULL, 0, fn, arg, 0, NULL)) != NULL; }
static void join(thread t) { WaitForSingleObject(t, INFINITE); CloseHandle(t); }
#else
#include <pthread.h>
typedef pthread_t thread;
#define THREAD_FN void *
static int spawn(thread *t, void *(*fn)(void *), void *arg) { return pthread_create(t, NULL, fn, arg) == 0; }
static void join(thread t) { pthread_join(t, NULL); }
#endif

#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
#define OK(x) CHECK((x) == JS_STATUS_OK)
#define MS 1000000ull
#define FRAMES 480u
#define BLOCK (FRAMES * 4u)

static const js_audio_format STEREO = {48000, 2, JS_AUDIO_LAYOUT_STEREO, JS_AUDIO_SAMPLE_S16};
static const js_audio_format MONO = {44100, 1, JS_AUDIO_LAYOUT_MONO, JS_AUDIO_SAMPLE_F32};

typedef struct track {
  js_playback_writer *writer;
  js_playback *playback;
} track;

static js_status create(uint64_t id, track *t) {
  t->writer = NULL, t->playback = NULL;
  return js_playback_writer_create(id, &STEREO, FRAMES, 250 * MS, &t->writer, &t->playback);
}

/* Block n: every byte is n, stamped n * 10 ms. */
static js_status write_block(track *t, uint8_t n) {
  uint8_t samples[BLOCK];
  memset(samples, n, sizeof samples);
  return js_playback_writer_write(t->writer, samples, sizeof samples, n * 10 * MS, NULL);
}

static js_track_offer offer(uint64_t id, const track *t, const char *label) {
  js_track_offer o = {.id = id, .kind = JS_TRACK_KIND_PLAYBACK, .label = label, .direction = JS_TRACK_FROM_SOURCE};
  js_playback_writer_descriptor(t->writer, &o.audio);
  return o;
}

static js_track_selection selected(uint64_t id) { return (js_track_selection){.id = id, .required = 1}; }

typedef struct host {
  js_local_connection *connection;
  js_track_offer tracks[2];
  js_playback *playback[2];
  size_t count;
  js_track_notices *notices;
  js_status status;
} host;

typedef struct viewer {
  js_local_connection *media;
  js_track_admission admissions[2];
  js_playback_ring *rings[2];
  js_playback_doorbell *doorbell;
  js_tracks *tracks;
} viewer;

static THREAD_FN accept_job(void *arg) {
  host *h = arg;
  js_track_admission admissions[2];
  size_t count = 0;
  js_input_server *input = NULL;
  js_affordances_producer *affordances = NULL;
  /* playback holds the rings first; unused slots are NULL. */
  size_t rings = 0;
  while (rings < h->count && h->playback[rings]) rings++;
  h->status = js_handshake_accept_local(&h->connection, "C source", JS_CLOCK_DOMAIN_HOST_TIME, h->tracks, h->count,
                                        h->playback, rings, NULL, admissions, &count, &input, &affordances,
                                        &h->notices);
  return 0;
}

/* Offer the host's tracks, check the typed offer and select. */
static int attach(host *h, js_local_connection *peer, const js_track_selection *selection, size_t count, viewer *v) {
  thread worker;
  CHECK(spawn(&worker, accept_job, h));
  js_handshake_offer *handle = NULL;
  js_status status = js_handshake_connect_local(&peer, &handle);
  const char *source = NULL;
  uint32_t clock = 0;
  const js_track_offer *tracks = NULL;
  size_t offered = 0;
  if (status == JS_STATUS_OK) status = js_handshake_offer_describe(handle, &source, &clock, &tracks, &offered);
  for (size_t i = 0; status == JS_STATUS_OK && i < offered; i++)
    if (offered != h->count || tracks[i].id != h->tracks[i].id || strcmp(tracks[i].kind, h->tracks[i].kind) ||
        tracks[i].descriptor_len != 0 || memcmp(&tracks[i].audio, &h->tracks[i].audio, sizeof tracks[i].audio))
      status = JS_STATUS_ERROR;
  js_input_client *input = NULL;
  js_status input_status;
  js_affordances_host *affordances = NULL;
  memset(v, 0, sizeof *v);
  if (status == JS_STATUS_OK)
    status = js_handshake_select(&handle, selection, count, 0, v->admissions, &v->media, &input, &input_status,
                                 &affordances, v->rings, &v->doorbell, &v->tracks);
  js_handshake_offer_destroy(&handle);
  join(worker);
  OK(status);
  OK(h->status);
  return 0;
}

/* Writer 1, offered and selected alone. */
static int attach_one(js_local_connection *a, js_local_connection *b, track *t, host *h, viewer *v) {
  OK(create(1, t));
  *h = (host){a, {offer(1, t, "default")}, {t->playback}, 1, NULL, 0};
  js_track_selection one = selected(1);
  return attach(h, b, &one, 1, v);
}

static void detach(host *h, viewer *v) {
  for (int i = 0; i < 2; i++) js_playback_ring_destroy(&v->rings[i]);
  js_playback_doorbell_destroy(&v->doorbell);
  js_tracks_destroy(&v->tracks);
  js_local_connection_destroy(&v->media);
  js_track_notices_destroy(&h->notices);
  js_local_connection_destroy(&h->connection);
}

static void discard(track *t) {
  js_playback_writer_destroy(&t->writer);
  js_playback_destroy(&t->playback);
}

/* One host serve, for a late selection made on the caller's thread. */
static THREAD_FN serve_job(void *arg) {
  host *h = arg;
  h->status = js_track_notices_serve(h->notices, 5000);
  return 0;
}

static js_status select_late(host *h, viewer *v, js_track_selection selection, js_track_admission *admission,
                             uint32_t *position, js_playback_ring **ring, js_playback_doorbell **doorbell) {
  thread worker;
  if (!spawn(&worker, serve_job, h)) return JS_STATUS_ERROR;
  js_status status = js_tracks_select(v->tracks, &selection, admission, position, ring, doorbell);
  join(worker);
  return status != JS_STATUS_OK ? status : h->status;
}

static int read_block(js_playback_reader *reader, js_audio_block *block) {
  return js_playback_reader_read(reader, block) == JS_STATUS_OK;
}

static int offer_carries_the_descriptor_and_settings_floor_the_depth(js_local_connection *a, js_local_connection *b) {
  track t;
  OK(create(7, &t));
  js_audio_descriptor descriptor;
  OK(js_playback_writer_descriptor(t.writer, &descriptor));
  /* 250 ms at 48 kHz in 10 ms blocks. */
  CHECK(!memcmp(&descriptor.format, &STEREO, sizeof STEREO) && descriptor.block_frames == FRAMES &&
        descriptor.blocks == 25);
  host h = {a, {offer(7, &t, "default")}, {t.playback}, 1, NULL, 0};
  /* Playback descriptors are typed: encoded bytes are refused, unconsumed. */
  h.tracks[0].descriptor = (const uint8_t *)"x", h.tracks[0].descriptor_len = 1;
  js_track_admission admission;
  size_t count = 0;
  js_input_server *input = NULL;
  js_affordances_producer *affordances = NULL;
  CHECK(js_handshake_accept_local(&h.connection, "C source", JS_CLOCK_DOMAIN_HOST_TIME, h.tracks, 1, h.playback, 1,
                                  NULL, &admission, &count, &input, &affordances, NULL) == JS_STATUS_INVALID_ARGUMENT);
  CHECK(h.connection == a);
  h.tracks[0].descriptor = NULL, h.tracks[0].descriptor_len = 0;
  /* Playback flows only from the source. */
  viewer v;
  js_track_selection writing = {.id = 7, .write = 1};
  CHECK(!attach(&h, b, &writing, 1, &v));
  CHECK(v.admissions[0].result == JS_TRACK_REFUSED_NOT_WRITABLE && !v.rings[0] && !v.doorbell);
  detach(&h, &v);
  track shallow = {NULL, NULL};
  CHECK(js_playback_writer_create(1, &STEREO, FRAMES, 249 * MS, &shallow.writer, &shallow.playback) ==
        JS_STATUS_INVALID_ARGUMENT);
  discard(&t);
  return 0;
}

static int writes_continue_without_readers_and_never_block(js_local_connection *a, js_local_connection *b) {
  track t;
  OK(create(1, &t));
  for (int n = 0; n < 1000; n++) OK(write_block(&t, (uint8_t)n));
  host h = {a, {offer(1, &t, "default")}, {t.playback}, 1, NULL, 0};
  viewer v;
  js_track_selection one = selected(1);
  CHECK(!attach(&h, b, &one, 1, &v));
  /* A consumer that never drains its doorbell does not stall the writer. */
  for (int n = 0; n < 10000; n++) OK(write_block(&t, (uint8_t)n));
  js_playback_reader *reader = NULL;
  OK(js_playback_reader_create(v.rings[0], 50 * MS, &reader));
  uint64_t available, gaps, underruns;
  OK(js_playback_reader_counters(reader, &available, &gaps, &underruns));
  CHECK(available == 5);
  js_playback_reader_destroy(&reader);
  detach(&h, &v);
  discard(&t);
  return 0;
}

static int each_consumer_starts_at_cursor_minus_its_latency_target(js_local_connection *a, js_local_connection *b) {
  track ahead, empty;
  OK(create(1, &ahead));
  OK(create(2, &empty));
  for (uint8_t n = 1; n <= 10; n++) OK(write_block(&ahead, n));
  host h = {a, {offer(1, &ahead, "default"), offer(2, &empty, "cue")}, {ahead.playback, empty.playback}, 2, NULL, 0};
  viewer v;
  js_track_selection both[2] = {selected(1), selected(2)};
  CHECK(!attach(&h, b, both, 2, &v));
  js_playback_reader *close_by = NULL, *behind = NULL, *first = NULL;
  OK(js_playback_reader_create(v.rings[0], 20 * MS, &close_by));
  OK(js_playback_reader_create(v.rings[0], 45 * MS, &behind));
  js_audio_block block;
  CHECK(read_block(close_by, &block) && block.cursor == 9 && block.sample_position == 8 * FRAMES &&
        block.samples[0] == 9 && block.samples_len == BLOCK && block.flags == 0);
  /* 45 ms rounds up to five blocks. */
  CHECK(read_block(behind, &block) && block.cursor == 6);
  /* A reader joining an empty ring starts with its first block. */
  OK(js_playback_reader_create(v.rings[1], 40 * MS, &first));
  CHECK(js_playback_reader_read(first, &block) == JS_STATUS_EMPTY);
  OK(write_block(&empty, 1));
  CHECK(read_block(first, &block) && block.cursor == 1);
  js_playback_reader_destroy(&close_by);
  js_playback_reader_destroy(&behind);
  js_playback_reader_destroy(&first);
  detach(&h, &v);
  discard(&ahead);
  discard(&empty);
  return 0;
}

static int underruns_are_counted_locally(js_local_connection *a, js_local_connection *b) {
  track t;
  host h;
  viewer v;
  CHECK(!attach_one(a, b, &t, &h, &v));
  js_playback_reader *reader = NULL;
  OK(js_playback_reader_create(v.rings[0], 0, &reader));
  js_audio_block block;
  CHECK(js_playback_reader_read(reader, &block) == JS_STATUS_EMPTY);
  OK(write_block(&t, 1));
  /* Zero latency waits for the next block after the write cursor. */
  CHECK(js_playback_reader_read(reader, &block) == JS_STATUS_EMPTY);
  OK(write_block(&t, 2));
  CHECK(read_block(reader, &block) && block.samples[0] == 2);
  CHECK(js_playback_reader_read(reader, &block) == JS_STATUS_EMPTY);
  uint64_t available, gaps, underruns;
  OK(js_playback_reader_counters(reader, &available, &gaps, &underruns));
  CHECK(underruns == 3 && gaps == 0);
  js_playback_reader_destroy(&reader);
  detach(&h, &v);
  discard(&t);
  return 0;
}

static int a_lapped_reader_resynchronizes_with_a_gap(js_local_connection *a, js_local_connection *b) {
  track t;
  host h;
  viewer v;
  CHECK(!attach_one(a, b, &t, &h, &v));
  js_playback_reader *slow = NULL, *fast = NULL;
  OK(js_playback_reader_create(v.rings[0], 30 * MS, &slow));
  OK(js_playback_reader_create(v.rings[0], 30 * MS, &fast));
  js_audio_block block;
  OK(write_block(&t, 1));
  CHECK(read_block(slow, &block) && block.cursor == 1);
  CHECK(read_block(fast, &block) && block.cursor == 1);
  for (uint8_t n = 2; n <= 100; n++) {
    OK(write_block(&t, n));
    CHECK(read_block(fast, &block) && block.cursor == n);
  }
  /* The ring holds 25 blocks: cursor 2 is long gone. */
  CHECK(read_block(slow, &block) && block.flags == JS_AUDIO_BLOCK_GAP && block.cursor == 98 && block.samples[0] == 98);
  CHECK(read_block(slow, &block) && block.flags == 0);
  uint64_t available, gaps, underruns;
  OK(js_playback_reader_counters(slow, &available, &gaps, &underruns));
  CHECK(gaps == 1);
  OK(js_playback_reader_counters(fast, &available, &gaps, &underruns));
  CHECK(gaps == 0);
  js_playback_reader_destroy(&slow);
  js_playback_reader_destroy(&fast);
  detach(&h, &v);
  discard(&t);
  return 0;
}

static int discontinuity_and_reconfiguration_mark_exact_samples(js_local_connection *a, js_local_connection *b) {
  track t;
  host h;
  viewer v;
  CHECK(!attach_one(a, b, &t, &h, &v));
  js_playback_reader *reader = NULL;
  OK(js_playback_reader_create(v.rings[0], 250 * MS, &reader));
  uint8_t samples[2 * BLOCK];
  OK(write_block(&t, 1));
  OK(js_playback_writer_discontinuity(t.writer));
  memset(samples, 2, sizeof samples);
  OK(js_playback_writer_write(t.writer, samples, 100 * 4, 5000 * MS, NULL));
  OK(js_playback_writer_reconfigure(t.writer, &MONO));
  memset(samples, 3, sizeof samples);
  OK(js_playback_writer_write(t.writer, samples, 64 * 4, 6000 * MS, NULL));
  OK(write_block(&t, 4));
  js_audio_block block;
  CHECK(read_block(reader, &block) && block.flags == 0);
  CHECK(read_block(reader, &block) && block.flags == JS_AUDIO_BLOCK_DISCONTINUITY && block.sample_position == 480 &&
        block.host_time_ns == 5000 * MS && block.frames == 100);
  CHECK(read_block(reader, &block) && block.flags == JS_AUDIO_BLOCK_RECONFIGURATION && block.sample_position == 580 &&
        block.frames == 64 && !memcmp(&block.format, &MONO, sizeof MONO) && block.generation == 2 &&
        block.samples_len == 64 * 4 && !memcmp(block.samples, samples, 64 * 4));
  /* Same bytes per block: 480 S16 stereo frames are 480 F32 mono frames. */
  CHECK(read_block(reader, &block) && block.flags == 0 && block.generation == 2 && block.sample_position == 644 &&
        block.frames == 480);
  /* The new format must fit the block size fixed at creation. */
  js_audio_format wide = {48000, 2, JS_AUDIO_LAYOUT_STEREO, JS_AUDIO_SAMPLE_F32};
  OK(js_playback_writer_reconfigure(t.writer, &wide));
  CHECK(js_playback_writer_write(t.writer, samples, sizeof samples, 0, NULL) == JS_STATUS_INVALID_ARGUMENT);
  js_playback_reader_destroy(&reader);
  detach(&h, &v);
  discard(&t);
  return 0;
}

static THREAD_FN write_job(void *arg) {
  write_block(arg, 1);
  return 0;
}

static int the_doorbell_hints_changed_tracks(js_local_connection *a, js_local_connection *b) {
  track ta, tb;
  OK(create(1, &ta));
  OK(create(2, &tb));
  host h = {a, {offer(1, &ta, "default"), offer(2, &tb, "cue")}, {ta.playback, tb.playback}, 2, NULL, 0};
  viewer v;
  /* Bits follow selection positions: b is position 0, a is position 1. */
  js_track_selection order[2] = {selected(2), selected(1)};
  CHECK(!attach(&h, b, order, 2, &v));
  js_acquisition_cancellation *cancel = NULL;
  OK(js_acquisition_cancellation_create(&cancel));
  uint64_t hint = 0;
  CHECK(js_playback_doorbell_wait(v.doorbell, cancel, 10 * MS, &hint) == JS_STATUS_TIMEOUT);
  thread worker;
  CHECK(spawn(&worker, write_job, &ta));
  OK(js_playback_doorbell_wait(v.doorbell, cancel, 5000 * MS, &hint));
  join(worker);
  CHECK(hint == 2);
  OK(write_block(&tb, 1));
  OK(write_block(&ta, 2));
  OK(write_block(&tb, 2));
  OK(js_playback_doorbell_wait(v.doorbell, cancel, UINT64_MAX, &hint));
  CHECK(hint == 3 && js_playback_doorbell_take(v.doorbell) == 0);
  OK(js_acquisition_cancellation_cancel(cancel));
  CHECK(js_playback_doorbell_wait(v.doorbell, cancel, UINT64_MAX, &hint) == JS_STATUS_CANCELLED);
  js_acquisition_cancellation_destroy(&cancel);
  /* The hint is optional: without the host's bell, cursors still advance. */
  js_track_notices_destroy(&h.notices);
  OK(write_block(&tb, 3));
  CHECK(js_playback_doorbell_take(v.doorbell) == 0);
  js_playback_reader *reader = NULL;
  OK(js_playback_reader_create(v.rings[0], 30 * MS, &reader));
  uint64_t available, gaps, underruns;
  OK(js_playback_reader_counters(reader, &available, &gaps, &underruns));
  js_audio_block block;
  CHECK(available == 3 && read_block(reader, &block) && block.samples[0] == 1);
  js_playback_reader_destroy(&reader);
  detach(&h, &v);
  discard(&ta);
  discard(&tb);
  return 0;
}

static int a_track_added_after_attach_is_selected_late(js_local_connection *a, js_local_connection *b) {
  track ta, tb;
  OK(create(1, &ta));
  OK(create(2, &tb));
  host h = {a, {{0}}, {NULL}, 0, NULL, 0};
  viewer v;
  CHECK(!attach(&h, b, NULL, 0, &v));
  js_track_notice notice;
  CHECK(js_tracks_next(v.tracks, 0, &notice) == JS_STATUS_EMPTY);
  /* A ring belongs only with a playback track, and playback needs one. */
  js_track_offer track_a = offer(1, &ta, "default"), track_b = offer(2, &tb, "cue");
  js_track_offer app = {.id = 3, .kind = "org.example.cue", .label = "cue", .descriptor = (const uint8_t *)"\1", .descriptor_len = 1, .direction = JS_TRACK_FROM_SOURCE};
  CHECK(js_track_notices_add(h.notices, &track_a, NULL) == JS_STATUS_INVALID_ARGUMENT);
  CHECK(js_track_notices_add(h.notices, &app, ta.playback) == JS_STATUS_INVALID_ARGUMENT);
  OK(js_track_notices_add(h.notices, &track_a, ta.playback));
  /* A zero timeout polls: the notice already sent is returned. */
  OK(js_tracks_next(v.tracks, 0, &notice));
  CHECK(notice.type == JS_TRACK_NOTICE_ADDED && notice.track.id == 1 && !strcmp(notice.track.label, "default") &&
        !memcmp(&notice.track.audio, &track_a.audio, sizeof track_a.audio));
  js_track_admission admission;
  uint32_t position = 9;
  js_playback_ring *ring_a = NULL, *ring_b = NULL, *none = NULL;
  js_playback_doorbell *doorbell = NULL, *again = NULL;
  OK(select_late(&h, &v, selected(1), &admission, &position, &ring_a, &doorbell));
  /* The incarnation's first playback track brings the doorbell. */
  CHECK(admission.result == JS_TRACK_ADMITTED && position == 0 && ring_a && doorbell);
  js_playback_reader *reader_a = NULL, *reader_b = NULL;
  OK(js_playback_reader_create(ring_a, 250 * MS, &reader_a));
  OK(write_block(&ta, 1));
  /* Selecting before reading the notice queues it; a's reader is undisturbed. */
  OK(js_track_notices_add(h.notices, &track_b, tb.playback));
  OK(select_late(&h, &v, selected(2), &admission, &position, &ring_b, &again));
  CHECK(admission.result == JS_TRACK_ADMITTED && position == 1 && ring_b && !again);
  OK(js_tracks_next(v.tracks, 0, &notice));
  CHECK(notice.type == JS_TRACK_NOTICE_ADDED && notice.track.id == 2);
  /* An app-kind track is selected late without a ring; writing a
   * source-bound track is refused. */
  OK(js_track_notices_add(h.notices, &app, NULL));
  js_track_selection writing = {.id = 3, .write = 1};
  OK(select_late(&h, &v, writing, &admission, &position, &none, &again));
  CHECK(admission.result == JS_TRACK_REFUSED_NOT_WRITABLE);
  OK(select_late(&h, &v, selected(3), &admission, &position, &none, &again));
  CHECK(admission.result == JS_TRACK_ADMITTED && !none && !again);
  OK(js_tracks_next(v.tracks, 0, &notice));
  CHECK(notice.track.id == 3 && notice.track.descriptor_len == 1 && notice.track.descriptor[0] == 1);
  OK(js_playback_reader_create(ring_b, 250 * MS, &reader_b));
  OK(write_block(&ta, 2));
  OK(write_block(&tb, 1));
  js_acquisition_cancellation *cancel = NULL;
  OK(js_acquisition_cancellation_create(&cancel));
  uint64_t hint = 0;
  OK(js_playback_doorbell_wait(doorbell, cancel, UINT64_MAX, &hint));
  CHECK(hint == 3);
  js_audio_block block;
  CHECK(read_block(reader_a, &block) && block.cursor == 1);
  CHECK(read_block(reader_a, &block) && block.cursor == 2);
  CHECK(read_block(reader_b, &block) && block.samples[0] == 1);
  js_acquisition_cancellation_destroy(&cancel);
  js_playback_reader_destroy(&reader_a);
  js_playback_reader_destroy(&reader_b);
  js_playback_ring_destroy(&ring_a);
  js_playback_ring_destroy(&ring_b);
  js_playback_doorbell_destroy(&doorbell);
  detach(&h, &v);
  discard(&ta);
  discard(&tb);
  return 0;
}

static int a_reopen_updates_the_track_and_keeps_the_selection(js_local_connection *a, js_local_connection *b) {
  track t;
  host h;
  viewer v;
  CHECK(!attach_one(a, b, &t, &h, &v));
  js_playback_reader *reader = NULL;
  OK(js_playback_reader_create(v.rings[0], 250 * MS, &reader));
  OK(write_block(&t, 1));
  OK(js_playback_writer_reconfigure(t.writer, &MONO));
  js_track_offer reopened = offer(1, &t, "default");
  OK(js_track_notices_update(h.notices, &reopened));
  js_track_notice notice;
  OK(js_tracks_next(v.tracks, 5000, &notice));
  CHECK(notice.type == JS_TRACK_NOTICE_UPDATED && !memcmp(&notice.track.audio.format, &MONO, sizeof MONO));
  OK(write_block(&t, 2));
  js_audio_block block;
  CHECK(read_block(reader, &block) && block.flags == 0);
  CHECK(read_block(reader, &block) && block.flags == JS_AUDIO_BLOCK_RECONFIGURATION &&
        !memcmp(&block.format, &MONO, sizeof MONO));
  /* Still selected: selecting it again is refused. */
  js_track_admission admission;
  uint32_t position;
  js_playback_ring *ring = NULL;
  js_playback_doorbell *doorbell = NULL;
  OK(select_late(&h, &v, selected(1), &admission, &position, &ring, &doorbell));
  CHECK(admission.result == JS_TRACK_REFUSED_UNAVAILABLE && !ring && !doorbell);
  /* A descriptor the ring cannot hold is not an update. */
  reopened.audio.blocks += 1;
  CHECK(js_track_notices_update(h.notices, &reopened) == JS_STATUS_INVALID_ARGUMENT);
  js_playback_reader_destroy(&reader);
  detach(&h, &v);
  discard(&t);
  return 0;
}

static int removal_ends_the_read_state_cleanly(js_local_connection *a, js_local_connection *b) {
  track t;
  host h;
  viewer v;
  CHECK(!attach_one(a, b, &t, &h, &v));
  js_playback_reader *reader = NULL;
  OK(js_playback_reader_create(v.rings[0], 250 * MS, &reader));
  js_playback_ring_destroy(&v.rings[0]);
  OK(write_block(&t, 1));
  OK(write_block(&t, 2));
  js_track_offer removed = offer(1, &t, "default");
  OK(js_track_notices_remove(h.notices, 1));
  discard(&t);
  js_track_notice notice;
  OK(js_tracks_next(v.tracks, 5000, &notice));
  CHECK(notice.type == JS_TRACK_NOTICE_REMOVED && notice.track.id == 1 && !notice.track.kind);
  /* Blocks already written stay readable, then the ring is quiet. */
  js_audio_block block;
  CHECK(read_block(reader, &block) && block.samples[0] == 1);
  CHECK(read_block(reader, &block) && block.samples[0] == 2);
  CHECK(js_playback_reader_read(reader, &block) == JS_STATUS_EMPTY);
  js_playback_reader_destroy(&reader);
  js_track_admission admission;
  uint32_t position;
  js_playback_ring *ring = NULL;
  js_playback_doorbell *doorbell = NULL;
  OK(select_late(&h, &v, selected(1), &admission, &position, &ring, &doorbell));
  CHECK(admission.result == JS_TRACK_REFUSED_UNKNOWN);
  /* IDs are never reused. */
  track reused;
  OK(create(1, &reused));
  CHECK(js_track_notices_add(h.notices, &removed, reused.playback) == JS_STATUS_INVALID_ARGUMENT);
  discard(&reused);
  /* The consumer's going ends the host's channel. */
  js_tracks_destroy(&v.tracks);
  js_local_connection_destroy(&v.media);
  js_status served = js_track_notices_serve(h.notices, 5000);
  CHECK(served != JS_STATUS_OK && served != JS_STATUS_EMPTY);
  detach(&h, &v);
  return 0;
}

static js_status publish_frame(js_cpu_producer *producer) {
  js_acquired_frame_descriptor frame = {0};
  frame.width = 1, frame.height = 1, frame.stride = 4, frame.pixel_format = JS_PIXEL_FORMAT_BGRA8_UNORM;
  uint64_t cursor = 0;
  return js_cpu_producer_publish(producer, &frame, (const uint8_t *)"rgba", 4, &cursor);
}

static int one_doorbell_wakes_for_video_and_playback(js_local_connection *a, js_local_connection *b) {
  track t;
  OK(create(1, &t));
  js_track_offer video = {.id = 9, .kind = JS_TRACK_KIND_VIDEO, .label = "screen", .direction = JS_TRACK_FROM_SOURCE};
  host h = {a, {video, offer(1, &t, "default")}, {t.playback}, 2, NULL, 0};
  viewer v;
  /* Video is selection position 0 and playback position 1. */
  js_track_selection order[2] = {selected(9), selected(1)};
  CHECK(!attach(&h, b, order, 2, &v));
  CHECK(v.doorbell && !v.rings[0] && v.rings[1]);
  js_cpu_producer_config config = {4, 2, 1, 1, 4, 1024 * 1024, 5000 * MS};
  js_cpu_producer *producer = NULL;
  js_cpu_setup_server *server = NULL;
  js_cpu_acquisition_connection *connection = NULL;
  js_acquisition_consumer *consumer = NULL;
  OK(js_cpu_producer_create(&config, &producer));
  OK(js_cpu_producer_serve_local(producer, &h.connection, &server));
  OK(js_acquisition_cpu_connection_create_local(&v.media, &connection));
  OK(js_acquisition_cpu_attach(connection, 1, &consumer));
  js_acquisition_cancellation *cancel = NULL;
  OK(js_acquisition_cancellation_create(&cancel));
  uint64_t hint = 0;
  CHECK(js_playback_doorbell_wait(v.doorbell, cancel, 10 * MS, &hint) == JS_STATUS_TIMEOUT);
  OK(publish_frame(producer));
  OK(js_playback_doorbell_wait(v.doorbell, cancel, 5000 * MS, &hint));
  CHECK(hint == 1);
  OK(write_block(&t, 1));
  OK(js_playback_doorbell_wait(v.doorbell, cancel, 5000 * MS, &hint));
  CHECK(hint == 2);
  OK(publish_frame(producer));
  OK(write_block(&t, 2));
  OK(js_playback_doorbell_wait(v.doorbell, cancel, UINT64_MAX, &hint));
  CHECK(hint == 3);
  /* Cursors stay authoritative. */
  js_acquired_frame *frame = NULL;
  js_acquisition_range range;
  js_acquired_frame_descriptor described;
  OK(js_acquisition_acquire(consumer, JS_ACQUIRE_LATEST, 0, &frame, &range));
  OK(js_acquired_frame_describe(frame, &described));
  CHECK(described.cursor == 2);
  OK(js_acquired_frame_release(&frame));
  js_playback_reader *reader = NULL;
  OK(js_playback_reader_create(v.rings[1], 250 * MS, &reader));
  js_audio_block block;
  CHECK(read_block(reader, &block) && block.samples[0] == 1);
  js_playback_reader_destroy(&reader);
  js_acquisition_cancellation_destroy(&cancel);
  js_acquisition_consumer_destroy(&consumer);
  js_acquisition_cpu_connection_destroy(&connection);
  js_cpu_setup_server_destroy(&server);
  OK(js_cpu_producer_destroy(&producer));
  detach(&h, &v);
  discard(&t);
  return 0;
}

typedef int (*scenario)(js_local_connection *, js_local_connection *);
static const scenario SCENARIOS[] = {
    offer_carries_the_descriptor_and_settings_floor_the_depth,
    writes_continue_without_readers_and_never_block,
    each_consumer_starts_at_cursor_minus_its_latency_target,
    underruns_are_counted_locally,
    a_lapped_reader_resynchronizes_with_a_gap,
    discontinuity_and_reconfiguration_mark_exact_samples,
    the_doorbell_hints_changed_tracks,
    a_track_added_after_attach_is_selected_late,
    a_reopen_updates_the_track_and_keeps_the_selection,
    removal_ends_the_read_state_cleanly,
    one_doorbell_wakes_for_video_and_playback,
};

/* Run scenario `index` on a connected pair: 0 on success, the failing line,
 * or -1 past the last scenario. */
int jackstay_c_playback_scenario(unsigned index, js_local_connection *host, js_local_connection *peer) {
  if (js_abi_version() != JS_ABI_VERSION) return __LINE__;
  if (index >= sizeof SCENARIOS / sizeof SCENARIOS[0]) return -1;
  return SCENARIOS[index](host, peer);
}
