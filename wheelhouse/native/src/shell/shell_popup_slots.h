// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef SHELL_POPUP_SLOTS_H
#define SHELL_POPUP_SLOTS_H

// Which popup of a window's pool shows which group of popup parts. Plain data,
// so it has no window-manager or renderer calls to stub: rd_window_frame
// mirrors its pool in, and opens and places popups from what comes out.

#define RD_POPUP_SLOT_NONE (~(U64)0)

typedef struct RD_PopupSlot RD_PopupSlot;
struct RD_PopupSlot
{
  U64 group;   // last frame's group, kept while the popup is idle
  U32 layer;
  B32 open;    // the popup exists; a slot that isn't open takes any layer
};

typedef struct RD_PopupSlotPart RD_PopupSlotPart;
struct RD_PopupSlotPart
{
  U64 group;
  U32 layer;
};

// Gives each distinct group in `parts` (a group's parts share a slot) one
// slot of `pool`: its own from last frame, else a spare of its layer, else a
// slot that isn't open yet, which `opened` flags for the caller to open. A
// group that doesn't fit gets none. Sets `part_slots[i]` for every part and
// `used[s]` for every slot a group holds, and updates `pool` to match.
internal void rd_popup_slots_assign(RD_PopupSlot *pool, U64 pool_count,
                                    RD_PopupSlotPart *parts, U64 part_count,
                                    U64 *part_slots, B32 *used, B32 *opened);

#endif // SHELL_POPUP_SLOTS_H
