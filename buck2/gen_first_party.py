#!/usr/bin/env python3
"""Write one BUCK file per project for its first-party Rust crates (#4884).

Run through buck2/regenerate.sh, which supplies the inputs. Reads `cargo
metadata` and writes, for every workspace member, for x86_64-unknown-linux-gnu:

- a `rust_library` (or proc macro) for its library target, named after the
  package;
- a `rust_binary` per binary target, `<package>-bin-<bin>`;
- a `rust_test` per test Cargo runs: `<package>-unittest` for the library's
  unit tests, `<package>-bin-<bin>-unittest` for a binary's, and
  `<package>-test-<name>` per integration test;
- for a build script, a `rust_binary` of it and a `buildscript_run` of it,
  whose rustc flags and OUT_DIR feed every target of the package.

One package per project (flotilla/BUCK, cleat/BUCK, ...) rather than per crate,
because crates `include_str!` files elsewhere in their project (docs/,
stdlib/, ci/), and Buck sources must sit in the package.

Build scripts are hermetic: each runs in a directory holding only its
declared inputs (its crate's files, plus BUILDSCRIPT_INPUTS below), laid out
as in the tree, so `../../stdlib` from a crate resolves as it does under
Cargo. Build scripts that read Git or call Cargo take those values from Buck
instead (BUILDSCRIPT_ENV), as FLOTILLA_TREE_COMMIT does for Docker builds.

Usage: gen_first_party.py meta.json renames.json meta-all-features.json
"""
import collections
import glob as globmod
import json
import os
import re
import subprocess
import sys
import tomllib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# The tree's `[env]` from .cargo/config.toml. Cargo sets it for build scripts
# and for the processes `cargo test` runs; tests get it here through run_env.
# LIBSQLITE3_FLAGS is read by libsqlite3-sys's build script, which Buck
# replaces with a fixup: check the fixup carries the same flags.
CARGO_ENV = tomllib.load(open(os.path.join(ROOT, ".cargo", "config.toml"), "rb")).get("env", {})
SQLITE_FIXUP = os.path.join(ROOT, "third-party", "fixups", "libsqlite3-sys", "fixups.toml")
for flag in CARGO_ENV.get("LIBSQLITE3_FLAGS", "").split():
    flag = flag if flag.startswith(("-D", "-U")) else "-D" + flag
    if '"%s"' % flag not in open(SQLITE_FIXUP).read():
        sys.exit("%s: LIBSQLITE3_FLAGS in .cargo/config.toml has %s; add it to the fixup's preprocessor_flags" % (SQLITE_FIXUP, flag))
# cleat/targets.bzl's ConPTY archive is the pin cleat/tools/conpty.toml makes.
CONPTY_PIN = tomllib.load(open(os.path.join(ROOT, "cleat", "tools", "conpty.toml"), "rb"))["conpty"]
_conpty_targets = open(os.path.join(ROOT, "cleat", "targets.bzl")).read()
for _key, _name in (("package", "CONPTY_PACKAGE"), ("version", "CONPTY_VERSION"), ("sha256", "CONPTY_SHA256")):
    if f'{_name} = "{CONPTY_PIN[_key]}"' not in _conpty_targets:
        sys.exit(f"cleat/targets.bzl: {_name} must be cleat/tools/conpty.toml's {_key}, {CONPTY_PIN[_key]}")
TEST_ENV = {name: value for name, value in CARGO_ENV.items() if isinstance(value, str) and name != "LIBSQLITE3_FLAGS"}
meta = json.load(open(sys.argv[1]))
renames = json.load(open(sys.argv[2]))
meta_all = json.load(open(sys.argv[3]))
everything = meta_all["packages"]
pk = {p["id"]: p for p in meta["packages"]}
for extra_pkg in everything:
    pk.setdefault(extra_pkg["id"], extra_pkg)
ws = set(meta["workspace_members"])
res = {n["id"]: n for n in meta["resolve"]["nodes"]}

# --- per-crate configuration ---------------------------------------------------

# Features beyond the default resolution, as the release builds pass them.
EXTRA_FEATURES = {"cleat": ["ghostty-vt"]}
# Native libraries a crate links that Buck builds.
EXTRA_DEPS = {"cleat": ["//cleat/ghostty:ghostty-vt"]}
# Crates whose build script's link directives Buck replaces with EXTRA_DEPS.
BUILDSCRIPT_LINKS_BY_BUCK = {"cleat"}

# Files a build script reads beyond its own crate, tree-relative. Each is a
# declared input of that script's run, so editing it reruns the script.
BUILDSCRIPT_INPUTS = {
    "cleat": ["cleat/tools/conpty.toml", "cleat/tools/conpty-LICENSE.txt"],
    "flotilla-resources": ["Cargo.lock", "flotilla/stdlib/image-layers/**"],
    "wheelhouse-arrangement-oracle": ["wheelhouse/native/src/**", "wheelhouse/crates/wheelhouse-ffi/include/**"],
    "wheelhouse-glyph-cache": ["wheelhouse/native/src/**"],
}

