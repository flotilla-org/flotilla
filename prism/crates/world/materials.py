"""Emit the Slang side of the stock vertex ABI from the Rust discriminants."""
from pathlib import Path
import re
import sys

src = Path(__file__).resolve().parent / "src"
stock = src.parents[1] / "core/src/material.rs"
rust = stock.read_text() + (src / "material.rs").read_text()
offset = re.search(r"const WORLD_OFFSET: f32 = (\d+)\.;", rust)[1]
body = rust.split("pub enum Material {", 1)[1].split("}", 1)[0]
lines = ["// Generated from material.rs by materials.py. Run compile.sh.",
         f"static const float WorldOffset = {offset}.;"]
for line in body.splitlines():
    line = line.strip()
    if not line or line.startswith("//"):
        continue
    entry = re.fullmatch(r"(\w+) = (\d+),", line)
    if not entry or int(entry[2]) >= int(offset):
        sys.exit(f"Expected a stock material tag below {offset}, got {line!r}")
    lines.append(f"static const float Mat{entry[1]} = {entry[2]}.;")

for name in ("PANEL", "PLATE", "DISPLAY"):
    value = re.search(rf"const {name}: f32 = (\d+)\.;", rust)[1]
    lines.append(f"static const float Mat{name.title()} = {value}.;")

shader = src / "shaders/material.slang"
output = "\n".join(lines) + "\n"
if sys.argv[1:] == ["--check"]:
    if shader.read_text() != output:
        sys.exit("Stale material.slang. Run prism/crates/world/compile.sh")
elif not sys.argv[1:]:
    shader.write_text(output)
else:
    sys.exit("usage: materials.py [--check]")
