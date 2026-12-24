# Which tests could run as remote execution steps

For every `rust_test` target Buck builds on Linux, whether it could run as a remote execution step: hermetic, with declared inputs only, no network, no host daemons, no Docker, no fixed paths or ports. It answers #4791's question as of #4919.

The verdicts come from reading each target's test sources and the testkits they use. Tests marked `#[ignore]`, or gated on a variable or another OS, are noted but do not block. A unit-test target is one binary, so one test with a need blocks the whole target. The targets #4919 changed were also run under Buck.

**739 targets: 440 could run remotely as they are, 299 could not.**

## What the ones that cannot need

| Need | Targets | What it means |
|---|---|---|
| `src-tree` | 161 | reads checkout files at run time through `CARGO_MANIFEST_DIR` (fixtures, snapshots): compile inputs, not declared run-time resources |
| `lib:libpipewire-0.3` | 68 | links jackstay's Linux backend, so the worker needs the shared library |
| `coreutils` | 62 | runs `mkdir`, `cat`, `rm` and the like |
| `shell` | 57 | runs `sh` or `bash` |
| `pty` | 19 | opens a pseudo-terminal |
| `git` | 16 | runs `git` to build fixture repositories |
| `python3` | 13 | runs Python |
| `sshd` | 7 | starts a loopback sshd |
| `ssh` | 7 | runs `ssh` |
| `ssh-keygen` | 7 | runs `ssh-keygen` |
| `curl` | 5 | a host tool |
| `cc` | 4 | runs the C compiler |
| `home-env` | 4 | a host tool |
| `cargo` | 3 | runs Cargo as the program under test, on throwaway crates |
| `tool:tput` | 2 | a host tool |
| `undeclared-input` | 2 | a host tool |
| `tool:tar` | 2 | a host tool |
| `tool:zsh` | 1 | a host tool |
| `falls back to bash)` | 1 | a host tool |
| `fixed-path` | 1 | a host tool |
| `tool:ldd` | 1 | a host tool |
| `network` | 1 | a host tool |
| `tool:rustc` | 1 | a host tool |
| `tool:openssl` | 1 | a host tool |
| `dev:dri` | 1 | a host tool |
| `lib:libvulkan` | 1 | a host tool |
| `dlopen)` | 1 | a host tool |
| `host-daemon:wayland` | 1 | a host tool |
| `dev:dri when PORTHOLE_LIVE_KDE_NATIVE_SMOKE set` | 1 | a host tool |

No target needs Docker, podman or KVM unconditionally: the tests that do are `#[ignore]` or gated on a variable, and noted in the table below.

Most of `src-tree` goes away by declaring each package's test fixtures as test resources; `coreutils` and `shell` are satisfied by any worker image with a POSIX userland; `libpipewire` by one with the library. What remains are tests whose subject is a host tool: Git, Cargo, sshd, a pty.

## Every target that cannot run remotely

### binnacle (85)

| Target | Needs | Where |
|---|---|---|
| `//binnacle:binnacle-core-test-bands` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/bands__a_band_of_thickness_zero_has_no_edge.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-column_major` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/column_major__each_record_is_a_column_and_the_records_sort_filter_and_change_as_columns.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-conditions` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/conditions__one_of_conditions_keep_exactly_the_values_listed_and_blanks_only_when_listed.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-expand` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/expand__collapsing_a_group_hides_its_items_and_focus_inside_moves_to_its_group_item.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-filtering` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/filtering__a_sorted_and_filtered_focus_lands_on_the_next_survivor_in_sort_order.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-find` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/find__find_next_steps_through_the_matches_by_rows_and_wraps.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-focus` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/focus__arrow_moves_focus_by_one_item_and_the_view_follows.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-grouped_find` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/grouped_find__in_header_form_a_closed_groups_label_lands_on_its_subtotal_and_leaves_it_closed.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-grouped_moves` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/grouped_moves__a_leaf_moves_within_its_group.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-grouping` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/grouping__grouping_rows_by_a_column_brings_outlines_and_ungrouping_takes_them_away.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-header_form` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/header_form__a_span_keeps_its_label_in_view_and_marks_where_it_is_cut.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-headers` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/headers__headers_pending.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-hiding` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/hiding__clearing_the_filter_leaves_hidden_items_hidden.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-layout` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/layout__set_pins_replaces_an_edges_pins_in_order_and_each_change_is_reported.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-parity` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/parity__the_cols_unit_selects_the_focused_column_and_ctrl_click_picks_columns.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-pin_drags` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/pin_drags__dragging_across_the_pinned_edge_walks_through.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-pinning` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/pinning__an_edge_gap_spaces_the_pinned_strips_from_the_scrolling_one.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-pointer` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/pointer__a_click_focuses_the_cell_under_the_pointer_even_with_no_row_gap.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-positional` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/positional__a_resize_carries_on_through_inserts_and_removals_and_its_guide_follows_the_column.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-quick_filter` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/quick_filter__a_host_requests_a_whole_view_spec_as_a_replace.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-resize` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/resize__row_borders_resize_rows.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-slow_sources` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/slow_sources__a_range_waits_for_its_corners_after_a_filter_and_a_new_one_made_meanwhile_stands.snap (insta-snapshots) |
| `//binnacle:binnacle-core-test-sorting` | src-tree | binnacle/crates/binnacle-core/tests/snapshots/sorting__a_reorder_leaves_an_anchor_deep_in_a_column_being_resized.snap (insta-snapshots) |
| `//binnacle:binnacle-described-http-test-transport` | src-tree | binnacle/crates/binnacle-described-http/tests/transport.rs (fixtures through CARGO_MANIFEST_DIR); the graph is a declared input |
| `//binnacle:binnacle-described-test-activate` | src-tree | binnacle/crates/binnacle-described/tests/support/mod.rs:23 (manifest-dir-read) |
| `//binnacle:binnacle-described-test-batch` | src-tree | binnacle/crates/binnacle-described/tests/support/mod.rs:23 (manifest-dir-read) |
| `//binnacle:binnacle-described-test-decoding` | src-tree | binnacle/crates/binnacle-described/tests/support/mod.rs:23 (manifest-dir-read) |
| `//binnacle:binnacle-described-test-grid` | src-tree | binnacle/crates/binnacle-described/tests/snapshots/grid__aggregates_take_numbers_from_integers_and_numbers_and_skip_invalid_values.snap (insta-snapshots) |
| `//binnacle:binnacle-described-test-layout` | src-tree | binnacle/crates/binnacle-described/tests/support/mod.rs:23 (manifest-dir-read) |
| `//binnacle:binnacle-described-test-live` | src-tree | binnacle/crates/binnacle-described/tests/support/mod.rs:23 (manifest-dir-read) |
| `//binnacle:binnacle-described-test-live_properties` | src-tree | binnacle/crates/binnacle-described/tests/support/mod.rs:23 (manifest-dir-read) |
| `//binnacle:binnacle-described-test-replay` | src-tree | binnacle/crates/binnacle-described/tests/snapshots/replay__watch-vessels.ndjson.snap (insta-snapshots) |
| `//binnacle:binnacle-described-test-source` | src-tree | binnacle/crates/binnacle-described/tests/snapshots/source__a_primary_key_gives_the_same_row_key_in_every_source.snap (insta-snapshots) |
| `//binnacle:binnacle-described-test-where_clauses` | src-tree | binnacle/crates/binnacle-described/tests/support/mod.rs:23 (manifest-dir-read) |
| `//binnacle:binnacle-described-test-where_differential` | src-tree | binnacle/crates/binnacle-described/tests/support/mod.rs:23 (manifest-dir-read) |
| `//binnacle:binnacle-ffi-test-abi` | src-tree | binnacle/crates/binnacle-ffi/tests/abi.rs:16 (manifest-dir-read) |
| `//binnacle:binnacle-ffi-test-c_smoke` | cc, src-tree | binnacle/crates/binnacle-ffi/tests/c_smoke.rs (cc builds tests/smoke.c against include/); the static library is a declared dependency |
| `//binnacle:binnacle-ffi-test-described` | src-tree | binnacle/crates/binnacle-ffi/tests/described.rs:29 (manifest-dir-read) |
| `//binnacle:binnacle-format-test-fixture` | src-tree | binnacle/crates/binnacle-format/tests/fixture.rs:12 (manifest-dir-read) |
| `//binnacle:binnacle-integration-tests-test-cli` | src-tree | binnacle/crates/binnacle-integration-tests/tests/cli.rs (fixtures); the example is a declared dependency |
| `//binnacle:binnacle-integration-tests-test-editing` | src-tree | binnacle/crates/binnacle-integration-tests/tests/snapshots/editing__edit_started_enters_editing_until_edit_ended.snap (insta-snapshots) |
| `//binnacle:binnacle-integration-tests-test-facet_actions` | src-tree | binnacle/crates/binnacle-described/tests/support/mod.rs:23 (manifest-dir-read) |
| `//binnacle:binnacle-integration-tests-test-figures` | src-tree | binnacle/crates/binnacle-described/tests/support/mod.rs:23 (manifest-dir-read) |
| `//binnacle:binnacle-integration-tests-test-moving` | src-tree | binnacle/crates/binnacle-integration-tests/tests/snapshots/moving__moving_a_row_on_sorted_rows_keeps_the_order_shown_and_drops_the_sort_marker.snap (insta-snapshots) |
| `//binnacle:binnacle-integration-tests-test-presentation` | src-tree | binnacle/crates/binnacle-described/tests/support/mod.rs:23 (manifest-dir-read) |
| `//binnacle:binnacle-integration-tests-test-scenario` | src-tree | binnacle/crates/binnacle-integration-tests/tests/snapshots/scenario__identity_table_first_frame.snap (insta-snapshots) |
| `//binnacle:binnacle-integration-tests-test-scrolling` | src-tree | binnacle/crates/binnacle-integration-tests/tests/snapshots/scrolling__size_overrides_follow_keys_and_bound_the_window.snap (insta-snapshots) |
| `//binnacle:binnacle-integration-tests-test-tables_example` | src-tree | binnacle/crates/binnacle-integration-tests/tests/snapshots/tables_example__a_summary_row_draws_blank_where_it_has_no_figure.snap (insta-snapshots) |
| `//binnacle:binnacle-integration-tests-test-verbs` | src-tree | binnacle/crates/binnacle-described/tests/support/mod.rs:23 (manifest-dir-read) |
| `//binnacle:binnacle-integration-tests-test-where_fake` | src-tree | binnacle/crates/binnacle-described/tests/support/mod.rs:23 (manifest-dir-read) |
| `//binnacle:binnacle-layout-test-schema` | src-tree | binnacle/crates/binnacle-layout/tests/schema.rs:14 (manifest-dir-read) |
| `//binnacle:binnacle-ratatui-test-borders` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/borders__a_band_too_thin_for_a_rule_keeps_its_text.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-chart` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/chart__a_gauge_per_state_draws_a_braille_half_ring_filled_to_its_share.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-chart_colours` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/chart_colours__nine_bar_series_hatch_past_six_and_a_declared_colour_shows_as_it_is.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-chart_time` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/chart_time__a_histogram_of_loads_in_block_bars_with_an_empty_bin.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-chart_timeline` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/chart_timeline__a_busy_convoys_row_shows_mixed_columns_and_a_quiet_ones_its_runs.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-checklist` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/checklist__the_checklist_draws_ticks_counts_and_dims_the_values_the_text_condition_rejects_and_says_when_there_are_none.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-compare` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/compare__the_popup_shows_the_comparison_row_and_the_chips_write_each_comparison.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-conditions` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/conditions__a_filtered_columns_header_carries_the_filter_marker_with_a_tilde_while_pending.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-corner` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/corner__the_tiers_layout_in_both_forms_with_and_without_column_tiers.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-drawer` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/drawer__the_drawer_draws_at_the_right_following_focus_and_lit_only_while_focused.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-expand` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/expand__a_toggle_draws_its_mark_pending_only_once_it_has_waited_and_until_answered.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-filter` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/filter__the_field_shows_its_placeholder_text_caret_and_lit_toggles.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-find` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/find__marked_cells_and_the_current_match_are_drawn_in_their_styles.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-grouping` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/grouping__mono.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-grouping_menu` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/grouping_menu__row_level_menu.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-header_form` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/header_form__a_scrolled_span_keeps_its_label_and_marks_where_it_goes_on.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-initial_sizes` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/initial_sizes__a_table_with_a_fixed_a_fit_and_a_fill_column.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-menu` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/menu__the_row_menu_hides_rows_and_its_cursor_wraps.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-null_groups` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/null_groups__a_null_group_reads_null_dim_and_an_empty_one_reads_empty.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-pin_drags` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/pin_drags__on_a_movable_axis_a_pin_dragged_out_unpins_and_moves_and_pins_reorder.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-pivot` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/pivot__quarters_span_their_value_columns_and_the_all_columns_take_both_lines.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-pulse` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/pulse__the_focused_cell_pulses_while_its_locate_is_pending.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-render` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/render__row_headers_show_the_host_s_label_for_each_row_s_key.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-renderers` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/renderers__a_renderer_chosen_per_cell_draws_each_row_its_own_way.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-row_band` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/row_band__a_grouped_row_number_of_two_digits_keeps_a_blank_cell_before_the_first_cell.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-row_menu` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/row_menu__the_help_of_the_entry_under_the_cursor_shows.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-scrollbar` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/scrollbar__a_table_that_overflows_both_ways_draws_both_scrollbars.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-slicers` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/slicers__the_conditions_line_lists_slicers_and_the_parts_of_a_grouping_left_out.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-slow` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/slow__pending_requests_show_on_the_controls_and_the_rows_stay.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-subject_picker` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/subject_picker__the_form_hints_the_picker_and_alt_down_asks_for_it.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-theme` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/theme__catppuccin_degrades_to_ansi_colours_without_full_rgb.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-unmatched` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/unmatched__an_unmatched_row_is_drawn_dimmed_under_the_focus.snap (insta-snapshots) |
| `//binnacle:binnacle-ratatui-test-values` | src-tree | binnacle/crates/binnacle-ratatui/tests/snapshots/values__the_values_example_draws_every_type_through_the_formatter.snap (insta-snapshots) |
| `//binnacle:binnacle-testkit-test-fake_tables` | src-tree | binnacle/crates/binnacle-testkit/tests/fake_tables.rs:18 (manifest-dir-read) |

