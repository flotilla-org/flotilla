import { createHash } from "node:crypto";
import { isDeepStrictEqual } from "node:util";
import {
  ProtocolFailure,
  refused,
  type Context,
  type Provider,
  type ProviderModule,
  type Types,
} from "./provider.js";
import { compile } from "./validation.js";
const settingsValid = compile({
  type: "object",
  additionalProperties: false,
  properties: {
    seed_unlabelled: { type: "boolean" },
  },
});
const digest = (value: unknown) =>
  createHash("sha256")
    .update(
      JSON.stringify(value, (_key, item) =>
        item !== null && typeof item === "object" && !Array.isArray(item)
          ? Object.fromEntries(
              Object.keys(item)
                .sort()
                .map((key) => [key, item[key]]),
            )
          : item,
      ),
    )
    .digest("hex");
const reference: ProviderModule = {
  name: "reference",
  version: "0.1.0",
  smallestSize: { cpus: 1, memory_bytes: 1 },
  async configure(name, config) {
    if (!settingsValid(config.settings ?? {}))
      refused("invalid reference settings");
    return new Memory(name, config.settings ?? {});
  },
};
export default reference;
/** Provider facts only. Daemon derives all public transitions, snapshots and replay. */
class Memory implements Provider {
  capabilities: Types["Capabilities"] = {
    workspace_root: "/workspace",
    storage: [],
    suspend_resume: false,
    exclusive_label: true,
    // Its own operations wait, are idempotent and check ownership.
    semantics: {
      settles: true,
      idempotent: true,
      owner_scoped: true,
      token_is_id: false,
    },
    suspend_preserves_memory: false,
    export: false,
    fallback_runner: false,
    usage: false,
    quota: false,
    agent: false,
    reach_ways: [],
    // A fixture with no guest network: it accepts deny-all and open, and enforces neither.
    egress: {
      routes: ["none", "open"],
      model: {
        shapes: ["open", "deny_all"],
        enforced: "none",
        mutable_while_running: false,
      },
    },
    bootstrap: "bake",
    platforms: [{ os: "linux", architecture: "amd64" }],
    image_routes: [
      {
        route: "remote_build",
        input: "dockerfile",
        multi_stage: true,
        tools_layer: "host",
      },
    ],
  };
  waysIn: Types["WayIn"][];
  rateLimits: Types["RateLimit"][] = [];
  private builds = new Map<string, Types["Prepared"]>();
  private rows = new Map<string, Types["Environment"]>();
  private next = 0;
  constructor(
    private name: string,
    settings: Record<string, unknown>,
  ) {
    this.waysIn = [{ way: "poll", interval_ms: 10 }];
    if (settings.seed_unlabelled)
      this.rows.set("unlabelled", {
        provider: name,
        id: "unlabelled",
        egress: "advisory",
        state: { state: "transitioning", phase: "starting" },
        egress_measured: false,
      });
  }
  readiness({ credential }: Context): Types["Readiness"] {
    return credential
      ? { status: "ready" }
      : { status: "missing_credential", reason: "credential not delivered" };
  }
  async prepare(
    request: Types["PrepareRequest"],
    { signal }: Context,
  ): Promise<Types["Prepared"]> {
    signal.throwIfAborted();
    if (!request.platform || request.route !== "remote_build")
      refused("reference requires resolved platform and image route");
    // The agent in a prepared form is only a cache the host upgrades at
    // hello, so the tools image is not part of the key.
    const prepared: Types["Prepared"] = {
      id: digest([request.image_digest, request.platform, request.size]),
      provider: this.name,
      platform: request.platform,
      image_digest: request.image_digest,
      tools_digest: request.tools_digest,
    };
    this.builds.set(prepared.id, prepared);
    return structuredClone(prepared);
  }
  async provision(
    request: Types["ProvisionRequest"],
    { signal }: Context,
  ): Promise<{ created: boolean; environment: Types["Environment"] }> {
    signal.throwIfAborted();
    const existing = [...this.rows.values()].find(
      (row) =>
        row.label === request.label &&
        (row.caller ?? "local") === (request.caller ?? "local"),
    );
    // Label idempotency wins over a new/stale prepared form, as in the Rust reference.
    if (existing)
      return { created: false, environment: structuredClone(existing) };
    const build = this.builds.get(request.prepared.id);
    if (
      !build ||
      !isDeepStrictEqual(
        { ...build, tools_digest: request.prepared.tools_digest },
        request.prepared,
      )
    )
      refused("unknown prepared form");
    const row: Types["Environment"] = {
      provider: this.name,
      id: `${this.name}-${++this.next}`,
      label: request.label,
      ...(request.caller !== undefined && { caller: request.caller }),
      granted_size: structuredClone(request.size),
      platform: request.prepared.platform,
      state: { state: "running" },
      egress: "advisory",
      timestamp: new Date().toISOString(),
      // This fixture measured its advisory result; it makes no enforcement claim.
      egress_measured: true,
      egress_policy: digest(request.egress),
    };
    this.rows.set(row.id, row);
    return { created: true, environment: structuredClone(row) };
  }
  async list({ signal }: Context) {
    signal.throwIfAborted();
    return structuredClone([...this.rows.values()]);
  }
  async inspect(id: string, { signal }: Context) {
    signal.throwIfAborted();
    const row = this.rows.get(id);
    if (!row)
      throw new ProtocolFailure({
        kind: "not_found",
        reason: "unknown environment",
      });
    return structuredClone(row);
  }
  async destroy(id: string, { signal }: Context) {
    signal.throwIfAborted();
    // Destroy is idempotent: an already absent environment is a successful no-op.
    this.rows.delete(id);
  }
  // Vessel connections are being redesigned as exposures (#132); the
  // in-memory reference has nothing to connect to.
  async reach(id: string, context: Context): Promise<Types["Reach"]> {
    await this.inspect(id, context);
    refused("reference environments have no reach");
  }
}
