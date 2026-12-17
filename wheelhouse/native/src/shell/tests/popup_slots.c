// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Headless tests of the popup slot assignment rd_window_frame makes each
// frame: the groups of popup parts, with their layers, against last frame's
// pool. Frames are played by feeding each result's pool into the next call.
#define BUILD_CONSOLE_INTERFACE 1
#include "base/base_inc.h"
#include "shell/shell_popup_slots.h"
#include "base/base_inc.c"
#include "shell/shell_popup_slots.c"

#define Check(x) do { if(!(x)) { fprintf(stderr, "FAIL line %d: %s\n", __LINE__, #x); failures++; } } while(0)
global U32 failures;

enum { Card = 0, Menu = 1, Tooltip = 2 };
#define POOL 8

typedef struct Frame Frame;
struct Frame
{
  RD_PopupSlot pool[POOL];
  U64 slots[32];
  B32 used[POOL];
  B32 opened[POOL];
};

// One frame: each group has one part, in the order given.
internal void
frame(Frame *f, RD_PopupSlotPart *groups, U64 count)
{
  rd_popup_slots_assign(f->pool, POOL, groups, count, f->slots, f->used, f->opened);
}

internal U64
used_count(Frame *f)
{
  U64 n = 0;
  for(U64 i = 0; i < POOL; i++) { n += f->used[i]; }
  return n;
}

