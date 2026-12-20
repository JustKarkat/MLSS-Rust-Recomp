//! ARMv4T (ARM7TDMI) interpreter used as the runtime's dispatch-miss fallback.
//!
//! Design notes
//! * Self-contained: only depends on [`ArmCpuState`] and the [`Mem`] trait, so it
//!   can be unit-tested and differential-tested (see `tools/conformance/`)
//!   without a ROM or the rest of the runtime.
//! * `step()` executes exactly one instruction at `cpu.R[15]` (ARM or Thumb
//!   according to CPSR.T) and leaves `cpu.R[15]` = address of the next
//!   instruction. While executing, reads of PC see the pipeline value
//!   (`addr + 8` ARM, `addr + 4` Thumb).
//! * Pure ARMv4T semantics: no BLX, no interworking on LDR/POP/ALU writes to
//!   PC (only BX switches state), unaligned LDR rotates, unaligned LDRH rotates,
//!   unaligned LDRSH behaves as LDRSB.
//! * Banked registers are honoured on every CPSR mode change via
//!   [`set_cpsr_banked`]; slot order is User/System=0, FIQ=1, IRQ=2, SVC=3,
//!   ABT=4, UND=5.
//! * Known gaps (loud, not silent): coprocessor instructions return
//!   [`Step::Undefined`]; LDM/STM with S=1 and no PC in the list does not use
//!   the user-bank registers.

use crate::cpu::ArmCpuState;

pub const FLAG_N: u32 = 1 << 31;
pub const FLAG_Z: u32 = 1 << 30;
pub const FLAG_C: u32 = 1 << 29;
pub const FLAG_V: u32 = 1 << 28;
pub const FLAG_T: u32 = 1 << 5;

/// Guest memory as seen by the interpreter. Addresses are passed through
/// unaligned-clean: the interpreter always aligns before calling the
/// `read16/read32/write16/write32` methods.
pub trait Mem {
    fn read8(&mut self, addr: u32) -> u8;
    fn read16(&mut self, addr: u32) -> u16;
    fn read32(&mut self, addr: u32) -> u32;
    fn write8(&mut self, addr: u32, v: u8);
    fn write16(&mut self, addr: u32, v: u16);
    fn write32(&mut self, addr: u32, v: u32);
}

/// Result of executing one instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Executed normally; `R[15]` already points at the next instruction.
    Next,
    /// A SWI was executed. `R[15]` points at the instruction after the SWI;
    /// the caller decides whether to HLE it or vector into the BIOS.
    Swi(u32),
    /// Undefined / unsupported instruction (raw encoding). `R[15]` is left
    /// pointing at the offending instruction.
    Undefined(u32),
}

// ---------------------------------------------------------------- banking --

#[inline]
pub fn mode_index(mode: u32) -> usize {
    match mode & 0x1F {
        0x11 => 1,
        0x12 => 2,
        0x13 => 3,
        0x17 => 4,
        0x1B => 5,
        _ => 0, // User (0x10), System (0x1F), invalid
    }
}

/// Write the whole CPSR, swapping banked R13/R14 (and R8-R12 for FIQ) when the
/// mode field changes.
pub fn set_cpsr_banked(cpu: &mut ArmCpuState, new: u32) {
    let oi = mode_index(cpu.cpsr);
    let ni = mode_index(new);
    if oi != ni {
        cpu.banked_sp[oi] = cpu.R[13];
        cpu.banked_lr[oi] = cpu.R[14];
        cpu.R[13] = cpu.banked_sp[ni];
        cpu.R[14] = cpu.banked_lr[ni];
        if oi == 1 {
            cpu.r8_12_fiq.copy_from_slice(&cpu.R[8..13]);
            let u = cpu.r8_12_user;
            cpu.R[8..13].copy_from_slice(&u);
        } else if ni == 1 {
            cpu.r8_12_user.copy_from_slice(&cpu.R[8..13]);
            let f = cpu.r8_12_fiq;
            cpu.R[8..13].copy_from_slice(&f);
        }
    }
    cpu.cpsr = new;
}

/// SPSR of the current mode (User/System have none: returns CPSR).
pub fn read_spsr(cpu: &ArmCpuState) -> u32 {
    let m = cpu.cpsr & 0x1F;
    if m == 0x10 || m == 0x1F {
        cpu.cpsr
    } else {
        cpu.banked_spsr[mode_index(m)]
    }
}

pub fn write_spsr(cpu: &mut ArmCpuState, v: u32) {
    let m = cpu.cpsr & 0x1F;
    if m != 0x10 && m != 0x1F {
        cpu.banked_spsr[mode_index(m)] = v;
    }
}

/// CPSR <- SPSR (exception return), with bank swap.
pub fn restore_cpsr_from_spsr(cpu: &mut ArmCpuState) {
    let s = read_spsr(cpu);
    set_cpsr_banked(cpu, s);
}

/// MSR semantics: `mask` is the 4-bit `fsxc` field mask.
pub fn msr_cpsr(cpu: &mut ArmCpuState, value: u32, fsxc: u32) {
    let mut bm = byte_mask(fsxc);
    if cpu.cpsr & 0x1F == 0x10 {
        bm &= 0xFF00_0000; // user mode: flags only
    }
    bm &= !FLAG_T; // T is not writable through MSR
    let new = (cpu.cpsr & !bm) | (value & bm);
    set_cpsr_banked(cpu, new);
}

