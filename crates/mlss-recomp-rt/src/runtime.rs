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

/// Dispatch miss: try the interpreter fallback before parking.
#[no_mangle]
pub extern "C" fn runtime_dispatch_miss(addr: u32) {
    eprintln!(
        "[dispatch miss] pc={:#010x} thumb={} — trying interpreter fallback",
        addr & !1,
        addr & 1
    );
    // Use CPSR T bit for ARM/Thumb mode (addr has bit 0 cleared by caller).
    let thumb = unsafe { (g_cpu.cpsr >> 5) & 1 != 0 };
    let result = interpreter_step(addr, thumb);
    match result {
        InterpResult::JumpToTable(new_pc, new_thumb) => {
            // PC now points at code that IS in the dispatch table — resume there.
            unsafe {
                g_cpu.R[15] = new_pc; // PC stays even; T bit in CPSR indicates mode
                if new_thumb {
                    g_cpu.cpsr |= 1 << 5;
                } else {
                    g_cpu.cpsr &= !(1 << 5);
                }
            }
        }
        InterpResult::Swi(swi_imm) => {
            runtime_swi(swi_imm);
        }
        InterpResult::Stuck => {
            eprintln!(
                "[dispatch miss] pc={:#010x} — interpreter fallback stuck, parking",
                addr & !1
            );
            unsafe {
                g_cpu.R[15] = addr & !1;
            }
        }
    }
}

/// Result of one interpreter step.
#[derive(Clone, Copy, Debug)]
enum InterpResult {
    /// PC now points at code in the dispatch table; resume compiled execution.
    JumpToTable(u32, bool),
    /// Encountered a SWI; delegate to runtime_swi.
    Swi(u32),
    /// Interpreter cannot proceed; park.
    Stuck,
}

/// Execute one Thumb/Thumb-2 instruction starting at `pc`.
/// Returns the next PC and whether it's Thumb, or a Swi/Stuck result.
fn interpreter_step(mut pc: u32, mut thumb: bool) -> InterpResult {
    let mut steps = 0u32;
    const MAX_STEPS: u32 = 10_000;

    while steps < MAX_STEPS {
        steps += 1;

        // Check if current PC is in the dispatch table — if so, bail out to compiled code.
        if crate::dispatch_lookup(pc & !1, thumb) != None {
            return InterpResult::JumpToTable(pc & !1, thumb);
        }

        // Check frame boundary before interpreting.
        if is_frame_boundary_pc(pc & !1) {
            return InterpResult::JumpToTable(pc & !1, thumb);
        }

        if thumb {
            // Read a Thumb halfword.
            let instr = unsafe { bus_read_u16(pc) } as u16;
            match unsafe { thumb_exec(instr, &mut pc) } {
                ThumbResult::Next => pc += 2,
                ThumbResult::Swi(n) => return InterpResult::Swi(n),
                ThumbResult::Stuck => {
                    eprintln!("[interp STUCK] pc={:#010x} instr=0x{:04x}", pc, instr);
                    return InterpResult::Stuck;
                }
            }
            thumb = unsafe { (g_cpu.cpsr >> 5) & 1 != 0 };
        } else {
            // ARM: read a word.
            let instr = unsafe { bus_read_u32(pc) };
            match unsafe { arm_exec(instr, &mut pc) } {
                ArmResult::Next => pc += 4,
                ArmResult::Swi(n) => return InterpResult::Swi(n),
                ArmResult::Stuck => return InterpResult::Stuck,
            }
            thumb = unsafe { (g_cpu.cpsr >> 5) & 1 != 0 };
        }
    }

    InterpResult::Stuck
}

/// Check if PC is a known frame boundary.
fn is_frame_boundary_pc(pc: u32) -> bool {
    matches!(pc, 0x080000C0 | 0x080000F0 | 0x0800010C)
}

/// Thumb instruction execution result.
enum ThumbResult {
    Next,
    Swi(u32),
    Stuck,
}

