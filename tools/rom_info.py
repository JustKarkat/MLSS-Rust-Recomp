#!/usr/bin/env python3
"""Verify a ROM dump and print the facts the recomp depends on.

    python3 tools/rom_info.py path/to/mlss.gba

Checks size (MLSS USA is 16 MiB), header fixed byte / complement checksum,
prints SHA-1/CRC32 (compare with a known-good dump yourself), game code, and
whether the dispatch table's entry points all fall inside the ROM and begin
with plausible instructions. Never copies or uploads the ROM.
"""
import sys, zlib, hashlib
from mlsslib import *

def main():
    if len(sys.argv) != 2: sys.exit(__doc__)
    rom = load_rom(sys.argv[1]); h = rom_header(rom)
    print(f"size        : {len(rom):#x} ({len(rom)/1048576:.1f} MiB)  {'OK' if len(rom)==0x1000000 else 'UNEXPECTED (MLSS USA is 0x1000000)'}")
    print(f"title/code  : {h['title']!r} / {h['game_code']} / maker {h['maker']}  version {h['version']}")
    print(f"header 0x96 : {'OK' if h['fixed96'] else 'BAD'}    complement: {'OK' if h['complement_ok'] else 'BAD'}")
    print(f"sha1        : {hashlib.sha1(rom).hexdigest()}")
    print(f"crc32       : {zlib.crc32(rom) & 0xFFFFFFFF:08x}")
    try:
        dt = DispatchTable()
    except FileNotFoundError:
        print("(dispatch table C file not found; skipping entry-point checks)"); return
    bad = [r for r in dt.rows if not (ROM_BASE <= r[0] < ROM_BASE + len(rom))]
    print(f"dispatch    : {len(dt.rows)} entries, {len(bad)} outside ROM (RAM-resident code is expected there)")
    # primary entries should not start with a run of 0x00/0xFF (padding)
    junk = 0
    for pc, t, al, f in dt.rows:
        if al or not (ROM_BASE <= pc < ROM_BASE + len(rom) - 4): continue
        w = rom_read(rom, pc, 4)
        if w in (b"\0\0\0\0", b"\xff\xff\xff\xff"): junk += 1
    print(f"primary entries pointing at 00/FF padding: {junk}  {'(suspicious: wrong ROM revision?)' if junk else 'OK'}")

if __name__ == "__main__": main()