### cleat (25)

| Target | Needs | Where |
|---|---|---|
| `//cleat:cleat-test-argv_launch` | pty, shell, coreutils, home-env | cleat/crates/cleat/tests/argv_launch.rs:83 |
| `//cleat:cleat-test-attachment_views` | pty, shell, coreutils | cleat/crates/cleat/tests/attachment_views.rs:300 |
| `//cleat:cleat-test-build_metadata` | git, cargo | cleat/crates/cleat/tests/build_metadata.rs:23 (Cargo rebuilding a fixture crate across Git ref updates is the behaviour under test) |
| `//cleat:cleat-test-child_observation` | shell | cleat/crates/cleat/tests/child_observation.rs:13 |
| `//cleat:cleat-test-cli` | pty, shell, coreutils | cleat/crates/cleat/tests/cli.rs:54 |
| `//cleat:cleat-test-clipboard` | pty, shell, coreutils | cleat/crates/cleat/tests/clipboard.rs:200 |
| `//cleat:cleat-test-declared_environment` | pty, shell, coreutils | cleat/crates/cleat/tests/declared_environment.rs:43 |
| `//cleat:cleat-test-exited_session` | pty, shell, coreutils | cleat/crates/cleat/tests/exited_session.rs:174 |
| `//cleat:cleat-test-fd_transfer` | pty | cleat/crates/cleat/tests/fd_transfer.rs:234 |
| `//cleat:cleat-test-generations` | pty, shell, coreutils | cleat/crates/cleat/tests/generations.rs:4 |
| `//cleat:cleat-test-graph_segmentation_casts` | src-tree, ignored: GRAPH_OUT spike dump | cleat/crates/cleat/tests/graph_segmentation_casts.rs:105 |
| `//cleat:cleat-test-image_backing` | pty, shell, coreutils | cleat/crates/cleat/tests/image_backing.rs:69 |
| `//cleat:cleat-test-lifecycle` | pty, shell, coreutils, tool:zsh (optional, falls back to bash), tool:tput (optional) | cleat/crates/cleat/tests/lifecycle.rs:571 |
| `//cleat:cleat-test-output_cycles` | pty, shell, coreutils, fixed-path | cleat/crates/cleat/tests/output_cycles.rs:435 |
| `//cleat:cleat-test-program_status_attach` | pty, shell, coreutils | cleat/crates/cleat/tests/program_status_attach.rs:27 |
| `//cleat:cleat-test-provider_end` | pty, shell, coreutils | cleat/crates/cleat/tests/provider_end.rs:48 |
| `//cleat:cleat-test-provider_transfer` | pty, shell, coreutils | cleat/crates/cleat/tests/provider_transfer.rs:250 |
| `//cleat:cleat-test-proxy_command` | shell | cleat/crates/cleat/tests/proxy_command.rs:29 |
| `//cleat:cleat-test-proxy_command_ffi` | cc, src-tree | cleat/crates/cleat/tests/proxy_command_ffi.rs:92 |
| `//cleat:cleat-test-remote_transport` | pty, shell, coreutils | cleat/crates/cleat/tests/remote_transport.rs:31 |
| `//cleat:cleat-test-screen_queries` | pty, shell, coreutils | cleat/crates/cleat/tests/screen_queries.rs:78 |
| `//cleat:cleat-test-socket_connect` | pty, shell, coreutils | cleat/crates/cleat/tests/socket_connect.rs:120 |
| `//cleat:cleat-test-transfer` | pty, shell, coreutils | cleat/crates/cleat/tests/transfer.rs:97 |
| `//cleat:cleat-test-vt` | undeclared-input (checks the build-host CLEAT_GHOSTTY_PREFIX library directory at runtime), tool:ldd (only when Ghostty is linked dynamically) | cleat/crates/cleat/tests/vt.rs:718 |
| `//cleat:cleat-unittest` | pty, shell, coreutils, tool:tput, src-tree | cleat/crates/cleat/src/platform/terminal/unix.rs:169 |

### drydock (23)

