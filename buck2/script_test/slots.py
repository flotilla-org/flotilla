#!/usr/bin/env python3
"""test_slots's setup (defs.bzl): prints the slots Buck hands its tests.

  slots.py SLOTS_JSON

A script rather than `python -c`: on Windows Buck's Python runs through
toolchains/share_delete.py, which takes a script's path and nothing else.
"""
import sys

with open(sys.argv[1], encoding="utf-8") as slots:
    print(slots.read())
