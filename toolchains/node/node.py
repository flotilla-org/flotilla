#!/usr/bin/env python3
"""The actions behind toolchains/node/defs.bzl: a pnpm store, an offline
install, and a command run against them.

  node.py store   --node DIR --pnpm DIR --lockfile DIR --out STORE TARBALL...
  node.py install --node DIR --pnpm DIR --lockfile DIR --store STORE --out DIR
  node.py run     --node DIR --pnpm DIR --tree DIR --cwd SUB
                  [--node-modules DIR] [--overlay SUB=DIR]... [--browsers DIR]
                  [--env NAME=VALUE]... [--out SUB=PATH]... -- CMD...

store: fills a pnpm store with `pnpm fetch` from the pinned tarballs alone.
  pnpm fetch "fetches packages from a lockfile into virtual store, package
  manifest is ignored", for a later `pnpm install --offline`
  (https://pnpm.io/cli/fetch). pnpm 10's `pnpm store add` takes package specs,
  not a directory of tarballs (https://pnpm.io/10.x/cli/store; tried: it fails
  with ERR_PNPM_STORE_ADD_FAILURE), so the tarballs are served to pnpm from a
  registry on 127.0.0.1 that answers only `/<name>/-/<file>.tgz` from them:
  a lockfile v9 entry names only an integrity, and pnpm takes the tarball's
  URL from the registry. Nothing leaves the machine; a package the pins lack
  is a 404 and fails the action. Each TARBALL is named `<name>@<version>.tgz`,
  with a scope's `/` as `+`.

install: `pnpm install --offline --frozen-lockfile` ("use only packages
  already available in the store", https://pnpm.io/cli/install) against a
  copy of the store whose directories are new and whose files are hard links:
  pnpm records each project in the store, and Buck's output stays untouched.
  OUT holds the `node_modules` of every importer, laid out as the lockfile's
  directory.

run: copies TREE (a Buck symlinked_dir of tree files) into a fresh directory,
  links each importer's node_modules into it, copies each overlay's contents
  over SUB, and runs CMD in SUB with the pinned node, pnpm and the project's
  node_modules/.bin first on PATH. `{work}` in CMD and in --env values is the
  directory; `{python}` is this interpreter. Playwright finds the pinned
  browsers through PLAYWRIGHT_BROWSERS_PATH
  (https://playwright.dev/docs/browsers#managing-browser-binaries). Each
  --out copies SUB (relative to the working directory) to PATH afterwards.
"""
import argparse
import http.server
import os
import shutil
import subprocess
import sys
import tempfile
import threading


def environment(args, temp):
    """The pnpm settings every action shares: no switching to the
    `packageManager` version (that would download it), and caches, config
    and state under `temp` rather than the user's home."""
    env = dict(os.environ)
    node_bin = os.path.join(os.path.abspath(args.node), "bin")
    shims = os.path.join(temp, "shims")
    os.makedirs(shims, exist_ok=True)
    pnpm = os.path.join(os.path.abspath(args.pnpm), "bin", "pnpm.cjs")
    with open(os.path.join(shims, "pnpm"), "w") as f:
        f.write(f'#!/bin/sh\nexec "{node_bin}/node" "{pnpm}" "$@"\n')
    os.chmod(os.path.join(shims, "pnpm"), 0o755)
    env["PATH"] = os.pathsep.join([shims, node_bin, env.get("PATH", "")])
    for name in ("XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"):
        env[name] = os.path.join(temp, name.lower())
    env["npm_config_manage_package_manager_versions"] = "false"
    env["npm_config_update_notifier"] = "false"
    env["COREPACK_ENABLE_STRICT"] = "0"
    env["CI"] = "true"
    return env


def copy_lockfile_dir(src, dst):
    """The files pnpm reads to install: manifests, the lockfile, the
    workspace file, at the paths they have under the lockfile's directory."""
    for dirpath, _, files in os.walk(src, followlinks=True):
        for name in files:
            if name in ("package.json", "pnpm-lock.yaml", "pnpm-workspace.yaml", ".npmrc"):
                rel = os.path.relpath(os.path.join(dirpath, name), src)
                os.makedirs(os.path.dirname(os.path.join(dst, rel)), exist_ok=True)
                shutil.copyfile(os.path.join(dirpath, name), os.path.join(dst, rel))


def pnpm(env, cwd, *argv):
    result = subprocess.run(["pnpm", *argv], cwd=cwd, env=env)
    if result.returncode:
        sys.exit(f"node.py: pnpm {' '.join(argv)} failed ({result.returncode})")


def store(args):
    tarballs = {}
    for path in args.rest:
        stem = os.path.basename(path)[: -len(".tgz")]
        name, _, version = stem.rpartition("@")
        name = name.replace("+", "/")
        tarballs[f"/{name}/-/{name.rpartition('/')[2]}-{version}.tgz"] = os.path.abspath(path)

    class Registry(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            path = tarballs.get(self.path.replace("%2f", "/").replace("%2F", "/"))
            if path is None:
                sys.stderr.write(f"node.py: no pinned tarball for {self.path}; run buck2/pnpm_pins.py\n")
                self.send_error(404)
                return
            with open(path, "rb") as f:
                data = f.read()
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *_):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Registry)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory() as temp:
        env = environment(args, temp)
        project = os.path.join(temp, "project")
        copy_lockfile_dir(args.lockfile, project)
        out = os.path.abspath(args.out)
        # A tarball here either matches the lockfile or never will.
        env["npm_config_fetch_retries"] = "0"
        pnpm(env, project, "fetch", "--registry", f"http://127.0.0.1:{server.server_address[1]}/", "--store-dir", out)
    server.shutdown()
    # Links back to the projects that used the store, which are gone.
    for root, dirs, _ in os.walk(out):
        if "projects" in dirs:
            shutil.rmtree(os.path.join(root, "projects"))
            dirs.remove("projects")


