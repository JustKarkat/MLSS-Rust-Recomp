#!/usr/bin/env python3
"""Differential test of crates/mlss-recomp-rt/src/interp.rs against Unicorn.

No ROM needed: random instructions + random register/memory state are run
through both the Rust interpreter (via `cargo run --example interp_diff`)
and Unicorn (ARM926 model, closest available to ARM7TDMI), then compared.

Setup:   pip install unicorn
Usage:   python3 tools/conformance/interp_diff.py [-n 20000] [--mode thumb|arm|both]
                                                   [--seed 1] [--bin PATH_TO_interp_diff]
Exit 1 on any unexplained mismatch; prints the first few with a disassembly.

Known/expected differences (ARMv5 reference vs ARMv4T target) are filtered:
  * writes to PC by LDR/POP/LDM/ALU: interworking (T bit / low PC bits) differs
    -> PC and T are not compared for those.
  * BLX / v5-only encodings: Rust says UNDEF, Unicorn executes -> skipped.
  * C flag after MUL/MULL: architecturally unpredictable on ARM7 -> ignored.
"""
import argparse, random, subprocess, sys, os, pathlib

try:
    from unicorn import *
    from unicorn.arm_const import *
except ImportError:
    sys.exit("pip install unicorn")
try:
    import capstone
except ImportError:
    capstone = None

ROOT = pathlib.Path(__file__).resolve().parents[2]
PC0 = 0x08000100
RAM_BASE, RAM_SIZE = 0x02000000, 0x40000
CODE_BASE, CODE_SIZE = 0x08000000, 0x1000
M32 = 0xFFFFFFFF

def pattern(a):
    return (((a * 2654435761) & M32) >> 13) & 0xFF

_PCACHE = {}
def pattern_bytes(base, size):
    k = (base, size)
    if k not in _PCACHE:
        _PCACHE[k] = bytes(pattern(base + i) for i in range(size))
    return _PCACHE[k]

REGS = [UC_ARM_REG_R0 + i for i in range(13)] + [UC_ARM_REG_SP, UC_ARM_REG_LR, UC_ARM_REG_PC]

def rand_regs(rng):
    regs = []
    for i in range(15):
        k = rng.random()
        if k < 0.55:
            regs.append(RAM_BASE + 0x4000 + rng.randrange(0, 0x28000))
        elif k < 0.75:
            regs.append(rng.randrange(0, 40))
        elif k < 0.85:
            regs.append(rng.choice([0, 1, 0x7FFFFFFF, 0x80000000, 0xFFFFFFFF, 0xFFFFFFFE, 0x80000001]))
        else:
            regs.append(rng.getrandbits(32))
    regs[13] = RAM_BASE + 0x8000 + (rng.randrange(0, 0x1000) & ~3)
    regs[14] = 0x08000000 + rng.randrange(0, 0x800) * 2
    return regs

THUMB_WEIGHTS = {  # top-5-bit groups -> weight, to cover all formats evenly
    **{g: 3 for g in range(0, 3)}, 3: 3, **{g: 3 for g in range(4, 8)}, 8: 6, 9: 2,
    10: 3, 11: 3, **{g: 2 for g in range(12, 16)}, 16: 2, 17: 2, 18: 2, 19: 2,
    20: 2, 21: 2, 22: 4, 23: 4, 24: 3, 25: 3, 26: 3, 27: 3, 28: 2, 30: 1,
}

def gen_thumb(rng):
    groups = list(THUMB_WEIGHTS)
    g = rng.choices(groups, [THUMB_WEIGHTS[x] for x in groups])[0]
    if g == 30:   # BL pair
        return [0xF000 | rng.getrandbits(11), 0xF800 | rng.getrandbits(11)]
    return [(g << 11) | rng.getrandbits(11)]

