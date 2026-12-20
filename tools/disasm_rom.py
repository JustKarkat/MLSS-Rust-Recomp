#!/usr/bin/env python3
"""Disassemble ROM code, annotated with the dispatch table. Needs: pip install capstone

    python3 tools/disasm_rom.py mlss.gba 0x080000C0 --count 40 --thumb
    python3 tools/disasm_rom.py mlss.gba 0x08123456 --count 60 --auto

--auto picks ARM/Thumb from the dispatch table entry at/below the address.
Output marks: [fn <name> +off] header, '=> alias' when the PC is a mid-function entry,
and flags every instruction capstone sees that interp.rs treats as ARMv5+/Thumb-2.
"""
import argparse
from mlsslib import *

V5_MNEMONICS = {"blx", "clz", "bkpt", "pld", "ldrd", "strd", "mcrr", "mrrc", "cbz", "cbnz", "it", "qadd", "qsub"}

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("rom"); ap.add_argument("addr", type=lambda x: int(x, 0))
    ap.add_argument("--count", type=int, default=32)
    g = ap.add_mutually_exclusive_group()
    g.add_argument("--thumb", action="store_true"); g.add_argument("--arm", action="store_true")
    g.add_argument("--auto", action="store_true")
    a = ap.parse_args()
    rom = load_rom(a.rom)
    try: dt = DispatchTable()
    except FileNotFoundError: dt = None
    thumb = a.thumb
    if a.auto and dt:
        for t in (1, 0):
            e, d = dt.containing(a.addr, t)
            if e and d < 0x400: thumb = bool(t); break
    md = capstone_md(thumb)
    size = 2 if thumb else 4
    addr = a.addr & ~1
    code = rom_read(rom, addr, min(a.count * 4, ROM_BASE + len(rom) - addr))
    n = 0
    for ins in md.disasm(code, addr):
        note = ""
        if dt:
            e = dt.exact(ins.address, thumb)
            if e: note = f"   ; [fn {e[3]}{' (alias entry)' if e[2] else ''}]"
        flag = "   ; !! ARMv5+/Thumb-2 (not on GBA)" if ins.mnemonic.split(".")[0].rstrip("lt") in V5_MNEMONICS else ""
        print(f"{ins.address:08x}:  {ins.bytes.hex():<8}  {ins.mnemonic:<8} {ins.op_str}{note}{flag}")
        n += 1
        if n >= a.count: break
    if n == 0: print("(nothing decoded — wrong mode? try --arm / --thumb)")

if __name__ == "__main__": main()
