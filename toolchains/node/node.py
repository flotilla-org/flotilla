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
  copy of the store whose directories are new and whose files are hard links
  (copies on another file system): pnpm records each project in the store,
  and Buck's output stays untouched.
  OUT holds the `node_modules` of every importer, laid out as the lockfile's
  directory.

run: copies TREE (a Buck symlinked_dir of tree files) into a fresh directory,
  links each importer's node_modules into it, copies each overlay's contents
  over SUB, and runs CMD in SUB with the pinned node, pnpm and the project's
  node_modules/.bin first on PATH. Playwright finds the pinned
  browsers through PLAYWRIGHT_BROWSERS_PATH
  (https://playwright.dev/docs/browsers#managing-browser-binaries). Each
  --out copies SUB (relative to the working directory) to PATH afterwards.
"""
import argparse
import errno
import http.server
import json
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
    """A copy of `src` with new, writable directories and hard-linked files,
    or copied ones where `dst` is on another file system."""
    place = os.link
    for dirpath, _, files in os.walk(src):
        target = os.path.join(dst, os.path.relpath(dirpath, src))
        os.makedirs(target, exist_ok=True)
        for name in files:
            source, copy = os.path.join(dirpath, name), os.path.join(target, name)
            try:
                place(source, copy)
            except OSError as error:
                if error.errno != errno.EXDEV:
                    raise
                place = shutil.copy2
                place(source, copy)


def install(args):
    # Outside buck-out, then copied in: the project holds a loop (see OUTSIDE),
    # and pnpm links to the project from the store (`v10/projects`), so Buck's
    # file watcher would reach the loop through a store in buck-out.
    with tempfile.TemporaryDirectory(prefix="node-install-", dir=OUTSIDE) as work:
        env = environment(args, work)
        writable_store = os.path.join(work, "store")
        link_tree(os.path.abspath(args.store), writable_store)
        out = os.path.join(work, "project")
        copy_lockfile_dir(args.lockfile, out)
        pnpm(env, out, "install", "--offline", "--frozen-lockfile", "--store-dir", writable_store)
        keep_node_modules(out)
        shutil.copytree(out, os.path.abspath(args.out), symlinks=True)


def keep_node_modules(out):
    # Leave only the node_modules directories.
    for dirpath, dirs, files in os.walk(out):
        if "node_modules" in dirs:
            dirs.remove("node_modules")
        for name in files:
            os.remove(os.path.join(dirpath, name))
    # A workspace package's link points back up into this directory (a
    # consumer's link to the package that contains it is a loop), and a loop
    # in buck-out breaks Buck's file watcher. Record the links instead; `run`
    # makes them in its own tree, outside buck-out.
    links = {}
    for dirpath, dirs, _ in os.walk(out):
        for name in list(dirs):
            path = os.path.join(dirpath, name)
            if not os.path.islink(path):
                continue
            dirs.remove(name)
            rel = os.path.relpath(os.path.realpath(path), os.path.realpath(out))
            if not rel.startswith("..") and "node_modules" not in rel.split(os.sep):
                # .pnpm/node_modules's hoisted copies (only for packages that
                # import what they never declared) are dropped.
                link = os.path.relpath(path, out)
                if ".pnpm" not in link.split(os.sep):
                    links[link] = rel
                os.remove(path)
    with open(os.path.join(out, WORKSPACE_LINKS), "w") as f:
        json.dump(links, f, indent=1, sort_keys=True)


# Where actions lay out a project: outside buck-out, where Buck points TMPDIR
# for builds, since a workspace package's link is a loop and a loop under
# buck-out trips Buck's file watcher for every command on the daemon.
OUTSIDE = "/tmp" if os.path.isdir("/tmp") else None

# The install's record of its workspace packages' links: link path to
# package directory, both relative to the lockfile's directory.
WORKSPACE_LINKS = "workspace-links.json"


def link_entries(src, dest):
    """Link each entry of the installed node_modules `src` from `dest`, a
    directory of the tree's own, so tools may write caches into it."""
    os.makedirs(dest, exist_ok=True)
    for entry in os.listdir(src):
        path = os.path.join(src, entry)
        if entry.startswith("@") and not os.path.islink(path):
            link_entries(path, os.path.join(dest, entry))
        else:
            os.symlink(path, os.path.join(dest, entry))


def copy_over(src, dst):
    shutil.copytree(src, dst, symlinks=True, dirs_exist_ok=True)


def run(args):
    # Outside buck-out (Buck points TMPDIR into it for builds): a workspace
    # package's link is a loop, which Buck's file watcher trips over.
    work = tempfile.mkdtemp(prefix="node-run-", dir=OUTSIDE)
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
                    link_entries(os.path.join(dirpath, "node_modules"), dest)
                    dirs.remove("node_modules")
            project = os.path.join(tree, args.lockfile_dir)
            with open(os.path.join(modules, WORKSPACE_LINKS)) as f:
                for link, package in json.load(f).items():
                    link = os.path.join(project, link)
                    os.makedirs(os.path.dirname(link), exist_ok=True)
                    os.symlink(os.path.relpath(os.path.join(project, package), os.path.dirname(link)), link)
        for overlay in args.overlay:
            sub, _, src = overlay.partition("=")
            copy_over(os.path.abspath(src), os.path.join(tree, sub))
        cwd = os.path.join(tree, args.cwd)
        env["PATH"] = os.pathsep.join([os.path.join(cwd, "node_modules", ".bin"), env["PATH"]])
        if args.browsers:
            env["PLAYWRIGHT_BROWSERS_PATH"] = os.path.abspath(args.browsers)
            env["PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD"] = "1"
        for setting in args.env:
            name, _, value = setting.partition("=")
            # An artifact Buck names root-relative, as an absolute path.
            env[name] = os.path.abspath(value) if value.startswith("buck-out/") else value
        result = subprocess.run(args.rest, cwd=cwd, env=env)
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
