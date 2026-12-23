# CI inputs

Lists that the workflows in `.github/workflows` read, kept here so
that adding a diagnostic needs no workflow edit.

| File | What it is |
| --- | --- |
| `ui-diagnostics.toml` | The UI diagnostics each OS runs, in order. |
| `run-ui-diagnostics.py` | Runs the Linux or macOS list; prints the Windows names. |
| `check-ui-diagnostics-migration.py` | One-off check that the list matches the workflow lines it replaced (#236). |
| `test_run_ui_diagnostics.py` | Tests for the above (`//wheelhouse:ui-diagnostics-list`). |

The scripts use only the Python standard library and need Python 3.11 or
later, for `tomllib`. Cleat, Jackstay and Binnacle are directories of this
tree, and Buck builds the ones beside `wheelhouse/`, so no revision needs
bumping to move one.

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
prefix = "table"         # --user:"$task_dir/table/user" --project:"$task_dir/table/project"
os = ["linux", "macos", "windows"]
```

The app saves its Dashboard beside its `--user` file, so entries with different
prefixes start from nothing, and entries with one prefix from what the last of
them left (`tab_edge` checks a relaunch so).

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

Windows runs `buck2 test //wheelhouse:`: the checks against the built app
(generated sources, the UI diagnostics, ConPTY packaging, ingress, Jackstay
and the other harnesses) are Buck tests in `native_checks.bzl`, against
`//wheelhouse:wheelhouse-windows`, and the Python unit tests that run on
Windows are `checks.bzl`'s, compatible with Linux and Windows.

