//! Instruction executors: one function per IR opcode, shared by the
//! interpreter and by the statically recompiled code.
//!
//! Everything the ARM7TDMI gets "wrong" on purpose lives here and nowhere
//! else: shifter carry conventions, `movs pc, lr` exception returns, rotated
//! unaligned word loads, empty register lists loading `pc`, v4T's `ldr pc`
//! keeping Thumb state, and so on.

use crate::bus::{Bus, Flow};
use crate::cpu::{Cpu, Mode};
use mlss_arm::{AluOp, Amount, Cond, Offset, Op2, Reg, Shift, Size, Xfer};

/// Exception vector bases on the GBA.
pub mod vectors {
    pub const RESET: u32 = 0x00;
    pub const UNDEFINED: u32 = 0x04;
    pub const SWI: u32 = 0x08;
    pub const PREFETCH_ABORT: u32 = 0x0C;
    pub const DATA_ABORT: u32 = 0x10;
    pub const IRQ: u32 = 0x18;
    pub const FIQ: u32 = 0x1C;
}

impl Cpu {
    /// Value of `pc` as seen by an instruction at `addr` (pipeline offset),
    /// with the Thumb literal-load alignment applied.
    #[inline]
    pub fn pc_base(addr: u32, thumb: bool) -> u32 {
        if thumb {
            (addr + 4) & !3
        } else {
            addr + 8
        }
    }

    /// Enter an exception: bank to `mode`, save the return address and CPSR,
    /// force ARM state, mask IRQs, and point `pc` at the vector. The return
    /// address convention differs per exception type exactly as the ARM
    /// reference specifies.
    pub fn exception_entry(&mut self, vector: u32, mode: Mode, ret_addr: u32, old_cpsr: crate::cpu::Cpsr) {
        self.switch_mode(mode);
        self.r[14] = ret_addr;
        if mode.has_spsr() {
            let b = mode.bank();
            self.spsrs[b] = Some(old_cpsr);
        }
        self.cpsr.thumb = false;
        self.cpsr.irq_disable = true;
        if vector == vectors::FIQ {
            self.cpsr.fiq_disable = true;
        }
        self.pc = vector;
    }

    /// Software interrupt: the return address is the instruction after the
    /// `SWI`, and the saved CPSR has the Thumb bit of the *caller*.
    pub fn swi(&mut self, ret_addr: u32, caller_thumb: bool) {
        let mut old = self.cpsr;
        old.thumb = caller_thumb;
        self.exception_entry(vectors::SWI, Mode::Supervisor, ret_addr, old);
    }
}

/// Does a conditional instruction execute?
#[inline]
pub fn cond_pass(cpu: &Cpu, c: Cond) -> bool {
    let (n, z, c_flag, v) = (cpu.cpsr.n, cpu.cpsr.z, cpu.cpsr.c, cpu.cpsr.v);
    match c {
        Cond::Al => true,
        Cond::Eq => z,
        Cond::Ne => !z,
        Cond::Cs => c_flag,
        Cond::Cc => !c_flag,
        Cond::Mi => n,
        Cond::Pl => !n,
        Cond::Vs => v,
        Cond::Vc => !v,
        Cond::Hi => c_flag && !z,
        Cond::Ls => !c_flag || z,
        Cond::Ge => n == v,
        Cond::Lt => n != v,
        Cond::Gt => !z && n == v,
        Cond::Le => z || n != v,
        Cond::Nv => false,
    }
}

#[inline]
fn set_nz(cpu: &mut Cpu, v: u32) {
    cpu.cpsr.n = v & (1 << 31) != 0;
    cpu.cpsr.z = v == 0;
}

/// A rotated 32-bit word load: the ARM7TDMI rotates so the accessed byte
/// lands in the low position instead of faulting.
#[inline]
pub fn rotate_word(value: u32, addr: u32) -> u32 {
    let r = (addr & 3) * 8;
    if r == 0 {
        value
    } else {
        value.rotate_right(r)
    }
}

