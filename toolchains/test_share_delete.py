"""share_delete.py runs a script as Python would, and on Windows lets the file
the script reads be replaced under it (#5156).

  python3 toolchains/test_share_delete.py

Needs rustc: Buck renames with Rust's std::fs::rename, whose replacement of an
open file differs from Python's os.replace.
"""
import os
import subprocess
import sys
import tempfile
import unittest

LAUNCHER = os.path.join(os.path.dirname(os.path.abspath(__file__)), "share_delete.py")
RENAME = "fn main() { let a: Vec<_> = std::env::args().collect(); std::fs::rename(&a[1], &a[2]).unwrap() }"
# Opens the file each way the prelude's tools do, says so, and reads it once
# told to.
READER = """
import argparse, pathlib, sys
parser = argparse.ArgumentParser()
parser.add_argument("how")
parser.add_argument("path")
args = parser.parse_args()
file = {"open": lambda p: open(p, encoding="utf-8"), "pathlib": lambda p: pathlib.Path(p).open(),
        "argparse": lambda p: argparse.FileType()(p)}[args.how](args.path)
print("open", flush=True)
sys.stdin.readline()
print(file.read(), flush=True)
"""


class ShareDelete(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = tmp.name

    def write(self, name, text):
        path = os.path.join(self.dir, name)
        with open(path, "w", encoding="utf-8") as file:
            file.write(text)
        return path

    def replaced_while_read(self, launcher, how):
        """Whether Rust's rename replaces a file a script holds open, and what
        the script then reads of it."""
        rename = os.path.join(self.dir, "rename.exe")
        if not os.path.exists(rename):
            subprocess.run(["rustc", "-o", rename, self.write("rename.rs", RENAME)], check=True)
        target, new = self.write("target.json", "old"), self.write("new.json", "new")
        command = [sys.executable, *launcher, self.write("reader.py", READER), how, target]
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as reader:
            self.assertEqual(reader.stdout.readline(), "open\n")
            replaced = subprocess.run([rename, new, target], capture_output=True).returncode == 0
            read, _ = reader.communicate("go on\n")
        with open(target, encoding="utf-8") as file:
            self.assertEqual(file.read(), "new" if replaced else "old")
        return replaced, read.strip()

    def test_a_file_a_script_reads_can_be_replaced(self):
        for how in ["open", "pathlib", "argparse"]:
            with self.subTest(how):
                self.assertEqual(self.replaced_while_read([LAUNCHER], how), (True, "old"))

    def test_windows_needs_the_launcher_for_that(self):
        # Once Python or Windows shares deletion itself, the launcher can go.
        self.assertEqual(self.replaced_while_read([], "open"), (os.name != "nt", "old"))

    def test_a_script_runs_as_under_python(self):
        self.write("beside.py", "VALUE = 7")
        script = self.write("script.py", (
            "import beside, os, sys\n"
            "print(__name__, os.path.basename(sys.argv[0]), sys.argv[1:], beside.VALUE)\n"
            "try: open('missing')\n"
            "except FileNotFoundError as e: print(e.filename)\n"
            "open(sys.argv[1], 'w').write('written')\n"
            "sys.exit(3)\n"))
        out = os.path.join(self.dir, "out")
        ran = [subprocess.run([sys.executable, *launcher, script, out, "--flag"], capture_output=True, text=True)
               for launcher in ([], [LAUNCHER])]
        self.assertEqual(ran[1].returncode, 3, ran[1].stderr)
        self.assertEqual(ran[1].stdout, ran[0].stdout)
        self.assertIn("__main__ script.py", ran[1].stdout)


if __name__ == "__main__":
    unittest.main()
