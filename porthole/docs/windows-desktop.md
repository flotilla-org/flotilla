# Windows desktop adapter

`portholed` selects `WindowsAdapter` on Windows. Run it in an existing,
unlocked GUI login on the same desktop as the target app. Session 0 services
and an SSH shell in Session 0 cannot drive Session 1. Windows-native cleat
hosting an agent in Session 1 can do so even when managed remotely over SSH.
The adapter checks both session identity and the current input desktop.

This is the local desktop slice for #117. Automatic GUI-login startup and
porthole launching cleat/agents with remote attachment remain #118.

## Run and validate

Build from a Windows PowerShell with Rust/MSVC installed, after `buck2/fetch-tools.sh` in Git Bash:

```powershell
powershell -NoProfile -File scripts\build-windows.ps1
Get-Process -Id $PID | Select-Object Id, SessionId
Get-Process explorer | Select-Object Id, SessionId
powershell -NoProfile -File scripts\manual-windows-smoke.ps1
```

The smoke starts a temporary hidden daemon in that GUI session and launches
a visible, real Win32 editor through `porthole launch`. The editor has an OS
EDIT control and a normal message loop, with no automation interface. Input
arrives through Windows, and the daemon captures the real rendered window.
The fixture avoids single-instance/broker ambiguity and unsaved-document prompts.

The script refuses to run alongside an existing `portholed`. It uses the normal
per-user named pipe, creates a temporary identity through `porthole agents create`,
demonstrates missing-token and missing-grant failures, then approves only that
identity's pending requests using `porthole agents approve`. The token stays in
the script's process environment and is never printed or saved. Focus/input
use `drive`, screenshot/wait use `observe`, and close uses `manage`. The launch
grant applies separately to `launched_by_agent`.

It saves `target/windows-117-evidence/visible-input.png`, command/result evidence
and daemon logs, closes only its test windows, revokes its identity and stops
its own daemon. Inspect the PNG to confirm both lines of input. A second window
exits via native Alt+F4; a subsequent focus must detect native disappearance.
No existing user windows are closed. The script also checks failed executable
launch, a process exiting without a window, an unknown SurfaceId and an unsupported
pixel wait. Policy data is stored in `%LOCALAPPDATA%\Porthole\agent-policy.sqlite`.

For a temporary daemon without the smoke, from the existing GUI login:

```powershell
$validationDaemon = Start-Process .\target\debug\portholed.exe -WindowStyle Hidden -PassThru
.\target\debug\porthole.exe info
# After your validation and test-window cleanup:
Stop-Process -Id $validationDaemon.Id
```

Provision credentials through the same local-trust operator commands before
protected CLI calls. This retains ADR-0006's development authority boundary;
it does not create a new operator/agent security boundary.

## Supported scope and failure behavior

- Process launch honors executable, arguments, environment and working directory.
  Only a unique visible, unowned top-level window belonging directly to the new
  process is accepted, with strong PID correlation. Multiple windows are ambiguous;
  a process exiting without a window fails correlation; no window by the deadline
  yields `launch_timeout` with its PID. A failed correlation does not kill the
  process or close guessed windows. Brokered, descendant-hosted, single-instance
  and artifact launches are outside this slice.
- Window refs carry an HWND and random property cookie in a daemon-specific
  namespace. Liveness checks require the original PID and cookie. Destruction,
  HWND reuse and refs from a previous daemon cannot retarget a tracked surface.
  Properties are removed on adapter drop; Windows discards properties with their
  destroyed windows. Search/attach uses the same identity mechanism.
- Focus restores minimized windows and requests foreground activation. Windows
  may deny this; the adapter returns `system_permission_needed` and asks for a
  user activation instead of bypassing the OS rule. `SendInput` checks foreground
  identity before each batch and checks insertion counts. Keyboard commands use
  Win32 virtual keys/current keyboard layout; literal text uses Unicode UTF-16.
  Calls are serialized within this adapter. User input or other desktop tools can
  still change focus concurrently, so run acceptance without competing input.
