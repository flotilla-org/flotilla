"""Generate matching unsigned grid constants for a host and its Slang shaders."""
import json
from pathlib import Path
import re
import sys


def generate(source):
    values = json.loads(source.read_text())
    header = f"// Generated from {source.name} by prism/tools/grid.py.\n"
    rust = slang = header
    for key, value in values.items():
        if not re.fullmatch(r"[A-Z][A-Z0-9_]*", key) or type(value) is not int or not 0 < value < 2**32:
            raise ValueError(f"Expected an upper-case name and positive u32, got {key}={value!r}")
        rust += f"pub(super) const {key}: u32 = {value};\n"
        slang += f"static const uint {key} = {value}u;\n"
    source.with_suffix(".rs").write_text(rust)
    source.with_suffix(".slang").write_text(slang)


if __name__ == "__main__":
    generate(Path(sys.argv[1]))