internal void
entry_point(CmdLine *cmd_line)
{
  // A group keeps its popup across frames, and opens it once.
  {
    Frame f = {0};
    RD_PopupSlotPart g[] = {{10, Card}};
    frame(&f, g, 1);
    U64 first = f.slots[0];
    Check(first < POOL && f.opened[first]);
    for(U32 i = 0; i < 5; i++)
    {
      frame(&f, g, 1);
      Check(f.slots[0] == first && !f.opened[first] && used_count(&f) == 1);
    }
  }
  // A group keeps its popup while others come and go, whatever the order.
  {
    Frame f = {0};
    RD_PopupSlotPart a[] = {{1, Card}, {2, Card}, {3, Card}};
    frame(&f, a, 3);
    U64 s1 = f.slots[0], s2 = f.slots[1], s3 = f.slots[2];
    Check(s1 != s2 && s2 != s3 && s1 != s3);
    RD_PopupSlotPart b[] = {{3, Card}, {4, Card}, {2, Card}};
    frame(&f, b, 3);
    Check(f.slots[0] == s3 && f.slots[2] == s2);
    Check(f.slots[1] == s1); // the freed popup, not a new one
    Check(!f.opened[s1] && !f.opened[s2] && !f.opened[s3]);
    RD_PopupSlotPart c[] = {{2, Card}};
    frame(&f, c, 1);
    Check(f.slots[0] == s2 && used_count(&f) == 1);
    RD_PopupSlotPart d[] = {{3, Card}, {5, Card}, {2, Card}};
    frame(&f, d, 3);
    Check(f.slots[0] == s3 && f.slots[2] == s2 && f.slots[1] != s2 && f.slots[1] != s3);
  }
  // A group's own popup is never taken as another's spare, even when the other
  // group is listed first.
  {
    Frame f = {0};
    RD_PopupSlotPart a[] = {{1, Card}, {2, Card}};
    frame(&f, a, 2);
    U64 s1 = f.slots[0], s2 = f.slots[1];
    RD_PopupSlotPart b[] = {{9, Card}, {2, Card}, {1, Card}};
    frame(&f, b, 3);
    Check(f.slots[1] == s2 && f.slots[2] == s1 && f.slots[0] != s1 && f.slots[0] != s2);
  }
  // A freed popup is reused by a new group of its layer, never another's.
  {
    Frame f = {0};
    RD_PopupSlotPart a[] = {{1, Menu}};
    frame(&f, a, 1);
    U64 menu = f.slots[0];
    RD_PopupSlotPart none[1];
    frame(&f, none, 0);
    Check(used_count(&f) == 0);
    RD_PopupSlotPart b[] = {{2, Menu}};
    frame(&f, b, 1);
    Check(f.slots[0] == menu && !f.opened[menu]);
    RD_PopupSlotPart c[] = {{3, Tooltip}};
    frame(&f, c, 1);
    Check(f.slots[0] != menu && f.opened[f.slots[0]] && f.pool[f.slots[0]].layer == Tooltip);
    RD_PopupSlotPart d[] = {{4, Card}};
    frame(&f, d, 1);
    Check(f.slots[0] != menu && f.pool[f.slots[0]].layer == Card);
    Check(f.pool[menu].layer == Menu);
  }
  // A group that changes layer takes a popup of the new layer, leaving the old one idle.
  {
    Frame f = {0};
    RD_PopupSlotPart a[] = {{1, Card}};
    frame(&f, a, 1);
    U64 card = f.slots[0];
    RD_PopupSlotPart b[] = {{1, Menu}};
    frame(&f, b, 1);
    Check(f.slots[0] != card && f.pool[f.slots[0]].layer == Menu && !f.used[card] && f.pool[card].layer == Card);
  }
  // Layers never share a popup, in any mix.
  {
    Frame f = {0};
    RD_PopupSlotPart a[] = {{1, Card}, {2, Menu}, {3, Tooltip}, {4, Card}, {5, Menu}};
    for(U32 round = 0; round < 3; round++)
    {
      frame(&f, a, 5);
      for(U64 i = 0; i < 5; i++)
      {
        Check(f.slots[i] < POOL && f.pool[f.slots[i]].layer == a[i].layer && f.pool[f.slots[i]].group == a[i].group);
        for(U64 j = i + 1; j < 5; j++) { Check(f.slots[i] != f.slots[j]); }
      }
      // Rotate the order and swap in new groups of each layer.
      RD_PopupSlotPart t = a[0]; for(U64 i = 0; i + 1 < 5; i++) { a[i] = a[i + 1]; } a[4] = t;
      a[1].group += 100;
    }
  }
  // Parts of one group share its slot; the group is counted once.
  {
    Frame f = {0};
    RD_PopupSlotPart a[] = {{1, Card}, {2, Card}, {1, Card}, {1, Card}};
    frame(&f, a, 4);
    Check(f.slots[0] == f.slots[2] && f.slots[0] == f.slots[3] && f.slots[0] != f.slots[1]);
    Check(used_count(&f) == 2);
  }
  // The pool holds what fits; a group past it gets no popup and takes none
  // from the others, and gets one once another frees.
  {
    Frame f = {0};
    RD_PopupSlotPart a[POOL + 1];
    for(U64 i = 0; i < POOL + 1; i++) { a[i] = (RD_PopupSlotPart){i + 1, Card}; }
    frame(&f, a, POOL);
    Check(used_count(&f) == POOL);
    U64 slots[POOL];
    for(U64 i = 0; i < POOL; i++) { slots[i] = f.slots[i]; }
    frame(&f, a, POOL + 1);
    Check(f.slots[POOL] == RD_POPUP_SLOT_NONE && used_count(&f) == POOL);
    for(U64 i = 0; i < POOL; i++) { Check(f.slots[i] == slots[i]); }
    frame(&f, a + 1, POOL);
    Check(f.slots[POOL - 1] == slots[0] && used_count(&f) == POOL);
    // Every slot a layer holds is out of reach of the others.
    RD_PopupSlotPart m[] = {{50, Menu}};
    frame(&f, m, 1);
    Check(f.slots[0] == RD_POPUP_SLOT_NONE);
  }
  // Layers fill the pool between them without running out early.
  {
    Frame f = {0};
    RD_PopupSlotPart a[] = {{1, Card}, {2, Card}, {3, Card}, {4, Card}, {5, Card}, {6, Card}, {7, Menu}, {8, Tooltip}};
    frame(&f, a, 8);
    for(U64 i = 0; i < 8; i++) { Check(f.slots[i] != RD_POPUP_SLOT_NONE); }
    Check(used_count(&f) == 8);
  }
  fprintf(stderr, "Popup slots: %u failures\n", failures);
  exit(failures != 0);
}
