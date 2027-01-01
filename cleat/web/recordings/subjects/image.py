"""Pictures by Kitty's protocol: above the text, below it, cut and scaled."""
import base64
import math
import sys
import time
import zlib

SIDE = 160


def picture():
    """A wheel of colours that fades out at its rim."""
    for y in range(SIDE):
        for x in range(SIDE):
            dx, dy = (x - SIDE / 2) / (SIDE / 2), (y - SIDE / 2) / (SIDE / 2)
            far, turn = math.hypot(dx, dy), math.atan2(dy, dx)
            for third in range(3):
                yield int(127 + 127 * math.cos(turn - third * math.tau / 3) * min(far, 1))
            yield int(255 * max(0, min(1, (1 - far) * 8)))


def send(keys, data=b""):
    data = base64.b64encode(data).decode()
    pieces = [data[i:i + 4096] for i in range(0, len(data), 4096)] or [""]
    for i, piece in enumerate(pieces):
        more = f"m={int(i + 1 < len(pieces))}"
        sys.stdout.write(f"\x1b_G{keys + ',' if i == 0 else ''}{more};{piece}\x1b\\")


print("\x1b[2J\x1b[H An image over the text, one under it, a piece, and one scaled:\n")
send(f"a=t,f=32,o=z,s={SIDE},v={SIDE},i=7,q=2", zlib.compress(bytes(picture())))
for row in range(12):
    print(f" {row:2} " + "the quick brown fox jumps over the lazy dog " * 2)
for col, more in ((6, "c=18,r=9"), (30, "c=18,r=9,z=-1"), (54, f"x=0,y=0,w={SIDE // 2},h={SIDE // 2},c=9,r=5"), (68, "c=28,r=4")):
    sys.stdout.write(f"\x1b[4;{col}H")
    send(f"a=p,i=7,q=2,C=1,{more}")
print("\x1b[17;1H", end="")
sys.stdout.flush()
time.sleep(1.5)
