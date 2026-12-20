#!/usr/bin/env python3
"""Reference trace: run the real ROM in Unicorn and log every dispatch-table address reached.

    pip install unicorn
    python3 tools/ref_trace.py mlss.gba -o ref.txt [--max-insns 3000000] [--start 0x080000C0]

The recomp writes the same format when run with  MLSS_TRACE_FILE=recomp.txt
(see runtime.rs `trace_entry`). Then:  python3 tools/compare_traces.py ref.txt recomp.txt

Scope (deliberately simple): GBA memory map with zero-filled I/O (no PPU/timers/DMA/IRQ),
no BIOS. Emulation STOPS at the first SWI (printed with its number) or after --max-insns,
so the trace is a trustworthy reference only for boot/init code up to the first BIOS call.
Use it to localise *early* divergences (wrong flag, bad load, mis-dispatched alias);
for anything after the first SWI, extend `on_swi` with HLE for the calls you need.
"""
import argparse
from unicorn import *
from unicorn.arm_const import *
from mlsslib import *

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("rom"); ap.add_argument("-o", "--out", default="ref.txt")
    ap.add_argument("--max-insns", type=int, default=3_000_000)
    ap.add_argument("--start", type=lambda x: int(x, 0), default=0x080000C0)
    ap.add_argument("--max-events", type=int, default=200_000)
    a = ap.parse_args()
    rom = load_rom(a.rom)
    dt = DispatchTable()
    entries = {(r[0], r[1]) for r in dt.rows}

    uc = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    uc.ctl_set_cpu_model(UC_CPU_ARM_926)
    for base, size in [(0x00000000, 0x4000), (0x02000000, 0x40000), (0x03000000, 0x8000),
                       (0x04000000, 0x1000), (0x05000000, 0x1000), (0x06000000, 0x18000), (0x07000000, 0x1000)]:
        uc.mem_map(base, size)
    rsz = (len(rom) + 0xFFF) & ~0xFFF
    uc.mem_map(0x08000000, rsz); uc.mem_write(0x08000000, rom)
    # IWRAM top is mirrored every 32 KiB in 0x03xxxxxx
    uc.reg_write(UC_ARM_REG_CPSR, 0xD3)
    uc.reg_write(UC_ARM_REG_SP, 0x03007FE0)
    events, state = [], {"stop": "max-insns", "insns": 0}

    def on_code(u, addr, size, ud):
        state["insns"] += 1
        t = (u.reg_read(UC_ARM_REG_CPSR) >> 5) & 1
        if (addr & ~1, t) in entries:
            events.append((addr & ~1, t))
            if len(events) >= a.max_events:
                state["stop"] = "max-events"; u.emu_stop()
    def on_swi(u, intno, ud):
        pc = u.reg_read(UC_ARM_REG_PC)
        state["stop"] = f"SWI at pc~{pc:#x} (intno={intno})"; u.emu_stop()
    uc.hook_add(UC_HOOK_CODE, on_code)
    uc.hook_add(UC_HOOK_INTR, on_swi)
    try:
        uc.emu_start(a.start, 0xFFFFFFFF, count=a.max_insns)
    except UcError as e:
        state["stop"] = f"fault: {e} at pc={uc.reg_read(UC_ARM_REG_PC):#x}"
    with open(a.out, "w") as f:
        f.write(f"# ref trace; stop={state['stop']} insns={state['insns']}\n")
        for pc, t in events: f.write(f"{pc:08x} {t}\n")
    print(f"{len(events)} events, {state['insns']} instructions, stopped: {state['stop']} -> {a.out}")

if __name__ == "__main__": main()
