#!/usr/bin/env python3
"""Stage 2 kill-check 1 (#4863): Buck2 targets for the Rust crates Wheelhouse
links, from Cargo's unit graphs.

Cargo only resolves (decision of #4791). `cargo build --unit-graph` names, for
the packages a build selects and one target platform, every crate with its
resolved features and the extern name of each dependency. Given one graph per
platform this script writes
  - third-party/rust/Cargo.toml: each third-party crate a first-party crate
    uses directly, at its locked version, under the platforms that use it,
    for Reindeer to buckify;
  - <project>/rust_crates.bzl: one rust_library (and build script) per
    first-party crate, its deps and features selected by platform, for that
    project's BUCK file to call.

  buck2/gen_rust.py linux=UG.json macos=UG.json windows=UG.json wasm32=UG.json

buck2/unit-graphs.sh produces the graphs.
"""
import json
import re
import sys
from collections import defaultdict
from pathlib import Path
from urllib.request import url2pathname

ROOT = Path(__file__).resolve().parents[1]

# Buck condition and Cargo cfg for each platform label.
PLATFORMS = {
    'linux': ('prelude//os:linux', 'all(target_os = "linux", not(target_arch = "wasm32"))'),
    'macos': ('prelude//os:macos', 'target_os = "macos"'),
    'windows': ('prelude//os:windows', 'target_os = "windows"'),
    'wasm32': ('prelude//cpu:wasm32', 'target_arch = "wasm32"'),
}
# The graphs built without --target, each as its own platform's
# (buck2/unit-graphs.sh), so their host units are the platform's units too.
NATIVE = {'linux', 'macos', 'windows'}

# Files a first-party build script reads beyond its crate, relative to its
# project (cleat's reads the ConPTY pin from <repo>/tools).
BUILD_SCRIPT_FILES = {'cleat': ['tools/conpty.toml', 'tools/conpty-LICENSE.txt']}
# Buck runs a build script from a copy of its crate, so a script that walks up
# from CARGO_MANIFEST_DIR is told where its project is instead.
BUILD_SCRIPT_ENV = {'cleat': {'CLEAT_REPO_ROOT': '$(location :%s-build-root)'}}


def script_run_env(env):
    """A buildscript_run's env. On Windows CC, CXX and AR are blanked, so cc-rs
    finds MSVC itself, as under Cargo: the prelude's shims for them run its
    msvc_tools .bat files from the script's directory, where their
    root-relative paths do not resolve, through os.execl, which on Windows
    returns success before the tool has run."""
    windows = dict(env, CC='', CXX='', AR='')
    return 'select({"prelude//os:windows": %s, "DEFAULT": %s})' % (
        json.dumps(windows, sort_keys=True), json.dumps(env, sort_keys=True))


def source_dir(source):
    """The directory of a path+file:// source (file:///C:/... on Windows)."""
    return Path(url2pathname(source.removeprefix('path+file://')))


def pkg(pkg_id):
    """(source, name, version) of a unit graph package id."""
    source, _, rest = pkg_id.partition('#')
    if '@' in rest:
        name, version = rest.split('@')
    else:
        name, version = source_dir(source).name, rest
    return source, name, version


def by_platform(values, render):
    """A Starlark expression: what every platform shares, plus a select of the rest."""
    present = [label for label in PLATFORMS if label in values]
    common = set.intersection(*(set(values[label]) for label in present)) if present else set()
    expr = render(sorted(common))
    rest = {label: sorted(set(values[label]) - common) for label in present}
    if any(rest.values()):
        branches = ', '.join('%s: %s' % (json.dumps(PLATFORMS[label][0]), render(rest[label])) for label in PLATFORMS if label in rest)
        expr += ' + select({%s, "DEFAULT": %s})' % (branches, render([]))
    return expr


def outside_files(crate_dir, project_dir):
    # include_str!/include_bytes! of files beyond the crate's directory:
    # Buck compiles from a tree of srcs, so they must be srcs too.
    found = set()
    for rs in crate_dir.rglob('*.rs'):
        for m in re.finditer(r'include_(?:str|bytes)!\(\s*"([^"]+)"', rs.read_text(errors='replace')):
            target = (rs.parent / m.group(1)).resolve()
            if target.is_file() and crate_dir not in target.parents and project_dir in target.parents:
                found.add(target.relative_to(project_dir).as_posix())
    return sorted(found)


