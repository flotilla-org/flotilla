#!/usr/bin/env bash
# Kernel-boundary test in disposable namespaces. No host network rules change.
set -euo pipefail
cd "$(dirname "$0")/.."
command -v nft >/dev/null
command -v ip >/dev/null
executable=$(RUSTC_WORKSPACE_WRAPPER= cargo test -p drydock-agent --lib --no-run --message-format=json |
    python3 -c 'import json,sys; print(next(x["executable"] for line in sys.stdin if (x := json.loads(line)).get("executable") and x["target"]["name"] == "drydock_agent"))')
# Private mount prevents the test CA and nft entrypoint from touching tools.
sudo unshare --net --mount --fork bash -euc '
    mount --make-rprivate /
    mount -t tmpfs tmpfs /opt
    mkdir -p /opt/drydock/bin
    ln -s "$(command -v nft)" /opt/drydock/bin/nft
    ip link set lo up
    # A container-like interface, so traffic has a non-loopback source.
    ip link add vessel0 type dummy
    ip addr add 10.0.0.2/24 dev vessel0
    ip link set vessel0 up
    ip route add default dev vessel0
    export DRYDOCK_EGRESS_NETNS=1
    timeout 60 "$1" egress::tests::kernel_redirect egress::tests::a_connected_dns_query_through_the_redirect_is_answered \
        egress::tests::loopback_is_reached_directly_and_outside_is_captured \
        --exact --ignored --nocapture --test-threads=1
' bash "$executable"