/// Apply the shifter to `op2`. Returns the value and the shifter carry-out.
/// `carry_in` is the current `C` flag (used by the immediate and zero-amount
/// cases). `pc_base` is the pipeline value a register operand reads when it
/// names R15 (`mov rd, pc`, `add rd, pc, #imm`, shifted-pc operands): this
/// model keeps the pipeline PC in [`Cpu::pc`], not in `r[15]`.
pub fn shift(cpu: &Cpu, op2: Op2, carry_in: bool, pc_base: u32) -> (u32, bool) {
    match op2 {
        Op2::Imm(v) => (v, carry_in),
        Op2::Reg { rm, ty, amt } => {
            let val = if rm & 0xF == 15 { pc_base } else { cpu.reg(rm) };
            match amt {
                Amount::Imm(n) => shift_imm(val, ty, n, carry_in),
                Amount::Reg(rs) => {
                    let n = cpu.reg(rs) & 0xFF;
                    shift_reg(val, ty, n, carry_in)
                }
            }
        }
    }
}

fn shift_imm(val: u32, ty: Shift, n: u8, carry_in: bool) -> (u32, bool) {
    match ty {
        Shift::Lsl => {
            if n == 0 {
                (val, carry_in)
            } else if n < 32 {
                (val << n, val & (1 << (32 - n)) != 0)
            } else if n == 32 {
                (0, val & 1 != 0)
            } else {
                (0, false)
            }
        }
        Shift::Lsr => {
            if n == 0 {
                // LSR #0 encodes a shift by 32.
                (0, val & (1 << 31) != 0)
            } else if n < 32 {
                (val >> n, val & (1 << (n - 1)) != 0)
            } else if n == 32 {
                (0, val & (1 << 31) != 0)
            } else {
                (0, false)
            }
        }
        Shift::Asr => {
            let sv = val as i32;
            if n == 0 {
                // ASR #0 encodes a shift by 32.
                ((sv >> 31) as u32, val & (1 << 31) != 0)
            } else if n < 32 {
                ((sv >> n) as u32, val & (1 << (n - 1)) != 0)
            } else {
                ((sv >> 31) as u32, val & (1 << 31) != 0)
            }
        }
        Shift::Ror => {
            if n == 0 {
                // ROR #0 is RRX: 33-bit rotate through carry.
                ((carry_in as u32) << 31 | val >> 1, val & 1 != 0)
            } else if n & 31 == 0 {
                // ROR by exactly 32: value unchanged, carry from bit 31.
                (val, val & (1 << 31) != 0)
            } else {
                let n = n & 31;
                (val.rotate_right(n as u32), val & (1 << (n - 1)) != 0)
            }
        }
    }
}

fn shift_reg(val: u32, ty: Shift, n: u32, carry_in: bool) -> (u32, bool) {
    if n == 0 {
        return (val, carry_in);
    }
    match ty {
        Shift::Lsl => {
            if n < 32 {
                (val << n, val & (1 << (32 - n)) != 0)
            } else if n == 32 {
                (0, val & 1 != 0)
            } else {
                (0, false)
            }
        }
        Shift::Lsr => {
            if n < 32 {
                (val >> n, val & (1 << (n - 1)) != 0)
            } else if n == 32 {
                (0, val & (1 << 31) != 0)
            } else {
                (0, false)
            }
        }
        Shift::Asr => {
            let sv = val as i32;
            if n < 32 {
                ((sv >> n) as u32, val & (1 << (n - 1)) != 0)
            } else {
                ((sv >> 31) as u32, val & (1 << 31) != 0)
            }
        }
        Shift::Ror => {
            if n & 31 == 0 {
                // ROR by a multiple of 32 (>= 32): unchanged, carry bit 31.
                (val, val & (1 << 31) != 0)
            } else {
                let n = n & 31;
                (val.rotate_right(n), val & (1 << (n - 1)) != 0)
            }
        }
    }
}

