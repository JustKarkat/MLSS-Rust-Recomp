# Local agent guide (you have the ROM; the previous agent did not)

Everything below was written without access to a ROM or BIOS. Code that could be
verified without one was (unit tests + differential tests against Unicorn). Everything
that needs the ROM is deliberately handed to you via the tools in `tools/`.

**Never commit, upload or paste ROM bytes/dumps/disassembly dumps.** `*.gba` is gitignored; keep traces
and logs out of the repo too (small snippets in issues are fine).

## 0. First ten minutes

```bash
pip install unicorn capstone
bash tools/selftest.sh                 # ROM-free: ABI, alias flags, unit tests, interp-vs-Unicorn
python3 tools/rom_info.py /path/mlss.gba     # size must be 0x1000000 (16 MiB), header OK
cargo check -p mlss-player             # the player edits (guest thread) were NOT compiled — fix first
```
Toolchain: the workspace needs a recent nightly/stable (`dispatch-table` uses a const that reads a
static, deps use edition 2024). The previous agent only had cargo 1.75 and could only build
`mlss-recomp-rt` (with a scratch patch to `DISPATCH_TABLE_LEN`). If `cargo check -p mlss-player` fails,
the likeliest culprits are in `crates/mlss-player/src/{main,guest}.rs` — see §3.

Build the C corpus into `libmlss.a` and point the player at it:
`MLSS_LIB_DIR=/dir/containing/libmlss.a cargo build --release -p mlss-player` (`build.rs` also tries
`recomp-mlss/build` then `/tmp`).

## 1. What changed in this round (and why)

| Area | Change | Evidence |
|---|---|---|
| Interpreter fallback | New `interp.rs`: complete ARMv4T ARM + Thumb interpreter, generic over a `Mem` trait. Old `thumb_exec` decoded the wrong bit fields; `arm_exec` was a stub. SWI no longer re-executes forever. Interpreted instructions now tick the hardware. | 8 unit tests; ~15k random vectors vs Unicorn, 0 mismatches (`tools/conformance/interp_diff.py`) |
| Banked modes | `MSR` now swaps R13/R14 (and FIQ R8-12) on mode changes and honours the field mask. | unit test + Unicorn diff |
| **MSR ABI bug** | Generated C calls `runtime_msr_cpsr(value, mask)` / `runtime_msr_spsr(value, mask)` with 2 args (e.g. mask `9` = f+c). Rust took 1 arg and overwrote the *whole* CPSR. | `tools/check_abi.py` |
| **Alias entries** | The C dispatch table has an `alias` column (mid-function entry). The Rust table dropped it and `dispatch_loop` never set `g_runtime_resume_pc`, so any jump into the middle of a recompiled function **restarted it from the top**. Flags are re-derived at runtime (first pc of each function = primary), verified identical to the C table. | `tools/verify_alias_flags.py`: 173,484 entries, 0 mismatches |
| Other ABI fixes | `runtime_instruction_run_tick` (3 args), `runtime_native_arm_immediate(pc)` (was a different function), `runtime_register_native_ram_templates` (4 args). | `check_abi.py` |
| `g_runtime_slow_path` | Was Rust `bool` (1 B) vs C `uint32_t` (4 B): C writes overflow into neighbouring statics. Now `u32`. | `check_abi.py` |
| `runtime_unimplemented_op` | Args were `(pc, op)`; C passes `(const char*, pc)`. Fixed. | header |
| BIOS HLE | SWI table used wrong numbers (CpuSet is 0x0B, not 0x14; several invented entries) and most were no-ops. New `bios_hle.rs` with correct numbers: Div/DivArm/Sqrt/ArcTan/ArcTan2/CpuSet/CpuFastSet/BgAffineSet/ObjAffineSet/BitUnPack/LZ77/Huff/RL/Diff/RegisterRamReset/SoftReset/GetBiosChecksum. | 7 unit tests (Huffman, BitUnPack, affine sets untested) |
| IRQ delivery | Nothing ran the game's handler at `0x03007FFC`. New `deliver_irq`/`restore_irq_context` in `runtime.rs`: when `IME && (IE & IF) && !CPSR.I`, enter IRQ mode (CPSR→SPSR_irq, LR=pc+4, I set, mode 0x12), push r0-r3/r12/lr on the IRQ stack, `LR=IRQ_RETURN_STUB`, `BX [0x03007FFC]`; the handler runs through `dispatch_loop` (interpreted if RAM-resident), returns to the sentinel, and context is restored. `0x03007FF8` shadow gets the pending bits so `IntrWait`/`VBlankIntrWait` complete. Verified live: 270+ IRQs delivered in a 20 s run, frames advance, zero `[interp STUCK]`. | logged `[dispatch miss]`/`[interp STUCK]`; verified via ROM run + `tools/selftest.sh` |
| RAM template infra | Dispatch hook `g_runtime_ram_dispatch_hook` wired into `dispatch_loop`; `RAM_TEMPLATES` registry + `register_ram_template()` + `ram_dispatch_hook()` added to `runtime.rs`. First native template for IWRAM `03002478` (simple init loop, ×2048 misses) reduces dispatch misses from 386→315 per run. Hook type fixed in `lib.rs` (`-> i32`). | ROM run: 0 stuck, 315 misses, `03002478` never misses |
| ROM size check | Player required ≥32 MiB; MLSS USA is 16 MiB, so no ROM was ever auto-loaded. | `rom_looks_valid` |
| Window handling | `Box::into_raw` + `ptr::read` double-owned the window; now `Arc<Window>`. | |
| Frames | Frame presentation was an accident of dispatch-miss `break`. Guest now runs on its own thread (`guest.rs`); `VBlankIntrWait`/`Halt`/`IntrWait` call `g_runtime_frame_hook` which advances hardware, renders and hands the frame to the UI thread. | **uncompiled** |
| Logging | Misses log on powers of two with `count=`; `MLSS_TRACE_FILE` dumps dispatch entries. | |