def gen_arm(rng):
    cls = rng.choices(["dp", "dpi", "ldr", "ldrh", "blk", "br", "mul", "swp", "psr"],
                      [8, 8, 6, 4, 4, 1, 2, 1, 2])[0]
    cond = 0xE if rng.random() < 0.8 else rng.randrange(0, 15)
    r = rng.getrandbits(28)
    if cls == "dp":   w = (r & 0x01FFFFFF) & ~(1 << 25)
    elif cls == "dpi": w = (r & 0x01FFFFFF) | (1 << 25)
    elif cls == "ldr": w = (r & 0x03FFFFFF) | (0b01 << 26)
    elif cls == "ldrh": w = (r & 0x01FFFFFF & ~(1 << 25) & ~0x60) | 0x90 | (rng.choice([1, 2, 3]) << 5)
    elif cls == "blk": w = (r & 0x01FFFFFF) | (0b100 << 25)
    elif cls == "br":  w = (r & 0x00FFFFFF) | (0b101 << 25) | (rng.getrandbits(1) << 24)
    elif cls == "mul": w = (r & 0x00FFFFFF & ~0x60) | 0x90
    elif cls == "swp": w = (0x01000090 | (rng.getrandbits(1) << 22) | (r & 0x000FF00F))
    else:  # MRS / MSR
        if rng.random() < 0.5:
            w = 0x010F0000 | (r & 0xF000)                                   # MRS cpsr
        else:                                                               # MSR cpsr_<mask>, #valid-mode
            mode = rng.choice([0x10, 0x11, 0x12, 0x13, 0x17, 0x1B, 0x1F])
            w = 0x0320F000 | (rng.choice([1, 8, 9]) << 16) | mode
    w = (cond << 28) | (w & 0x0FFFFFFF)
    if (w >> 26) & 3 == 1 and (w >> 25) & 1 and w & 0x10:   # undefined media space
        w &= ~0x10
    return [w]

def rd_is_pc(w): return ((w >> 12) & 15) == 15

def predictable(thumb, words):
    """Reject encodings whose result is UNPREDICTABLE on ARM7TDMI (so any answer is 'right')."""
    if thumb:
        w0 = words[0]
        if (w0 & 0xFF87) == 0x4700 and (w0 >> 3) & 15 != 15:      # BX: skip odd cases, see below
            pass
        if (w0 >> 11) in (24, 25) and (w0 & 0x0800) == 0:          # STMIA with base in list (ARM7 stores final base; QEMU old)
            if (w0 >> (8 & 7)) is not None and (w0 >> 0) & (1 << ((w0 >> 8) & 7)): return False
        return True
    w = words[0]
    t = (w >> 25) & 7
    if (w & 0x0FFFFFF0) == 0x012FFF10: return True                  # BX (target alignment handled in the run)
    if t in (2, 3) and not (w & (1 << 20)) and rd_is_pc(w): return False   # STR Rd=PC: stores PC+8 vs +12 (impl. defined)
    if t == 4 and not (w & (1 << 20)) and (w & 0x8000): return False       # STM {..pc}
    if t == 0 and (w & 0x90) == 0x90 and (w & 0x60) and not (w & (1 << 20)) and rd_is_pc(w): return False
    rn, rd, rm = (w >> 16) & 15, (w >> 12) & 15, w & 15
    wb = bool(w & (1 << 21)) or not (w & (1 << 24))
    if (w & 0x0DB0F000) == 0x0120F000 and (w & (1 << 16)):          # MSR cpsr with control field
        if not (w & (1 << 25)): return False                        # reg form: value unknown -> may be an invalid mode
        v = ((w & 0xFF) >> (((w >> 8) & 15) * 2)) | ((w & 0xFF) << (32 - ((w >> 8) & 15) * 2)) & M32
        if (v & 0x1F) not in (0x10, 0x11, 0x12, 0x13, 0x17, 0x1B, 0x1F): return False
    if (w & 0x0DB0F000) == 0x0160F000: return False                 # MSR spsr in System mode: unpredictable
    if t in (0, 1):
        if (w & 0x90) == 0x90 and t == 0:
            if (w & 0x60) == 0:                                   # mul / mull / swp
                if (w & 0x0FC000F0) == 0x90:                      # MUL/MLA: rd=19:16 rn=15:12 rs=11:8 rm
                    return 15 not in (rn, rd, (w >> 8) & 15, rm) and rn != rm
                if (w & 0x0F8000F0) == 0x00800090:                   # long
                    return 15 not in (rn, rd, (w >> 8) & 15, rm) and len({rn, rd, rm}) == 3
                return 15 not in (rn, rd, rm)                     # swp
            if rn == 15 and wb: return False                      # halfword transfer
            if wb and rn == rd and (w & (1 << 20)): return False
            if (w & 0x400000) == 0 and (w & 0xF00): return False
            return not (rm == 15 and not (w & 0x400000))
        opc = (w >> 21) & 15
        if (w & (1 << 20)) and rd == 15 and not (8 <= opc <= 11): return False   # exception return forms
        if not (w & (1 << 25)) and (w & 0x10) and 15 in (rn, rm, (w >> 8) & 15, rd): return False  # reg-shift w/ PC
        return True
    if t in (2, 3):
        if rn == 15 and wb: return False
        if wb and rn == rd and (w & (1 << 20)): return False
        if (w & (1 << 21)) and not (w & (1 << 24)): return False  # LDRT/STRT (translate)
        if t == 3 and rm == 15: return False
        return True
    if t == 4:
        if w & (1 << 22): return False                 # S bit (user bank / CPSR restore)
        if rn == 15: return False
        lst = w & 0xFFFF
        if lst == 0: return False                      # empty-list quirk differs between cores
        if wb and (lst >> rn) & 1: return False        # base in list with writeback: UNPREDICTABLE
        return True
    return True