/// Write `pc` from a data-processing result. v4T discards the low bits and
/// keeps the current state (`BX`/`LDR pc` are the state switches).
fn write_pc(cpu: &mut Cpu, v: u32) -> Flow {
    let thumb = cpu.cpsr.thumb;
    let addr = if thumb { v & !1 } else { v & !3 };
    Flow::Jump { addr, thumb }
}

/// Data processing. Returns control flow (non-`Next` when `pc` was written).
/// `pc_base` is the pipeline value Rn/Rm read when they name R15
/// (`mov lr, pc`, `add rd, pc, #imm`, shifted-pc operands).
#[allow(clippy::too_many_arguments)]
pub fn alu(cpu: &mut Cpu, op: AluOp, s: bool, rd: Reg, rn: Reg, op2: Op2, pc_base: u32) -> Flow {
    let cin = cpu.cpsr.c;
    let (sh_val, sh_carry) = shift(cpu, op2, cin, pc_base);
    let a = if rn & 0xF == 15 { pc_base } else { cpu.reg(rn) };
    let b = sh_val;

    // `movs pc, lr` and friends are exception returns on v4T when the S bit
    // is set outside user mode.
    let exception_return = s && rd == 15 && cpu.cpsr.mode != Mode::User;

    let result: u32;
    match op {
        AluOp::And => result = a & b,
        AluOp::Eor => result = a ^ b,
        AluOp::Sub => result = a.wrapping_sub(b),
        AluOp::Rsb => result = b.wrapping_sub(a),
        AluOp::Add => result = a.wrapping_add(b),
        AluOp::Adc => result = a.wrapping_add(b).wrapping_add(cin as u32),
        AluOp::Sbc => result = a.wrapping_sub(b).wrapping_sub(!cin as u32),
        AluOp::Rsc => result = b.wrapping_sub(a).wrapping_sub(!cin as u32),
        AluOp::Tst => result = a & b,
        AluOp::Teq => result = a ^ b,
        AluOp::Cmp => result = a.wrapping_sub(b),
        AluOp::Cmn => result = a.wrapping_add(b),
        AluOp::Orr => result = a | b,
        AluOp::Mov => result = b,
        AluOp::Bic => result = a & !b,
        AluOp::Mvn => result = !b,
    }

    if s {
        match op {
            AluOp::Add | AluOp::Cmn | AluOp::Adc => {
                let r64 = (a as u64) + (b as u64) + cin as u64;
                cpu.cpsr.c = r64 > 0xFFFF_FFFF;
                let sa = a as i32;
                let sb = b as i32;
                let sr = result as i32;
                cpu.cpsr.v = (sa < 0) == (sb < 0) && (sr < 0) != (sa < 0);
                set_nz(cpu, result);
            }
            AluOp::Sub | AluOp::Cmp | AluOp::Sbc | AluOp::Rsc | AluOp::Rsb => {
                // Carry is NOT-borrow. For SBC/RSC the subtraction includes
                // !C, and borrow propagates accordingly.
                let (minu, subtra) = if op == AluOp::Rsb || op == AluOp::Rsc {
                    (b as i64, a as i64)
                } else {
                    (a as i64, b as i64)
                };
                let borrow_extra = if op == AluOp::Sbc || op == AluOp::Rsc { if cin { 0 } else { 1 } } else { 0 };
                cpu.cpsr.c = minu >= subtra + borrow_extra as i64;
                let sa = minu as i32;
                let sb = subtra as i32;
                let sr = result as i32;
                cpu.cpsr.v = (sa < 0) != (sb < 0) && (sr < 0) != (sa < 0);
                set_nz(cpu, result);
            }
            _ => {
                // Logical ops: C = shifter carry, V unchanged.
                cpu.cpsr.c = sh_carry;
                set_nz(cpu, result);
            }
        }
    }

    if op.is_test() {
        return Flow::Next;
    }

    if rd == 15 {
        if exception_return {
            // Restore CPSR from SPSR; the return address comes from r15.
            let saved = cpu.spsr();
            cpu.set_reg(15, result);
            if let Some(cpsr) = saved {
                cpu.cpsr = cpsr;
            }
            let thumb = cpu.cpsr.thumb;
            let dest = if thumb { result & !1 } else { result & !3 };
            return Flow::Jump { addr: dest, thumb };
        }
        return write_pc(cpu, result);
    }
    cpu.set_reg(rd, result);
    Flow::Next
}

