"""cleat/ghostty/build.py keeps Zig's work out of buck-out on Windows (#5208).

    python3 -m unittest discover -s buck2 -p test_ghostty_build.py
"""
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

BUILD = pathlib.Path(__file__).resolve().parents[1] / "cleat" / "ghostty" / "build.py"
# Stands in for Zig: records where it was told to work, and "builds" the DLL.
ZIG = """#!{python}
import os, pathlib, sys
with open({log!r}, "a") as log:
    for path in (os.getcwd(), os.environ["ZIG_GLOBAL_CACHE_DIR"], os.environ["ZIG_LOCAL_CACHE_DIR"]):
        print(sys.argv[1], path, file=log)
if sys.argv[1] == "build":
    assert not os.path.exists("left-over"), "an earlier build's directory was reused"
    pathlib.Path("left-over").touch()
    lib = pathlib.Path(sys.argv[sys.argv.index("--prefix") + 1], "lib")
    lib.mkdir(parents=True, exist_ok=True)
    (lib / "ghostty-vt.dll").write_text("dll")
    sys.exit(int(os.environ.get("ZIG_EXIT", "0")))
"""


@unittest.skipIf(os.name == "nt", "the stand-in for zig.exe is a script")
class WindowsBuild(unittest.TestCase):
    def test_zig_works_outside_buck_out_in_the_same_clean_directory_each_time(self):
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp).resolve()
            buck_out, local, log = root / "checkout" / "buck-out", root / "local", root / "log"
            srcs, out, scratch = buck_out / "srcs", buck_out / "out", buck_out / "tmp"
            for directory in (srcs / "src", srcs / "zig", srcs / "pkg", out, scratch):
                directory.mkdir(parents=True)
            (srcs / "src" / "build.zig").touch()
            (srcs / "pkg" / "package.tar.gz").touch()
            zig = srcs / "zig" / "zig.exe"
            zig.write_text(ZIG.format(python=sys.executable, log=str(log)))
            zig.chmod(0o755)
            env = dict(os.environ, SRCDIR=str(srcs), OUT=str(out), TMP=str(scratch), LOCALAPPDATA=str(local))

            def build(zig_exit):
                log.write_text("")
                code = subprocess.run([sys.executable, BUILD, "--windows"], env=dict(env, ZIG_EXIT=zig_exit), capture_output=True).returncode
                return code, log.read_text().splitlines()

            failed, first = build("1")  # leaves its directory behind
            self.assertNotEqual(failed, 0)
            self.assertTrue(list((local / "Temp").iterdir()))
            code, second = build("0")

            self.assertEqual(code, 0)
            self.assertEqual({line.split()[0] for line in second}, {"fetch", "build"})
            for line in second:
                self.assertTrue(line.split()[1].startswith(str(local / "Temp")), line)
            self.assertEqual(list(scratch.iterdir()), [])
            self.assertEqual(second, first)
            self.assertEqual((out / "bin" / "ghostty-vt.dll").read_text(), "dll")
            self.assertEqual(list((local / "Temp").iterdir()), [], "the directory is removed")


if __name__ == "__main__":
    unittest.main()
