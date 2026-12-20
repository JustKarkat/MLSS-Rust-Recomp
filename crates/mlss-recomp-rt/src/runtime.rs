//! Core runtime functions — the C ABI surface the translated corpus calls.
//! Signatures mirror `framework/include/runtime_arm.h` exactly.

use std::collections::HashMap;

use crate::{
    g_cpu, g_runtime_cycles, g_runtime_fn_entry_hook, g_runtime_slow_path,
    g_runtime_resume_pc, g_runtime_tail_arg,
};
use super::cpu::ArmCpuState;
use crate::{bios_hle, interp};
use mlss_arm::Size;
use mlss_core::bus::Bus;
use mlss_gba::Gba;

// Global reference to the GBA hardware (set by mlss-player at startup)
static mut GBA_HARDWARE: Option<*mut Gba> = None;

/// Registry of native handlers for RAM-resident code.
///
/// Key: `(pc, thumb)` — the dispatch address and instruction-set state.
/// Value: a native Rust handler that implements the same logic as the
/// RAM-resident guest code and ends by calling [`runtime_dispatch`] to
/// hand control back to the dispatch loop.
///
/// Registered via [`register_ram_template`] (called from mlss-player at
/// init time). Consulted by [`g_runtime_ram_dispatch_hook`] on every
/// dispatch miss at a RAM address, before falling back to the interpreter.
static mut RAM_TEMPLATES: Option<HashMap<(u32, bool), unsafe extern "C" fn()>> = None;

/// Register a native handler for a RAM-resident function at `pc`.
///
/// Called from mlss-player during initialization, once per hot RAM function.
/// The handler is invoked instead of interpreting when the dispatch loop
/// misses at `(pc, thumb)`. It must end by calling [`runtime_dispatch`]
/// with the next dispatchable PC.
pub fn register_ram_template(pc: u32, thumb: bool, handler: unsafe extern "C" fn()) {
    unsafe {
        let map = RAM_TEMPLATES.get_or_insert_with(HashMap::new);
        map.insert((pc, thumb), handler);
    }
}

/// Dispatch hook for RAM-resident code. Called from [`dispatch_loop`] when a
/// PC misses the fixed dispatch table. If a native template is registered
/// for this `(pc, thumb)`, calls it and returns `1`; otherwise returns `0`.
///
/// The handler runs the guest function natively and ends with
/// `runtime_dispatch(next_pc)`, so control returns to the dispatch loop.
#[no_mangle]
pub extern "C" fn ram_dispatch_hook(pc: u32, thumb: u32) -> i32 {
    unsafe {
        if let Some(map) = &RAM_TEMPLATES {
            if let Some(handler) = map.get(&(pc, thumb != 0)) {
                handler();
                1
            } else {
                0
            }
        } else {
            0
        }
    }
}

/// Native RAM template for IWRAM function at 0x03002478 (ARM mode).
///
/// Disassembly:
///   03002478: sub  r1, r1, #1       ; count--
///   0300247c: mov  r2, #0
///   03002480: add  r3, r0, #0x1a    ; r3 = base + 0x1a
///   03002484: str  r2, [r0, #8]     ; [base+8] = 0
///   03002488: mov  r0, #1           ; fill value = 1
///   0300248c: strh r0, [r3], #0x14  ; [r3] = 1, r3 += 0x14
///   03002490: subs r1, r1, #1       ; count--, set flags
///   03002494: bne  #0x300248c       ; loop if count != 0
///   03002498: bx   lr               ; return
///
/// Entry: r0 = base pointer, r1 = element count
/// Exit:  r0 = 1, r1 = 0, r2 = 0, r3 = base + 0x1a + (count-1)*0x14
///        Returns via `bx lr` → dispatch to LR.
#[no_mangle]
pub extern "C" fn ram_template_03002478() {
    unsafe {
        let c = cpu();
        let base = c.R[0];
        let mut count = c.R[1].wrapping_sub(1); // sub r1, r1, #1

        // str r2, [r0, #8]  —  [base+8] = 0
        bus_write_u32(base.wrapping_add(8), 0);

        // mov r0, #1  —  fill value
        let fill: u16 = 1;

        // Loop: strh r0, [r3], #0x14 ; subs r1, r1, #1 ; bne loop
        let mut ptr = base.wrapping_add(0x1a);
        while count != 0 {
            bus_write_u16(ptr, fill);
            ptr = ptr.wrapping_add(0x14);
            count = count.wrapping_sub(1);
        }

        // Write back clobbered registers (r0-r3 are scratch; r4+ preserved by ARM ABI).
        // r0 = 1 (from mov r0, #1), r1 = 0 (after loop), r2 = 0 (from mov r2, #0).
        c.R[0] = 1;
        c.R[1] = 0;
        c.R[2] = 0;
        // r3 holds the final pointer value after the loop.
        // Note: r3 is a scratch register per AAPCS, caller must not rely on it.

        // bx lr → dispatch to LR, updating CPSR.T from LR bit 0 (like ARM bx instruction).
        let next_pc = c.R[14];
        runtime_dispatch_with_exchange(next_pc);
    }
}

/// Set the GBA hardware instance (called once at startup by mlss-player)
#[no_mangle]
pub extern "C" fn runtime_set_gba_hardware(gba: *mut Gba) {
    unsafe {
        GBA_HARDWARE = Some(gba);
    }
}

/// Get mutable reference to GBA hardware
fn gba() -> &'static mut Gba {
    unsafe {
        GBA_HARDWARE.expect("GBA hardware not initialized").as_mut().unwrap()
    }
}

// Simple return address stack for call/return prediction
static mut RETURN_STACK: [u32; 256] = [0; 256];
static mut RETURN_STACK_PTR: usize = 0;