/// `MRS Rd, CPSR/SPSR`.
pub fn mrs(cpu: &mut Cpu, spsr: bool, rd: Reg) {
    let v = if spsr {
        cpu.spsr().map_or(0, |c| c.to_u32())
    } else {
        cpu.cpsr.to_u32()
    };
    cpu.set_reg(rd, v);
}

/// `MSR CPSR/SPSR_<mask>, Rm`. Control and extension bits don't exist on v4T,
/// so every written bit maps onto the flags / interrupt masks / T / mode.
pub fn msr(cpu: &mut Cpu, spsr: bool, mask: u8, rm: Reg) {
    let v = cpu.reg(rm);
    if spsr {
        if let Some(cur) = cpu.spsr() {
            let mut new = cur;
            apply_psr_bits(&mut new, v, mask);
            cpu.set_spsr(new);
        }
        return;
    }
    let mut new = cpu.cpsr;
    apply_psr_bits(&mut new, v, mask);
    if new.mode != cpu.cpsr.mode {
        cpu.switch_mode(new.mode);
    }
    cpu.cpsr = new;
}

fn apply_psr_bits(psr: &mut crate::cpu::Cpsr, v: u32, mask: u8) {
    if mask & 1 != 0 {
        // control: I, F, T, mode
        psr.irq_disable = v & (1 << 7) != 0;
        psr.fiq_disable = v & (1 << 6) != 0;
        psr.thumb = v & (1 << 5) != 0;
        psr.mode = Mode::from_bits(v as u8);
    }
    if mask & 2 != 0 {
        // extension bits: not implemented on the ARM7TDMI, ignored
    }
    if mask & 4 != 0 {
        // status bits: sticky on v4 (no saturating ops), ignored
    }
    if mask & 8 != 0 {
        psr.n = v & (1 << 31) != 0;
        psr.z = v & (1 << 30) != 0;
        psr.c = v & (1 << 29) != 0;
        psr.v = v & (1 << 28) != 0;
    }
}

/// `MUL`/`MLA`.
#[allow(clippy::too_many_arguments)]
pub fn mul(cpu: &mut Cpu, acc: bool, s: bool, rd: Reg, rm: Reg, rs: Reg, rn: Reg) -> Flow {

    let prod = (cpu.reg(rm) as u32).wrapping_mul(cpu.reg(rs) as u32);
    let result = if acc { prod.wrapping_add(cpu.reg(rn)) } else { prod };
    if s {
        set_nz(cpu, result);
    }
    if rd == 15 {
        return write_pc(cpu, result);
    }
    cpu.set_reg(rd, result);
    // Rough internal cycle cost; the accurate per-operand timing depends on
    // the multiplier value and is not worth modelling for correctness.
    cpu.pending_cycles += 4;
    Flow::Next
}

