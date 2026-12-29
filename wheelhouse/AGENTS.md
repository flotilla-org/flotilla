# Working in this repo

Rules for anyone changing Wheelhouse, people and agents alike. The terms used
here are defined in [CONTEXT.md](CONTEXT.md).

## Allocation

The native side allocates from frame and scratch arenas and frees them in one
step. Rust code on the same paths gets no arena by default, so it has to take
care to match.

- **An idle frame allocates nothing in Rust.** A frame where nothing changed
  must not touch the heap. Work that only a client or reader needs (building
  Automation IDs, walking a tree, encoding an image) runs when that client
  asks, not every frame.
- **C keeps its arenas.** Across the FFI, Rust borrows what C hands it for the
  length of the call and copies only what it keeps.
- **State that lasts across frames reuses its buffers.** Clear and refill a
  `Vec` or `String` rather than building a new one. No `String` or `Box` per
  node on hot paths.
- **The usual Rust tools are welcome** where they help: `bumpalo` for a
  per-frame or per-request arena, `slotmap` for stable handles instead of
  `Box` or `Rc` graphs, `smallvec` or `arrayvec` for short lists, and interned
  or borrowed strings. Say in the PR why you picked one.
- **Prove it.** A change to a per-frame or FFI path adds a test that counts
  allocations with a counting `#[global_allocator]` over an idle frame and a
  busy one, and puts the numbers in the PR.

## Code

- **Comments say why, not what.** Keep a comment only when the code cannot say
  it: a constraint, a reason, a trap. Delete the rest.
- **Module headers point, they don't narrate.** A file's header says in a line
  or two what the module is for and links the doc that describes the design.
  It doesn't walk through the call sequence: that belongs in the doc, and in
  the code it goes stale.
- **Import, don't qualify.** `use` the item and name it, rather than writing
  `crate::a::b::Item` or `other_crate::Item` inline.

## Gates

From the tree's root (`buck2/README.md`), with Buck2 on `PATH`:

```bash
export PATH="$PWD/.tools/bin:$PATH"   # after buck2/fetch-tools.sh
buck2/lint.py fmt //wheelhouse:
buck2/lint.py clippy //wheelhouse:
buck2 test //wheelhouse:
```

That is the whole project; name the crates you changed for a quicker check
(`buck2 test //wheelhouse:wheelhouse-core-unittest`). The wasm build is
`//wheelhouse:core-wasm32`, and the C header, the dependency and C ABI checks and the
tools/ and ci/ unit tests are `script_test`s in `checks.bzl`.

Clippy's warnings fail CI. The shader check is
`//wheelhouse:shaders-match`; the native builds and their harnesses and the web
sidebar are in `targets.bzl` and the root's `.github/workflows/wheelhouse-*.yml`.
