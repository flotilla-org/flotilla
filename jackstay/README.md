# Jackstay

Jackstay moves buffers between local producers and consumers. It provides a
broadcast ring, native handle transfer, explicit synchronization, leases and a
Rust implementation shared by Rust and C-ABI consumers.

This repository starts at **0.1.0** with no API or ABI stability promise. The C
headers carry their own ABI version; check that version when loading the library.
Porthole and Luchs consume it as a path dependency on `jackstay/` in this tree.

## Build and run

Install Rust, CMake, pkg-config and SDL2 development files. On macOS, Xcode command
line tools supply the Objective-C and Metal frameworks. On Linux, the optional
`backend-linux` feature also requires PipeWire development files
(`libpipewire-0.3-dev` on Debian/Ubuntu).

From the tree's root:

```sh
buck2 test //jackstay:smoke-viewer
```

The SDL viewer creates a bounded in-process CPU arena, reserves two frame holds,
publishes generated frames through the C API, and renders 30 frames through the
same acquisition and rendering loop used for Porthole CPU sessions. It prints
`acquired_frames=30` and fails if publishing, acquisition, payload validation or
rendering fails. No porthole daemon, desktop capture permission or second checkout
is required. The Buck test runs it without a display (`SDL_VIDEODRIVER=dummy`); run
`buck2 run //jackstay:capture-viewer-sdl -- --frames 30` to watch it.

