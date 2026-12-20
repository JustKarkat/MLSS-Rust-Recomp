# MLSS-Rust-Recomp — Where We Left Off

> **UPDATE (latest session): read `docs/LOCAL_AGENT_GUIDE.md` first.** The interpreter fallback is now a complete,
> Unicorn-verified ARMv4T implementation (`interp.rs`), BIOS HLE has correct SWI numbers (`bios_hle.rs`), mid-function
> dispatch aliases and the MSR ABI are fixed, and `tools/` has ROM-side diagnostics. The "Thumb interpreter stuck"
> items below are obsolete; remaining priorities (IRQ delivery, alias-resume verification, player compile check)
> are listed in the guide.


**Date:** 2026-12-18
**Goal:** Native Rust recompilation of Mario & Luigi: Superstar Saga (GBA) running via wgpu rendering + RUSST-LAUNCHER GUI. No emulation; GBA ROM code translated to Rust via c2rust and runs natively.

## Current State

The game **builds and runs** — it boots past initialization (RegisterRamReset, DISPCNT writes, EEPROM reads all work) and **renders frames at 60 FPS** (Frame 1620 logged). However, it is **stuck in a dispatch-miss loop** at PC=0x0801a434.

### What Works
- wgpu renderer shares `Instance` from App (fixes cross-instance surface incompatibility)
- Uniform buffer alignment fixed (`_pad: [f32; 2]`)
- CPSR T bit (bit 5) used for ARM/Thumb mode detection (not `pc & 1`)
- GBA hardware pointer taken after move into struct (no use-after-move)
- `dispatch_loop` no longer recurses (fixes stack overflow)
- SWI HLE implemented (SoftReset, RegisterRamReset, Halt, Stop, VBlankIntrWait)
- Frames render at 60 FPS; game progresses past boot

### Current Blocker
**Dispatch miss at PC=0x0801a434** — interpreter fallback gets stuck on `0x4700` (MOV Rd, Rs) at PC=0x0801a534.

The interpreter `thumb_exec` in `crates/mlss-recomp-rt/src/runtime.rs` uses `match op` on bits 11-15, but `0x4700` falls under `0b00100` which overlaps with `ADD rd, rn, #imm`. MOV Rd, Rs handling was just added to the `0b00100` arm but the game still loops — need to verify the fix took effect in the running binary.

Instructions still not handled that appear at PC=0x0801a434 vicinity:
- `0xbc10` (POP {R4}) — NOW HANDLED (POP handler fixed from 0xBD00 to 0xBC00)
- `0x4700` (MOV R0, R0) — handler added to `0b00100` arm via `(instr & 0xFFC0) == 0x4700`
- `0x4813` (LDR Rd, [PC, #imm8])
- `0x21f0` (MOV Rd, #imm8)
- `0x4383` (ADD Rd, Rn, Rm register-register)
- `0x8422` (STR Rd, [Rn, Rm] register offset)

### Key Files
- `crates/mlss-recomp-rt/src/runtime.rs` — `thumb_exec()` function (~line 165), `interpreter_step()`, `runtime_dispatch_miss()`. This is where the interpreter handlers live.
- `crates/mlss-player/src/main.rs` — App event loop, `run_frame()` calls `dispatch_loop()` then PPU render.
- `crates/mlss-player/src/renderer.rs` — wgpu Instance/Surface/Device/Queue, RenderPipeline.
- `crates/mlss-recomp-rt/src/runtime.rs` — `dispatch_loop()`, `runtime_dispatch()`, `runtime_dispatch_with_exchange()`, `runtime_swi()`.
- `crates/dispatch-table/src/lib.rs` — `DISPATCH_TABLE` static, 173,484 entries.
- `crates/mlss-player/src/build.rs` — Links `/tmp/libmlss.a` (15,230 translated C functions).
- `crates/mlss-player/src/recompiled_000.rs` through `recompiled_007.rs` — `extern "C"` fn declarations for ~8,800 functions.
- `/home/joshuashearussell/Documents/Experiments/russt-launcher/games/mlss.toml` — Points to mlss-player binary + ROM path.

## How to Run

```bash
cd /home/joshuashearussell/Documents/Experiments/mlss-rs
ulimit -s unlimited
PATH="/home/joshuashearussell/.cargo/bin:$PATH" cargo +nightly build --release
PATH="/home/joshuashearussell/.cargo/bin:$PATH" ./target/release/mlss-player --rom "/mnt/8tb/My Retro Games/GBA/Mario & Luigi - Superstar Saga (USA).gba"
```

Toolchain: nightly Rust (gpui 0.3 launcher needs nightly). Stable works for mlss-player itself.

## Repo
- Remote: `https://github.com/JustKarkat/MLSS-Rust-Recomp.git`
- Branch: `main` (up to date with origin)

## TODO (Next Steps)
1. Verify the MOV Rd,Rs handler (`0x4700`) actually took effect — binary may be caching old runtime.rs.
2. Add remaining Thumb instruction handlers to `thumb_exec()`: LDR PC-relative (0x48xx), STR register-offset (0x84xx), MOV #imm8 (0x20xx), ADD Rd,Rn,Rm (0x43xx), CMP, BEQ/BNE, PUSH/POP, BX, BL.
3. Implement ARM interpreter (`arm_exec` currently returns `Stuck`).
4. Handle dispatch misses until game progresses past boot to title screen.
5. Test launcher integration end-to-end (RUSST-LAUNCHER → mlss-player with ROM).
6. Verify full game boot through title screen.

## Notes for Next Agent
- Do NOT mention RUSST is a play on anyone's name (user explicitly rejected this).
- User explicitly rejected emulation and hybrid approaches — pure native recomp only.
- The interpreter uses `bus_read_u16`/`bus_read_u32`/`bus_write_u32` to read GBA memory (ROM + RAM).
- `runtime_dispatch_miss` is called from `dispatch_loop` when PC not in dispatch table; interpreter tries to step until PC re-enters table, then returns `JumpToTable`.
- `dispatch_lookup` does binary search on `DISPATCH_TABLE` sorted by `(pc, thumb)`.
- `.cargo/config.toml` is empty (was created but has no content).
