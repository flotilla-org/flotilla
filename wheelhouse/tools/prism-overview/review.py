"""Package GPU readbacks and projected hit regions for offline inspection."""

import base64
import json
import struct
import sys
import zlib
from pathlib import Path


def chunk(tag, data):
    return (
        struct.pack(">I", len(data))
        + tag
        + data
        + struct.pack(">I", zlib.crc32(tag + data))
    )


def png(raw, w, h):
    assert len(raw) == w * h * 4
    scans = b"".join(b"\0" + raw[i : i + w * 4] for i in range(0, len(raw), w * 4))
    header = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(scans))
        + chunk(b"IEND", b"")
    )


root = Path(sys.argv[1])
views = json.loads((root / "views.json").read_text())
for v in views:
    for s in v["views"]:
        path = root / s.pop("file")
        data = png(path.read_bytes(), v["width"], v["height"])
        s["image"] = "data:image/png;base64," + base64.b64encode(data).decode()
template = Path(__file__).with_name("review.html").read_text()
Path(sys.argv[2]).write_text(
    template.replace("/*DATA*/", json.dumps(views).replace("</", "<\\/"))
)
