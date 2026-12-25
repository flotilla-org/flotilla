import { test } from "node:test";
import assert from "node:assert/strict";
import { Code, ConnectError } from "@connectrpc/connect";
import { createDevboxClient } from "@namespacelabs/sdk/devbox";
import {
  AGENT,
  LABEL,
  OWNER,
  POLICY,
  namespaceModule,
  networkPolicy,
} from "../dist/namespace/index.js";
import {
  CREDENTIAL,
  image,
  Registries,
  StandIn,
  TOKEN,
} from "./support/namespace.ts";
import type { Provider, Types } from "../src/provider.ts";

const GiB = 1024 ** 3;
const SIZE = { cpus: 4, memory_bytes: 8 * GiB };
const kind = (k: string) => (e: any) => e.detail?.kind === k;

async function setup(
  settings: Record<string, unknown> = {},
  ownership: Types["Ownership"] = "shared_account",
) {
  const standIn = new StandIn(),
    registries = new Registries();
  const module = namespaceModule((token) => {
    standIn.tokens.push(token);
    return standIn;
  }, registries.fetch as any);
  const abort = new AbortController();
  const provider: Provider = await module.configure(
    "ns",
    {
      module: "namespace",
      settings: { workspace: "acme", ...settings },
      ownership,
    },
    abort.signal,
  );
  const context = { credential: CREDENTIAL, signal: abort.signal };
  const request: Types["PrepareRequest"] = {
    size: SIZE,
    image_digest: image(
      registries,
      "registry.test",
      "base",
      "base-layer",
      false,
      "crew:100",
    ),
    tools_digest: image(registries, "registry.test", "tools", "tools", true),
  };
  const provision = async (
    label: string,
    egress: Types["EgressRequest"] = { mode: "open" },
    size = SIZE,
  ) =>
    provider.provision(
      {
        label,
        prepared: await provider.prepare(request, context),
        size,
        egress,
      },
      context,
    );
  return { standIn, registries, provider, context, request, provision };
}

// Settings name the workspace registry and tune polling; the credential
// drydock passes is `{"bearer_token": …}`, and anything else is not ready.
test("configure validates settings; readiness needs a bearer token document", async () => {
  const module = namespaceModule(() => new StandIn());
  const signal = new AbortController().signal;
  for (const settings of [
    {},
    { workspace: "acme", unknown: 1 },
    { workspace: "Bad/" },
    { workspace: "acme", poll_interval_ms: 0 },
    { workspace: "acme", list_refreshes: 0 },
  ])
    await assert.rejects(
      module.configure("ns", { module: "namespace", settings }, signal),
      kind("refused"),
    );
  const provider = await module.configure(
    "ns",
    { module: "namespace", settings: { workspace: "acme" } },
    signal,
  );
  assert.deepEqual(provider.waysIn, [{ way: "poll", interval_ms: 30_000 }]);
  const tuned = await module.configure(
    "ns",
    {
      module: "namespace",
      settings: { workspace: "acme", poll_interval_ms: 5000 },
    },
    signal,
  );
  assert.deepEqual(tuned.waysIn, [{ way: "poll", interval_ms: 5000 }]);
  for (const credential of [undefined, TOKEN, "{}", '{"bearer_token":""}'])
    assert.equal(
      (await provider.readiness({ credential, signal })).status,
      "missing_credential",
    );
  assert.deepEqual(
    await provider.readiness({ credential: CREDENTIAL, signal }),
    {
      status: "ready",
    },
  );
});

// Upload requests are redirected within a bound, resending the same method and
// body, with the token only on the registry's own origin.
test("prepare follows upload redirects within a bound", async () => {
  const { registries, provider, context, request } = await setup();
  registries.uploadRedirects = 2;
  const prepared = await provider.prepare(request, context);
  assert.match(prepared.id, /^nscr\.io\/acme\/drydock-vessel@sha256:/);
  assert.ok(registries.store("nscr.io").manifests.size > 0);

  const endless = await setup();
  endless.registries.uploadRedirects = 1000;
  await assert.rejects(
    endless.provider.prepare(endless.request, endless.context),
    (e: any) => /redirected too often/.test(e.detail?.reason),
  );
});

