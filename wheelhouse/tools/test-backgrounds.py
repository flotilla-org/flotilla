#!/usr/bin/env python3
"""The moving backgrounds in the app itself (docs/design/miniatures.md): each
draws on a dark and a light theme, moves, and holds still when asked to.

Run with WHEELHOUSE_TEST_BINARY set to the native binary, under X. With
PICTURES set to a directory, it also writes each one there.
"""
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import sys
import time
import unittest
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parent))
from served_app import ServedApp

MOVING = ['garden', 'eddy', 'spool', 'vesper', 'copper']
SIDES = ['dark', 'light']
SIZE = (900, 600)
# The longer side of the picture whose pixels are read.
SMALL = 180


def pixels(png):
    """A PNG's rows of RGB or RGBA bytes, unpacked."""
    at, data, header = 8, b'', None
    while at < len(png):
        size, kind = int.from_bytes(png[at:at + 4], 'big'), png[at + 4:at + 8]
        body = png[at + 8:at + 8 + size]
        header = body if kind == b'IHDR' else header
        data += body if kind == b'IDAT' else b''
        at += size + 12
    channels = {2: 3, 6: 4}[header[9]]
    stride = int.from_bytes(header[:4], 'big')*channels
    raw, rows, above = zlib.decompress(data), [], bytearray(stride)
    for start in range(0, len(raw), stride + 1):
        way, row = raw[start], bytearray(raw[start + 1:start + 1 + stride])
        for i in range(stride):
            left, up = row[i - channels] if i >= channels else 0, above[i]
            corner = above[i - channels] if i >= channels else 0
            if way == 1:
                row[i] = row[i] + left & 255
            elif way == 2:
                row[i] = row[i] + up & 255
            elif way == 3:
                row[i] = row[i] + (left + up)//2 & 255
            elif way == 4:
                guess = left + up - corner
                row[i] = row[i] + min((left, up, corner), key=lambda c: abs(guess - c)) & 255
        rows.append(bytes(row))
        above = row
    return rows


class Shown(ServedApp):
    """One run of the app, with `mode` from its launcher."""

    def runTest(self):
        pass

    def __init__(self, side, mode):
        super().__init__()
        self.side, self.env = side, {'WHEELHOUSE_AMBIENT': mode, 'LP_NUM_THREADS': '2'}
        self.name = side + '-' + mode.replace(':', '-')

    def take(self, plain=None):
        """A small picture, and two whole ones far enough apart that what moves
        has; taken once it is no longer `plain`."""
        self.setUp()
        try:
            self.open(None, 'theme: "Default (%s)"\ninactive_panel_dim: 0\n' % self.side.title(), size=SIZE, shows='getting_started')
            self.until('the background', lambda: self.image() != plain)
            small, first = self.image(SMALL), self.image()
            if plain:
                time.sleep(.5)
            self.picture(self.name)
            return small, first, self.image()
        finally:
            self.doCleanups()


class Backgrounds(unittest.TestCase):
    def test_each_draws_moves_and_holds_still(self):
        modes = [*MOVING, *('still:' + name for name in MOVING)]
        with ThreadPoolExecutor(4) as pool:
            plain = dict(zip(SIDES, pool.map(lambda side: Shown(side, 'off').take(), SIDES)))
            cases = [(side, mode) for side in SIDES for mode in modes]
            taken = dict(zip(cases, pool.map(lambda case: Shown(*case).take(plain[case[0]][1]), cases)))
        for side in SIDES:
            stills = {name: taken[side, 'still:' + name] for name in MOVING}
            self.assertEqual(len({small for small, *_ in stills.values()}), len(MOVING), side + ': two look the same')
            for name in MOVING:
                with self.subTest(side=side, name=name):
                    small, first, later = stills[name]
                    self.assertTrue(first == later, 'it moved while still')
                    _, first, later = taken[side, name]
                    self.assertFalse(first == later, 'it did not move')
                    rows = list(zip(pixels(plain[side][0]), pixels(small)))
                    changed = sum(a[i:i + 3] != b[i:i + 3] for a, b in rows for i in range(0, len(a), len(a)//SMALL))
                    self.assertGreater(changed, SMALL*len(rows)//5, 'it hardly shows')


if __name__ == '__main__':
    unittest.main(defaultTest='Backgrounds')
