#!/usr/bin/env python3
"""Check that the runtime's derived alias flags equal the C dispatch table's.

The Rust dispatch table dropped the C table's `alias` column; the runtime
re-derives it as "not the lowest-pc entry of its (function, mode)". Run this
after regenerating either table. Exit 1 on any mismatch. No ROM needed.
"""
import sys
from mlsslib import *
dt = DispatchTable(); seen = set(); bad = []
for pc, t, al, f in dt.rows:
    derived = int((f, t) in seen); seen.add((f, t))
    if derived != al: bad.append((hex(pc), t, al, f))
print(f"{len(dt.rows)} entries, {sum(r[2] for r in dt.rows)} aliases, {len(bad)} mismatches", bad[:5])
sys.exit(1 if bad else 0)
