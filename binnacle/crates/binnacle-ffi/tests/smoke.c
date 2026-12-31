/* Drives one Grid through the C API the way wheelhouse does. */

#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "binnacle.h"

#define CHECK(cond)                                                        \
  do {                                                                     \
    if (!(cond)) {                                                         \
      fprintf(stderr, "%s:%d: check failed: %s\n", __FILE__, __LINE__,     \
              #cond);                                                      \
      exit(1);                                                             \
    }                                                                      \
  } while (0)

/* The Table Source: row Keys are 1000 + Position, column Keys 2000 +
 * Position; once sorted descending the 100 rows are in reverse. */
static int reversed = 0;

static uint64_t row_key(uint64_t position) {
  return 1000 + (reversed ? 99 - position : position);
}

static void fill(BinnacleGrid *grid, const BinnacleWindowRequests *requests) {
  for (uint32_t axis = 0; axis < 2; axis++) {
    const BinnacleWindowRequest *r = &requests->axes[axis];
    if (!r->requested) continue;
    uint64_t keys[64];
    size_t len = (size_t)(r->end - r->start);
    CHECK(len <= 64);
    for (size_t i = 0; i < len; i++)
      keys[i] = axis == BINNACLE_ROWS ? row_key(r->start + i) : 2000 + r->start + i;
    CHECK(binnacle_grid_set_window(grid, axis, r->start, keys, len));
  }
}

static BinnacleAction action(uint32_t kind) {
  BinnacleAction a = {.size = sizeof a, .kind = kind};
  return a;
}

static int act(BinnacleGrid *grid, uint32_t kind) {
  BinnacleAction a = action(kind);
  return binnacle_grid_action(grid, &a);
}

static int move_focus(BinnacleGrid *grid, uint32_t axis, uint32_t by, uint32_t forward) {
  BinnacleAction a = action(BINNACLE_ACTION_MOVE_FOCUS);
  a.args.move_focus = (BinnacleMoveFocus){.axis = axis, .by = by, .forward = forward};
  return binnacle_grid_action(grid, &a);
}

static int scroll_to(BinnacleGrid *grid, uint32_t axis, double fraction) {
  BinnacleAction a = action(BINNACLE_ACTION_SCROLL_TO);
  a.args.scroll_to = (BinnacleScrollTo){.axis = axis, .fraction = fraction};
  return binnacle_grid_action(grid, &a);
}

static int type_text(BinnacleGrid *grid, const uint8_t *text, size_t len) {
  BinnacleAction a = action(BINNACLE_ACTION_TYPE_TEXT);
  a.args.type_text = (BinnacleText){text, len};
  return binnacle_grid_action(grid, &a);
}

static BinnaclePointerEvent at(uint32_t kind, float x, float y, uint32_t modifiers) {
  BinnaclePointerEvent e = {.kind = kind, .x = x, .y = y,
                            .button = BINNACLE_BUTTON_PRIMARY,
                            .modifiers = modifiers, .clicks = 1};
  return e;
}

static void click(BinnacleGrid *grid, float x, float y, uint32_t modifiers) {
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_DOWN, x, y, modifiers)));
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_UP, x, y, modifiers)));
}

/* Drains the queue, returning a bit per Effect kind seen. */
static uint32_t drain(BinnacleGrid *grid, BinnacleEffect *last_focus) {
  uint32_t seen = 0;
  BinnacleEffect effect;
  while (binnacle_grid_poll_effect(grid, &effect)) {
    seen |= 1u << effect.kind;
    if (effect.kind == BINNACLE_EFFECT_FOCUS_CHANGED) *last_focus = effect;
  }
  return seen;
}

static void frame(BinnacleGrid *grid, BinnacleSnapshot *snap) {
  BinnacleWindowRequests requests;
  CHECK(binnacle_grid_begin_frame(grid, 40, 6, &requests));
  fill(grid, &requests);
  CHECK(binnacle_grid_snapshot(grid, snap));
}

/* The grouping layer over a backend the host answers: rows grouped by
 * field 2002 into "a" (3 Leaves) and "b" (2), closed. */
static void group_layer(void) {
  CHECK(binnacle_group_layer_new(2, 0) == NULL);
  BinnacleGroupLayer *layer = binnacle_group_layer_new(0, 0);
  CHECK(layer != NULL);
  BinnacleLevel level = {.kind = BINNACLE_LEVEL_FIELD, .field = 2002,
                         .subtotal = BINNACLE_PLACEMENT_OFF};
  BinnacleAggregateValue count = {.aggregate = {(const uint8_t *)"count", 5}};
  BinnacleViewSpec spec = {.has_grouping = 1};
  spec.grouping.axes[BINNACLE_ROWS].levels = &level;
  spec.grouping.axes[BINNACLE_ROWS].levels_len = 1;
  spec.grouping.values = &count;
  spec.grouping.values_len = 1;
  CHECK(binnacle_group_layer_request_view(layer, &spec));
  CHECK(binnacle_group_layer_grouped(layer, BINNACLE_ROWS));
  CHECK(!binnacle_group_layer_grouped(layer, BINNACLE_COLS));

  /* The first batch asks for the top groups. */
  BinnacleGroupBatch batch;
  CHECK(binnacle_group_layer_poll_batch(layer, &batch));
  CHECK(batch.scope.levels_len == 1 && batch.scope.levels[0] == 2002);
  CHECK(batch.scope.values_len == 1 && !batch.scope.values[0].has_field);
  CHECK(batch.requests_len >= 1);
  BinnacleFigure three = {.kind = BINNACLE_FIGURE_NUMBER, .number = 3};
  BinnacleFigure two = {.kind = BINNACLE_FIGURE_NUMBER, .number = 2};
  BinnacleGroupRow rows[2] = {
      {.value = {.text = {(const uint8_t *)"a", 1}}, .children = 3, .figures = &three,
       .figures_len = 1},
      {.value = {.text = {(const uint8_t *)"b", 1}}, .children = 2, .figures = &two,
       .figures_len = 1},
  };
  for (size_t i = 0; i < batch.requests_len; i++) {
    const BinnacleGroupRequest *q = &batch.requests[i];
    CHECK(q->want == BINNACLE_WANT_GROUPS && q->path_len == 0);
    BinnacleGroupAnswer answer = {.stamp = batch.stamp, .has_id = 1, .id = q->id,
                                  .body = BINNACLE_BODY_GROUPS, .total = 2, .groups = rows,
                                  .groups_len = 2};
    CHECK(binnacle_group_layer_answer(layer, &answer));
    answer.body = 9;
    CHECK(!binnacle_group_layer_answer(layer, &answer));
  }

  /* The spec is applied, and the two closed groups are the rows. */
  BinnacleGroupViewed viewed;
  CHECK(binnacle_group_layer_poll_viewed(layer, &viewed));
  CHECK(viewed.applied.has_grouping && viewed.applied.grouping.axes[BINNACLE_ROWS].levels_len == 1);
  uint64_t n = 0;
  CHECK(binnacle_group_layer_count(layer, BINNACLE_ROWS, &n) && n == 2);
  const BinnacleGroupItem *items;
  size_t len;
  CHECK(binnacle_group_layer_window(layer, BINNACLE_ROWS, 0, 2, &items, &len) && len == 2);
  CHECK(items[0].outline.kind == BINNACLE_ITEM_GROUP);
  CHECK(items[0].outline.open == BINNACLE_OPEN_STATE_CLOSED);
  CHECK(items[1].outline.value.text.len == 1 && memcmp(items[1].outline.value.text.data, "b", 1) == 0);
  BinnacleGroupSummary summary;
  CHECK(binnacle_group_layer_summary(layer, items[0].key, &summary));
  CHECK(summary.kind == BINNACLE_ITEM_GROUP && summary.children == 3);
  CHECK(summary.path_len == 1 && summary.path[0].field == 2002);
  CHECK(summary.figures_len == 1 && summary.figures[0].kind == BINNACLE_FIGURE_NUMBER);
  CHECK(summary.figures[0].number == 3);
  CHECK(binnacle_group_layer_held(layer) == 2);

  /* An edit moves a Leaf from "b" to "a": the figures go pending at once,
   * the rows say to redraw, and the backend's answers bring them back. */
  CHECK(binnacle_group_layer_refigure(layer));
  CHECK(binnacle_group_layer_summary(layer, items[0].key, &summary));
  CHECK(summary.figures_len == 0 && summary.children == 3);
  BinnacleGroupNotice change;
  CHECK(!binnacle_group_layer_poll_change(layer, NULL));
  CHECK(binnacle_group_layer_poll_change(layer, &change));
  CHECK(change.axis == BINNACLE_ROWS && change.notice == BINNACLE_NOTICE_CONTENT_CHANGED);
  while (binnacle_group_layer_poll_change(layer, &change)) {}
  CHECK(binnacle_group_layer_poll_batch(layer, &batch));
  BinnacleFigure four = {.kind = BINNACLE_FIGURE_NUMBER, .number = 4};
  BinnacleFigure one = {.kind = BINNACLE_FIGURE_NUMBER, .number = 1};
  BinnacleFigure five = {.kind = BINNACLE_FIGURE_NUMBER, .number = 5};
  for (size_t i = 0; i < batch.requests_len; i++) {
    const BinnacleGroupRequest *q = &batch.requests[i];
    CHECK(q->want == BINNACLE_WANT_TOTAL);
    const BinnacleFigure *figure = &five;
    if (q->path_len == 1) figure = q->path[0].value.text.data[0] == 'a' ? &four : &one;
    BinnacleGroupAnswer answer = {.stamp = batch.stamp, .has_id = 1, .id = q->id,
                                  .path = q->path, .path_len = q->path_len,
                                  .body = BINNACLE_BODY_TOTAL, .figures = figure,
                                  .figures_len = 1};
    CHECK(binnacle_group_layer_answer(layer, &answer));
  }
  CHECK(binnacle_group_layer_poll_change(layer, &change));
  CHECK(change.notice == BINNACLE_NOTICE_CONTENT_CHANGED);
  CHECK(binnacle_group_layer_summary(layer, items[0].key, &summary));
  CHECK(summary.figures_len == 1 && summary.figures[0].number == 4);
  CHECK(binnacle_group_layer_count(layer, BINNACLE_ROWS, &n) && n == 2);

  binnacle_group_layer_free(layer);
  binnacle_group_layer_free(NULL);
  CHECK(binnacle_group_layer_held(NULL) == 0);
}

/* A fresh Grid over the same table, unsorted: focus, reveal and picks by
 * Key, for Keys in the Window and outside it. */
static BinnacleGrid *fresh(BinnacleSnapshot *snap) {
  BinnacleAxisConfig rows = {.count = 100, .default_size = 1, .header = 1, .gap = 0};
  BinnacleAxisConfig cols = {.count = 10, .default_size = 8, .header = 4, .gap = 1};
  BinnacleGrid *grid = binnacle_grid_new(rows, cols);
  CHECK(grid != NULL);
  reversed = 0;
  frame(grid, snap);
  return grid;
}

static BinnacleText c_text(const char *s) {
  BinnacleText t = {(const uint8_t *)s, strlen(s)};
  return t;
}

static int load(BinnacleGrid *grid, const BinnacleNames *names, const char *json) {
  return binnacle_grid_load_layout(grid, names, (const uint8_t *)json, strlen(json));
}

/* A Layout through JSON: the host names rows 0 and 1 and columns 0 to 3 by
 * ID; a version 1 layout loads, a column it names that the host does not is
 * skipped, and the save puts it back. Saved and loaded again, it saves the
 * same. Then an order asks for a move, which the source refuses. */
/* Whether text holds part. */
static int has(BinnacleText text, const char *part) {
  size_t n = strlen(part);
  for (size_t i = 0; i + n <= text.len; i++) {
    if (memcmp(text.data + i, part, n) == 0) return 1;
  }
  return 0;
}