test("upload redirects: 308 followed, no Location refused, other origins never see the token", async () => {
  const permanent = await setup();
  permanent.registries.uploadRedirects = 1;
  permanent.registries.redirectStatus = 308;
  await permanent.provider.prepare(permanent.request, permanent.context);

  const bare = await setup();
  bare.registries.uploadRedirects = 1;
  bare.registries.redirectWithoutLocation = true;
  await assert.rejects(
    bare.provider.prepare(bare.request, bare.context),
    (e: any) => /redirect without location/.test(e.detail?.reason),
  );
});

// nscr.io redirects some upload starts to a presigned URL on a regional host
// (zrh.nscr.io), which then serves the whole session anonymously.
test("prepare uploads through nscr.io's presigned regional redirect", async () => {
  const { registries, provider, context, request } = await setup();
  registries.regional = "zrh.nscr.io";
  const prepared = await provider.prepare(request, context);
  assert.match(prepared.id, /^nscr\.io\/acme\/drydock-vessel@sha256:/);
  const regional = registries.requests.filter((r) => r.host === "zrh.nscr.io");
  assert.deepEqual(
    [...new Set(regional.map((r) => r.method))].sort(),
    ["PATCH", "POST", "PUT"],
    "the session's chunks and commit go to the regional host",
  );
  assert.ok(
    regional.every((r) => r.authorization === null),
    "the token never reaches the regional host",
  );
});

test("regional uploads: refused off https, and a session stays on the regional host", async () => {
  const cleartext = await setup();
  cleartext.registries.regional = "zrh.nscr.io";
  cleartext.registries.regionalScheme = "http:";
  await assert.rejects(
    cleartext.provider.prepare(cleartext.request, cleartext.context),
    (e: any) => /redirected off https/.test(e.detail?.reason),
  );
  assert.ok(
    cleartext.registries.requests.every((r) => r.host !== "zrh.nscr.io"),
    "nothing is sent in cleartext",
  );

  const hop = await setup();
  hop.registries.regional = "zrh.nscr.io";
  hop.registries.regionalSessionHost = "elsewhere.test";
  await assert.rejects(
    hop.provider.prepare(hop.request, hop.context),
    (e: any) => /upload location on another origin/.test(e.detail?.reason),
  );
  assert.ok(
    hop.registries.requests.every((r) => r.host !== "elsewhere.test"),
    "the session never moves to another origin",
  );
});

// Prepare layers the tools image onto the base by digest, pushes it to the
// workspace's nscr.io repository with the token as password (and nowhere
// else), and registers it by digest. Re-preparing finds the registration.
test("prepare pushes the layered image and registers it once", async () => {
  const { standIn, registries, provider, context, request } = await setup();
  const prepared = await provider.prepare(request, context);
  assert.match(
    prepared.id,
    /^nscr\.io\/acme\/drydock-vessel@sha256:[0-9a-f]{64}$/,
  );
  assert.deepEqual(prepared.platform, { os: "linux", architecture: "amd64" });
  assert.equal(standIn.registered.length, 1);
  const pushed = registries.store("nscr.io");
  const manifest = JSON.parse(
    pushed.manifests
      .get(prepared.id.slice("nscr.io/".length))!
      .bytes.toString(),
  );
  // Base layer then tools layer, every blob present; the base's entrypoint kept.
  assert.equal(manifest.layers.length, 2);
  for (const blob of [manifest.config, ...manifest.layers])
    assert.ok(pushed.blobs.has(blob.digest));
  const config = JSON.parse(
    pushed.blobs.get(manifest.config.digest)!.toString(),
  );
  assert.deepEqual(config.config.Entrypoint, ["/base-layer"]);
  // Namespace takes the user the agent service runs as from the image.
  assert.equal(config.config.User, "root");
  assert.equal(config.rootfs.diff_ids.length, 2);
  assert.ok(
    registries.requests
      .filter((r) => r.host !== "nscr.io")
      .every((r) => r.authorization === null),
    "the token never reaches another registry",
  );
  const pushes = registries.requests.length;
  assert.deepEqual(await provider.prepare(request, context), prepared);
  assert.equal(standIn.registered.length, 1, "no second version");
  assert.equal(registries.requests.length, pushes, "nothing pushed again");
  await assert.rejects(
    provider.prepare(
      { ...request, platform: { os: "linux", architecture: "arm64" } },
      context,
    ),
    kind("image_refused"),
  );
  await assert.rejects(
    provider.prepare({ ...request, route: "remote_build" }, context),
    kind("refused"),
  );
});