pub fn msr_spsr(cpu: &mut ArmCpuState, value: u32, fsxc: u32) {
    let bm = byte_mask(fsxc);
    let old = read_spsr(cpu);
    write_spsr(cpu, (old & !bm) | (value & bm));
}

#[inline]
fn byte_mask(fsxc: u32) -> u32 {
    let mut m = 0;
    if fsxc & 1 != 0 { m |= 0x0000_00FF; }
    if fsxc & 2 != 0 { m |= 0x0000_FF00; }
    if fsxc & 4 != 0 { m |= 0x00FF_0000; }
    if fsxc & 8 != 0 { m |= 0xFF00_0000; }
    m
}

// ------------------------------------------------------------- ALU helpers --

#[inline]
fn carry(cpu: &ArmCpuState) -> u32 {
    (cpu.cpsr >> 29) & 1
}

#[inline]
fn set_flag(cpu: &mut ArmCpuState, mask: u32, on: bool) {
    if on { cpu.cpsr |= mask } else { cpu.cpsr &= !mask }
}

#[inline]
fn set_nz(cpu: &mut ArmCpuState, r: u32) {
    set_flag(cpu, FLAG_N, r & 0x8000_0000 != 0);
    set_flag(cpu, FLAG_Z, r == 0);
}

#[inline]
fn set_c(cpu: &mut ArmCpuState, c: u32) {
    set_flag(cpu, FLAG_C, c != 0);
}

/// a + b + cin, returning (result, carry_out, overflow).
#[inline]
fn adc(a: u32, b: u32, cin: u32) -> (u32, u32, u32) {
    let full = a as u64 + b as u64 + cin as u64;
    let r = full as u32;
    let c = (full >> 32) as u32;
    let v = ((a ^ r) & (b ^ r)) >> 31;
    (r, c, v)
}

/// Add/sub with optional flag update. For subtraction pass `b = !operand`,
/// `cin = 1` (SUB/CMP/RSB) or `cin = C` (SBC/RSC).
#[inline]
fn arith(cpu: &mut ArmCpuState, a: u32, b: u32, cin: u32, set: bool) -> u32 {
    let (r, c, v) = adc(a, b, cin);
    if set {
        set_nz(cpu, r);
        set_c(cpu, c);
        set_flag(cpu, FLAG_V, v != 0);
    }
    r
}

/// Barrel shifter. `kind`: 0 LSL, 1 LSR, 2 ASR, 3 ROR. `imm_form` selects the
/// immediate-encoding special cases (LSR/ASR #0 = #32, ROR #0 = RRX).
/// Register-specified amount of 0 leaves value and carry untouched.
fn shift(kind: u32, v: u32, amt: u32, cin: u32, imm_form: bool) -> (u32, u32) {
    let mut a = amt;
    if a == 0 {
        if !imm_form {
            return (v, cin);
        }
        match kind {
            0 => return (v, cin),
            1 | 2 => a = 32,
            _ => return ((cin << 31) | (v >> 1), v & 1), // RRX
        }
    }
    match kind {
        0 => {
            if a < 32 { (v << a, (v >> (32 - a)) & 1) }
            else if a == 32 { (0, v & 1) }
            else { (0, 0) }
        }
        1 => {
            if a < 32 { (v >> a, (v >> (a - 1)) & 1) }
            else if a == 32 { (0, v >> 31) }
            else { (0, 0) }
        }
        2 => {
            if a < 32 { (((v as i32) >> a) as u32, (v >> (a - 1)) & 1) }
            else { (((v as i32) >> 31) as u32, v >> 31) }
        }
        _ => {
            let r = a & 31;
            if r == 0 { (v, v >> 31) } else { (v.rotate_right(r), (v >> (r - 1)) & 1) }
        }
    }
}

#[inline]
fn cond_pass(cpsr: u32, cond: u32) -> bool {
    let n = cpsr & FLAG_N != 0;
    let z = cpsr & FLAG_Z != 0;
    let c = cpsr & FLAG_C != 0;
    let v = cpsr & FLAG_V != 0;
    match cond {
        0x0 => z,
        0x1 => !z,
        0x2 => c,
        0x3 => !c,
        0x4 => n,
        0x5 => !n,
        0x6 => v,
        0x7 => !v,
        0x8 => c && !z,
        0x9 => !c || z,
        0xA => n == v,
        0xB => n != v,
        0xC => !z && n == v,
        0xD => z || n != v,
        0xE => true,
        _ => false, // NV
    }
}

// ----------------------------------------------------------- memory helpers --

#[inline]
fn ld32<M: Mem>(m: &mut M, a: u32) -> u32 {
    m.read32(a & !3).rotate_right((a & 3) * 8)
}

#[inline]
fn ld16<M: Mem>(m: &mut M, a: u32) -> u32 {
    (m.read16(a & !1) as u32).rotate_right((a & 1) * 8)
}

#[inline]
fn ld16s<M: Mem>(m: &mut M, a: u32) -> u32 {
    if a & 1 != 0 {
        m.read8(a) as i8 as i32 as u32
    } else {
        m.read16(a) as i16 as i32 as u32
    }
}

#[inline]
fn ld8s<M: Mem>(m: &mut M, a: u32) -> u32 {
    m.read8(a) as i8 as i32 as u32
}

