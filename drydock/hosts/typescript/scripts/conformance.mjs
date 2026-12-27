// The existing checker runs above the actual main server, not inside this host.
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
const test = "typescript_reference_conforms_through_main_server";
// Buck builds the test binary and passes it: `buck2 test //drydock:host-ts-conformance`.
const runner = process.env.DRYDOCK_TYPESCRIPT_CONFORMANCE_TEST;
if (!runner) {
  console.error("Run `buck2 test //drydock:host-ts-conformance`.");
  process.exit(1);
}
const args = ["--ignored", "--exact", test];
// The package script builds first; scripts/executable.mjs makes the
// shebang entry point executable, so Rust can spawn it directly.
const options = {
  cwd: new URL("../../../", import.meta.url),
  env: {
    ...process.env,
    DRYDOCK_TYPESCRIPT_TEST_BIN: fileURLToPath(
      new URL("../dist/main.js", import.meta.url),
    ),
  },
};
// Test-name filtering alone would silently pass if the function lost its ignore
// attribute or was renamed. Verify discovery before executing its body once.
const listed = spawnSync(runner, [...args, "--list"], {
  ...options,
  encoding: "utf8",
});
if (listed.error) {
  console.error(`Cannot start the conformance test: ${listed.error.message}`);
  process.exit(1);
}
if (listed.status !== 0) {
  process.stderr.write(listed.stderr);
  process.exit(listed.status ?? 1);
}
if (!listed.stdout.split("\n").includes(`${test}: test`)) {
  console.error(
    `Expected ignored conformance test was not discovered: ${test}`,
  );
  process.exit(1);
}
const result = spawnSync(runner, [...args, "--nocapture"], {
  ...options,
  stdio: "inherit",
});
if (result.error)
  console.error(`Cannot start the conformance test: ${result.error.message}`);
process.exit(result.status ?? 1);
