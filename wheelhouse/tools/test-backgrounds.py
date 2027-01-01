#!/usr/bin/env python3
"""Backgrounds in the app itself (docs/design/theme-backgrounds.md): each moving
one draws on a dark and a light theme, moves, and holds still when asked to;
each style of sidebar shows what is behind it where it should, and an idle
window with a still one draws nothing.

Run with WHEELHOUSE_TEST_BINARY set to the native binary, under X. With
PICTURES set to a directory, it also writes each one there.
"""
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import sys
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from png import decode_png, encode_png
from served_app import ServedApp

MOVING = ['garden', 'eddy', 'spool', 'vesper', 'copper']
SIDES = ['dark', 'light']
SIZE = (900, 600)
# The longer side of the picture whose pixels are read.
SMALL = 180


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
                    rows = list(zip(decode_png(plain[side][0])[2], decode_png(small)[2]))
                    changed = sum(a[:3] != b[:3] for before, now in rows for a, b in zip(before, now))
                    self.assertGreater(changed, SMALL*len(rows)//5, 'it hardly shows')


# A picture no theme has the color of.
LOUD = (255, 0, 255)
PART = 'part "sidebar" "through" '
STYLES = {
    'flat': 'sidebar "flat"\npart "sidebar" "solid"',
    'background': 'sidebar "background"\n' + PART + 'tint=0.3',
    'cards': 'sidebar "cards"\n' + PART + 'tint=0.94 blur=2',
    'floating': 'sidebar "floating"\n' + PART + 'tint=0.55 blur=2',
}
SIDEBAR = (0, 40, 190, SIZE[1] - 20)


class Styled(ServedApp):
    """One run of the app in a theme whose sidebar is `style`, over LOUD."""

    def runTest(self):
        pass

    def __init__(self, side, style, user=''):
        super().__init__()
        self.side, self.style, self.user = side, style, user

    def take(self):
        """How much of the sidebar shows LOUD as it is, and how much some of it;
        then the milliseconds the app ran for in two seconds left alone."""
        self.setUp()
        try:
            home = Path(self.dir.name)/'home'
            themes = home/'.uishell/themes'
            themes.mkdir(parents=True)
            (themes/'loud.png').write_bytes(encode_png([[LOUD + (255,)]*16]*9))
            (themes/'t.kdl').write_text('theme "T" based-on="Default" {\nbackground "picture" "loud.png"\n%s\n}\n' % STYLES[self.style])
            self.env = {'HOME': str(home), 'LP_NUM_THREADS': '2'}
            self.open(None, 'theme: "T (%s)"\n%s' % (self.side.title(), self.user), size=SIZE, shows='getting_started')
            if not self.user:
                self.until('the picture', lambda: any(p[:3] == LOUD for row in decode_png(self.image(SMALL))[2] for p in row))
            time.sleep(2)
            ran = self.ran()
            time.sleep(2)
            ran = self.ran() - ran
            self.picture('sidebar-%s-%s' % (self.style, self.side))
            x0, y0, x1, y1 = SIDEBAR
            seen = [p for row in decode_png(self.image())[2][y0:y1] for p in row[x0:x1]]
            return sum(p[:3] == LOUD for p in seen)/len(seen), sum(min(p[0], p[2]) > p[1] + 3 for p in seen)/len(seen), ran
        finally:
            self.doCleanups()

    def ran(self):
        fields = Path('/proc/%d/stat' % self.app.pid).read_text().rsplit(')', 1)[1].split()
        return (int(fields[11]) + int(fields[12]))*1000/os.sysconf('SC_CLK_TCK')


class Sidebars(unittest.TestCase):
    def test_each_style_shows_the_background_where_it_should(self):
        cases = [(side, style) for side in SIDES for style in STYLES]
        with ThreadPoolExecutor(4) as pool:
            taken = dict(zip(cases, pool.map(lambda case: Styled(*case).take(), cases)))
            off = Styled('dark', 'floating', 'background: "off"\n').take()
        for (side, style), (bare, some, ran) in taken.items():
            with self.subTest(side=side, style=style):
                # As it is only in the gaps, which flat and background have none of.
                gaps = {'flat': (0, 0), 'background': (0, 0), 'cards': (.03, .2), 'floating': (.01, .05)}[style]
                self.assertTrue(gaps[0] <= bare <= gaps[1], 'bare: %.3f' % bare)
                if style == 'flat':
                    self.assertEqual(some, 0, 'a solid sidebar shows it')
                else:
                    self.assertGreater(some, .8, 'it hardly shows')
                self.assertLess(ran, 150, 'it draws while idle')
        self.assertEqual(off[:2], (0, 0), 'it shows when turned off')


if __name__ == '__main__':
    unittest.main(defaultTest=['Backgrounds', 'Sidebars'])
