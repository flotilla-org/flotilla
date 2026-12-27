# Jackstay

Jackstay is a 0.x Rust transport library with a C ABI. Porthole is one host;
examples and offline tests must work without its checkout or daemon. The host
obtains desktop authorization and selects sources. Keep the PipeWire mechanism's
already-authorized connection handoff.

Before claiming a change complete, run what CI does, from the tree's root:

```
buck2/fetch-tools.sh && export PATH="$PWD/.tools/bin:$PATH"   # from the tree's root
buck2 build //jackstay:
buck2/lint.py fmt
buck2/lint.py clippy //jackstay:
buck2 test //jackstay:
```

Each platform builds its native backend; the variants without backends are targets
beside it (`VARIANTS` in `buck2/gen_first_party.py`). `buck2 test //jackstay/...` includes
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