#[inline]
fn sext(v: u32, bits: u32) -> i32 {
    ((v << (32 - bits)) as i32) >> (32 - bits)
}

// ------------------------------------------------------------------ entry ---

/// Execute one instruction at `cpu.R[15]`.
pub fn step<M: Mem>(cpu: &mut ArmCpuState, mem: &mut M) -> Step {
    let pc = cpu.R[15];
    if cpu.cpsr & FLAG_T != 0 {
        step_thumb(cpu, mem, pc & !1)
    } else {
        step_arm(cpu, mem, pc & !3)
    }
}

// ------------------------------------------------------------------ Thumb ---

fn step_thumb<M: Mem>(cpu: &mut ArmCpuState, mem: &mut M, pc: u32) -> Step {
    let instr = mem.read16(pc) as u32;
    let pc4 = pc.wrapping_add(4);
    let mut next = pc.wrapping_add(2);
    let mut result = Step::Next;

    match instr >> 11 {
        // Format 1: shift by immediate
        0 | 1 | 2 => {
            let rs = ((instr >> 3) & 7) as usize;
            let rd = (instr & 7) as usize;
            let (r, c) = shift(instr >> 11, cpu.R[rs], (instr >> 6) & 0x1F, carry(cpu), true);
            cpu.R[rd] = r;
            set_nz(cpu, r);
            set_c(cpu, c);
        }
        // Format 2: add/subtract
        3 => {
            let rs = ((instr >> 3) & 7) as usize;
            let rd = (instr & 7) as usize;
            let f = (instr >> 6) & 7;
            let b = if instr & 0x0400 != 0 { f } else { cpu.R[f as usize] };
            let a = cpu.R[rs];
            cpu.R[rd] = if instr & 0x0200 != 0 {
                arith(cpu, a, !b, 1, true)
            } else {
                arith(cpu, a, b, 0, true)
            };
        }
        // Format 3: MOV/CMP/ADD/SUB immediate
        4..=7 => {
            let rd = ((instr >> 8) & 7) as usize;
            let imm = instr & 0xFF;
            let a = cpu.R[rd];
            match (instr >> 11) & 3 {
                0 => { cpu.R[rd] = imm; set_nz(cpu, imm); }
                1 => { arith(cpu, a, !imm, 1, true); }
                2 => { cpu.R[rd] = arith(cpu, a, imm, 0, true); }
                _ => { cpu.R[rd] = arith(cpu, a, !imm, 1, true); }
            }
        }
        // Formats 4 & 5: ALU ops / hi-register ops / BX
        8 => {
            if instr & 0x0400 == 0 {
                thumb_alu(cpu, instr);
            } else {
                let h1 = (instr >> 7) & 1;
                let rd = ((h1 << 3) | (instr & 7)) as usize;
                let rs = ((instr >> 3) & 0xF) as usize;
                let sv = if rs == 15 { pc4 } else { cpu.R[rs] };
                let dv = if rd == 15 { pc4 } else { cpu.R[rd] };
                match (instr >> 8) & 3 {
                    0 => {
                        let r = dv.wrapping_add(sv);
                        if rd == 15 { next = r & !1 } else { cpu.R[rd] = r }
                    }
                    1 => { arith(cpu, dv, !sv, 1, true); }
                    2 => {
                        if rd == 15 { next = sv & !1 } else { cpu.R[rd] = sv }
                    }
                    _ => {
                        if h1 != 0 {
                            return Step::Undefined(instr); // BLX: ARMv5
                        }
                        if sv & 1 != 0 {
                            cpu.cpsr |= FLAG_T;
                            next = sv & !1;
                        } else {
                            cpu.cpsr &= !FLAG_T;
                            next = sv & !3;
                        }
                    }
                }
            }
        }
        // Format 6: PC-relative load
        9 => {
            let rd = ((instr >> 8) & 7) as usize;
            let addr = (pc4 & !3).wrapping_add((instr & 0xFF) << 2);
            cpu.R[rd] = mem.read32(addr);
        }
        // Formats 7 & 8: load/store with register offset
        10 | 11 => {
            let ro = ((instr >> 6) & 7) as usize;
            let rb = ((instr >> 3) & 7) as usize;
            let rd = (instr & 7) as usize;
            let addr = cpu.R[rb].wrapping_add(cpu.R[ro]);
            match (instr >> 9) & 7 {
                0 => mem.write32(addr & !3, cpu.R[rd]),
                1 => mem.write16(addr & !1, cpu.R[rd] as u16),
                2 => mem.write8(addr, cpu.R[rd] as u8),
                3 => cpu.R[rd] = ld8s(mem, addr),
                4 => cpu.R[rd] = ld32(mem, addr),
                5 => cpu.R[rd] = ld16(mem, addr),
                6 => cpu.R[rd] = mem.read8(addr) as u32,
                _ => cpu.R[rd] = ld16s(mem, addr),
            }
        }
        // Format 9: load/store with immediate offset
        12..=15 => {
            let rb = ((instr >> 3) & 7) as usize;
            let rd = (instr & 7) as usize;
            let off = (instr >> 6) & 0x1F;
            let byte = instr & 0x1000 != 0;
            let load = instr & 0x0800 != 0;
            let addr = cpu.R[rb].wrapping_add(if byte { off } else { off << 2 });
            match (byte, load) {
                (false, false) => mem.write32(addr & !3, cpu.R[rd]),
                (false, true) => cpu.R[rd] = ld32(mem, addr),
                (true, false) => mem.write8(addr, cpu.R[rd] as u8),
                (true, true) => cpu.R[rd] = mem.read8(addr) as u32,
            }
        }
        // Format 10: halfword load/store
        16 | 17 => {
            let rb = ((instr >> 3) & 7) as usize;
            let rd = (instr & 7) as usize;
            let addr = cpu.R[rb].wrapping_add(((instr >> 6) & 0x1F) << 1);
            if instr & 0x0800 != 0 {
                cpu.R[rd] = ld16(mem, addr);
            } else {
                mem.write16(addr & !1, cpu.R[rd] as u16);
            }
        }
        // Format 11: SP-relative load/store
        18 | 19 => {
            let rd = ((instr >> 8) & 7) as usize;
            let addr = cpu.R[13].wrapping_add((instr & 0xFF) << 2);
            if instr & 0x0800 != 0 {
                cpu.R[rd] = ld32(mem, addr);
            } else {
                mem.write32(addr & !3, cpu.R[rd]);
            }
        }
        // Format 12: ADD Rd, PC/SP, #imm
        20 | 21 => {
            let rd = ((instr >> 8) & 7) as usize;
            let base = if instr & 0x0800 != 0 { cpu.R[13] } else { pc4 & !3 };
            cpu.R[rd] = base.wrapping_add((instr & 0xFF) << 2);
        }
        // Formats 13 & 14: ADD SP / PUSH / POP
        22 | 23 => {
            if instr & 0xFF00 == 0xB000 {
                let off = (instr & 0x7F) << 2;
                cpu.R[13] = if instr & 0x80 != 0 {
                    cpu.R[13].wrapping_sub(off)
                } else {
                    cpu.R[13].wrapping_add(off)
                };
            } else if instr & 0x0600 == 0x0400 {
                let list = instr & 0xFF;
                let extra = (instr >> 8) & 1;
                if instr & 0x0800 == 0 {
                    // PUSH {list, LR?}
                    let n = list.count_ones() + extra;
                    let mut sp = cpu.R[13].wrapping_sub(4 * n);
                    cpu.R[13] = sp;
                    for r in 0..8 {
                        if list & (1 << r) != 0 {
                            mem.write32(sp, cpu.R[r]);
                            sp = sp.wrapping_add(4);
                        }
                    }
                    if extra != 0 {
                        mem.write32(sp, cpu.R[14]);
                    }
                } else {
                    // POP {list, PC?}
                    let mut sp = cpu.R[13];
                    for r in 0..8 {
                        if list & (1 << r) != 0 {
                            cpu.R[r] = mem.read32(sp);
                            sp = sp.wrapping_add(4);
                        }
                    }
                    if extra != 0 {
                        next = mem.read32(sp) & !1;
                        sp = sp.wrapping_add(4);
                    }
                    cpu.R[13] = sp;
                }
            } else {
                return Step::Undefined(instr);
            }
        }
        // Format 15: multiple load/store
        24 | 25 => {
            let rb = ((instr >> 8) & 7) as usize;
            let list = instr & 0xFF;
            let base = cpu.R[rb];
            let load = instr & 0x0800 != 0;
            if list == 0 {
                // ARM7 quirk: transfers R15 and advances base by 0x40.
                if load {
                    next = mem.read32(base) & !1;
                } else {
                    mem.write32(base, pc.wrapping_add(6));
                }
                cpu.R[rb] = base.wrapping_add(0x40);
            } else {
                let n = list.count_ones();
                let end = base.wrapping_add(4 * n);
                let mut a = base;
                let first = list.trailing_zeros() as usize;
                for r in 0..8usize {
                    if list & (1 << r) == 0 { continue; }
                    if load {
                        cpu.R[r] = mem.read32(a);
                    } else {
                        // Base in list: old value if first, new value otherwise.
                        let v = if r == rb && r != first { end } else { cpu.R[r] };
                        mem.write32(a, v);
                    }
                    a = a.wrapping_add(4);
                }
                if !(load && list & (1 << rb) != 0) {
                    cpu.R[rb] = end;
                }
            }
        }
        // Format 16/17: conditional branch / SWI
        26 | 27 => {
            let cond = (instr >> 8) & 0xF;
            if cond == 0xF {
                result = Step::Swi(instr & 0xFF);
            } else if cond == 0xE {
                return Step::Undefined(instr);
            } else if cond_pass(cpu.cpsr, cond) {
                next = pc4.wrapping_add((sext(instr & 0xFF, 8) << 1) as u32);
            }
        }
        // Format 18: unconditional branch
        28 => {
            next = pc4.wrapping_add((sext(instr & 0x7FF, 11) << 1) as u32);
        }
        29 => return Step::Undefined(instr), // BLX suffix: ARMv5
        // Format 19: long branch with link (two halfwords)
        30 => {
            cpu.R[14] = pc4.wrapping_add((sext(instr & 0x7FF, 11) << 12) as u32);
        }
        _ => {
            let ret = pc.wrapping_add(2) | 1;
            next = cpu.R[14].wrapping_add((instr & 0x7FF) << 1);
            cpu.R[14] = ret;
        }
    }
    cpu.R[15] = next;
    result
}