# Files a crate's tests read at run time through paths the generator cannot
# see (computed rather than literal), project-relative.
TEST_INPUTS = {
    "drydock-host": ["tools/**"],  # `python3 -m unittest discover -s tools`
    "flotilla-fake-forge": ["crates/flotilla-forgejo-providers/src/fixtures/**"],
    "xtask": ["apps/macos/bundle/**"],
}

# Examples a crate's tests run. Cargo builds every example for `cargo test`;
# Buck builds these as `<package>-example-<name>` binaries.
EXAMPLES = {"binnacle-integration-tests": ["binnacle-tables"]}

# What a crate's tests run or read that Cargo would find by running Cargo or
# through its target/ layout: another package's binary, an example, a static
# library, the workspace's dependency graph. Each is a dependency of the
# crate's tests, its path in the named variable when they run; under Cargo
# the variable is unset and the test falls back to Cargo's way.
WORKSPACE_GRAPH = {"FLOTILLA_WORKSPACE_GRAPH": "$(location //buck2:workspace-graph.json)"}
DRYDOCK_AGENT = {"DRYDOCK_TEST_AGENT_BIN": "$(location //drydock:drydock-agent-bin-drydock-agent)"}
TEST_RUN_ENV = {
    "binnacle-cli": WORKSPACE_GRAPH,
    "binnacle-described-http": WORKSPACE_GRAPH,
    "binnacle-ffi": {"BINNACLE_FFI_STATICLIB": "$(location :binnacle-ffi[staticlib])"},
    "binnacle-integration-tests": {"BINNACLE_TABLES_EXAMPLE": "$(location :binnacle-integration-tests-example-binnacle-tables)"},
    "drydock": DRYDOCK_AGENT | {"DRYDOCK_TEST_HOST_BIN": "$(location :drydock-host-bin-drydock-host)"},
    "drydock-host": DRYDOCK_AGENT,
    "flotilla": WORKSPACE_GRAPH,
    "flotilla-daemon": {
        "FEARNOUGHT_TEST_BIN": "$(location //fearnought:fearnought-bin-fearnought)",
        "FEARNOUGHT_TEST_FEEDER_BIN": "$(location //fearnought:fearnought-bin-fearnought-test-feeder)",
        "FEARNOUGHT_TEST_FEEDERS": "$(location //fearnought:feeders)/feeders",
        "DRYDOCKD_TEST_BIN": "$(location //drydock:drydock-bin-drydockd)",
        "DRYDOCK_TEST_HOST_BIN": "$(location //drydock:drydock-host-bin-drydock-host)",
    },
    "flotilla-forge-github": {"RIGGING_PROCESS_SOURCE": "$(location //rigging:rigging-process-source)/crates/rigging-process/src/lib.rs"},
    "flotilla-schema": {"FLOTILLA_SCHEMA_UI_DIAGNOSTICS": "$(location :flotilla-schema-compile-fail)"},
    "xtask": WORKSPACE_GRAPH,
}
# Files of a project that another project's tests read, as a filegroup.
EXPORTED_FILES = {
    "fearnought": {"feeders": ["feeders/**"]},
    "rigging": {"rigging-process-source": ["crates/rigging-process/src/lib.rs"]},
}
# Programs a crate's tests expect to fail to compile, with rustc's diagnostics
# in a directory of `<case>.txt` (buck2/defs.bzl): trybuild's cases under Cargo.
COMPILE_FAIL = {"flotilla-schema": "tests/ui"}

# What a build script reads from Git or Cargo under Cargo comes from Buck:
# the tree commit is stamped with `-c flotilla.tree_commit=<sha>` (an unstamped
# build names the all-zero commit), and the binaries' build id is a digest of
# the sources they compile (`:flotilla-build-id`).
TREE_COMMIT = 'read_config("flotilla", "tree_commit", "") or "0000000000000000000000000000000000000000"'
BUILD_ID_ENV = {
    "FLOTILLA_BUILD_ID_FILE": '"$(location :flotilla-build-id)"',
}
BUILDSCRIPT_ENV = {
    "cleat": {
        "CLEAT_GHOSTTY_PREFIX": '"$(location //cleat/ghostty:ghostty-vt-install)"',
        "CLEAT_STAMP_GIT_SHA": TREE_COMMIT,
        "CLEAT_STAMP_GIT_DIRTY": '"unknown"',
    },
    "flotilla": BUILD_ID_ENV,
    "flotilla-tui": BUILD_ID_ENV,
    "flotilla-table": BUILD_ID_ENV,
    "flotilla-mcp": BUILD_ID_ENV,
    "flotilla-resources": {"FLOTILLA_TREE_COMMIT": TREE_COMMIT},
}
# The binaries that share one build id (flotilla/crates/build_identity.rs).
BUILD_ID_BINARIES = ["flotilla", "flotilla-tui", "flotilla-table", "flotilla-mcp"]