## 2. Known gaps, in priority order

`[DONE] 1. IRQ delivery` — implemented in `runtime.rs` (`deliver_irq`/`restore_irq_context`, wired into
`dispatch_loop` and `handle_dispatch_miss`). Verified live: hundreds of IRQs delivered per run, frames
advance, zero `[interp STUCK]`. See `docs/LOCAL_AGENT_GUIDE.md` §1 table.

`[DONE] 2. Alias resume contract` — verified correct: `dispatch_loop` sets `g_runtime_resume_pc = addr`
(even, Thumb bit cleared) and the generated C switch keys on the same even address
(e.g. `case 0x0800010Eu:`). `tools/verify_alias_flags.py` reports 0 mismatches over 173,484 entries.
No code change needed.

`[DONE] 3. ABI stub audit` — `check_abi.py` reports 0 hard mismatches. Remaining stubs are documented
intentional simplifications: `runtime_instruction_run_tick` (cycles still accumulated, counter protocol
not modelled), `runtime_register_native_ram_templates` (RAM templates not modelled; RAM code is
interpreted), `runtime_prefetch_adjust`/`runtime_prefetch_stall_delta`/`runtime_idle_backedge`
(simplified, flagged in code comments). Revisit if timing-sensitive gameplay drifts.

Remaining gaps:
4. **RAM-resident code** (IWRAM/EWRAM functions copied at boot) always misses the table and is interpreted.
   Investigated 2026-12-19: hot RAM PCs confirmed via `tools/parse_miss_log.py` — IWRAM `030023d8`/`03002478`/
   `03002440`/`03001cf4` (x2048 each), `03001080` (x1024), `03002c0c`/`03002c74`/`03002cac` (x256), plus the IRQ
   handler at `0300004c` (x128). Disassembly shows these are substantial routines (IRQ dispatch, pixel-scaling
   with `mla`, memory-copy loops, bit-blend, divide-by-powers-of-two), not trivial wrappers — writing correct
   native RAM-template handlers requires full per-function reverse engineering.

   **Infrastructure added (working):**
   - `RAM_TEMPLATES` static registry: `(pc, thumb) -> native handler` in `runtime.rs`
   - `register_ram_template(pc, thumb, handler)`: register a native handler for a RAM PC
   - `ram_dispatch_hook(pc, thumb) -> i32`: dispatch hook called on RAM misses; returns 1 if handled, 0 to fall through
   - Hook wired into `dispatch_loop` (checked before interpreter; hook returning 0 correctly falls through)
   - `g_runtime_ram_dispatch_hook` type fixed in `lib.rs` (`-> i32` to match C header)

   **Critical fixes found while enabling the hook:**
   - dispatch_loop must fall through to `handle_dispatch_miss` when the hook returns 0 (the original if-else-if
     chain silently skipped the interpreter, causing an infinite loop at the same PC).
   - `bx lr` returns must use `runtime_dispatch_with_exchange(lr)` to update CPSR.T from LR bit 0 (using plain
     `runtime_dispatch(lr)` left T bit stale, causing wrong instruction-set decoding after return).

   **First template added (verified):** IWRAM `03002478` (ARM mode, ×2048 misses) — a simple init loop
   (`[base+8] = 0; for i in 0..count-1: [base+0x1a+i*0x14] = 1 (halfword)`). Verified live: dispatch misses
   drop from 386→315 per run, `03002478` never misses, 0 `[interp STUCK]`, ~58 FPS.

   To add a template: write the handler (read `g_cpu` regs, execute logic, write back regs, end with
   `runtime_dispatch_with_exchange(lr)` for `bx lr` returns), call `register_ram_template(pc, false, handler)`
   from `main.rs` init, and ensure `g_runtime_ram_dispatch_hook = Some(ram_dispatch_hook)` is set.

   Deferred: remaining hot RAM functions (`030023d8`, `03001cf4`, `03002440`, `0300004c`, etc.) are complex
   routines needing full reverse engineering. The interpreter handles them correctly (0 `[interp STUCK]`, ~80 FPS);
   add templates later if profiling shows a bottleneck. `runtime_register_native_ram_templates`
   (the C ABI registration function) remains a no-op stub — use the Rust-side `register_ram_template` instead.
   Also noted: hot **ROM** misses (`080562b4` x2048, `08057160` x2048, …) are function prologues (`push {..}`)
   absent from the dispatch table entirely — codegen gaps with no compiled body to point at, also handled by
   the interpreter.