// Provision is one create with the client's label (and on a shared account
// this instance's tag), a named size, its network policy and no tenant
// checkout, then the agent as an on-boot, always-restarted service that keeps
// the devbox awake. A label is a name, not a key: provisioning it again makes
// another devbox.
test("provision is one create and the agent service", async () => {
  for (const ownership of ["shared_account", "owned_account"] as const) {
    const { standIn, provider, context, request, provision } = await setup(
      {},
      ownership,
    );
    const egress: Types["EgressRequest"] = {
      mode: "deny_all",
      direct: [{ kind: "host", host: "example.com" }],
    };
    const prepared = await provider.prepare(request, context);
    const calls = standIn.calls.length;
    const first = await provider.provision(
      { label: "vessel", prepared, size: SIZE, egress },
      context,
    );
    assert.deepEqual(standIn.calls.slice(calls), ["create", "services.create"]);
    assert.equal(first.created, true);
    const row = standIn.rows.get(first.environment.id)!;
    assert.equal(row.info.labels[LABEL], "vessel");
    assert.equal(
      row.info.labels[OWNER],
      ownership === "shared_account" ? "ns" : undefined,
    );
    assert.deepEqual(row.networkPolicy, {
      allowedDomains: ["example.com"],
      advisory: false,
    });
    assert.deepEqual(row.versionControl, {});
    assert.deepEqual(
      row.services.map((s) => [
        s.name,
        s.command,
        s.startPolicy,
        s.restartPolicy,
        s.preventIdleShutdown,
      ]),
      [["drydock-agent", AGENT, "on-boot", "always", true]],
    );
    assert.equal(first.environment.label, "vessel");
    // The base's own user, read back from the devbox's label.
    assert.equal(first.environment.image_user, "crew:100");
    const read = await provider.inspect(first.environment.id, context);
    assert.equal(read.image_user, "crew:100");
    assert.deepEqual(first.environment.vendor, {
      state: "running",
      tags: row.info.labels,
    });
    const again = await provision("vessel", egress);
    assert.notEqual(again.environment.id, first.environment.id);
  }
});

// A devbox whose agent service cannot be added is left in place, and
// provision answers with the service's failure and the devbox it left.
test("provision leaves the devbox and names it when the agent service fails", async () => {
  const { standIn, provision } = await setup();
  standIn.box = (box) => {
    box.services.create = async () => {
      throw new ConnectError("no agent", Code.Unavailable);
    };
  };
  await assert.rejects(
    provision("vessel"),
    (e: any) =>
      e.detail?.kind === "unavailable" &&
      e.left?.kind === "made" &&
      standIn.rows.has(e.left.id),
  );
  assert.equal(standIn.rows.size, 1);
  assert.equal(standIn.count("delete"), 0);
});

// The relay reaches the SDK's private connection manager; this pins the
// shape of the real SDK client so an upgrade that moves it fails here.
test("the SDK keeps its connections where the relay looks", () => {
  const client = createDevboxClient({
    tokenSource: { issueToken: async () => "t" },
  });
  assert.equal(typeof (client.devboxes as any).connections?.get, "function");
  client.close();
});

