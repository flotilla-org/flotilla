// Copyright (c) Epic Games Tools
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef BASE_ENTRY_POINT_H
#define BASE_ENTRY_POINT_H

internal void main_thread_base_entry_point(int argc, char **argv);
internal void supplement_thread_base_entry_point(void (*entry_point)(void *params), void *params);
internal U64 update_tick_idx(void);
// Runs the app until it has built one frame, waiting as it asks; whether it
// is done. Diagnostics step the app with it.
internal B32 update(void);
// Builds a frame now, in the middle of update's wait: for a window manager's
// callbacks.
internal void update_live(void);
// Starts a frame's caches; the app calls it as each frame begins.
internal void update_tick(void);
internal void async_thread_entry_point(void *params);

#endif // BASE_ENTRY_POINT_H
