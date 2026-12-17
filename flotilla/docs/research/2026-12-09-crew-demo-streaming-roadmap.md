# Crew demos: capture, offer and stream to Wheelhouse

**Date:** 2026-12-09
**Status:** draft roadmap from a design discussion with Robert. Decisions below are agreed. The open questions are for later steps. No code changes.
**Repos:** flotilla, drydock, rigging (Tender), jackstay, porthole, katzensteg, wheelhouse, luchs

## Goal

1. A flotilla crew builds a demo program and captures it (screen or window) with porthole or katzensteg. The crew may be host-direct or in a drydock container or VM with a GUI.
2. The demo is offered, either running or latent (startable on demand).
3. A person watching the crew in Wheelhouse opens the offer and views, then interacts with, the demo over a Jackstay stream.

Simpler offers (a demo web server, a recorded video) share most of the machinery and come first.

## Where things stand

Code that exists today:

- **Reaching another host:** Tender (rigging `crates/tender`) publishes a local socket under a scope (`vessel/<name>` or `tender/<fingerprint>`) with a protocol label it never interprets. A Binding is a local socket at a computed path on another host, carried over SSH. Tender never starts or stops the service behind a publication, and it republishes an endpoint once it answers. flotillad publishes its front door, each vessel's Cleat and the agent view this way (#4401), and Wheelhouse opens those Bindings.
- **Getting out of a vessel:** drydock exposures carry a vessel's Unix socket or `127.0.0.1` port to a socket on drydock's machine. They persist, read `not_running` while a vessel is stopped, and come back on resume. flotilla already uses them for the vessel agent, Cleat and Fearnought.
- **GUI in a vessel:** the `display-x11` image layer (ADR 0062) runs Xvfb on `:99` with software Mesa, requested with `--need display:x11`. Host-direct crews hold `display:gui-session` while a probe sees a display. Nothing captures from either yet.
- **Outputs:** the Artifact resource and `flotilla artifact put|get|list`, including a `recording` kind kept 14 days, with view URLs from the blob store. The `demo-video` promise kind is named in CONTEXT.md but refused by the code today.
- **Vocabulary:** CONTEXT.md already has Lend ("a process with an open port, a jackstay stream" can be lent), Latent (opening one expresses a Regard) and Regard.
- **Wheelhouse:** consumes Jackstay locally only (CPU on every platform, D3D11 on Windows, an IOSurface spike on macOS). It selects video, input and affordances tracks, not audio. It finds a source by a typed address, a saved layout, or a provider's suggested-layout slot with a `jackstay` recipe; there is no picker. Remote Jackstay is listed as later.
- **Jackstay:** shared-memory frames, a v3 offer/select track handshake, an input channel with one controller at a time (working in katzensteg and porthole), playback audio tracks (ABI 0.19). Local only by design.
- **Katzensteg:** publishes SDL apps' frames, input and audio into Jackstay, and runs headless with SDL's dummy driver.
- **Porthole:** window capture on macOS (ScreenCaptureKit), KWin (portal and PipeWire) and Windows (WGC). Its `jackstay-bridge` carries a stream between hosts: VideoToolbox HEVC 4:4:4 over SSH-forwarded sockets, with clock mapping, keyframe requests and input relay. It builds only on macOS and takes only Mac-native sources.

The gap: Jackstay's shared memory cannot cross hosts, so a remote viewer needs an encoded stream, and the only encoder runs on macOS. Nothing encodes or decodes video on Linux or Windows, and nothing captures from Xvfb.

## Decisions