// ===== CORE ABI FUNCTIONS =====

/// Main dispatch entry — called by translated code to jump to another function.
/// Sets PC and returns; the outer dispatch_loop picks up the new target.
#[no_mangle]
pub extern "C" fn runtime_dispatch(target_pc: u32) {
    unsafe {
        g_cpu.R[15] = target_pc;
    }
}

/// Dispatch that honors the low bit as THUMB (BX/BLX exchange).
#[no_mangle]
pub extern "C" fn runtime_dispatch_with_exchange(target_pc: u32) {
    unsafe {
        // BX: T bit = target bit 0, PC = target & !1
        g_cpu.cpsr = (g_cpu.cpsr & !(1 << 5)) | ((target_pc & 1) << 5);
        g_cpu.R[15] = target_pc & !1;
    }
}

/// Dispatch miss: interpret guest code until it re-enters the dispatch table.
///
/// Exported with the header's `void` signature; the dispatch loop uses
/// [`handle_dispatch_miss`] directly so it can tell "resolved" from "stuck".
#[no_mangle]
pub extern "C" fn runtime_dispatch_miss(addr: u32) {
    handle_dispatch_miss(addr);
}

/// Guest cycles charged per interpreted instruction (rough: ~1S+waitstates).
const INTERP_CYCLES_PER_INSN: u32 = 3;
/// Max instructions interpreted per miss before yielding back to the loop.
const INTERP_BUDGET: u32 = 200_000;
/// CPSR bit 7: IRQ disable.
const FLAG_I: u32 = 1 << 7;
/// Sentinel LR for an IRQ-dispatched handler: when the handler branches here
/// (`bx lr` with `lr = IRQ_RETURN_STUB`), we restore the interrupted context
/// and resume the guest where it was interrupted.
const IRQ_RETURN_STUB: u32 = 0xFFFF_FFF0;

/// Interpreter memory adaptor: all accesses go through the GBA bus.
struct BusMem;

impl interp::Mem for BusMem {
    fn read8(&mut self, a: u32) -> u8 { bus_read_u8(a) }
    fn read16(&mut self, a: u32) -> u16 { bus_read_u16(a) }
    fn read32(&mut self, a: u32) -> u32 { bus_read_u32(a) }
    fn write8(&mut self, a: u32, v: u8) { bus_write_u8(a, v) }
    fn write16(&mut self, a: u32, v: u16) { bus_write_u16(a, v) }
    fn write32(&mut self, a: u32, v: u32) { bus_write_u32(a, v) }
}

#[inline]
unsafe fn cpu() -> &'static mut ArmCpuState {
    &mut *std::ptr::addr_of_mut!(g_cpu)
}

static mut MISS_COUNTS: Option<std::collections::HashMap<(u32, bool), u32>> = None;

/// Count a miss; returns how many times this (pc, thumb) has now missed.
fn note_miss(addr: u32, thumb: bool) -> u32 {
    unsafe {
        let map = (*std::ptr::addr_of_mut!(MISS_COUNTS)).get_or_insert_with(Default::default);
        let c = map.entry((addr, thumb)).or_insert(0);
        *c += 1;
        *c
    }
}

/// Snapshot of miss counts, most frequent first (for host-side summaries).
pub fn miss_summary() -> Vec<(u32, bool, u32)> {
    unsafe {
        let mut v: Vec<_> = (*std::ptr::addr_of_mut!(MISS_COUNTS))
            .as_ref()
            .map(|m| m.iter().map(|(&(a, t), &c)| (a, t, c)).collect())
            .unwrap_or_default();
        v.sort_by(|a, b| b.2.cmp(&a.2));
        v
    }
}

/// Returns `true` when PC now points at dispatchable code (or the budget ran
/// out and the loop should simply call us again); `false` if the interpreter
/// hit an instruction it cannot execute (PC left on that instruction).
fn handle_dispatch_miss(raw_pc: u32) -> bool {
    unsafe {
        let thumb0 = cpu().cpsr & interp::FLAG_T != 0;
        let addr0 = raw_pc & !1;
        let n = note_miss(addr0, thumb0);
        // Log on powers of two so hot misses are visible without flooding stderr.
        if n.is_power_of_two() {
            eprintln!(
                "[dispatch miss] pc={:#010x} thumb={} cpsr={:#010x} lr={:#010x} count={} — interpreting",
                addr0, thumb0 as u8, cpu().cpsr, cpu().R[14], n
            );
        }
        cpu().R[15] = addr0;
        let mut mem = BusMem;
        for i in 0..INTERP_BUDGET {
            let thumb = cpu().cpsr & interp::FLAG_T != 0;
            let pc = cpu().R[15] & if thumb { !1 } else { !3 };
            if i > 0 && crate::dispatch_lookup(pc, thumb).is_some() {
                cpu().R[15] = pc;
                return true;
            }
            match interp::step(cpu(), &mut mem) {
                interp::Step::Next => {}
                interp::Step::Swi(n) => runtime_swi(n),
                interp::Step::Undefined(w) => {
                    eprintln!(
                        "[interp STUCK] pc={:#010x} instr={:#x} thumb={} cpsr={:#010x} — undefined/unsupported",
                        pc, w, thumb as u8, cpu().cpsr
                    );
                    cpu().R[15] = pc;
                    return false;
                }
            }
            runtime_tick(INTERP_CYCLES_PER_INSN);
            // A pending, unmasked IRQ takes priority over continued
            // interpretation: hand back to `dispatch_loop` to deliver it.
            // Check periodically so VBlank (raised by `runtime_tick`) is
            // serviced without adding a bus read to every instruction.
            if (i & 63) == 0 && cpu().cpsr & FLAG_I == 0 && irq_pending() {
                cpu().R[15] = pc;
                return true;
            }
        }
        true
    }
}

