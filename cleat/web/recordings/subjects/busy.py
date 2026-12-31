"""Changes every row in every frame: the most a program can ask."""
import math
import sys
import time

COLS, ROWS = 100, 30
WORDS = "fn let mut match impl struct return async await where trait".split()
sys.stdout.write("\x1b[?25l")
for step in range(60):
    out = ["\x1b[H"]
    for row in range(ROWS):
        colour = [int(140 + 110 * math.cos(row / 5 + step / 8 + third * 2)) for third in range(3)]
        text = " ".join(WORDS[(row * 3 + step + i * i) % len(WORDS)] for i in range(COLS // 3))[:COLS]
        half = (row * 5 + step * 3) % COLS
        out.append("\x1b[38;2;{};{};{}m{}\x1b[48;5;{}m{}\x1b[0m".format(*colour, text[:half], 17 + row % 20, text[half:]))
        if row + 1 < ROWS:
            out.append("\r\n")
    sys.stdout.write("".join(out))
    sys.stdout.flush()
    time.sleep(0.03)
