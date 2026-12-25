"""Emit a test-only Clang overlay for test-ambient-handover.py --deferred."""
import json
from pathlib import Path
import sys

folder = Path(sys.argv[1]).resolve()
source = Path(__file__).resolve().parents[1] / "native/src/uishell/uishell_ambient.c"
anchor = "  uishell_ambient_receive(next, now);"
text = source.read_text()
if text.count(anchor) != 1:
    sys.exit("Offer loop changed, review the injection point")
fixture = folder / "deferred.c"
# Let the second offer connect and let the first keep drawing. Only delay
# the next observation, past the eight-second initial frame allowance.
with fixture.open("x") as output:
    output.write(text.replace(anchor, """  if(a->serial == 2 && next->media.session)
  {
    static U64 until;
    if(!until) { until = now+9000000; }
    if(now < until) { rd_request_frame_at(until); return; }
  }
""" + anchor))
with (folder / "deferred.json").open("x") as output:
    json.dump({"version": 0, "roots": [
        {"type": "file", "name": str(source), "external-contents": str(fixture)}
    ]}, output)