/// Check if condition passes.
unsafe fn cond_passes(cond: u32) -> bool {
    unsafe {
        let cpsr = g_cpu.cpsr;
        let n = (cpsr >> 31) & 1;
        let z = (cpsr >> 30) & 1;
        let c = (cpsr >> 29) & 1;
        let v = (cpsr >> 28) & 1;
        match cond {
            0x0 => z == 1,                                   // EQ
            0x1 => z == 0,                                   // NE
            0x2 => c == 1,                                   // CS
            0x3 => c == 0,                                   // CC
            0x4 => n == 1,                                   // MI
            0x5 => n == 0,                                   // PL
            0x6 => v == 1,                                   // VS
            0x7 => v == 0,                                   // VC
            0x8 => c == 1 && z == 0,                         // HI
            0x9 => c == 0 || z == 1,                         // LS
            0xA => n == v,                                   // GE
            0xB => n != v,                                   // LT
            0xC => z == 0 && n == v,                         // GT
            0xD => z == 1 || n != v,                         // LE
            0xE => true,                                     // AL
            _ => false,
        }
    }
}

/// Per-instruction tick — advance cycle counter and process IRQs/timers/DMA
#[no_mangle]
pub extern "C" fn runtime_tick(cycles: u32) {
    unsafe {
        g_runtime_cycles = g_runtime_cycles.wrapping_add(cycles as u64);
        process_tick(cycles);
    }
}

/// Optional host callback invoked from inside Halt / IntrWait / VBlankIntrWait.
///
/// Recompiled guest code lives on the host call stack and cannot be suspended,
/// so "wait for VBlank" must run the host's frame step (advance hardware,
/// render, present, pump window events) *from inside* the SWI. When unset the
/// runtime just advances the hardware by one frame.
#[no_mangle]
pub static mut g_runtime_frame_hook: Option<extern "C" fn()> = None;

const CYCLES_PER_FRAME: u32 = 280_896;

unsafe fn frame_yield() {
    match g_runtime_frame_hook {
        Some(h) => h(),
        None => gba().sync(CYCLES_PER_FRAME),
    }
}

/// SWI: user hook first, then correct GBA BIOS HLE (see `bios_hle`).
///
/// NOTE: interrupt *delivery* to the game's handler at 0x03007FFC is not
/// implemented yet; IntrWait/VBlankIntrWait therefore yield one frame and
/// return without running the guest IRQ handler.
#[no_mangle]
pub extern "C" fn runtime_swi(swi_imm: u32) {
    unsafe {
        if let Some(hook) = crate::g_runtime_swi_hle_hook {
            if hook(swi_imm) != 0 {
                return;
            }
        }
        // Data-processing BIOS calls (Div, CpuSet, CpuFastSet, LZ77, RLUnComp,
        // BitUnPack, affine sets, ...) use the real BIOS numbering.
        if crate::bios_hle::swi(swi_imm) {
            return;
        }

        // Control-flow BIOS calls.
        match swi_imm {
            0x00 => {
                // SoftReset — reset CPU state, keep running
                let entry = cpu().R[0];
                eprintln!("[swi] SoftReset -> {:#010x}", entry);
                let mut a = 0x0300_7E00;
                while a < 0x0300_8000 {
                    bus_write_u32(a, 0);
                    a += 4;
                }
                let c = cpu();
                c.R = [0; 16];
                c.banked_sp[3] = 0x0300_7FE0; // SVC
                c.banked_sp[2] = 0x0300_7FA0; // IRQ
                c.R[13] = 0x0300_7F00; // System
                c.cpsr = 0x1F;
                c.R[15] = entry;
            }
            0x02 => {
                // Halt — wait for VBlank / IRQ
                eprintln!("[swi] Halt");
                frame_yield();
            }
            0x04 => {
                // IntrWait
                eprintln!("[swi] IntrWait");
                frame_yield();
            }
            0x05 => {
                // VBlankIntrWait
                eprintln!("[swi] VBlankIntrWait");
                frame_yield();
            }
            _ => {
                eprintln!(
                    "[swi] SWI {swi_imm:#x} has no HLE implementation (pc={:#010x}) — ignored",
                    cpu().R[15]
                );
            }
        }
    }
}

/// Call-return ledger push — called on BL
#[no_mangle]
pub extern "C" fn runtime_call_push_return(return_pc: u32) {
    unsafe {
        push_return(return_pc);
    }
}

/// Call-return ledger check — called on BX LR / POP {..,PC} (C returns int)
#[no_mangle]
pub extern "C" fn runtime_call_should_return(return_pc: u32) -> i32 {
    should_return(return_pc) as i32
}

/// Call-return ledger cancel — called on failed return prediction
#[no_mangle]
pub extern "C" fn runtime_call_cancel_return(return_pc: u32) {
    cancel_return(return_pc);
}

/// Call stack introspection (debugger surface)
#[no_mangle]
pub extern "C" fn runtime_call_stack_depth() -> u32 {
    unsafe { RETURN_STACK_PTR as u32 }
}

#[no_mangle]
pub extern "C" fn runtime_call_stack_floor() -> u32 {
    0
}

#[no_mangle]
pub extern "C" fn runtime_call_stack_data() -> *const u32 {
    unsafe { RETURN_STACK.as_ptr() }
}

/// Block boundary check — called at block boundaries for block-timing mode
#[no_mangle]
pub extern "C" fn runtime_instruction_run_block_boundary(
    block_cycles: u32,
    instr_count: *mut u64,
    cycles: u32,
) -> i32 {
    unsafe {
        if !instr_count.is_null() {
            *instr_count = (*instr_count).wrapping_add(1);
        }
        0 // don't force interpreter
    }
}

