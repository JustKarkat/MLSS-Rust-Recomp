#!/usr/bin/env python3
"""Find where the recomp's dispatch trace first leaves the reference trace.

    python3 tools/compare_traces.py ref.txt recomp.txt [--window 5000]

The recomp only logs dispatch-loop entries, while the reference logs every
dispatch-table address it executes, so the recomp stream must be an *ordered
subsequence* of the reference stream. Each recomp event is searched for in the
next --window reference events; the first miss is reported with context and
function names. Only meaningful up to where the reference stopped (header of ref.txt).
"""
import argparse
from mlsslib import *

def load(p):
    ev, hdr = [], ""
    for ln in open(p):
        if ln.startswith("#"): hdr = ln.strip(); continue
        a, t = ln.split(); ev.append((int(a, 16), int(t)))
    return ev, hdr

def main():
    ap = argparse.ArgumentParser(); ap.add_argument("ref"); ap.add_argument("recomp")
    ap.add_argument("--window", type=int, default=5000)
    a = ap.parse_args()
    ref, hdr = load(a.ref); rc, _ = load(a.recomp)
    try: dt = DispatchTable()
    except FileNotFoundError: dt = None
    name = lambda e: (lambda r: r[3] if r else "?")(dt.exact(e[0], e[1])) if dt else ""
    print(f"ref: {len(ref)} events ({hdr})   recomp: {len(rc)} events")
    j = 0
    for i, e in enumerate(rc):
        k = next((x for x in range(j, min(len(ref), j + a.window)) if ref[x] == e), None)
        if k is None:
            print(f"\nDIVERGENCE at recomp event #{i}: {e[0]:08x} thumb={e[1]} ({name(e)})")
            print("  recomp context (before):")
            for x in rc[max(0, i - 5):i]: print(f"    {x[0]:08x} t={x[1]} {name(x)}")
            print(f"  reference around last match (index {j}):")
            for x in ref[j:j + 10]: print(f"    {x[0]:08x} t={x[1]} {name(x)}")
            print("  hint: disassemble the last matched function with tools/disasm_rom.py and diff its C translation.")
            raise SystemExit(1)
        j = k + 1
    print(f"OK: all {len(rc)} recomp events found in order within the reference "
          f"(reference reached index {j}/{len(ref)}).")
    if len(ref) - j > 0 and len(rc) < len(ref):
        print("note: recomp stream ended before the reference did (run longer / check where it parks).")

if __name__ == "__main__": main()
