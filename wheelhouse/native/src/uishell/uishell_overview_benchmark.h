// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Isolated overview scenarios: synthetic replay or live terminal producers.
#ifndef UISHELL_OVERVIEW_BENCHMARK_H
#define UISHELL_OVERVIEW_BENCHMARK_H

typedef struct UIShell_OverviewBenchmark UIShell_OverviewBenchmark;
struct UIShell_OverviewBenchmark
{
  B32 enabled, initialized, screenshots;
  U32 count, frame, phase_frames;
  B32 interrupt, busy, interactive, live, live_transitions, reveal_grid, restore_wide, resize_cycle;
  U32 live_phase, live_checkpoint_mask, drain_requests;
  B32 live_image_seen[111];
  String8 command;
  String8 row_events[2];
  WheelhouseText row_text[2][111];
  WheelhouseOverviewRows source[2];
  F64 row_start[2];
  U64 start_us;
  U32 source_frame;
#if WH_PRISM_PAGES
  U64 bucket_frame[111];
#endif
  U32 pending_since[111];
  RD_FrameMetrics shell_metrics;
  UIShell_TerminalMetrics terminal_metrics;
  CFG_ID owners[111], views[111];
  CFG_ID first_window, peer_window, peer_owners[111], peer_views[111];
  Vec2F32 pointers[2], viewport_offsets[2];
  String8 directory;
  FILE *metrics;
};
global UIShell_OverviewBenchmark uishell_overview_benchmark;
internal void uishell_overview_benchmark_init(CmdLine *cmd);
internal WheelhouseOverviewRows *uishell_overview_benchmark_rows(RD_WindowState *ws, F64 now_ms);
internal void uishell_overview_benchmark_begin(void);
internal void uishell_overview_benchmark_window(RD_WindowState *ws);
internal void uishell_overview_benchmark_end(void);
internal void uishell_overview_benchmark_feed(CFG_Node *view, UIShell_TerminalCellCache *cache, UIShell_TerminalImageCache *images, U16 cols, U16 rows);
#endif