/// Per-instruction tick. C: `void (uint32_t cycles, uint64_t* counter, uint32_t remaining_after)`.
/// The counter protocol (yield accounting) is not modelled; cycles are still accumulated.
#[no_mangle]
pub extern "C" fn runtime_instruction_run_tick(cycles: u32, _counter: *mut u64, _remaining_after: u32) {
    unsafe {
        g_runtime_cycles = g_runtime_cycles.wrapping_add(cycles as u64);
    }
}

/// Memory access cycle cost — N/S access cost for the bus region of `addr`.
/// `width` is 1/2/4 bytes; `sequential` is a 0/1 flag.
#[no_mangle]
pub extern "C" fn runtime_mem_cycles(addr: u32, width: u32, sequential: u32) -> u32 {
    let region = (addr >> 24) as usize & 0xF;
    let t = unsafe { &crate::g_runtime_waits };
    // Add wait states on top of the single base cycle; the returned value is
    // the full access cost per the gbarecomp convention.
    let wait = match (width, sequential) {
        (1, 0) => t.n16[region] as u32,
        (1, _) => t.s16[region] as u32,
        (2, 0) => t.n16[region] as u32,
        (2, _) => t.s16[region] as u32,
        (4, 0) => t.n32[region] as u32,
        _ => t.s32[region] as u32,
    };
    1 + wait
}

/// Multiply cycle cost (C: rs_value, signed_variant, extra)
#[no_mangle]
pub extern "C" fn runtime_mul_cycles(rs_value: u32, signed_variant: u32, extra: u32) -> u32 {
    // ARM7TDMI: 1S + mI where m counts significant bytes of Rs (2..5).
    let _ = signed_variant;
    let _ = extra;
    let v = if rs_value == 0 { 0 } else { 32 - rs_value.leading_zeros() };
    1 + (v / 8).max(1)
}

/// Prefetch adjustment
#[no_mangle]
pub extern "C" fn runtime_prefetch_adjust(cycles: u32, _addr: u32, _pc: u32, _is_sequential: u32) -> u32 {
    cycles
}

/// Cartridge prefetch stall delta (`rwt_prefetch_stall` on the live table).
#[no_mangle]
pub extern "C" fn runtime_prefetch_stall_delta(wait: u32, pc: u32, thumb: u32) -> u32 {
    let _ = (pc, thumb);
    unsafe { &crate::g_runtime_waits };
    // Simplified: with prefetch off, a wait stalls the fetch fully.
    wait
}

/// Refill waits for an exception return (MOVS pc / LDM ^): N+S in target region.
#[no_mangle]
pub extern "C" fn runtime_exception_return_refill(target_pc: u32) -> u32 {
    let region = ((target_pc & !1) >> 24) as usize & 0xF;
    let t = unsafe { &crate::g_runtime_waits };
    t.n32[region] as u32 + t.s32[region] as u32
}

/// Pipeline refill cycles
#[no_mangle]
pub extern "C" fn runtime_refill_cycles(cycles: u32) -> u32 {
    cycles + 2 // ARM pipeline refill
}

/// MSR CPSR_<fields>: `mask` is the 4-bit fsxc field mask (the corpus passes 9
/// = flags+control). Swaps banked R13/R14 (and FIQ R8-R12) on mode changes.
#[no_mangle]
pub extern "C" fn runtime_msr_cpsr(value: u32, mask: u32) {
    unsafe { interp::msr_cpsr(cpu(), value, mask) }
}

/// MSR CPSR with an explicit bit mask (legacy helper, not in the C header).
#[no_mangle]
pub extern "C" fn runtime_msr_cpsr_flags(cpsr: u32, flags: u32) {
    unsafe {
        let new = (cpu().cpsr & !flags) | (cpsr & flags);
        interp::set_cpsr_banked(cpu(), new);
    }
}

/// MRS CPSR — read from CPSR register
#[no_mangle]
pub extern "C" fn runtime_mrs_cpsr() -> u32 {
    unsafe { g_cpu.cpsr }
}

/// MSR SPSR_<fields> for the *current mode's* SPSR slot.
#[no_mangle]
pub extern "C" fn runtime_msr_spsr(value: u32, mask: u32) {
    unsafe { interp::msr_spsr(cpu(), value, mask) }
}

/// MRS SPSR — current mode's SPSR
#[no_mangle]
pub extern "C" fn runtime_mrs_spsr() -> u32 {
    unsafe { interp::read_spsr(cpu()) }
}

/// Write the *User-mode* view of R0-R15 (LDM/STM with S=1, PC absent).
#[no_mangle]
pub extern "C" fn runtime_write_user_reg(reg: u32, value: u32) {
    unsafe {
        let c = cpu();
        let mode = c.cpsr & 0x1F;
        let privileged_bank = mode != 0x10 && mode != 0x1F;
        match reg {
            8..=12 if mode == 0x11 => c.r8_12_user[(reg - 8) as usize] = value,
            13 if privileged_bank => c.banked_sp[0] = value,
            14 if privileged_bank => c.banked_lr[0] = value,
            0..=15 => c.R[reg as usize] = value,
            _ => {}
        }
    }
}

/// Read the *User-mode* view of R0-R15.
#[no_mangle]
pub extern "C" fn runtime_read_user_reg(reg: u32) -> u32 {
    unsafe {
        let c = cpu();
        let mode = c.cpsr & 0x1F;
        let privileged_bank = mode != 0x10 && mode != 0x1F;
        match reg {
            8..=12 if mode == 0x11 => c.r8_12_user[(reg - 8) as usize],
            13 if privileged_bank => c.banked_sp[0],
            14 if privileged_bank => c.banked_lr[0],
            0..=15 => c.R[reg as usize],
            _ => 0,
        }
    }
}