The synthetic example exercises common acquisition and checks that producer
storage drains before destruction. It does not prove cross-process handle
transfer or live capture. The [C producer API](docs/design/acquisition-c-boundary.md#cpu-producers)
exposes admission limits, dropped publication, byte-budgeted replacement and
retained destruction directly.

[Generic C CPU setup](docs/design/acquisition-cpu-c-setup.md) lets C/Zig hosts
serve already-authorized Unix connections and clients attach without a daemon.
`buck2 test //jackstay:` also
runs a standalone C producer and a separately executed consumer through resize,
setup cancellation and process-exit cleanup. Match the ABI 0.7 header and library.

For delayed-consumer checks, add `--hold-ms 250` to either CPU or native viewing.
The viewer keeps each acquired lease for at least that delay before consuming
it, while still handling window-close events. CPU mode compares the held bytes
before and after the delay; native mode delays GPU submission and then retains
the frame until actual completion. Apply the option to an authorized live source
for capture acceptance; synthetic mode only checks the consumer machinery.

Build just the Rust library with `cargo build -p jackstay --locked`. For macOS
native capture consumers, add `--features backend-macos`; for Linux native
transport add `--features backend-linux`. On Windows the library, shared memory,
the acquisition arena, the named-pipe setup channel and the acquisition,
handshake and input C ABI ([Local Endpoints](docs/design/local-endpoints.md),
ABI 0.9) build and are tested. `--features backend-windows` adds the D3D11 arena
backend and Windows.Graphics.Capture sessions
([D3D11 backend](docs/design/acquisition-d3d11.md)), and ABI 0.10's D3D11
consumer calls. The SDL viewer supports macOS and Linux; its native
presentation mode is Metal-only. Linux native reference checks use the Vulkan
consumer in the library. On Windows,
[`tools/capture-viewer-d3d11`](tools/capture-viewer-d3d11/README.md) is the
reference viewer and `scripts/smoke-viewer.ps1` its smoke (add `-HoldMs 250`
for the delayed-consumer check).

## Library and host boundary

Jackstay owns handles, synchronization, buffer lifetime and transport. Reusable
capture mechanisms may live here: PipeWire accepts an already-open connection
and stream identifier from its host. The host obtains consent, chooses the source,
authorizes callers and supervises its desktop session. Porthole, a compositor or
a desktop environment can each supply that role; Jackstay does not require
porthole's token system. The optional `daemon` module and viewer
`--porthole-socket` mode adapt the existing porthole control API, but the standalone
example does not use them.

Porthole's installed macOS integration keeps its launchd-owned XPC broker and OS
permissions. Network streaming is future work: a bridge could consume a stream
here and publish another local stream on the receiving host. No Tender dependency
or requirements follow from this extraction.

The agreed next acquisition contract is recorded in
[ADR-0001](docs/adr/0001-acquisition-leases-and-reservations.md), with
[implementation slices](docs/specs/acquisition-lifetime-contract.md) and a
[glossary](CONTEXT.md). These describe work not yet implemented.

## Linking and verification

Rust consumers depend on package `jackstay`. The shared library is
`libjackstay.dylib` on macOS or `libjackstay.so` on Linux. Public headers live in
`crates/jackstay/include`; the C entry points retain their existing `ft_*` names
in `capture_transfer.h` and the ring layout remains in `jackstay_ring.h`.
The viewer's CMake build accepts `JACKSTAY_LIB` and `JACKSTAY_INCLUDE_DIR` for
explicit external library/header locations.

See [viewer instructions](tools/capture-viewer-sdl/README.md) for optional porthole
integration and native presentation, and [verification](docs/verification.md)
for offline versus hardware checks. API stability, Windows continuous capture
and direct Katzensteg integration are separate later milestones.

## Swift

On macOS, `import Jackstay` exposes the C ABI through
`crates/jackstay/include/module.modulemap`. Build the CPU library and put the
dylib beside the Swift executable. The commands use Python 3 from the Xcode
command line tools:

```sh
cargo build --locked -p jackstay --release
target_dir="$(cargo metadata --format-version 1 --no-deps --locked |
  python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
mkdir -p build/swift
cp "${target_dir}/release/libjackstay.dylib" build/swift/
otool -D build/swift/libjackstay.dylib # install name: @rpath/libjackstay.dylib
swiftc main.swift -I crates/jackstay/include -L build/swift -ljackstay \
  -Xlinker -rpath -Xlinker @executable_path -o build/swift/main
build/swift/main
```

`-I` finds both the public headers and the module map automatically. No bridging
header is needed. Check the header/library version at startup; Swift cannot
import the cast in the C `FT_ABI_VERSION` macro, so use its components:

```swift
import Jackstay
let FT_ABI_VERSION = UInt32((FT_ABI_VERSION_MAJOR << 16) | FT_ABI_VERSION_MINOR)
precondition(ft_abi_version() == FT_ABI_VERSION)
```

Ship the executable and `libjackstay.dylib` together from the same Jackstay
revision. The dylib's install name is `@rpath/libjackstay.dylib`; the executable's
`@executable_path` rpath finds it in the executable's directory, independent of
the working directory or checkout. `otool -L build/swift/main` must show
`@rpath/libjackstay.dylib`. If the library is missing, dyld reports
`Library not loaded: @rpath/libjackstay.dylib` before Swift starts.
CPU-only builds need no native backend feature; use `--features backend-macos`
when native capture is required. This uses the existing `cdylib` output and
avoids adding a static archive to every platform's builds.

Run `scripts/smoke-swift.sh` for the macOS CI check: a Rust producer exports a
payload object and reserves a slot, the Swift child calls `ft_cpu_writer_import`,
`ft_cpu_writer_slot_view` and `ft_cpu_writer_destroy`, and Rust verifies the
written bytes after the child exits. Keep the export and reservation alive until
delegate writes finish; never reuse a slot while the delegate is writing it.
The check also verifies the dylib install name and executable rpath, requires
loading to fail when the packaged dylib is removed, and requires Swift to reject
a disposable header copy with a broken handshake include. On macOS, `cargo test`
runs this script through the `swift_bindings` integration test with an isolated
Cargo target directory. Each invocation builds the CPU library and exporter
again in that fresh directory, adding a debug build to both the CPU-only and
native-feature CI test passes.

## Origin and license

Extracted with source history from [porthole](https://github.com/flotilla-org/porthole).
The Rust package retains the original `MIT OR Apache-2.0` license declaration.
Original commit authors remain in the filtered history; see
[source history](docs/source-history.md) for the extraction paths and commit map.

## Shared input

The optional [input interface](docs/design/input.md) supplies ordered controller
sessions, execution results and cleanup over a host-authorized Unix connection.
The [SDL viewer and interactive synthetic source](tools/capture-viewer-sdl/README.md#cooperative-input-reference)
exercise both ends through `jackstay_input.h` (ABI 0.7). Porthole native desktop
execution and Katzensteg connector integration are separate consumers of this
interface; neither is implied by the reference demo.

## One source endpoint

ABI 0.15 replaces source bootstrap with the [track handshake](docs/design/track-handshake.md).
Hosts expose one authorized endpoint and offer its tracks (video, input,
affordances and app kinds); consumers select some as optional or required, and
the host admits them. Channel ownership and processing stay independent. Rust
uses `handshake`; C/Zig clients use `jackstay_handshake.h`, with typed offers,
selections and admissions. Setup messages are CBOR (flotilla ADR 0063) from
`rigging/crates/flotilla-cbor` (a path dependency). The SDL reference source and viewer
exercise it with `--source-socket` and `--source-endpoint`.

Native Rust producers can use the **`jackstay-producer`** workspace crate. It is
convenience scaffolding over Jackstay, with no rendering dependency or desktop
authority. `Builder::new(endpoint, arena_config, input_config, callbacks).start()`
returns a running `Source`; `Source::stop()` performs ordered shutdown. Implement
`Producer` for CPU frames, input execution (including cleanup), state snapshots,
and affordance callbacks. See
[the minimal example](crates/jackstay-producer/examples/minimal.rs) and
[the toolkit contract](crates/jackstay-producer/README.md).

The **`jackstay-net`** workspace crate carries a publication between hosts: the
link framing, clock mapping and input relay, moved from Porthole's bridge. Its
codecs, sender and receiver are still to come; see
[its README](crates/jackstay-net/README.md).

## A source inside the viewer's program

A source linked into its viewer's program needs no endpoint, shared memory or
copy: it draws into images on the viewer's GPU device, through two versioned C
tables in [`jackstay_linked.h`](crates/jackstay/include/jackstay_linked.h). The
consumer session shows it as it shows a source in another process. See
[the design](docs/design/linked-handover.md). The **`jackstay-frame`** crate
holds the frame description both forms share and the Rust wrapper of the
tables; it has no dependencies and builds for a browser and iOS. The
**`jackstay-wgpu`** crate [draws with wgpu](crates/jackstay-wgpu/README.md) for
either form, on macOS so far.

Affordances are an offered track kind and the ABI 0.12 typed
[`jackstay_affordances.h`](crates/jackstay/include/jackstay_affordances.h) surface.

## License

Dual-licensed under the Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE)) or the MIT license ([LICENSE-MIT](LICENSE-MIT)), at your option.