fn thumb_alu(cpu: &mut ArmCpuState, instr: u32) {
    let rs = ((instr >> 3) & 7) as usize;
    let rd = (instr & 7) as usize;
    let a = cpu.R[rd];
    let b = cpu.R[rs];
    let cin = carry(cpu);
    let op = (instr >> 6) & 0xF;
    let r = match op {
        0x0 => a & b,
        0x1 => a ^ b,
        0x2 | 0x3 | 0x4 | 0x7 => {
            let kind = match op { 0x2 => 0, 0x3 => 1, 0x4 => 2, _ => 3 };
            let (r, c) = shift(kind, a, b & 0xFF, cin, false);
            set_c(cpu, c);
            r
        }
        0x5 => { let r = arith(cpu, a, b, cin, true); cpu.R[rd] = r; return; }
        0x6 => { let r = arith(cpu, a, !b, cin, true); cpu.R[rd] = r; return; }
        0x8 => { set_nz(cpu, a & b); return; }
        0x9 => { let r = arith(cpu, 0, !b, 1, true); cpu.R[rd] = r; return; }
        0xA => { arith(cpu, a, !b, 1, true); return; }
        0xB => { arith(cpu, a, b, 0, true); return; }
        0xC => a | b,
        0xD => a.wrapping_mul(b),
        0xE => a & !b,
        _ => !b,
    };
    cpu.R[rd] = r;
    set_nz(cpu, r);
}