/// CPSR <- SPSR (with bank swap). Used by MOVS pc,lr / LDM {..pc}^.
#[no_mangle]
pub extern "C" fn runtime_restore_cpsr_from_spsr() {
    unsafe { interp::restore_cpsr_from_spsr(cpu()) }
}

/// Exception return: CPSR <- SPSR, then PC <- `new_pc`.
#[no_mangle]
pub extern "C" fn runtime_exception_return(new_pc: u32) {
    unsafe {
        interp::restore_cpsr_from_spsr(cpu());
        let thumb = cpu().cpsr & interp::FLAG_T != 0;
        cpu().R[15] = new_pc & if thumb { !1 } else { !3 };
    }
}

/// CPSR read (legacy alias)
#[no_mangle]
pub extern "C" fn cpsr_c() -> u32 {
    unsafe { g_cpu.cpsr }
}

/// Native RAM instruction match — check if RAM instruction at addr matches opcode
#[no_mangle]
pub extern "C" fn runtime_native_ram_instruction_matches(_ram_base: u32, _opcode: u32, _size: u32) -> i32 {
    0
}

/// Native RAM instruction match masked
#[no_mangle]
pub extern "C" fn runtime_native_ram_instruction_matches_masked(
    _ram_base: u32,
    _opcode: u32,
    _mask: u32,
    _size: u32,
) -> i32 {
    0
}

/// ARM immediate decode
#[no_mangle]
pub extern "C" fn runtime_native_arm_immediate(pc: u32) -> u32 {
    // C: uint32_t runtime_native_arm_immediate(uint32_t pc) — rotated 8-bit immediate
    // (operand2 bits 11:0) of the ARM instruction currently at `pc` (RAM code that the
    // guest may have rewritten).
    let enc = bus_read_u32(pc) & 0xFFF;
    (enc & 0xFF).rotate_right(((enc >> 8) & 0xF) * 2)
}

/// Idle backedge detection — for fast-forwarding idle loops (C returns void)
#[no_mangle]
pub extern "C" fn runtime_idle_backedge(header_pc: u32) {
    let _ = header_pc;
}

/// Trace enabled? (Rust-side convenience)
#[no_mangle]
pub extern "C" fn runtime_trace_enabled() -> i32 {
    (unsafe { crate::g_runtime_trace_enabled != 0 }) as i32
}

/// Trace event hook
#[no_mangle]
pub extern "C" fn runtime_trace_event(_kind: u32, _pc: u32, _arg1: u32, _arg2: u32, _arg3: u32) {}

/// Register compiled guest instruction accounting
#[no_mangle]
pub extern "C" fn runtime_register_compiled_guest_instruction_accounting() {}

/// Register native image dependencies
#[no_mangle]
pub extern "C" fn runtime_register_native_image_dependencies() {}

/// Register native MP2K bindings
#[no_mangle]
pub extern "C" fn runtime_register_native_mp2k_bindings() {}

/// Register native RAM templates
#[no_mangle]
pub extern "C" fn runtime_register_native_ram_templates(
    _templates: *const core::ffi::c_void,
    _template_count: u32,
    _entries: *const core::ffi::c_void,
    _entry_count: u32,
) {
    // RAM templates not modelled: RAM-resident code is interpreted (see docs/LOCAL_AGENT_GUIDE.md §2.5).
}

// ===== BUS =====

#[no_mangle]
pub extern "C" fn bus_read_u32(addr: u32) -> u32 {
    gba().read(addr, Size::Word)
}

#[no_mangle]
pub extern "C" fn bus_read_u16(addr: u32) -> u16 {
    gba().read(addr, Size::Half) as u16
}

#[no_mangle]
pub extern "C" fn bus_read_u8(addr: u32) -> u8 {
    gba().read(addr, Size::Byte) as u8
}

#[no_mangle]
pub extern "C" fn bus_write_u32(addr: u32, val: u32) {
    gba().write(addr, Size::Word, val);
}

#[no_mangle]
pub extern "C" fn bus_write_u16(addr: u32, val: u16) {
    gba().write(addr, Size::Half, val as u32);
}

#[no_mangle]
pub extern "C" fn bus_write_u8(addr: u32, val: u8) {
    gba().write(addr, Size::Byte, val as u32);
}

// ===== SHIFTER HELPERS =====

#[no_mangle]
pub extern "C" fn arm_shift_lsl(v: u32, n: u32, set_carry: i32) -> u32 {
    if n == 0 {
        v
    } else if n < 32 {
        let carry = (v >> (32 - n)) & 1;
        let r = v << n;
        if set_carry != 0 {
            set_carry_out(carry);
        }
        r
    } else if n == 32 {
        if set_carry != 0 {
            set_carry_out(v & 1);
        }
        0
    } else {
        if set_carry != 0 {
            set_carry_out(0);
        }
        0
    }
}

#[no_mangle]
pub extern "C" fn arm_shift_lsr(v: u32, n: u32, set_carry: i32) -> u32 {
    if n == 0 {
        v
    } else if n < 32 {
        let carry = (v >> (n - 1)) & 1;
        let r = v >> n;
        if set_carry != 0 {
            set_carry_out(carry);
        }
        r
    } else if n == 32 {
        if set_carry != 0 {
            set_carry_out((v >> 31) & 1);
        }
        0
    } else {
        if set_carry != 0 {
            set_carry_out(0);
        }
        0
    }
}

#[no_mangle]
pub extern "C" fn arm_shift_asr(v: u32, n: u32, set_carry: i32) -> u32 {
    let sv = v as i32;
    if n == 0 {
        v
    } else if n < 32 {
        let carry = ((v >> (n - 1)) & 1) as i32;
        let r = (sv >> n) as u32;
        if set_carry != 0 {
            set_carry_out(carry as u32);
        }
        r
    } else {
        // n >= 32: result is sign fill
        if set_carry != 0 {
            set_carry_out(((sv >> 31) & 1) as u32);
        }
        if sv < 0 { 0xFFFF_FFFF } else { 0 }
    }
}