static void layout(void) {
  BinnacleSnapshot snap;
  BinnacleGrid *grid = fresh(&snap);
  const BinnacleAxisSnapshot *c = &snap.axes[BINNACLE_COLS];
  BinnacleEffect effect;
  /* IDs as JSON: rows by a key of two values, columns by name. */
  BinnacleNamedKey rows[] = {{c_text("[\"r\",0]"), 1000}, {c_text("[\"r\",1]"), 1001}};
  BinnacleNamedKey cols[] = {{c_text("\"c0\""), 2000}, {c_text("\"c1\""), 2001},
                             {c_text("\"c2\""), 2002}, {c_text("\"c3\""), 2003}};
  BinnacleNames names = {{{rows, 2}, {cols, 4}}};

  CHECK(!load(grid, &names, "{\"version\":4}"));
  CHECK(!load(grid, &names, "not a layout"));
  CHECK(!load(grid, &names, "{\"version\":2,\"oder\":{}}"));
  CHECK(load(grid, &names,
             "{\"version\":1,"
             "\"pins\":{\"rows\":{\"leading\":[[\"r\",1]],\"trailing\":[]},"
             "\"cols\":{\"leading\":[\"c2\",\"gone\"],\"trailing\":[]}},"
             "\"sizes\":{\"rows\":[],\"cols\":[[\"c3\",12],[\"gone\",5]]},"
             "\"bands\":{\"rows\":2,\"cols\":6}}"));
  while (binnacle_grid_poll_effect(grid, &effect)) {}
  frame(grid, &snap);
  CHECK(c->leading_pins_len == 1 && c->leading_pins[0] == 2002);
  CHECK(snap.axes[BINNACLE_ROWS].leading_pins_len == 1);
  CHECK(snap.axes[BINNACLE_ROWS].header == 2 && c->header == 6);
  BinnacleSizeOverrides overrides;
  CHECK(binnacle_grid_size_overrides(grid, BINNACLE_COLS, &overrides));
  CHECK(overrides.len == 1 && overrides.keys[0] == 2003 && overrides.sizes[0] == 12);

  static const char saved[] =
      "{\"version\":3,\"view\":{"
      "\"rows\":{\"filter\":{\"quick\":null,\"conditions\":[]},\"sort\":[],\"hidden\":[]},"
      "\"cols\":{\"filter\":{\"quick\":null,\"conditions\":[]},\"sort\":[],\"hidden\":[]},"
      "\"grouping\":null},"
      "\"pins\":{\"rows\":{\"leading\":[[\"r\",1]],\"trailing\":[]},"
      "\"cols\":{\"leading\":[\"c2\",\"gone\"],\"trailing\":[]}},"
      "\"sizes\":{\"rows\":[],\"cols\":[[\"c3\",12],[\"gone\",5]]},"
      "\"bands\":{\"rows\":2,\"cols\":6}}";
  BinnacleText out;
  CHECK(!binnacle_grid_save_layout(grid, &names, NULL));
  CHECK(binnacle_grid_save_layout(grid, &names, &out));
  CHECK(out.len == strlen(saved) && memcmp(out.data, saved, out.len) == 0);

  BinnacleSnapshot again_snap;
  BinnacleGrid *again = fresh(&again_snap);
  CHECK(binnacle_grid_load_layout(again, &names, out.data, out.len));
  while (binnacle_grid_poll_effect(again, &effect)) {}
  frame(again, &again_snap);
  CHECK(binnacle_grid_save_layout(again, &names, &out));
  CHECK(out.len == strlen(saved) && memcmp(out.data, saved, out.len) == 0);
  binnacle_grid_free(again);

  /* The order moves columns 3 and 1 to the front, one move. */
  CHECK(load(grid, &names, "{\"version\":2,\"order\":{\"cols\":[\"c3\",\"c1\"]}}"));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_MOVE_REQUESTED && effect.axis == BINNACLE_COLS);
  CHECK(effect.to == 0 && effect.keys_len == 2);
  CHECK(effect.keys[0] == 2003 && effect.keys[1] == 2001);
  CHECK(!binnacle_grid_poll_effect(grid, &effect));
  const char *no = "Not now";
  CHECK(binnacle_grid_move_answered(grid, (const uint8_t *)no, strlen(no)));
  frame(grid, &snap);
  CHECK(snap.has_move_refusal && snap.move_refusal_axis == BINNACLE_COLS);
  /* Refused, the order is still saved as loaded. */
  static const char order[] = "\"order\":{\"cols\":[\"c3\",\"c1\"]}";
  CHECK(binnacle_grid_save_layout(grid, &names, &out));
  CHECK(has(out, order));

  /* Made, it is the columns' arrangement, saved with no layout loaded
   * that names it. */
  CHECK(load(grid, &names, "{\"version\":2,\"order\":{\"cols\":[\"c3\",\"c1\"]}}"));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(binnacle_grid_move_answered(grid, NULL, 0));
  CHECK(load(grid, &names, "{\"version\":2}"));
  CHECK(binnacle_grid_save_layout(grid, &names, &out));
  CHECK(has(out, order));

  binnacle_grid_free(grid);
}

static void by_key(void) {
  BinnacleSnapshot snap;
  BinnacleGrid *grid = fresh(&snap);
  const BinnacleAxisSnapshot *r = &snap.axes[BINNACLE_ROWS];
  BinnacleEffect effect;

  /* Row 40 is outside the Window: the Grid asks where it is, then scrolls
   * it to the top. Row 42, in view, needs no scroll. */
  CHECK(!binnacle_grid_reveal(grid, BINNACLE_ROWS, 1040, 2));
  CHECK(binnacle_grid_reveal(grid, BINNACLE_ROWS, 1040, BINNACLE_ALIGN_START));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_LOCATE && effect.key == 1040);
  CHECK(binnacle_grid_located(grid, BINNACLE_ROWS, 1040, BINNACLE_LOCATED_FOUND, 40));
  frame(grid, &snap);
  CHECK(r->anchor.position == 40 && !snap.has_focus);
  CHECK(binnacle_grid_reveal(grid, BINNACLE_ROWS, 1042, BINNACLE_ALIGN_NEAREST));
  frame(grid, &snap);
  CHECK(r->anchor.position == 40);
  /* Nearest scrolls row 3 just into view at the top. */
  CHECK(binnacle_grid_reveal(grid, BINNACLE_ROWS, 1003, BINNACLE_ALIGN_NEAREST));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(binnacle_grid_located(grid, BINNACLE_ROWS, 1003, BINNACLE_LOCATED_FOUND, 3));
  frame(grid, &snap);
  CHECK(r->anchor.position == 3);

  /* Focus on row 70, column 1: found, then focused and shown. */
  CHECK(binnacle_grid_focus(grid, 1070, 2001));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_LOCATE && effect.key == 1070);
  CHECK(binnacle_grid_located(grid, BINNACLE_ROWS, 1070, BINNACLE_LOCATED_FOUND, 70));
  while (binnacle_grid_poll_effect(grid, &effect)) {}
  frame(grid, &snap);
  CHECK(snap.has_focus && r->focus.position == 70 && r->focus.key == 1070);
  CHECK(snap.axes[BINNACLE_COLS].focus.key == 2001);
  CHECK(snap.has_focus_rect && snap.focus_rect.y >= 1 && snap.focus_rect.y + 1 <= 6);

  /* Picks by Key, in view or not, listed in Key order. */
  const BinnacleAxisSnapshot *c = &snap.axes[BINNACLE_COLS];
  CHECK(!binnacle_grid_pick(grid, 2, 1001));
  CHECK(binnacle_grid_pick(grid, BINNACLE_ROWS, 1090));
  CHECK(binnacle_grid_pick(grid, BINNACLE_ROWS, 1069));
  CHECK(binnacle_grid_pick(grid, BINNACLE_COLS, 2003));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_SELECTION_CHANGED);
  CHECK(!binnacle_grid_poll_effect(grid, &effect));
  frame(grid, &snap);
  CHECK(r->picked_len == 2 && r->picked[0] == 1069 && r->picked[1] == 1090);
  CHECK(c->picked_len == 1 && c->picked[0] == 2003);
  /* Row 69, just above the focused row, draws selected across. */
  size_t picked_row = r->strip_len;
  for (size_t i = 0; i < r->strip_len; i++)
    if (r->strip[i].key == 1069) picked_row = i;
  CHECK(picked_row < r->strip_len);
  CHECK(snap.cell_states[picked_row * c->strip_len] & BINNACLE_CELL_SELECTED);
  CHECK(binnacle_grid_unpick(grid, BINNACLE_ROWS, 1090));
  CHECK(binnacle_grid_clear_picks(grid, BINNACLE_COLS));
  frame(grid, &snap);
  CHECK(r->picked_len == 1 && r->picked[0] == 1069 && c->picked_len == 0);

  binnacle_grid_free(grid);
}

static BinnacleText ctext(const char *s) {
  BinnacleText t = {(const uint8_t *)s, strlen(s)};
  return t;
}

static int text_is(BinnacleText t, const char *s) {
  return t.len == strlen(s) && memcmp(t.data, s, t.len) == 0;
}

/* A copy of a cell's text and what it says of its value, to compare once
 * the next call has let its pointers go. */
typedef struct {
  char text[128];
  uint32_t align, style, kind;
} Drawn;

static Drawn drawn(const BinnacleCell *cell) {
  Drawn d = {.align = cell->align, .style = cell->style, .kind = cell->value.kind};
  CHECK(cell->text.len < sizeof d.text);
  memcpy(d.text, cell->text.data, cell->text.len);
  return d;
}

static int same_drawn(Drawn a, Drawn b) {
  return strcmp(a.text, b.text) == 0 && a.align == b.align && a.style == b.style &&
         a.kind == b.kind;
}

/* A Described Table fed a recorded rows stream through C, as a native
 * renderer draws it. */