// -------------------------------------------------------------------- ARM ---

#[inline]
fn gr(cpu: &ArmCpuState, n: u32, pcv: u32) -> u32 {
    if n == 15 { pcv } else { cpu.R[n as usize] }
}

fn step_arm<M: Mem>(cpu: &mut ArmCpuState, mem: &mut M, pc: u32) -> Step {
    let instr = mem.read32(pc);
    let mut next = pc.wrapping_add(4);
    let pc8 = pc.wrapping_add(8);

    if !cond_pass(cpu.cpsr, instr >> 28) {
        cpu.R[15] = next;
        return Step::Next;
    }

    let mut result = Step::Next;

    if instr & 0x0FFF_FFF0 == 0x012F_FF10 {
        // BX
        let t = cpu.R[(instr & 0xF) as usize];
        if t & 1 != 0 {
            cpu.cpsr |= FLAG_T;
            next = t & !1;
        } else {
            next = t & !3;
        }
        cpu.R[15] = next;
        return Step::Next;
    }

    match (instr >> 25) & 7 {
        0 => {
            if instr & 0x90 == 0x90 {
                if instr & 0x60 == 0 {
                    if instr & 0x0FC0_00F0 == 0x0000_0090 {
                        arm_mul(cpu, instr);
                    } else if instr & 0x0F80_00F0 == 0x0080_0090 {
                        arm_mull(cpu, instr);
                    } else if instr & 0x0FB0_0FF0 == 0x0100_0090 {
                        let rn = (instr >> 16) & 0xF;
                        let rd = ((instr >> 12) & 0xF) as usize;
                        let rm = cpu.R[(instr & 0xF) as usize];
                        let addr = gr(cpu, rn, pc8);
                        if instr & 0x0040_0000 != 0 {
                            let t = mem.read8(addr) as u32;
                            mem.write8(addr, rm as u8);
                            cpu.R[rd] = t;
                        } else {
                            let t = ld32(mem, addr);
                            mem.write32(addr & !3, rm);
                            cpu.R[rd] = t;
                        }
                    } else {
                        return Step::Undefined(instr);
                    }
                } else if !arm_halfword(cpu, mem, instr, pc, pc8, &mut next) {
                    return Step::Undefined(instr);
                }
            } else if !arm_dataproc(cpu, instr, pc8, &mut next) {
                return Step::Undefined(instr);
            }
        }
        1 => {
            if !arm_dataproc(cpu, instr, pc8, &mut next) {
                return Step::Undefined(instr);
            }
        }
        2 | 3 => {
            if instr & 0x0200_0010 == 0x0200_0010 {
                return Step::Undefined(instr);
            }
            arm_single(cpu, mem, instr, pc, pc8, &mut next);
        }
        4 => arm_block(cpu, mem, instr, pc, pc8, &mut next),
        5 => {
            let off = (sext(instr & 0x00FF_FFFF, 24) << 2) as u32;
            if instr & 0x0100_0000 != 0 {
                cpu.R[14] = pc.wrapping_add(4);
            }
            next = pc8.wrapping_add(off);
        }
        7 if instr & 0x0100_0000 != 0 => {
            result = Step::Swi((instr >> 16) & 0xFF);
        }
        _ => return Step::Undefined(instr),
    }
    cpu.R[15] = next;
    result
}

fn arm_mul(cpu: &mut ArmCpuState, instr: u32) {
    let rd = ((instr >> 16) & 0xF) as usize;
    let rn = cpu.R[((instr >> 12) & 0xF) as usize];
    let rs = cpu.R[((instr >> 8) & 0xF) as usize];
    let rm = cpu.R[(instr & 0xF) as usize];
    let mut r = rm.wrapping_mul(rs);
    if instr & 0x0020_0000 != 0 {
        r = r.wrapping_add(rn);
    }
    cpu.R[rd] = r;
    if instr & 0x0010_0000 != 0 {
        set_nz(cpu, r);
    }
}