#[no_mangle]
pub extern "C" fn arm_shift_ror(v: u32, n: u32, set_carry: i32) -> u32 {
    if n == 0 {
        v
    } else {
        let n = n % 32;
        if n == 0 {
            if set_carry != 0 {
                set_carry_out((v >> 31) & 1);
            }
            v
        } else {
            let carry = (v >> (n - 1)) & 1;
            let r = v.rotate_right(n);
            if set_carry != 0 {
                set_carry_out(carry);
            }
            r
        }
    }
}

fn set_carry_out(carry: u32) {
    unsafe {
        g_cpu.cpsr = (g_cpu.cpsr & !(1 << 29)) | (carry << 29);
    }
}

// ===== FLAG UPDATERS =====

#[no_mangle]
pub extern "C" fn arm_cond_passes(cond: u32) -> i32 {
    unsafe {
        let cpsr = g_cpu.cpsr;
        let n = (cpsr >> 31) & 1;
        let z = (cpsr >> 30) & 1;
        let c = (cpsr >> 29) & 1;
        let v = (cpsr >> 28) & 1;
        let passes = match cond & 0xF {
            0x0 => z == 1,                                   // EQ
            0x1 => z == 0,                                   // NE
            0x2 => c == 1,                                   // CS
            0x3 => c == 0,                                   // CC
            0x4 => n == 1,                                   // MI
            0x5 => n == 0,                                   // PL
            0x6 => v == 1,                                   // VS
            0x7 => v == 0,                                   // VC
            0x8 => c == 1 && z == 0,                         // HI
            0x9 => c == 0 || z == 1,                         // LS
            0xA => n == v,                                   // GE
            0xB => n != v,                                   // LT
            0xC => z == 0 && n == v,                         // GT
            0xD => z == 1 || n != v,                         // LE
            0xE => true,                                     // AL
            _ => false,                                      // NV
        };
        passes as i32
    }
}

#[no_mangle]
pub extern "C" fn arm_set_nz(result: u32) {
    unsafe {
        let n = (result & (1 << 31)) != 0;
        let z = result == 0;
        g_cpu.cpsr = (g_cpu.cpsr & !(0xC000_0000)) | ((n as u32) << 31) | ((z as u32) << 30);
    }
}

/// N/Z from result, C from shifter carry (V preserved).
#[no_mangle]
pub extern "C" fn arm_set_nzc_logic(result: u32, shifter_carry: u32) {
    unsafe {
        let n = (result >> 31) & 1;
        let z = u32::from(result == 0);
        g_cpu.cpsr = (g_cpu.cpsr & !(0x7000_0000))
            | (n << 31)
            | (z << 30)
            | ((shifter_carry & 1) << 29);
    }
}

#[no_mangle]
pub extern "C" fn arm_set_nzcv_add(a: u32, b: u32, result: u32) {
    unsafe {
        let n = (result >> 31) & 1;
        let z = u32::from(result == 0);
        let c = u32::from(result < a || result < b);
        let v = u32::from((a ^ result) & (b ^ result) & (1 << 31) != 0);
        g_cpu.cpsr = (g_cpu.cpsr & !0xF000_0000)
            | (n << 31) | (z << 30) | (c << 29) | (v << 28);
    }
}

#[no_mangle]
pub extern "C" fn arm_set_nzcv_adc(a: u32, b: u32, c_in: u32, result: u32) {
    // With the carry already folded into `result` by the caller, N/Z/V are
    // derivable; C is the carry-out of (a + b + c_in) which equals
    // carry_out(a + b) when the low add didn't saturate differently — the
    // generated code computes result = a.wrapping_add(b).wrapping_add(c_in),
    // so carry-out = unsigned overflow of the full sum.
    unsafe {
        let full = a as u64 + b as u64 + c_in as u64;
        let carry = u32::from(full > 0xFFFF_FFFF);
        let n = (result >> 31) & 1;
        let z = u32::from(result == 0);
        let v = u32::from((a ^ result) & (b ^ result) & (1 << 31) != 0);
        g_cpu.cpsr = (g_cpu.cpsr & !0xF000_0000)
            | (n << 31) | (z << 30) | (carry << 29) | (v << 28);
    }
}

#[no_mangle]
pub extern "C" fn arm_set_nzcv_sub(a: u32, b: u32, result: u32) {
    unsafe {
        let carry = u32::from(a >= b); // ARM sub: C = NOT borrow
        let n = (result >> 31) & 1;
        let z = u32::from(result == 0);
        let v = u32::from((a ^ b) & (a ^ result) & (1 << 31) != 0);
        g_cpu.cpsr = (g_cpu.cpsr & !0xF000_0000)
            | (n << 31) | (z << 30) | (carry << 29) | (v << 28);
    }
}

#[no_mangle]
pub extern "C" fn arm_set_nzcv_sbc(a: u32, b: u32, c_in: u32, result: u32) {
    // result = a - b - (1 - c_in); carry = NOT borrow of the full subtract.
    unsafe {
        let borrow_in = 1 - (c_in & 1);
        let full = a as u64 - b as u64 - borrow_in as u64;
        let carry = u32::from((full >> 32) & 1 != 0); // 1 = no borrow
        let n = (result >> 31) & 1;
        let z = u32::from(result == 0);
        let v = u32::from((a ^ b) & (a ^ result) & (1 << 31) != 0);
        g_cpu.cpsr = (g_cpu.cpsr & !0xF000_0000)
            | (n << 31) | (z << 30) | (carry << 29) | (v << 28);
    }
}