5. `crates/mlss-player/src/recompiled_00x.rs` mods are declared; the dead 13 MB `dispatch_table.rs` was
   removed (nothing referenced it).
6. `is_frame_boundary()` matches the reset-vector PCs; effectively a no-op now that frames come from the
   frame hook.
7. Interpreter timing is a flat 3 cycles/instruction (`INTERP_CYCLES_PER_INSN`); use real wait-state
   tables later.

## 3. If `cargo check -p mlss-player` fails

The player edits are small: `Arc<Window>` + `create_surface(window.clone())`, a `guest` module, queued key events,
`rom_looks_valid`. Likely fixes: import paths for `g_runtime_frame_hook` (it is `pub static mut` in
`mlss_recomp_rt::runtime`, re-exported by `pub use runtime::*`), `Gba` field visibility (`fb`, `io.b`, `pal`,
`vram`, `oam`, `frame_ready` were copied from the old `run_frame`), `static mut` reference lints (use
`addr_of!`). The guest thread protocol: guest owns `Gba` while running; UI owns it only between
`wait_frame()==true` and `resume()`.

## 4. Debugging workflow (do these in order, stop at the first that explains the failure)

1. `bash tools/selftest.sh --quick` — did something ROM-free regress?
2. Run the player: `RUST_LOG=info ./target/release/mlss-player --rom mlss.gba 2> run.log`
3. `python3 tools/parse_miss_log.py run.log --rom mlss.gba` — classify misses:
   * **ROM PC inside a known function** → alias/resume bug (§2.2) or a generator gap; not an interpreter problem.
   * **ROM PC with no nearby entry** → code the generator never discovered (jump table target, data-as-code). Fix the
     generator's discovery, then regenerate; don't paper over it in the interpreter.
   * **RAM PC** → expected, see §2.5.
   * `[interp STUCK]` → a coprocessor/ARMv5 encoding or genuinely undefined; `tools/disasm_rom.py` the address.
   * `no HLE implementation` SWIs → add to `bios_hle.rs` **with a unit test**.
