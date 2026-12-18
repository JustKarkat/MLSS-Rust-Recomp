//! Core runtime functions — the C ABI surface the translated corpus calls.
//! Signatures mirror `framework/include/runtime_arm.h` exactly.

use crate::{
    g_cpu, g_runtime_cycles, g_runtime_fn_entry_hook, g_runtime_slow_path,
    g_runtime_resume_pc, g_runtime_tail_arg,
};
use super::cpu::ArmCpuState;
use mlss_arm::Size;
use mlss_core::bus::Bus;
use mlss_gba::Gba;

// Global reference to the GBA hardware (set by mlss-player at startup)
static mut GBA_HARDWARE: Option<*mut Gba> = None;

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

/// Main dispatch entry — called by translated code to jump to another function
#[no_mangle]
pub extern "C" fn runtime_dispatch(target_pc: u32) {
    unsafe {
        g_cpu.R[15] = target_pc;
        dispatch_loop();
    }
}

/// Dispatch that honors the low bit as THUMB (BX/BLX exchange).
#[no_mangle]
pub extern "C" fn runtime_dispatch_with_exchange(target_pc: u32) {
    unsafe {
        g_cpu.R[15] = target_pc;
        dispatch_loop();
    }
}

/// Dispatch miss: log loudly and fall back to the interpreter bridge.
#[no_mangle]
pub extern "C" fn runtime_dispatch_miss(target_pc: u32) {
    eprintln!(
        "[dispatch miss] pc={:#010x} thumb={} — interpreter fallback unimplemented",
        target_pc & !1,
        target_pc & 1
    );
    // Park: keep PC where it was so diagnostics can inspect state.
    unsafe {
        g_cpu.R[15] = target_pc & !1;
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

/// SWI: HLE hook first, otherwise SVC entry (stubbed).
#[no_mangle]
pub extern "C" fn runtime_swi(swi_imm: u32) {
    unsafe {
        if let Some(hook) = crate::g_runtime_swi_hle_hook {
            if hook(swi_imm) != 0 {
                return;
            }
        }
        eprintln!("[swi] SWI {swi_imm:#x} (LLE SVC entry unimplemented) at pc={:#010x}", g_cpu.R[15]);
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

/// Per-instruction tick (returns accumulated count)
#[no_mangle]
pub extern "C" fn runtime_instruction_run_tick(cycles: u32) -> u32 {
    unsafe {
        g_runtime_cycles = g_runtime_cycles.wrapping_add(cycles as u64);
        g_runtime_cycles as u32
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

/// MSR CPSR — write to CPSR register
#[no_mangle]
pub extern "C" fn runtime_msr_cpsr(cpsr: u32) {
    unsafe {
        g_cpu.cpsr = cpsr;
    }
}

/// MSR CPSR with flags mask
#[no_mangle]
pub extern "C" fn runtime_msr_cpsr_flags(cpsr: u32, flags: u32) {
    unsafe {
        let mut c = g_cpu.cpsr;
        c = (c & !flags) | (cpsr & flags);
        g_cpu.cpsr = c;
    }
}

/// MRS CPSR — read from CPSR register
#[no_mangle]
pub extern "C" fn runtime_mrs_cpsr() -> u32 {
    unsafe { g_cpu.cpsr }
}

/// MSR SPSR — write to SPSR register (current mode's bank slot)
#[no_mangle]
pub extern "C" fn runtime_msr_spsr(spsr: u32) {
    unsafe {
        g_cpu.banked_spsr[0] = spsr;
    }
}

/// MRS SPSR — read from SPSR register
#[no_mangle]
pub extern "C" fn runtime_mrs_spsr() -> u32 {
    unsafe { g_cpu.banked_spsr[0] }
}

/// Write user register R0-R15
#[no_mangle]
pub extern "C" fn runtime_write_user_reg(reg: u32, value: u32) {
    unsafe {
        if reg < 16 {
            g_cpu.R[reg as usize] = value;
        }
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
pub extern "C" fn runtime_native_arm_immediate(instr: u32, imm: u32) -> u32 {
    ArmCpuState::arm_immediate(instr, imm)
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
pub extern "C" fn runtime_register_native_ram_templates() {}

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
            let thumb = (pc & 1) != 0;
            let addr = pc & !1;

            if let Some(hook) = g_runtime_fn_entry_hook {
                hook(addr);
            }

            if let Some(func) = crate::dispatch_lookup(addr, thumb) {
                func();
            } else {
                runtime_dispatch_miss(addr);
                break;
            }

            if g_runtime_slow_path {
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

/// Check if we've hit a frame boundary (VBlank wait or similar)
fn is_frame_boundary() -> bool {
    let pc = unsafe { g_cpu.R[15] };
    matches!(pc & !1, 0x080000C0 | 0x080000F0 | 0x0800010C)
}

/// Dispatch table lookup using the dispatch table from dispatch-table crate
pub fn dispatch_lookup(addr: u32, thumb: bool) -> Option<unsafe extern "C" fn()> {
    use dispatch_table::DISPATCH_TABLE;

    let base = addr & !1u32;
    let thumb_bit = u8::from(thumb);

    let mut lo = 0usize;
    let mut hi = DISPATCH_TABLE.len();

    while lo < hi {
        let mid = (lo + hi) / 2;
        let entry = &DISPATCH_TABLE[mid];

        if entry.pc < base {
            lo = mid + 1;
        } else if entry.pc > base {
            hi = mid;
        } else if entry.thumb == thumb_bit {
            return Some(entry.func);
        } else if entry.thumb < thumb_bit {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }

    None
}
