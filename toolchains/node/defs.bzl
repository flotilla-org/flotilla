"""pnpm projects under Buck, offline (#5004).

    load("@toolchains//node:defs.bzl", "pnpm_build", "pnpm_project", "pnpm_test")
    load("//drydock/hosts/typescript:pnpm-lock.bzl", "PACKAGES")

    HOST = pnpm_project(
        name = "host-ts",
        dir = "hosts/typescript",
        packages = PACKAGES,
        pnpm = "10.34.9",
    )

gives, in the calling package:

    :host-ts-npm-<package>-<version>  each tarball the lockfile names, an
                                      http_file (buck2/pnpm_pins.py writes
                                      PACKAGES from the lockfile)
    :host-ts-store                    a pnpm store filled from them alone
    :host-ts-node-modules             `pnpm install --offline --frozen-lockfile`
                                      against that store

and returns the project, which `pnpm_build` and `pnpm_test` take. Both run a
command over a writable copy of tree files with the installed node_modules in
place, the pinned Node and pnpm (toolchains/node/BUCK) on PATH and, where
asked, Playwright's pinned browsers; `pnpm_build` keeps declared outputs, and
`pnpm_test` is a script_test. toolchains/node/node.py documents each action.

Linux x86_64 only for now: the jobs these replace ran on ubuntu-latest alone.
A package pinned for another OS or CPU (an optional native binding) is
downloaded only on a host it matches.
"""

load("@prelude//python_bootstrap:toolchain.bzl", "PythonBootstrapToolchainInfo")
load("@root//buck2/script_test:defs.bzl", "script_test")

_NODE = "toolchains//node:node"
_DRIVER = "toolchains//node:node.py"
_LINUX = ["prelude//os:linux", "prelude//cpu:x86_64"]

# (pnpm os, pnpm cpu, pnpm libc, Buck os, Buck cpu) for each host the tree builds on.
_HOSTS = [
    ("linux", "x64", "glibc", "prelude//os:linux", "prelude//cpu:x86_64"),
    ("darwin", "arm64", None, "prelude//os:macos", "prelude//cpu:arm64"),
    ("win32", "x64", None, "prelude//os:windows", "prelude//cpu:x86_64"),
]

def _allows(values, value):
    """pnpm's os/cpu/libc lists: empty allows all; `!x` excludes x."""
    if not values or value == None:
        return True
    if values[0].startswith("!"):
        return "!" + value not in values
    return value in values

def _hosts(os, cpu, libc):
    return [h for h in _HOSTS if _allows(os, h[0]) and _allows(cpu, h[1]) and _allows(libc, h[2])]

def _on_hosts(hosts, value, otherwise):
    """`value` on the given hosts and `otherwise` elsewhere, as a select."""
    if len(hosts) == len(_HOSTS):
        return value
    branches = {"DEFAULT": otherwise}
    for h in hosts:
        by_cpu = {"DEFAULT": otherwise}
        for other in hosts:
            if other[3] == h[3]:
                by_cpu[other[4]] = value
        branches[h[3]] = select(by_cpu)
    return select(branches)