// Sizes Namespace does not sell are refused before any call; a prepared form
// Namespace does not know is Namespace's refusal.
test("provision refuses unsold sizes; Namespace refuses unknown images", async () => {
  const { standIn, provider, context, request, provision } = await setup();
  for (const size of [
    { ...SIZE, cpus: 3 },
    { ...SIZE, disk_bytes: 1 },
  ])
    await assert.rejects(provision("odd", undefined, size), kind("refused"));
  assert.equal(standIn.count("create"), 0);
  const prepared = await provider.prepare(request, context);
  await assert.rejects(
    provider.provision(
      {
        label: "forged",
        prepared: { ...prepared, id: `${prepared.id}0` },
        size: SIZE,
      },
      context,
    ),
    kind("refused"),
  );
  assert.equal(standIn.count("create"), 1);
});

// Domain entries become allowed domains; CIDRs, ports and address literals
// are refused, never widened; open egress sets no policy. Covers every
// destination kind and the deny-all default.
test("egress maps to a network policy or is refused", () => {
  assert.equal(networkPolicy({ mode: "open" }), undefined);
  assert.deepEqual(networkPolicy(undefined), {
    allowedDomains: [],
    advisory: false,
  });
  assert.deepEqual(
    networkPolicy({
      mode: "deny_all",
      direct: [
        { kind: "host", host: "b.example" },
        { kind: "host", host: "a.example" },
      ],
    }),
    { allowedDomains: ["a.example", "b.example"], advisory: false },
  );
  for (const entry of [
    { kind: "cidr", cidr: "10.0.0.0/8" },
    { kind: "host_port", host: "a.example", port: 443 },
    { kind: "host", host: "192.0.2.1" },
    { kind: "host", host: "2001:db8::1" },
  ])
    assert.throws(
      () => networkPolicy({ mode: "deny_all", direct: [entry as any] }),
      kind("refused"),
    );
});

// SDK calls through the gateway can fail with `Premature close` after taking
// effect. The module confirms the resulting state instead of repeating the
// call, so nothing is created, registered, stopped or deleted twice.
test("premature close is confirmed, never repeated", async () => {
  const { standIn, provider, context, request, provision } = await setup();
  standIn.fail("register");
  await provider.prepare(request, context);
  assert.equal(standIn.registered.length, 1);
  standIn.fail("create");
  standIn.fail("services.create");
  const { environment } = await provision("vessel");
  assert.equal(standIn.rows.size, 1);
  assert.equal(standIn.rows.get(environment.id)!.services.length, 1);
  for (const [operation, act] of [
    ["stop", () => provider.suspend!(environment.id, context)],
    ["start", () => provider.resume!(environment.id, { token: "" }, context)],
    ["delete", () => provider.destroy(environment.id, context)],
  ] as const) {
    standIn.fail(operation);
    await act();
    assert.equal(standIn.count(operation), 1, operation);
  }
  assert.equal(standIn.rows.size, 0);
});

// List is Namespace's list (on a shared account, of devboxes carrying this
// instance's tag), across pages, each refreshed because list states every
// devbox's state as unknown. A stop has no cause: Namespace does not say
// whether its caps or a client stopped it. Observing never starts a devbox.
test("list reports devboxes as Namespace states them", async () => {
  for (const ownership of ["shared_account", "owned_account"] as const) {
    const { standIn, provider, context, provision } = await setup(
      {},
      ownership,
    );
    const ids = [];
    for (const label of ["a", "b", "c"])
      ids.push((await provision(label)).environment.id);
    standIn.rows.get(ids[1])!.info.state = "stopped";
    const foreign = await standIn.devboxes.create({
      name: "someone-else",
      image: standIn.registered[0].ref,
      size: "s",
    });
    const rows = await provider.list(context);
    const expected = [
      [ids[0], { state: "running" }, "running"],
      [ids[1], { state: "stopped" }, "stopped"],
      [ids[2], { state: "running" }, "running"],
    ];
    if (ownership === "owned_account") {
      expected.push([foreign.id, { state: "running" }, "running"]);
      // A devbox drydock did not make is listed, with no label.
      assert.ok(!("label" in rows.find((r) => r.id === foreign.id)!));
    }
    assert.deepEqual(
      rows.map((r) => [r.id, r.state, r.vendor?.state]),
      expected,
    );
    assert.equal(standIn.count("refresh"), expected.length);
    assert.ok(!standIn.calls.includes("channel"));
  }
});