- Screenshot uses native `PrintWindow(PW_RENDERFULLCONTENT)` and a top-down
  32-bit DIB, converts BGRA to RGBA and encodes PNG. It captures the window, not
  an arbitrary screen rectangle. Metadata includes logical bounds and window DPI.
  An all-zero buffer is treated as unrendered; this can also reject genuinely
  solid-black content. Minimized windows, failed capture and an entirely unrendered buffer return
  `adapter_unsupported`. Some GPU/protected applications do not support this
  mechanism or may render incomplete content; inspect evidence for those apps.
  Screenshots do not use Windows.Graphics.Capture; continuous capture is the
  native capture session below.
- `PrintWindow` is synchronous with no cancellation API. One dedicated worker
  owns all GDI resources until it returns; the request times out after three
  seconds. If the worker remains stuck, further screenshots fail explicitly
  instead of spawning more workers. Other daemon operations remain available.
- Close sends `WM_CLOSE` only to the verified window and checks disappearance.
  If the app leaves an unsaved-document prompt or refuses to close, `close_failed`
  is returned after two seconds. No process termination fallback is used.
- Presence/title waits are implemented; stable/dirty waits are rejected through
  the shared wait preflight as `adapter_unsupported`.
- Pointer input (`click`, `scroll`, `pointer move`, `pointer down`/`up`) uses
  `SendInput` with absolute moves across the virtual desktop. Window-local
  logical points are measured from the window rect's top-left and scaled by the
  window's DPI, the same frame as screenshots: a screenshot pixel divided by its
  `scale` is a valid point. The daemon sends from a per-monitor-aware thread,
  because Windows maps absolute moves by the sending thread's awareness; on a
  mixed-DPI desktop an unaware sender lands off by the primary display's scale.
  Clicks, scrolls and button downs focus the window first and refuse a point
  covered by another process's window (`invalid_coordinate`). A held button
  makes moves drag without refocusing; its up, and `release_held`, are sent
  even if the window has lost the foreground. Modifiers given to `pointer down`
  stay held until its up. Scroll deltas are wheel lines, positive down/right,
  sent as `WHEEL_DELTA` multiples. Only `logical` units are supported:
  `physical` needs display geometry, which is not implemented on Windows.
- A window's elements (`surface.tree`, `element.press`, `element.set`, `element.focus`
  and the `element` wait) are read through UI Automation, with xa11y's provider and the
  refs and selectors used on macOS. The window is found by its HWND. Bounds are in the
  same window-local logical points as clicks.
  - Press and set go to the control and send no input, so they move neither the pointer nor the
    foreground window. One exception is Windows': an app just launched may bring itself
    forward once, and a classic Win32 button does when it is first pressed.
  - Focus does bring the window forward: on Windows the keyboard focus is in the
    foreground window.
  - Some apps, Chromium's among them, build their elements only once asked, so a first
    read can hold little. Elements with no identity of their own are left out, and
    `truncated` is then true.
  - A window of an app at a higher integrity level, such as one run as administrator, is not
    found by search, so it has no surface to read.
  - A selector that matches nothing in a very large window takes seconds to say so, and a
    wait ends only after the read it is in. Times are on flotilla-org/porthole#213.
- Placement, display enumeration, attention, UIAutomation content rect,
  CPU (fd-socket) capture sessions and recording remain unsupported and are not
  advertised.

## Native capture sessions