/// `UMULL/SMULL/UMLAL/SMLAL`.
#[allow(clippy::too_many_arguments)]
pub fn mull(cpu: &mut Cpu, u: bool, acc: bool, s: bool, rdlo: Reg, rdhi: Reg, rm: Reg, rs: Reg) -> Flow {
    let a = cpu.reg(rm);
    let b = cpu.reg(rs);
    let wide: u64 = if u {
        (a as u64).wrapping_mul(b as u64)
    } else {
        ((a as i32 as i64).wrapping_mul(b as i32 as i64)) as u64
    };
    let result = if acc {
        let old = ((cpu.reg(rdhi) as u64) << 32) | cpu.reg(rdlo) as u64;
        wide.wrapping_add(old)
    } else {
        wide
    };
    if s {
        set_nz(cpu, (result >> 32) as u32);
    }
    cpu.set_reg(rdlo, result as u32);
    if rdhi == 15 || rdlo == 15 {
        // Unpredictable on v4T; treat like a pc write of the low half.
        return write_pc(cpu, result as u32);
    }
    cpu.set_reg(rdhi, (result >> 32) as u32);
    cpu.pending_cycles += 6;
    Flow::Next
}

/// `SWP`/`SWPB`: read, write, return the old value (rotated like any word load).
pub fn swp<B: Bus>(cpu: &mut Cpu, bus: &mut B, byte: bool, rd: Reg, rm: Reg, rn: Reg) -> Flow {
    let addr = cpu.reg(rn);
    if byte {
        let old = bus.read(addr, Size::Byte);
        bus.write(addr, Size::Byte, cpu.reg(rm) & 0xFF);
        cpu.set_reg(rd, old);
    } else {
        let old = bus.read(addr & !3, Size::Word);
        bus.write(addr & !3, Size::Word, cpu.reg(rm));
        cpu.set_reg(rd, rotate_word(old, addr));
    }
    if rd == 15 {
        return write_pc(cpu, cpu.reg(rd));
    }
    Flow::Next
}

/// Single-register load/store. `pc_base` is the value `rn == 15` reads.
pub fn xfer<B: Bus>(cpu: &mut Cpu, bus: &mut B, x: Xfer, pc_base: u32) -> Flow {
    let off = match x.offset {
        Offset::Imm(v) => v as i32,
        Offset::Reg { rm, ty, amt } => {
            // Register offsets on v4T are limited to immediate shifts; a
            // register-specified shift in a load/store is unpredictable and
            // behaves as the plain register here.
            let base = cpu.reg(rm);
            match ty {
                Shift::Lsl => (base << amt) as i32,
                Shift::Lsr => (base >> amt) as i32,
                Shift::Asr => (((base as i32) >> amt) as u32) as i32,
                Shift::Ror => base.rotate_right(amt as u32) as i32,
            }
        }
    };
    let off = if x.up { off } else { -off };

    let raw_base = if x.rn == 15 { pc_base } else { cpu.reg(x.rn) };
    let addr = if x.pre {
        raw_base.wrapping_add(off as u32)
    } else {
        raw_base
    };

    if x.load {
        let value = match (x.size, x.sign) {
            (Size::Byte, false) => bus.read(addr, Size::Byte),
            (Size::Byte, true) => bus.read(addr, Size::Byte) as u8 as i8 as u32,
            (Size::Half, false) => {
                let v = bus.read(addr & !1, Size::Half);
                if addr & 1 != 0 {
                    v.rotate_right(8)
                } else {
                    v
                }
            }
            (Size::Half, true) => {
                let v = bus.read(addr & !1, Size::Half);
                let v = if addr & 1 != 0 { v.rotate_right(8) } else { v };
                v as u16 as i16 as u32
            }
            (Size::Word, _) => {
                let v = bus.read(addr & !3, Size::Word);
                rotate_word(v, addr)
            }
        };

        // Writeback: post-indexed always writes back; pre-indexed only with W.
        if !x.pre || x.wb {
            cpu.set_reg(x.rn, addr);
        }
        if x.rd == 15 {
            // v4T: `ldr pc` discards bits 1:0 and KEEPS the current state.
            let thumb = cpu.cpsr.thumb;
            return Flow::Jump { addr: value & !3, thumb };
        }
        cpu.set_reg(x.rd, value);
    } else {
        let value = match (x.size, x.sign) {
            (Size::Byte, _) => cpu.reg(x.rd) & 0xFF,
            (Size::Half, _) => cpu.reg(x.rd) & 0xFFFF,
            (Size::Word, _) => cpu.reg(x.rd),
        };
        let a = match x.size {
            Size::Byte => addr,
            Size::Half => addr & !1,
            Size::Word => addr & !3,
        };
        bus.write(a, x.size, value);
        if !x.pre || x.wb {
            cpu.set_reg(x.rn, addr);
        }
    }
    Flow::Next
}