# Sources of a crate whose directory is its project's root (flotilla), which
# would otherwise take the whole project.
ROOT_CRATE_SRCS = ["src/**", "assets/**", "build.rs", "Cargo.toml"]

# The platforms the generated targets select between: each OS's dependencies
# come from its own cfg(...) evaluation. Linux is the DEFAULT branch.
PLATFORMS = {
    "linux": ("x86_64-unknown-linux-gnu", "DEFAULT"),
    "macos": ("aarch64-apple-darwin", "prelude//os:macos"),
    "windows": ("x86_64-pc-windows-msvc", "prelude//os:windows"),
}

# --- cfg evaluation for each platform --------------------------------------------
CFG = {}
for _plat, (_triple, _) in PLATFORMS.items():
    CFG[_plat] = {line.replace('"', "") for line in subprocess.run(
        ["rustc", "--print", "cfg", "--target", _triple], capture_output=True, text=True, check=True).stdout.splitlines()}



# --- features for each platform ----------------------------------------------------
# `cargo metadata` unifies features across every target, even with
# --filter-platform: jackstay would get backend-linux on Windows, from
# portholed's `[target.'cfg(target_os = "linux")'.dependencies]` (#4993).
# `cargo tree --target` resolves them as Cargo builds for that target. A
# package used as both a normal and a build dependency is listed once for each;
# it gets the union.
def tree_features(triple):
    by_package = collections.defaultdict(set)
    lines = subprocess.run(
        ["cargo", "tree", "--locked", "--workspace", "--target", triple, "--edges", "normal,build,dev",
         "--prefix", "none", "--format", "{p}|{f}"],
        cwd=ROOT, capture_output=True, text=True, check=True).stdout.splitlines()
    for line in lines:
        package, _, features = line.removesuffix(" (*)").partition("|")
        by_package[package.replace(" (proc-macro)", "")].update(f for f in features.split(",") if f)
    return by_package


TREE_FEATURES = {plat: tree_features(triple) for plat, (triple, _) in PLATFORMS.items()}


def platform_features(p):
    """{plat: sorted features} for a workspace member."""
    key = f"{p['name']} v{p['version']} ({os.path.dirname(p['manifest_path'])})"
    for plat, features in TREE_FEATURES.items():
        if key not in features:
            sys.exit(f"gen_first_party: `cargo tree --target {PLATFORMS[plat][0]}` does not list {key}")
    return {plat: sorted(features[key] | set(EXTRA_FEATURES.get(p["name"], []))) for plat, features in TREE_FEATURES.items()}

def cfg_true(expr, plat="linux"):
    if expr is None:
        return True
    if not expr.startswith("cfg("):
        return expr == PLATFORMS[plat][0]
    cfg = CFG[plat]
    toks = re.findall(r'[A-Za-z_][A-Za-z0-9_]*|"[^"]*"|[(),=]', expr[4:-1])
    pos = 0

    def parse():
        nonlocal pos
        t = toks[pos]
        pos += 1
        if t in ("all", "any", "not") and pos < len(toks) and toks[pos] == "(":
            pos += 1
            vals = []
            while toks[pos] != ")":
                vals.append(parse())
                if toks[pos] == ",":
                    pos += 1
            pos += 1
            return all(vals) if t == "all" else any(vals) if t == "any" else not vals[0]
        if pos < len(toks) and toks[pos] == "=":
            pos += 1
            v = toks[pos].strip('"')
            pos += 1
            return f"{t}={v}" in cfg
        return t in cfg

    return parse()


# --- layout ----------------------------------------------------------------------
def rel(path):
    return os.path.relpath(path, ROOT)


def project_of(p):
    return rel(os.path.dirname(p["manifest_path"])).split(os.sep)[0]


def label(pid):
    p = pk[pid]
    if pid in ws:
        return f"//{project_of(p)}:{p['name']}"
    return f"//third-party:{renames[p['name'] + ' ' + p['version']]}"


# flotilla-resources also needs the project directory of each package a stdlib
# layer names in a `{source-…:<package>}` token, which Cargo would tell it.
_tokens = set()
for _dir, _, _files in os.walk(os.path.join(ROOT, "flotilla/stdlib/image-layers")):
    for _f in _files:
        try:
            _tokens.update(re.findall(r"\{source-[a-z]+:([A-Za-z0-9_-]+)\}", open(os.path.join(_dir, _f), encoding="utf-8").read()))
        except UnicodeDecodeError:
            pass
