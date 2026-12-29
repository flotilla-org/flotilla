#!/usr/bin/env bash
# The paths a Rust build embeds in its binaries, rewritten to fixed names, so that one commit
# built on two builders gives byte-identical binaries and the fleet installer shares their
# components (staging lane S4). Without it, panic locations and `file!()` carry each builder's
# Cargo home (registry and git dependencies), source checkout and target directory (OUT_DIR).

# Print RUSTFLAGS: the caller's own, then a `--remap-path-prefix` for the source root, the Cargo
# home and the target directory, most specific last, since rustc applies the last matching
# prefix. RUSTFLAGS separates flags by whitespace, so a path holding any is refused.
fleet_remap_rustflags() {
  local source_root="$1"
  local target_dir="$2"
  local cargo_home="${CARGO_HOME:-$HOME/.cargo}"
  local path flags="${RUSTFLAGS:-}"
  for path in "$source_root" "$cargo_home" "$target_dir"; do
    if [[ "$path" != /* || "$path" == *[[:space:]]* ]]; then
      printf 'cannot remap %s: it must be absolute and hold no whitespace\n' "$path" >&2
      return 1
    fi
  done
  flags="${flags:+$flags }--remap-path-prefix=$source_root=/fleet/sources"
  flags="$flags --remap-path-prefix=$cargo_home=/fleet/cargo"
  flags="$flags --remap-path-prefix=$target_dir=/fleet/target"
  printf '%s' "$flags"
}
