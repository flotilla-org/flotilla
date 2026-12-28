# Shared film viewer

[Small Hours](../small-hours/src/main.rs) supplies the scene, camera and
restart behaviour. The viewer owns transport
and the window. The scene draws into a borrowed Desk, also used by offline
capture. The window feature is optional.

From the repository root on macOS, try

```sh
cargo run --locked --release --manifest-path prism/tools/small-hours/Cargo.toml -- 12.8 unattended fps pen=hull
cargo test --locked --release --manifest-path prism/tools/small-hours/Cargo.toml -p prism-shot-viewer
cargo build --locked --release --manifest-path prism/tools/small-hours/Cargo.toml --no-default-features --example hours-film
```

Unattended playback still opens a window. It avoids requesting focus on macOS,
ignores transport keys, and runs to the end. Escape or close aborts the run.
Frame counts measure submissions. Use presentation timestamps for pacing.
Use preview for interactive checks. Use the film examples for headless frames.

A playable scene needs its own input and simulation clock. Keep film transport
separate from player actions. Replay timestamped actions to capture the ride.

The examples enable the independent `offline` feature through their dev
dependencies. Both `export` and the window host use the same `Draw` callback.
The scene chooses its renderer options and consumes its own flags once.
The exporter owns camera overrides, stills, benchmarks and movie timing.

```sh
cargo run --locked --release --no-default-features --manifest-path prism/tools/vesper/Cargo.toml --example vesper-film -- /tmp/vesper at=16.5,17,18 depth=grains
```

### Measure display intervals on Metal

Enable the display feature on the viewer dependency. Run an unattended
film for seven seconds with PRISM_PRESENT_TRACE=1, redirect stdout and
stderr to a single log and run `python3 display.py trial.log`. The
analyser uses seconds 2 through 6 after the first positive presentation
timestamp. Startup runs from the first acquisition request to that
presentation. It excludes launch and earlier setup. Requests and displayed
images are selected independently by their own timestamps. A frame in
flight across an interval boundary can count in only one set. Pending and
unstamped counts refer to the request set. Override --start and
--end for other durations. It rejects partial logs, missing acquisition
records, overflow beyond 2047 drawable records, and viewport changes in
the sample. Each present row gives the serial, request, acquisition,
callback and Metal presentation times in nanoseconds, then width and
height. A presentation timestamp of zero means pending at reporting time,
and u64::MAX means the callback had no positive presentation time.
Request-to-shown measures the drawable's lifetime starting at acquisition
request. It excludes earlier input, simulation and scheduling delays.
See [the shared probe](../native-surface/README.md).

For windowed comparisons, pass `window-pixels=1920x1080` (or a different
positive physical width and height) in the argument list supplied to
`Film::run`. The default remains 1280×720 logical units. The OS can
constrain or resize the window. Verify the actual drawable dimensions
on every receipt before comparing different hosts. The offline export
option `size=` remains independent.

For a separate memory run with the Metal display probe, set both
`PRISM_PRESENT_TRACE=1` and `PRISM_RESIDENCY_TRACE=1`. The viewer writes
`sampled_peak_bytes physical=… metal=…` to stderr on exit. It takes the
maximum of each counter separately after successful submissions. Physical
is the viewer task's footprint. Metal is the device's current allocated
size in that process. Do not add them. These samples can miss allocations
between submissions, exclude remote publishers and do not include a
separate peak during setup. Leave residency tracing off for cadence runs.
