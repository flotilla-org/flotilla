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
unset LOOM_HD_HZ
cargo fetch --locked --manifest-path "$tool/Cargo.toml"
"$tool/build" check
target/ambient/target/release/prism-ambient compare
```

The check includes the ignored Metal test
`device_loss_holds_the_sample_and_bounds_retries`. It destroys two real
offscreen devices. The CPU publisher must reconstruct the same sample
after losing the first device, advance normally, then fail on the second
loss in that visible session. This bounds reconstruction and prevents an
animation jump or endless adapter creation. It does not restore a dead
process or repair a disconnected dashboard.

The comparison checks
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
python3 -B "$tool/replay_metal.py" "$out/handoff" --binary "$binary" --approve "$record" --recovery-writer r
```

Each run seeds a temporary dashboard and starts a temporary launchd job.
The disconnect test kills that publisher after a visible frame, waits for
D1 and restarts the same service with its retired credentials. The race
test suspends the disposable host during replacement and requires the
replacement to finish within one second. In both cases Garden should
return, the new service should stay idle, and a fresh CPU offer should
restore Loom. Closing the owner must restore Garden again.

The stall tests exercise loss of demand, a suspended candidate, expiry
and CPU recovery. The handoff test moves from CPU to
Metal. It expects a rejected wrong token with the old image intact,
adoption of a valid publisher, visibility withdrawal and return, then a
disconnect and a fresh explicit offer. All replays use lease2 events.
The scripts check owner events and captured dashboard colours. They do
not prove physical display timing. A different Welcome palette or layout
can invalidate the colour test.

## Replacing a local release

This separate producer-side check asks whether an operator can withdraw
a local build or roll back to one they already approved. Use two distinct
trusted records from `build deliver` with matching scene metadata. Assign
their directory names to `first` and `second`.

```sh
python3 -B "$tool/delivery.py" check "$first"
python3 -B "$tool/delivery.py" check "$second"
python3 -B "$tool/test_delivery.py" "$first" "$second"
printf 'replace\nrollback\nrevoke\n' | python3 -B "$tool/delivery.py" run "loom-check-$$" --approve "$first" --candidate "$second"
```

The foreground supervisor uses the same `launch` and `preflight` as the
CPU replay. It stops one publisher before starting the next at the same
endpoint. The test checks modified files, a mismatched engine handshake,
operator commands, EOF and supervisor death. It also kills the candidate
and the restored publisher under `--recover-once`. The expected outcome
is one return to the original approved record and then exit status 2.
The default does not restart a failed publisher. A restarted publisher
has no authority to reclaim the dashboard. Wheelhouse requires an
explicit fresh offer after disconnect.

## Comparing delivery costs

Repeat the handoff at the same size and visibility schedule, giving each
writer a fresh output directory. These modes isolate where waiting or
staging costs occur in the actual host.

```sh
for writer in g d b t p q r; do
  python3 -B "$tool/replay_metal.py" "$out/writer-$writer" --binary "$binary" --approve "$record" --recovery-writer "$writer" || break
done
```

Use `g` for staged, `d` for direct, `b` and `t` for one or two submissions in
flight, `p` for a blocking completion wait, `q` for completion signalling
and `r` for queued delivery. Compare hidden CPU readings separately from
presentation. Idle workers retain a one-second wake for background
transport termination and native slot cleanup. The lease reader wakes
the worker before the reader thread has necessarily finished, so simply
parking indefinitely can miss termination.

For a readback baseline without a host, `prism-ambient still` writes one
raw RGBA frame to standard output and `prism-ambient loop > /dev/null`
reports warm costs for a whole cycle. The unleased `live NAME` command
serves a local CPU endpoint until stopped. To stress receiver admission
without rendering, run `"$tool/build" pressure` and then
`target/ambient/target/release/examples/pressure NAME fast` at a disposable
CPU endpoint. With a consumer attached, type `wide` to switch to a
641-pixel image, then Enter again to exit. Starting in `arena` instead
uses an oversized stride. Neither invalid image should be displayed.

## Separate research

The earlier local study at 7214da21 used a diagnostic overlay on
4cac5452 to inject import, device and revocation faults and join
presentation timestamps to imported image versions. Those hooks and
the HD receiver are absent from ordinary builds. The optional
`LOOM_HD_HZ` producer profile is for separate 1080p experiments only.
