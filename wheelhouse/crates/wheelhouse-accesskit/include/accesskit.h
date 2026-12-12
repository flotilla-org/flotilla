#ifndef WHEELHOUSE_ACCESSKIT_H
#define WHEELHOUSE_ACCESSKIT_H
#include <stddef.h>
#include <stdint.h>
#include "ingress.h"

// The AccessKit shim (crates/wheelhouse-accesskit; docs/accessibility.md).
// Each native window gets one adapter (open), and its tree from the
// Placement Tree's records of its walk (update), sent only while an
// assistive tool wants it (active) and only as far as it changed. wake runs
// on any thread when a tool connects or asks for an action: it must only
// wake the UI loop, whose next frame then sees pending. Every other call is
// on the UI thread.
typedef struct WheelhouseAccessKit WheelhouseAccessKit;
extern WheelhouseAccessKit *wheelhouse_accesskit_new(void (*wake)(void));
extern void wheelhouse_accesskit_free(WheelhouseAccessKit *);
// A window: the host's key for it, its Window ID, and its native handle
// (unused on Linux). Opening one already open does nothing; keep closes
// every window but those named.
typedef struct {
  uint64_t key;
  uint8_t id[16];
  void *handle;
} WheelhouseAccessKitWindow;
extern void wheelhouse_accesskit_open(WheelhouseAccessKit *, const WheelhouseAccessKitWindow *);
extern void wheelhouse_accesskit_keep(WheelhouseAccessKit *, const uint64_t *keys, size_t count);
// Whether a tool wants a tree, so frames annotate and walk; and whether a
// frame should run, for a tool waiting for its tree or actions queued.
extern uint32_t wheelhouse_accesskit_active(const WheelhouseAccessKit *);
extern uint32_t wheelhouse_accesskit_pending(const WheelhouseAccessKit *);
// Where the window is on its screen, frame included (outer) and not
// (inner), as x0, y0, x1, y1 in the platform's pixels, and whether it has
// the keyboard. Only a change reaches the adapter.
typedef struct {
  float outer[4], inner[4];
  uint32_t focused;
} WheelhouseAccessKitPlace;
extern void wheelhouse_accesskit_place(WheelhouseAccessKit *, uint64_t key, const WheelhouseAccessKitPlace *);
// The window's walk, as the Placement Tree has it (ingress.h); it need last
// only the call. A walk that doesn't start at the window is ignored.
extern void wheelhouse_accesskit_update(WheelhouseAccessKit *, uint64_t key, const WheelhouseIngressPlacementNode *, size_t count);
// Each queued Focus or Click, routed by its node's Automation ID: a tab's
// selects its View (node, the View, in panel); a panel's, or a View's,
// focuses the panel (node); a row's activates it (node); an overlay item's
// runs it (item, the key, in the overlay node); a tile's shows its
// workspace (node). focus says it was Focus, not Click. An action on a node
// that has gone is dropped. Its texts last only the call.
#define WHEELHOUSE_ACCESSKIT_SELECT_TAB 1u
#define WHEELHOUSE_ACCESSKIT_FOCUS_PANEL 2u
#define WHEELHOUSE_ACCESSKIT_ACTIVATE_ROW 3u
#define WHEELHOUSE_ACCESSKIT_RUN_ITEM 4u
#define WHEELHOUSE_ACCESSKIT_OPEN_WORKSPACE 5u
typedef struct {
  uint32_t route;
  uint32_t focus;
  WheelhouseIngressAutomationId node;
  WheelhouseIngressAutomationId panel;
  WheelhouseIngressText item;
} WheelhouseAccessKitAction;
// route runs with the window's tree locked: it must not call
// wheelhouse_accesskit_* for that window.
extern void wheelhouse_accesskit_drain(WheelhouseAccessKit *, void (*route)(void *, const WheelhouseAccessKitAction *), void *);
#endif