/// `LDM`/`STM`. The empty-register-list quirk (loads `pc`) is applied.
#[allow(clippy::too_many_arguments)]
pub fn block<B: Bus>(cpu: &mut Cpu, bus: &mut B, load: bool, p: bool, u: bool, s: bool, w: bool, rn: Reg, mut list: u16) -> Flow {
    if list == 0 {
        // ARM7TDMI: an empty list behaves as `{pc}`.
        list = 0x8000;
    }
    let count = list.count_ones();
    let base = cpu.reg(rn);
    let start = match (p, u) {
        (false, true) => base,                          // IA
        (true, true) => base.wrapping_add(4),           // IB
        (false, false) => base - count * 4,             // DA
        (true, false) => base - count * 4,              // DB
    };
    // Writeback moves the base past the whole transfer: up for IA/IB, down
    // for DA/DB. Thumb PUSH/POP decode as STMDB/LDMIA sp! with W always set,
    // so this line *is* SP maintenance for every function prologue/epilogue.
    let end_base = if u { base + count * 4 } else { base - count * 4 };

    let user_bank = (s && load && list & 0x8000 == 0) || (s && !load);
    let mut addr = start;
    let rn_index = rn & 0xF;
    // "Base in the list": if Rn is the lowest-numbered register of a store,
    // the stored value is the original base, not the writeback value.
    let base_is_lowest = list & (1 << rn_index) != 0 && list.trailing_zeros() == rn_index as u32;

    for r in 0..16u8 {
        if list & (1 << r) == 0 {
            continue;
        }
        let a = addr & !3;
        if load {
            let v = bus.read(a, Size::Word);
            if r == 15 {
                // LDM with pc and S in a privileged mode is an exception
                // return (restore CPSR from SPSR).
                if s && cpu.cpsr.mode != Mode::User {
                    if let Some(cpsr) = cpu.spsr() {
                        cpu.cpsr = cpsr;
                        let thumb = cpu.cpsr.thumb;
                        let dest = if thumb { v & !1 } else { v & !3 };
                        if w {
                            cpu.set_reg(rn, end_base);
                        }
                        return Flow::Jump { addr: dest, thumb };
                    }
                }
                if s && user_bank {
                    // LDM {pc}^ in user mode is unpredictable; treat as plain.
                }
                cpu.r[15] = v & !1;
            } else if user_bank {
                // Transfer the *user-mode* registers from a privileged mode.
                set_user_reg(cpu, r, v);
            } else {
                cpu.r[r as usize] = v;
            }
        } else {
            let v = if user_bank {
                get_user_reg(cpu, r)
            } else if r as u32 == rn_index as u32 && base_is_lowest {
                base
            } else {
                cpu.r[r as usize]
            };
            bus.write(a, Size::Word, v);
        }
        addr = addr.wrapping_add(4);
    }

    if w {
        cpu.set_reg(rn, end_base);
    }
    if load && list & 0x8000 != 0 && !(s && cpu.cpsr.mode != Mode::User && cpu.spsr().is_some()) {
        let thumb = cpu.cpsr.thumb;
        return Flow::Jump { addr: cpu.r[15], thumb };
    }
    Flow::Next
}

