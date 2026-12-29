# Cleat launch-environment contracts

The cleat under contract depends on the checkout's source layout
(`ci/fleet-candidates/source_layout.py`). In flotilla's own repository, `revisions.sh` is
the single source of the cleat pin, and Flotilla pairs only with that cleat (#4374). In the
tree (#4791) the cleat is the tree's own `cleat/`: Flotilla pairs with the cleat of the same
tree commit, and `revisions.sh` is not consulted. The old/additive launch contract is
exercised against the fake alone.
The operator-applied workflow in PR #2837 runs the Linux PR CI
shared scenario matrix against the fake and the actual Ghostty-enabled binary
when terminal, discovery, build inputs or this rig change.
Missing binaries fail the explicitly enabled real suite; ordinary workspace tests
run the same matrix against the fake without downloading/building cleat.

In flotilla's own repository, reproduce using a scratch checkout outside the vessel checkout:

```sh
scratch=$(mktemp -d)
git clone https://github.com/flotilla-org/cleat.git "$scratch/source"
ci/cleat-environment/build.sh "$scratch/source" "$scratch/bin"
unset TMPDIR
FLOTILLA_TEST_CLEAT_NEW="$scratch/bin/new/cleat" \
  cargo test -p flotilla-terminal --locked --lib --features cleat-environment-contract launch_environment_contract -- --nocapture
```

The build checks out the pin in the caller's scratch clone and leaves it detached
there. Use a disposable clone as shown above. It uses the source revision's Rust, Zig and
Ghostty pins, verifies Zig's checksum, and records binary revision/version/hash, and the
real contract asserts the binary's build identity is `CLEAT_NEW_REVISION`.

In the tree, reproduce from `flotilla/`; the build takes only the output directory:

```sh
scratch=$(mktemp -d)
ci/cleat-environment/build.sh "$scratch/bin"
unset TMPDIR
FLOTILLA_TEST_CLEAT_NEW="$scratch/bin/new/cleat" \
  cargo test -p flotilla-terminal --locked --lib --features cleat-environment-contract launch_environment_contract -- --nocapture
```

The build compiles `<tree>/cleat` where it is: it never checks out, cleans or
resets the checkout. Preparing Ghostty patches `cleat/tools/ghostty-toolchain.toml`
in place; the build keeps the file's exact bytes and puts them back on exit, so
uncommitted edits survive. The prepared Ghostty lands in cleat's ignored `.tools/`,
and the binary's build in `<tree>/target/cleat-environment-new`. It uses the tree's Rust
pin (`rust-toolchain.toml`) and cleat's Zig and Ghostty pins, verifies Zig's checksum, and
records the tree commit, cleat's tree hash, whether cleat's inputs were dirty, and the
binary's version and hash. The real contract asserts the binary's build identity is this
checkout's cleat: the last commit touching the root `Cargo.toml`, `Cargo.lock` or
`cleat/crates`, as cleat's `build.rs` scopes it. `build.sh` writes that commit to `new/revision`, beside the binary, and the contract reads it there, so the contract runs no Git itself.

Each scenario uses a private
short runtime directory beneath `/tmp`, subprocess-local environment pollution,
command/read deadlines and daemon cleanup on assertion failure. It never connects
to the user's cleat daemon. Child values are captured by an executable first-exec `SHELL` probe before
login-shell startup can rewrite them; embedded newlines, empty values and shell syntax survive.

The fake's old mode deliberately preserves an independently contaminated daemon's
ambient values; the new binary must exclude them. Both must preserve on-demand
controlled startup, vessel values, last explicit overrides, and refuse managed
coordinates. Removing the managed-key filter in `session_environment` is the
#2826 negative control: the real launch must fail with cleat's refusal.

The real probe requires `/usr/bin/python3`; the suite checks it before launching.
Each scenario is a separate test result. Successful real scenarios assert
the private PID-file layout and verify that fixture cleanup stops the daemon.
The build uses its own Cargo target directory and retains the effective prepared
Ghostty toolchain file before restoring the original.

The operator-owned workflow should restore the entire binary output directory
using the key printed by `ci/cleat-environment/cache-key.sh`, and skip clone/build
only on an exact hit. In flotilla's own repository the key includes the source revision
(which pins its Rust, Zig and Ghostty), preparation scripts, and the Flotilla toolchain. In
the tree it includes cleat's git tree hash (its sources and its Zig and Ghostty pins), the
commit its build identity reports, the tree's Rust pin and the preparation scripts.
Keep the provenance beside the binaries in the cache and upload it on hits too.

Keep the provisioned contract in its separate Linux job: enabling its feature in
the ordinary workspace test run would require the real binary on every Test
runner and would make missing provisioned tools fail unrelated tests. Restore a
workspace-inclusive `cleat-environment` Rust cache to reuse its feature-specific
core test binary and dependencies; save that Rust cache only from `main`. Sharing
the ordinary Test job's dependency cache alone does not reuse the feature-specific
core test executable. Measure the warm job separately from the cold source builds.