/// Legacy alias (V preserved) — kept for any shard that still emits it.
#[no_mangle]
pub extern "C" fn arm_set_nzcv_logic(result: u32) {
    unsafe {
        let n = (result >> 31) & 1;
        let z = u32::from(result == 0);
        g_cpu.cpsr = (g_cpu.cpsr & !(0xC000_0000)) | (n << 31) | (z << 30);
    }
}

// ===== INTERNAL IMPLEMENTATIONS =====

fn push_return(return_pc: u32) {
    unsafe {
        if RETURN_STACK_PTR < 256 {
            RETURN_STACK[RETURN_STACK_PTR] = return_pc;
            RETURN_STACK_PTR += 1;
        } else {
            crate::g_runtime_call_return_evictions =
                crate::g_runtime_call_return_evictions.wrapping_add(1);
        }
    }
}

fn should_return(return_pc: u32) -> bool {
    unsafe {
        RETURN_STACK_PTR > 0 && RETURN_STACK[RETURN_STACK_PTR - 1] == return_pc
    }
}

fn cancel_return(return_pc: u32) {
    unsafe {
        if RETURN_STACK_PTR > 0 && RETURN_STACK[RETURN_STACK_PTR - 1] == return_pc {
            RETURN_STACK_PTR -= 1;
        }
    }
}

/// Process tick - advance hardware by cycles (delegates to Gba::sync)
pub fn process_tick(cycles: u32) {
    gba().sync(cycles);
}

/// Main dispatch loop — runs translated functions until frame boundary
pub fn dispatch_loop() {
    unsafe {
        loop {
            let pc = g_cpu.R[15];

            // Sentinel: returning from an IRQ-dispatched handler. Restore the
            // interrupted context (registers, CPSR, PC) and resume the guest.
            if pc == IRQ_RETURN_STUB {
                restore_irq_context();
                continue;
            }

            // Deliver a pending, unmasked IRQ before the next instruction.
            if deliver_irq() {
                continue;
            }

            // Use CPSR T bit (bit 5) for ARM/Thumb mode, not pc & 1.
            // After BX to Thumb code, PC is even but T=1.
            let thumb = (g_cpu.cpsr >> 5) & 1 != 0;
            let addr = pc & !1;

            trace_entry(addr, thumb);
            if let Some(hook) = g_runtime_fn_entry_hook {
                hook(addr);
            }

            if let Some((func, is_alias)) = dispatch_lookup_ex(addr, thumb) {
                // Alias entries point into the middle of a recompiled function:
                // tell its resume prologue where to continue (see runtime_arm.h
                // "Mid-function alias resume PC"). Primary entries run from the top.
                g_runtime_resume_pc = if is_alias { addr } else { 0 };
                func();
            } else {
                // RAM-resident code (IWRAM/EWRAM copied at boot) misses the
                // fixed table. If a native template is registered, run it
                // instead of interpreting.
                let hook_handled = crate::g_runtime_ram_dispatch_hook
                    .map_or(false, |hook| hook(addr, thumb as u32) != 0);
                if hook_handled {
                    continue;
                }
                if !handle_dispatch_miss(pc) {
                    break; // interpreter stuck: park so the host can report/continue
                } else {
                    continue;
                }
            }

            if g_runtime_slow_path != 0 {
                let lr = g_cpu.R[14];
                if should_return(lr) {
                    cancel_return(lr);
                    g_cpu.R[15] = lr;
                    continue;
                }
            }

            if is_frame_boundary() {
                break;
            }
        }
    }
}

/// Debug aid: with `MLSS_TRACE_FILE=path` every dispatch-loop entry is appended
/// as `<pc hex> <thumb>`; `MLSS_TRACE_MAX` (default 200000) caps the line count.
/// Unbuffered on purpose so the tail survives `panic = "abort"`. Compare against
/// a reference run with `tools/compare_traces.py`.
fn trace_entry(addr: u32, thumb: bool) {
    use std::io::Write;
    use std::sync::{atomic::{AtomicU64, Ordering}, Mutex, OnceLock};
    static SINK: OnceLock<Option<(Mutex<std::fs::File>, u64)>> = OnceLock::new();
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let sink = SINK.get_or_init(|| {
        let path = std::env::var("MLSS_TRACE_FILE").ok()?;
        let max = std::env::var("MLSS_TRACE_MAX").ok().and_then(|v| v.parse().ok()).unwrap_or(200_000);
        Some((Mutex::new(std::fs::File::create(path).ok()?), max))
    });
    if let Some((file, max)) = sink {
        if COUNT.fetch_add(1, Ordering::Relaxed) < *max {
            let _ = writeln!(file.lock().unwrap(), "{:08x} {}", addr, thumb as u8);
        }
    }
}

/// Check if we've hit a frame boundary (VBlank wait or similar)
fn is_frame_boundary() -> bool {
    let pc = unsafe { g_cpu.R[15] };
    matches!(pc & !1, 0x080000C0 | 0x080000F0 | 0x0800010C)
}

/// `IME && (IE & IF)`: an interrupt is enabled and pending.
fn irq_pending() -> bool {
    unsafe {
        let ime = bus_read_u16(0x0400_0208);
        let ie = bus_read_u16(0x0400_0200);
        let ifl = bus_read_u16(0x0400_0202);
        ime != 0 && (ie & ifl) != 0
    }
}

