# GBARecomp research notes (for the mlss-rs lifter)

Source studied: `.ref/gbarecomp` (cloned 2026-12-14, HEAD `95a82a4`, 839 commits,
last push 2026-12-13) plus its core submodule cloned separately to
`.ref/arm-recomp-core` (the `external/arm-recomp-core` submodule is NOT
populated by a plain clone; `src/armv4t/*.h` are 3-line shims into
`profiles/armv4t_gba/`, e.g. `src/armv4t/arm_ir.h`). Everything below is
read-only study; nothing from the repo was built or executed.

All paths in this document are relative to `.ref/gbarecomp/` unless prefixed
with `core/` (= `.ref/arm-recomp-core/`).

## 0. What it is, and scale

- A **beta static-recompilation framework for the GBA** with ~13 shipped game
  integrations (Minish Cap, Pokémon Emerald/FRLG/RS, Mario Kart Super Circuit,
  Mega Man Zero, DBZ LOG I/II/Buu's Fury, SMA2/SMA4, WarioWare Twisted,
  Shrek GBA Video). `README.md` (project table, "What it is").
- Language: **C++** (232 .cpp / 154 .h), Python tooling (83 files), a little
  C/JS/Java. Build system: **CMake** (92 KB root `CMakeLists.txt` + `cmake/`
  modules; game projects are generated CMake trees via `tools/cli.py` and
  `cmake/GbaGame.cmake`). ~73k LOC under `src/` + `tools/gba_recompile/`
  (measured with `wc -l`), 681 files total.
