"""Katzensteg's Buck macros, for katzensteg/BUCK."""

load("//buck2/script_test:defs.bzl", "script_test")

LINUX_SYSROOT = read_config("wheelhouse", "linux_sysroot", "")
LINUX = ["prelude//os:linux"]

_SYSROOT_FLAGS = ["--sysroot", LINUX_SYSROOT] if LINUX_SYSROOT else []

def _test_env(sdl3):
    """Tests see only the environment they declare: buck/test_env.py gives
    them the pinned Zig and SDL 3 and the host's tools."""
    return ["{python}", "buck/test_env.py", "--zig", "$(location toolchains//:zig-dist)", "--sdl3", "$(location %s)" % sdl3] + _SYSROOT_FLAGS + ["--"]

# build.zig.zon's packages: (name, url, sha256). vulkan_headers is lazy, and
# only Windows builds fetch it.
ZIG_PACKAGES = [
    ("libxev", "https://github.com/rjwittams/libxev/archive/6871dcb89dbf59a391d38dd6e827f14290fbc990.tar.gz", "72e5c9222f58eb2fb7d4ae713a566cf4690b0fa6db12847060e221210d228eef"),
]

def zig_packages(name):
    """One http_file per package, and `name`: all of them in one directory."""
    for (package, url, sha256) in ZIG_PACKAGES:
        native.http_file(
            name = "zigpkg-" + package,
            urls = [url],
            sha256 = sha256,
            # `zig fetch` takes the archive type from the file name.
            out = package + ".tar.gz",
        )
    native.genrule(
        name = name,
        srcs = {package + ".tar.gz": ":zigpkg-" + package for (package, _, _) in ZIG_PACKAGES},
        out = "pkg",
        cmd = "mkdir -p $OUT && cp -L $SRCDIR/*.tar.gz $OUT/",
    )

def _zig_flags(packages, sdl3):
    return ["--zig", "$(location toolchains//:zig-dist)", "--packages", "$(location {})".format(packages), "--sdl3", "$(location {})".format(sdl3)] + _SYSROOT_FLAGS

def zig_out(name, srcs, packages, sdl3, jackstay = None, cleat = None):
    """`zig build`, installed: the genrule's output is the prefix (zig-out),
    with the build tree's absolute RUNPATHs dropped (prefix.py)."""
    flags = _zig_flags(packages, sdl3)
    if jackstay:
        flags += ["--jackstay", "$(location {})".format(jackstay)]
    if cleat:
        flags += ["--cleat", "$(location {})".format(cleat)]
    native.genrule(
        name = name,
        srcs = {"tree/" + f: f for f in srcs},
        out = "zig-out",
        cmd = " ".join(["$(exe :zig-build)"] + flags + ["--source", "$SRCDIR/tree", "--prefix", "$OUT"]) +
              " && $(exe :prefix-tool) $OUT --strip-runpaths",
        target_compatible_with = LINUX,
        visibility = ["PUBLIC"],
    )

def zig_test(name, srcs, packages, sdl3, flags = []):
    """`zig build test`, in a temporary copy of the tree; --summary all prints
    each suite's count."""
    script_test(
        name = name,
        cmd = _test_env(sdl3) + ["{python}", "buck/zig_build.py"] + _zig_flags(packages, sdl3) + flags + ["--", "test", "--summary", "all"],
        srcs = srcs,
        labels = ["zig"],
        target_compatible_with = LINUX,
    )

def image(name, srcs, zig_out):
    """The tree with a build's zig-out/ in it: the Python tests find both
    from their own path (buck/image.py)."""
    native.genrule(
        name = name,
        srcs = srcs,
        out = "katzensteg",
        cmd = "$(exe :image-tool) $SRCDIR $(location {}) $OUT".format(zig_out),
        target_compatible_with = LINUX,
    )

def python_test(name, script, image, sdl3, env = {}):
    """A scripts/katzensteg/ test, run from the image's copy."""
    script_test(
        name = name,
        cmd = _test_env(sdl3) + ["{python}", "$(location {})/scripts/katzensteg/{}".format(image, script)],
        srcs = ["buck/test_env.py", "scripts/katzensteg/" + script],
        env = env,
        labels = ["python"],
        target_compatible_with = LINUX,
    )

def prefix(name, files, sonames = [], symlinks = {}):
    """A prefix laid out by buck/prefix.py: `files` maps a path in it to a
    file or directory (any $(location ...)); `sonames` are its shared
    libraries whose SONAME becomes their file name."""
    native.genrule(
        name = name,
        out = name,
        cmd = " ".join(
            ["$(exe :prefix-tool)", "$OUT"] +
            ["{}={}".format(dest, src) for dest, src in files.items()] +
            ["--soname " + dest for dest in sonames] +
            ["--symlink {}={}".format(dest, target) for dest, target in symlinks.items()],
        ),
        target_compatible_with = LINUX,
        visibility = ["PUBLIC"],
    )