_dirs = {pk[i]["name"]: project_of(pk[i]) + "/" for i in ws}
BUILDSCRIPT_ENV["flotilla-resources"]["FLOTILLA_TREE_DIRECTORIES"] = json.dumps(
    ",".join(f"{t}={_dirs[t]}" for t in sorted(_tokens) if t in _dirs))


def lib_target(p):
    for t in p["targets"]:
        if any(k in t["kind"] for k in ("lib", "rlib", "cdylib", "staticlib", "proc-macro", "dylib")):
            return t
    return None


MEMBER_DIRS = sorted(os.path.dirname(pk[i]["manifest_path"]) for i in ws)
# Literal paths a source names: include!/include_str!/include_bytes! and
# #[path] relative to the file, `concat!(env!("CARGO_MANIFEST_DIR"), "/...")`
# and any other "../..." literal relative to the crate (a test reading a
# fixture beside its crate).
FILE_RELATIVE_RE = re.compile(r'(?:include(?:_str|_bytes)?!\s*\(\s*"([^"]+)"|#\[path\s*=\s*"([^"]+)"\])')
CRATE_RELATIVE_RE = re.compile(r'"/?(\.\./[^"\s{}]*)"')


def outside_paths(crate_dir, proj_dir, owned, skip=()):
    """Package-relative paths a crate's sources name outside what `owned` covers.

    Follows modules pulled in from elsewhere by #[path] or include!: their
    "../..." literals are relative to this crate, whose CARGO_MANIFEST_DIR
    they see. `skip` names subdirectories of the crate not to scan (tests/
    for the library's own sources).
    """
    found = set()
    todo = []
    for dirpath, dirnames, filenames in os.walk(crate_dir):
        dirnames[:] = [d for d in dirnames if d not in ("target", "node_modules") and os.path.join(dirpath, d) not in MEMBER_DIRS
                       and os.path.relpath(os.path.join(dirpath, d), crate_dir) not in skip]
        todo += [os.path.join(dirpath, f) for f in filenames if f.endswith(".rs")]
    seen = set()
    while todo:
        src = todo.pop()
        if src in seen:
            continue
        seen.add(src)
        try:
            text = open(src, encoding="utf-8").read()
        except (UnicodeDecodeError, OSError):
            continue
        dirpath = os.path.dirname(src)
        candidates = [os.path.join(dirpath, m.group(1) or m.group(2)) for m in FILE_RELATIVE_RE.finditer(text)]
        candidates += [os.path.join(crate_dir, m.group(1)) for m in CRATE_RELATIVE_RE.finditer(text)]
        for target in candidates:
            target = os.path.normpath(target)
            if not target.startswith(proj_dir + os.sep) or not os.path.exists(target) or owned(target):
                continue
            if (crate_dir + os.sep).startswith(target + os.sep):
                # A bare "../" names a directory holding this crate (and
                # its neighbours), not an input.
                continue
            if target.endswith(".rs"):
                # A module pulled in by #[path] brings its own submodules:
                # those of `x.rs` live under `x/`, those of `mod.rs` (or a
                # crate root, `lib.rs`/`main.rs`) beside it.
                todo.append(target)
                stem = os.path.dirname(target) if os.path.basename(target) in ("mod.rs", "lib.rs", "main.rs") else target[:-3]
                if os.path.isdir(stem) and not (crate_dir + os.sep).startswith(stem + os.sep):
                    found.add(os.path.relpath(stem, proj_dir))
                    for dirpath, _, filenames in os.walk(stem):
                        todo += [os.path.join(dirpath, f) for f in filenames if f.endswith(".rs")]
            found.add(os.path.relpath(target, proj_dir))
    out = []
    for path in sorted(found):
        out.append(path + "/**" if os.path.isdir(os.path.join(proj_dir, path)) else path)
    return out


def q(s):
    return json.dumps(s)


def fmt_list(items, indent="    "):
    if not items:
        return "[]"
    return "[\n" + "".join(f"{indent}    {q(i)},\n" for i in items) + f"{indent}]"


def fmt_dict(d, indent="    ", raw=False):
    if not d:
        return "{}"
    return "{\n" + "".join(f"{indent}    {q(k)}: {v if raw else q(v)},\n" for k, v in sorted(d.items())) + f"{indent}}}"


def _select(by_plat, fmt):
    branches = {PLATFORMS[plat][1]: fmt(v, "        ") for plat, v in by_plat.items() if plat != "linux"}
    branches["DEFAULT"] = fmt(by_plat["linux"], "        ")
    return "select({\n" + "".join(f"        {q(k)}: {v},\n" for k, v in branches.items()) + "    })"


def fmt_sel_list(by_plat):
    """A list attribute whose items may differ per platform: the items every
    platform shares, plus a select of each platform's own."""
    common = [i for i in by_plat["linux"] if all(i in v for v in by_plat.values())]
    rest = {plat: [i for i in v if i not in common] for plat, v in by_plat.items()}
    if not any(rest.values()):
        return fmt_list(common)
    return (fmt_list(common) + " + " if common else "") + _select(rest, fmt_list)