fn arm_mull(cpu: &mut ArmCpuState, instr: u32) {
    let hi = ((instr >> 16) & 0xF) as usize;
    let lo = ((instr >> 12) & 0xF) as usize;
    let rs = cpu.R[((instr >> 8) & 0xF) as usize];
    let rm = cpu.R[(instr & 0xF) as usize];
    let mut v: u64 = if instr & 0x0040_0000 != 0 {
        ((rm as i32 as i64) * (rs as i32 as i64)) as u64
    } else {
        (rm as u64) * (rs as u64)
    };
    if instr & 0x0020_0000 != 0 {
        v = v.wrapping_add(((cpu.R[hi] as u64) << 32) | cpu.R[lo] as u64);
    }
    cpu.R[lo] = v as u32;
    cpu.R[hi] = (v >> 32) as u32;
    if instr & 0x0010_0000 != 0 {
        set_flag(cpu, FLAG_N, v >> 63 != 0);
        set_flag(cpu, FLAG_Z, v == 0);
    }
}

fn arm_dataproc(cpu: &mut ArmCpuState, instr: u32, pc8: u32, next: &mut u32) -> bool {
    let imm = instr & 0x0200_0000 != 0;
    let opc = (instr >> 21) & 0xF;
    let s = instr & 0x0010_0000 != 0;
    let rn = (instr >> 16) & 0xF;
    let rd = (instr >> 12) & 0xF;

    // PSR transfers live in the TST/TEQ/CMP/CMN opcodes with S=0:
    //   MRS = opcodes 8/10, MSR = opcodes 9/11; bit 22 selects SPSR.
    if !s && (8..=11).contains(&opc) {
        let spsr = instr & 0x0040_0000 != 0;
        if opc == 8 || opc == 10 {
            if !imm && instr & 0x000F_0FFF == 0x000F_0000 {
                cpu.R[rd as usize] = if spsr { read_spsr(cpu) } else { cpu.cpsr };
                return true;
            }
            return false;
        }
        if instr & 0x0000_F000 != 0x0000_F000 {
            return false;
        }
        let value = if imm {
            (instr & 0xFF).rotate_right(((instr >> 8) & 0xF) * 2)
        } else if instr & 0xFF0 == 0 {
            cpu.R[(instr & 0xF) as usize]
        } else {
            return false;
        };
        let mask = (instr >> 16) & 0xF;
        if spsr { msr_spsr(cpu, value, mask) } else { msr_cpsr(cpu, value, mask) }
        return true;
    }

    let cin = carry(cpu);
    let by_reg = !imm && instr & 0x10 != 0;
    let pcv = if by_reg { pc8.wrapping_add(4) } else { pc8 };

    let (op2, sc) = if imm {
        let rot = ((instr >> 8) & 0xF) * 2;
        let v = (instr & 0xFF).rotate_right(rot);
        (v, if rot == 0 { cin } else { v >> 31 })
    } else {
        let rm = gr(cpu, instr & 0xF, pcv);
        let amt = if by_reg {
            cpu.R[((instr >> 8) & 0xF) as usize] & 0xFF
        } else {
            (instr >> 7) & 0x1F
        };
        shift((instr >> 5) & 3, rm, amt, cin, !by_reg)
    };
    let a = gr(cpu, rn, pcv);

    let writes_pc_with_s = s && rd == 15 && !(8..=11).contains(&opc);
    let setf = s && !writes_pc_with_s;
    let mut logical = false;

    let res = match opc {
        0x0 | 0x8 => { logical = true; a & op2 }
        0x1 | 0x9 => { logical = true; a ^ op2 }
        0x2 | 0xA => arith(cpu, a, !op2, 1, setf),
        0x3 => arith(cpu, op2, !a, 1, setf),
        0x4 | 0xB => arith(cpu, a, op2, 0, setf),
        0x5 => arith(cpu, a, op2, cin, setf),
        0x6 => arith(cpu, a, !op2, cin, setf),
        0x7 => arith(cpu, op2, !a, cin, setf),
        0xC => { logical = true; a | op2 }
        0xD => { logical = true; op2 }
        0xE => { logical = true; a & !op2 }
        _ => { logical = true; !op2 }
    };
    if logical && setf {
        set_nz(cpu, res);
        set_c(cpu, sc);
    }
    if (8..=11).contains(&opc) {
        return true; // compare/test: no register write
    }
    if rd == 15 {
        if s {
            restore_cpsr_from_spsr(cpu);
        }
        *next = if cpu.cpsr & FLAG_T != 0 { res & !1 } else { res & !3 };
    } else {
        cpu.R[rd as usize] = res;
    }
    true
}