fn set_user_reg(cpu: &mut Cpu, r: u8, v: u32) {
    if r < 8 {
        cpu.r[r as usize] = v;
    } else if r < 13 {
        if cpu.cpsr.mode == Mode::Fiq {
            cpu.nonfiq_r8_r12[(r - 8) as usize] = v;
        } else {
            cpu.r[r as usize] = v;
        }
    } else if r == 13 || r == 14 {
        let b = crate::cpu::Mode::User.bank();
        let (sp, lr) = cpu.banks[b];
        if r == 13 {
            cpu.banks[b] = (v, lr);
        } else {
            cpu.banks[b] = (sp, v);
        }
        if cpu.cpsr.mode == Mode::User || cpu.cpsr.mode == Mode::System {
            cpu.r[r as usize] = v;
        }
    } else {
        cpu.r[r as usize] = v;
    }
}

fn get_user_reg(cpu: &Cpu, r: u8) -> u32 {
    if r < 8 {
        cpu.r[r as usize]
    } else if r < 13 {
        if cpu.cpsr.mode == Mode::Fiq {
            cpu.nonfiq_r8_r12[(r - 8) as usize]
        } else {
            cpu.r[r as usize]
        }
    } else if r == 13 || r == 14 {
        let b = crate::cpu::Mode::User.bank();
        let (sp, lr) = cpu.banks[b];
        if r == 13 {
            sp
        } else {
            lr
        }
    } else {
        cpu.r[r as usize]
    }
}

/// `B`/`BL` in ARM state (and the interpreter's merged Thumb `BL` when
/// `thumb_link` is set: the pair's effective `lr` is `(addr + 4) | 1`).
#[allow(clippy::too_many_arguments)]
pub fn branch(cpu: &mut Cpu, link: bool, target: u32, addr: u32, len: u32, thumb_link: bool) -> Flow {
    if link {
        let lr = if thumb_link { (addr + 4) | 1 } else { addr + len };
        cpu.r[14] = lr;
    }
    let thumb = cpu.cpsr.thumb;
    Flow::Jump { addr: target & !1, thumb }
}

/// Thumb `BL` prefix on its own (suffix not adjacent): `lr = (pc+4) + off<<12`
/// with no state change.
pub fn thumb_bl_prefix(cpu: &mut Cpu, addr: u32, off: i32) -> Flow {
    cpu.r[14] = (addr + 4).wrapping_add((off as i64 as u32).wrapping_shl(12));
    Flow::Next
}

/// Thumb `BL` suffix on its own: `pc = lr + (off11 << 1)` — the low half is
/// UNSIGNED (the pair's sign lives in the combined 23-bit offset) — then
/// `lr = (pc+2)|1`. `off` here is the raw 11-bit field.
pub fn thumb_bl_suffix(cpu: &mut Cpu, addr: u32, off: u32) -> Flow {
    let target = cpu.r[14].wrapping_add((off & 0x7FF) << 1);
    cpu.r[14] = (addr + 2) | 1;
    Flow::Jump { addr: target & !1, thumb: true }
}

/// `BX Rm`: the v4T state switch. `pc_base` is the pipeline value the
/// instruction reads when `bx pc` is used (thumb→ARM trampolines): this model
/// keeps the pipeline PC in [`Cpu::pc`], so the dispatcher supplies it —
/// `bx pc` therefore switches to ARM state at the aligned next address.
pub fn bx(cpu: &mut Cpu, rm: Reg, pc_base: u32) -> Flow {
    let (v, thumb) = if rm & 0xF == 15 {
        (pc_base, false)
    } else {
        let v = cpu.reg(rm);
        (v, v & 1 != 0)
    };
    Flow::Jump { addr: v & !1, thumb }
}

/// An undefined instruction: UNDEFINED-instruction exception.
pub fn undefined(cpu: &mut Cpu, addr: u32, len: u32) {
    let ret = addr + len;
    let old = cpu.cpsr;
    cpu.exception_entry(vectors::UNDEFINED, Mode::Undefined, ret, old);
}