def pnpm_project(name, dir, packages, pnpm, workspace = []):
    """`dir`: the lockfile's directory, package-relative; `workspace`: its
    workspace members' directories, relative to `dir`; `pnpm`: the version
    that runs it (a toolchains//node:pnpm-<version> pin)."""
    groups = {}
    for (pkg, version, url, _integrity, sha256, os, cpu, libc) in packages:
        target = "{}-npm-{}-{}".format(name, pkg.replace("@", "").replace("/", "+"), version)
        hosts = _hosts(os, cpu, libc)
        native.http_file(
            name = target,
            urls = [url],
            sha256 = sha256,
            out = "{}@{}.tgz".format(pkg.replace("/", "+"), version),
            target_compatible_with = _on_hosts(hosts, [], ["prelude//:none"]),
        )
        key = repr(hosts)
        if key not in groups:
            groups[key] = (hosts, [])
        groups[key][1].append(":" + target)

    tarballs = []
    for hosts, targets in groups.values():
        tarballs = tarballs + _on_hosts(hosts, targets, [])

    manifests = ["package.json"] + [m + "/package.json" for m in workspace]
    files = [f for f in manifests + ["pnpm-lock.yaml", "pnpm-workspace.yaml", ".npmrc"] if native.glob([dir + "/" + f])]
    project = struct(
        node_modules = ":" + name + "-node-modules",
        pnpm = "toolchains//node:pnpm-" + pnpm,
        dir = dir,
    )
    _pnpm_store(
        name = name + "-store",
        lockfile = {f: dir + "/" + f for f in files},
        tarballs = tarballs,
        pnpm = project.pnpm,
        target_compatible_with = _LINUX,
    )
    _pnpm_install(
        name = name + "-node-modules",
        lockfile = {f: dir + "/" + f for f in files},
        store = ":" + name + "-store",
        pnpm = project.pnpm,
        target_compatible_with = _LINUX,
    )
    return project

def _driver(ctx, action):
    return cmd_args(
        ctx.attrs._python_bootstrap[PythonBootstrapToolchainInfo].interpreter,
        ctx.attrs._driver,
        action,
        "--node",
        ctx.attrs._node[DefaultInfo].default_outputs[0],
        "--pnpm",
        ctx.attrs.pnpm[DefaultInfo].default_outputs[0],
    )

_DRIVER_ATTRS = {
    "pnpm": attrs.dep(),
    "_driver": attrs.source(default = _DRIVER),
    "_node": attrs.dep(default = _NODE),
    "_python_bootstrap": attrs.toolchain_dep(default = "toolchains//:python_bootstrap", providers = [PythonBootstrapToolchainInfo]),
}

def _pnpm_store_impl(ctx):
    lockfile = ctx.actions.symlinked_dir("lockfile", ctx.attrs.lockfile)
    out = ctx.actions.declare_output("store", dir = True)
    cmd = _driver(ctx, "store").add("--lockfile", lockfile, "--out", out.as_output(), "--")
    cmd.add([t[DefaultInfo].default_outputs[0] for t in ctx.attrs.tarballs])
    ctx.actions.run(cmd, category = "pnpm_store")
    return [DefaultInfo(default_output = out)]

_pnpm_store = rule(
    impl = _pnpm_store_impl,
    attrs = _DRIVER_ATTRS | {
        "lockfile": attrs.dict(attrs.string(), attrs.source()),
        "tarballs": attrs.list(attrs.dep()),
    },
)

def _pnpm_install_impl(ctx):
    lockfile = ctx.actions.symlinked_dir("lockfile", ctx.attrs.lockfile)
    out = ctx.actions.declare_output("modules", dir = True)
    cmd = _driver(ctx, "install").add(
        "--lockfile",
        lockfile,
        "--store",
        ctx.attrs.store[DefaultInfo].default_outputs[0],
        "--out",
        out.as_output(),
    )
    ctx.actions.run(cmd, category = "pnpm_install")
    return [DefaultInfo(default_output = out)]

_pnpm_install = rule(
    impl = _pnpm_install_impl,
    attrs = _DRIVER_ATTRS | {
        "lockfile": attrs.dict(attrs.string(), attrs.source()),
        "store": attrs.dep(),
    },
)

def _tree_impl(ctx):
    return [DefaultInfo(default_output = ctx.actions.symlinked_dir("tree", ctx.attrs.srcs))]

_tree = rule(impl = _tree_impl, attrs = {"srcs": attrs.dict(attrs.string(), attrs.source())})

