# Jackstay

Jackstay is a 0.x Rust transport library with a C ABI. Porthole is one host;
examples and offline tests must work without its checkout or daemon. The host
obtains desktop authorization and selects sources. Keep the PipeWire mechanism's
already-authorized connection handoff.

Before claiming a change complete, run from `jackstay/`, as CI does. The tree has
one Cargo workspace at its root, so `--workspace` would cover every project in it;
scope each command to jackstay's packages:

```
pkgs=($(python3 ../flotilla/ci/affected/selection.py --all --project jackstay))
cargo build "${pkgs[@]}" --locked
cargo test "${pkgs[@]}" --locked
cargo clippy "${pkgs[@]}" --all-targets --locked -- -D warnings
cargo +nightly-2026-03-12 fmt "${pkgs[@]}" --check
```

Also repeat build, test and Clippy with the relevant native feature
(`--features backend-macos`, `backend-linux` or `backend-windows`); on macOS and
Linux run `cargo test -p jackstay-net --locked --features vp9` and its Clippy;
and for viewer/ABI changes run, from the tree's root, `buck2 test //jackstay/...`:
the reference viewers' smoke and tests (`smoke-viewer`, `viewer-*`, and
`smoke-viewer-d3d11` on Windows) and the header checks (`abi-*`, Linux).
Offline SDL uses `SDL_VIDEODRIVER=dummy`; this exercises synthetic content and
cannot prove desktop capture. Hardware checks and porthole integration need
separate live evidence. Windows capture tests create and capture only their own
windows and are ignored without `--ignored` (see
docs/design/acquisition-d3d11.md); never capture other windows or the screen.

If a live macOS capture operation lacks Accessibility or Screen Recording
permission, report BLOCKED and wait for the user to grant it. Do not bypass the
call or invent a substitute capture path to avoid permission requirements.

The API and C ABI may change at 0.x; update version checks and consumers together.
Keep Rust and C clients on the same implementation. No compatibility shims or
mandatory porthole authority model belong in the transport core.