def fmt_sel_dict(by_plat):
    """A dict attribute that may differ per platform: a select of the whole dict."""
    values = list(by_plat.values())
    if all(v == values[0] for v in values):
        return fmt_dict(values[0])
    return _select(by_plat, fmt_dict)


def glob_expr(includes, excludes):
    if not includes:
        return "[]"
    return f"glob({json.dumps(includes)}" + (f", exclude = {json.dumps(excludes)}" if excludes else "") + ")"


# --- generation ------------------------------------------------------------------
out = collections.defaultdict(list)
summary = collections.Counter()
for pid in sorted(ws, key=lambda i: pk[i]["name"]):
    p = pk[pid]
    name = p["name"]
    proj = project_of(p)
    proj_dir = os.path.join(ROOT, proj)
    crate_dir = os.path.dirname(p["manifest_path"])
    cdir = os.path.relpath(crate_dir, proj_dir)
    prefix = "" if cdir == "." else cdir + "/"
    node = res[pid]
    features_by_plat = platform_features(p)
    features = fmt_sel_list(features_by_plat)
    # Every platform's, for the targets whose required features some platform has.
    all_features = sorted(set().union(*features_by_plat.values()))

    # Each platform's dependencies, by kind: {plat: {kind: {pkg id: extern name}}}.
    kinds = {}
    for plat in PLATFORMS:
        normal, build, dev = {}, {}, {}
        for d in node["deps"]:
            for k in d["dep_kinds"]:
                if not cfg_true(k["target"], plat):
                    continue
                {"normal": normal, "build": build, "dev": dev}[k["kind"] or "normal"][d["pkg"]] = d["name"]
        for extra in EXTRA_FEATURES.get(name, []):
            # Optional deps a feature enables that the default resolution left out.
            for dep in p["dependencies"]:
                if dep["optional"] and f"dep:{dep['name']}" in p["features"].get(extra, []):
                    want = dep["req"].lstrip("^=~ ")
                    for c in everything:
                        if c["name"] == dep["name"] and c["id"] not in ws and c["version"].startswith(want):
                            normal[c["id"]] = dep["name"].replace("-", "_")
        kinds[plat] = {"normal": normal, "build": build, "dev": dev}

    def dep_attrs(deps):
        plain, named = [], {}
        for dpid, extern in sorted(deps.items(), key=lambda kv: label(kv[0])):
            lt = lib_target(pk[dpid])
            natural = (lt["name"] if lt else pk[dpid]["name"]).replace("-", "_")
            if extern != natural:
                named[extern] = label(dpid)
            else:
                plain.append(label(dpid))
        return plain, named

    nested = [os.path.relpath(d, proj_dir) + "/**" for d in MEMBER_DIRS if d.startswith(crate_dir + os.sep)]
    junk = [f"{prefix}target/**", f"{prefix}**/node_modules/**"]
    if prefix == "":
        lib_in = list(ROOT_CRATE_SRCS)
        test_in = lib_in + ["tests/**"]
        owned_lib = lambda t: any(t.startswith(os.path.join(crate_dir, s.rstrip("*").rstrip("/"))) for s in ROOT_CRATE_SRCS)
    else:
        lib_in = [f"{prefix}**"]
        test_in = lib_in
        owned_lib = lambda t: t.startswith(crate_dir + os.sep) and not any(t.startswith(d + os.sep) for d in MEMBER_DIRS if d != crate_dir)
    lib_ex = junk + nested + ([f"{prefix}tests/**", f"{prefix}benches/**"] if prefix else [])
    test_ex = junk + nested
    owned_test = lambda t: owned_lib(t) or t.startswith(os.path.join(crate_dir, "tests") + os.sep)
    lib_srcs = glob_expr(lib_in + outside_paths(crate_dir, proj_dir, owned_lib, skip=("tests", "benches")), lib_ex)
    test_srcs = glob_expr(test_in + outside_paths(crate_dir, proj_dir, owned_test) + TEST_INPUTS.get(name, []), test_ex)

    env = {
        "CARGO_MANIFEST_DIR": cdir,
        "CARGO_PKG_NAME": name,
        "CARGO_PKG_VERSION": p["version"],
        "CARGO_PKG_AUTHORS": ":".join(p.get("authors") or []),
        "CARGO_PKG_DESCRIPTION": p.get("description") or "",
        "CARGO_PKG_REPOSITORY": p.get("repository") or "",
        "CARGO_PKG_HOMEPAGE": p.get("homepage") or "",
        "CARGO_PKG_LICENSE": p.get("license") or "",
        "CARGO_PKG_RUST_VERSION": p.get("rust_version") or "",
    }
    version = p["version"].split("+")[0]
    core, _, pre = version.partition("-")
    for i, part in enumerate(["MAJOR", "MINOR", "PATCH"]):
        env[f"CARGO_PKG_VERSION_{part}"] = core.split(".")[i]
    env["CARGO_PKG_VERSION_PRE"] = pre

    rules = out[proj]
    bs = next((t for t in p["targets"] if "custom-build" in t["kind"]), None)
    rustc_flags = []
    if bs:
        summary["build scripts"] += 1
        bplain = {plat: dep_attrs(k["build"])[0] for plat, k in kinds.items()}
        bnamed = {plat: dep_attrs(k["build"])[1] for plat, k in kinds.items()}
        inputs = BUILDSCRIPT_INPUTS.get(name, [])
        tree_prefix = rel(crate_dir) + "/"
        local_inputs = [i for i in inputs if i.startswith(proj + "/")]
        manifest = f"{{{q(tree_prefix)} + f.removeprefix({q(prefix)}): f for f in {glob_expr(lib_in, lib_ex)}}}"
        if local_inputs:
            manifest += f' | {{{q(proj + "/")} + f: f for f in glob({json.dumps([i[len(proj) + 1:] for i in local_inputs])})}}'
        for i in inputs:
            if not i.startswith(proj + "/"):
                manifest += f' | {{{q(i)}: "//:{i}"}}'
        bs_srcs = lib_srcs
        if local_inputs:
            bs_srcs += " + glob(" + json.dumps([i[len(proj) + 1:] for i in local_inputs]) + ")"
        rules.append(f"""rust_binary(
    name = {q(name + '-build-script-build')},
    srcs = {bs_srcs},
    crate = "build_script_build",
    crate_root = {q(os.path.relpath(bs['src_path'], proj_dir))},
    edition = {q(bs['edition'])},
    features = {features},
    env = {fmt_dict(env)},
    deps = {fmt_sel_list(bplain)},
    named_deps = {fmt_sel_dict(bnamed)},
)

# Runs the script in its crate's directory, within a tree of its declared
# inputs only.
command_alias(
    name = {q(name + '-build-script-in-crate')},
    exe = "//buck2:in-crate",
    args = [{q(rel(crate_dir))}, "$(exe :{name}-build-script-build)"],
    # buildscript_run takes the script as one path: a trampoline.
    run_using_single_arg = True,
)

buildscript_run(
    name = {q(name + '-build-script-run')},
    package_name = {q(name)},
    buildscript_rule = {q(':' + name + '-build-script-in-crate')},
    manifest_files = {manifest},
    features = {features},
    env = {fmt_dict({k: q(v) for k, v in env.items() if k != 'CARGO_MANIFEST_DIR'} | BUILDSCRIPT_ENV.get(name, {}), raw=True)},
    version = {q(p['version'])},
    rustc_link_lib = {name not in BUILDSCRIPT_LINKS_BY_BUCK},
    rustc_link_search = {name not in BUILDSCRIPT_LINKS_BY_BUCK},
)
""")
        env = dict(env, OUT_DIR=f"$(location :{name}-build-script-run[out_dir])")
        rustc_flags = [f"@$(location :{name}-build-script-run[rustc_flags])"]

    # Per platform: the crate's own deps (plain, named) and its tests' (tplain, tnamed).
    plain, named, tplain, tnamed = {}, {}, {}, {}
    for plat, k in kinds.items():
        plain[plat], named[plat] = dep_attrs(k["normal"])
        plain[plat] += EXTRA_DEPS.get(name, [])
        dplain, dnamed = dep_attrs({i: v for i, v in k["dev"].items() if i not in k["normal"]})
        tplain[plat], tnamed[plat] = sorted(set(plain[plat] + dplain)), dict(named[plat], **dnamed)

    def with_own(deps, own):
        return {plat: sorted(set(d + own)) for plat, d in deps.items()}

    def enabled(t):
        return all(f in all_features for f in t.get("required-features") or [])

    bins = [t for t in p["targets"] if "bin" in t["kind"] and enabled(t)]
    # Cargo gives integration tests and benches the package's binaries.
    bin_env = {f"CARGO_BIN_EXE_{t['name']}": f"$(location :{name}-bin-{t['name']})" for t in bins}
    lt = lib_target(p)

    def target(rule, tname, t, deps, ndeps, srcs, tenv, extra="", flags=None):
        rules.append(f"""{rule}(
    name = {q(tname)},
    srcs = {srcs},
    crate = {q(t['name'].replace('-', '_'))},
    crate_root = {q(os.path.relpath(t['src_path'], proj_dir))},
    edition = {q(t['edition'])},
    features = {features},
    env = {fmt_dict(tenv)},
    rustc_flags = {fmt_list(rustc_flags + (flags or []))},
    deps = {fmt_sel_list(deps)},
    named_deps = {fmt_sel_dict(ndeps)},{extra}{test_run_env if rule == "rust_test" else ""}
    visibility = ["PUBLIC"],
)
""")

    incremental = "\n    incremental_enabled = incremental(),"
    # A test runs from the tree's root. Cargo also sets CARGO_MANIFEST_DIR when
    # it runs one; insta finds its snapshots from INSTA_WORKSPACE_ROOT instead
    # of running `cargo metadata`.
    # hegel finds its hegel.toml from the working directory up, as Cargo's
    # crate directory would find the project's; name it instead.
    # Cargo leaves the package's binaries beside every test executable, and
    # code that looks for its own binary there (cleat's daemon) finds it; a
    # Buck test has no such sibling, so its run gets CARGO_BIN_EXE_<bin>.
    # Buck's test runner passes no SHELL from the caller; cleat's sessions
    # start $SHELL (else /bin/sh, whose `cd` its leader-cwd tests do not see).
    run_env = dict(TEST_ENV, CARGO_MANIFEST_DIR=rel(crate_dir), INSTA_WORKSPACE_ROOT=".", SHELL="/bin/bash", **bin_env, **TEST_RUN_ENV.get(name, {}))
    probe = crate_dir
    while probe.startswith(ROOT) and probe != ROOT:
        if os.path.isfile(os.path.join(probe, "hegel.toml")):
            run_env["HEGEL_CONFIG"] = rel(os.path.join(probe, "hegel.toml"))
            break
        probe = os.path.dirname(probe)
    test_run_env = "\n    run_env = " + fmt_dict(run_env) + ","
    if lt:
        summary["libraries"] += 1
        proc = "proc-macro" in lt["kind"]
        target("rust_library", name, lt, plain, named, lib_srcs, dict(env, CARGO_CRATE_NAME=lt["name"].replace("-", "_")),
               ("\n    proc_macro = True," if proc else "") + incremental)
        if lt.get("test", True):
            summary["tests"] += 1
            # A proc macro's unit tests are an ordinary crate that still uses `proc_macro`.
            target("rust_test", name + "-unittest", lt, tplain, tnamed, test_srcs, dict(env, CARGO_CRATE_NAME=lt["name"].replace("-", "_")), incremental,
                   flags=["--extern=proc_macro"] if proc else None)
    own = [f":{name}"] if lt else []
    for t in bins:
        summary["binaries"] += 1
        benv = dict(env, CARGO_BIN_NAME=t["name"], CARGO_CRATE_NAME=t["name"].replace("-", "_"))
        target("rust_binary", f"{name}-bin-{t['name']}", t, {plat: d + own for plat, d in plain.items()}, named, lib_srcs, benv, incremental)
        if t.get("test", True):
            summary["tests"] += 1
            target("rust_test", f"{name}-bin-{t['name']}-unittest", t, with_own(tplain, own), tnamed, test_srcs, dict(benv, **bin_env), incremental)
    for t in p["targets"]:
        if "test" not in t["kind"] or not enabled(t):
            continue
        summary["tests"] += 1
        # Cargo's scratch directory for integration tests; any writable one will do.
        tenv = dict(env, CARGO_CRATE_NAME=t["name"].replace("-", "_"), CARGO_TARGET_TMPDIR="/tmp", **bin_env)
        framework = "" if t.get("harness", True) else "\n    framework = False,"
        target("rust_test", f"{name}-test-{t['name']}", t, with_own(tplain, own), tnamed, test_srcs, tenv, framework + incremental)
    for t in p["targets"]:
        if "example" in t["kind"] and t["name"] in EXAMPLES.get(name, []):
            summary["binaries"] += 1
            # An example compiles with the dev-dependencies, as Cargo builds it.
            eenv = dict(env, CARGO_CRATE_NAME=t["name"].replace("-", "_"), **bin_env)
            target("rust_binary", f"{name}-example-{t['name']}", t, with_own(tplain, own), tnamed, test_srcs, eenv, incremental)
    if name in COMPILE_FAIL:
        # Each case is a binary built with the package's library and
        # dev-dependencies, as trybuild builds it. It cannot build, so it is
        # compatible only with the configuration compile_fail_diagnostics
        # gives it, and `buck2 build //...` skips it.
        cases = {}
        for case in sorted(globmod.glob(os.path.join(crate_dir, COMPILE_FAIL[name], "*.rs"))):
            stem = os.path.basename(case)[:-3]
            cases[stem] = f":{name}-compile-fail-{stem}"
            rules.append(f"""rust_binary(
    name = {q(name + '-compile-fail-' + stem)},
    srcs = [{q(os.path.relpath(case, proj_dir))}],
    crate = {q(stem)},
    crate_root = {q(os.path.relpath(case, proj_dir))},
    edition = {q(lt['edition'])},
    deps = {fmt_sel_list(with_own(tplain, own))},
    named_deps = {fmt_sel_dict(tnamed)},
    labels = ["compile-fail"],
    target_compatible_with = ["//buck2:compile-fail-case"],
)
""")
        rules.append(f"""compile_fail_diagnostics(
    name = {q(name + '-compile-fail')},
    cases = {fmt_dict(cases)},
)
""")