def _pnpm_build_impl(ctx):
    cmd = _driver(ctx, "run").add(
        "--tree",
        ctx.attrs.tree[DefaultInfo].default_outputs[0],
        "--cwd",
        ctx.attrs.cwd,
        "--node-modules",
        ctx.attrs.node_modules[DefaultInfo].default_outputs[0],
        "--lockfile-dir",
        ctx.attrs.lockfile_dir,
    )
    for sub, dep in ctx.attrs.overlays.items():
        cmd.add("--overlay", cmd_args(sub, "=", dep[DefaultInfo].default_outputs[0], delimiter = ""))
    outs = {}
    for rel, path in ctx.attrs.outs.items():
        outs[rel] = ctx.actions.declare_output(path, dir = rel.endswith("/"))
        cmd.add("--out", cmd_args(rel.rstrip("/"), "=", outs[rel].as_output(), delimiter = ""))
    cmd.add("--")
    cmd.add(ctx.attrs.cmd)
    ctx.actions.run(cmd, category = "pnpm_build")
    return [DefaultInfo(
        default_outputs = outs.values(),
        sub_targets = {path: [DefaultInfo(default_output = outs[rel])] for rel, path in ctx.attrs.outs.items()},
    )]

_pnpm_build = rule(
    impl = _pnpm_build_impl,
    attrs = _DRIVER_ATTRS | {
        "cmd": attrs.list(attrs.arg()),
        "cwd": attrs.string(),
        "lockfile_dir": attrs.string(),
        "node_modules": attrs.dep(),
        "outs": attrs.dict(attrs.string(), attrs.string()),
        "overlays": attrs.dict(attrs.string(), attrs.dep(), default = {}),
        "tree": attrs.dep(),
    },
)

def _tree_srcs(srcs):
    return {f: f for f in srcs} if type(srcs) == "list" else srcs

def pnpm_build(name, project, srcs, cmd, cwd, outs, overlays = {}, visibility = None):
    """Run `cmd` in `cwd` over a writable copy of `srcs` (package-relative
    tree files, a list or {path: source}) with the project's node_modules in
    place and each overlay's contents copied over its path, then keep `outs`
    ({working path, a trailing / for a directory: output name}). Paths are
    package-relative; each output is also a subtarget, `:name[output]`."""
    _tree(name = name + "-tree", srcs = _tree_srcs(srcs), target_compatible_with = _LINUX)
    _pnpm_build(
        name = name,
        tree = ":" + name + "-tree",
        node_modules = project.node_modules,
        lockfile_dir = project.dir,
        pnpm = project.pnpm,
        cmd = cmd,
        cwd = cwd,
        outs = outs,
        overlays = overlays,
        target_compatible_with = _LINUX,
        visibility = visibility,
    )

def pnpm_test(name, project, srcs, cmd, cwd, overlays = {}, env = {}, browsers = None, labels = []):
    """A script_test that runs `cmd` as pnpm_build would and passes when it
    exits 0. `env` values take Buck's macros; `{work}` in them and in `cmd`
    is the working copy's root."""
    _tree(name = name + "-tree", srcs = _tree_srcs(srcs), target_compatible_with = _LINUX)
    args = [
        "{python}",
        "$(location {})".format(_DRIVER),
        "run",
        "--node",
        "$(location {})".format(_NODE),
        "--pnpm",
        "$(location {})".format(project.pnpm),
        "--tree",
        "$(location :{}-tree)".format(name),
        "--cwd",
        cwd,
        "--node-modules",
        "$(location {})".format(project.node_modules),
        "--lockfile-dir",
        project.dir,
    ]
    for sub, target in overlays.items():
        args += ["--overlay", "{}=$(location {})".format(sub, target)]
    if browsers:
        args += ["--browsers", "$(location {})".format(browsers)]
    for key, value in env.items():
        args += ["--env", "{}={}".format(key, value)]
    script_test(
        name = name,
        cmd = args + ["--"] + cmd,
        # node.py's paths are the tree's root's.
        cwd = ".",
        labels = labels,
        target_compatible_with = _LINUX,
    )
