# Ghostty re-pin ABI audit, 2026-12-20

Cleat now pins `rjwittams/ghostty` `cleat-integration` at
`0c3337d4b0fa7a9f3f79e1d97bfcb7ab0a3fcdd0`, replacing
`1d7fb7a15838b82244a067bdaf7c8e4ed8130127` (the [2026-10 audit](ghostty-repin-2026-10.md)).
Zig stays **0.16.0**. The pin is named in `tools/ghostty-toolchain.toml` (`ref`),
`ghostty/BUCK` (`GHOSTTY_REF` and the archive `sha256`), `ghostty/build.py` (version
string) and the docs and test-fixture README that cite it.

## Why

The new commit, `patches/highway-sorted-header-install` (fork-issues/ghostty#12), changes
`pkg/highway/build.zig` to install Highway's 68 headers one by one in sorted order. Zig's
`WriteFile` hashed `installHeadersDirectory` in filesystem listing order, so the include
directory's cache name (recorded in `.rodata` by `HWY_ABORT` through `__FILE__`) differed
between builders (flotilla-org/flotilla#4913, cause 3).

## Audit

`git diff 1d7fb7a15838 0c3337d4b0fa` touches one file, `pkg/highway/build.zig`.

- **C headers:** `include/` is unchanged, so no hunk needs checking against
  `crates/cleat/src/vt/ghostty_ffi.rs`: every struct layout, enum value, constant and function
  and callback signature cleat binds is the one the 2026-10 audit verified.
- **Options and semantics:** no source under `src/` changed.
- **Dependencies:** `build.zig.zon` is unchanged, so the Zig package list and the pinned
  `http_file`s in `ghostty/BUCK` stand. Only the fork archive's SHA-256 changed
  (`34b85313d49d567f09f0b660ab72e4aceb9e359935356c54009afe5583a11485`).
- **Build flags:** unchanged.

## Reproducibility evidence

Built on feta (Linux 7.3.8) with `CLEAT_GHOSTTY_ZIG_TARGET=x86_64-linux-gnu.2.36`, then
`strip --strip-unneeded` as `build-candidate.sh` does, both at `/workspace/cleat`:

| Build | CPUs | Result |
| --- | ---: | --- |
| cold | 32 | `0964a67cc97db7173e089a03f3d52bfb2c564122d10a06d06c6460d3293a137e`, 2740512 B |
| cold | 6 (`taskset`) | `0964a67cc97db7173e089a03f3d52bfb2c564122d10a06d06c6460d3293a137e`, 2740512 B |

Both name Highway's include directory `8ccec881ebd06d025a198a3614c0814b`, and the
digest equals the one #4913 recorded for its proven fix. Builds at a different source
path differ by the length of that path: Ghostty's C++ `__FILE__` strings are not remapped.
Builders must compare at the same checkout path, as the lab and feta lanes do.