for proj, groups in EXPORTED_FILES.items():
    for group, patterns in groups.items():
        out[proj].append(f"""filegroup(
    name = {q(group)},
    srcs = glob({json.dumps(patterns)}),
    visibility = ["PUBLIC"],
)
""")

# The workspace's dependency graph, for tests that would ask Cargo for it
# (`cargo tree`, `cargo metadata`): every package of the resolution with
# every feature, its normal dependencies on any target, and for a workspace
# member its directory and binaries. buck2/workspace-graph.json, one package
# per line; a test reads it from FLOTILLA_WORKSPACE_GRAPH under Buck and
# beside this script under Cargo.
graph_packages = {p["id"]: p for p in meta_all["packages"]}
graph_ws = set(meta_all["workspace_members"])


def graph_key(pid):
    return f"{graph_packages[pid]['name']} {graph_packages[pid]['version']}"


graph = {}
for node in meta_all["resolve"]["nodes"]:
    entry = {"dependencies": sorted({graph_key(d["pkg"]) for d in node["deps"] if any(k["kind"] is None for k in d["dep_kinds"])})}
    if node["id"] in graph_ws:
        p = graph_packages[node["id"]]
        entry["directory"] = rel(os.path.dirname(p["manifest_path"]))
        entry["binaries"] = sorted(t["name"] for t in p["targets"] if "bin" in t["kind"])
    graph[graph_key(node["id"])] = entry
