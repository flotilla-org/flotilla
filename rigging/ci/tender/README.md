# Cleat through Tender over real SSH

The proof of [flotilla-org/flotilla#2562](https://github.com/flotilla-org/flotilla/issues/2562)
is the Buck test `//rigging:tender--ssh-cleat-proof-test-ssh_cleat`: Tender's
`ssh_cleat` test built with its `ssh-cleat-proof` feature, on Linux only
(`VARIANTS` in `buck2/gen_first_party.py`). It drives the tree's own Cleat,
`//cleat:cleat-bin-cleat` built with Ghostty VT, which Buck builds as a
dependency of the test and names in `TENDER_TEST_CLEAT`. `buck2.yml`'s Test job
runs it on a pull request or push whose change can reach Tender or Cleat
(`buck2/affected_tests.py`), with OpenSSH installed and the system sshd
stopped (#5004).

Normal tests run the local Unix socket adapter contracts and one real-sshd
Forward smoke test, which needs OpenSSH client and server as `rigging-ssh`'s
contract suite does. Missing tools fail the test rather than silently skipping
coverage.

To reproduce with OpenSSH client and server:

```sh
# Use the default TMPDIR; do not point it at a long checkout-local directory.
unset TMPDIR
buck2 test //rigging:tender-test-ssh_adapter -- --test-arg forward_carries_contract_and_reclaims_after_route_replacement
buck2 test //rigging:tender--ssh-cleat-proof-test-ssh_cleat
```

A Cleat provisioned by hand (`TENDER_TEST_CLEAT` under Cargo, with
`--features ssh-cleat-proof`) must be built with Ghostty VT; a `provenance.txt`
beside it naming `cleat_revision=` must match the revision the binary reports.

`TENDER_TEST_SSHD` optionally selects an absolute path to sshd. Nothing uses
production hosts or keys: the fixture binds loopback only, creates ephemeral
host/client keys and connects through a `rigging_ssh::Target::Pinned`, which
pins the host key and disables ambient SSH configuration and agent identities.
Private directories use the default temp location.

Two `tender serve` daemons stand in for two machines. The far one publishes
cleat's independently owned daemon socket from its `config.toml`. The near one
pairs with it with `tender trust pair` over the loopback sshd, through an
`ssh` wrapper on its PATH that plays the operator's ssh_config, and keeps an
eager Binding at the computed path used by `cleat packets --socket` and
`cleat attach --socket`. The packet
client must find the session in its directory and receive an initial render;
an absent session must be refused. The attach client runs inside a separate
private cleat daemon, providing a real PTY and Ghostty screen capture. No cleat
framing or packet codec is implemented here. Client HOME/runtime/state directories start empty
and must remain empty.

A fixture service disables echo, responds to input, and appends each received
line to a log. The test checks render after input, then loses only SSH: the
wrapper refuses new connections and the near daemon's SSH session is ended. It
observes the Binding's `RouteUnavailable` and refusal by a fresh cleat client,
and captures the still-living service directly. Restoring SSH lets the daemon
open a fresh forward, and fresh clients
discover and render the same session, then deliver new input. The exact service
log proves neither previous input nor reconnect input was replayed. Test
subprocess deadlines, child guards and private-daemon teardown bound failures
and clean up processes.

## Tender on Windows

`buck2.yml`'s `rust-windows` job runs `windows.ps1` on a disposable Windows
runner when the change can reach rigging, then runs the Local Endpoint tests of
`rigging-stream`, `rigging-http-serve`, `rigging-paths` and `tender-types`, and
Tender's library, daemon and Binding tests, under Buck
(`buck2/platform_tests.py`). The script installs and starts OpenSSH for
Windows' sshd if the runner lacks it, authorizes a fresh key for this
administrator account, makes Git Bash sshd's shell, writes an ssh_config alias,
`tender-peer`, for `localhost`, and names it to the tests in
`TENDER_TEST_SSH=tender-peer`, with OpenSSH for Windows' `ssh` first on PATH.
The pairing test pairs two daemons over the alias, which runs the far `tender`
through sshd. No link is held over it: OpenSSH for Windows' sshd cannot carry a
stream-local channel to a named pipe, since it checks the connection as if it
were a socket. When a test fails, the job prints the tail of sshd's log. The
script rewrites sshd's configuration and this account's ssh_config, so never
run it on a machine you keep.