| Target | Needs | Where |
|---|---|---|
| `//drydock:drydock-agent-bin-drydock-agent-unittest` | coreutils | drydock/crates/drydock-agent/src/main.rs:290 |
| `//drydock:drydock-agent-test-activity` | shell, coreutils | drydock/crates/drydock-agent/tests/activity.rs:42 |
| `//drydock:drydock-agent-test-contract` | curl, shell | drydock/crates/drydock-agent/tests/contract.rs:961 |
| `//drydock:drydock-agent-test-frozen` | network, curl, shell, coreutils | drydock/crates/drydock-agent/tests/frozen.rs:28 (fetches previous agent from ghcr.io unless DRYDOCK_PREVIOUS_AGENT set) |
| `//drydock:drydock-agent-test-processes` | shell, coreutils | drydock/crates/drydock-agent/tests/processes.rs:89 |
| `//drydock:drydock-agent-test-services` | shell, coreutils | drydock/crates/drydock-agent/tests/services.rs:14 |
| `//drydock:drydock-agent-test-ssh_gateway` | sshd, ssh, ssh-keygen, shell, coreutils | drydock/crates/drydock-transport/tests/support/sshd.rs:28 (via drydock-agent/tests/ssh_gateway.rs:21) |
| `//drydock:drydock-agent-test-upgrade` | shell, coreutils | drydock/crates/drydock-agent/tests/upgrade.rs:57 |
| `//drydock:drydock-agent-unittest` | shell, ignored: nftables/root/netns (tools/test-agent-egress.sh) | drydock/crates/drydock-agent/src/server.rs (sh fixtures); capture binds ports the OS reports free |
| `//drydock:drydock-host-test-client` | shell | drydock/crates/drydock-host/tests/client.rs:134 |
| `//drydock:drydock-host-test-conformance` | python3, undeclared-input, src-tree | drydock/crates/drydock-host/tests/conformance.rs:165 (also runs python3 -m unittest over ../../tools at :321) |
| `//drydock:drydock-host-test-local` | shell, coreutils, src-tree | drydock/crates/drydock-host/tests/local.rs; the agent is a declared dependency |
| `//drydock:drydock-host-unittest` | shell | drydock/crates/drydock-host/src/kit/mod.rs:201 |
| `//drydock:drydock-test-carried` | shell, coreutils, src-tree | drydock/crates/drydock/tests/carried.rs; the agent is a declared dependency |
| `//drydock:drydock-test-cli` | coreutils | drydock/crates/drydock/tests/cli.rs:475 (managed host command "false"; likely passes even if absent) |
| `//drydock:drydock-test-egress` | coreutils | drydock/crates/drydock/tests/egress.rs:206 (cat, only when run as root) |
| `//drydock:drydock-test-exposures` | curl | drydock/crates/drydock/tests/exposures.rs:247 |
| `//drydock:drydock-test-local` | python3, src-tree | drydock/crates/drydock/tests/local.rs:141 (python3) |
| `//drydock:drydock-test-parents` | src-tree | drydock/crates/drydock/tests/parents.rs |
| `//drydock:drydock-test-ssh_host` | sshd, ssh, ssh-keygen, coreutils | drydock/crates/drydock-transport/tests/support/sshd.rs:28 (via drydock/tests/ssh_host.rs:51) |
| `//drydock:drydock-transport-test-contract` | sshd, ssh, ssh-keygen, coreutils | drydock/crates/drydock-transport/tests/support/sshd.rs:28 (via contract.rs:172) |
| `//drydock:drydock-transport-unittest` | coreutils | drydock/crates/drydock-transport/src/ssh.rs:303 |
| `//drydock:drydock-unittest` | sshd, ssh, ssh-keygen, tool:rustc, coreutils, src-tree | drydock/crates/drydock/src/agent/tests.rs:582 (sshd); rustc at drydock/crates/drydock/tools_image_pin.rs:69 |

### fearnought (4)