1. **First viewer is Robert**, watching his own crews over his own hosts. More viewers (shared demos, multiplayer) are not precluded and need care later: auth, audience, internet reach.
2. **Interaction comes in stages:** view first, then control through Jackstay's existing input channel.
3. **First crew setup is a Linux container**, which forces the non-Mac story and avoids macOS permission prompts.
4. **The encoded stream is a Jackstay crate** (working name `jackstay-net`): wire format, clock mapping, input relay, the sender (encoder) and the receiver (decoder that republishes local Jackstay). Most of porthole's bridge moves there. Add-on parts stay in porthole, including the macOS binary where permissions require it. The stream speaks over any byte socket and knows nothing of Tender; flotilla publishes the socket. The link runs over local stream sockets only: Unix sockets, and named pipes on Windows, as Jackstay's local endpoints and Cleat already use. It has no TCP mode and no authentication of its own: cross-host links go through Tender (SSH, which supplies encryption and identity), or `ssh -L` until Tender's binding is ready. Each end is owner-only, with Jackstay's same-user check.
5. **The viewer side starts with a receiver process** that republishes a local Jackstay source, so Wheelhouse opens it like any local source. Wheelhouse decoding the stream itself is deferred.
6. **Linux capture:** a porthole X11 adapter on the `display-x11` Xvfb now, reading Xvfb's `-shmem` framebuffer directly, with XDamage for changes and XTest for input, as tembo/voxl does. The crew's agent and the human viewer then drive the same thing through the same layer. The end state is a small headless wlroots compositor with Xwayland in porthole, publishing frames from its own buffers with its own damage and input. wlroots' pixman renderer keeps it GPU-optional. Katzensteg remains the route for SDL demos, and the gamescope fork a katzensteg route for games on GPU hosts.
7. **Codecs are negotiated and easy to swap.** The baseline is VP9 in software through libvpx (BSD), 4:2:0 by default and 4:4:4 when both ends support it, as RustDesk does. The fast path is hardware H.264 or HEVC where both ends have it (VideoToolbox Mac to Mac today; NVENC or VAAPI later). H.264 is for a browser viewer later. x264 is optional (GPL), built separately if VP9's CPU cost is too high. A spike settles the numbers.
8. **Order:** a demo web server first, then a recorded demo, then a view-only live stream, then interaction, then latent offers. The media work runs in parallel from the start.
9. **No offer resource kind** (Robert's decision, on the governor's recommendation in [#4747](https://github.com/flotilla-org/flotilla/pull/4747#issuecomment-7561883042)). Each offer maps onto something that already exists:
   - **Running offers** (a web server, a live stream) are the Tender publications under the vessel's scope, labelled `http` or `jackstay`. flotillad derives offer rows from them when read and shows them on the vessel or convoy (decision 10). Nothing is stored.
   - **Recorded offers** are `recording` Artifacts linked to the vessel. A real `demo-video` promise kind is how the crew says the demo is done.
   - **Latent offers** need one declared fact: what to start and which socket to publish. It lives on the crew's promise, a live-demo promise kind. Opening it is a Regard, and resume, start and publish follow from that.
   - **Who may view or control** is a Lend to a role or a person, with a mode and an expiry. Read-only is view and shared-write is take-control. For a running demo, what is lent is its process and the socket it publishes, which CONTEXT.md's Lend already names as lendable ("a process with an open port, a jackstay stream"). The owner's release of that process waits while an unexpired lend exists. A latent demo has no process yet, so what is lent for it is open (question 4).

   A dedicated kind would only be justified by state none of these hold.
10. **Offers reach Wheelhouse as Facets** (Wheelhouse navigation's answer in [wheelhouse#891](https://github.com/flotilla-org/wheelhouse/issues/891)). flotillad's table description puts each offer as a Facet, with a recipe per kind, on the vessel's or convoy's row. Wheelhouse opens Facets as Slots of the crew's workspace and lists them in its Tool Strip, as it already does for Cleat sessions and the agent view. The derivation happens once, in flotillad, so the TUI and a web surface get the same offers. By kind:
    - **`http`:** Tender binds an `http` publication to a loopback TCP port as well as its socket, so Luchs can load it as an ordinary URL. Tender exposing HTTP this way is already planned, for example flotillad for Wheelhouse web.
    - **`jackstay`:** a receiver that Wheelhouse supervises, as it does Luchs, binds the publication, decodes, and republishes a local endpoint, which the existing `jackstay` recipe opens unchanged.
    - **`recording`:** the Artifact's view URL opens in Luchs through the existing `url` recipe.
    - **Latent:** deferred until question 4 settles; Wheelhouse has no path that expresses a Regard yet.

## Roadmap

### Track A: offers (flotilla, drydock, Tender, Wheelhouse)

1. **Offer Facets, derived.** flotillad's table description derives a vessel's or convoy's offers when read, from its Tender publications labelled `http` or `jackstay`, its `recording` Artifacts and, later, its live-demo promises (decision 9), and publishes them as Facets with recipes for `http` and `jackstay` Bindings (scope, name, label) and recording URLs (decision 10). Wheelhouse opens them as Slots of the crew's workspace, with no typed addresses. ([flotilla#4756](https://github.com/flotilla-org/flotilla/issues/4756))
2. **Demo web server.** The crew runs a server in its container; a drydock exposure carries the port out; flotillad publishes it through Tender under the vessel's scope with an `http` label; Tender binds it to a loopback port on the viewer's host; Wheelhouse opens that URL in Luchs (macOS renders pages today). ([flotilla#4757](https://github.com/flotilla-org/flotilla/issues/4757), [rigging#81](https://github.com/flotilla-org/rigging/issues/81))
3. **Recorded demo.** porthole or katzensteg records the capture to an mp4 `recording` artifact; Wheelhouse opens its view URL in Luchs, provided the viewer's host can reach the blob store's view URL. This makes the `demo-video` promise kind real.
4. **Live stream offer (view-only).** The crew's sender socket goes out through a drydock exposure and Tender with a `jackstay` label; on the viewer's host a receiver that Wheelhouse supervises binds it and republishes local Jackstay, which Wheelhouse opens through its existing `jackstay` recipe.
5. **Interaction.** View-only by default, with an explicit take-control that hands Jackstay's single-controller input from the agent to the human and back.
6. **Latent offers.** A live-demo promise kind declares the start command and the socket to publish (its design is question 4). Opening the offer is a Regard: flotilla resumes the drydock vessel, starts the demo and publishes it. Tender reports the Binding unavailable until the demo answers. Idle suspends it again. Whether the vessel outlives its convoy for this is open (question 4).

### Track B: media (jackstay, porthole, katzensteg)

1. **Codec spike** on feta: libvpx VP9 (4:2:0 and 4:4:4) against x264 on recorded demo content (scrolling text, animated UI). Measure CPU per frame, encode latency, bitrate and text sharpness. ([jackstay#139](https://github.com/flotilla-org/jackstay/issues/139))
2. **Move the bridge into `jackstay-net`:** the wire format, clock mapping, keyframe requests and input relay, made platform-neutral; the macOS VideoToolbox path becomes one codec profile. ([jackstay#140](https://github.com/flotilla-org/jackstay/issues/140), with B3 and B4)
3. **CPU-source sender:** any Jackstay CPU publication (katzensteg, the X11 adapter, porthole CPU sessions) can be encoded, not just Mac-native sources.
4. **Receiver on macOS first**, republishing a local Jackstay CPU source for Wheelhouse, with VP9 decode in software or VideoToolbox.
5. **Porthole X11 adapter:** Xvfb shared memory, XDamage, XTest, publishing a Jackstay CPU source, and a headless Linux mode for porthole's daemon. ([porthole#214](https://github.com/flotilla-org/porthole/issues/214))
6. **Flow control:** ack pacing and adaptive bitrate (porthole#198), skipping unchanged frames, and repainting still regions at higher quality.
7. **Audio over the stream:** Jackstay playback tracks encoded (Opus) and republished.
8. **Later:** the headless wlroots compositor; Mac host-direct crews through ScreenCaptureKit; Windows (below); a browser viewer over WebCodecs; Wheelhouse decoding directly; Linux GPU frames (jackstay#136); the consumer follower (jackstay#137).

The stream joins Track A at A4. Until then each track is usable on its own.

### Windows

Windows is needed on both sides. The viewer side comes first; Windows crews follow once drydock gains Windows VMs.

**Viewer (Wheelhouse on Windows).**
- **Exists:** Wheelhouse runs on Windows with the CPU path and D3D11 import validated, and Tender runs there over named pipes.
- **Needed:**
  - the `jackstay-net` receiver on Windows, decoding VP9 in software, with a Media Foundation and D3D11 fast path later;
  - Tender's loopback port for `http` on Windows (rigging#81);
  - a Luchs renderer on Windows, where only a WebView2 spike exists, for web demos and recordings.

**Crew (a demo built and captured on Windows).**
- **Exists:** porthole captures windows with WGC into D3D11 and injects input with `SendInput`, verified on beaufort over RDP.
- **Needed:**
  - drydock Windows VMs (planned);
  - an encoder on Windows: Media Foundation or vendor hardware (NVENC, AMF, QuickSync), or libvpx in software;
  - a sender that reads D3D11 sources without a copy through the CPU;
  - a katzensteg Jackstay connector on Windows.
- **Isolation:** Windows has no agent-owned compositor. An IddCx virtual monitor is still part of the logged-in desktop, and `SendInput` reaches the one input desktop (porthole's `docs/2026-09-24-capture-experience-research.md`). A Windows crew therefore needs a VM or session of its own, which drydock Windows VMs give.

## Open questions

1. **Control handoff** (Jackstay, porthole and the agent connector): whether a human taking control pauses the agent, and how the agent learns of it. Needed by A5.
2. **Viewer reach beyond Robert** (flotilla and Tender): with access as Lend terms (decision 9), what remains is reach: Tender's audience is the Trusted Group, so a viewer outside it needs another route. Needed before any shared demo.
3. **Porthole on headless Linux** (porthole): what its agent-approval flow and daemon look like without a desktop session.
4. **A latent demo after its convoy ends** (flotilla, with the governor). Needed by A6:
   - **Where the offer lives.** Promises are stored in Convoy status per crew member, so a live-demo promise ends with its convoy unless something carries it on.
   - **When the promise is kept.** Under ADR 0064 a kind declares what keeps it: a successful start, a publication that answers, or something else.
   - **What is lent.** A latent demo has no process yet; is the lend on the declared start, on the vessel, or taken out when it starts?
   - **Keeping the vessel.** A Lend holds the release of the lent thing, so it keeps the vessel only if the vessel, or something in it, is what is lent. It also needs the vessel suspended rather than destroyed when the convoy ends ([#4743](https://github.com/flotilla-org/flotilla/issues/4743), not landed).
5. **Tender's transport for media** (Tender and Jackstay). Over one SSH stream, a lost packet holds up every frame behind it, so a lossy link adds latency. Tender plans a QUIC-based transport (iroh or its underlying layer; [tailscale/tailcat](https://github.com/tailscale/tailcat) is another candidate). The link avoids that hold-up only if media can use more than one stream: each frame, or each group from a keyframe, on its own stream, with control separate. `jackstay-net` keeps separate control and media connections and self-contained frames for this, so the wire format can move onto QUIC streams without change. Open: how Tender exposes multiple streams per binding.

## Prior art consulted

- tembo/voxl: H.264 over one WebSocket into WebCodecs, Xvfb shared-memory capture, damage-driven x264, ack-based adaptive bitrate, change-driven `wait`.
- RustDesk (`libs/scrap/src/common/codec.rs`): VP9 or AV1 in software with optional 4:4:4, hardware H.264 or H.265 when every viewer supports it.
- Agent sandboxes (E2B Desktop, Daytona, Anthropic's computer-use demo, Cua): Xvfb with VNC/noVNC or WebCodecs viewers; agent API separate from the human viewer; view-only by default.
- Selkies 2, Neko, Sunshine/Moonlight, Wolf: WebSocket or WebRTC transports, per-viewer backpressure, explicit control grants, per-session compositors.
- Fly Machines and E2B: suspend and resume with memory, woken by a viewer's connection.
- Porthole's `docs/2026-09-24-capture-experience-research.md`: capture, input and audio isolation per platform.