def main(args):
    graphs = {}
    for arg in args:
        label, _, path = arg.partition('=')
        assert label in PLATFORMS, label
        graphs[label] = json.load(open(path))

    first = {}  # name -> crate facts
    third = defaultdict(lambda: {'features': set(), 'platforms': set()})  # (name, version) ->
    for label, graph in graphs.items():
        for u in graph['units']:
            source, name, version = pkg(u['pkg_id'])
            kinds = u['target']['kind']
            # A cross graph's host units are build tools, not this platform's crates.
            on_platform = u['platform'] is not None or label in NATIVE
            if not source.startswith('path+'):
                if u['mode'] == 'build' and kinds != ['custom-build'] and on_platform:
                    third[(name, version)]['features'] |= set(u['features'])
                continue
            build_script = kinds == ['custom-build']
            # A build script is a host unit in a cross graph, but it is that
            # platform's script: its features and build-dependencies are the
            # platform's (jackstay's needs cc only with backend-macos).
            if kinds == ['bin'] or u['mode'] != 'build' or not (on_platform or build_script):
                continue
            crate_dir = source_dir(source)
            c = first.setdefault(name, {
                'dir': crate_dir, 'version': version, 'features': defaultdict(set),
                'deps': defaultdict(dict), 'build_deps': defaultdict(dict), 'build_script': None,
                'build_features': defaultdict(set),
            })
            if build_script:
                c['build_script'] = u['target']['src_path']
                c['build_edition'] = u['target']['edition']
                c['build_features'][label] |= set(u['features'])
            else:
                c['features'][label] |= set(u['features'])
                c['edition'] = u['target']['edition']
                c['src'] = u['target']['src_path']
                c['crate'] = u['target']['name'].replace('-', '_')
                c['proc_macro'] = 'proc-macro' in kinds
            deps = (c['build_deps'] if build_script else c['deps'])[label]
            for d in u['dependencies']:
                du = graph['units'][d['index']]
                dsource, dname, dversion = pkg(du['pkg_id'])
                if du['target']['kind'] == ['custom-build'] or du['mode'] == 'run-custom-build':
                    continue
                is_first = dsource.startswith('path+')
                deps[(dname, dversion, is_first)] = d['extern_crate_name']
                if not is_first:
                    third[(dname, dversion)]['platforms'].add(label)
                    if build_script:
                        # a host unit, so the loop above skipped its features
                        third[(dname, dversion)]['features'] |= set(du['features'])

    versions = defaultdict(set)
    for (name, version) in third:
        versions[name].add(version)

    def key(name, version):
        if len(versions[name]) == 1:
            return name
        return '%s-%s' % (name, re.sub(r'[.+]', '_', version))

    # --- third-party/rust/Cargo.toml -----------------------------------------
    sections = defaultdict(list)
    for (name, version), entry in sorted(third.items()):
        if not entry['platforms']:
            continue  # only reached transitively
        line = '%s = { package = "%s", version = "=%s", default-features = false, features = %s }' % (
            json.dumps(key(name, version)), name, version, json.dumps(sorted(entry['features'])))
        if entry['platforms'] == set(PLATFORMS):
            sections['[dependencies]'].append(line)
        else:
            for label in sorted(entry['platforms']):
                sections["[target.'cfg(%s)'.dependencies]" % PLATFORMS[label][1]].append(line)
    out = ROOT / 'third-party/rust/Cargo.toml'
    text = ['# @generated by buck2/gen_rust.py (#4863). The third-party crates the',
            '# first-party crates use directly, as Cargo resolved them, by platform.',
            '[package]', 'name = "rust-third-party"', 'version = "0.0.0"', 'edition = "2021"', 'publish = false',
            '', '[lib]', 'path = "top.rs"', '']
    for header in ['[dependencies]'] + sorted(h for h in sections if h != '[dependencies]'):
        text += [header] + sections[header] + ['']
    text += ['[workspace]', '']
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text('\n'.join(text), newline='\n')
    (out.parent / 'top.rs').write_text('', newline='\n')

    # --- <project>/rust_crates.bzl --------------------------------------------
    def target_of(dname, dversion, is_first):
        if is_first:
            return '//%s:%s' % (first[dname]['dir'].relative_to(ROOT).parts[0], dname), first[dname]['crate']
        return '//third-party/rust:%s' % key(dname, dversion), dname.replace('-', '_')

    def dep_exprs(deps_by_platform):
        plain, named = {}, {}
        for label, deps in deps_by_platform.items():
            plain[label], named[label] = [], []
            for (dname, dversion, is_first), extern in deps.items():
                target, lib = target_of(dname, dversion, is_first)
                if extern != lib:
                    named[label].append('%s=%s' % (extern, target))
                else:
                    plain[label].append(target)
        deps_expr = by_platform(plain, json.dumps)

        def render_named(items):
            return json.dumps(dict(i.split('=', 1) for i in items), sort_keys=True)
        named_expr = by_platform(named, render_named) if any(named.values()) else None
        return deps_expr, named_expr

    projects = defaultdict(list)
    for name, c in sorted(first.items()):
        project = c['dir'].relative_to(ROOT).parts[0]
        base = c['dir'].relative_to(ROOT / project).as_posix()
        features = by_platform(c['features'], json.dumps)
        deps_expr, named_expr = dep_exprs(c['deps'])
        env = {'CARGO_PKG_NAME': name, 'CARGO_PKG_VERSION': c['version'], 'CARGO_CRATE_NAME': c['crate'],
               'CARGO_MANIFEST_DIR': '$(location :%s-manifest-dir)' % name}
        rules = []
        lines = ['    native.filegroup(name = %s, srcs = native.glob([%s]))' % (json.dumps(name + '-manifest-dir'), json.dumps(base + '/**')),
                 '    native.rust_library(',
                 '        name = %s,' % json.dumps(name),
                 '        crate = %s,' % json.dumps(c['crate']),
                 '        crate_root = %s,' % json.dumps(Path(c['src']).relative_to(ROOT / project).as_posix()),
                 '        srcs = native.glob([%s]) + %s,' % (json.dumps(base + '/**'), json.dumps(outside_files(c['dir'], ROOT / project))),
                 '        edition = %s,' % json.dumps(c['edition']),
                 '        features = %s,' % features,
                 '        proc_macro = %s,' % c['proc_macro'],
                 '        deps = %s,' % deps_expr]
        if named_expr:
            lines.append('        named_deps = %s,' % named_expr)
        if c['build_script']:
            env['OUT_DIR'] = '$(location :%s-build-script-run[out_dir])' % name
            lines.append('        rustc_flags = ["@$(location :%s-build-script-run[rustc_flags])"],' % name)
        lines.append('        env = %s,' % json.dumps(env, sort_keys=True))
        rules.append('\n'.join(lines + ['        visibility = ["PUBLIC"],', '    )']))
        if c['build_script']:
            bdeps_expr, _ = dep_exprs(c['build_deps'])
            script_env = {k: v for k, v in env.items() if k != 'OUT_DIR'}
            rules.append('\n'.join([
                '    native.rust_binary(',
                '        name = %s,' % json.dumps(name + '-build-script-build'),
                '        crate = "build_script_build",',
                '        crate_root = %s,' % json.dumps(Path(c['build_script']).relative_to(ROOT / project).as_posix()),
                '        srcs = native.glob([%s]),' % json.dumps(base + '/**'),
                '        edition = %s,' % json.dumps(c['build_edition']),
                '        env = %s,' % json.dumps(script_env, sort_keys=True),
                '        features = %s,' % by_platform(c['build_features'], json.dumps),
                '        deps = %s,' % bdeps_expr,
                '    )',
                '    native.filegroup(name = %s, srcs = native.glob([%s]) + %s)' % (
                    json.dumps(name + '-build-root'), json.dumps(base + '/**'), json.dumps(BUILD_SCRIPT_FILES.get(name, []))),
                '    buildscript_run(',
                '        name = %s,' % json.dumps(name + '-build-script-run'),
                '        package_name = %s,' % json.dumps(name),
                '        buildscript_rule = %s,' % json.dumps(':' + name + '-build-script-build'),
                '        features = %s,' % features,
                '        version = %s,' % json.dumps(c['version']),
                '        local_manifest_dir = %s,' % json.dumps(base),
                # As Cargo does: the script's rustc-link-lib and -link-search
                # reach the crate's rustc (jackstay's cc-built shims on macOS).
                '        rustc_link_lib = True,',
                '        rustc_link_search = True,',
                '        env = %s,' % script_run_env({k: v % name for k, v in BUILD_SCRIPT_ENV.get(name, {}).items()}),
                '    )']))
        projects[project] += rules
    for project, rules in projects.items():
        (ROOT / project / 'rust_crates.bzl').write_text(
            '# @generated by buck2/gen_rust.py (#4863) from Cargo\'s unit graphs.\n'
            'load("@prelude//rust:cargo_buildscript.bzl", "buildscript_run")\n\n'
            'def rust_crates():\n' + '\n'.join(rules) + '\n', newline='\n')
    print('first-party crates: %d, third-party direct: %d, third-party in the graphs: %d' % (
        len(first), sum(1 for e in third.values() if e['platforms']), len(third)))


if __name__ == '__main__':
    main(sys.argv[1:])