| Target | Needs | Where |
|---|---|---|
| `//fearnought:conversation-events-unittest` | src-tree | fearnought/crates/conversation-events/src/tests.rs:304 (manifest-dir-read) |
| `//fearnought:fearnought-client-test-watch` | shell, coreutils | fearnought/crates/fearnought-client/tests/watch.rs:409 (fake ssh #!/bin/sh script on PATH; kill at :466) |
| `//fearnought:fearnought-test-feeders` | src-tree, ignored: node, python3 | fearnought/crates/fearnought/tests/feeders.rs:84 |
| `//fearnought:fearnought-test-server` | shell | fearnought/crates/fearnought/tests/server.rs:101 |

### flotilla (65)

| Target | Needs | Where |
|---|---|---|
| `//flotilla:flotilla-admission-test-integration` | src-tree | flotilla/tests/support/integration_modules.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-admission-unittest` | git | flotilla/crates/flotilla-admission/src/project_ops.rs:1944 |
| `//flotilla:flotilla-agent-unittest` | git, shell, coreutils, src-tree | flotilla/crates/flotilla-agent/src/adapter.rs:3656 |
| `//flotilla:flotillad-bin-flotillad-unittest` | git | flotilla/crates/flotillad/src/validate.rs |
| `//flotilla:flotilla-charter-unittest` | git | flotilla/crates/flotilla-charter/src/charter_store.rs:452 |
| `//flotilla:flotilla-cli-test-attach` | shell, coreutils | flotilla/crates/flotilla-cli/tests/attach.rs:47 |
| `//flotilla:flotilla-client-unittest` | shell, home-env | flotilla/crates/flotilla-client/src/endpoint.rs:345 |
| `//flotilla:flotilla-cloud-agent-unittest` | src-tree | flotilla/crates/flotilla-cloud-agent/src/testing.rs:33 (manifest-dir-read) |
| `//flotilla:flotilla-connector-claude-code-test-session_log` | src-tree, gated: claude CLI + network + CLAUDE_CODE_OAUTH_TOKEN when a recorded fixture is missing | flotilla/crates/flotilla-connector-claude-code/tests/session_log.rs:102 |
| `//flotilla:flotilla-connector-codex-test-session_log` | src-tree, gated: codex CLI + network when a recorded fixture is missing | flotilla/crates/flotilla-connector-codex/tests/session_log.rs:169 |
| `//flotilla:flotilla-core-test-image_check` | git | flotilla/crates/flotilla-core/tests/image_check.rs:420 |
| `//flotilla:flotilla-core-unittest` | git | flotilla/crates/flotilla-core/src/repository_inspection.rs:424 |
| `//flotilla:flotilla-credentials-unittest` | git, shell, coreutils, tool:tar | flotilla/crates/flotilla-credentials/src/vessel_config.rs:477 |
| `//flotilla:flotilla-crew-test-integration` | git, python3 (or tool:uv), src-tree | flotilla/crates/flotilla-crew/tests/integration/review_bundle_aggregator.rs:21 |
| `//flotilla:flotilla-crew-unittest` | src-tree | flotilla/crates/flotilla-crew/src/leaf_engine/tests/change_request_authority.rs:139 (manifest-dir-read) |
| `//flotilla:flotilla-daemon-test-daemon_allocations` | coreutils (probable: TestDaemon host directories run real mkdir/mv/rmdir/rm and sh when a checkout is provisioned) | flotilla/crates/flotilla-discovery-testkit/src/lib.rs:304 |
| `//flotilla:flotilla-daemon-test-dummy_fleet_load` | coreutils (mkdir/mv/rm via fake_discovery_with_host_directories), ignored: git in load_baseline | flotilla/crates/flotilla-daemon/tests/dummy_fleet_load.rs:202 |
| `//flotilla:flotilla-daemon-test-integration` | git, coreutils, src-tree | flotilla/crates/flotilla-daemon/tests/integration/standing_two_homes.rs:88; Fearnought and its feeders are declared dependencies |
| `//flotilla:flotilla-daemon-test-otel_trace` | coreutils (probable: TestDaemon host directories run real mkdir/mv/rmdir/rm and sh when a checkout is provisioned) | flotilla/crates/flotilla-discovery-testkit/src/lib.rs:304 |
| `//flotilla:flotilla-daemon-unittest` | git, shell, coreutils, cargo (+rustc), src-tree | flotilla/crates/flotilla-daemon/src/environment_tools.rs (the contained Cargo profile is the program under test) |
| `//flotilla:flotilla-discovery-test-integration` | src-tree | flotilla/tests/support/integration_modules.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-discovery-testkit-unittest` | shell, coreutils | flotilla/crates/flotilla-discovery-testkit/src/native_process.rs:72 |
| `//flotilla:flotilla-drydock-unittest` | shell, coreutils (ps), src-tree, gated: sshd+ssh-keygen when /usr/sbin/sshd or FLOTILLA_TEST_SSHD present | flotilla/crates/flotilla-drydock/src/host/tests.rs:240 |
| `//flotilla:flotilla-engine-store-test-schema` | src-tree | flotilla/crates/flotilla-engine-store/tests/schema.rs:9 (manifest-dir-read) |
| `//flotilla:flotilla-environment-unittest` | shell, coreutils, src-tree, ignored: docker (busybox container test) | flotilla/crates/flotilla-environment/src/environment/runner.rs:314 |
| `//flotilla:flotilla-fake-forge-test-fixture_conformance` | src-tree | flotilla/crates/flotilla-fake-forge/tests/fixture_conformance.rs:47 (manifest-dir-read) |
| `//flotilla:flotilla-fake-forge-test-install_script` | shell, coreutils, tool:openssl | flotilla/crates/flotilla-fake-forge/tests/install_script.rs:20 |
| `//flotilla:flotilla-fake-forge-test-seed_generation` | src-tree | flotilla/crates/flotilla-fake-forge/tests/seed_generation.rs:19 (manifest-dir-read) |
| `//flotilla:flotilla-fake-forge-unittest` | git, src-tree | flotilla/crates/flotilla-fake-forge/src/git_tests.rs:16 |
| `//flotilla:flotilla-forge-forgejo-unittest` | src-tree | flotilla/crates/flotilla-forge-forgejo/src/discovery.rs:350 (manifest-dir-read) |
| `//flotilla:flotilla-manifest-unittest` | src-tree, ignored: live Wheelhouse socket (WHEELHOUSE_TEST_SOCKET) | flotilla/crates/flotilla-manifest/src/wire/tests.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-presentation-unittest` | src-tree | flotilla/crates/flotilla-presentation/src/lib.rs:169 (manifest-dir-read) |
| `//flotilla:flotilla-protocol-test-build_identity` | src-tree | flotilla/crates/build_identity.rs:192 (manifest-dir-read) |
| `//flotilla:flotilla-provider-runtime-unittest` | shell, coreutils, ignored: ssh to localhost | flotilla/crates/flotilla-provider-runtime/src/ssh_runner.rs:468 |
| `//flotilla:flotilla-provisioning-test-access_delivery_kinds` | src-tree | flotilla/crates/flotilla-provisioning/tests/schema_support/mod.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-provisioning-test-account_access_kinds` | src-tree | flotilla/crates/flotilla-provisioning/tests/schema_support/mod.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-provisioning-test-artifact_kinds` | src-tree | flotilla/crates/flotilla-provisioning/tests/schema_support/mod.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-provisioning-test-crew_kinds` | src-tree | flotilla/crates/flotilla-provisioning/tests/schema_support/mod.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-provisioning-test-definition_kinds` | src-tree | flotilla/crates/flotilla-provisioning/tests/schema_support/mod.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-provisioning-test-forge_observation_kinds` | src-tree | flotilla/crates/flotilla-provisioning/tests/schema_support/mod.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-provisioning-test-host_kinds` | src-tree | flotilla/crates/flotilla-provisioning/tests/host_kinds.rs:117 (manifest-dir-read) |
| `//flotilla:flotilla-provisioning-test-integration` | src-tree | flotilla/tests/support/integration_modules.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-provisioning-test-manifest_root_kinds` | src-tree | flotilla/crates/flotilla-provisioning/tests/schema_support/mod.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-provisioning-test-placement_kinds` | src-tree | flotilla/crates/flotilla-provisioning/tests/schema_support/mod.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-provisioning-test-project_kinds` | src-tree | flotilla/crates/flotilla-provisioning/tests/schema_support/mod.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-provisioning-test-repository_kinds` | src-tree | flotilla/crates/flotilla-provisioning/tests/schema_support/mod.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-provisioning-test-standing_role_kinds` | src-tree | flotilla/crates/flotilla-provisioning/tests/schema_support/mod.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-provisioning-test-stored_kinds` | src-tree | flotilla/crates/flotilla-provisioning/tests/schema_support/mod.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-provisioning-unittest` | git, coreutils | flotilla/crates/flotilla-provisioning/src/test_git_repo.rs:55 |
| `//flotilla:flotilla-resources-test-head_watch` | git | flotilla/crates/flotilla-resources/tests/head_watch.rs:19 |
| `//flotilla:flotilla-resources-unittest` | src-tree | flotilla/crates/flotilla-resources/src/image_layer/stdlib.rs:276 (manifest-dir-read) |
| `//flotilla:flotilla-schema-sqlite-test-integration` | src-tree, ignored: load benchmark | flotilla/tests/support/integration_modules.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-schema-test-integration` | src-tree | flotilla/tests/support/integration_modules.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-store-testkit-test-integration` | src-tree | flotilla/tests/support/integration_modules.rs:8 (manifest-dir-read) |
| `//flotilla:flotilla-table-unittest` | src-tree | flotilla/crates/flotilla-table/src/tests.rs:18 (manifest-dir-read) |
| `//flotilla:flotilla-terminal-unittest` | cc, shell, coreutils | flotilla/crates/flotilla-terminal/src/cleat/turnover/tests.rs:229 |
| `//flotilla:flotillad-test-binary` | src-tree | flotilla/crates/flotillad/tests/binary.rs; the graph is a declared input |
| `//flotilla:flotilla-test-ssh_daemon_endpoint` | shell, coreutils, home-env | flotilla/tests/ssh_daemon_endpoint.rs:38 |
| `//flotilla:flotilla-tui-bin-flotilla-tui-unittest` | src-tree | flotilla/crates/flotilla-tui/src/widgets/snapshots/flotilla_tui__widgets__table__tests__older_finished_convoys_snapshot.snap (insta-snapshots) |
| `//flotilla:flotilla-tui-test-convoy_view_e2e` | coreutils (probable: TestDaemon host directories run real mkdir/mv/rmdir/rm and sh when a checkout is provisioned) | flotilla/crates/flotilla-discovery-testkit/src/lib.rs:304 |
| `//flotilla:flotilla-tui-test-independent_attach` | shell, coreutils | flotilla/crates/flotilla-tui/tests/independent_attach.rs:23 |
| `//flotilla:flotilla-tui-test-stock_skill_commands` | src-tree | flotilla/crates/flotilla-tui/tests/stock_skill_commands.rs:41 (manifest-dir-read) |
| `//flotilla:flotilla-tui-unittest` | home-env, src-tree | flotilla/crates/flotilla-tui/src/ui_helpers.rs:464 |
| `//flotilla:flotilla-vcs-unittest` | git, coreutils, tool:tar, src-tree, ignored: fallocate large-target run | flotilla/crates/flotilla-vcs/src/vcs.rs:2811 |
| `//flotilla:flotilla-vessel-delivery-unittest` | shell, coreutils | flotilla/crates/flotilla-vessel-delivery/src/execute/tests.rs:41 |

### jackstay (39)

| Target | Needs | Where |
|---|---|---|
| `//jackstay:jackstay-net-test-loopback` | lib:libpipewire-0.3 (links jackstay built with backend-linux), gated-off: vp9 feature not enabled in Buck (target builds empty) | jackstay/crates/jackstay-net/tests/loopback.rs:5 |
| `//jackstay:jackstay-net-test-receiver` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-net-test-sender` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-net-unittest` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-producer-test-lifecycle` | lib:libpipewire-0.3 (links jackstay built with backend-linux), ignored: helper-process entry point (spawned via current_exe) | jackstay/crates/jackstay-producer/tests/lifecycle.rs:179 |
| `//jackstay:jackstay-producer-unittest` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-acquisition_admission` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-acquisition_arena` | lib:libpipewire-0.3 (links jackstay built with backend-linux), ignored: helper-process entry points (spawned via current_exe) | jackstay/crates/jackstay/tests/acquisition_arena.rs:272 |
| `//jackstay:jackstay-test-acquisition_cleanup` | lib:libpipewire-0.3 (links jackstay built with backend-linux), ignored: helper-process entry points (spawned via current_exe) | jackstay/crates/jackstay/tests/acquisition_cleanup.rs:174 |
| `//jackstay:jackstay-test-acquisition_cpu_server_ffi` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-acquisition_d3d11_ffi` | lib:libpipewire-0.3 (links jackstay built with backend-linux), gated-off-on-linux:windows | jackstay/crates/jackstay/tests/acquisition_d3d11_ffi.rs:1 |
| `//jackstay:jackstay-test-acquisition_ffi` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-acquisition_producer_ffi` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-acquisition_reconfiguration` | lib:libpipewire-0.3 (links jackstay built with backend-linux), ignored: helper-process entry points (spawned via current_exe) | jackstay/crates/jackstay/tests/acquisition_reconfiguration.rs:107 |
| `//jackstay:jackstay-test-acquisition_release` | lib:libpipewire-0.3 (links jackstay built with backend-linux), ignored: helper-process entry points (spawned via current_exe) | jackstay/crates/jackstay/tests/acquisition_release.rs:285 |
| `//jackstay:jackstay-test-acquisition_retirement` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-acquisition_session` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-acquisition_socket` | lib:libpipewire-0.3 (links jackstay built with backend-linux), ignored: helper-process entry points (spawned via current_exe) | jackstay/crates/jackstay/tests/acquisition_socket.rs:311 |
| `//jackstay:jackstay-test-acquisition_wait` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-acquisition_writer` | lib:libpipewire-0.3 (links jackstay built with backend-linux), ignored: helper-process entry points (spawned via current_exe) | jackstay/crates/jackstay/tests/acquisition_writer.rs:239 |
| `//jackstay:jackstay-test-affordances_ffi` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-handshake` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-handshake_ffi` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-input_ffi` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-input_sessions` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-input_transport` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-local_ffi_process` | lib:libpipewire-0.3 (links jackstay built with backend-linux), ignored: helper-process entry points (spawned via current_exe) | jackstay/crates/jackstay/tests/local_ffi_process.rs:381 |
| `//jackstay:jackstay-test-native_arena_macos` | lib:libpipewire-0.3 (links jackstay built with backend-linux), gated-off-on-linux:macos | jackstay/crates/jackstay/tests/native_arena_macos.rs:1 |
| `//jackstay:jackstay-test-native_arena_windows` | lib:libpipewire-0.3 (links jackstay built with backend-linux), gated-off-on-linux:windows | jackstay/crates/jackstay/tests/native_arena_windows.rs:1 |
| `//jackstay:jackstay-test-native_arena_windows_process` | lib:libpipewire-0.3 (links jackstay built with backend-linux), gated-off-on-linux:windows | jackstay/crates/jackstay/tests/native_arena_windows_process.rs:1 |
| `//jackstay:jackstay-test-native_arena_xpc` | lib:libpipewire-0.3 (links jackstay built with backend-linux), gated-off-on-linux:macos | jackstay/crates/jackstay/tests/native_arena_xpc.rs:1 |
| `//jackstay:jackstay-test-native_arena_xpc_process` | lib:libpipewire-0.3 (links jackstay built with backend-linux), gated-off-on-linux:macos | jackstay/crates/jackstay/tests/native_arena_xpc_process.rs:1 |
| `//jackstay:jackstay-test-playback` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-playback_ffi` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-recording` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-scroll_metadata` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//jackstay:jackstay-test-swift_bindings` | src-tree, lib:libpipewire-0.3 (links jackstay built with backend-linux), gated-off-on-linux:macos | jackstay/crates/jackstay/tests/swift_bindings.rs:1 |
| `//jackstay:jackstay-test-wgc_capture_windows` | lib:libpipewire-0.3 (links jackstay built with backend-linux), gated-off-on-linux:windows | jackstay/crates/jackstay/tests/wgc_capture_windows.rs:1 |
| `//jackstay:jackstay-unittest` | cc, lib:libpipewire-0.3 (runtime shared library), dev:dri (optional: skips when /dev/dri/renderD128 absent), lib:libvulkan (optional, dlopen) | jackstay/crates/jackstay/src/native/linux/vulkan.rs:763 |

### luchs (12)

| Target | Needs | Where |
|---|---|---|
| `//luchs:luchs-bin-luchs-unittest` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//luchs:luchs-test-affordances` | python3, lib:libpipewire-0.3 (links jackstay built with backend-linux) | luchs/crates/luchs/tests/affordances.rs:442 |
| `//luchs:luchs-test-capture_policy` | python3, lib:libpipewire-0.3 (links jackstay built with backend-linux) | luchs/crates/luchs/tests/capture_policy.rs:159 |
| `//luchs:luchs-test-cli` | python3, lib:libpipewire-0.3 (links jackstay built with backend-linux) | luchs/crates/luchs/tests/cli.rs:63 |
| `//luchs:luchs-test-helper_protocol` | python3, lib:libpipewire-0.3 (links jackstay built with backend-linux) | luchs/crates/luchs/tests/helper_protocol.rs:395 |
| `//luchs:luchs-test-input_executor` | python3, lib:libpipewire-0.3 (links jackstay built with backend-linux) | luchs/crates/luchs/tests/input_executor.rs:10 |
| `//luchs:luchs-test-live_macos` | lib:libpipewire-0.3 (links jackstay built with backend-linux), gated-off-on-linux:macos | luchs/crates/luchs/tests/live_macos.rs:2 |
| `//luchs:luchs-test-live_macos_affordances` | lib:libpipewire-0.3 (links jackstay built with backend-linux), gated-off-on-linux:macos | luchs/crates/luchs/tests/live_macos_affordances.rs:2 |
| `//luchs:luchs-test-live_macos_presentation` | src-tree, lib:libpipewire-0.3 (links jackstay built with backend-linux), gated-off-on-linux:macos | luchs/crates/luchs/tests/live_macos_presentation.rs:2 |
| `//luchs:luchs-test-presentation` | python3, lib:libpipewire-0.3 (links jackstay built with backend-linux) | luchs/crates/luchs/tests/presentation.rs:109 |
| `//luchs:luchs-test-source` | python3, lib:libpipewire-0.3 (links jackstay built with backend-linux) | luchs/crates/luchs/tests/source.rs:230 |
| `//luchs:luchs-unittest` | python3, lib:libpipewire-0.3 (links jackstay built with backend-linux) | luchs/crates/luchs/src/arena_capture_tests.rs:31 |

### porthole (19)

| Target | Needs | Where |
|---|---|---|
| `//porthole:jackstay-bridge-bin-jackstay-bridge-unittest` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//porthole:jackstay-bridge-unittest` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//porthole:porthole-bin-porthole-unittest` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//porthole:porthole-test-agents_cli` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//porthole:porthole-test-capture_session_cli` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//porthole:porthole-test-record_cli` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//porthole:porthole-test-status_cli` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//porthole:porthole-unittest` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//porthole:portholed-bin-portholed-unittest` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//porthole:portholed-test-cli_info` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//porthole:portholed-test-cpu_viewer_e2e` | lib:libpipewire-0.3 (links jackstay built with backend-linux), ignored: needs a viewer binary and live capture | porthole/crates/portholed/tests/cpu_viewer_e2e.rs:12 |
| `//porthole:portholed-test-input_executor_live` | lib:libpipewire-0.3 (links jackstay built with backend-linux), gated-off-on-linux:macos | porthole/crates/portholed/tests/input_executor_live.rs:4 |
| `//porthole:portholed-test-self_find_e2e` | lib:libpipewire-0.3 (links jackstay built with backend-linux), gated-off-on-linux:macos | porthole/crates/portholed/tests/self_find_e2e.rs:1 |
| `//porthole:portholed-test-slice_a_e2e` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//porthole:portholed-test-slice_b_e2e` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//porthole:portholed-test-slice_c_e2e` | lib:libpipewire-0.3 (links jackstay built with backend-linux) | jackstay/crates/jackstay/build.rs:104 (pkg-config links libpipewire-0.3) |
| `//porthole:portholed-unittest` | lib:libpipewire-0.3 (links jackstay built with backend-linux), gated: host-daemon:pipewire, host-daemon:wayland, dev:dri when PORTHOLE_LIVE_KDE_NATIVE_SMOKE set (also #[ignore]) | porthole/crates/portholed/src/capture_registry/native_session_linux.rs:398 |
| `//porthole:xtask-test-macos_bundle` | cargo, src-tree | porthole/crates/xtask/tests/macos_bundle.rs (xtask drives cargo metadata on fixture workspaces: Cargo is what it drives) |
| `//porthole:xtask-unittest` | src-tree | porthole/crates/xtask/src/macos_bundle.rs:369 (manifest-dir-read) |

### rigging (11)

| Target | Needs | Where |
|---|---|---|
| `//rigging:flotilla-cbor-test-cbor_corpus` | src-tree | rigging/crates/flotilla-cbor/tests/cbor_corpus.rs:10 (manifest-dir-read) |
| `//rigging:purser-test-inject` | shell, curl | rigging/crates/purser/tests/inject.rs:143 |
| `//rigging:rigging-condition-test-conformance` | src-tree | rigging/crates/rigging-condition/tests/conformance/corpus.rs:19 (manifest-dir-read) |
| `//rigging:rigging-process-unittest` | shell, coreutils | rigging/crates/rigging-process/src/lib.rs:1045 |
| `//rigging:rigging-replay-testkit-unittest` | shell, coreutils | rigging/crates/rigging-replay-testkit/src/tests.rs:522 |
| `//rigging:rigging-ssh-test-contract` | sshd, ssh, ssh-keygen, shell, coreutils, src-tree | rigging/crates/rigging-ssh/tests/common/mod.rs:26 |
| `//rigging:rigging-ssh-unittest` | coreutils | rigging/crates/rigging-ssh/src/process.rs:107 |
| `//rigging:rigging-verbs-test-wire` | src-tree | rigging/crates/rigging-verbs/tests/wire.rs:7 (manifest-dir-read) |
| `//rigging:tender-test-bindings` | sshd, ssh, ssh-keygen, shell, coreutils | rigging/crates/tender/tests/common/ssh.rs:49 (via bindings.rs:191); sh at tests/common/node.rs:162 |
| `//rigging:tender-test-ssh_adapter` | sshd, ssh, ssh-keygen, coreutils | rigging/crates/tender/tests/common/ssh.rs:49 (via ssh_adapter.rs:429) |
| `//rigging:tender-unittest` | shell | rigging/crates/tender/src/cli.rs:438 |

### wheelhouse (16)

| Target | Needs | Where |
|---|---|---|
| `//wheelhouse:wheelhouse-core-bin-wheelhouse-replay-unittest` | src-tree | wheelhouse/crates/wheelhouse-core/src/snapshots/wheelhouse_core__cutover_tests__default_placement_tree.snap (insta-snapshots) |
| `//wheelhouse:wheelhouse-core-test-replay` | src-tree, ignored: some replay checks | wheelhouse/crates/wheelhouse-core/tests/replay.rs:222 |
| `//wheelhouse:wheelhouse-core-test-suggested_layout` | src-tree | wheelhouse/crates/wheelhouse-core/tests/suggested_layout.rs:27 (manifest-dir-read) |
| `//wheelhouse:wheelhouse-core-unittest` | shell, src-tree | wheelhouse/crates/wheelhouse-core/src/workspace_layout.rs:1153 |
| `//wheelhouse:wheelhouse-ffi-test-agent_publication` | python3 | wheelhouse/crates/wheelhouse-ffi/tests/agent_publication.rs:99 |
| `//wheelhouse:wheelhouse-git-watcher-unittest` | git, curl, shell, coreutils | wheelhouse/crates/wheelhouse-git-watcher/src/tests.rs:50 |
| `//wheelhouse:wheelhouse-glyph-cache-test-cbdt` | src-tree | wheelhouse/crates/wheelhouse-glyph-cache/tests/cbdt.rs:17 (manifest-dir-read) |
| `//wheelhouse:wheelhouse-glyph-cache-test-sfnt` | src-tree | wheelhouse/crates/wheelhouse-glyph-cache/tests/sfnt.rs:124 (manifest-dir-read) |
| `//wheelhouse:wheelhouse-ingress-unittest` | shell, coreutils | wheelhouse/crates/wheelhouse-ingress/src/connector.rs:124 |
| `//wheelhouse:wheelhouse-rich-text-unittest` | src-tree, ignored: scale test | wheelhouse/crates/wheelhouse-rich-text/src/scale_tests.rs:136 |
| `//wheelhouse:wheelhouse-tables-test-fixture` | src-tree | wheelhouse/crates/wheelhouse-tables/tests/fixture.rs:15 (manifest-dir-read) |
| `//wheelhouse:wheelhouse-terminal-unittest` | src-tree | wheelhouse/crates/wheelhouse-terminal/src/snapshots/wheelhouse_terminal__placement_tests__default_placement_64.snap (insta-snapshots) |
| `//wheelhouse:wheelhouse-text-test-inputs` | src-tree, ignored: host system fonts | wheelhouse/crates/wheelhouse-text/tests/inputs.rs:41 |
| `//wheelhouse:wheelhouse-text-test-parity` | src-tree, ignored: tool:fc-match and host system fonts | wheelhouse/crates/wheelhouse-text/tests/parity.rs:78 |
| `//wheelhouse:wheelhouse-text-test-properties` | src-tree | wheelhouse/crates/wheelhouse-text/tests/common/mod.rs:27 (manifest-dir-read) |
| `//wheelhouse:wheelhouse-text-test-snapshots` | src-tree | wheelhouse/crates/wheelhouse-text/tests/snapshots/snapshots__max_lines_without_an_ellipsis_drops_the_rest.snap (insta-snapshots) |

## Every target that can

`//binnacle:binnacle-chart-test-bar`, `//binnacle:binnacle-chart-test-bar_properties`, `//binnacle:binnacle-chart-test-colour_rules`, `//binnacle:binnacle-chart-test-histogram`, `//binnacle:binnacle-chart-test-inference`, `//binnacle:binnacle-chart-test-interact`, `//binnacle:binnacle-chart-test-interact_properties`, `//binnacle:binnacle-chart-test-level_of_detail`, `//binnacle:binnacle-chart-test-level_of_detail_properties`, `//binnacle:binnacle-chart-test-stat_gauge`, `//binnacle:binnacle-chart-test-state_timeline`, `//binnacle:binnacle-chart-test-state_timeline_properties`, `//binnacle:binnacle-chart-test-time_series`, `//binnacle:binnacle-chart-test-time_series_properties`, `//binnacle:binnacle-chart-unittest`, `//binnacle:binnacle-cli-test-flatten`, `//binnacle:binnacle-cli-test-no_terminal`, `//binnacle:binnacle-cli-unittest`, `//binnacle:binnacle-core-test-action_mark_properties`, `//binnacle:binnacle-core-test-axis_measure`, `//binnacle:binnacle-core-test-axis_state`, `//binnacle:binnacle-core-test-column_collapse`, `//binnacle:binnacle-core-test-column_expand_properties`, `//binnacle:binnacle-core-test-corner`, `//binnacle:binnacle-core-test-corner_properties`, `//binnacle:binnacle-core-test-expand_properties`, `//binnacle:binnacle-core-test-grouping_menu`, `//binnacle:binnacle-core-test-header_form_properties`, `//binnacle:binnacle-core-test-machine`, `//binnacle:binnacle-core-test-move_properties`, `//binnacle:binnacle-core-test-pick_properties`, `//binnacle:binnacle-core-test-pivot`, `//binnacle:binnacle-core-test-pivot_sort`, `//binnacle:binnacle-core-test-refilter_properties`, `//binnacle:binnacle-core-test-refuse_properties`, `//binnacle:binnacle-core-test-reveal_properties`, `//binnacle:binnacle-core-test-row_action_properties`, `//binnacle:binnacle-core-test-slicers`, `//binnacle:binnacle-core-test-sort_properties`, `//binnacle:binnacle-core-test-summary_items`, `//binnacle:binnacle-core-test-summary_properties`, `//binnacle:binnacle-core-unittest`, `//binnacle:binnacle-described-http-unittest`, `//binnacle:binnacle-described-test-chart_metadata`, `//binnacle:binnacle-described-test-encoding_properties`, `//binnacle:binnacle-described-test-facets`, `//binnacle:binnacle-described-test-items`, `//binnacle:binnacle-described-test-picker`, `//binnacle:binnacle-described-test-sort_properties`, `//binnacle:binnacle-described-test-subject`, `//binnacle:binnacle-described-unittest`, `//binnacle:binnacle-ffi-test-embedding`, `//binnacle:binnacle-ffi-test-mirror`, `//binnacle:binnacle-ffi-unittest`, `//binnacle:binnacle-format-test-format`, `//binnacle:binnacle-format-test-interval`, `//binnacle:binnacle-format-test-palette`, `//binnacle:binnacle-format-test-palette_vision`, `//binnacle:binnacle-format-test-properties`, `//binnacle:binnacle-format-test-roles_units`, `//binnacle:binnacle-format-unittest`, `//binnacle:binnacle-group-test-bucket_model`, `//binnacle:binnacle-group-test-items_model`, `//binnacle:binnacle-group-test-layer_model`, `//binnacle:binnacle-group-test-memory_model`, `//binnacle:binnacle-group-test-path_keys`, `//binnacle:binnacle-group-test-pivot_model`, `//binnacle:binnacle-group-unittest`, `//binnacle:binnacle-integration-tests-test-chart_live_fake`, `//binnacle:binnacle-integration-tests-test-chart_live_timeline`, `//binnacle:binnacle-integration-tests-test-edit_properties`, `//binnacle:binnacle-integration-tests-test-hide_properties`, `//binnacle:binnacle-integration-tests-test-notice_properties`, `//binnacle:binnacle-integration-tests-test-properties`, `//binnacle:binnacle-integration-tests-test-row_actions`, `//binnacle:binnacle-layout-test-charts`, `//binnacle:binnacle-layout-test-document`, `//binnacle:binnacle-layout-test-grand_total`, `//binnacle:binnacle-layout-test-grid`, `//binnacle:binnacle-layout-unittest`, `//binnacle:binnacle-memory-test-base_change_properties`, `//binnacle:binnacle-memory-test-base_changes`, `//binnacle:binnacle-memory-test-column_filter`, `//binnacle:binnacle-memory-test-column_filter_properties`, `//binnacle:binnacle-memory-test-column_sort_properties`, `//binnacle:binnacle-memory-test-comparison_properties`, `//binnacle:binnacle-memory-test-copy`, `//binnacle:binnacle-memory-test-copy_properties`, `//binnacle:binnacle-memory-test-find_properties`, `//binnacle:binnacle-memory-test-hide_properties`, `//binnacle:binnacle-memory-test-identity`, `//binnacle:binnacle-memory-test-interner`, `//binnacle:binnacle-memory-test-memory_source`, `//binnacle:binnacle-memory-test-moves`, `//binnacle:binnacle-memory-test-pump`, `//binnacle:binnacle-memory-test-quick_filter_properties`, `//binnacle:binnacle-memory-test-sort`, `//binnacle:binnacle-memory-test-sort_properties`, `//binnacle:binnacle-memory-test-total_order_properties`, `//binnacle:binnacle-memory-unittest`, `//binnacle:binnacle-ratatui-bin-binnacle-demo-unittest`, `//binnacle:binnacle-ratatui-bin-binnacle-shipments-unittest`, `//binnacle:binnacle-ratatui-bin-binnacle-values-unittest`, `//binnacle:binnacle-ratatui-test-cli_flags`, `//binnacle:binnacle-ratatui-test-columns`, `//binnacle:binnacle-ratatui-test-keymap`, `//binnacle:binnacle-ratatui-test-layout`, `//binnacle:binnacle-ratatui-test-mouse`, `//binnacle:binnacle-ratatui-test-presets`, `//binnacle:binnacle-ratatui-test-summary_items`, `//binnacle:binnacle-ratatui-unittest`, `//binnacle:binnacle-testkit-bin-fake-tables-unittest`, `//binnacle:binnacle-testkit-unittest`, `//binnacle:binnacle-wasm-test-web`, `//binnacle:binnacle-wasm-unittest`, `//cleat:cleat-bin-cleat-unittest`, `//cleat:cleat-test-asciicast`, `//cleat:cleat-test-attach_existing`, `//cleat:cleat-test-capture_render`, `//cleat:cleat-test-cast_reader`, `//cleat:cleat-test-clipboard_abi`, `//cleat:cleat-test-da`, `//cleat:cleat-test-keys`, `//cleat:cleat-test-recording`, `//cleat:cleat-test-replay`, `//cleat:cleat-test-runtime`, `//cleat:cleat-test-terminal_screen_cast`, `//cleat:cleat-test-transfer_state`, `//cleat:cleat-test-vt_contracts`, `//cleat:cleat-test-windows_daemon_launch`, `//cleat:terminal-screen-test-graph_segmentation`, `//cleat:terminal-screen-test-selector_semantics`, `//cleat:terminal-screen-test-structure`, `//cleat:terminal-screen-unittest`, `//drydock:drydock-agent-test-artifacts`, `//drydock:drydock-agent-test-bridge`, `//drydock:drydock-agent-test-destinations`, `//drydock:drydock-agent-test-files`, `//drydock:drydock-agent-test-follow`, `//drydock:drydock-agent-test-large_fetch`, `//drydock:drydock-agent-test-large_files`, `//drydock:drydock-agent-test-supervision`, `//drydock:drydock-agent-test-tcp`, `//drydock:drydock-bin-drydock-unittest`, `//drydock:drydock-bin-drydockd-unittest`, `//drydock:drydock-client-bin-generate-openapi-unittest`, `//drydock:drydock-client-test-openapi`, `//drydock:drydock-client-test-validation`, `//drydock:drydock-client-unittest`, `//drydock:drydock-host-bin-drydock-host-unittest`, `//drydock:drydock-host-test-host`, `//drydock:drydock-host-test-ssh_host`, `//drydock:drydock-host-test-transport`, `//drydock:drydock-init-bin-drydock-builder-unittest`, `//drydock:drydock-init-bin-drydock-init-unittest`, `//drydock:drydock-init-unittest`, `//drydock:drydock-oci-unittest`, `//drydock:drydock-protocol-test-contract`, `//drydock:drydock-protocol-test-wire`, `//drydock:drydock-protocol-unittest`, `//drydock:drydock-provider-unittest`, `//drydock:drydock-test-configuration`, `//drydock:drydock-test-e2b_events`, `//drydock:drydock-test-events`, `//drydock:drydock-test-runtime`, `//drydock:drydock-test-staging`, `//drydock:drydock-test-storage`, `//drydock:drydock-test-tensorlake_events`, `//drydock:drydock-test-typescript`, `//drydock:drydock-transport-test-upgrade`, `//drydock:drydock-transport-test-websocket`, `//fearnought:fearnought-bin-fearnought-test-feeder-unittest`, `//fearnought:fearnought-bin-fearnought-unittest`, `//fearnought:fearnought-client-test-tasks`, `//fearnought:fearnought-client-unittest`, `//fearnought:fearnought-unittest`, `//flotilla:flotilla-address-unittest`, `//flotilla:flotilla-agent-connector-test-choice`, `//flotilla:flotilla-agent-connector-test-router`, `//flotilla:flotilla-agent-connector-test-session_log`, `//flotilla:flotilla-agent-connector-unittest`, `//flotilla:flotilla-ai-utility-unittest`, `//flotilla:flotilla-bin-flotillad-unittest`, `//flotilla:flotilla-build-features-async-unittest`, `//flotilla:flotilla-build-features-base-unittest`, `//flotilla:flotilla-build-features-hmac-unittest`, `//flotilla:flotilla-build-features-http-server-unittest`, `//flotilla:flotilla-build-features-http-unittest`, `//flotilla:flotilla-build-features-logging-unittest`, `//flotilla:flotilla-build-features-os-unittest`, `//flotilla:flotilla-build-features-signing-unittest`, `//flotilla:flotilla-build-features-sqlite-unittest`, `//flotilla:flotilla-build-features-time-unittest`, `//flotilla:flotilla-build-features-tracing-unittest`, `//flotilla:flotilla-build-features-types-unittest`, `//flotilla:flotilla-build-features-unittest`, `//flotilla:flotilla-capability-contract-unittest`, `//flotilla:flotilla-change-request-unittest`, `//flotilla:flotilla-cli-bin-flotilla-vessel-unittest`, `//flotilla:flotilla-cli-test-vessel_cli`, `//flotilla:flotilla-cli-unittest`, `//flotilla:flotilla-commands-unittest`, `//flotilla:flotilla-config-unittest`, `//flotilla:flotilla-connector-claude-code-unittest`, `//flotilla:flotilla-connector-codex-unittest`, `//flotilla:flotilla-connector-dummy-unittest`, `//flotilla:flotilla-core-test-attentions_contract`, `//flotilla:flotilla-core-test-awaiting_bench`, `//flotilla:flotilla-core-test-crew_bench`, `//flotilla:flotilla-core-test-primitives_agent_activity`, `//flotilla:flotilla-core-test-primitives_awaiting`, `//flotilla:flotilla-core-test-primitives_roles`, `//flotilla:flotilla-core-test-primitives_services`, `//flotilla:flotilla-credentials-testkit-unittest`, `//flotilla:flotilla-daemon-api-unittest`, `//flotilla:flotilla-daemon-test-request_session_pair`, `//flotilla:flotilla-daemon-test-stdlib_image_build`, `//flotilla:flotilla-daemon-testkit-unittest`, `//flotilla:flotilla-discovery-api-unittest`, `//flotilla:flotilla-discovery-unittest`, `//flotilla:flotilla-dummy-fleet-bin-dummy-fleet-catalog-unittest`, `//flotilla:flotilla-dummy-fleet-unittest`, `//flotilla:flotilla-engine-convoys-test-convoy_write_bench`, `//flotilla:flotilla-engine-convoys-test-primitives_convoy_holds`, `//flotilla:flotilla-engine-convoys-test-primitives_convoy_records`, `//flotilla:flotilla-engine-convoys-test-primitives_convoy_writes`, `//flotilla:flotilla-engine-convoys-test-primitives_convoys`, `//flotilla:flotilla-engine-convoys-testkit-test-home`, `//flotilla:flotilla-engine-convoys-testkit-unittest`, `//flotilla:flotilla-engine-convoys-unittest`, `//flotilla:flotilla-engine-messages-test-admission`, `//flotilla:flotilla-engine-messages-test-charter_notices`, `//flotilla:flotilla-engine-messages-test-command_reads`, `//flotilla:flotilla-engine-messages-test-concurrent_sessions`, `//flotilla:flotilla-engine-messages-test-condition_freshness`, `//flotilla:flotilla-engine-messages-test-creation_time`, `//flotilla:flotilla-engine-messages-test-earlier_thread`, `//flotilla:flotilla-engine-messages-test-home_order`, `//flotilla:flotilla-engine-messages-test-person_inboxes`, `//flotilla:flotilla-engine-messages-test-placeholder_identity`, `//flotilla:flotilla-engine-messages-test-read_costs`, `//flotilla:flotilla-engine-messages-test-registration`, `//flotilla:flotilla-engine-messages-test-subject_supersession`, `//flotilla:flotilla-engine-messages-testkit-unittest`, `//flotilla:flotilla-engine-messages-unittest`, `//flotilla:flotilla-engine-store-test-archive`, `//flotilla:flotilla-engine-store-test-convoy_bench`, `//flotilla:flotilla-engine-store-test-crew_conformance`, `//flotilla:flotilla-engine-store-test-launch_reservation`, `//flotilla:flotilla-engine-store-test-plain`, `//flotilla:flotilla-engine-store-test-port`, `//flotilla:flotilla-engine-store-test-seat_growth`, `//flotilla:flotilla-engine-store-test-views`, `//flotilla:flotilla-engine-store-test-widen`, `//flotilla:flotilla-engine-store-unittest`, `//flotilla:flotilla-executor-unittest`, `//flotilla:flotilla-fake-forge-bin-flotilla-fake-forge-unittest`, `//flotilla:flotilla-forge-github-test-forge_call_tracing`, `//flotilla:flotilla-forge-github-test-invocation_macros`, `//flotilla:flotilla-forge-github-unittest`, `//flotilla:flotilla-forgejo-providers-unittest`, `//flotilla:flotilla-github-providers-unittest`, `//flotilla:flotilla-inbox-test-contract`, `//flotilla:flotilla-inbox-test-residency`, `//flotilla:flotilla-inbox-test-resident_allocations`, `//flotilla:flotilla-inbox-test-transaction_admission`, `//flotilla:flotilla-inbox-testkit-unittest`, `//flotilla:flotilla-inbox-unittest`, `//flotilla:flotilla-issue-tracker-unittest`, `//flotilla:flotilla-kind-records-testkit-test-contract`, `//flotilla:flotilla-kind-records-testkit-unittest`, `//flotilla:flotilla-load-driver-unittest`, `//flotilla:flotilla-log-testkit-unittest`, `//flotilla:flotilla-messaging-test-message`, `//flotilla:flotilla-messaging-unittest`, `//flotilla:flotilla-observation-unittest`, `//flotilla:flotilla-orchestration-testkit-unittest`, `//flotilla:flotilla-paths-unittest`, `//flotilla:flotilla-presentation-bake-unittest`, `//flotilla:flotilla-projections-unittest`, `//flotilla:flotilla-protocol-testkit-unittest`, `//flotilla:flotilla-protocol-unittest`, `//flotilla:flotilla-provider-runtime-test-invocation_macros`, `//flotilla:flotilla-provisioning-test-access_delivery_records`, `//flotilla:flotilla-provisioning-test-account_records`, `//flotilla:flotilla-provisioning-test-artifact_records`, `//flotilla:flotilla-provisioning-test-checkout_controller`, `//flotilla:flotilla-provisioning-test-checkout_records`, `//flotilla:flotilla-provisioning-test-clone_controller`, `//flotilla:flotilla-provisioning-test-definition_records`, `//flotilla:flotilla-provisioning-test-engine_reads`, `//flotilla:flotilla-provisioning-test-engine_store`, `//flotilla:flotilla-provisioning-test-environment_controller`, `//flotilla:flotilla-provisioning-test-host_records`, `//flotilla:flotilla-provisioning-test-kind_records`, `//flotilla:flotilla-provisioning-test-kind_records_contract`, `//flotilla:flotilla-provisioning-test-launch_facts`, `//flotilla:flotilla-provisioning-test-lifecycle_conformance`, `//flotilla:flotilla-provisioning-test-lifecycle_views_home`, `//flotilla:flotilla-provisioning-test-manifest_root_conformance`, `//flotilla:flotilla-provisioning-test-manifest_roots`, `//flotilla:flotilla-provisioning-test-observation_records`, `//flotilla:flotilla-provisioning-test-project_records`, `//flotilla:flotilla-provisioning-test-provisioning_bench`, `//flotilla:flotilla-provisioning-test-release_fence`, `//flotilla:flotilla-provisioning-test-repository_records`, `//flotilla:flotilla-provisioning-test-terminal_controller`, `//flotilla:flotilla-provisioning-test-terminal_records`, `//flotilla:flotilla-provisioning-test-vessel_controller`, `//flotilla:flotilla-provisioning-testkit-unittest`, `//flotilla:flotilla-quint-testkit-unittest`, `//flotilla:flotilla-read-surface-unittest`, `//flotilla:flotilla-replay-testkit-unittest`, `//flotilla:flotilla-resources-test-tree_commit`, `//flotilla:flotilla-review-bundle-object-store-test-upload`, `//flotilla:flotilla-review-bundle-object-store-unittest`, `//flotilla:flotilla-schema-derive-unittest`, `//flotilla:flotilla-schema-sqlite-test-quint_replay`, `//flotilla:flotilla-schema-sqlite-test-string_lookup_allocations`, `//flotilla:flotilla-schema-sqlite-testkit-unittest`, `//flotilla:flotilla-schema-sqlite-unittest`, `//flotilla:flotilla-schema-unittest`, `//flotilla:flotilla-session-log-shipper-test-follow`, `//flotilla:flotilla-session-log-shipper-test-shipping`, `//flotilla:flotilla-session-log-shipper-unittest`, `//flotilla:flotilla-session-log-testkit-unittest`, `//flotilla:flotilla-state-machines-test-conformance`, `//flotilla:flotilla-state-machines-test-engine`, `//flotilla:flotilla-state-machines-test-machines`, `//flotilla:flotilla-state-machines-test-quint_replay`, `//flotilla:flotilla-state-machines-unittest`, `//flotilla:flotilla-store-testkit-test-forge_admission`, `//flotilla:flotilla-store-testkit-unittest`, `//flotilla:flotilla-store-unittest`, `//flotilla:flotilla-table-bin-flotilla-table-unittest`, `//flotilla:flotilla-test-support-unittest`, `//flotilla:flotilla-tracing-unittest`, `//flotilla:flotilla-transport-test-memory_session`, `//flotilla:flotilla-transport-test-message_session`, `//flotilla:flotilla-transport-unittest`, `//flotilla:flotilla-verbs-unittest`, `//jackstay:jackstay-graph-unittest`, `//porthole:porthole-adapter-kwin-unittest`, `//porthole:porthole-adapter-macos-test-attach_integration`, `//porthole:porthole-adapter-macos-test-input_integration`, `//porthole:porthole-adapter-macos-test-launch_capture`, `//porthole:porthole-adapter-macos-test-native_capture_smoke`, `//porthole:porthole-adapter-macos-test-slice_c_integration`, `//porthole:porthole-adapter-macos-unittest`, `//porthole:porthole-adapter-windows-unittest`, `//porthole:porthole-core-unittest`, `//porthole:porthole-protocol-unittest`, `//porthole:porthole-transport-unittest`, `//porthole:xtask-bin-xtask-unittest`, `//rigging:flotilla-cbor-unittest`, `//rigging:purser-bin-purser-unittest`, `//rigging:purser-test-control`, `//rigging:purser-test-lifecycle`, `//rigging:purser-test-logs`, `//rigging:purser-test-route`, `//rigging:purser-test-stream`, `//rigging:purser-types-unittest`, `//rigging:purser-unittest`, `//rigging:rigging-condition-unittest`, `//rigging:rigging-http-client-test-invocation_macros`, `//rigging:rigging-http-client-test-local_streaming`, `//rigging:rigging-http-client-test-restricted_policy`, `//rigging:rigging-http-client-unittest`, `//rigging:rigging-http-serve-test-listeners`, `//rigging:rigging-http-serve-test-pipes`, `//rigging:rigging-http-serve-test-policies`, `//rigging:rigging-http-serve-unittest`, `//rigging:rigging-http-wire-test-wire`, `//rigging:rigging-http-wire-unittest`, `//rigging:rigging-paths-unittest`, `//rigging:rigging-relay-protocol-unittest`, `//rigging:rigging-stream-test-local`, `//rigging:rigging-stream-unittest`, `//rigging:rigging-tls-unittest`, `//rigging:rigging-verbs-test-applicability`, `//rigging:rigging-verbs-test-catalogue`, `//rigging:rigging-verbs-test-confirm`, `//rigging:rigging-verbs-unittest`, `//rigging:tender-bin-tender-unittest`, `//rigging:tender-test-callers`, `//rigging:tender-test-contracts`, `//rigging:tender-test-daemon`, `//rigging:tender-test-events`, `//rigging:tender-test-link_contracts`, `//rigging:tender-test-relay_contracts`, `//rigging:tender-test-runtime_contracts`, `//rigging:tender-types-unittest`, `//wheelhouse:wheelhouse-accesskit-unittest`, `//wheelhouse:wheelhouse-arrangement-oracle-test-docking`, `//wheelhouse:wheelhouse-arrangement-oracle-test-edits`, `//wheelhouse:wheelhouse-arrangement-oracle-unittest`, `//wheelhouse:wheelhouse-core-test-allocations`, `//wheelhouse:wheelhouse-core-test-layouts`, `//wheelhouse:wheelhouse-core-test-memory`, `//wheelhouse:wheelhouse-core-test-overlay`, `//wheelhouse:wheelhouse-core-test-providers`, `//wheelhouse:wheelhouse-core-test-records`, `//wheelhouse:wheelhouse-core-test-sidebar`, `//wheelhouse:wheelhouse-core-test-sidebar_arrangement`, `//wheelhouse:wheelhouse-core-test-sidebar_roles`, `//wheelhouse:wheelhouse-core-test-sidebar_rules`, `//wheelhouse:wheelhouse-core-test-slots`, `//wheelhouse:wheelhouse-core-test-subject_workspace`, `//wheelhouse:wheelhouse-core-test-subjects`, `//wheelhouse:wheelhouse-core-test-tool_strip`, `//wheelhouse:wheelhouse-core-test-workspace_ids`, `//wheelhouse:wheelhouse-core-test-workspace_names`, `//wheelhouse:wheelhouse-ffi-test-level_menu_allocations`, `//wheelhouse:wheelhouse-ffi-test-rich_text_allocations`, `//wheelhouse:wheelhouse-ffi-test-typed_detail`, `//wheelhouse:wheelhouse-ffi-unittest`, `//wheelhouse:wheelhouse-git-watcher-bin-wheelhouse-git-watcher-unittest`, `//wheelhouse:wheelhouse-glyph-cache-test-axes`, `//wheelhouse:wheelhouse-glyph-cache-test-cache`, `//wheelhouse:wheelhouse-glyph-cache-unittest`, `//wheelhouse:wheelhouse-html-bin-wheelhouse-html-unittest`, `//wheelhouse:wheelhouse-html-test-frontends`, `//wheelhouse:wheelhouse-html-unittest`, `//wheelhouse:wheelhouse-stream-unittest`, `//wheelhouse:wheelhouse-surface-unittest`, `//wheelhouse:wheelhouse-tables-test-binding`, `//wheelhouse:wheelhouse-tables-test-copy`, `//wheelhouse:wheelhouse-tables-test-described`, `//wheelhouse:wheelhouse-tables-test-dismiss`, `//wheelhouse:wheelhouse-tables-test-filter`, `//wheelhouse:wheelhouse-tables-test-find`, `//wheelhouse:wheelhouse-tables-test-menu`, `//wheelhouse:wheelhouse-tables-test-opens`, `//wheelhouse:wheelhouse-tables-test-subjects`, `//wheelhouse:wheelhouse-tables-test-tables`, `//wheelhouse:wheelhouse-tables-unittest`, `//wheelhouse:wheelhouse-testkit-unittest`, `//wheelhouse:wheelhouse-text-unittest`, `//wheelhouse:wheelhouse-tui-bin-wheelhouse-tui-unittest`, `//wheelhouse:wheelhouse-wasm-unittest`