- License: PolyForm Noncommercial (`LICENSE`) — read for ideas, do not copy
  code. Philosophy doc: `PRINCIPLES.md` ("generated C is evidence, not
  authority: never hand-edit; fix the analyzer/emitter and regenerate").
- Layer split (`docs/ARCHITECTURE.md` "Layer separation"):
  - `src/armv4t/` — portable ARM7TDMI decoder/IR/codegen/runtime-ABI (most of
    it actually lives in the `arm-recomp-core` submodule; the GBA profile is
    `core/profiles/armv4t_gba/`).
  - `src/gba/` — GBA hardware (bus, PPU, DMA, timers, IRQ, save chips, GPIO).
  - `src/runtime/` — native dispatch, self-heal cache, host glue.
  - `src/recompile/` — the offline analyzer/emitter used by the tool.
  - `tools/gba_recompile/main.cpp` — the CLI producer (1905 lines).

## 1. Pipeline end-to-end

```
ROM + game.toml (SHA1-anchored) + optional decomp symbol overlay
  → tools/gba_recompile (main.cpp):
      1. config merge/validate (tools/gba_recompile/config.cpp)
      2. FunctionFinder discovery walk (src/recompile/function_finder.cpp)
      3. RAM code-template catalog (src/recompile/ram_templates.cpp)
      4. dispatch-table entries (src/recompile/dispatch_table_entries.cpp)
      5. per-function emission (src/recompile/emit_function.cpp,
         core/profiles/armv4t_gba/arm_codegen.cpp)
  → generated/ : recompiled_NNN.cpp shards, recompiled.h,
                 dispatch_table.cpp, symbol_map.cpp
  → normal C++ build links generated code against the shared runtime
  → at runtime: dispatch table + interpreter-bridge self-heal tier
```

- Output layout: `tools/gba_recompile/main.cpp:35-46`. Cart code is **never
  one file**: 2..64 shards, ~3000 functions/shard, functions assigned by a
  stable hash so adding a seed doesn't reshuffle every shard
  (`src/recompile/codegen_shards.h`, `stable_shard_hash` at
  `tools/gba_recompile/main.cpp:1072`). Files are written to `.tmp` and
  committed only if changed (`commit_generated_file`), so clean rebuilds stay
  incremental (`docs/BUILD_PERFORMANCE.md` context in README).
- BIOS is a **separate program** with its own table
  (`bios_dispatch_table.cpp`, `kBiosDispatchTable`) selected by `pc < 0x4000`
  in the dispatcher (`src/armv4t/runtime_arm.cpp`, `kBiosRegionEnd`).
  `runtime_dispatch` consults BIOS table first, cart table otherwise.
- The runtime can hot-swap whole "native programs" at runtime via
  `RuntimeNativeProgram { dispatch, dispatch_count, ram_templates, ... }`
  (`src/armv4t/native_program.h`) — used for multiboot images (BIOS-booted
  programs that land in EWRAM).

## 2. Discovery (`src/recompile/function_finder.{h,cpp}`)

- Unit of discovery = **(addr, mode)** keyed `(addr<<1)|thumb`
  (`function_finder.h:284`). One seed list from `[program].entry_pc`,
  `[[extra_func]]`, `[[jump_table]]` expansion, `[[code_copy]]` roots, and
  imported decomp symbols (`docs/SYMBOL_OVERLAY.md`, TSV + TOML overlay).
- Per function, a **linear walk** stops at the first unconditional
  terminator: return-shaped op (BX LR / pop {pc} / LDM {..., pc}), an
  indirect transfer, or an unconditional B (target goes to the worklist).
  A *conditional* indirect transfer seeds the fall-through explicitly
  (`function_finder.cpp:2882-2907`). Literal pools are **not** skipped:
  pool bytes get decoded as garbage and the emitter prints them as
  `/* literal: ... */` comments (`function_finder.h:15-20`).
- `end_addr` is later clamped to the next same-mode function start; the true
  extent is kept in `walk_end_addr` for the heal path
  (`function_finder.h:74-82`). Mid-function overlap between over-extending
  walks is resolved by "alias candidates": only explicitly flagged seeds
  (`resume = true`) can be rolled into a containing function as interior
  resume entries; everything else stays a real function
  (`function_finder.h:52-59`).
- **Misses are cheap, false positives are expensive** — the load-bearing
  design rule (`docs/TOML_SCHEMA.md` "False-positive policy"): a missing
  function surfaces as a loud `runtime_dispatch_miss` naming the PC; decoded
  data silently corrupts. So the finder is conservative and the TOML closes
  the gap.
- `[[data_range]]` = hard exclusion with a **hard error** if control flow ever
  enters it; the error names both the entering branch and the range
  (`docs/TOML_SCHEMA.md:226-245`, `DataRangeCollision` in
  `function_finder.h:179-187`).
- **Speculative literal-pool harvesting** (default on): a PC-relative LDR
  loading a word that "looks like a code pointer" seeds a *speculative*
  function; if its walk hits a data_range the function is silently dropped
  (the literal wasn't code) (`function_finder.h:42-59`,
  `set_speculative_literal_harvest`).
- **Callback discovery** (the hard GBA problem: function pointers stored in
  RAM/structs, passed to IRQ dispatchers): an abstract interpretation over
  small Thumb bodies tracks register *origins* and stack cells to prove which
  registers a callback preserves and to find `PUSH {lr}`-shaped address-taken
  leaves; plus a bounded "AOT scan range" config for callback pointer tables
  referenced by reachable code (`src/recompile/callback_discovery.cpp`,
  `FunctionFinder::thumb_call_effects`, `function_finder.h:145-155`).
- **Auto jump-table detection** (issue MC-HP-000, `function_finder.cpp:1063+`
  and `:2280+`): an intra-function constant tracker (`reg_const`) resolves
  `add R0,pc,#1; bx R0` interworking veneers and `mov rn,pc; bx rn`; a
  `reg_table` tracker resolves the classic Thumb `LDR rB,=table; LSL ri,#k;
  ADD ra,ri,rB; ADD pc,ra` switch; an indexed `LDR Rt,[Rb,Ri,LSL #2]` where
  the base is a tracked ROM pointer is a pending candidate; entry counts come
  from an exact `CMP Ri,#N` bound (carried across inverted guards via
  `branch_target_bounds`, `function_finder.h:303-306`), else from a walk.
  Confirmed tables' bytes are auto-registered as data. Manual tables via
  `[[jump_table]]` support formats `abs32/abs16/pcrel_thumb/pcrel_arm/
  u8_rel_thumb/u16_rel_thumb` and `entries_mode = auto` (bit 0 of the entry
  decodes the mode — needed because BX-jump tables are interworking)
  (`docs/TOML_SCHEMA.md:336-420`).

## 3. IR (`core/profiles/armv4t_gba/arm_ir.h`)

- One normalized `Instr` for both ARM and THUMB: `pc, thumb, raw, cond, op`
  (an `IrOp` enum of ~35 ops: DP set, B/BL/BX/BL_prefix/BL_suffix,
  LDR/STR family, LDM/STM, SWP, multiplies, SWI, MRS/MSR), operand structs
  (`Op2`, `MemAddress`, `BlockAddr`, `PsrTransfer`), branch fields
  (`branch_target`, `branch_link`, `branch_exchange`), and decoder-populated
  classification hints: `is_branch/is_call/is_return/is_indirect/
  is_pc_writing/is_undefined`. The emitter and finder both consume this
  struct; there is no CFG-level IR — it stays at instruction granularity and
  control flow is expressed in the emitted C.
- Cycle model is part of the IR module: `instr_cycle_base(op)`,
  `next_fetch_nonsequential(op)`, `mul_wait_cycles(...)` are the **single
  source of truth** shared by the interpreter oracle, the codegen, and the
  runtime tick helpers (`arm_ir.h:99-135`, `docs/CPU_TIMING.md`).

## 4. Emitted code shape

Per guest function → one C function (naming: decomp symbol when imported,
else `afunc_%08X` / `tfunc_%08X` per mode — `docs/TOML_SCHEMA.md:140-159`;
older docs say `fn_arm_<hex>`, that's stale). Emitted into
`void <name>(void) { ... }` with **every guest register live in a global**
`g_cpu` (`ArmCpuState`), per `tools/gba_recompile/main.cpp:1193-1206` and
`src/armv4t/runtime_arm.h:54`.

Per-instruction output (`core/profiles/armv4t_gba/arm_codegen.cpp`):

- A source comment `/* 08xxxxxx  <format_ir(Instr)> */` precedes each op
  (`emit_function.cpp:764-765`) — every emitted statement is traceable to a
  guest PC. This is what makes the whole corpus diffable/testable.
- Conditions: `if (arm_cond_passes(0xN)) { ... }` around the op
  (`arm_codegen.cpp:99-106`).
- Data-processing reads registers via `g_cpu.R[..]` with PC-operand values
  baked in statically (pc+8/pc+4 per `read_reg_expr`); results written back
  through `arm_set_nz*` flag helpers and `arm_shift_*` shifter helpers —
  **all runtime C-ABI calls**, never inlined semantics (`runtime_arm.h:9-12,
  172-192`).
- Cycles: each instruction declares a local `uint32_t _cyc_%08X`; fixed cost
  (`instr_cycle_base` + shift/PC-write surcharges) is folded at emit time,
  memory/multiply/fetch-wait costs are added at run time via
  `runtime_mem_cycles` / `runtime_mul_cycles` / `runtime_refill_cycles`, and
  the total is charged once at the instruction boundary via
  `runtime_tick(_cyc)` (`runtime_arm.h:138-170`, `docs/CPU_TIMING.md`).
  Production default is **block timing**: `uint32_t _blk` at function entry,
  charged once per block at "leaders" via `runtime_block_boundary(_blk)`;
  non-leader instructions only test the word `g_runtime_slow_path` (set by
  device stores, CPSR writes, debuggers) to regain instruction granularity
  (`arm_codegen.h:114-135`, `emit_function.cpp:252-257`,
  `runtime_arm.h:490-507`).
- Function prologue hooks: `if (g_runtime_fn_entry_hook) g_runtime_fn_entry_hook(pc);`
  in every function (observability; null = one not-taken branch) and, only
  for reviewed sites, `if (gba_mod_function_entry(pc, thumb, &g_cpu)) return;`
  (`emit_function.cpp:679-704`).

Control flow (`arm_codegen.cpp:460-960`):

- **B inside the body (backward, or to a labeled target)** → `goto L_%08X;`
  after `runtime_tick`; labels are placed at backward targets + alias entries
  (`emit_function.cpp:543-551, 729-735`). Forward in-body branches to labeled
  targets also goto, so loops split across discovery stay in one host frame.
- **B to another function** → `GBARECOMP_TAIL_CALL(name)` if the target is a
  known function, else `GBARECOMP_TAIL_DISPATCH(target)`. Natively these
  expand to `f(); return;` (gcc/clang lower to a sibling call so guest loops
  crossing functions cost no host stack); under Emscripten they become
  `__attribute__((musttail))` calls with the argument smuggled in a
  thread-local `g_runtime_tail_arg` (`runtime_arm.h:204-312`).
- **BL / Thumb BL pairs**:
  - ARM BL: `g_cpu.R[14] = link;` → set R15 → refill → tick → direct C call
    `name();` (or `runtime_dispatch(target);` for unknown targets) → after the
    callee returns: `if (g_cpu.R[15] != link) { runtime_call_cancel_return(link); return; }`
    — i.e. **returns are recognized by guest-PC equality against a pushed
    return address**, not by host frames (`arm_codegen.cpp:568-594`).
  - Thumb BL pair: `BL_prefix` stashes the high part into LR
    (`LR = (PC+4) + sext(imm11)<<12`); `BL_suffix` computes
    `target = (LR + imm11<<1) & ~1`, new LR = `(PC+2)|1`, pushes the return,
    dispatches, and applies the same post-call PC check
    (`arm_codegen.cpp:912-950`).
  - `bl next` (get-PC idiom): LR is set, **no call is emitted**
    (`arm_codegen.cpp:585-590`).
  - **Far-branch BL with provably dead link** (`link_register_dead_at`,
    `emit_function.cpp:24-189`): a ≤256-instruction scan proves the target
    overwrites LR before reading it; those BLs are lowered like B via
    `link_branch_targets`. Motivation: MKSC's per-frame main loop re-entered
    via `bl` and leaked a host call-return entry per frame until a 1024-entry
    abort (`emit_function.cpp:462-493`).
- **BX**: sets `R[15] = rm & ~1`, sets CPSR.T from bit 0 *before* ticking
  (IRQ delivery must never observe mixed state), ticks, then: if `rm == 14`
  (or the pre-scan proved a `pop {rX}; bx rX` return or an LR-alias), emit
  `if (runtime_call_should_return(pc)) return;` followed by
  `GBARECOMP_TAIL_DISPATCH_WITH_EXCHANGE(target)` — a non-matching return
  falls through to a real dispatch (`arm_codegen.cpp:892-915`). LR-alias
  tracking (`mov rX, lr` followed by `bx rX`) is a tiny linear scan in the
  emitter pre-pass (`emit_function.cpp:393-524`).
- **LDR/LDM/POP into PC** → store, refill, tick, `GBARECOMP_TAIL_DISPATCH`
  (`arm_codegen.cpp:1050-1056, 1282-1292`); LDM with S bit + PC goes through
  `runtime_exception_return` (SPSR→CPSR + bank swap).
- **SWI** → `GBARECOMP_TAIL_SWI(imm)`; the SWI op itself ticks nothing in
  generated code — the runtime charges it after masking IRQs (below).
- **Self-loop `b .`** → `return;` so the dispatcher can observe/stall the
  loop instead of recursing (`arm_codegen.cpp:585-590` region,
  `self_loop` branch).
- **Function fall-through**: after the last instruction, emit
  `g_cpu.R[15] = end; GBARECOMP_TAIL_DISPATCH(end);` — handles `end_addr`
  clipping when two callers enter a shared suffix at different points (their
  example: BIOS reset_vector and SWI 0x26 handler share code at 0x8C)
  (`emit_function.cpp:831-860`).

## 5. Mid-function resume ("alias") entries — the IRQ-return problem

GBA IRQ/SWI handlers return to *interior* instruction PCs of busy-wait loops
(`IntrWait`-style). gbarecomp's answer:

- `[[extra_func]] resume = true` marks an interior PC; `[[resume_range]]`
  declares a whole function interruptible (≤0x1000 bytes) so every aligned
  instruction after entry becomes a resume point (`docs/TOML_SCHEMA.md:162-183`).
- `static_resume_all` (**default true**, `[program]`): *every* aligned
  instruction inside every emitted body becomes a dispatch/resume entry —
  "IRQ/SWI returns and host-stack unwinds may resume at any instruction
  boundary" (`docs/TOML_SCHEMA.md:122`, implementation
  `function_finder.cpp:3360-3390`).
- Emission: each resume PC is added to `DispatchEntry` with `resume=1`
  (`dispatch_table_entries.cpp`); the dispatcher sets
  `g_runtime_resume_pc = pc` before calling the host function; the host's
  prologue does `if (g_runtime_resume_pc) switch (_resume) { case PC: goto L_PC; ... }`
  and every instruction is wrapped in `{}` so the forward goto is legal C++
  (`emit_function.cpp:645-676, 812-820`, `runtime_arm.h:445-454`).

## 6. Runtime contract (what emitted code links against)

`src/armv4t/runtime_arm.h` is the complete C ABI; principle: "these symbols
are the ONLY interface between generated output and the runtime."

- **CPU state**: `extern ArmCpuState g_cpu` — R[16], packed `cpsr` u32
  (NZCV-IF-T-mode), `banked_sp/lr/spsr[6]`, `r8_12_user[5]`, `r8_12_fiq[5]`
  (`core/profiles/armv4t_gba/cpu_state.h`, `runtime_arm_types.h`). Mode
  switches go through `runtime_msr_cpsr` / `runtime_exception_return`, which
  keep banks coherent (`runtime_arm.cpp:1606-1700`).
- **Memory**: plain `bus_read_u32/u16/u8` / `bus_write_*` bound to the active
  GbaBus at `runtime_init(bus_handle)` (`runtime_arm.h:126-136`). All guest
  loads/stores in generated code are these calls; there is no direct pointer
  access to guest memory in generated code.
- **Dispatch**: `DispatchEntry { uint32_t addr; uint8_t thumb; uint8_t
  resume; void (*fn)(void); }` (`native_program.h`). Tables are generated,
  sorted, binary-searched in `lookup_in` with a 4096-entry direct-mapped
  cache keyed `(pc>>1)^(pc>>12)^thumb` (`runtime_arm.cpp:1016-1044`).
  `dispatch_resolve` is the ordered gate chain
  (`runtime_arm.cpp:1180-1276`): suspend/trace/observer hooks → program
  dispatch (multi-image) → force-interp hook → MP2K audio-SDK hook →
  byte-verified RAM templates → user RAM dispatch hook → guarded-code
  rejection → BIOS/cart table → self-heal overlay cache → `runtime_dispatch_miss`.
- **`runtime_dispatch_miss` is not fatal** in player builds: log + interpret
  bridge + on-the-fly recompile into a persistent overlay cache; only
  `GBARECOMP_EXECUTION_PROFILE=qa-stop` builds abort on any miss
  (`PRINCIPLES.md` "Honest self-healing"). Separately, a *codegen* gap (an
  IrOp the emitter can't lower) is `runtime_unimplemented_op` and **always
  aborts** — "a codegen gap is not a dispatch miss" (`runtime_arm.h:614-622`).
  Keeping those two categories distinct is a core reliability idea.
- **IRQ** (`runtime_irq`, `runtime_arm.cpp:2005+`): full exception entry
  (bank swap, SPSR, `LR = ret+4`, `PC = 0x18`, mode IRQ, I=1), then a
  **drive-to-completion loop**: keep re-dispatching `R[15]` until an IRQ-mode
  exception return at this nest depth fires, because a SWI inside the handler
  unwinds the host C stack through the call-return cancel cascade and would
  otherwise abandon the handler mid-flight (their concrete bug: FireRed's
  VBlank handler ends with a masked IE → permanent freeze). The host call
  stack has an IRQ *floor* so handler returns can never pop interrupted
  mainline frames. `g_irq_nest_depth` distinguishes storm shapes.
- **IRQ check placement**: inside `runtime_tick`, which generated code calls
  per instruction (LLE mode) or per block (block-timing mode via
  `runtime_block_boundary`). `runtime_tick` (`src/runtime/
  runtime_bus_bridge.cpp:851+`): advances `g_runtime_cycles`, lazily
  materializes device state when the next-event horizon expires, drains DMA
  steal, then `if (bus->io().irq_pending() && !(cpsr & I)) → runtime_irq(R15)`,
  including modeled **HALT wake latency** (pump devices ~kIrqWakeDelayCycles
  before vectoring — matching the interpreter oracle; getting this wrong
  shifted the m4a sequencer phase).
- **SWI** (`swi_enter`, `runtime_arm.cpp:1872-1968`): optional BIOS-HLE hook
  consulted first (cartridge callers only, post-boot), else SVC entry
  (bank swap, SPSR, LR=ret, PC=0x08, I=1, T=0) then dispatch into the
  **recompiled BIOS** at 0x08 — no hand-written HLE by default; the LLE BIOS
  stays the oracle. Cost 3 + the SWI fetch's wait states, ticked *after*
  IRQ masking.
- **BIOS is real code**: the actual BIOS image boots, verifies the Nintendo
  logo, plays the intro, and services SWI/IRQ vectors as recompiled code
  (`docs/ARCHITECTURE.md` "BIOS as the boot path"; config: `bios/gba_bios.toml`
  — 16 KB image, 54 seeds, 12 data_ranges, 1 jump table of 43 SWI handlers).
- **Call/return ABI**: direct BL pushes the return PC on a host-side ring
  (`runtime_call_push_return`); `bx lr`/`mov pc,lr`/`pop {pc}` are host
  returns only when they match the top entry, otherwise real guest branches
  that dispatch (`runtime_arm.h:346-352`). Full/floor/eviction semantics are
  loud, and the stack is save-state serialized (`runtime_arm.h:359-369`).
- **Idle-loop elision** (`runtime_idle_backedge`,
  `runtime_arm.h:511-535`): at statically-eligible back-edges (no stores/
  calls/SWI/mode change in the body — emitter pre-scan in
  `emit_function.cpp:344-390`) the runtime proves the loop quiescent (two
  identical consecutive iterations + an unchanged `g_idle_disturb_epoch`
  bumped by every write/MMIO read/IRQ) and fast-forwards the master clock by
  whole loop periods to just before the next scheduled event. Bit-identical
  by construction; big win for VBlank busy-waits.

## 7. RAM-installed code / self-modifying code

Two mechanisms, both "verify bytes, never trust":

1. **`[[code_copy]]`** (`docs/TOML_SCHEMA.md:263-335`): a static ROM→RAM
   mapping (runtime_start/source_start/size). Functions decoded through the
   mapping read opcode bytes at the *source* address while using *runtime*
   PCs; direct CFG edges through the copy are followed with the bias
   propagated. Position-independent pieces without a fixed mapping are
   handled automatically: address-taken leaves are found by prologue shape
   (Thumb `push {...,lr}` = 0xB5xx; ARM `stmdb sp!` with no SP/PC in list,
   optionally `mov ip,sp` first), validated for 3 decodable instructions, then
   re-discovered and emitted as byte-verified **RAM templates**
   (`src/recompile/ram_templates.cpp:120-165`). Banked cartridges get
   sibling-module discovery via an exact ARM `mov rX,#mode; msr cpsr,rX`
   signature (`ram_templates.cpp:196-260`).
2. **Runtime guards** (`runtime_arm.h:232-290`, emission
   `emit_function.cpp:777-811`): a template body is emitted with
   `runtime_pc_base = "_ram_base"` (a local captured from
   `g_runtime_native_ram_base` at entry), and **before every instruction**
   the emitted code re-checks the live opcode:
   `if (!runtime_native_ram_instruction_matches(_ram_base+off, opcode, size)) { R[15]=...; GBARECOMP_TAIL_DISPATCH(...); }`
   — any self-modifying store, DMA write or debugger write makes the body
   bail to normal dispatch instead of executing stale AOT. A narrow special
   case lets a guarded AL/`MOV`/`ADD` read its imm12 field as *live data*
   (`runtime_arm_immediate`), for RAM code that patches its own constants.
   The dispatcher refuses to enter fixed-address entries whose bytes are
   mutable (`guarded_code_address`, `runtime_arm.cpp:1094+`) — unknown or
   rewritten bytes always go to the interpreter/heal tier, never stale code.

## 8. Recompiled vs hand-written split

- Generated code contains **only** translated guest code. All hardware is in
  the runtime lib; all game-specific behavior lives in config or hooks.
  `docs/ARCHITECTURE.md` "Generated code conventions" + `CLAUDE.md`
  "Implementation boundaries".
- The override surface (all keyed by exact guest PC, all opt-in, all verified
  against the ROM SHA-1):
  - `[[mod_function_hook]]` — full native replacement of one function:
    emitted guard `if (gba_mod_function_entry(pc, thumb, &g_cpu)) return;`;
    a declaration matching no static root is a **hard codegen error**
    (`docs/TOML_SCHEMA.md:200-225`).
  - `[[thumb_alu_immediate_override]]` — per-instruction-PC constant override
    callback (`runtime_thumb_alu_immediate`), for narrow enhancement patches
    (`runtime_arm.h:56-113`).
  - `g_runtime_bus_read_override` — per-instruction-PC *load value* override
    (`runtime_arm.h:65-73`).
  - `g_runtime_fn_entry_hook` — pure observability prologue on every function
    (`runtime_arm.h:427-437`).
  - `g_bios_hle_hook` / `g_bios_hle_dispatch_hook` — opt-in SWI/BIOS HLE;
    LLE remains the default and the oracle (`runtime_arm.h:570-583`).
  - `g_runtime_dispatch_observer` — read-only watcher on up to 4 exact PCs
    (used for the MP2K audio mixer entry) (`runtime_arm.h:82-90`).
- Symbol/naming import from a decomp is metadata-only and hash-gated
  (`docs/SYMBOL_OVERLAY.md`).
- Config model worth copying wholesale: per-binary TOML bound by
  `[identity].sha1` (hard abort on mismatch), overlay `--config` merge where
  the base always wins and every manual entry carries a `note` documenting
  its evidence (`docs/TOML_SCHEMA.md:436-495`).

## 9. Verification culture (transferable ideas)

- **Interpreter as offline oracle only**: decode-trace diff harnesses compare
  emitted code against the interpreter per IrOp
  (`core/.../arm_codegen.h:17-22`, `tests/codegen/gen_codegen_tests.cpp`).
  Codegen-vs-interpreter **cycle equality** is a test over the whole corpus,
  including relocated into ROM under five WAITCNT settings (`docs/CPU_TIMING.md`
  table).
- **mGBA as the pinned reference oracle** for timing/IRQ behavior, diffed via
  per-instruction fingerprint rings `{cycles, pc, cpsr, R0..R15}` aligned by
  cumulative cycle count; the first divergent fingerprint localizes the first
  real divergence (`runtime_arm.h:385-418`, `GBA_ACCURACY_BURNDOWN.md`).
- **qa-stop builds** make "fully static" falsifiable: any dispatch miss or
  interpreter bridge aborts, so CI proves coverage rather than trusting a
  zero-counter (`docs/TOML_SCHEMA.md:326-329`, `PRINCIPLES.md`).
- Generated code always carries per-instruction `/* PC IR */` comments and the
  emitter is the single shared implementation for the offline tool *and* the
  runtime self-healer, so runtime-healed overlays are fingerprint-identical
  to the static corpus (`emit_function.h:1-12`).

## 10. Known limitations / issues (from the repo itself)

- `ISSUES.md`: HP-001 (resolved) interpreter-not-load-bearing history;
  HP-002 (resolved, "good enough") presentation tearing/pacing — both about
  the host shell, not the recompiler. LP-001 BIOS intro tempo; LP-002 audio
  sample diffs vs mGBA; LP-004 open-bus prefetch latch differences;
  **LP-005: 3-cycle recomp-vs-interp skew under WAITCNT prefetch**;
  **LP-006: stale `r8_12_user` bank state** in a diff — both are examples of
  cycle/bank exactness being *hard*.
- `docs/CPU_TIMING.md` "Known differences from mGBA": **LDM/STM on cartridge
  space** burst accounting differs from pinned mGBA.
- The repo self-describes as **beta**; per-game maturity varies; netplay
  requires *complete* native dispatch coverage (a miss throws in multiplayer —
  `runtime_arm.cpp:1262-1268`), and `qa-stop` docs note "zero misses alone
  does not imply FULLY_STATIC".
- The static corpus is per-ROM-revision by construction (SHA-1-anchored TOML,
  hash-verified RAM guards) — nothing survives a different revision without
  re-review.

## 11. Apply to mlss-rs

Prioritized, concrete, referencing what gbarecomp does (paths above) and how
to map it onto `mlss-arm` (decoder/IR), `mlss-recomp` (discovery), `mlss-core`
(executors/interpreter), `mlss-gen` (build.rs emitter), `mlss-game`
(overrides).

1. **Adopt the global-CPU, `fn(pc-keyed) -> Control` emission shape instead of
   C-style tail calls.** Rust has no `musttail`; a guest loop crossing
   functions in naive `fn a() { b() }` form grows the host stack exactly like
   gbarecomp's Emscripten problem (`runtime_arm.h:204-224`). Emit each
   function as `fn(cpu: &mut Cpu) -> Control` where `Control` is
   `Fallthrough(NextPc) | Dispatch(pc) | ExchangeDispatch(pc) | Swi(imm)` and
   run ONE dispatch loop in `mlss-core`. This is strictly safer than their
   macro trick, keeps IRQ unwinding trivial, and matches their `entry->fn()`
   dispatch ABI anyway.
2. **Keep BL = real call with a guest-PC return ledger.** Copy their ABI
   verbatim: push `return_pc` on a host-side `Vec<u32>` at every direct call
   (`runtime_call_push_return`), recognize returns by `R[15] == top`
   (`runtime_call_should_return`), cancel+cascade on mismatch, and maintain an
   **IRQ floor** so handler returns never pop mainline frames
   (`runtime_arm.cpp:1450-1553`, `runtime_irq` at `:2005+`). Port
   `link_register_dead_at` (≤256-instr LR-deadness scan,
   `emit_function.cpp:24-189`) — MLSS main loops will otherwise leak ledger
   entries exactly like MKSC did.
3. **Make every interior instruction a resume/dispatch entry by default**
   (`static_resume_all`, `function_finder.cpp:3360+`). MLSS IRQ handlers
   (`IntrWait`/VBlank waits) return into loop middles constantly. In Rust, do
   not try label-goto: emit each function body as a `match resume_pc { _ =>
   body }` is impractical; instead slice bodies at resume points into
   sub-blocks *within* the same emitted `fn`, or (cheaper first cut) emit
   per-instruction entry only for a configured `resume_range` allowlist and
   fall back to their "thin wrapper sets resume_pc, host jumps to label"
   model once we have a stable `Control`-loop. Decide the block granularity
   when designing `mlss-gen`; the requirement is: IRQ return to any executed
   PC must dispatch, never miss.
4. **Put the IRQ check inside the cycle tick, not the dispatch loop.** Their
   `runtime_tick` checks `irq_pending() && !I` on every instruction and drives
   the handler to completion in a nested loop (`runtime_bus_bridge.cpp:851+`,
   `runtime_arm.cpp:2069+`). For us: `mlss-core`'s scheduler tick is the
   single IRQ gate; block-level batching can come later but must keep the
   `slow_path` escape hatch (device stores, CPSR writes force instruction
   granularity, `arm_codegen.h:114-135`). Also port the **HALT wake latency**
   modeling — it was a real correctness bug for them (comment block in
   `runtime_tick`).
5. **SWI: recompile the BIOS, don't HLE it (yet).** Mirror `bios/gba_bios.toml`:
   a second program at load 0x0 with ~54 seeds + data_ranges + the 43-entry
   SWI jump table; `runtime_swi` = SVC entry (bank swap, SPSR, I=1, PC=0x08,
   tick after masking) + dispatch. MLSS uses `IntrWait`/`VBlankIntrWait`
   heavily; HLE-ing those early hides IRQ-timing bugs. Keep an optional HLE
   hook interface for later, LLE remains the oracle
   (`swi_enter`, `runtime_arm.cpp:1872-1968`).
6. **Two distinct failure classes, both loud**: *dispatch miss* (unknown PC →
   interpret via `mlss-core` executor, record PC to a miss list that seeds the
   next build, optionally heal later) vs *codegen gap* (undecodable/unlowered
   op → abort with pc+op). Their distinction (`runtime_arm.h:614-622`,
   `PRINCIPLES.md`) plus the `qa-stop`-style strict build for CI is cheap to
   copy and prevents silently shipping interpreter fallbacks.
7. **Port the jump-table detector + CMP-bound tracker into `mlss-recomp`.**
   The pieces are small and high-value: reg-const tracker for
   `add rn,pc,#1; bx rn`, reg-table tracker for Thumb `ADD pc,ra` switches,
   indexed `LDR [rb, ri, lsl #2]` detection, `CMP #N` bound extraction
   (including across inverted guards via a branch-target map), and
   `entries_mode=auto` (bit 0 = mode) for BX tables
   (`function_finder.cpp:1063-1160, 2280-2330`). MLSS (C-gba-sdk-era code,
   mostly Thumb) uses exactly these idioms. Manual overrides in our
   build.rs config should mirror `[[jump_table]]` semantics: abs32 /
   u8_rel_thumb / u16_rel_thumb + `base` + auto mode.
8. **Hash-anchored per-ROM config with the miss-cheap/false-positive-expensive
   policy.** Encode `extra_func` / `data_range` / `jump_table` / `code_copy` /
   `resume_range` / `mod_function_hook` in a TOML/JSON consumed by
   `mlss-recomp`, bound by ROM SHA-1, with data_range collisions as a hard
   error naming origin+range, and a discovery summary
   (manual_seeds_only / discovered_by_walk) printed each build
   (`docs/TOML_SCHEMA.md` throughout). Overlay-merge semantics so a
   machine-generated symbol file composes with hand-authored entries
   (base wins).
9. **Byte-verify any RAM code; never emit fixed-address RAM bodies unguarded.**
   If MLSS copies code into EWRAM/IWRAM (BIOS-copied routines, multiboot-style
   IRQ stubs), use their pattern: emit the body against a runtime `_ram_base`
   with a per-instruction opcode guard that bails to dispatch on mismatch
   (`emit_function.cpp:777-811`, `runtime_native_ram_instruction_matches`),
   and refuse fixed entries for mutable addresses at dispatch
   (`guarded_code_address`). Until we have that, any `bx` into RAM should
   route to the interpreter — never stale AOT.
10. **Emit traceability into the generated code.** Keep their
    `/* 0x%08X  <IR> */` comment per instruction in `mlss-gen` output
    (`emit_function.cpp:764-765`) and generate a `symbol_map` (pc → name) even
    before decomp symbols exist. It costs nothing at runtime, makes every
    panic/miss report actionable, and is the substrate for future
    recomp-vs-interpreter cycle-diff tests (their `codegen_tests` +
    fingerprint-ring diffing, `docs/CPU_TIMING.md`, `runtime_arm.h:385-418`).

Bonus (build hygiene): shard the generated Rust into modules by stable hash
(2..64 shards, ~3000 functions each, `codegen_shards.h` + `stable_shard_hash`)
so `rustc` stays incremental and reviewing a diff touches few files.