// A row carries what Namespace states and nothing else: no size without a
// stated volume, no platform without a stated shape, a running devbox is
// running with or without a size, and Namespace's own state word beside an
// unknown state.
test("a row reports only what Namespace states", async () => {
  const { standIn, provider, context, provision } = await setup();
  const { environment } = await provision("vessel");
  assert.deepEqual(environment.granted_size, {
    ...SIZE,
    disk_bytes: 64 * GiB,
  });
  assert.deepEqual(environment.platform, {
    os: "linux",
    architecture: "amd64",
  });
  assert.equal(environment.egress_policy?.startsWith("open"), true);
  const info = standIn.rows.get(environment.id)!.info;
  delete info.volumeSizeGB;
  delete info.shape;
  delete info.labels[LABEL];
  delete info.labels[POLICY];
  const sizeless = await provider.inspect(environment.id, context);
  assert.deepEqual(sizeless.state, { state: "running" });
  assert.ok(!("granted_size" in sizeless));
  info.state = "unknown";
  const row = await provider.inspect(environment.id, context);
  for (const key of [
    "granted_size",
    "platform",
    "label",
    "egress_policy",
    "timestamp",
  ])
    assert.ok(!(key in row), key);
  assert.deepEqual(row.state, {
    state: "unknown",
    reason: "provider_state_unknown",
  });
  assert.deepEqual(row.vendor, { state: "unknown", tags: info.labels });
});

// Suspend is one stop and resume one start, each sent as asked whatever the
// devbox's state; the token is the id. The agent service is Namespace's to
// start again on boot.
test("suspend and resume are one stop and one start", async () => {
  const { standIn, provider, context, provision } = await setup();
  const { environment } = await provision("vessel");
  const calls = standIn.calls.length;
  for (let i = 0; i < 2; i++)
    assert.deepEqual(await provider.suspend!(environment.id, context), {
      token: environment.id,
    });
  assert.equal(standIn.rows.get(environment.id)!.info.state, "stopped");
  for (let i = 0; i < 2; i++)
    await provider.resume!(environment.id, { token: "ignored" }, context);
  assert.equal(standIn.rows.get(environment.id)!.info.state, "running");
  assert.deepEqual(standIn.calls.slice(calls), [
    "stop",
    "stop",
    "start",
    "start",
  ]);
});

// Destroy is one delete; an absent devbox is Namespace's not-found.
test("destroy is one delete", async () => {
  const { standIn, provider, context, provision } = await setup();
  const { environment } = await provision("vessel");
  await provider.destroy(environment.id, context);
  assert.equal(standIn.rows.size, 0);
  await assert.rejects(
    provider.destroy(environment.id, context),
    kind("not_found"),
  );
});

// Reach is the host's relay route, with no call to Namespace; the relay is
// an exec channel running `drydock-agent --bridge`, carrying bytes both ways.
test("relay runs the agent bridge", async () => {
  const { standIn, provider, context, provision } = await setup();
  const { environment } = await provision("vessel");
  const calls = standIn.calls.length;
  assert.deepEqual(await provider.reach(environment.id, context), {
    kind: "relay",
    path: `/v1/providers/ns/environments/${environment.id}/relay`,
  });
  assert.equal(standIn.calls.length, calls);
  const stream = await provider.relay!(environment.id, context);
  assert.deepEqual(standIn.channels, [`${AGENT} --bridge`]);
  const echoed = new Promise<string>((resolve) =>
    stream.once("data", (d) => resolve(String(d))),
  );
  stream.write("hello");
  assert.equal(await echoed, "hello");
  stream.destroy();
});