/// Deliver one pending, unmasked IRQ to the guest: enter IRQ mode (saving
/// CPSR into SPSR_irq, LR = pc+4), push r0-r3/r12/lr onto the IRQ stack, and
/// jump to the handler installed at 0x03007FFC with LR = the return stub.
///
/// Returns `true` when an IRQ was delivered (the caller should restart the
/// dispatch loop so the handler runs), `false` when nothing to deliver.
///
/// NOTE: interrupt *delivery* here is the recomp-runtime side of the GBA IRQ
/// path modelled in `mlss-gba` (`bus_irq_pending`, `Gba::run_frame`). The
/// handler's return to `IRQ_RETURN_STUB` is caught by `dispatch_loop`, which
/// restores the interrupted context via [`restore_irq_context`].
fn deliver_irq() -> bool {
    unsafe {
        if cpu().cpsr & FLAG_I != 0 {
            return false; // IRQs masked
        }
        if !irq_pending() {
            return false;
        }
        let handler = bus_read_u32(bios_hle::IRQ_HANDLER_ADDR);
        if handler == 0 {
            return false; // no handler installed yet
        }
        let c = cpu();
        let pc = c.R[15];
        let ret = pc.wrapping_add(4);
        // Save CPSR into SPSR_irq (bank slot 2).
        c.banked_spsr[2] = c.cpsr;
        // IRQ LR = return address; loaded into R[14] by the bank swap below.
        c.banked_lr[2] = ret;
        // Switch to IRQ mode: I=1, T=0, preserve N/Z/C/V and other bits.
        let new_cpsr = (c.cpsr & !(interp::FLAG_T | 0x1F)) | FLAG_I | 0x12;
        interp::set_cpsr_banked(c, new_cpsr);
        // R[13] is now the IRQ stack pointer; R[14] is `ret`.
        // Push r0-r3, r12, lr(=ret) pre-decremented by 24 (BIOS frame layout).
        let sp = c.R[13].wrapping_sub(24);
        bus_write_u32(sp + 0, c.R[0]);
        bus_write_u32(sp + 4, c.R[1]);
        bus_write_u32(sp + 8, c.R[2]);
        bus_write_u32(sp + 12, c.R[3]);
        bus_write_u32(sp + 16, c.R[12]);
        bus_write_u32(sp + 20, c.R[14]);
        c.R[13] = sp;
        // LR = return stub, PC = handler (honour its Thumb bit).
        c.R[14] = IRQ_RETURN_STUB;
        c.R[15] = handler & !1;
        c.cpsr = (c.cpsr & !interp::FLAG_T) | ((handler & 1) << 5);
        // Record the pending interrupt in the master-check shadow so that
        // `IntrWait`/`VBlankIntrWait` can see it and complete.
        let f = bus_read_u16(bios_hle::BIOS_IF_ADDR);
        let pending = bus_read_u16(0x0400_0202);
        bus_write_u16(bios_hle::BIOS_IF_ADDR, f | pending);
        true
    }
}

/// Restore the context of the code interrupted by an IRQ: pop r0-r3/r12, drop
/// the saved lr, restore CPSR from SPSR_irq (swapping banks back), and set PC
/// to the interrupted instruction (`lr - 4`, re-executed like real hardware).
fn restore_irq_context() {
    unsafe {
        let c = cpu();
        let sp = c.R[13];
        c.R[0] = bus_read_u32(sp + 0);
        c.R[1] = bus_read_u32(sp + 4);
        c.R[2] = bus_read_u32(sp + 8);
        c.R[3] = bus_read_u32(sp + 12);
        c.R[12] = bus_read_u32(sp + 16);
        let ret = bus_read_u32(sp + 20);
        c.R[13] = sp.wrapping_add(24);
        let s = c.banked_spsr[2];
        interp::set_cpsr_banked(c, s);
        c.R[15] = ret.wrapping_sub(4);
    }
}

/// Binary search the generated table; returns (index) of the (pc, thumb) entry.
fn dispatch_index(addr: u32, thumb: bool) -> Option<usize> {
    use dispatch_table::DISPATCH_TABLE;
    let base = addr & !1u32;
    let thumb_bit = u8::from(thumb);
    let (mut lo, mut hi) = (0usize, DISPATCH_TABLE.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        let e = &DISPATCH_TABLE[mid];
        if e.pc < base || (e.pc == base && e.thumb < thumb_bit) {
            lo = mid + 1;
        } else if e.pc > base || e.thumb > thumb_bit {
            hi = mid;
        } else {
            return Some(mid);
        }
    }
    None
}

/// Per-entry "is this an alias (mid-function) entry" flags.
///
/// The generated C table carries this as a third column; the Rust table
/// dropped it. It is recoverable exactly: the first (lowest-pc) entry of each
/// (function, thumb) pair is the primary entry, every later one an alias
/// (verified against `recomp-mlss/generated_c/dispatch_table.c`, 0 mismatches
/// over 173,484 entries; see tools/verify_alias_flags.py).
fn alias_flags() -> &'static [bool] {
    use std::sync::OnceLock;
    static FLAGS: OnceLock<Vec<bool>> = OnceLock::new();
    FLAGS.get_or_init(|| {
        let mut seen = std::collections::HashSet::new();
        dispatch_table::DISPATCH_TABLE
            .iter()
            .map(|e| !seen.insert((e.func as usize, e.thumb)))
            .collect()
    })
}

/// Lookup returning the function and whether the entry is a mid-function alias.
pub fn dispatch_lookup_ex(addr: u32, thumb: bool) -> Option<(unsafe extern "C" fn(), bool)> {
    let i = dispatch_index(addr, thumb)?;
    Some((dispatch_table::DISPATCH_TABLE[i].func, alias_flags()[i]))
}

/// Dispatch table lookup using the dispatch table from dispatch-table crate
pub fn dispatch_lookup(addr: u32, thumb: bool) -> Option<unsafe extern "C" fn()> {
    dispatch_index(addr, thumb).map(|i| dispatch_table::DISPATCH_TABLE[i].func)
}
