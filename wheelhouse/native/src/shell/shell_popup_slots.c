// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

internal void
rd_popup_slots_assign(RD_PopupSlot *pool, U64 pool_count, RD_PopupSlotPart *parts, U64 part_count,
                      U64 *part_slots, B32 *used, B32 *opened)
{
  for(U64 i = 0; i < pool_count; i++) { used[i] = 0; opened[i] = 0; }
  for(U64 p = 0; p < part_count; p++) { part_slots[p] = RD_POPUP_SLOT_NONE; }
  // The passes run over all groups in turn, so a group's own popup is never
  // taken as another's spare.
  for(U64 pass = 0; pass < 3; pass++)
  {
    for(U64 p = 0; p < part_count; p++)
    {
      U64 slot = RD_POPUP_SLOT_NONE;
      for(U64 i = 0; i < pool_count; i++)
      { if(used[i] && pool[i].group == parts[p].group) { slot = i; break; } }
      if(slot != RD_POPUP_SLOT_NONE) { part_slots[p] = slot; continue; }
      for(U64 i = 0; i < pool_count && slot == RD_POPUP_SLOT_NONE; i++)
      {
        if(used[i] || pool[i].layer != parts[p].layer) { continue; }
        if(pass == 0 && pool[i].open && pool[i].group == parts[p].group) { slot = i; }
        if(pass == 1 && pool[i].open) { slot = i; }
      }
      if(pass == 2)
      {
        for(U64 i = 0; i < pool_count && slot == RD_POPUP_SLOT_NONE; i++)
        {
          if(!used[i] && !pool[i].open)
          {
            pool[i].open = 1;
            pool[i].layer = parts[p].layer;
            opened[i] = 1;
            slot = i;
          }
        }
      }
      if(slot == RD_POPUP_SLOT_NONE) { continue; }
      used[slot] = 1;
      pool[slot].group = parts[p].group;
      part_slots[p] = slot;
    }
  }
}