with open(os.path.join(ROOT, "buck2", "workspace-graph.json"), "w") as f:
    f.write("{\n" + ",\n".join(f"{json.dumps(k)}: {json.dumps(v, sort_keys=True)}" for k, v in sorted(graph.items())) + "\n}\n")

# The binaries' build id: a digest of every first-party source they compile
# and of the lock, as flotilla/crates/build_identity.rs computes under Cargo.
closure, todo = set(), [i for i in ws if pk[i]["name"] in BUILD_ID_BINARIES]
while todo:
    cur = todo.pop()
    if cur in closure:
        continue
    closure.add(cur)
    for d in res[cur]["deps"]:
        if d["pkg"] in ws and any((k["kind"] or "normal") in ("normal", "build") and cfg_true(k["target"]) for k in d["dep_kinds"]):
            todo.append(d["pkg"])
inputs = sorted(f"//{project_of(pk[i])}:{pk[i]['name']}-srcs" for i in closure)
for i in sorted(closure, key=lambda i: pk[i]["name"]):
    p = pk[i]
    proj = project_of(p)
    cdir = os.path.relpath(os.path.dirname(p["manifest_path"]), os.path.join(ROOT, proj))
    srcs = ROOT_CRATE_SRCS if cdir == "." else [f"{cdir}/Cargo.toml", f"{cdir}/build.rs", f"{cdir}/src/**"]
    out[proj].append(f"""filegroup(
    name = {q(p['name'] + '-srcs')},
    srcs = glob({json.dumps(srcs)}),
    visibility = ["//flotilla/..."],
)
""")
out["flotilla"].append(f"""genrule(
    name = "flotilla-build-id",
    srcs = {fmt_list(inputs + ["//:Cargo.lock", "//:Cargo.toml"])},
    out = "build-id",
    cmd = "(cd $SRCDIR && find . -type f -o -type l | LC_ALL=C sort | xargs sha256sum) | sha256sum | cut -c1-16 | sed 's/^/buck+/' > $OUT",
)
""")

HEADER = """# @generated by buck2/regenerate.sh from `cargo metadata` (#4884). Do not edit.
load("//buck2:defs.bzl", "buildscript_run", "compile_fail_diagnostics", "incremental")
"""
# A project's hand-written targets (native code, generators, bundles) live in
# its targets.bzl, whose `targets()` the generated BUCK calls.
HAND_WRITTEN = """load(":targets.bzl", "targets")

# The project's hand-written targets (targets.bzl).
targets()
"""
for proj, rules in sorted(out.items()):
    hand = os.path.isfile(os.path.join(ROOT, proj, "targets.bzl"))
    with open(os.path.join(ROOT, proj, "BUCK"), "w") as f:
        f.write(HEADER + (HAND_WRITTEN.splitlines()[0] + "\n" if hand else "") + "\n" + "\n".join(rules)
                + ("\n" + "\n".join(HAND_WRITTEN.splitlines()[1:]) + "\n" if hand else ""))
print(json.dumps(dict(summary, projects=len(out))), file=sys.stderr)