def link_tree(src, dst):
    """A copy of `src` with new, writable directories and hard-linked files."""
    for dirpath, _, files in os.walk(src):
        target = os.path.join(dst, os.path.relpath(dirpath, src))
        os.makedirs(target, exist_ok=True)
        for name in files:
            os.link(os.path.join(dirpath, name), os.path.join(target, name))


def install(args):
    out = os.path.abspath(args.out)
    with tempfile.TemporaryDirectory() as temp:
        env = environment(args, temp)
        writable_store = os.path.join(temp, "store")
        link_tree(os.path.abspath(args.store), writable_store)
        copy_lockfile_dir(args.lockfile, out)
        pnpm(env, out, "install", "--offline", "--frozen-lockfile", "--store-dir", writable_store)
    # Leave only the node_modules directories.
    for dirpath, dirs, files in os.walk(out):
        if "node_modules" in dirs:
            dirs.remove("node_modules")
        for name in files:
            os.remove(os.path.join(dirpath, name))


def link_entries(src, dest, modules, project):
    """Link each entry of the installed node_modules `src` from `dest`. A
    workspace package's link points into the install's own directory, where
    there is no package; it is pointed at the working copy instead."""
    os.makedirs(dest, exist_ok=True)
    for entry in os.listdir(src):
        path = os.path.join(src, entry)
        if entry.startswith("@") and not os.path.islink(path):
            link_entries(path, os.path.join(dest, entry), modules, project)
            continue
        target = path
        if os.path.islink(path):
            resolved = os.path.normpath(os.path.join(os.path.dirname(path), os.readlink(path)))
            rel = os.path.relpath(resolved, modules)
            if not rel.startswith("..") and "node_modules" not in rel.split(os.sep):
                target = os.path.join(project, rel)
        os.symlink(target, os.path.join(dest, entry))


def copy_over(src, dst):
    shutil.copytree(src, dst, symlinks=True, dirs_exist_ok=True)


def run(args):
    work = tempfile.mkdtemp(prefix="node-run-")
    try:
        env = environment(args, os.path.join(work, ".tmp"))
        tree = os.path.join(work, "tree")
        # The tree's entries are links to tree files: copy what they point
        # at, so tools that resolve real paths find node_modules here.
        shutil.copytree(os.path.abspath(args.tree), tree, symlinks=False)
        if args.node_modules:
            modules = os.path.abspath(args.node_modules)
            for dirpath, dirs, _ in os.walk(modules):
                if "node_modules" in dirs:
                    rel = os.path.relpath(dirpath, modules)
                    dest = os.path.normpath(os.path.join(tree, args.lockfile_dir, rel, "node_modules"))
                    # A directory of links to the installed entries, so that
                    # tools writing caches into node_modules (vite's .vite)
                    # write here rather than into Buck's output.
                    link_entries(os.path.join(dirpath, "node_modules"), dest, modules, os.path.join(tree, args.lockfile_dir))
                    dirs.remove("node_modules")
        for overlay in args.overlay:
            sub, _, src = overlay.partition("=")
            copy_over(os.path.abspath(src), os.path.join(tree, sub))
        cwd = os.path.join(tree, args.cwd)
        env["PATH"] = os.pathsep.join([os.path.join(cwd, "node_modules", ".bin"), env["PATH"]])
        if args.browsers:
            env["PLAYWRIGHT_BROWSERS_PATH"] = os.path.abspath(args.browsers)
            env["PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD"] = "1"
        sub = lambda s: s.replace("{work}", tree).replace("{python}", sys.executable)
        for setting in args.env:
            name, _, value = setting.partition("=")
            # An artifact Buck names root-relative, as an absolute path.
            env[name] = os.path.abspath(value) if value.startswith("buck-out/") else sub(value)
        result = subprocess.run([sub(a) for a in args.rest], cwd=cwd, env=env)
        if result.returncode:
            return result.returncode
        for out in args.out:
            rel, _, dest = out.partition("=")
            src = os.path.join(tree, rel)
            dest = os.path.abspath(dest)
            if os.path.isdir(src):
                shutil.copytree(src, dest, symlinks=True, dirs_exist_ok=True)
            else:
                os.makedirs(os.path.dirname(dest), exist_ok=True)
                shutil.copy2(src, dest)
        return 0
    finally:
        shutil.rmtree(work, ignore_errors=True)


def main(argv):
    if "--" in argv:
        i = argv.index("--")
        argv, rest = argv[:i], argv[i + 1:]
    else:
        rest = []
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=["store", "install", "run"])
    parser.add_argument("--node", required=True)
    parser.add_argument("--pnpm", required=True)
    parser.add_argument("--lockfile")
    parser.add_argument("--lockfile-dir", default=".")
    parser.add_argument("--store")
    parser.add_argument("--out", action="append", default=[])
    parser.add_argument("--tree")
    parser.add_argument("--cwd", default=".")
    parser.add_argument("--node-modules")
    parser.add_argument("--overlay", action="append", default=[])
    parser.add_argument("--browsers")
    parser.add_argument("--env", action="append", default=[])
    args, extra = parser.parse_known_args(argv)
    args.rest = extra + rest
    if args.action == "store":
        args.out = args.out[0]
        return store(args)
    if args.action == "install":
        args.out = args.out[0]
        return install(args)
    return run(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
