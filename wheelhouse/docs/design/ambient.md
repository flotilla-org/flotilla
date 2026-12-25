# Local Mac dashboard image lease

The optional receiver draws in Getting Started and the empty root panel.
The dashboard stays plain by default. Mac users can select a
[built-in miniature](miniatures.md) in User Settings. A launcher can
override that preference for one run or supply an external image grant.
See [theme and backend direction](theme-backgrounds.md) for proposed extensions. The lease experiment
requires a trusted local launcher. Wheelhouse does not launch the publisher.

Set `WHEELHOUSE_AMBIENT=lease2:<prefix>` and pass a connected stream
socket as `WH_AMBIENT_OWNER_FD`. The launcher owns the other end. The
prefix allows up to 56 ASCII letters, digits, underscores and hyphens.
Offer a single increasing byte from 1 through 255. Wheelhouse connects
to the local endpoint `<prefix>-<decimal generation>`. Keep one offer
outstanding and keep the previous publisher running until acceptance.

The launcher transfers ownership of the stream named by
`WH_AMBIENT_OWNER_FD` at startup. Wheelhouse marks it close-on-exec
before saving the child environment and closes it on a malformed prefix.
Connectors and terminals receive none of the five lease variables.
The host keeps its own Metal token until revocation. To check inheritance
with a disposable local connector before Welcome opens, run
`python3 -B tools/test-ambient-inheritance.py build/wheelhouse` from
`wheelhouse/` on macOS.

Each response is a two-byte event with the ASCII code first and the
generation second.

| Code | Meaning |
| --- | --- |
| A | A candidate supplied a usable texture. |
| R | The candidate failed or the dashboard disappeared during warmup. |
| D | An accepted source disconnected or the receiver refused the import. |
| T | A visible accepted source ran out of time to supply a fresh frame. |

A rejected generation cannot take ownership. Only the launcher can
choose a replacement. Closing the channel, sending a repeated or
invalid generation, or failing to deliver a receipt revokes the lease.
Garden provides the local fallback while the dashboard remains visible.
The legacy `lease:<prefix>` mode returns one accepted generation byte
or zero per offer and retries the original endpoint after loss.

The CPU path limits mapped storage to 16 MiB per receiver and copies
at most twelve frames per second. Both paths accept up to 640 by 360.
List Metal generations in `WH_AMBIENT_METAL_IDS`, for example `,1,3,`,
and supply the local publisher's `WH_AMBIENT_METAL_TOKEN`. Metal
publishers for `lease2:` must use the same host monotonic clock as
Jackstay and provide the presentation track. A cached frame from before
reattachment cannot satisfy the new request.

Hiding all observers stops both sessions. The accepted endpoint can
reconnect when an observer returns. Allow eight seconds for the first
image and 1.5 seconds between later images. For `lease2:` the first wait
starts when the host opens the session. Jackstay measures arrivals under
the mailbox lock with its own monotonic clock. Each admitted image,
including one superseded before the UI wakes, renews the rolling wait.
A gap reaching the bound closes delivery even if another image arrives
before the UI runs. The snapshot returns both the image and remaining
time. An expired candidate returns `R` and leaves the previous source
intact. A visible accepted session that times out returns `T`. An unusable
image fails the session. A timeout or disconnect event retires that endpoint. An established `lease2:` session stops on
disconnect. A replacement needs a new generation and an explicit offer,
even if the old endpoint name is available. The trusted launcher still owns
endpoint identity during initial setup and reattachment after hiding.
The main queue wakes on owner data or EOF in event mode. Legacy launchers
can enable the same wake with `WH_AMBIENT_OWNER_WAKE=1`.

Acceptance confirms texture adoption. Display requires a later presentation.

## Overlapping CPU handoff

Run with a normal Mac build, the matching Cargo target and FFmpeg. From
`wheelhouse/`, set `lib` to the directory containing that build's
`libwheelhouse_ffi.dylib`. The test uses a fresh temporary dashboard,
local sockets and disposable publishers.

```sh
trial=$(mktemp -d)
clang -I../jackstay/crates/jackstay/include tools/jackstay-frame-source.c \
  "$lib/libwheelhouse_ffi.dylib" -Wl,-rpath,"$lib" -o "$trial/source"
python3 -Bu tools/test-ambient-handover.py build/wheelhouse "$trial/source" "$trial/images"
```

The source gates its first image after the v3 handshake and CPU setup.
Red and blue identify consecutive publishers in captured dashboard images.
Expect `A1 T1 A2 R3 T2 A4`. The first accepted writer stalls with the
second already attached. The third misses its first-image deadline.
Releasing it after rejection must leave the second visible. Neither the
rejected nor the expired endpoint may receive a connection when restarted.
A fresh offer restores the image and owner EOF returns to Garden.