fn arm_single<M: Mem>(
    cpu: &mut ArmCpuState, mem: &mut M, instr: u32, pc: u32, pc8: u32, next: &mut u32,
) {
    let reg_off = instr & 0x0200_0000 != 0;
    let pre = instr & 0x0100_0000 != 0;
    let up = instr & 0x0080_0000 != 0;
    let byte = instr & 0x0040_0000 != 0;
    let wb = instr & 0x0020_0000 != 0;
    let load = instr & 0x0010_0000 != 0;
    let rn = (instr >> 16) & 0xF;
    let rd = (instr >> 12) & 0xF;

    let offset = if reg_off {
        let rm = gr(cpu, instr & 0xF, pc8);
        shift((instr >> 5) & 3, rm, (instr >> 7) & 0x1F, carry(cpu), true).0
    } else {
        instr & 0xFFF
    };
    let base = gr(cpu, rn, pc8);
    let off_addr = if up { base.wrapping_add(offset) } else { base.wrapping_sub(offset) };
    let addr = if pre { off_addr } else { base };

    let mut loaded = 0;
    if load {
        loaded = if byte { mem.read8(addr) as u32 } else { ld32(mem, addr) };
    } else {
        let v = gr(cpu, rd, pc.wrapping_add(12));
        if byte { mem.write8(addr, v as u8) } else { mem.write32(addr & !3, v) }
    }
    if !pre || wb {
        cpu.R[rn as usize] = off_addr;
    }
    if load {
        if rd == 15 { *next = loaded & !3 } else { cpu.R[rd as usize] = loaded }
    }
}

fn arm_halfword<M: Mem>(
    cpu: &mut ArmCpuState, mem: &mut M, instr: u32, pc: u32, pc8: u32, next: &mut u32,
) -> bool {
    let pre = instr & 0x0100_0000 != 0;
    let up = instr & 0x0080_0000 != 0;
    let imm = instr & 0x0040_0000 != 0;
    let wb = instr & 0x0020_0000 != 0;
    let load = instr & 0x0010_0000 != 0;
    let rn = (instr >> 16) & 0xF;
    let rd = (instr >> 12) & 0xF;
    let sh = (instr >> 5) & 3;

    if !pre && wb { return false; }
    if !load && sh != 1 { return false; } // LDRD/STRD are ARMv5
    if !imm && instr & 0xF00 != 0 { return false; }

    let offset = if imm {
        ((instr >> 4) & 0xF0) | (instr & 0xF)
    } else {
        cpu.R[(instr & 0xF) as usize]
    };
    let base = gr(cpu, rn, pc8);
    let off_addr = if up { base.wrapping_add(offset) } else { base.wrapping_sub(offset) };
    let addr = if pre { off_addr } else { base };

    let mut loaded = 0;
    if load {
        loaded = match sh {
            1 => ld16(mem, addr),
            2 => ld8s(mem, addr),
            _ => ld16s(mem, addr),
        };
    } else {
        mem.write16(addr & !1, gr(cpu, rd, pc.wrapping_add(12)) as u16);
    }
    if !pre || wb {
        cpu.R[rn as usize] = off_addr;
    }
    if load {
        if rd == 15 { *next = loaded & !3 } else { cpu.R[rd as usize] = loaded }
    }
    true
}

fn arm_block<M: Mem>(
    cpu: &mut ArmCpuState, mem: &mut M, instr: u32, pc: u32, _pc8: u32, next: &mut u32,
) {
    let pre = instr & 0x0100_0000 != 0;
    let up = instr & 0x0080_0000 != 0;
    let sbit = instr & 0x0040_0000 != 0;
    let wb = instr & 0x0020_0000 != 0;
    let load = instr & 0x0010_0000 != 0;
    let rn = ((instr >> 16) & 0xF) as usize;
    let mut list = instr & 0xFFFF;
    let base = cpu.R[rn];

    // ARM7 empty-list quirk: transfer R15 only, base moves by 0x40.
    let empty = list == 0;
    let n = if empty { 16 } else { list.count_ones() };
    if empty { list = 1 << 15; }

    let (start, end) = if up {
        (base.wrapping_add(if pre { 4 } else { 0 }), base.wrapping_add(4 * n))
    } else {
        let low = base.wrapping_sub(4 * n);
        (low.wrapping_add(if pre { 0 } else { 4 }), low)
    };
    let first = list.trailing_zeros() as usize;
    let mut a = start;
    let mut new_pc = None;
    for r in 0..16usize {
        if list & (1 << r) == 0 { continue; }
        if load {
            let v = mem.read32(a);
            if r == 15 { new_pc = Some(v) } else { cpu.R[r] = v }
        } else {
            let v = if r == 15 {
                pc.wrapping_add(12)
            } else if r == rn && wb && r != first {
                end
            } else {
                cpu.R[r]
            };
            mem.write32(a, v);
        }
        a = a.wrapping_add(4);
    }
    if wb && !(load && list & (1 << rn) != 0) {
        cpu.R[rn] = if empty {
            if up { base.wrapping_add(0x40) } else { base.wrapping_sub(0x40) }
        } else {
            end
        };
    }
    if let Some(v) = new_pc {
        if sbit {
            restore_cpsr_from_spsr(cpu);
        }
        *next = if cpu.cpsr & FLAG_T != 0 { v & !1 } else { v & !3 };
    }
}

