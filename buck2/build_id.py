"""The flotilla binaries' build id, as `:flotilla-build-id`'s command (#4884, #5004).

    build_id.py PREFIX

Writes `PREFIX+<digest>` to $OUT: the first 16 hex digits of the SHA-256 of a
listing of every file under $SRCDIR, sorted by path, one `<sha256>  ./<path>`
line each (what `find . -type f | sort | xargs sha256sum` prints). Python
rather than a shell pipeline, so the genrule runs on Windows too.
"""
import hashlib
import os
import sys
from pathlib import Path

src = Path(os.environ["SRCDIR"])
paths = sorted("./" + p.relative_to(src).as_posix() for p in src.rglob("*") if p.is_file())
listing = "".join(f"{hashlib.sha256((src / p).read_bytes()).hexdigest()}  {p}\n" for p in paths)
digest = hashlib.sha256(listing.encode()).hexdigest()[:16]
Path(os.environ["OUT"]).write_text(f"{sys.argv[1]}+{digest}\n")
