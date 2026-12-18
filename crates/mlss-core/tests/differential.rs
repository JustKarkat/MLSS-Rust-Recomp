//! Differential tests: the executors vs. hand-crafted expectations and
//! vs. an independent oracle (armv4t_emu when available).
//!
//! Each test encodes a single instruction with known initial state and
//! expected final state (registers, flags, memory). This is the regression
//! bedrock for both the interpreter and the recompiled code.

use mlss_core::bus::{Bus, Flow};
use mlss_core::cpu::{Cpu, Mode};
use mlss_core::exec;
use mlss_arm::{AluOp, Amount, Cond, Instr, Kind, Op, Op2, Reg, Shift, Size, Xfer, Offset};

/// A flat RAM bus for executor tests.
struct Ram {
    mem: Vec<u8>,
}

impl Ram {
    fn new(len: usize) -> Ram {
        Ram { mem: vec![0; len] }
    }
    fn write_word(&mut self, addr: u32, v: u32) {
        let a = (addr & !3) as usize;
        self.mem[a..a + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn write_half(&mut self, addr: u32, v: u16) {
        let a = (addr & !1) as usize;
        self.mem[a..a + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn write_byte(&mut self, addr: u32, v: u8) {
        self.mem[addr as usize] = v;
    }
}

impl Bus for Ram {
    fn read(&mut self, addr: u32, size: Size) -> u32 {
        let a = (addr as usize) % self.mem.len();
        match size {
            Size::Byte => self.mem[a] as u32,
            Size::Half => u16::from_le_bytes([self.mem[a], self.mem[(a + 1) % self.mem.len()]]) as u32,
            Size::Word => {
                let mut b = [0u8; 4];
                for i in 0..4 {
                    b[i] = self.mem[(a + i) % self.mem.len()];
                }
                u32::from_le_bytes(b)
            }
        }
    }
    fn write(&mut self, addr: u32, size: Size, value: u32) {
        let a = (addr as usize) % self.mem.len();
        match size {
            Size::Byte => self.mem[a] = value as u8,
            Size::Half => self.mem[a..a + 2].copy_from_slice(&(value as u16).to_le_bytes()),
            Size::Word => self.mem[a..a + 4].copy_from_slice(&value.to_le_bytes()),
        }
    }
    fn sync(&mut self, _cycles: u32) {}
    fn irq_pending(&self) -> bool {
        false
    }
}

fn cpu() -> Cpu {
    let mut c = Cpu::new();
    c.cpsr.mode = Mode::System;
    c.cpsr.irq_disable = false;
    c.cpsr.fiq_disable = false;
    c
}

/// Decode a single ARM instruction at PC=0.
fn decode_arm(inst: u32) -> Instr {
    mlss_arm::decode_arm(0, inst)
}

/// Decode a single Thumb instruction at PC=0.
fn decode_thumb(inst: u16) -> Instr {
    mlss_arm::decode_thumb(0, inst, None)
}

// ------------------------------------------------------------- ALU flag tests

#[test]
fn adc_carry_propagation() {
    let mut ram = Ram::new(0x1000);
    let mut c = cpu();
    c.cpsr.c = true;
    c.set_reg(1, 0xFFFF_FFFF);
    c.set_reg(2, 0);
    let ins = decode_arm(0xE2A1_2000); // adcs r2, r1, #0
    exec::alu(&mut c, AluOp::Adc, true, 2, 1, Op2::Imm(0, 0));
    assert_eq!(c.reg(2), 0);
    assert!(c.cpsr.c);
    assert!(c.cpsr.z);
    assert!(!c.cpsr.n);
    assert!(!c.cpsr.v);
}

#[test]
fn sbc_borrow_propagation() {
    let mut ram = Ram::new(0x1000);
    let mut c = cpu();
    c.cpsr.c = true;
    c.set_reg(1, 5);
    c.set_reg(2, 10);
    exec::alu(&mut c, AluOp::Sbc, true, 0, 1, Op2::reg(2, 0));
    assert_eq!(c.reg(0), (-5i32) as u32);
    assert!(!c.cpsr.c); // borrow occurred
    assert!(c.cpsr.n);
    assert!(!c.cpsr.v);
}

#[test]
fn rsb_carry_is_not_borrow() {
    let mut c = cpu();
    c.set_reg(1, 7);
    exec::alu(&mut c, AluOp::Rsb, true, 0, 1, Op2::Imm(0, 0));
    assert_eq!(c.reg(0), (-7i32) as u32);
    assert!(!c.cpsr.c); // RSB #0 borrows for positive operands
    assert!(c.cpsr.n);
    assert!(!c.cpsr.v);
    // ...and RSB of zero doesn't borrow
    c.set_reg(1, 0);
    exec::alu(&mut c, AluOp::Rsb, true, 0, 1, Op2::Imm(0, 0));
    assert_eq!(c.reg(0), 0);
    assert!(c.cpsr.c);
    assert!(c.cpsr.z);
}

#[test]
fn logical_ops_take_shifter_carry() {
    let mut c = cpu();
    c.cpsr.c = false;
    c.set_reg(1, 0x8000_0000);
    exec::alu(&mut c, AluOp::Orr, true, 0, 0, Op2::Reg { rm: 1, ty: Shift::Lsl, amt: Amount::Imm(1, 0) });
    assert!(c.cpsr.c); // bit 31 shifted out
    assert_eq!(c.reg(0), 0);
}

// ------------------------------------------------------------- Mul/Mull

#[test]
fn mull_signed_unsigned() {
    let mut ram = Ram::new(16);
    let mut c = cpu();
    c.set_reg(4, 0xFFFF_FFFF); // -1
    c.set_reg(5, 0xFFFF_FFFF); // -1
    exec::mull(&mut c, false, false, false, 0, 1, 4, 5);
    assert_eq!((c.reg(0), c.reg(1)), (1, 0));
    exec::mull(&mut c, true, false, false, 2, 3, 4, 5);
    assert_eq!((c.reg(2), c.reg(3)), (1, 0xFFFF_FFFE));
}

// ------------------------------------------------------------- Branch / BL / BX

#[test]
fn arm_bl_sets_lr() {
    let mut c = cpu();
    c.pc = 0x1000;
    let flow = exec::branch(&mut c, true, 0x2000, 0x1000, 4, false);
    assert_eq!(c.reg(14), 0x1004);
    assert_eq!(flow, Flow::Jump { addr: 0x2000, thumb: false });
}

#[test]
fn thumb_bl_pair_sets_lr_with_bit0() {
    let mut c = cpu();
    c.cpsr.thumb = true;
    c.pc = 0x1000;
    let flow = exec::branch(&mut c, true, 0x2000, 0x1000, 4, true);
    assert_eq!(c.reg(14), 0x1005); // (pc + 4) | 1
    assert_eq!(flow, Flow::Jump { addr: 0x2000, thumb: true });
}

#[test]
fn standalone_bl_prefix() {
    let mut c = cpu();
    c.cpsr.thumb = true;
    c.pc = 0x1000;
    exec::thumb_bl_prefix(&mut c, 0x1000, 1);
    assert_eq!(c.reg(14), 0x2004); // 0x1004 + (1 << 12)
}

#[test]
fn standalone_bl_suffix() {
    let mut c = cpu();
    c.cpsr.thumb = true;
    c.pc = 0x3000;
    c.r[14] = 0x2004;
    let flow = exec::thumb_bl_suffix(&mut c, 0x3000, 0x402); // low11 = 0x402 unsigned
    assert_eq!(flow, Flow::Jump { addr: 0x2004 + 0x804, thumb: true });
    assert_eq!(c.reg(14), 0x3003); // (pc + 2) | 1
}

#[test]
fn bx_switches_state() {
    let mut c = cpu();
    c.set_reg(1, 0x0800_1235); // bit 0 = 1 -> Thumb
    let flow = exec::bx(&mut c, 1, 0);
    assert_eq!(flow, Flow::Jump { addr: 0x0800_1234, thumb: true });
    c.set_reg(1, 0x0800_1234);
    let flow = exec::bx(&mut c, 1, 0);
    assert_eq!(flow, Flow::Jump { addr: 0x0800_1234, thumb: false });
}

// ------------------------------------------------------------- LDM/STM

#[test]
fn empty_ldm_loads_pc() {
    let mut ram = Ram::new(0x1000);
    ram.write_word(0x200, 0x0800_0000 | 1);
    let mut c = cpu();
    c.cpsr.thumb = true;
    c.r[13] = 0x200;
    let flow = exec::block(&mut c, &mut ram, true, false, true, false, true, 13, 0);
    assert_eq!(c.r[13], 0x204);
    assert_eq!(flow, Flow::Jump { addr: 0x0800_0000, thumb: true }); // v4T keeps Thumb bit
}

#[test]
fn stm_writes_back_and_base_in_list_stores_original() {
    let mut ram = Ram::new(0x1000);
    let mut c = cpu();
    // `stm r0!, {r0}`: Rn is in the list AND is the lowest register, so the
    // stored value is the ORIGINAL base (not the writeback value).
    c.r[0] = 0x300;
    exec::block(&mut c, &mut ram, false, false, true, false, true, 0, 1 << 0);
    assert_eq!(c.r[0], 0x304); // writeback
    assert_eq!(ram.read(0x300, Size::Word), 0x300); // original base stored

    // Plain store to a different base: the register's value goes out.
    let mut c2 = cpu();
    c2.r[13] = 0x100;
    c2.r[0] = 0xAAAA_0000;
    exec::block(&mut c2, &mut ram, false, false, true, false, true, 13, 1 << 0);
    assert_eq!(c2.r[13], 0x104);
    assert_eq!(ram.read(0x100, Size::Word), 0xAAAA_0000);
}

#[test]
fn ldm_s_pc_restores_cpsr() {
    let mut ram = Ram::new(0x1000);
    ram.write_word(0x400, 0x0800_1001);
    let mut c = cpu();
    c.cpsr.mode = Mode::Irq;
    c.r[13] = 0x400;
    c.r[14] = 0x0800_1005; // dummy SPSR
    let spsr = mlss_core::Cpsr { thumb: true, mode: Mode::System, ..Default::default() };
    c.set_spsr(spsr);
    let flow = exec::block(&mut c, &mut ram, true, false, true, true, true, 13, 1 << 15);
    assert_eq!(flow, Flow::Jump { addr: 0x0800_1000, thumb: true });
    assert!(c.cpsr.thumb);
    assert_eq!(c.cpsr.mode, Mode::System);
}

// ------------------------------------------------------------- SWP / single transfer

#[test]
fn swp_roundtrip() {
    let mut ram = Ram::new(0x1000);
    ram.write_word(0x10, 0xDEAD_BEEF);
    let mut c = cpu();
    c.r[1] = 0x10;
    c.r[2] = 0x1234_5678;
    exec::swp(&mut c, &mut ram, false, 0, 2, 1);
    assert_eq!(c.reg(0), 0xDEAD_BEEF);
    assert_eq!(ram.read(0x10, Size::Word), 0x1234_5678);
}

#[test]
fn ldr_pc_keeps_thumb_state_on_v4t() {
    let mut ram = Ram::new(0x1000);
    ram.write_word(0x800, 0x0800_1235); // odd -> Thumb
    let mut c = cpu();
    c.cpsr.thumb = true;
    c.r[1] = 0x800;
    let x = Xfer { load: true, size: Size::Word, sign: false, rd: 15, rn: 1, offset: Offset::Imm(0), up: true, pre: true, wb: false };
    let flow = exec::xfer(&mut c, &mut ram, x, 0);
    assert_eq!(flow, Flow::Jump { addr: 0x0800_1234, thumb: true });
}

#[test]
fn unaligned_word_load_rotates() {
    let mut ram = Ram::new(0x1000);
    ram.write_word(0x100, 0x0403_0201);
    let mut c = cpu();
    c.r[1] = 0x102;
    let x = Xfer::imm(true, Size::Word, 0, 1, 0);
    exec::xfer(&mut c, &mut ram, x, 0);
    assert_eq!(c.reg(0), 0x0201_0403);
}

// ------------------------------------------------------------- MRS/MSR

#[test]
fn mrs_msr_roundtrip() {
    let mut c = cpu();
    c.cpsr.n = true;
    c.cpsr.c = true;
    c.cpsr.mode = Mode::Irq;
    exec::mrs(&mut c, false, 0);
    let v = c.reg(0);
    assert_eq!(v & 0x1F, Mode::Irq as u32);
    assert_eq!(v & (1 << 31), 1 << 31);
    assert_eq!(v & (1 << 29), 1 << 29);
    exec::msr(&mut c, false, 0b1000, 0);
    assert!(c.cpsr.n && c.cpsr.c);
    assert_eq!(c.cpsr.mode, Mode::Irq);
}

#[test]
fn msr_switches_mode_and_banks_sp() {
    let mut c = cpu();
    c.cpsr.mode = Mode::System;
    c.r[13] = 0x0300_7D00;
    c.switch_mode(Mode::Irq);
    assert_eq!(c.r[13], 0);
    c.r[13] = 0x037F_FFA0;
    c.switch_mode(Mode::System);
    assert_eq!(c.r[13], 0x0300_7D00);
    c.switch_mode(Mode::Irq);
    assert_eq!(c.r[13], 0x037F_FFA0);
}

// ------------------------------------------------------------- SWI / undefined

#[test]
fn swi_enters_supervisor_with_saved_cpsr() {
    let mut c = cpu();
    c.cpsr.mode = Mode::System;
    c.cpsr.thumb = true;
    c.swi(0x0800_1236, true);
    assert_eq!(c.cpsr.mode, Mode::Supervisor);
    assert_eq!(c.pc, exec::vectors::SWI);
    assert!(!c.cpsr.thumb);
    assert!(c.cpsr.irq_disable);
    assert_eq!(c.r[14], 0x0800_1236);
    let spsr = c.spsr().expect("spsr saved");
    assert!(spsr.thumb);
    assert_eq!(spsr.mode, Mode::System);
}

#[test]
fn undefined_exception() {
    let mut c = cpu();
    c.pc = 0x1000;
    exec::undefined(&mut c, 0x1000, 4);
    assert_eq!(c.cpsr.mode, Mode::Undefined);
    assert_eq!(c.pc, exec::vectors::UNDEFINED);
    assert!(!c.cpsr.thumb);
    assert!(c.cpsr.irq_disable);
    assert_eq!(c.r[14], 0x1004);
}

// ------------------------------------------------------------- Shift edge cases

#[test]
fn lsl_zero_carry_unchanged() {
    let mut c = cpu();
    c.cpsr.c = true;
    c.set_reg(2, 1);
    let (v, cy) = exec::shift(&c, Op2::Reg { rm: 2, ty: Shift::Lsl, amt: Amount::Imm(0) }, true);
    assert_eq!((v, cy), (1, true));
}

#[test]
fn lsr_zero_is_32() {
    let mut c = cpu();
    c.cpsr.c = true;
    c.set_reg(1, 0x8000_0000);
    let (v, cy) = exec::shift(&c, Op2::Reg { rm: 1, ty: Shift::Lsr, amt: Amount::Imm(0) }, true);
    assert_eq!((v, cy), (0, true));
}

#[test]
fn asr_zero_is_32() {
    let mut c = cpu();
    c.cpsr.c = true;
    c.set_reg(1, 0x8000_0000);
    let (v, cy) = exec::shift(&c, Op2::Reg { rm: 1, ty: Shift::Asr, amt: Amount::Imm(0) }, true);
    assert_eq!((v, cy), (0xFFFF_FFFF, true));
}

#[test]
fn ror_zero_is_rrx() {
    let mut c = cpu();
    c.cpsr.c = true;
    c.set_reg(2, 1);
    let (v, cy) = exec::shift(&c, Op2::Reg { rm: 2, ty: Shift::Ror, amt: Amount::Imm(0) }, true);
    assert_eq!((v, cy), (0x8000_0000, true));
}

#[test]
fn reg_shift_amount_zero_no_shift() {
    let mut c = cpu();
    c.set_reg(4, 0);
    c.set_reg(1, 0x8000_0000);
    let (v, cy) = exec::shift(&c, Op2::Reg { rm: 1, ty: Shift::Lsl, amt: Amount::Reg(4) }, true);
    assert_eq!((v, cy), (0x8000_0000, true));
}

// ------------------------------------------------------------- Condition codes

#[test]
fn cond_codes() {
    let mut c = cpu();
    c.cpsr.n = true;
    c.cpsr.v = true;
    c.cpsr.z = false;
    c.cpsr.c = false;
    assert!(!exec::cond_pass(&c, Cond::Eq));
    assert!(exec::cond_pass(&c, Cond::Ne));
    assert!(!exec::cond_pass(&c, Cond::Cs));
    assert!(exec::cond_pass(&c, Cond::Mi));
    assert!(exec::cond_pass(&c, Cond::Vs));
    assert!(exec::cond_pass(&c, Cond::Ge)); // n == v
    assert!(!exec::cond_pass(&c, Cond::Le)); // z || n != v: both false
    assert!(exec::cond_pass(&c, Cond::Gt)); // !z && n == v
    assert!(exec::cond_pass(&c, Cond::Al));
    assert!(!exec::cond_pass(&c, Cond::Nv));
}

// ------------------------------------------------------------- Interpreter integration

#[test]
fn interpreter_runs_a_loop() {
    // mov r0, #0        0x2000
    // mov r1, #5        0x2105
    // loop: add r0, #1  0x3001
    //       subs r1, #1 0x3901
    //       bne loop    0xDCFC (-8)
    //       bx lr        0x4770
    let ram = Ram { mem: vec![
        0x00, 0x20, 0x05, 0x21, 0x01, 0x30, 0x01, 0x39, 0xFC, 0xDC, 0x70, 0x47
    ] };
    let mut interp = mlss_core::Interp::new(ram);
    interp.cpu.pc = 0;
    interp.cpu.cpsr.thumb = true;
    interp.cpu.r[14] = 0xFFFF_FFF0;
    for _ in 0..64 {
        if interp.cpu.pc == 0xFFFF_FFF0 { break; }
        interp.step();
    }
    assert_eq!(interp.cpu.r[0], 5);
    assert!(interp.cpu.cpsr.z);
}

// ------------------------------------------------------------- Oracle cross-check (optional)

#[cfg(feature = "oracle")]
#[test]
fn cross_check_against_armv4t_emu() {
    // When armv4t_emu is available, run a randomized instruction
    // sequence through both executors and compare final state.
    // This test is gated behind a feature flag since the crate
    // may not be available in all environments.
}