static void described(const char *path) {
  BinnacleText table = ctext("hosts");
  CHECK(binnacle_described_source_new(table, ctext(""), NULL, 0) == NULL);
  BinnacleDescribedSource *src = binnacle_described_source_new(table, ctext("flotilla"), NULL, 0);
  CHECK(src != NULL);
  BinnacleWatchRequest request;
  CHECK(binnacle_described_source_poll_request(src, &request));
  CHECK(request.kind == BINNACLE_REQUEST_OPEN_WATCH && request.limit == 10000);
  const char *prefix = "/tables/hosts/rows?watch&limit=10000&namespace=flotilla";
  CHECK(request.target.len >= strlen(prefix));
  CHECK(memcmp(request.target.data, prefix, strlen(prefix)) == 0);
  CHECK(text_is(request.namespace_name, "flotilla") && request.wheres_len == 0);
  CHECK(!binnacle_described_source_poll_request(src, &request));

  BinnacleAxisConfig rows = {.count = 0, .default_size = 1, .header = 1, .gap = 0};
  BinnacleAxisConfig cols = {.count = 0, .default_size = 10, .header = 1, .gap = 0};
  BinnacleGrid *grid = binnacle_grid_new(rows, cols);
  CHECK(grid != NULL);

  FILE *f = fopen(path, "rb");
  CHECK(f != NULL);
  CHECK(fseek(f, 0, SEEK_END) == 0);
  long size = ftell(f);
  CHECK(size > 0);
  CHECK(fseek(f, 0, SEEK_SET) == 0);
  uint8_t *bytes = malloc((size_t)size);
  CHECK(bytes != NULL && fread(bytes, 1, (size_t)size, f) == (size_t)size);
  fclose(f);
  BinnacleWindowRequests requests;
  BinnacleSnapshot snap;
  for (size_t start = 0, i = 0; i <= (size_t)size; i++) {
    if (i < (size_t)size && bytes[i] != '\n') continue;
    if (i > start) CHECK(binnacle_described_source_receive(src, grid, BINNACLE_ENCODING_NDJSON,
                                                           bytes + start, i - start));
    start = i + 1;
    CHECK(binnacle_described_source_pump(src, grid));
    CHECK(binnacle_grid_begin_frame(grid, 1000, 20, &requests));
    CHECK(binnacle_described_source_fill(src, grid, &requests));
  }
  free(bytes);
  CHECK(binnacle_grid_snapshot(grid, &snap));

  BinnacleDescribedStatus status;
  CHECK(binnacle_described_source_status(src, &status));
  CHECK(status.described && status.synced && !status.partial && status.rows == 1);
  uint64_t n;
  CHECK(binnacle_described_source_count(src, BINNACLE_ROWS, &n) && n == 1);
  CHECK(binnacle_described_source_count(src, BINNACLE_COLS, &n) && n == 11);
  CHECK(!binnacle_described_source_count(src, 2, &n));

  /* The only row, and the columns by their fields' names. */
  const BinnacleAxisSnapshot *r = &snap.axes[BINNACLE_ROWS];
  const BinnacleAxisSnapshot *c = &snap.axes[BINNACLE_COLS];
  CHECK(r->strip_len == 1 && r->strip[0].has_key);
  uint64_t row = r->strip[0].key;
  CHECK(c->strip_len == 11);
  uint64_t name = 0, deleted = 0, created = 0;
  BinnacleColumnInfo info = {.size = sizeof info};
  for (size_t i = 0; i < c->strip_len; i++) {
    CHECK(binnacle_described_column(src, c->strip[i].key, &info));
    if (text_is(info.name, "metadata.name")) name = info.key;
    if (text_is(info.name, "metadata.deletionTimestamp")) deleted = info.key;
    if (text_is(info.name, "metadata.creationTimestamp")) created = info.key;
  }
  CHECK(name && deleted && created);

  BinnacleCell cell = {.size = sizeof cell};
  CHECK(binnacle_described_cell(src, row, name, &cell));
  CHECK(text_is(cell.text, "d783f8a7-6b6f-44a9-bd04-5e6e2d43f878"));
  CHECK(cell.value.kind == BINNACLE_TYPED_TEXT && cell.style == 0);
  CHECK(text_is(cell.value.data.text, "d783f8a7-6b6f-44a9-bd04-5e6e2d43f878"));
  Drawn drawn_name = drawn(&cell);
  CHECK(binnacle_described_cell(src, row, deleted, &cell));
  CHECK(cell.value.kind == BINNACLE_TYPED_NULL && cell.style == BINNACLE_STYLE_DIM);
  Drawn drawn_deleted = drawn(&cell);
  CHECK(binnacle_described_cell(src, row, created, &cell));
  CHECK(cell.value.kind == BINNACLE_TYPED_DATETIME);
  Drawn drawn_created = drawn(&cell);
  /* A Key no row or column has: no such cell. */
  CHECK(binnacle_described_cell(src, row ^ 1, name, &cell) && cell.value.kind == BINNACLE_TYPED_NONE);
  CHECK(binnacle_described_cell(src, row, 7, &cell) && cell.value.kind == BINNACLE_TYPED_NONE);

  CHECK(binnacle_described_column(src, name, &info));
  CHECK(info.has_title && text_is(info.title, "Name") && text_is(info.header, "Name"));
  CHECK((info.role_bits & BINNACLE_ROLE_KEY) && info.roles_len == 1 && text_is(info.roles[0], "key"));
  CHECK(text_is(info.type_name, "string") && info.value_kind == BINNACLE_TYPED_TEXT);
  CHECK(!info.nullable && !info.has_unit && !info.has_reference);
  CHECK(!binnacle_described_column(src, 7, &info));

  BinnacleText json;
  CHECK(binnacle_described_property(src, name, ctext("whereOperators"), &json));
  CHECK(text_is(json, "[\"==\"]"));
  CHECK(!binnacle_described_property(src, name, ctext("noSuchProperty"), &json));

  /* The one row by three columns at once reads as each cell alone. */
  uint64_t row_keys[] = {row};
  uint64_t col_keys[] = {name, deleted, created};
  BinnacleCell cells[3];
  for (size_t i = 0; i < 3; i++) cells[i].size = sizeof cells[i];
  CHECK(binnacle_described_cells(src, row_keys, 1, col_keys, 3, cells, 3));
  CHECK(same_drawn(drawn(&cells[0]), drawn_name));
  CHECK(same_drawn(drawn(&cells[1]), drawn_deleted));
  CHECK(same_drawn(drawn(&cells[2]), drawn_created));
  CHECK(!binnacle_described_cells(src, row_keys, 1, col_keys, 3, cells, 2));

  /* Refusals change nothing. */
  const char *malformed = "{\"type\":\"rows\",\"rows\":[";
  CHECK(!binnacle_described_source_receive(src, grid, BINNACLE_ENCODING_NDJSON,
                                           (const uint8_t *)malformed, strlen(malformed)));
  const char *synced = "{\"type\":\"synced\"}";
  CHECK(!binnacle_described_source_receive(src, grid, 99, (const uint8_t *)synced, strlen(synced)));
  CHECK(!binnacle_described_source_receive(NULL, grid, BINNACLE_ENCODING_NDJSON,
                                           (const uint8_t *)synced, strlen(synced)));
  CHECK(!binnacle_described_source_receive(src, NULL, BINNACLE_ENCODING_NDJSON,
                                           (const uint8_t *)synced, strlen(synced)));
  cell.size = sizeof cell - 1;
  CHECK(!binnacle_described_cell(src, row, name, &cell));
  cells[1].size = sizeof cells[1] - 1;
  CHECK(!binnacle_described_cells(src, row_keys, 1, col_keys, 3, cells, 3));
  info.size = sizeof info - 1;
  CHECK(!binnacle_described_column(src, name, &info));
  CHECK(!binnacle_described_cell(src, row, name, NULL));
  CHECK(binnacle_described_source_count(src, BINNACLE_ROWS, &n) && n == 1);

  CHECK(binnacle_described_source_ended(src, grid));
  CHECK(!binnacle_described_source_refused(src, 403));
  binnacle_described_source_free(src);
  binnacle_described_source_free(NULL);
  binnacle_grid_free(grid);
}

/* One frame of a Described Table: pump, begin, fill. */
static void described_frame(BinnacleDescribedSource *src, BinnacleGrid *grid) {
  BinnacleWindowRequests requests;
  CHECK(binnacle_described_source_pump(src, grid));
  CHECK(binnacle_grid_begin_frame(grid, 1000, 20, &requests));
  CHECK(binnacle_described_source_fill(src, grid, &requests));
}

static void described_line(BinnacleDescribedSource *src, BinnacleGrid *grid, const char *line) {
  CHECK(binnacle_described_source_receive(src, grid, BINNACLE_ENCODING_NDJSON,
                                          (const uint8_t *)line, strlen(line)));
  described_frame(src, grid);
}

/* How many rows the quick filter on text keeps. */
static uint64_t kept_by(BinnacleDescribedSource *src, BinnacleGrid *grid, const char *text) {
  BinnacleTextQuery query = {.text = ctext(text), .searched = BINNACLE_SEARCHED_SHOWN};
  CHECK(binnacle_grid_set_quick_filter(grid, BINNACLE_ROWS, &query));
  described_frame(src, grid);
  uint64_t n;
  CHECK(binnacle_described_source_count(src, BINNACLE_ROWS, &n));
  return n;
}

/* One offset draws a date and matches it: a datetime with no time role,
 * 22:30 UTC, draws 23:30 at +3600, the quick filter keeps it by 23:30 and
 * not 22:30, and its Distinct Value reads 23:30. */
static void described_zone(void) {
  BinnacleDescribedSource *src =
      binnacle_described_source_new(ctext("events"), ctext("flotilla"), NULL, 0);
  CHECK(src != NULL);
  CHECK(binnacle_described_source_new(ctext(""), ctext("flotilla"), NULL, 0) == NULL);
  BinnacleAxisConfig rows = {.count = 0, .default_size = 1, .header = 1, .gap = 0};
  BinnacleAxisConfig cols = {.count = 0, .default_size = 10, .header = 1, .gap = 0};
  BinnacleGrid *grid = binnacle_grid_new(rows, cols);
  BinnacleGrid *other = binnacle_grid_new(rows, cols);
  CHECK(grid != NULL && other != NULL);
  described_line(src, grid,
                 "{\"type\":\"table\",\"table\":\"events\",\"schema\":{\"fields\":["
                 "{\"name\":\"name\",\"type\":\"string\",\"roles\":[\"key\"]},"
                 "{\"name\":\"at\",\"type\":\"datetime\"}],\"primaryKey\":[\"name\"]}}");
  described_line(src, grid,
                 "{\"type\":\"rows\",\"rows\":[{\"name\":\"a\",\"at\":\"2026-07-27T22:30:00Z\"}]}");
  described_line(src, grid, "{\"type\":\"synced\"}");
  /* Only the Grid this source drives. */
  CHECK(!binnacle_described_source_set_utc_offset(src, other, 3600));
  CHECK(!binnacle_described_source_pump(src, other));
  CHECK(binnacle_described_source_set_utc_offset(src, grid, 3600));
  described_frame(src, grid);

  BinnacleSnapshot snap;
  CHECK(binnacle_grid_snapshot(grid, &snap));
  const BinnacleAxisSnapshot *r = &snap.axes[BINNACLE_ROWS];
  const BinnacleAxisSnapshot *c = &snap.axes[BINNACLE_COLS];
  CHECK(r->strip_len == 1 && c->strip_len == 2);
  uint64_t row = r->strip[0].key, at = 0;
  BinnacleColumnInfo info = {.size = sizeof info};
  for (size_t i = 0; i < c->strip_len; i++) {
    CHECK(binnacle_described_column(src, c->strip[i].key, &info));
    if (text_is(info.name, "at")) at = info.key;
  }
  CHECK(at && info.role_bits == 0);
  BinnacleCell cell = {.size = sizeof cell};
  CHECK(binnacle_described_cell(src, row, at, &cell));
  CHECK(text_is(cell.text, "2026-07-27 23:30"));
  BinnacleDistinct distinct;
  CHECK(binnacle_described_distinct(src, grid, at, ctext(""), 10, &distinct));
  CHECK(distinct.values_len == 1 && text_is(distinct.values[0].text, "2026-07-27 23:30"));
  CHECK(kept_by(src, grid, "23:30") == 1);
  CHECK(kept_by(src, grid, "22:30") == 0);

  binnacle_described_source_free(src);
  binnacle_grid_free(grid);
  binnacle_grid_free(other);
}

/* A table whose description names its subject: its kind and the column of
 * each row's address, which is an ordinary column; a row with a null address
 * has none, as has every row of a table naming no subject. */
static void described_subject(void) {
  BinnacleDescribedSource *src =
      binnacle_described_source_new(ctext("convoys"), ctext("flotilla"), NULL, 0);
  CHECK(src != NULL);
  BinnacleAxisConfig rows = {.count = 0, .default_size = 1, .header = 1, .gap = 0};
  BinnacleAxisConfig cols = {.count = 0, .default_size = 10, .header = 1, .gap = 0};
  BinnacleGrid *grid = binnacle_grid_new(rows, cols);
  CHECK(grid != NULL);
  BinnacleText kind;
  uint64_t col;
  CHECK(!binnacle_described_source_subject(src, &kind, &col));
  described_line(src, grid,
                 "{\"type\":\"table\",\"table\":\"convoys\",\"schema\":{\"fields\":["
                 "{\"name\":\"id\",\"type\":\"integer\"},"
                 "{\"name\":\"address\",\"type\":\"string\"}],\"primaryKey\":[\"id\"],"
                 "\"subject\":{\"kind\":\"convoy\",\"field\":\"address\"}}}");
  described_line(src, grid,
                 "{\"type\":\"rows\",\"rows\":[{\"id\":1,\"address\":\"wheelhouse/c1\"},"
                 "{\"id\":2,\"address\":null}]}");
  described_line(src, grid, "{\"type\":\"synced\"}");

  CHECK(binnacle_described_source_subject(src, &kind, &col));
  CHECK(text_is(kind, "convoy"));
  BinnacleColumnInfo info = {.size = sizeof info};
  CHECK(binnacle_described_column(src, col, &info) && text_is(info.name, "address"));
  CHECK(!binnacle_described_source_subject(src, NULL, &col));
  CHECK(!binnacle_described_source_subject(src, &kind, NULL));
  CHECK(!binnacle_described_source_subject(NULL, &kind, &col));

  BinnacleSnapshot snap;
  CHECK(binnacle_grid_snapshot(grid, &snap));
  const BinnacleAxisSnapshot *r = &snap.axes[BINNACLE_ROWS];
  CHECK(r->strip_len == 2 && snap.axes[BINNACLE_COLS].strip_len == 2);
  uint64_t keys[2] = {r->strip[0].key, r->strip[1].key};
  BinnacleText address;
  int addressed = 0, unaddressed = 0;
  for (size_t i = 0; i < 2; i++) {
    if (binnacle_described_source_row_subject(src, keys[i], &address)) {
      CHECK(text_is(address, "wheelhouse/c1"));
      CHECK(binnacle_described_source_row_subject_kind(src, keys[i], &kind));
      CHECK(text_is(kind, "convoy"));
      addressed++;
    } else {
      CHECK(!binnacle_described_source_row_subject_kind(src, keys[i], &kind));
      unaddressed++;
    }
  }
  CHECK(addressed == 1 && unaddressed == 1);
  CHECK(!binnacle_described_source_row_subject(src, keys[0], NULL));
  CHECK(!binnacle_described_source_row_subject(src, 7, &address));
  CHECK(!binnacle_described_source_row_subject_kind(src, keys[0], NULL));
  CHECK(!binnacle_described_source_row_subject_kind(NULL, keys[0], &kind));

  /* The table described again naming no subject. */
  described_line(src, grid,
                 "{\"type\":\"table\",\"table\":\"convoys\",\"schema\":{\"fields\":["
                 "{\"name\":\"id\",\"type\":\"integer\"},"
                 "{\"name\":\"address\",\"type\":\"string\"}],\"primaryKey\":[\"id\"]}}");
  CHECK(!binnacle_described_source_subject(src, &kind, &col));
  for (size_t i = 0; i < 2; i++)
    CHECK(!binnacle_described_source_row_subject(src, keys[i], &address));

  binnacle_described_source_free(src);
  binnacle_grid_free(grid);
}