// ------------------------------------------------------------------ tests ---

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct TestMem(HashMap<u32, u8>);
    impl Mem for TestMem {
        fn read8(&mut self, a: u32) -> u8 { *self.0.get(&a).unwrap_or(&0) }
        fn read16(&mut self, a: u32) -> u16 { self.read8(a) as u16 | (self.read8(a + 1) as u16) << 8 }
        fn read32(&mut self, a: u32) -> u32 { self.read16(a) as u32 | (self.read16(a + 2) as u32) << 16 }
        fn write8(&mut self, a: u32, v: u8) { self.0.insert(a, v); }
        fn write16(&mut self, a: u32, v: u16) { self.write8(a, v as u8); self.write8(a + 1, (v >> 8) as u8); }
        fn write32(&mut self, a: u32, v: u32) { self.write16(a, v as u16); self.write16(a + 2, (v >> 16) as u16); }
    }

    fn thumb_cpu() -> ArmCpuState {
        let mut c = ArmCpuState::new();
        c.cpsr = 0x1F | FLAG_T;
        c.R[15] = 0x0800_0000;
        c
    }

    fn run_thumb(c: &mut ArmCpuState, m: &mut TestMem, code: &[u16]) {
        for (i, h) in code.iter().enumerate() {
            m.write16(0x0800_0000 + 2 * i as u32, *h);
        }
        for _ in 0..code.len() {
            assert_eq!(step(c, m), Step::Next);
        }
    }

    #[test]
    fn movs_adds_flags() {
        let (mut c, mut m) = (thumb_cpu(), TestMem::default());
        // MOVS r0,#0xFF ; ADDS r0,#1 ; MOVS r1,#0 ; SUBS r1,#1
        run_thumb(&mut c, &mut m, &[0x20FF, 0x3001, 0x2100, 0x3901]);
        assert_eq!(c.R[0], 0x100);
        assert_eq!(c.R[1], 0xFFFF_FFFF);
        assert!(c.cpsr & FLAG_N != 0 && c.cpsr & FLAG_C == 0);
    }

    #[test]
    fn bl_pair_sets_lr_and_target() {
        let (mut c, mut m) = (thumb_cpu(), TestMem::default());
        // BL +0x100 from 0x08000000: prefix off=0, suffix off=(0x100-4)/2 = 0x7E
        run_thumb(&mut c, &mut m, &[0xF000, 0xF87E]);
        assert_eq!(c.R[15], 0x0800_0000 + 4 + 0xFC);
        assert_eq!(c.R[14], 0x0800_0005);
    }

    #[test]
    fn push_pop_pc() {
        let (mut c, mut m) = (thumb_cpu(), TestMem::default());
        c.R[13] = 0x0300_7F00;
        c.R[14] = 0x0800_1235;
        c.R[4] = 0xAA;
        // PUSH {r4,lr} ; MOVS r4,#0 ; POP {r4,pc}
        run_thumb(&mut c, &mut m, &[0xB510, 0x2400, 0xBD10]);
        assert_eq!(c.R[4], 0xAA);
        assert_eq!(c.R[15], 0x0800_1234);
        assert_eq!(c.R[13], 0x0300_7F00);
    }

    #[test]
    fn ldr_pc_relative() {
        let (mut c, mut m) = (thumb_cpu(), TestMem::default());
        m.write32(0x0800_0008, 0xDEAD_BEEF);
        // LDR r0,[pc,#4]  at 0x08000000 -> (0x08000004 & ~3) + 4 = 0x08000008
        run_thumb(&mut c, &mut m, &[0x4801]);
        assert_eq!(c.R[0], 0xDEAD_BEEF);
    }

    #[test]
    fn bx_switches_to_arm() {
        let (mut c, mut m) = (thumb_cpu(), TestMem::default());
        c.R[0] = 0x0800_0100;
        run_thumb(&mut c, &mut m, &[0x4700]); // BX r0
        assert_eq!(c.cpsr & FLAG_T, 0);
        assert_eq!(c.R[15], 0x0800_0100);
    }

    #[test]
    fn arm_dataproc_and_block() {
        let (mut c, mut m) = (ArmCpuState::new(), TestMem::default());
        c.cpsr = 0x1F;
        c.R[15] = 0x0800_0000;
        c.R[13] = 0x0300_7F00;
        // MOV r0,#5 ; STMFD sp!,{r0,lr} ; LDMFD sp!,{r1,pc}
        c.R[14] = 0x0800_0200;
        for (i, w) in [0xE3A0_0005u32, 0xE92D_4001, 0xE8BD_8002].iter().enumerate() {
            m.write32(0x0800_0000 + 4 * i as u32, *w);
        }
        for _ in 0..3 { step(&mut c, &mut m); }
        assert_eq!(c.R[1], 5);
        assert_eq!(c.R[15], 0x0800_0200);
        assert_eq!(c.R[13], 0x0300_7F00);
    }

    #[test]
    fn msr_banks_stack_pointers() {
        let mut c = ArmCpuState::new();
        c.cpsr = 0x13; // SVC
        c.R[13] = 0x1111;
        msr_cpsr(&mut c, 0x12, 9); // -> IRQ
        assert_eq!(c.R[13], 0);
        c.R[13] = 0x2222;
        msr_cpsr(&mut c, 0x13, 9); // back to SVC
        assert_eq!(c.R[13], 0x1111);
        msr_cpsr(&mut c, 0x12, 9);
        assert_eq!(c.R[13], 0x2222);
    }

    #[test]
    fn swi_reports_number_and_advances() {
        let (mut c, mut m) = (thumb_cpu(), TestMem::default());
        m.write16(0x0800_0000, 0xDF05);
        assert_eq!(step(&mut c, &mut m), Step::Swi(5));
        assert_eq!(c.R[15], 0x0800_0002);
    }
}
