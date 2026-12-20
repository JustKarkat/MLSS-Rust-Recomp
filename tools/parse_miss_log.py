#!/usr/bin/env python3
"""Summarise the player's stderr into an actionable miss/stuck report.

    ./target/release/mlss-player --rom mlss.gba 2> run.log      # let it run a while
    python3 tools/parse_miss_log.py run.log [--rom mlss.gba] [--top 20]

Understands the runtime's lines:
  [dispatch miss] pc=.. thumb=.. cpsr=.. lr=.. count=N
  [interp STUCK]  pc=.. instr=.. thumb=..
  [swi] SWI 0x.. has no HLE implementation
With --rom each miss PC is disassembled and mapped to the nearest dispatch-table
function so you can tell *why* it missed (RAM code vs ROM gap vs alias bug).
"""
import argparse, collections, re, sys
from mlsslib import *

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("log"); ap.add_argument("--rom"); ap.add_argument("--top", type=int, default=20)
    a = ap.parse_args()
    miss = collections.OrderedDict(); stuck = []; swis = collections.Counter(); frames = 0
    for ln in open(a.log, errors="replace"):
        m = re.search(r"\[dispatch miss\] pc=0x([0-9a-f]+) thumb=(\w+) cpsr=0x([0-9a-f]+) lr=0x([0-9a-f]+)(?: count=(\d+))?", ln)
        if m:
            pc, t, cpsr, lr = int(m[1], 16), int(m[2] in ("1", "true")), int(m[3], 16), int(m[4], 16)
            c = int(m[5] or 1)
            prev = miss.get((pc, t), (0, 0, 0))
            miss[(pc, t)] = (max(prev[0], c), cpsr, lr); continue
        m = re.search(r"\[interp STUCK\] pc=0x([0-9a-f]+) instr=(?:0x)?([0-9a-f]+) thumb=(\w+)", ln)
        if m: stuck.append((int(m[1], 16), int(m[2], 16), m[3] in ("1", "true"))); continue
        m = re.search(r"\[swi\] SWI (0x[0-9a-f]+)", ln)
        if m: swis[m[1]] += 1; continue
        if re.match(r"Frame \d+:", ln): frames += 1
    rom = load_rom(a.rom) if a.rom else None
    try: dt = DispatchTable()
    except FileNotFoundError: dt = None
    print(f"frames logged: {frames}   unique misses: {len(miss)}   stuck events: {len(stuck)}")
    def region(pc):
        return {0x02: "EWRAM", 0x03: "IWRAM", 0x08: "ROM", 0x09: "ROM", 0x0A: "ROM", 0x0B: "ROM", 0x0C: "ROM", 0x0D: "ROM"}.get(pc >> 24, f"{pc>>24:#x}xx")
    print("\n== dispatch misses (by count) ==")
    for (pc, t), (c, cpsr, lr) in sorted(miss.items(), key=lambda kv: -kv[1][0])[:a.top]:
        print(f"{pc:08x} {'thumb' if t else 'arm  '} x{c:<7} {region(pc):6} lr={lr:08x}")
        if dt and region(pc) == "ROM":
            e, d = dt.containing(pc, t)
            if e: print(f"    nearest entry: {e[3]} @ {e[0]:08x} (+{d:#x}){'  <-- inside a known function: ALIAS/alias-table gap?' if d < 0x200 else ''}")
        if rom and region(pc) == "ROM":
            try:
                md = capstone_md(bool(t))
                for ins in list(md.disasm(rom_read(rom, pc & ~1, 16), pc & ~1))[:3]:
                    print(f"      {ins.address:08x}: {ins.mnemonic} {ins.op_str}")
            except Exception as ex: print("      (disasm failed:", ex, ")")
        elif region(pc) in ("IWRAM", "EWRAM"):
            print("    RAM-resident code: expected to be interpreted (or needs a RAM-template/hook) — see docs/LOCAL_AGENT_GUIDE.md §RAM code")
    if stuck:
        print("\n== interpreter STUCK (undefined/unsupported instruction) ==")
        for pc, w, t in stuck[:a.top]:
            print(f"{pc:08x} {'thumb' if t else 'arm'} instr={w:#x}")
            if rom and region(pc) == "ROM":
                md = capstone_md(t)
                raw = rom_read(rom, pc & ~1, 2 if t else 4)
                for ins in md.disasm(raw, pc & ~1): print(f"      {ins.mnemonic} {ins.op_str}")
    if swis:
        print("\n== SWIs with no HLE =="); [print(f"{k}: {v}") for k, v in swis.most_common()]

if __name__ == "__main__": main()