/* A table of subjects of more than one kind names no kind: each row's kind
 * is that of its address's last segment. */
static void described_mixed_subject(void) {
  BinnacleDescribedSource *src =
      binnacle_described_source_new(ctext("convoy_subjects"), ctext("flotilla"), NULL, 0);
  CHECK(src != NULL);
  BinnacleAxisConfig rows = {.count = 0, .default_size = 1, .header = 1, .gap = 0};
  BinnacleAxisConfig cols = {.count = 0, .default_size = 10, .header = 1, .gap = 0};
  BinnacleGrid *grid = binnacle_grid_new(rows, cols);
  CHECK(grid != NULL);
  described_line(src, grid,
                 "{\"type\":\"table\",\"table\":\"convoy_subjects\",\"schema\":{\"fields\":["
                 "{\"name\":\"id\",\"type\":\"integer\"},"
                 "{\"name\":\"subject\",\"type\":\"string\"}],\"primaryKey\":[\"id\"],"
                 "\"subject\":{\"field\":\"subject\"}}}");
  described_line(src, grid,
                 "{\"type\":\"rows\",\"rows\":["
                 "{\"id\":1,\"subject\":\"project:p/convoy:c\"},"
                 "{\"id\":2,\"subject\":\"host:h/convoy:c/role:r/session:s\"},"
                 "{\"id\":3,\"subject\":\"no-kind\"}]}");
  described_line(src, grid, "{\"type\":\"synced\"}");

  BinnacleText kind;
  uint64_t col;
  CHECK(binnacle_described_source_subject(src, &kind, &col));
  CHECK(kind.len == 0);
  BinnacleSnapshot snap;
  CHECK(binnacle_grid_snapshot(grid, &snap));
  const BinnacleAxisSnapshot *r = &snap.axes[BINNACLE_ROWS];
  CHECK(r->strip_len == 3);
  int convoys = 0, sessions = 0, none = 0;
  for (size_t i = 0; i < 3; i++) {
    if (!binnacle_described_source_row_subject_kind(src, r->strip[i].key, &kind))
      none++;
    else if (text_is(kind, "convoy"))
      convoys++;
    else if (text_is(kind, "session"))
      sessions++;
  }
  CHECK(convoys == 1 && sessions == 1 && none == 1);

  binnacle_described_source_free(src);
  binnacle_grid_free(grid);
}

/* Each cell a confirm template names: the convoy's name. */
static int cell_name(void *context, uint64_t row, BinnacleText column, BinnacleText *out) {
  (void)context;
  (void)row;
  if (!text_is(column, "name")) return 0;
  *out = ctext("a");
  return 1;
}

/* The menu's entry for action id, which must be there. */
static size_t entry(BinnacleGrid *grid, const char *id) {
  uint32_t open = 0;
  BinnacleRowMenu menu;
  CHECK(binnacle_grid_row_menu(grid, &open, &menu) && open && menu.answered);
  for (size_t i = 0; i < menu.entries_len; i++)
    if (text_is(menu.entries[i].id, id)) return i;
  CHECK(0);
  return 0;
}

/* The next Effect of kind, skipping others. */
static BinnacleEffect next_effect(BinnacleDescribedSource *src, BinnacleGrid *grid, uint32_t kind) {
  BinnacleEffect e;
  CHECK(binnacle_described_source_pump(src, grid));
  while (binnacle_grid_poll_effect(grid, &e))
    if (e.kind == kind) return e;
  CHECK(0);
  return e;
}

/* The source's next verb request, posting sent (unless NULL), answered with
 * status and body. */
static void answer_verb(BinnacleDescribedSource *src, BinnacleGrid *grid, uint32_t kind,
                        const char *target, const char *sent, uint32_t status,
                        const char *body) {
  BinnacleWatchRequest request;
  CHECK(binnacle_described_source_poll_request(src, &request));
  CHECK(request.kind == kind && text_is(request.target, target));
  CHECK(sent == NULL || has(request.body, sent));
  char invocation[64];
  CHECK(request.invocation.len < sizeof invocation);
  memcpy(invocation, request.invocation.data, request.invocation.len);
  invocation[request.invocation.len] = 0;
  CHECK(binnacle_described_source_verb_answered(src, grid, ctext(invocation), status,
                                                (const uint8_t *)body, strlen(body)));
}

static uint32_t mark_of(BinnacleGrid *grid, uint64_t row, BinnacleText *text) {
  uint32_t mark = 99;
  CHECK(binnacle_grid_action_mark(grid, row, &mark, text));
  return mark;
}

/* Row Actions end to end: a server's verbs reach a convoy's menu once its
 * catalogue syncs; Abandon goes through its form and prompt, is posted, and
 * its outcome clears the mark; Split is followed through its command to a
 * subject to open; a refusal marks the row failed; Assign's vessel is
 * picked; a Facet opens. */
static void row_actions(void) {
  BinnacleDescribedSource *src =
      binnacle_described_source_new(ctext("convoys"), ctext("flotilla"), NULL, 0);
  BinnacleVerbs *verbs = binnacle_verbs_new(ctext("flotilla"));
  CHECK(src != NULL && verbs != NULL);
  CHECK(binnacle_verbs_new(ctext("")) == NULL);
  BinnacleAxisConfig rows = {.count = 0, .default_size = 1, .header = 1, .gap = 0};
  BinnacleAxisConfig cols = {.count = 0, .default_size = 10, .header = 1, .gap = 0};
  BinnacleGrid *grid = binnacle_grid_new(rows, cols);
  CHECK(grid != NULL);
  CHECK(binnacle_described_source_set_verbs(src, verbs));
  binnacle_verbs_free(verbs); /* the source keeps its share */
  verbs = binnacle_verbs_new(ctext("flotilla"));
  CHECK(binnacle_described_source_set_verbs(src, verbs));

  BinnacleWatchRequest request;
  for (int i = 0; i < 2; i++) {
    CHECK(binnacle_verbs_poll_request(verbs, &request));
    CHECK(request.kind == BINNACLE_REQUEST_OPEN_WATCH);
    CHECK(text_is(request.table, i == 0 ? "verbs" : "verbs_params"));
  }
  CHECK(!binnacle_verbs_poll_request(verbs, &request));

  CHECK(binnacle_described_source_poll_request(src, &request));
  described_line(src, grid,
                 "{\"type\":\"table\",\"table\":\"convoys\",\"schema\":{\"fields\":["
                 "{\"name\":\"name\",\"type\":\"string\"},"
                 "{\"name\":\"address\",\"type\":\"string\"},"
                 "{\"name\":\"status.phase\",\"type\":\"string\",\"roles\":[\"state\"]}],"
                 "\"primaryKey\":[\"name\"],"
                 "\"subject\":{\"kind\":\"convoy\",\"field\":\"address\"},"
                 "\"facets\":[{\"recipe\":\"command\",\"label\":\"Attach\","
                 "\"argv\":[\"flotilla\",\"attach\",\"{address}\"]}]}}");
  described_line(src, grid,
                 "{\"type\":\"rows\",\"rows\":[{\"name\":\"a\",\"address\":\"convoy:a\","
                 "\"status.phase\":\"Running\"}]}");
  described_line(src, grid, "{\"type\":\"synced\"}");

  const char *verb_lines[][2] = {
      {"verbs",
       "{\"type\":\"table\",\"table\":\"verbs\",\"schema\":{\"fields\":["
       "{\"name\":\"name\",\"type\":\"string\"}],\"primaryKey\":[\"name\"]}}"},
      {"verbs",
       "{\"type\":\"rows\",\"rows\":["
       "{\"name\":\"convoy.abandon\",\"subject\":\"convoy\",\"label\":\"Abandon\","
       "\"key\":\"a\",\"default\":false,\"effect\":\"destructive\",\"idempotent\":false,"
       "\"picks\":\"each\",\"when\":[\".status.phase != Landed\"],"
       "\"confirm\":\"Abandon {name}?\",\"reads\":[\"status.phase\"],\"source\":\"builtin\"},"
       "{\"name\":\"convoy.assign\",\"subject\":\"convoy\",\"label\":\"Assign\","
       "\"default\":false,\"effect\":\"write\",\"idempotent\":true,\"picks\":\"one\","
       "\"when\":[],\"reads\":[],\"source\":\"builtin\"},"
       "{\"name\":\"convoy.split\",\"subject\":\"convoy\",\"label\":\"Split\","
       "\"default\":true,\"effect\":\"write\",\"idempotent\":false,\"picks\":\"one\","
       "\"when\":[],\"reads\":[],\"result_subject\":\"convoy\",\"source\":\"builtin\"}]}"},
      {"verbs", "{\"type\":\"synced\"}"},
      {"verbs_params",
       "{\"type\":\"table\",\"table\":\"verbs_params\",\"schema\":{\"fields\":["
       "{\"name\":\"verb\",\"type\":\"string\"},{\"name\":\"name\",\"type\":\"string\"}],"
       "\"primaryKey\":[\"verb\",\"name\"]}}"},
      {"verbs_params",
       "{\"type\":\"rows\",\"rows\":[{\"verb\":\"convoy.abandon\",\"name\":\"reason\","
       "\"label\":\"Reason\",\"type\":\"text\",\"required\":true},"
       "{\"verb\":\"convoy.assign\",\"name\":\"vessel\",\"label\":\"Vessel\","
       "\"type\":\"vessel\",\"required\":true,\"pick_where\":\"convoy == row.subject\"}]}"},
      {"verbs_params", "{\"type\":\"synced\"}"},
  };
  for (size_t i = 0; i < sizeof verb_lines / sizeof verb_lines[0]; i++) {
    const char *line = verb_lines[i][1];
    CHECK(binnacle_verbs_receive(verbs, ctext(verb_lines[i][0]), BINNACLE_ENCODING_NDJSON,
                                 (const uint8_t *)line, strlen(line)));
  }
  CHECK(!binnacle_verbs_receive(verbs, ctext("verbs"), 9, (const uint8_t *)"{}", 2));
  CHECK(binnacle_described_source_declare(src, grid));
  described_frame(src, grid);

  BinnacleSnapshot snap;
  CHECK(binnacle_grid_snapshot(grid, &snap));
  uint64_t row = snap.axes[BINNACLE_ROWS].strip[0].key;
  uint64_t col = snap.axes[BINNACLE_COLS].strip[0].key;
  CHECK(binnacle_grid_focus(grid, row, col));
  CHECK(act(grid, BINNACLE_ACTION_OPEN_ROW_MENU));
  described_frame(src, grid);

  /* Abandon: its form, then its prompt filled from the row. */
  uint32_t open = 0;
  BinnacleRowForm form;
  CHECK(binnacle_grid_choose_row_action(grid, entry(grid, "convoy.abandon")));
  CHECK(binnacle_grid_row_form(grid, &open, &form) && open);
  CHECK(text_is(form.label, "Abandon") && form.fields_len == 1);
  CHECK(text_is(form.fields[0].name, "reason") && form.fields[0].has_problem);
  CHECK(binnacle_grid_fill_param(grid, 0, ctext("stale")));
  CHECK(binnacle_grid_row_form(grid, &open, &form) && open && !form.fields[0].has_problem);
  CHECK(text_is(form.fields[0].text, "stale"));
  CHECK(binnacle_grid_submit_params(grid));
  BinnacleRowConfirm confirm;
  CHECK(binnacle_grid_row_confirm(grid, cell_name, NULL, &open, &confirm) && open);
  CHECK(confirm.destructive && confirm.lines_len == 1 && text_is(confirm.lines[0], "Abandon a?"));
  CHECK(!binnacle_grid_confirm_row_action(grid, 2));
  CHECK(binnacle_grid_confirm_row_action(grid, 1));
  BinnacleEffect e = next_effect(src, grid, BINNACLE_EFFECT_ACTION_INVOKED);
  CHECK(text_is(e.text, "convoy.abandon") && e.keys_len == 1 && e.keys[0] == row);
  CHECK(text_is(e.detail, "{\"reason\":\"stale\"}"));
  char action[32], values[64];
  memcpy(action, e.text.data, e.text.len);
  action[e.text.len] = 0;
  memcpy(values, e.detail.data, e.detail.len);
  values[e.detail.len] = 0;
  uint32_t taken = 0;
  CHECK(binnacle_described_source_invoke(src, grid, ctext(action), &row, 1, ctext(values), &taken));
  CHECK(taken);
  BinnacleText said;
  CHECK(mark_of(grid, row, &said) == BINNACLE_MARK_PENDING);
  answer_verb(src, grid, BINNACLE_REQUEST_INVOKE_VERB, "/verbs/convoy.abandon",
              "\"params\":{\"reason\":\"stale\"}", 200,
              "{\"invocation\":\"i\",\"outcomes\":[{\"subject\":\"convoy:a\",\"status\":\"done\"}]}");
  CHECK(mark_of(grid, row, &said) == BINNACLE_MARK_NONE);

  /* An action no verb names is the host's. */
  CHECK(binnacle_described_source_invoke(src, grid, ctext("host.thing"), &row, 1, ctext(""),
                                         &taken));
  CHECK(!taken);

  /* Split, followed through its command to the subject it made. */
  CHECK(binnacle_described_source_invoke(src, grid, ctext("convoy.split"), &row, 1, ctext("{}"),
                                         &taken));
  answer_verb(src, grid, BINNACLE_REQUEST_INVOKE_VERB, "/verbs/convoy.split", NULL, 202,
              "{\"invocation\":\"i\",\"command\":\"c1\"}");
  answer_verb(src, grid, BINNACLE_REQUEST_FOLLOW_COMMAND, "/v1/commands/c1", NULL, 200,
              "{\"invocation\":\"i\",\"outcomes\":[{\"subject\":\"convoy:a\",\"status\":\"done\","
              "\"result\":\"convoy:a2\"}]}");
  e = next_effect(src, grid, BINNACLE_EFFECT_OPENED);
  CHECK(text_is(e.text, "convoy:a2"));

  /* A refusal marks the row failed with why; a lost answer too. */
  CHECK(binnacle_described_source_invoke(src, grid, ctext("convoy.abandon"), &row, 1,
                                         ctext("{\"reason\":\"x\"}"), &taken));
  answer_verb(src, grid, BINNACLE_REQUEST_INVOKE_VERB, "/verbs/convoy.abandon", NULL, 200,
              "{\"invocation\":\"i\",\"outcomes\":[{\"subject\":\"convoy:a\","
              "\"status\":\"refused\",\"reason\":\"policy\"}]}");
  CHECK(mark_of(grid, row, &said) == BINNACLE_MARK_FAILED && text_is(said, "policy"));
  CHECK(binnacle_described_source_invoke(src, grid, ctext("convoy.abandon"), &row, 1,
                                         ctext("{\"reason\":\"x\"}"), &taken));
  CHECK(binnacle_described_source_poll_request(src, &request));
  CHECK(binnacle_described_source_verb_lost(src, grid, request.invocation));
  CHECK(mark_of(grid, row, &said) == BINNACLE_MARK_FAILED && text_is(said, "lost contact"));
  CHECK(binnacle_grid_set_action_mark(grid, row, BINNACLE_MARK_NONE, ctext("")));
  CHECK(mark_of(grid, row, &said) == BINNACLE_MARK_NONE);

  /* Assign: its subject field offers a picker, which PICK_SUBJECT asks for
   * with the convoy's address; the picker's source watches that convoy's
   * vessels. Cancelled, the field can ask again; a pick fills it. */
  CHECK(act(grid, BINNACLE_ACTION_OPEN_ROW_MENU));
  described_frame(src, grid);
  CHECK(binnacle_grid_choose_row_action(grid, entry(grid, "convoy.assign")));
  CHECK(binnacle_grid_row_form(grid, &open, &form) && open && form.fields_len == 1);
  CHECK(form.fields[0].param_type == BINNACLE_PARAM_SUBJECT && form.fields[0].offers_picker);
  CHECK(binnacle_grid_pick_subject(grid, 0));
  e = next_effect(src, grid, BINNACLE_EFFECT_PICK_SUBJECT);
  CHECK(text_is(e.text, "convoy.assign") && has(e.detail, "\"subject\":\"convoy:a\""));
  char pick[256];
  CHECK(e.detail.len < sizeof pick);
  memcpy(pick, e.detail.data, e.detail.len);
  pick[e.detail.len] = 0;
  const char *listing = "{\"kinds\":[{\"kind\":\"Vessel\",\"root\":\"vessels\","
                        "\"tables\":[\"vessels\"]}]}";
  BinnacleDescribedSource *picker =
      binnacle_described_source_picker(src, ctext(pick), ctext(listing));
  CHECK(picker != NULL);
  CHECK(binnacle_described_source_poll_request(picker, &request));
  CHECK(text_is(request.table, "vessels") && has(request.target, "bind.row.subject=convoy%3Aa"));
  binnacle_described_source_free(picker);
  CHECK(binnacle_described_source_picker(src, ctext(pick), ctext("{\"kinds\":[]}")) == NULL);
  CHECK(binnacle_grid_pick_cancelled(grid));
  CHECK(binnacle_grid_pick_subject(grid, 0));
  e = next_effect(src, grid, BINNACLE_EFFECT_PICK_SUBJECT);
  CHECK(binnacle_grid_fill_param(grid, 0, ctext("vessel:v2")));
  CHECK(binnacle_grid_submit_params(grid));
  e = next_effect(src, grid, BINNACLE_EFFECT_ACTION_INVOKED);
  CHECK(text_is(e.detail, "{\"vessel\":\"vessel:v2\"}"));

  /* A host's own subject parameter carries its kind, table and clause. */
  BinnacleActionParam berth = {.name = ctext("berth"), .label = ctext("Berth"),
                               .param_type = BINNACLE_PARAM_SUBJECT, .required = 1,
                               .subject_kind = ctext("berth"), .pick_view = ctext("free_berths"),
                               .pick_where = ctext("open == true")};
  BinnacleRowAction moor = {.id = ctext("host.moor"), .kind = BINNACLE_ROW_ACTION_INVOKE,
                            .label = ctext("Moor"), .picks = BINNACLE_PICKS_ONE,
                            .params = &berth, .params_len = 1};
  CHECK(binnacle_grid_set_row_actions(grid, BINNACLE_ORIGIN_HOST, &moor, 1));
  CHECK(act(grid, BINNACLE_ACTION_OPEN_ROW_MENU));
  e = next_effect(src, grid, BINNACLE_EFFECT_ROW_ACTIONS_REQUESTED);
  BinnacleAvailability moorable = {.id = ctext("host.moor"), .availability = BINNACLE_AVAILABLE};
  CHECK(binnacle_grid_row_actions_answered(grid, BINNACLE_ORIGIN_HOST, row, &moorable, 1));
  described_frame(src, grid);
  CHECK(binnacle_grid_choose_row_action(grid, entry(grid, "host.moor")));
  CHECK(binnacle_grid_pick_subject(grid, 0));
  e = next_effect(src, grid, BINNACLE_EFFECT_PICK_SUBJECT);
  CHECK(has(e.detail, "\"kind\":\"berth\"") && has(e.detail, "\"view\":\"free_berths\""));
  CHECK(has(e.detail, "\"where\":\"open == true\""));
  CHECK(binnacle_grid_pick_cancelled(grid));
  CHECK(binnacle_grid_close_row_menu(grid));
  CHECK(binnacle_grid_set_row_actions(grid, BINNACLE_ORIGIN_HOST, NULL, 0));

  /* A Facet opens with the command its row fills. */
  CHECK(act(grid, BINNACLE_ACTION_OPEN_ROW_MENU));
  described_frame(src, grid);
  BinnacleRowMenu menu;
  CHECK(binnacle_grid_row_menu(grid, &open, &menu) && open);
  size_t facet = menu.entries_len;
  for (size_t i = 0; i < menu.entries_len; i++)
    if (menu.entries[i].kind == BINNACLE_ROW_ACTION_OPEN) facet = i;
  CHECK(facet < menu.entries_len && text_is(menu.entries[facet].text, "Attach"));
  CHECK(binnacle_grid_choose_row_action(grid, facet));
  e = next_effect(src, grid, BINNACLE_EFFECT_FACET_OPENED);
  CHECK(has(e.detail, "\"command\":[\"flotilla\",\"attach\",\"convoy:a\"]"));
  CHECK(binnacle_grid_row_menu(grid, &open, &menu) && !open);

  binnacle_described_source_free(src);
  binnacle_verbs_free(verbs);
  binnacle_grid_free(grid);
}