`POST /capture-sessions/surfaces/{id}?native=true` (CLI: `porthole
capture-session surface <id> --native`) captures a tracked window with
Windows.Graphics.Capture and publishes it as a Jackstay D3D11 source (#186).
The split follows [jackstay#23](https://github.com/flotilla-org/jackstay/issues/23):
capture runs inside portholed, which already lives in the interactive session.

- **Authorization and selection.** The route requires `observe` and `record`
  on the surface: a grant for that surface, or a `launched_by_agent` grant
  for windows the agent launched. The adapter resolves the surface to its HWND through the same
  identity cookie as every other operation, on the interactive desktop.
  portholed then creates the window's `GraphicsCaptureItem` (`CreateForWindow`)
  and re-verifies the identity, so a destroyed window whose HWND was reused
  cannot be captured in its place. Only windows are captured; there is no
  whole-screen capture.
- **Handoff.** The item goes to Jackstay's `WgcCapture`, which owns the D3D11
  device, frame pool, copy into its shared pool, fences and adapter identity.
  Porthole passes policy from the optional request body: `cursor` (default
  true), `border` (`show`, `prefer_hidden` (default) or `require_hidden`),
  `min_update_interval_ms` (1 to 10000) and `output` (`source` (default), `fit`
  or `fixed` with `width`/`height`; CLI `--no-cursor`, `--border`,
  `--min-update-interval-ms`, `--output-fit`, `--output-fixed`). The arena uses
  Porthole's native limits: 8 slots and a 512 MiB budget; an output size must
  fit them. Policy is fixed at start, so `capture-session configure` is
  unsupported for these sessions. Other capture paths refuse a non-default
  policy (`adapter_unsupported`) instead of ignoring it.
- **Lifecycle.** A session thread follows the capture's status, and `porthole
  capture-session status <id>` reports it:

  | Event | Status |
  | --- | --- |
  | frames publishing | `ready`, with the epoch, adapter, counts and border state |
  | resize | `ready` at the new size; consumers install the new pool generation |
  | lock or RDP disconnect | `paused`, `desktop unavailable: session locked` or `session disconnected`; resumes to `ready` on its own |
  | device loss (for example an RDP reconnect that changes adapter) | `recovering`, then `ready` with the next epoch; old-epoch consumers see their publication close and attach again |
  | window closed | `failed`, `captured window closed`; nothing restarts it |
  | `DELETE` / `capture-session close` | `draining`, then `closed` |

  Both failure and close drain every publication, including earlier epochs,
  until consumers release their mappings and GPU use (`native resources
  retired`), or report `recovery_required` if they do not. One native session
  runs at a time, as on macOS and Linux; a session holds the slot until it has
  drained.
- **Consumers.** The response's `native` field has transport 3: a Jackstay
  Local Endpoint (Wheelhouse ADR 0011) name in `Session` scope, and a
  per-session `attach_token`. The pipe admits only this user's processes in
  this logon session. A consumer connects with `jackstay::local::connect`,
  sends one JSON line `{"op":"open_native_capture","session_id":...,
  "attach_token":...}`, and reads one reply line naming the publication (`d3d11`,
  or `cpu` when the device cannot share fences) and epoch. The session then
  offers its video track, in host time, through Jackstay's track handshake
  (v3); once the consumer selects it, Jackstay's setup (`D3d11SetupClient` or
  `CpuSetupClient`) runs on the same connection. A
  wrong token, a closed or failed session, or a fifth concurrent connection
  gets `{"op":"rejected","message":...}`. `porthole::native_capture::open`
  implements the client side. The endpoint stays bound until a new native
  session replaces the finished one, so a late consumer is told why the session
  ended. See `crates/portholed/examples/windows_native_capture_consumer.rs`.

Evidence, including the human-coordinated lock and RDP check, is in
[2026-09-25-windows-native-capture-evidence.md](2026-09-25-windows-native-capture-evidence.md).
`scripts/windows-native-capture-smoke.ps1` repeats the live check against an
isolated daemon, and `buck2 run //porthole:portholed-unittest --
native_session_windows --ignored` runs the injected lock, disconnect and device-loss test on an
interactive desktop.

Windows enforces session/desktop and integrity restrictions per operation.
An accessible interactive desktop does not promise that every target accepts
input or capture. The adapter reports the native failure; it does not change
login, integrity, foreground-lock settings or desktop permissions.

Native API references: [SetForegroundWindow](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setforegroundwindow),
[SendInput](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput),
[PrintWindow](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-printwindow).

## Verification

The Windows CI job builds the workspace, runs core/protocol/transport and Windows
adapter tests, and builds the real editor fixture. Adapter tests create hidden
native windows for identity/liveness checks; they never focus or inject input.
They also cover missing executable errors, shared wait rejection and the shared
key-name vocabulary. Interactive acceptance is manual, not claimed from CI.

See [the gouda evidence report](2026-09-07-windows-117-evidence.md) for tested
revisions, commands, PNG, the original Windows test failures, and their fixes.
The full Windows workspace test suite now passes and runs in CI.