def is_pc_write_special(thumb, words):
    w = words[0]
    if thumb:
        top = w >> 11
        if top in (22, 23) and (w & 0x0E00) == 0x0C00 and (w & 0x100):   # POP {..,pc}
            return True
        if top == 8 and (w & 0x0400) and (w & 0x00C0) != 0xC0 + 0 and ((w >> 7) & 1) and (w & 7) == 7:  # hi-reg op rd=pc
            return True
        return False
    rd = (w >> 12) & 0xF
    t = (w >> 25) & 7
    if t in (0, 1, 2, 3): return rd == 15
    if t == 4: return bool(w & 0x8000)
    return False

def is_bx(thumb, w):
    return (thumb and (w & 0xFF87) == 0x4700) or (not thumb and (w & 0x0FFFFFF0) == 0x012FFF10)

def is_mul(thumb, w):
    if thumb: return (w >> 6) & 0x3FF == 0b0100001101
    return (w & 0x0FC000F0) == 0x90 or (w & 0x0F8000F0) == 0x00800090

def uc_run(thumb, words, cpsr, regs):
    uc = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    uc.ctl_set_cpu_model(UC_CPU_ARM_926)
    uc.mem_map(RAM_BASE, RAM_SIZE); uc.mem_write(RAM_BASE, pattern_bytes(RAM_BASE, RAM_SIZE))
    uc.mem_map(CODE_BASE, CODE_SIZE); uc.mem_write(CODE_BASE, pattern_bytes(CODE_BASE, CODE_SIZE))
    code = b"".join(w.to_bytes(2 if thumb else 4, "little") for w in words)
    uc.mem_write(PC0, code)
    uc.reg_write(UC_ARM_REG_CPSR, cpsr)     # first: a mode change would re-bank SP/LR
    for i in range(15): uc.reg_write(REGS[i], regs[i])
    writes = {}
    def on_write(uc_, access, addr, size, value, ud):
        for i in range(size): writes[(addr + i) & M32] = (value >> (8 * i)) & 0xFF
    uc.hook_add(UC_HOOK_MEM_WRITE, on_write)
    unaligned = []
    def on_access(uc_, access, addr, size, value, ud):
        if size > 1 and addr % size: unaligned.append(addr)
    uc.hook_add(UC_HOOK_MEM_READ | UC_HOOK_MEM_WRITE, on_access)
    swi = []
    uc.hook_add(UC_HOOK_INTR, lambda u, n, d: swi.append(n))
    start = PC0 | (1 if thumb else 0)
    end = PC0 + len(code)
    try:
        uc.emu_start(start, end, count=len(words))
    except UcError as e:
        if e.errno not in (UC_ERR_FETCH_UNMAPPED,):
            return ("ERR", e.errno)
    if swi:
        w0 = words[0]
        is_swi = (thumb and (w0 >> 8) == 0xDF) or (not thumb and (w0 >> 24) & 0xF == 0xF)
        return ("SWI", None) if is_swi else ("ERR", -1)   # e.g. alignment abort: not comparable
    if unaligned: return ("UNALIGNED", None)   # ARM926 (v6-style) vs ARM7 rotate semantics differ; see unit tests
    out = [uc.reg_read(r) for r in REGS[:15]]
    pc = uc.reg_read(UC_ARM_REG_PC) & ~1
    return ("OK", out + [pc], uc.reg_read(UC_ARM_REG_CPSR), writes)

def parse_rust(line):
    f = line.split()
    if f[0] != "OK": return (f[0], None)
    regs = [int(x, 16) for x in f[1:17]]
    cpsr = int(f[17], 16)
    writes = {}
    if f[18] != "-":
        for item in f[18].split(";"):
            a, s, v = item.split("/"); a, s, v = int(a, 16), int(s), int(v, 16)
            for i in range(s): writes[(a + i) & M32] = (v >> (8 * i)) & 0xFF
    return ("OK", regs, cpsr, writes)