/// Execute one Thumb instruction. Updates `pc` to the next instruction (branches
/// modify `pc` directly).
unsafe fn thumb_exec(instr: u16, pc: &mut u32) -> ThumbResult {
    let op = (instr >> 11) & 0x1F;

    match op {
        0b10110 => {
            // PUSH {regs, lr}: 1011 0101 R4R3R2R1R0 0000
            if (instr & 0xFF00) == 0xB500 {
                let reg_list = instr & 0xFF;
                let mut sp = g_cpu.R[13];
                // Push lr first (lowest address), then registers.
                sp = sp.wrapping_sub(4);
                unsafe { bus_write_u32(sp, g_cpu.R[14]) };
                if reg_list & 1 != 0 {
                    sp = sp.wrapping_sub(4);
                    unsafe { bus_write_u32(sp, g_cpu.R[0]) };
                }
                for i in 1..8 {
                    if reg_list & (1 << i) != 0 {
                        sp = sp.wrapping_sub(4);
                        unsafe { bus_write_u32(sp, g_cpu.R[i]) };
                    }
                }
                g_cpu.R[13] = sp;
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b10111 => {
            // POP {regs[, pc]}: 1011 110x R4R3R2R1R0 0000
            if (instr & 0xFF00) == 0xBC00 {
                let reg_list = instr & 0xFF;
                let mut sp = g_cpu.R[13];
                let mut val = 0u32;
                for i in (0..8).rev() {
                    if reg_list & (1 << i) != 0 {
                        val = unsafe { bus_read_u32(sp) };
                        g_cpu.R[i] = val;
                        sp = sp.wrapping_add(4);
                    }
                }
                // Pop pc if bit 8 (pc bit) is set — bit 8 is not in reg_list (it's bit 8 of the second byte)
                // Actually for Thumb POP, bit 8 of the instruction indicates PC load.
                if (instr >> 8) & 1 != 0 {
                    val = unsafe { bus_read_u32(sp) };
                    g_cpu.R[15] = val | 1; // Thumb mode on return
                    sp = sp.wrapping_add(4);
                }
                g_cpu.R[13] = sp;
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b01101 => {
            // BX / BLX: 0110 01xx xxxx xxxx
            if (instr & 0xFF80) == 0x4780 {
                // BX Rm: 0100 0111 1000 RRRR
                let rm = (instr & 0xF) as usize;
                let target = g_cpu.R[rm];
                let t = (target & 1) != 0;
                unsafe {
                    g_cpu.cpsr = (g_cpu.cpsr & (!(1u32 << 5))) | ((t as u32) << 5);
                }
                *pc = target & !1;
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b00000 => {
            // Shift register immediate / ADD Rd, Rn, Rm: 0000 00xx xxxxxxxx / 0000 1000 Rnnn Rddd mmm
            if (instr & 0xFFC0) == 0x0000 {
                // LSL Rd, Rs, #0 (NOP): 0000 0000 0000 0000
                ThumbResult::Next
            } else if (instr & 0xF800) == 0x0800 {
                // ADD Rd, Rn, Rm: 0000 1000 Rnnn Rddd mmm
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let rm = (instr & 7) as usize;
                g_cpu.R[rd] = g_cpu.R[rn].wrapping_add(g_cpu.R[rm]);
                ThumbResult::Next
            } else if (instr & 0xFC00) == 0x8000 {
                // ADD Rd, Rn, Rm variant: 1000 00xx Rnnn Rddd mmm
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let rm = (instr & 7) as usize;
                g_cpu.R[rd] = g_cpu.R[rn].wrapping_add(g_cpu.R[rm]);
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b00001 => {
            // LDR/STR offset: 0100 01xx xxxxxxxx
            // LDR Rd, [Rn, #imm5]: 0100 011 Rnn Rdd iiiii
            // STR Rd, [Rn, #imm5]: 0100 010 Rnn Rdd iiiii
            if (instr & 0xFE00) == 0x4400 {
                let is_ldr = (instr >> 9) & 1 != 0;
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let imm = (instr & 0x1F) as u32 * 4;
                let addr = g_cpu.R[rn].wrapping_add(imm);
                if is_ldr {
                    g_cpu.R[rd] = unsafe { bus_read_u32(addr) };
                } else {
                    unsafe { bus_write_u32(addr, g_cpu.R[rd]); }
                }
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b00100 => {
            // ADD rd, rn, #imm / MOV Rd, #imm8 / MOV Rd, Rs / ADD Rd, Rn, Rm variant
            if (instr & 0xF800) == 0x0000 {
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let imm = instr & 7;
                g_cpu.R[rd] = g_cpu.R[rn].wrapping_add(imm as u32);
                ThumbResult::Next
            } else if (instr & 0xFE00) == 0x2000 {
                // MOV Rd, #imm8: 0010 000d dddd dddd
                let rd = ((instr >> 8) & 7) as usize;
                let imm = (instr & 0xFF) as u32;
                g_cpu.R[rd] = imm;
                ThumbResult::Next
            } else if (instr & 0xFFC0) == 0x4700 {
                // MOV Rd, Rs: 0100 0111 0000 RRR DDD
                let rd = (instr & 7) as usize;
                let rs = ((instr >> 3) & 7) as usize;
                g_cpu.R[rd] = g_cpu.R[rs];
                ThumbResult::Next
            } else if (instr & 0xFC00) == 0x8000 {
                // ADD Rd, Rn, Rm variant: 0100 00xx Rnnn Rddd mmm
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let rm = (instr & 7) as usize;
                g_cpu.R[rd] = g_cpu.R[rn].wrapping_add(g_cpu.R[rm]);
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b01000 => {
            // ADD Rd, Rn, Rm: 0000 1000 Rnnn Rddd mmm
            if (instr & 0xF800) == 0x0800 {
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let rm = (instr & 7) as usize;
                g_cpu.R[rd] = g_cpu.R[rn].wrapping_add(g_cpu.R[rm]);
                ThumbResult::Next
            } else if (instr & 0xFC00) == 0x4000 {
                // ADD Rd, Rn, Rm variant: 0100 00xx Rnnn Rddd mmm
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let rm = (instr & 7) as usize;
                g_cpu.R[rd] = g_cpu.R[rn].wrapping_add(g_cpu.R[rm]);
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b01001 => {
            // SUB rd, rn, #imm3: 000 nnn ddd iii
            if (instr & 0xF800) == 0x0800 {
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let imm = instr & 7;
                g_cpu.R[rd] = g_cpu.R[rn].wrapping_sub(imm as u32);
                ThumbResult::Next
            } else if (instr & 0xFF00) == 0x4800 {
                // LDR Rd, [PC, #imm8]: 0100 10Rd iiiiiiii
                let rd = ((instr >> 8) & 7) as usize;
                let imm = ((instr & 0xFF) as u32) * 4;
                let addr = pc.wrapping_add(imm);
                g_cpu.R[rd] = unsafe { bus_read_u32(addr) };
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b00011 => {
            // ADD Rd, Rn, #imm3: 00011100 Rnnn Ddd iii
            if (instr & 0xFC00) == 0x1C00 {
                // ADD Rd, Rn, #imm3
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let imm = (instr & 7) as u32;
                g_cpu.R[rd] = g_cpu.R[rn].wrapping_add(imm);
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b00101 => {
            // CMP Rd, #imm8: 0010 1000 xxxxxxxx
            if (instr & 0xFF00) == 0x2800 {
                let rn = ((instr >> 8) & 7) as usize;
                let imm = (instr & 0xFF) as u32;
                let val = g_cpu.R[rn].wrapping_sub(imm);
                unsafe {
                    let n = u32::from((val & (1 << 31)) != 0);
                    let z = u32::from(val == 0);
                    let c = u32::from(g_cpu.R[rn] >= imm);
                    let v = u32::from((g_cpu.R[rn] ^ val) & (g_cpu.R[rn] ^ imm) & (1 << 31) != 0);
                    g_cpu.cpsr = (g_cpu.cpsr & !0xF000_0000)
                        | (n << 31) | (z << 30) | (c << 29) | (v << 28);
                }
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b01010 => {
            // MOV Rd, #imm8: 0010 000d dddd dddd
            if (instr & 0xFE00) == 0x2000 {
                let rd = ((instr >> 8) & 7) as usize;
                let imm = (instr & 0xFF) as u32;
                g_cpu.R[rd] = imm;
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b01110 => {
            // Conditional branch: 0111 0cond xxxxxxxx
            let cond = (instr >> 8) & 0xF;
            let imm = (instr & 0xFF) as i8 as i32;
            let passes = unsafe { cond_passes(cond as u32) };
            if passes {
                *pc = pc.wrapping_add(imm.wrapping_mul(2) as u32);
            }
            ThumbResult::Next
        }
        0b11100 => {
            // B imm (unconditional): 1110 xxxxxxxxxxxxxxxx
            if (instr & 0xF800) == 0xE000 {
                let imm = (instr & 0x7FF) as i32;
                let sign = if (instr >> 10) & 1 != 0 { -1 } else { 0 };
                let offset = ((sign << 11) | imm) * 2;
                *pc = pc.wrapping_add(offset as u32);
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b10111 => {
            // Already handled above
            ThumbResult::Stuck
        }
        0b11010 => {
            // Conditional branch (BEQ/BNE/etc.): 1101 00cc xxxxxxxx
            if (instr & 0xF000) == 0xD000 {
                let cond = (instr >> 8) & 0xF;
                let imm = (instr & 0xFF) as i8 as i32;
                let passes = unsafe { cond_passes(cond as u32) };
                if passes {
                    *pc = pc.wrapping_add(imm.wrapping_mul(2) as u32);
                }
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b11011 => {
            // Conditional branch (BCS/CC/etc.): 1101 01cc xxxxxxxx
            if (instr & 0xF000) == 0xD000 {
                let cond = (instr >> 8) & 0xF;
                let imm = (instr & 0xFF) as i8 as i32;
                let passes = unsafe { cond_passes(cond as u32) };
                if passes {
                    *pc = pc.wrapping_add(imm.wrapping_mul(2) as u32);
                }
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b01111 => {
            // MOV Rd, #imm8: 0111 10Dx xxxxxxxx
            if (instr & 0xFC00) == 0x7800 {
                let rd = ((instr >> 8) & 7) as usize;
                let imm = (instr & 0xFF) as u32;
                g_cpu.R[rd] = imm;
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b11111 => {
            // BL / BLX (immediate): 1111 1xxxxxxxxxxxxxxx (two halfwords)
            if (instr & 0xF800) == 0xF800 {
                // First halfword of BL
                let imm11 = instr & 0x7FF;
                let s = (instr >> 10) & 1;
                *pc = pc.wrapping_add(2);
                // Read second halfword
                let instr2 = unsafe { bus_read_u16(*pc) } as u16;
                if (instr2 & 0xF800) == 0xF000 {
                    let imm11_2 = instr2 & 0x7FF;
                    let sign = if (instr2 >> 10) & 1 != 0 { -1 } else { 0 };
                    let imm32 = (sign << 12) | ((s as i32) << 11) | (imm11_2 as i32) | ((imm11 as i32) << 1);
                    let target = pc.wrapping_add(imm32 as u32);
                    // Push return address
                    let sp = g_cpu.R[13].wrapping_sub(4);
                    let ret = (*pc | 1) as u32;
                    unsafe { bus_write_u32(sp, ret); } // return with Thumb
                    g_cpu.R[13] = sp;
                    g_cpu.R[14] = ret;
                    *pc = target & !1;
                    ThumbResult::Next
                } else {
                    ThumbResult::Stuck
                }
            } else {
                ThumbResult::Stuck
            }
        }
        0b10100 => {
            // SWI: 1101 1111 xxxxxxxx
            if (instr & 0xFF00) == 0xDF00 {
                let swi_imm = instr & 0xFF;
                ThumbResult::Swi(swi_imm as u32)
            } else {
                ThumbResult::Stuck
            }
        }
        0b10000 => {
            // LDR/STR Rd, [Rn, Rm]: 1000 01L Rnn Rdd mmm 000
            if (instr & 0xFC00) == 0x8400 || (instr & 0xFC00) == 0x8C00 {
                let is_ldr = (instr >> 9) & 1 != 0;
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let rm = (instr & 7) as usize;
                let addr = g_cpu.R[rn].wrapping_add(g_cpu.R[rm]);
                if is_ldr {
                    g_cpu.R[rd] = unsafe { bus_read_u32(addr) };
                } else {
                    unsafe { bus_write_u32(addr, g_cpu.R[rd]); }
                }
                ThumbResult::Next
            } else if (instr & 0xFE00) == 0x2000 {
                // MOV Rd, #imm8: 0010 000d dddd dddd
                let rd = ((instr >> 8) & 7) as usize;
                let imm = (instr & 0xFF) as u32;
                g_cpu.R[rd] = imm;
                ThumbResult::Next
            } else if (instr & 0xFFC0) == 0x4000 {
                // MOV Rd, Rs: 0100 0111 0000 RRR DDD
                let rd = (instr & 7) as usize;
                let rs = ((instr >> 3) & 7) as usize;
                g_cpu.R[rd] = g_cpu.R[rs];
                ThumbResult::Next
            } else if (instr & 0xF800) == 0x0800 {
                // ADD Rd, Rn, Rm: 0000 1000 Rnnn Rddd mmm
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let rm = (instr & 7) as usize;
                g_cpu.R[rd] = g_cpu.R[rn].wrapping_add(g_cpu.R[rm]);
                ThumbResult::Next
            } else if (instr & 0xFC00) == 0x4000 {
                // ADD Rd, Rn, Rm variant: 0100 00xx Rnnn Rddd mmm
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let rm = (instr & 7) as usize;
                g_cpu.R[rd] = g_cpu.R[rn].wrapping_add(g_cpu.R[rm]);
                ThumbResult::Next
            } else if (instr & 0xF800) == 0x0800 {
                // SUB Rd, Rn, Rm: 0000 1010 Rnnn Rddd mmm
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let rm = (instr & 7) as usize;
                g_cpu.R[rd] = g_cpu.R[rn].wrapping_sub(g_cpu.R[rm]);
                ThumbResult::Next
            } else if (instr & 0xF800) == 0x0800 {
                // CMP Rn, Rm: 0000 1011 Rnnn Rddd mmm
                let rn = ((instr >> 6) & 7) as usize;
                let rm = (instr & 7) as usize;
                let val = g_cpu.R[rn].wrapping_sub(g_cpu.R[rm]);
                unsafe {
                    let n = u32::from((val & (1 << 31)) != 0);
                    let z = u32::from(val == 0);
                    let c = u32::from(g_cpu.R[rn] >= g_cpu.R[rm]);
                    let v = u32::from((g_cpu.R[rn] ^ g_cpu.R[rm]) & (g_cpu.R[rn] ^ val) & (1 << 31) != 0);
                    g_cpu.cpsr = (g_cpu.cpsr & !0xF000_0000)
                        | (n << 31) | (z << 30) | (c << 29) | (v << 28);
                }
                ThumbResult::Next
            } else if (instr & 0xFC00) == 0x8000 {
                // ADD Rd, Rn, Rm variant: 0100 00xx Rnnn Rddd mmm
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let rm = (instr & 7) as usize;
                g_cpu.R[rd] = g_cpu.R[rn].wrapping_add(g_cpu.R[rm]);
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b10001 => {
            // LDR/STR Rd, [Rn, #imm5]: 1000 10L Rnn Rdd iiiii
            if (instr & 0xFC00) == 0x8800 || (instr & 0xFC00) == 0x8000 {
                let is_ldr = (instr >> 10) & 1 != 0;
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let imm = (instr & 0x1F) as u32 * 4; // word offset
                let addr = g_cpu.R[rn].wrapping_add(imm);
                if is_ldr {
                    let val = unsafe { bus_read_u32(addr) };
                    g_cpu.R[rd] = val;
                } else {
                    unsafe { bus_write_u32(addr, g_cpu.R[rd]); }
                }
                ThumbResult::Next
            } else if (instr & 0xFC00) == 0x8C00 || (instr & 0xFC00) == 0x8400 {
                // LDR/STR Rd, [Rn, Rm]: 1000 01L Rnn Rdd mmm 000
                let is_ldr = (instr >> 9) & 1 != 0;
                let rn = ((instr >> 6) & 7) as usize;
                let rd = ((instr >> 3) & 7) as usize;
                let rm = (instr & 7) as usize;
                let addr = g_cpu.R[rn].wrapping_add(g_cpu.R[rm]);
                if is_ldr {
                    g_cpu.R[rd] = unsafe { bus_read_u32(addr) };
                } else {
                    unsafe { bus_write_u32(addr, g_cpu.R[rd]); }
                }
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        0b10010 => {
            // LDR Rd, [PC, #imm8]: 0100 10Rd iiiiiiii
            if (instr & 0xF800) == 0x4800 {
                let rd = ((instr >> 8) & 7) as usize;
                let imm = ((instr & 0xFF) as u32) * 4;
                let addr = pc.wrapping_add(imm);
                g_cpu.R[rd] = unsafe { bus_read_u32(addr) };
                ThumbResult::Next
            } else {
                ThumbResult::Stuck
            }
        }
        _ => ThumbResult::Stuck,
    }
}

/// ARM instruction execution result.
enum ArmResult {
    Next,
    Swi(u32),
    Stuck,
}

/// Execute one ARM instruction.
unsafe fn arm_exec(_instr: u32, _pc: &mut u32) -> ArmResult {
    ArmResult::Stuck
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

/// SWI: HLE hook first, otherwise SVC entry (stubbed).
#[no_mangle]
pub extern "C" fn runtime_swi(swi_imm: u32) {
    unsafe {
        if let Some(hook) = crate::g_runtime_swi_hle_hook {
            if hook(swi_imm) != 0 {
                return;
            }
        }

        // High-Level Emulation of GBA BIOS SWI calls.
        match swi_imm {
            0x00 => {
                // SoftReset — reset CPU state, keep running
                eprintln!("[swi] SoftReset");
                g_cpu.R[15] = 0x080000C0;
                g_cpu.cpsr = 0xD3;
            }
            0x01 => {
                // RegisterRamReset — reset I/O register values
                eprintln!("[swi] RegisterRamReset");
            }
            0x02 => {
                // Halt — halt until interrupt (no-op for static recomp)
                eprintln!("[swi] Halt");
            }
            0x03 => {
                // Stop — stop (no-op)
                eprintln!("[swi] Stop");
            }
            0x04 => {
                // IntrWait — wait for interrupt (no-op)
                eprintln!("[swi] IntrWait");
            }
            0x05 => {
                // VBlankIntrWait — wait for VBlank (no-op)
                eprintln!("[swi] VBlankIntrWait");
            }
            0x06 => {
                // Div — signed division (r0 = r0 / r1, r1 = r0 % r1)
                let r0 = g_cpu.R[0] as i32;
                let r1 = g_cpu.R[1] as i32;
                if r1 != 0 {
                    g_cpu.R[0] = (r0 / r1) as u32;
                    g_cpu.R[1] = (r0 % r1) as u32;
                }
            }
            0x0A => {
                // Sprite1 / ObjCopy — sprite copy (no-op for now)
            }
            0x0B => {
                // Sprite2 / ObjCopy8x8 — 8x8 sprite copy (no-op for now)
            }
            0x0C => {
                // Sprite3 / BigObjCopy — no-op
            }
            0x0D => {
                // Sprite4 / BigObjCopy8x8 — no-op
            }
            0x0E | 0x0F => {
                // LZ77UncompVram — decompression (no-op for now)
            }
            0x10 => {
                // HuffUncomp — Huffman decompress (no-op)
            }
            0x11 | 0x12 => {
                // LZ77UncompWriteRAM — no-op
            }
            0x13 => {
                // CopyRect — rectangle copy (no-op)
            }
            0x14 => {
                // CpuSet — memory fill (no-op)
            }
            0x15 => {
                // CpuFastSet — DMA fill (no-op)
            }
            0x20 => {
                // Mul — 32-bit multiply (r0 = r0 * r1)
                g_cpu.R[0] = g_cpu.R[0].wrapping_mul(g_cpu.R[1]);
            }
            0x21 => {
                // MulArm — ARM multiply (no-op, same as Mul)
            }
            _ => {
                eprintln!("[swi] SWI {swi_imm:#x} (LLE SVC entry unimplemented) at pc={:#010x}", g_cpu.R[15]);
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
            // Use CPSR T bit (bit 5) for ARM/Thumb mode, not pc & 1.
            // After BX to Thumb code, PC is even but T=1.
            let thumb = (g_cpu.cpsr >> 5) & 1 != 0;
            let addr = pc & !1;

            if let Some(hook) = g_runtime_fn_entry_hook {
                hook(addr);
            }

            if let Some(func) = crate::dispatch_lookup(addr, thumb) {
                func();
            } else {
                eprintln!(
                    "[dispatch miss] pc={:#010x} thumb={} cpsr={:#010x} lr={:#010x} — trying interpreter",
                    addr, thumb, g_cpu.cpsr, g_cpu.R[14]
                );
                runtime_dispatch_miss(pc);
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