This checks local CPU sessions and image adoption. It does not simulate
a delayed GPU completion or measure physical display timing.

## Host restart

With the same source and signed host, run each restart in its own output
directory. The test signals only the Wheelhouse process it starts.

```sh
for mode in graceful abrupt; do
  python3 -Bu tools/test-ambient-handover.py --restart "$mode" \
    build/wheelhouse "$trial/source" "$trial/$mode"
done
```

Both variants passed with the normal Mac host on d8f68bdf. The first host
exited with a suspended red publisher and a pending blue attachment.
The launcher saw EOF. The second host reopened the same selected tab and
automation socket without a grant. It showed the ordinary dashboard before
and after both old sources drained. The temporary profile contained neither
the test token nor the lease prefix. Neither old listener received a new
connection. A third host with a new owner channel showed Garden until the
launcher explicitly offered blue generation 1. Revocation restored Garden.
The abrupt variant uses SIGKILL. It tests host loss and socket reclamation,
not a machine restart.

## Publisher exit before timeout

With the same local source, use `--publisher-exit event` or
`--publisher-exit legacy` in place of `--restart graceful`. The fixture
binds a second listener at the accepted publisher’s name before killing
the first publisher. In event mode the launcher must receive `D1`, see
Garden and offer generation 2 before the blue replacement appears.
Legacy mode deliberately reconnects to the new listener without another
offer. Both modes return to Garden when the owner closes.

In the signed Mac run before this change, two of four publisher exits
adopted an unoffered blue image before the timeout. The other two timed
out. With the single-attachment policy, all four runs reported `D1` and
left the second listener untouched. Legacy mode reconnected. These trials
used CPU frames. The event-mode Metal receiver selects the same policy.

### Delayed observation test on macOS

The test build defers inspection of the second offer for nine seconds.
It lets the receiver admit frames throughout and keeps the first view
live. Use a disposable checkout with the standard native build prerequisites.
The overlay only affects the test binary. Rebuild without the overlay
before running the normal handover tests.

```sh
# From wheelhouse/
proof=$(mktemp -d)
python3 -B tools/defer-ambient-poll.py "$proof"
WHEELHOUSE_CFLAGS="-ivfsoverlay $proof/deferred.json" bash native/build.sh release wheelhouse
lib=$(python3 tools/cargo_target.py "$PWD/crates/wheelhouse-ffi/Cargo.toml")/$(rustc -vV | sed -n 's/^host: //p')/release
clang -I../jackstay/crates/jackstay/include tools/jackstay-frame-source.c "$lib/libwheelhouse_ffi.dylib" -Wl,-rpath,"$lib" -o "$proof/source"
for when in early late; do
  python3 -B tools/test-ambient-handover.py --deferred "$when" "$PWD/build/wheelhouse" "$proof/source" "$proof/$when" || exit 1
done
```

Both sources attach before publication. The early case releases the
second source after a quarter second and keeps publishing. Expect A2 and
a blue view. The late case releases it after 8.4 seconds. Expect R2 and
the original red view. Both must return to Garden when the owner closes.

## Mac integration check

The signed release tested before the PR split includes the Mac touch changes from
Flotilla #5510. The native touch diagnostic passed ten synthetic checks.
The scoped core, FFI and three allocation test binaries passed 520 tests
with three ignored. Ambient snapshots with and without a frame allocated
nothing. The settings counter saw zero allocations over 1,000 idle and
1,000 changing reads.

The CPU handoff returned `A1 T1 A2 R3 T2 A4`. An unoffered replacement
received no demand after the original direct Metal publisher exited, even
when the host was suspended during replacement. Both Metal tests restored
Garden, accepted a newly offered CPU source and cleared it on revocation.
The same scenarios passed in a separate release without the Prism feature
before the touch rebase.

For the Metal replay, use the local Loom study from Flotilla `c9682bbb`
and its approved stock 640 × 360 producer. Run its
`prism/tools/ambient/replay_stall.py` once with `--disconnect` and once
with `--race`, each with a fresh output directory, `--binary` pointing to
the signed host and `--approve` naming the locally verified producer record.
That historical study supplies the launcher and scene. Neither ships in
Wheelhouse. This check covers Mac desktop frames and simulated input.
Physical touch and other operating systems remain open.

The [Welcome check](miniatures.md) passed all 28 dark and light launches.
Plain, frozen Eddy and frozen Copper matched the archived Welcome crops in
both palettes, excluding navigation and the build label. Saved Eddy matched
the launch override. The scripts seed the setting directly in an isolated
profile and do not test typing into the settings editor.