def disasm(thumb, words):
    if not capstone: return " ".join(f"{w:x}" for w in words)
    md = capstone.Cs(capstone.CS_ARCH_ARM, capstone.CS_MODE_THUMB if thumb else capstone.CS_MODE_ARM)
    code = b"".join(w.to_bytes(2 if thumb else 4, "little") for w in words)
    return "; ".join(f"{i.mnemonic} {i.op_str}" for i in md.disasm(code, PC0)) or f"?? {code.hex()}"

def find_bin(arg):
    if arg: return [arg]
    return ["cargo", "run", "-q", "--release", "-p", "mlss-recomp-rt", "--example", "interp_diff", "--"]

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("-n", type=int, default=20000)
    ap.add_argument("--mode", choices=["thumb", "arm", "both"], default="both")
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--bin", help="prebuilt interp_diff binary (skips cargo)")
    ap.add_argument("--show", type=int, default=8)
    a = ap.parse_args()
    rng = random.Random(a.seed)

    vecs = []
    unaligned_n = 0
    for i in range(a.n):
        thumb = a.mode == "thumb" or (a.mode == "both" and i % 2 == 0)
        words = gen_thumb(rng) if thumb else gen_arm(rng)
        regs = rand_regs(rng)
        flags = rng.getrandbits(4) << 28
        cpsr = 0x1F | flags | (0x20 if thumb else 0)
        if not predictable(thumb, words):
            continue
        ref = uc_run(thumb, words, cpsr, regs)
        if ref[0] == "UNALIGNED":
            unaligned_n += 1; continue
        if ref[0] != "OK" and ref[0] != "SWI":
            continue           # unicorn faulted (unmapped / undefined): not comparable
        vecs.append((thumb, words, cpsr, regs, ref))
    inp = "".join(
        f"{'T' if t else 'A'} {len(w)} {c:08x} {' '.join(f'{r:08x}' for r in rg)} {' '.join(f'{x:x}' for x in w)}\n"
        for t, w, c, rg, _ in vecs)
    p = subprocess.run(find_bin(a.bin), input=inp, text=True, capture_output=True, cwd=ROOT)
    if p.returncode:
        sys.exit(p.stderr)
    outs = p.stdout.strip().split("\n")
    assert len(outs) == len(vecs), f"{len(outs)} outputs for {len(vecs)} vectors"

    bad = skipped = 0
    undef_hist = {}
    for (thumb, words, cpsr, regs, ref), line in zip(vecs, outs):
        got = parse_rust(line)
        why = None
        if ref[0] == "SWI":
            if got[0] != "SWI": why = f"expected SWI, got {line}"
        elif got[0] == "UNDEF":
            skipped += 1
            if capstone:
                undef_hist[disasm(thumb, words).split()[0]] = undef_hist.get(disasm(thumb, words).split()[0], 0) + 1
            continue                             # v5-only encoding etc.
        elif got[0] != "OK":
            why = f"unexpected {line}"
        else:
            special = is_pc_write_special(thumb, words) or is_bx(thumb, words[0])
            mask = 0xF0000020 | 0x1F
            if is_mul(thumb, words[0]): mask &= ~(1 << 29)
            n = 15 if special else 16
            for r in range(n):
                if got[1][r] != ref[1][r]:
                    why = f"r{r}: rust={got[1][r]:08x} uc={ref[1][r]:08x}"; break
            if not why:
                m = mask & ~0x20 if special else mask
                if (got[2] ^ ref[2]) & m:
                    why = f"cpsr: rust={got[2]:08x} uc={ref[2]:08x}"
            if not why and got[3] != ref[3]:
                why = f"writes differ: rust={sorted(got[3].items())[:4]} uc={sorted(ref[3].items())[:4]}"
        if why:
            bad += 1
            if bad <= a.show:
                print(f"MISMATCH [{'thumb' if thumb else 'arm'}] {' '.join(f'{w:x}' for w in words)}  ({disasm(thumb, words)})")
                print(f"   {why}\n   init cpsr={cpsr:08x} regs={' '.join(f'{r:x}' for r in regs[:8])}...")
    print(f"{len(vecs)} compared, {skipped} skipped (UNDEF in rust), {unaligned_n} excluded (unaligned), {bad} mismatches")
    if undef_hist:
        print('rust-UNDEF mnemonics (should be v5-only / coprocessor / invalid):', dict(sorted(undef_hist.items(), key=lambda kv: -kv[1])))
    sys.exit(1 if bad else 0)

if __name__ == "__main__":
    main()
