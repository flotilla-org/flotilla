# CI inputs

Lists that the workflows in `.github/workflows` read, kept here so
that adding a diagnostic needs no workflow edit.

| File | What it is |
| --- | --- |
| `pins.toml` | Leftover Cleat and Jackstay commits; CI builds the tree's own (see Pins). |
| `pins.py` | Reads `pins.toml`; `python ci/pins.py github-env >> "$GITHUB_ENV"` exports each pin. |
| `ui-diagnostics.toml` | The UI diagnostics each OS runs, in order. |
| `run-ui-diagnostics.py` | Runs the Linux or macOS list; prints the Windows names. |
| `check-ui-diagnostics-migration.py` | One-off check that the list matches the workflow lines it replaced (#236). |
| `windows-checks.toml` | The checks the Windows jobs in `build.yml` run, in order. |
| `run-windows-checks.py` | Runs them, keeping going after a failure; `native\check_windows.bat` calls it. |
| `test_pins.py`, `test_run_ui_diagnostics.py`, `test_run_windows_checks.py` | Tests for the above (`python3 ci/test_pins.py`). |

The scripts use only the Python standard library and need Python 3.11 or
later, for `tomllib`.

## Pins

Cleat, Jackstay and Binnacle are directories of this tree, and the build jobs build
the `../cleat` and `../jackstay` beside `wheelhouse/`, so no revision needs bumping to
move one: change the sibling directory in the same PR. `pins.toml` still names a Cleat
and a Jackstay commit, and `pins.py` still exports them to `$GITHUB_ENV` as `CLEAT_REV`
and `JACKSTAY_REV`, but no step of `wheelhouse-build.yml` reads those variables, so they
do not select what is built. Cargo takes `binnacle-core`, `binnacle-ffi` and
`binnacle-memory` (with the `binnacle-described*`, `binnacle-format` and
`binnacle-testkit` crates) from `binnacle/` as path dependencies. Tool versions (Zig,
Python, Node) are in the workflows.

## UI diagnostics

`ui-diagnostics.toml` lists every UI diagnostic, once, with the OSes it runs
on. CI runs them with:

```sh
python3 ci/run-ui-diagnostics.py --os linux    # "Linux UI diagnostics"
python3 ci/run-ui-diagnostics.py --os macos    # "macOS UI diagnostics"
```

and `native\run_tests.bat` takes its default list from
`python ci/run-ui-diagnostics.py --os windows --names`. The runner makes one
temporary directory, runs each entry for the OS in file order (on Linux under
`timeout 120s xvfb-run -a`), and stops at the first failure. Add `--dry-run` to
print the commands instead, with the directory as `$task_dir`. Run it from the
repository root after building `./build/wheelhouse`, or name another build
with `--binary` (`$binary` in a command or an env value). Buck's
`//wheelhouse:ui-diagnostics` test runs it against Buck's app.

To add a diagnostic, add an entry where it should run in the order:

```toml
[[diagnostic]]
flag = "table"           # ./build/wheelhouse --table_diagnostics
prefix = "table"         # --user:"$task_dir/table-user" --project:"$task_dir/table-project"
os = ["linux", "macos", "windows"]
```

Optional keys: `args` (after the flag), `pre_args` (before it) and `env`,
variables for that run only; all three may use `$task_dir`. Windows ignores
them. An entry can run a
`command` instead of the app, such as a check that reads what an earlier entry
wrote. See the header of `ui-diagnostics.toml`.

Choosing OSes: run it everywhere unless it needs something a job lacks. The
Linux job builds Cleat without Ghostty's VT engine, so anything that runs real
terminal sessions is macOS and Windows only; the file says so beside those
entries. On Windows only the name is used: `tools/run-windows-diagnostics.ps1`
makes the directories and runs each diagnostic with its own timeout. The flag
must be one `native/src/uishell/uishell_main.c` accepts;
`ci/test_run_ui_diagnostics.py` checks that.

Diagnostics that run without `--user`/`--project` and outside the display
steps (Jackstay viewport geometry, terminal clipboard effects on Linux and
macOS) are their own Buck tests in `native_checks.bzl`.

## Windows checks

`windows-checks.toml` lists what the Windows jobs run, once, and both CI and
local runs read it, so the two cannot drift apart:

```bat
native\check_windows                                 :: everything, locally
python ci/run-windows-checks.py --group unit         :: the daily-driver job's Windows leg
call native\check_windows.bat --group native         :: the native job's Windows leg
```

The "native" group builds with `native\build.bat wheelhouse`, then runs the
Jackstay check, which Buck can't build for Windows yet. The other checks
against the built app (generated sources, the UI diagnostics, ConPTY
packaging, ingress and the other harnesses) are Buck tests in
`native_checks.bzl`, run against `//wheelhouse:wheelhouse-windows`. The "unit"
group runs the Python unit checks, which need no build. The runner keeps
going after a failure, skips a check whose `needs` failed, prints a summary
and exits 1 if anything failed. In GitHub Actions it folds each check's
output into a log group and annotates failures. `--skip`, `--only` and
`--list` choose and print checks.

To add a Windows check, add an entry where it should run:

```toml
[[check]]
name = "table-startup"
group = "native"
run = ["python", "tools/test-table-startup.py"]
env = { WHEELHOUSE_TEST_BINARY = "build/wheelhouse" }
needs = ["build"]
```

See the header of `windows-checks.toml` for the keys. `test_run_windows_checks.py`
checks that each group runs once on Windows, from a `build.yml` step or a
Windows-only Buck target (the unit group: `//wheelhouse:windows-unit` in
`checks.bzl`), and that no other `build.yml` step runs a listed script there.