// Egress is enforced only when the operator's probe proves it as root on a
// running, restricted devbox; the probe runs as its own argv, and a proof from
// another user reads as advisory. A probe that fails or prints no proof fails the
// inspect rather than reading as unmeasured.
test("egress is enforced only on a passing probe", async () => {
  const { standIn, provider, context, provision } = await setup({
    egress_probe: { command: ["/opt/drydock/egress-probe"] },
  });
  const deny = (await provision("deny", { mode: "deny_all" })).environment;
  const open = (await provision("open")).environment;
  const pass = { uid: 0, unlisted_canary: false, raw_dns: false };
  for (const [exit, proof, egress] of [
    [0, pass, "enforced"],
    [0, { ...pass, uid: 1000 }, "advisory"],
    [0, { ...pass, unlisted_canary: true }, "advisory"],
  ] as const) {
    standIn.execExit = exit;
    standIn.execStdout = JSON.stringify(proof);
    const row = await provider.inspect(deny.id, context);
    assert.deepEqual([row.egress, row.egress_measured], [egress, true]);
  }
  assert.ok(
    standIn.calls.includes(
      "exec DRYDOCK_PROBE_DENY_ALL=1 /opt/drydock/egress-probe",
    ),
  );
  for (const [exit, stdout] of [
    [1, JSON.stringify(pass)],
    [0, "not json"],
    [0, JSON.stringify({ uid: 0 })],
  ] as const) {
    standIn.execExit = exit;
    standIn.execStdout = stdout;
    await assert.rejects(provider.inspect(deny.id, context), kind("internal"));
  }
  const probes = standIn.calls.filter((c) => c.startsWith("exec")).length;
  assert.equal(
    (await provider.inspect(open.id, context)).egress_measured,
    false,
  );
  standIn.rows.get(deny.id)!.info.state = "stopped";
  await provider.inspect(deny.id, context);
  assert.equal(
    standIn.calls.filter((c) => c.startsWith("exec")).length,
    probes,
  );
});

// Quota reads GetConcurrency's live limits and use per platform class, in
// shared units, as Namespace gives them: a zero limit is zero, and a class
// with no stated use has no row.
test("quota reports live concurrency as given", async () => {
  const { standIn, provider, context } = await setup();
  standIn.concurrencyRows = [
    {
      name: "linux",
      platforms: ["linux/amd64"],
      limits: { maxCpu: 32n, maxMemoryMb: 0n, maxInstanceCount: 3n },
      activeConcurrency: { instanceCount: 1n, cpu: 4n, memoryMb: 8192n },
    },
    { name: "macos", platforms: ["macos/arm64"] },
  ];
  const quota = await provider.quota!(context);
  assert.deepEqual(
    quota.resources.map((r) => [
      r.key.resource,
      r.key.class,
      r.unit,
      r.in_use,
      r.limit,
    ]),
    [
      ["cpu", "linux", "{vCPU}", 4, 32],
      ["memory", "linux", "By", 8 * GiB, 0],
      ["environments", "linux", "{instance}", 1, 3],
    ],
  );
});

// A token without an operation's grant is still a valid credential: the call
// is refused and the provider stays usable. Only an unauthenticated token is
// rejected.
test("a missing grant is refused; a bad token is rejected", async () => {
  const { standIn, provider, context } = await setup();
  for (const [code, expected] of [
    [Code.PermissionDenied, "refused"],
    [Code.Unauthenticated, "credential_rejected"],
  ] as const) {
    standIn.concurrency = async () => {
      throw new ConnectError("access denied", code);
    };
    await assert.rejects(provider.quota!(context), kind(expected));
  }
});

// A rotated credential gets a new SDK client; the old one closes only when
// its last relay ends, so rotation never cuts a live agent connection.
test("credential rotation keeps live relays open", async () => {
  const { standIn, provider, context, provision } = await setup();
  const { environment } = await provision("vessel");
  const relay = await provider.relay!(environment.id, context);
  const rotated = {
    ...context,
    credential: JSON.stringify({ bearer_token: "test-only-rotated" }),
  };
  await provider.list(rotated);
  assert.deepEqual(standIn.tokens, [TOKEN, "test-only-rotated"]);
  assert.equal(standIn.closed, 0, "the relay still holds the old client");
  const closed = new Promise((resolve) => relay.once("close", resolve));
  relay.destroy();
  await closed;
  assert.equal(standIn.closed, 1);
  await provider.list(rotated);
  assert.equal(standIn.tokens.length, 2, "the current client is reused");
});