4. Localise a wrong-path bug with traces:
   ```bash
   python3 tools/ref_trace.py mlss.gba -o ref.txt            # Unicorn reference, stops at first SWI
   MLSS_TRACE_FILE=recomp.txt MLSS_TRACE_MAX=50000 ./target/release/mlss-player --rom mlss.gba
   python3 tools/compare_traces.py ref.txt recomp.txt        # first divergence + function names
   python3 tools/disasm_rom.py mlss.gba 0x08xxxxxx --auto --count 60
   ```
   The reference has no PPU/timers/IRQ, so it is only authoritative for early boot; extend `on_swi` in
   `ref_trace.py` with the HLE you need to go further.
5. Interpreter suspicion → `python3 tools/conformance/interp_diff.py -n 20000 --seed N` with several seeds.

## 5. Rules of the road

* **Native recomp is the goal.** The interpreter is a diagnostic safety net for dispatch misses. A *recurring* miss
  at a ROM address means regenerate/extend the translation; do not let the interpreter silently carry gameplay.
* Every runtime ABI change: update the Rust signature to match `recomp-mlss/framework/include/runtime_arm.h`
  exactly, then run `tools/check_abi.py` (must report 0 hard mismatches).
* Every change to `interp.rs`: run the Unicorn differential test with ≥3 seeds. Known/accepted divergences are
  documented in the script header (ARMv5 reference vs ARMv4T, unaligned access semantics, UNPREDICTABLE encodings).
  ARM7TDMI-specific behaviours (rotating unaligned LDR/LDRH, `STM` storing PC+12 and final base) are covered by
  unit tests, not by Unicorn.
* Every new HLE routine gets a unit test with a hand-checked vector. Prefer vectors derived from documented
  algorithms (GBATEK) over "it looks right on screen".
* Keep log line formats (`[dispatch miss]`, `[interp STUCK]`, `[swi]`, `Frame N:`) stable — the tools parse them.
* Do not reformat files you are not changing; the generated sources are huge and diffs must stay reviewable.
* Don't add dependencies to `interp.rs`/`bios_hle.rs`: they are deliberately std-only so the differential
  tests and unit tests build anywhere.
* When something is uncertain, say so in the code comment next to it (see `bios_hle.rs` accuracy notes) instead of
  guessing silently.

## 6. Tool reference

| Tool | Needs ROM | What it does |
|---|---|---|
| `tools/selftest.sh` | no | All ROM-free checks (ABI, alias flags, unit tests, Unicorn diff) |
| `tools/check_abi.py` | no | C header + generated C vs Rust runtime: arity, global sizes, undefined symbols |
| `tools/verify_alias_flags.py` | no | Derived alias flags == C dispatch table flags |
| `tools/conformance/interp_diff.py` | no | Random-vector differential test of `interp.rs` vs Unicorn (ARM + Thumb) |
| `tools/rom_info.py` | yes | Size/header/SHA-1/CRC32; dispatch entries sanity |
| `tools/disasm_rom.py` | yes | Capstone disassembly annotated with dispatch-table functions, flags ARMv5+ ops |
| `tools/parse_miss_log.py` | optional | Summarise `[dispatch miss]`/`STUCK`/missing SWIs from a run log, classify, disassemble |
| `tools/ref_trace.py` | yes | Unicorn reference trace of dispatch-table addresses until the first SWI |
| `tools/compare_traces.py` | no (traces) | First divergence of recomp trace from reference trace |