int main(int argc, char **argv) {
  CHECK(argc == 2);
  CHECK(binnacle_abi_version() == BINNACLE_ABI_VERSION);

  BinnacleAxisConfig bad = {.count = 1, .default_size = 0, .header = 0, .gap = 0};
  BinnacleAxisConfig rows = {.count = 100, .default_size = 1, .header = 1, .gap = 0};
  BinnacleAxisConfig cols = {.count = 10, .default_size = 8, .header = 4, .gap = 1};
  CHECK(binnacle_grid_new(bad, bad) == NULL);
  BinnacleGrid *grid = binnacle_grid_new(rows, cols);
  CHECK(grid != NULL);

  CHECK(!binnacle_grid_snapshot(NULL, NULL));
  BinnacleWindowRequests requests;
  binnacle_grid_begin_frame(grid, 40, 6, &requests);
  CHECK(requests.axes[BINNACLE_ROWS].requested);
  CHECK(requests.axes[BINNACLE_ROWS].start == 0);
  CHECK(requests.axes[BINNACLE_COLS].requested);
  fill(grid, &requests);

  BinnacleSnapshot snap;
  binnacle_grid_snapshot(grid, &snap);
  CHECK(snap.generation == 1);
  CHECK(snap.damage == (BINNACLE_DAMAGE_LAYOUT | BINNACLE_DAMAGE_SELECTION |
                        BINNACLE_DAMAGE_POSITIONS));
  const BinnacleAxisSnapshot *r = &snap.axes[BINNACLE_ROWS];
  const BinnacleAxisSnapshot *c = &snap.axes[BINNACLE_COLS];
  CHECK(r->count == 100 && r->extent == 6 && r->header == 1);
  CHECK(c->count == 10 && c->extent == 40 && c->header == 4 && c->gap == 1);
  /* Five rows of 1 fit below the 1-high header band. */
  CHECK(r->strip_len == 5);
  CHECK(r->strip[0].position == 0 && r->strip[0].has_key);
  CHECK(r->strip[0].key == 1000 && r->strip[0].offset == 1 && r->strip[0].size == 1);
  CHECK(r->strip[4].key == 1004 && r->strip[4].offset == 5);
  /* Columns of 8 with a Gap of 1 after the 4-wide header band: 4, 13, 22, 31. */
  CHECK(c->strip_len == 4);
  CHECK(c->strip[3].key == 2003 && c->strip[3].offset == 31);
  CHECK(r->anchor.position == 0 && r->anchor.offset == 0);
  CHECK(r->thumb.fraction == 0 && r->thumb.size > 0 && r->thumb.size < 1);
  CHECK(r->hide_cap == BINNACLE_HIDE_CAP && c->hide_cap == BINNACLE_HIDE_CAP);

  /* Typed text comes back as an Effect stamped with the frame it was typed on. */
  const char typed[] = "h\xc3\xa9llo";
  CHECK(type_text(grid, (const uint8_t *)typed, strlen(typed)) == BINNACLE_ACTION_DONE);
  const uint8_t not_utf8[] = {0xff};
  CHECK(type_text(grid, not_utf8, 1) == 0);
  BinnacleEffect effect;
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.generation == 1 && effect.kind == BINNACLE_EFFECT_TEXT_TYPED);
  CHECK(effect.text.len == strlen(typed));
  CHECK(memcmp(effect.text.data, typed, effect.text.len) == 0);
  CHECK(!binnacle_grid_poll_effect(grid, &effect));

  /* The first focus move lands on the first visible cell. */
  /* Nothing is focused yet, so there is nothing to activate; malformed
   * Actions are told apart from refused ones. */
  CHECK(act(grid, BINNACLE_ACTION_ACTIVATE) == BINNACLE_ACTION_REFUSED);
  CHECK(!binnacle_grid_action(grid, NULL));
  CHECK(act(grid, 0) == 0 && act(grid, 99) == 0);
  BinnacleAction stale = action(BINNACLE_ACTION_SELECT_ALL);
  stale.size = sizeof stale - 1;
  CHECK(binnacle_grid_action(grid, &stale) == 0);
  CHECK(move_focus(grid, BINNACLE_ROWS, BINNACLE_FOCUS_ITEM, 1) == BINNACLE_ACTION_DONE);
  CHECK(move_focus(grid, 7, BINNACLE_FOCUS_ITEM, 1) == 0);
  CHECK(move_focus(grid, BINNACLE_ROWS, 7, 1) == 0);
  CHECK(move_focus(grid, BINNACLE_ROWS, BINNACLE_FOCUS_ITEM, 2) == 0);
  BinnacleEffect focus;
  CHECK(drain(grid, &focus) == 1u << BINNACLE_EFFECT_FOCUS_CHANGED);
  CHECK(focus.generation == 1 && focus.row == 1000 && focus.col == 2000);

  /* Enter activates the focused cell: the host opens what it shows. */
  CHECK(act(grid, BINNACLE_ACTION_ACTIVATE) == BINNACLE_ACTION_DONE);
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_ACTIVATED);
  CHECK(effect.row == 1000 && effect.col == 2000);
  CHECK(!binnacle_grid_poll_effect(grid, &effect));

  /* Click row 2, column 1, then Shift-click row 3, column 2. */
  click(grid, 15, 3.5f, 0);
  click(grid, 24, 4.5f, BINNACLE_MOD_SHIFT);
  CHECK(!binnacle_grid_pointer(grid, at(BINNACLE_POINTER_UP, 0, 0, 16)));
  CHECK(drain(grid, &focus) == (1u << BINNACLE_EFFECT_FOCUS_CHANGED |
                                1u << BINNACLE_EFFECT_SELECTION_CHANGED));
  CHECK(focus.row == 1003 && focus.col == 2002);

  frame(grid, &snap);
  CHECK(snap.generation == 2 && (snap.damage & BINNACLE_DAMAGE_SELECTION));
  CHECK(snap.has_focus);
  CHECK(r->focus.position == 3 && r->focus.has_key && r->focus.key == 1003);
  CHECK(c->focus.position == 2 && c->focus.key == 2002);
  CHECK(snap.has_focus_rect && snap.focus_rect.x == 22 && snap.focus_rect.y == 4);
  CHECK(snap.focus_rect.width == 8 && snap.focus_rect.height == 1);
  CHECK(snap.has_selection_range);
  CHECK(r->selection_runs_len == 1 && r->selection_runs[0].start == 2 && r->selection_runs[0].end == 4);
  CHECK(c->selection_runs_len == 1 && c->selection_runs[0].start == 1 && c->selection_runs[0].end == 3);
  CHECK(snap.selection_rects_len == 1);
  CHECK(snap.selection_rects[0].x == 13 && snap.selection_rects[0].y == 3);
  CHECK(snap.selection_rects[0].width == 17 && snap.selection_rects[0].height == 2);
  CHECK(r->picked_len == 0 && c->picked_len == 0);
  CHECK(snap.cell_states_len == 5 * 4);
  CHECK(snap.cell_states[3 * 4 + 2] == (BINNACLE_CELL_FOCUSED | BINNACLE_CELL_SELECTED));
  CHECK(snap.cell_states[2 * 4 + 1] == BINNACLE_CELL_SELECTED);
  CHECK(snap.cell_states[0] == 0);
  CHECK(snap.mode == BINNACLE_MODE_IDLE && !snap.capturing);
  CHECK(!snap.has_hovered_header);

  /* Ctrl-click picks row 4; hovering column 1's header shows it. */
  click(grid, 6, 5.5f, BINNACLE_MOD_CTRL);
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_MOVE, 15, 0.5f, 0)));
  frame(grid, &snap);
  CHECK(r->picked_len == 1 && r->picked[0] == 1004);
  CHECK(snap.has_hovered_header && snap.hovered_axis == BINNACLE_COLS);
  CHECK(snap.hovered_index == 1);

  /* Ctrl-click on column 1's header picks the column. */
  click(grid, 15, 0.5f, BINNACLE_MOD_CTRL);
  frame(grid, &snap);
  CHECK(c->picked_len == 1 && c->picked[0] == 2001 && r->picked_len == 1);

  /* A drag, cancelled. */
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_DOWN, 6, 1.5f, 0)));
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_MOVE, 15, 3.5f, 0)));
  frame(grid, &snap);
  CHECK(snap.mode == BINNACLE_MODE_DRAGGING_SELECTION && snap.capturing);
  CHECK(act(grid, BINNACLE_ACTION_CANCEL) == BINNACLE_ACTION_DONE);
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_UP, 15, 3.5f, 0)));
  frame(grid, &snap);
  CHECK(snap.mode == BINNACLE_MODE_IDLE && r->focus.position == 4);

  CHECK(act(grid, BINNACLE_ACTION_SELECT_ALL) == BINNACLE_ACTION_DONE);
  frame(grid, &snap);
  CHECK(r->selection_runs_len == 1 && r->selection_runs[0].end == 100);
  CHECK(c->selection_runs_len == 1 && c->selection_runs[0].end == 10);
  CHECK(act(grid, BINNACLE_ACTION_SELECT_COLUMN) == BINNACLE_ACTION_DONE);
  CHECK(act(grid, BINNACLE_ACTION_SELECT_ROW) == BINNACLE_ACTION_DONE);
  drain(grid, &focus);

  /* The host opens its editor on row 2, column 1: the Snapshot says where
   * to place it until the host closes it. */
  CHECK(binnacle_grid_edit_started(grid, 1002, 2001));
  frame(grid, &snap);
  CHECK(snap.mode == BINNACLE_MODE_EDITING);
  CHECK(snap.edit_row == 1002 && snap.edit_col == 2001);
  CHECK(snap.has_editor_rect && snap.editor_rect.x == 13 && snap.editor_rect.y == 3);
  CHECK(snap.editor_rect.width == 8 && snap.editor_rect.height == 1);
  CHECK(snap.cell_states[2 * 4 + 1] & BINNACLE_CELL_EDITING);
  CHECK(!(snap.cell_states[0] & BINNACLE_CELL_EDITING));
  CHECK(binnacle_grid_edit_ended(grid, BINNACLE_EDIT_COMMIT));
  frame(grid, &snap);
  CHECK(snap.mode == BINNACLE_MODE_IDLE && !snap.has_editor_rect);

  /* Scrolling. */
  BinnacleAction wheel = action(BINNACLE_ACTION_SCROLL);
  wheel.args.scroll = (BinnacleScroll){.dx = 0, .dy = 3};
  CHECK(binnacle_grid_action(grid, &wheel) == BINNACLE_ACTION_DONE);
  frame(grid, &snap);
  CHECK(r->anchor.position == 3 && r->strip[0].key == 1003);
  BinnacleAction by_items = action(BINNACLE_ACTION_SCROLL_BY);
  by_items.args.scroll_by = (BinnacleScrollBy){.axis = BINNACLE_ROWS, .items = 2};
  CHECK(binnacle_grid_action(grid, &by_items) == BINNACLE_ACTION_DONE);
  frame(grid, &snap);
  CHECK(r->anchor.position == 5);
  CHECK(scroll_to(grid, BINNACLE_ROWS, 1.0) == BINNACLE_ACTION_DONE);
  frame(grid, &snap);
  CHECK(r->anchor.position == 95 && r->thumb.fraction == 1);
  CHECK(scroll_to(grid, 2, 0.5) == 0);

  /* A sort round trip. Two clicks on column 0's header ask for ascending,
   * then descending. The source rejects the first (answering the previous,
   * unsorted, spec) and applies the second by reversing the rows, says so,
   * then answers where the focused row went. */
  CHECK(scroll_to(grid, BINNACLE_ROWS, 0) == BINNACLE_ACTION_DONE);
  frame(grid, &snap);
  click(grid, 6, 0.5f, 0);
  click(grid, 6, 0.5f, 0);
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  BinnacleAxisView *sorted = &effect.view.axes[BINNACLE_ROWS];
  CHECK(effect.kind == BINNACLE_EFFECT_VIEW_REQUESTED && sorted->sort_len == 1);
  CHECK(sorted->sort[0].key == 2000 && sorted->sort[0].direction == BINNACLE_SORT_ASCENDING);
  CHECK(effect.view.axes[BINNACLE_COLS].sort_len == 0);
  CHECK(effect.edit.kind == BINNACLE_VIEW_EDIT_CYCLE_SORT && effect.edit.axis == BINNACLE_ROWS);
  CHECK(effect.edit.key == 2000 && !effect.edit.multi);
  BinnacleSortColumn unknown[] = {{.key = 2000, .direction = 7}};
  BinnacleViewSpec misdirected = {.axes = {{.sort = unknown, .sort_len = 1}, {0}}};
  CHECK(!binnacle_grid_view_applied(grid, &misdirected, NULL));
  CHECK(binnacle_grid_view_applied(grid, NULL, NULL));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_VIEW_REQUESTED && sorted->sort_len == 1);
  CHECK(sorted->sort[0].key == 2000 && sorted->sort[0].direction == BINNACLE_SORT_DESCENDING);
  frame(grid, &snap);
  CHECK(c->headers_len == c->strip_len && c->headers[0].key == 2000);
  CHECK(c->headers[0].flags & BINNACLE_HEADER_PENDING);
  CHECK(!(c->headers[0].flags & BINNACLE_HEADER_SORTED));
  BinnacleSortColumn column = sorted->sort[0];
  BinnacleViewSpec spec = {.axes = {{.sort = &column, .sort_len = 1}, {0}}};
  reversed = 1;
  CHECK(binnacle_grid_view_applied(grid, &spec, NULL));
  CHECK(!binnacle_grid_notify(grid, BINNACLE_ROWS, 9, 0, 0));
  CHECK(binnacle_grid_notify(grid, BINNACLE_ROWS, BINNACLE_NOTICE_REORDERED, 0, 0));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_LOCATE && effect.axis == BINNACLE_ROWS);
  uint64_t focused = effect.key;
  CHECK(focused == 1004);
  CHECK(!binnacle_grid_located(grid, BINNACLE_ROWS, focused, 9, 0));
  CHECK(binnacle_grid_located(grid, BINNACLE_ROWS, focused, BINNACLE_LOCATED_FOUND,
                              99 - (focused - 1000)));
  drain(grid, &focus);
  frame(grid, &snap);
  CHECK(r->strip[0].key == 1099);
  /* Answered: the arrow shows and nothing is pending. */
  uint32_t sort_bits = BINNACLE_HEADER_SORTED | BINNACLE_HEADER_DESCENDING | BINNACLE_HEADER_PENDING;
  CHECK((c->headers[0].flags & sort_bits) == (BINNACLE_HEADER_SORTED | BINNACLE_HEADER_DESCENDING));
  CHECK(c->headers[0].sort_place == 0 && c->headers[0].rect.x == 4);
  CHECK(c->headers[0].rect.height == 1 && r->headers[0].rect.width == 4);
  CHECK(r->focus.position == 95 && r->focus.key == 1004);
  /* Once the source says it cannot sort by column 0, its header asks for
   * nothing. */
  CHECK(!binnacle_grid_set_support(grid, 2, 2000, 0));
  CHECK(binnacle_grid_set_support(grid, BINNACLE_ROWS, 2000, 0));
  click(grid, 6, 0.5f, 0);
  CHECK(!binnacle_grid_poll_effect(grid, &effect));
  CHECK(binnacle_grid_set_support(grid, BINNACLE_ROWS, 2000, BINNACLE_SUPPORT_SORT));
  /* Rows removed and a departed Key: focus takes the suggestion. */
  CHECK(binnacle_grid_notify(grid, BINNACLE_ROWS, BINNACLE_NOTICE_RESET, 0, 100));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_LOCATE && effect.key == 1004);
  CHECK(binnacle_grid_located(grid, BINNACLE_ROWS, 1004, BINNACLE_LOCATED_GONE_SUGGEST, 7));
  drain(grid, &focus);
  frame(grid, &snap);
  CHECK(r->focus.position == 7);

  /* A quick filter round trip: the rows declare one, the host sets it, and
   * the source answers with what it kept and the unfiltered total. */
  CHECK(!binnacle_grid_set_quick_filter_support(grid, BINNACLE_ROWS, BINNACLE_QUICK_FILTER_REGEX));
  CHECK(binnacle_grid_set_quick_filter_support(grid, BINNACLE_ROWS,
                                               BINNACLE_QUICK_FILTER | BINNACLE_QUICK_FILTER_REGEX));
  frame(grid, &snap);
  CHECK(r->quick_filter == (BINNACLE_QUICK_FILTER | BINNACLE_QUICK_FILTER_REGEX));
  CHECK(c->quick_filter == 0 && !r->has_total);
  BinnacleTextQuery query = {.text = {(const uint8_t *)"ber", 3}, .flags = BINNACLE_TEXT_REGEX};
  CHECK(binnacle_grid_set_quick_filter(grid, BINNACLE_ROWS, &query));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_VIEW_REQUESTED);
  CHECK(effect.edit.kind == BINNACLE_VIEW_EDIT_SET_QUICK_FILTER && effect.edit.axis == BINNACLE_ROWS);
  BinnacleAxisView *filtered = &effect.view.axes[BINNACLE_ROWS];
  CHECK(filtered->has_quick && filtered->quick.text.len == 3);
  CHECK(memcmp(filtered->quick.text.data, "ber", 3) == 0);
  CHECK(filtered->quick.flags == BINNACLE_TEXT_REGEX);
  CHECK(filtered->quick.searched == BINNACLE_SEARCHED_SHOWN);
  CHECK(!effect.view.axes[BINNACLE_COLS].has_quick);
  BinnacleTotals totals = {.axes = {{.known = 1, .count = 100}, {0}}};
  CHECK(binnacle_grid_view_applied(grid, &effect.view, &totals));
  frame(grid, &snap);
  CHECK(r->has_total && r->total == 100 && !c->has_total);
  /* A column condition: does not contain "x" in column 2001, which supports
   * Text with regexes; column 2000 was declared sortable only. */
  CHECK(binnacle_grid_set_support(grid, BINNACLE_ROWS, 2001,
                                  BINNACLE_SUPPORT_SORT | BINNACLE_SUPPORT_TEXT |
                                      BINNACLE_SUPPORT_TEXT_REGEX));
  CHECK(!binnacle_grid_set_support(grid, BINNACLE_ROWS, 2001, BINNACLE_SUPPORT_TEXT_REGEX));
  BinnacleCondition not_x = {.key = 2001, .kind = BINNACLE_CONDITION_TEXT, .negated = 1,
                             .text = {.text = {(const uint8_t *)"x", 1}}};
  CHECK(binnacle_grid_add_condition(grid, BINNACLE_ROWS, &not_x));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.edit.kind == BINNACLE_VIEW_EDIT_ADD_CONDITION && effect.edit.key == 2001);
  filtered = &effect.view.axes[BINNACLE_ROWS];
  CHECK(filtered->has_quick && filtered->conditions_len == 1);
  CHECK(filtered->conditions[0].key == 2001 && filtered->conditions[0].negated);
  CHECK(filtered->conditions[0].text.searched == BINNACLE_SEARCHED_KEYS);
  CHECK(filtered->conditions[0].text.keys_len == 1 && filtered->conditions[0].text.keys[0] == 2001);
  frame(grid, &snap);
  CHECK(c->headers[1].flags & BINNACLE_HEADER_FILTER_PENDING);
  CHECK(!(c->headers[1].flags & BINNACLE_HEADER_FILTERED));
  CHECK(r->conditions_len == 1 && r->conditions[0].state == BINNACLE_CONDITION_ADDING);
  CHECK(c->headers[0].support == BINNACLE_SUPPORT_SORT);
  CHECK(c->headers[1].support ==
        (BINNACLE_SUPPORT_SORT | BINNACLE_SUPPORT_TEXT | BINNACLE_SUPPORT_TEXT_REGEX));
  CHECK(binnacle_grid_view_applied(grid, &effect.view, &totals));
  frame(grid, &snap);
  CHECK(c->headers[1].flags & BINNACLE_HEADER_FILTERED);
  CHECK(r->conditions_len == 1 && r->conditions[0].state == BINNACLE_CONDITION_APPLIED);
  /* A checklist's condition: column 2000 is "b" or blank. */
  CHECK(binnacle_grid_set_support(grid, BINNACLE_ROWS, 2000,
                                  BINNACLE_SUPPORT_SORT | BINNACLE_SUPPORT_ONE_OF));
  BinnacleValue listed[] = {{.blank = 0, .text = {(const uint8_t *)"b", 1}}, {.blank = 1}};
  BinnacleCondition b_or_blank = {
      .key = 2000, .kind = BINNACLE_CONDITION_ONE_OF, .values = listed, .values_len = 2};
  CHECK(binnacle_grid_add_condition(grid, BINNACLE_ROWS, &b_or_blank));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  filtered = &effect.view.axes[BINNACLE_ROWS];
  CHECK(filtered->conditions_len == 2 && filtered->conditions[1].kind == BINNACLE_CONDITION_ONE_OF);
  CHECK(filtered->conditions[1].values_len == 2 && !filtered->conditions[1].values[0].blank);
  CHECK(filtered->conditions[1].values[0].text.len == 1 && filtered->conditions[1].values[1].blank);
  CHECK(binnacle_grid_view_applied(grid, &effect.view, &totals));
  frame(grid, &snap);
  CHECK(c->headers[0].support == (BINNACLE_SUPPORT_SORT | BINNACLE_SUPPORT_ONE_OF));
  CHECK(r->conditions_len == 2 && r->conditions[1].condition.values[1].blank);
  /* The source stops supporting text on column 2001 and says so,
   * unprompted: its condition stays listed, not applied. */
  CHECK(!snap.view_pending);
  CHECK(binnacle_grid_view_changed(grid, NULL, &totals));
  frame(grid, &snap);
  CHECK(r->conditions_len == 2 && r->conditions[0].state == BINNACLE_CONDITION_NOT_APPLIED);
  CHECK(c->headers[1].flags & BINNACLE_HEADER_FILTER_NOT_APPLIED);
  /* Restoring a saved view: the base one. */
  CHECK(binnacle_grid_request_view(grid, NULL));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.edit.kind == BINNACLE_VIEW_EDIT_REPLACE);
  CHECK(!effect.view.axes[BINNACLE_ROWS].has_quick);
  CHECK(binnacle_grid_view_applied(grid, NULL, NULL));
  /* Re-applying asks for the same spec again. */
  CHECK(binnacle_grid_reapply_view(grid));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.edit.kind == BINNACLE_VIEW_EDIT_REAPPLY);
  CHECK(binnacle_grid_view_applied(grid, NULL, NULL));

  /* Grouping the rows by column 2002, once the source says it can: the
   * request has that one level, counting each group. */
  CHECK(binnacle_grid_group_by(grid, BINNACLE_ROWS, 2002));
  CHECK(!binnacle_grid_poll_effect(grid, &effect));
  CHECK(!binnacle_grid_set_support(grid, BINNACLE_ROWS, 2002, 2048));
  CHECK(binnacle_grid_set_support(grid, BINNACLE_ROWS, 2002,
                                  BINNACLE_SUPPORT_SORT | BINNACLE_SUPPORT_GROUP));
  CHECK(!binnacle_grid_group_by(grid, 2, 2002));
  CHECK(binnacle_grid_group_by(grid, BINNACLE_ROWS, 2002));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_VIEW_REQUESTED && effect.view.has_grouping == 1);
  CHECK(effect.edit.kind == BINNACLE_VIEW_EDIT_GROUP && effect.edit.axis == BINNACLE_ROWS);
  CHECK(effect.edit.key == 2002);
  const BinnacleGrouping *grouping = &effect.view.grouping;
  const BinnacleGroupedAxis *grouped = &grouping->axes[BINNACLE_ROWS];
  CHECK(grouped->levels_len == 1 && grouped->levels[0].kind == BINNACLE_LEVEL_FIELD);
  CHECK(grouped->levels[0].field == 2002 && grouped->expand_all == 1);
  CHECK(grouping->axes[BINNACLE_COLS].levels_len == 0);
  CHECK(grouping->values_len == 1 && !grouping->values[0].has_field);
  CHECK(memcmp(grouping->values[0].aggregate.data, "count", 5) == 0);
  CHECK(binnacle_grid_view_applied(grid, &effect.view, NULL));
  /* The source sends the top row's outline: a closed Group Item for "b". */
  frame(grid, &snap);
  BinnacleOutline group = {.kind = BINNACLE_ITEM_GROUP, .open = BINNACLE_OPEN_STATE_CLOSED,
                           .has_group = 1, .field = 2002,
                           .value = {.text = {(const uint8_t *)"b", 1}}};
  CHECK(!binnacle_grid_set_outlines(grid, BINNACLE_ROWS, r->strip[0].position,
                                    &(BinnacleOutline){.kind = 4}, 1));
  CHECK(binnacle_grid_set_outlines(grid, BINNACLE_ROWS, r->strip[0].position, &group, 1));
  CHECK(binnacle_grid_snapshot(grid, &snap));
  CHECK(r->strip[0].has_outline && r->strip[0].outline.kind == BINNACLE_ITEM_GROUP);
  CHECK(r->strip[0].outline.open == BINNACLE_OPEN_STATE_CLOSED);
  CHECK(r->strip[0].outline.has_group && r->strip[0].outline.field == 2002);
  CHECK(r->strip[0].outline.value.text.len == 1 && r->strip[0].outline.ancestors_len == 0);
  CHECK(memcmp(r->strip[0].outline.value.text.data, "b", 1) == 0);
  CHECK(!r->strip[1].has_outline);
  /* The source now places a Grand Total after, and shows a declared
   * aggregate with a parameter: the Grid locates the Grand Total by its
   * Key and pins it at the trailing edge. */
  BinnacleViewSpec totalled = effect.view;
  BinnacleText param = {(const uint8_t *)"0.9", 3};
  BinnacleAggregateValue percentile = {.has_field = 1, .field = 2002,
                                       .aggregate = {(const uint8_t *)"percentile", 10},
                                       .params = &param, .params_len = 1};
  totalled.grouping.values = &percentile;
  totalled.grouping.values_len = 1;
  totalled.grouping.axes[BINNACLE_ROWS].grand_total = BINNACLE_PLACEMENT_AFTER;
  CHECK(binnacle_grid_view_changed(grid, &totalled, NULL));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_LOCATE && effect.key == BINNACLE_GRAND_TOTAL_KEY);
  CHECK(BINNACLE_VALUES_FIELD != BINNACLE_GRAND_TOTAL_KEY);
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_PINS_CHANGED && effect.edge == BINNACLE_EDGE_TRAILING);
  CHECK(effect.keys_len == 1 && effect.keys[0] == BINNACLE_GRAND_TOTAL_KEY);
  CHECK(binnacle_grid_located(grid, BINNACLE_ROWS, BINNACLE_GRAND_TOTAL_KEY,
                              BINNACLE_LOCATED_GONE, 0));
  /* Ungrouping makes the table plain again, and unpins the Grand Total. */
  CHECK(binnacle_grid_ungroup(grid, BINNACLE_ROWS));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.edit.kind == BINNACLE_VIEW_EDIT_UNGROUP && !effect.view.has_grouping);
  CHECK(binnacle_grid_view_applied(grid, &effect.view, NULL));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_PINS_CHANGED && effect.keys_len == 0);

  /* A native slicer on the plain table asks for a grouping with no levels
   * that carries the text as written; a source that drops it leaves it
   * listed, not applied. */
  BinnacleCondition native = {.key = 2002, .kind = BINNACLE_CONDITION_NATIVE,
                              .text = {.text = {(const uint8_t *)"year = 2024", 11}}};
  CHECK(!binnacle_grid_add_slicer(grid, &(BinnacleCondition){.key = 2002, .kind = 5}));
  CHECK(binnacle_grid_add_slicer(grid, &native));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.edit.kind == BINNACLE_VIEW_EDIT_ADD_SLICER && effect.edit.key == 2002);
  CHECK(effect.view.has_grouping && effect.view.grouping.slicers_len == 1);
  CHECK(effect.view.grouping.axes[BINNACLE_ROWS].levels_len == 0);
  CHECK(effect.view.grouping.slicers[0].kind == BINNACLE_CONDITION_NATIVE);
  CHECK(memcmp(effect.view.grouping.slicers[0].text.text.data, "year = 2024", 11) == 0);
  effect.view.has_grouping = 0;
  CHECK(binnacle_grid_view_applied(grid, &effect.view, NULL));
  frame(grid, &snap);
  CHECK(snap.slicers_len == 1 && snap.slicers[0].state == BINNACLE_CONDITION_NOT_APPLIED);
  CHECK(binnacle_grid_remove_slicer(grid, &native));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.edit.kind == BINNACLE_VIEW_EDIT_REMOVE_SLICER && !effect.view.has_grouping);
  CHECK(binnacle_grid_view_applied(grid, &effect.view, NULL));

  /* Find: the host declares it, sets a query, steps, and answers the step;
   * the match takes focus, and closing find drops it. */
  CHECK(!binnacle_grid_set_find_support(grid, BINNACLE_FIND_REGEX));
  CHECK(binnacle_grid_set_find_support(grid, BINNACLE_FIND));
  BinnacleFindQuery find = {.query = {.text = {(const uint8_t *)"7", 1}}, .by = BINNACLE_COLS};
  CHECK(!binnacle_grid_set_find(grid, &(BinnacleFindQuery){.query = find.query, .by = 2}));
  CHECK(binnacle_grid_set_find(grid, &find));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_FIND_REQUESTED && effect.has_find);
  CHECK(effect.find.by == BINNACLE_COLS && effect.find.query.text.len == 1);
  /* Focus a cell of the top row in column 2001 to step from. */
  click(grid, 14, 1.5f, 0);
  drain(grid, &focus);
  frame(grid, &snap);
  CHECK(r->focus.has_key && c->focus.key == 2001);
  CHECK(act(grid, BINNACLE_ACTION_FIND_PREVIOUS) == BINNACLE_ACTION_DONE);
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_FIND_STEP_REQUESTED);
  CHECK(effect.direction == BINNACLE_FIND_PREVIOUS && effect.has_from);
  CHECK(effect.from.row == r->focus.key && effect.from.col == 2001);
  CHECK(memcmp(effect.find.query.text.data, "7", 1) == 0);
  /* A row in the Window, so no Locate is needed. */
  BinnacleFindMatch found = {.row = r->strip[2].key, .col = 2001};
  CHECK(binnacle_grid_find_stepped(grid, &found));
  drain(grid, &focus);
  frame(grid, &snap);
  CHECK(snap.find_support == BINNACLE_FIND && snap.has_find && snap.find.by == BINNACLE_COLS);
  CHECK(snap.has_find_match && snap.find_match.row == found.row && snap.find_match.col == 2001);
  CHECK(r->focus.key == found.row && c->focus.key == 2001);
  /* A match within no groups lands at once, as binnacle_grid_find_stepped. */
  CHECK(act(grid, BINNACLE_ACTION_FIND_NEXT) == BINNACLE_ACTION_DONE);
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_FIND_STEP_REQUESTED);
  CHECK(!binnacle_grid_find_stepped_within(grid, NULL, NULL, 0, NULL, 0));
  found.row = r->strip[3].key;
  CHECK(binnacle_grid_find_stepped_within(grid, &found, NULL, 0, NULL, 0));
  drain(grid, &focus);
  frame(grid, &snap);
  CHECK(snap.has_find_match && snap.find_match.row == found.row);
  CHECK(r->focus.key == found.row && c->focus.key == 2001);
  CHECK(binnacle_grid_set_find(grid, NULL));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_FIND_REQUESTED && !effect.has_find);
  frame(grid, &snap);
  CHECK(!snap.has_find && !snap.has_find_match);

  /* Settings, sizes and content sizes. */
  CHECK(binnacle_grid_set_selection_unit(grid, BINNACLE_SELECT_COLS));
  CHECK(binnacle_grid_set_selection_unit(grid, BINNACLE_SELECT_ROWS));
  CHECK(!binnacle_grid_set_selection_unit(grid, 3));
  CHECK(binnacle_grid_set_header_click(grid, BINNACLE_COLS, BINNACLE_HEADER_CLICK_NONE));
  CHECK(!binnacle_grid_set_header_click(grid, BINNACLE_COLS, 3));
  CHECK(binnacle_grid_set_drag_threshold(grid, 2));
  CHECK(scroll_to(grid, BINNACLE_ROWS, 0) == BINNACLE_ACTION_DONE);
  CHECK(binnacle_grid_set_size(grid, BINNACLE_COLS, 2000, 12));
  frame(grid, &snap);
  CHECK(c->strip[0].size == 12 && c->strip[1].offset == 17);
  click(grid, 6, 1.5f, 0);
  frame(grid, &snap);
  CHECK(snap.has_selection_range && c->selection_runs_len == 1 && c->selection_runs[0].start == 0);
  CHECK(c->selection_runs[0].end == 10 && r->selection_runs_len == 1 && r->selection_runs[0].end == 1);
  uint64_t keys[] = {1000, 1001};
  float sizes[] = {2, 1};
  CHECK(binnacle_grid_set_window_sized(grid, BINNACLE_ROWS, 0, keys, sizes, 2, 1));
  CHECK(binnacle_grid_snapshot(grid, &snap));
  CHECK(r->strip[0].size == 2 && r->strip[1].offset == 3);

  /* Rows have no Gap, so their borders are grabbed only once a border grab
   * is set. Then the pointer over row 1's border (y 3, the rows refilled at
   * the default size) in the row-number band shows a row resize, a drag
   * resizes the row with its guide at the moving edge, and clearing its size
   * puts it back to the default. */
  drain(grid, &focus);
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_MOVE, 2, 3, 0)));
  frame(grid, &snap);
  CHECK(snap.cursor == BINNACLE_CURSOR_DEFAULT);
  CHECK(binnacle_grid_set_border_grab(grid, 0.5f));
  frame(grid, &snap);
  CHECK(snap.cursor == BINNACLE_CURSOR_RESIZE_ROWS && !snap.has_resize_guide);
  /* A grab that is not finite and non-negative is ignored. */
  CHECK(binnacle_grid_set_border_grab(grid, NAN));
  CHECK(binnacle_grid_set_border_grab(grid, -1));
  frame(grid, &snap);
  CHECK(snap.cursor == BINNACLE_CURSOR_RESIZE_ROWS);
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_DOWN, 2, 3, 0)));
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_MOVE, 2, 5, 0)));
  frame(grid, &snap);
  CHECK(snap.mode == BINNACLE_MODE_RESIZING && snap.cursor == BINNACLE_CURSOR_RESIZE_ROWS);
  CHECK(snap.has_resize_guide && snap.resize_guide.axis == BINNACLE_ROWS && snap.resize_guide.has_key);
  CHECK(snap.resize_guide.key == r->strip[1].key && snap.resize_guide.offset == 5 && snap.resize_guide.size == 3);
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_UP, 2, 5, 0)));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_SIZE_CHANGED && effect.axis == BINNACLE_ROWS && effect.size == 3);
  frame(grid, &snap);
  CHECK(r->strip[1].size == 3 && !snap.has_resize_guide);
  CHECK(binnacle_grid_clear_size(grid, BINNACLE_ROWS, r->strip[1].key));
  CHECK(!binnacle_grid_clear_size(grid, 2, r->strip[1].key));
  frame(grid, &snap);
  CHECK(r->strip[1].size == 1);
  CHECK(binnacle_grid_set_border_grab(grid, 0));
  drain(grid, &focus);

  /* The row-number band's edge is its last Gap's width, x 3..4, in the column
   * header band: dragging it resizes the band, reported on release. */
  drain(grid, &focus);
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_DOWN, 3.5f, 0.5f, 0)));
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_MOVE, 6.5f, 0.5f, 0)));
  frame(grid, &snap);
  CHECK(snap.mode == BINNACLE_MODE_RESIZING_BAND && snap.capturing);
  CHECK(c->header == 7 && c->strip[0].offset == 7);
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_UP, 6.5f, 0.5f, 0)));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_BAND_SIZE_CHANGED);
  CHECK(effect.axis == BINNACLE_COLS && effect.size == 7);
  CHECK(!binnacle_grid_poll_effect(grid, &effect));
  /* A double-click on the edge asks the host to fit the band. */
  BinnaclePointerEvent twice = at(BINNACLE_POINTER_DOWN, 6.5f, 0.5f, 0);
  twice.clicks = 2;
  CHECK(binnacle_grid_pointer(grid, twice));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_BAND_AUTO_SIZE_REQUESTED);
  CHECK(effect.axis == BINNACLE_COLS);
  CHECK(binnacle_grid_set_header(grid, BINNACLE_COLS, 0));
  CHECK(!binnacle_grid_set_header(grid, 2, 3));
  float default_size = 0;
  CHECK(binnacle_grid_default_size(grid, BINNACLE_ROWS, &default_size) && default_size == 1);
  CHECK(binnacle_grid_set_default_size(grid, BINNACLE_ROWS, 2));
  CHECK(binnacle_grid_default_size(grid, BINNACLE_ROWS, &default_size) && default_size == 2);
  CHECK(!binnacle_grid_default_size(grid, 2, &default_size));
  CHECK(!binnacle_grid_default_size(grid, BINNACLE_ROWS, NULL));
  CHECK(binnacle_grid_set_default_size(grid, BINNACLE_ROWS, 1));
  /* Tiers and forms only show while the rows are grouped in header form. */
  const float tiers[] = {4.0f, 6.0f};
  CHECK(binnacle_grid_set_tiers(grid, BINNACLE_ROWS, tiers, 2));
  CHECK(!binnacle_grid_set_tiers(grid, 2, tiers, 2));
  CHECK(binnacle_grid_set_form(grid, BINNACLE_ROWS, BINNACLE_FORM_HEADER));
  CHECK(!binnacle_grid_set_form(grid, BINNACLE_ROWS, 2));
  /* A level name in the corner sorts by its field as a header click does. */
  CHECK(binnacle_grid_cycle_sort(grid, BINNACLE_ROWS, 1, 0));
  CHECK(!binnacle_grid_cycle_sort(grid, BINNACLE_ROWS, 1, 2));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_VIEW_REQUESTED);
  CHECK(effect.edit.kind == BINNACLE_VIEW_EDIT_CYCLE_SORT && effect.edit.key == 1);
  CHECK(!binnacle_grid_poll_effect(grid, &effect));
  frame(grid, &snap);
  CHECK(snap.mode == BINNACLE_MODE_IDLE);
  CHECK(c->header == 0 && c->strip[0].offset == 0);
  /* Ungrouped, the corner is one cell naming no level. */
  CHECK(r->corner_tiers_len == 1 && c->corner_tiers_len == 1);
  CHECK(r->corner_tiers[0].levels_len == 0 && c->corner_levels_len == 0);
  CHECK(snap.damage & BINNACLE_DAMAGE_LAYOUT);

  /* Dragging column 1's header into the empty leading pin zone pins it. */
  CHECK(binnacle_grid_set_pin_zone(grid, BINNACLE_COLS, 3));
  CHECK(!binnacle_grid_set_pin_zone(grid, 2, 3));
  frame(grid, &snap);
  uint64_t dragged = c->strip[1].key;
  float grab = c->strip[1].offset + 2;
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_DOWN, grab, 0.5f, 0)));
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_MOVE, 1, 0.5f, 0)));
  frame(grid, &snap);
  CHECK(snap.mode == BINNACLE_MODE_MOVING_HEADERS && snap.has_drop);
  CHECK(snap.drop_axis == BINNACLE_COLS && snap.drop_target == BINNACLE_DROP_PIN);
  CHECK(snap.drop_refusal == BINNACLE_MOVE_REFUSAL_OTHER);
  CHECK(snap.drop_edge == BINNACLE_EDGE_LEADING && !snap.has_drop_before && !snap.drop_reorder);
  CHECK(snap.pin_zones_len == 2 && snap.pin_zones[0].hot && !snap.pin_zones[1].hot);
  CHECK(snap.pin_zones[0].edge == BINNACLE_EDGE_LEADING && snap.pin_zones[0].size == 3);
  CHECK(binnacle_grid_pointer(grid, at(BINNACLE_POINTER_UP, 1, 0.5f, 0)));
  frame(grid, &snap);
  CHECK(!snap.has_drop && snap.pin_zones_len == 0);
  CHECK(c->pinned_len == 1 && c->strip[0].key == dragged);
  /* The drop reports the pins it made. */
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_PINS_CHANGED && effect.edge == BINNACLE_EDGE_LEADING);
  CHECK(effect.keys_len == 1 && effect.keys[0] == dragged);

  /* Restoring a saved layout: column 2003 and a column the source lacks
   * pinned right (the missing one sleeps, after its LOCATE), and a size for
   * each; both pins and both sizes are listed back. */
  uint64_t pins[] = {2003, 2999};
  CHECK(binnacle_grid_set_pins(grid, BINNACLE_COLS, BINNACLE_EDGE_TRAILING, pins, 2));
  CHECK(binnacle_grid_set_size(grid, BINNACLE_COLS, 2003, 4));
  CHECK(binnacle_grid_set_size(grid, BINNACLE_COLS, 2999, 5));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_LOCATE && effect.key == 2999);
  CHECK(binnacle_grid_located(grid, BINNACLE_COLS, 2999, BINNACLE_LOCATED_GONE, 0));
  CHECK(binnacle_grid_poll_effect(grid, &effect));
  CHECK(effect.kind == BINNACLE_EFFECT_PINS_CHANGED && effect.edge == BINNACLE_EDGE_TRAILING);
  CHECK(effect.keys_len == 2 && effect.keys[0] == 2003 && effect.keys[1] == 2999);
  frame(grid, &snap);
  CHECK(c->trailing_len == 1 && c->trailing_pins_len == 2 && c->trailing_pins[1] == 2999);
  BinnacleSizeOverrides overrides;
  CHECK(binnacle_grid_size_overrides(grid, BINNACLE_COLS, &overrides));
  /* In Key order, after any sizes set earlier. */
  size_t last = overrides.len - 1;
  CHECK(overrides.len >= 2 && overrides.keys[last] == 2999 && overrides.sizes[last] == 5);
  CHECK(overrides.keys[last - 1] == 2003 && overrides.sizes[last - 1] == 4);

  binnacle_grid_free(grid);
  binnacle_grid_free(NULL);
  group_layer();
  by_key();
  layout();
  described(argv[1]);
  described_zone();
  described_subject();
  described_mixed_subject();
  row_actions();
  printf("ok\n");
  return 0;
}
