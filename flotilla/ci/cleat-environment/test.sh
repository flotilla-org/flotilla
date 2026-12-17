#!/usr/bin/env bash
# Run the same provisioned checks locally and from the operator-owned workflow.
set -euo pipefail
: "${FLOTILLA_TEST_CLEAT_NEW:?select the cleat binary built by ci/cleat-environment/build.sh}"
unset TMPDIR
ci/toolchain/assert.sh
cargo clippy -p flotilla-terminal --all-targets --locked --features cleat-environment-contract -- -D warnings
cargo test -p flotilla-terminal --locked --lib --features cleat-environment-contract launch_environment_contract -- --nocapture
cargo test -p flotilla-cli --locked --lib real_cleat_handover -- --ignored --nocapture
