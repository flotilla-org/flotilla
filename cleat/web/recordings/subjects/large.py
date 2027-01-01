"""A screen far larger than most places to show it in: 200 by 60."""
import sys
import time

COLS, ROWS = 200, 60
for step in range(12):
    out = ["\x1b[?25l\x1b[H"]
    for row in range(ROWS):
        line = []
        for block in range(10):
            value = (row * 7 + block * 13 + step * (block % 3)) % 100
            line.append(f"\x1b[38;5;{17 + (row + block * 3) % 200}m{row:02}.{block:02}\x1b[0m {'━' * (value // 12):<8} {value:3}% ")
        out.append("".join(line) + "\x1b[K" + ("\r\n" if row + 1 < ROWS else ""))
    sys.stdout.write("".join(out))
    sys.stdout.flush()
    time.sleep(0.15)
