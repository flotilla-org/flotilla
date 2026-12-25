# Loom as an external Wheelhouse surface

This local Mac study publishes [Loom](../../crates/loom/README.md) to one
dashboard. It holds the shuttle at 4.2 seconds and varies the sunlight and
dust over a twelve-second cycle. The stock target is 640 × 360 at 12 Hz.
Only visibility drives the publisher. Wheelhouse has no Loom dependency.

The standalone Cargo workspace uses wgpu 31.0.1 and Jackstay’s
[Metal adapter](../../../jackstay/tools/wgpu-metal/README.md). Run from
the repository root on a Mac with Metal. The first command is only needed
if the locked packages are missing from the local Cargo cache.

```sh
tool=prism/tools/ambient
cargo fetch --locked --manifest-path "$tool/Cargo.toml"
"$tool/build" check
target/ambient/target/release/prism-ambient compare
```

The build script checks the producer sources and pressure example.
The device test destroys its own offscreen devices. The comparison checks
pixels from CPU readback against native surfaces, including retained slots.
Direct targets are cleared on import and reused after retirement. Staged
mode uses a fresh surface per handoff.

## Local replay

Use a signed Mac Wheelhouse with the optional Jackstay dashboard receiver
and its lease2 events. A host built without that receiver cannot run this
test. Supply its absolute path, including when built in another checkout.
Use a logged-in Mac desktop with FFmpeg and a clean producer checkout.

```sh
unset LOOM_HD_HZ
tool=prism/tools/ambient
"$tool/build" deliver
```

Inspect the printed JSON record. Set `record` to its 64-character parent
directory name. Approve only a local build you trust. The digest checks
for changed bytes. It does not authenticate a publisher. The study and
its outputs have no redistribution review.

```sh
binary="$PWD/wheelhouse/build/wheelhouse"
codesign --verify --strict "$binary"
out=$(mktemp -d)
python3 -B "$tool/replay_stall.py" "$out/disconnect" --binary "$binary" --approve "$record" --disconnect
python3 -B "$tool/replay_stall.py" "$out/race" --binary "$binary" --approve "$record" --race
python3 -B "$tool/replay_stall.py" "$out/stall" --binary "$binary" --approve "$record"
python3 -B "$tool/replay_stall.py" "$out/occupied" --binary "$binary" --approve "$record" --occupy
python3 -B "$tool/replay_stall.py" "$out/timeout" --binary "$binary" --approve "$record" --expire
python3 -B "$tool/replay_metal.py" "$out/legacy" --binary "$binary" --approve "$record" --recovery-writer r
```

Each run seeds a temporary dashboard and starts a temporary launchd job.
The disconnect test kills that publisher after a visible frame, waits for
D1 and restarts the same service with its retired credentials. The race
test suspends the disposable host during replacement and requires the
replacement to finish within one second. In both cases Garden should
return, the new service should stay idle, and a fresh CPU offer should
restore Loom. Closing the owner must restore Garden again.

The stall tests exercise loss of demand, a suspended candidate, expiry
and CPU recovery. The legacy test checks single-byte receipts and retries.
The scripts check owner events and captured dashboard colours. They do
not prove physical display timing. A different Welcome palette or layout
can invalidate the colour test.

For two different local records built with the same scene metadata, run
`python3 -B "$tool/test_delivery.py" "$first" "$second"` to exercise
replacement, rollback, revocation and record integrity without a host.

## Separate research

The earlier local study at 7214da21 used a diagnostic overlay on
4cac5452 to inject import, device and revocation faults and join
presentation timestamps to imported image versions. Those hooks and
the HD receiver are absent from ordinary builds. The optional
`LOOM_HD_HZ` producer profile is for separate 1080p experiments only.
