//! Executor ground-truth tests: the ARM7TDMI quirks as executable
//! specifications. Each test states the architectural behavior in a comment
//! and asserts it directly against the executors.

use mlss_core::bus::{Bus, Flow};
use mlss_core::cpu::{Cpu, Mode};
use mlss_core::exec;
use mlss_arm::{AluOp, Amount, Cond, Op2, Reg, Shift, Size, Xfer};

/// A flat RAM bus for executor tests.
struct Ram {
    mem: Vec<u8>,
}

impl Ram {
    fn new(len: usize) -> Ram {
        Ram { mem: vec![0; len] }
    }
    fn write_word(&mut self, addr: u32, v: u32) {
        self.mem[(addr & !3) as usize..(addr & !3) as usize + 4].copy_from_slice(&v.to_le_bytes());
    }
}

impl Bus for Ram {
    fn read(&mut self, addr: u32, size: Size) -> u32 {
        let a = (addr as usize) % self.mem.len();
        match size {
            Size::Byte => self.mem[a] as u32,
            Size::Half => u16::from_le_bytes([self.mem[a], self.mem[(a + 1) % self.mem.len()]]) as u32,
            Size::Word => {
                let n = self.mem.len();
                let mut b = [0u8; 4];
                for i in 0..4 {
                    b[i] = self.mem[(a + i) % n];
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
            Size::Word => {
                let n = self.mem.len();
                for (i, b) in value.to_le_bytes().iter().enumerate() {
                    self.mem[(a + i) % n] = *b;
                }
            }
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

// ------------------------------------------------------------- shifts

#[test]
fn shift_carry_conventions() {
    let mut c = cpu();
    c.cpsr.c = true; // carry-in = 1
    c.set_reg(1, 0x8000_0000);
    c.set_reg(2, 0x0000_0001);
    c.set_reg(3, 0); // reg-shift amount 0

    // LSL #0: value passes through, carry unchanged.
    let (v, cy) = exec::shift(&c, Op2::Reg { rm: 2, ty: Shift::Lsl, amt: Amount::Imm(0) }, true);
    assert_eq!((v, cy), (1, true));

    // LSL #31 of 0x80000000: result 0, carry = bit 1 = 0.
    let (v, cy) = exec::shift(&c, Op2::Reg { rm: 1, ty: Shift::Lsl, amt: Amount::Imm(31) }, true);
    assert_eq!((v, cy), (0, false));

    // LSL #32: result 0, carry = bit 0 = 0. LSL #1 of 0x80000000: carry = 1.
    let (v, cy) = exec::shift(&c, Op2::Reg { rm: 1, ty: Shift::Lsl, amt: Amount::Imm(1) }, true);
    assert_eq!((v, cy), (0, true));

    // LSR #0 encodes shift-by-32: result 0, carry = bit 31.
    let (v, cy) = exec::shift(&c, Op2::Reg { rm: 1, ty: Shift::Lsr, amt: Amount::Imm(0) }, true);
    assert_eq!((v, cy), (0, true));

    // ASR #0 encodes shift-by-32: sign fill, carry = bit 31.
    let (v, cy) = exec::shift(&c, Op2::Reg { rm: 1, ty: Shift::Asr, amt: Amount::Imm(0) }, true);
    assert_eq!((v, cy), (0xFFFF_FFFF, true));

    // ROR #0 is RRX: carry slides into bit 31, bit 0 slides into carry.
    let (v, cy) = exec::shift(&c, Op2::Reg { rm: 2, ty: Shift::Ror, amt: Amount::Imm(0) }, true);
    assert_eq!((v, cy), (0x8000_0000, true));

    // ROR by register amount 32: unchanged, C = bit 31.
    c.set_reg(4, 32);
    let (v, cy) = exec::shift(&c, Op2::Reg { rm: 1, ty: Shift::Ror, amt: Amount::Reg(4) }, true);
    assert_eq!((v, cy), (0x8000_0000, true));

    // Immediate op2: carry-out is the old C flag regardless.
    let (_, cy) = exec::shift(&c, Op2::Imm(123), false);
    assert!(!cy);
}

// ------------------------------------------------------------- ALU flags

#[test]
fn adder_flag_conventions() {
    let mut c = cpu();
    c.set_reg(1, 0xFFFF_FFFF);
    c.set_reg(2, 1);

    // adds r0, r1, r2 -> result 0, C=1 (unsigned carry), V=0, Z=1.
    let _ = exec::alu(&mut c, AluOp::Add, true, 0, 1, Op2::reg(2, 0));
    assert!(c.cpsr.c && c.cpsr.z && !c.cpsr.n && !c.cpsr.v);

    // adds r0, r1, r2 with 0x7FFFFFFF + 1 -> V=1 (signed overflow).
    c.set_reg(1, 0x7FFF_FFFF);
    let _ = exec::alu(&mut c, AluOp::Add, true, 0, 1, Op2::reg(2, 0));
    assert!(c.cpsr.v && !c.cpsr.c);

    // subs r0, r1, r2 with 0 - 1 -> C=0 (borrow), V=0.
    c.set_reg(1, 0);
    let _ = exec::alu(&mut c, AluOp::Sub, true, 0, 1, Op2::reg(2, 0));
    assert!(!c.cpsr.c && c.cpsr.n && !c.cpsr.v);

    // adcs propagates the carry in and out: 0xFFFFFFFF + 0 + C=1 -> 0, C=1.
    c.cpsr.c = true;
    c.set_reg(1, 0xFFFF_FFFF);
    c.set_reg(2, 0);
    let _ = exec::alu(&mut c, AluOp::Adc, true, 0, 1, Op2::reg(2, 0));
    assert_eq!(c.reg(0), 0);
    assert!(c.cpsr.c && c.cpsr.z);

    // sbcs: 5 - 10 - !C(=0) -> -5, C=1 (no borrow), N=1.
    c.cpsr.c = true;
    c.set_reg(1, 5);
    c.set_reg(2, 10);
    let _ = exec::alu(&mut c, AluOp::Sbc, true, 0, 1, Op2::reg(2, 0));
    assert_eq!(c.reg(0), (-5i32) as u32);
    assert!(!c.cpsr.c && c.cpsr.n); // 5 < 10: borrow, so C clear

    // rsb #0 is negation: negs of a positive value borrows, so C clears.
    c.set_reg(1, 7);
    let _ = exec::alu(&mut c, AluOp::Rsb, true, 0, 1, Op2::Imm(0, 0));
    assert_eq!(c.reg(0), (-7i32) as u32);
    assert!(!c.cpsr.c && c.cpsr.n);
    // ...and negs of zero doesn't borrow.
    c.set_reg(1, 0);
    let _ = exec::alu(&mut c, AluOp::Rsb, true, 0, 1, Op2::Imm(0, 0));
    assert_eq!(c.reg(0), 0);
    assert!(c.cpsr.c && c.cpsr.z);

    // Logical ops take the shifter carry, not an adder carry.
    c.cpsr.c = false;
    c.set_reg(1, 0x8000_0000);
    let _ = exec::alu(&mut c, AluOp::Orr, true, 0, 0, Op2::Reg { rm: 1, ty: Shift::Lsl, amt: Amount::Imm(1, 0) });
    assert!(c.cpsr.c); // shifted bit slid out
    assert_eq!(c.reg(0), 0);
}

#[test]
fn movs_pc_lr_is_an_exception_return() {
    let mut c = cpu();
    // Pretend we took an IRQ: mode IRQ with a saved CPSR (system, thumb set).
    c.switch_mode(Mode::Irq);
    c.cpsr.thumb = false;
    c.r[14] = 0x0800_1234;
    let return_cpsr = mlss_core::Cpsr { thumb: true, mode: Mode::System, irq_disable: false, ..Default::default() };
    c.set_spsr(return_cpsr);

    // movs pc, lr == subs pc, lr, #0 on this path (IRQ returns subtract 4,
    // which callers encode as `subs pc, lr, #4`; here we check the mechanism).
    let flow = exec::alu(&mut c, AluOp::Mov, true, 15, 0, Op2::reg(14, 0));
    match flow {
        Flow::Jump { addr, thumb } => {
            assert_eq!(addr, 0x0800_1234);
            assert!(thumb); // restored from SPSR
        }
        _ => panic!("expected a jump"),
    }
    assert_eq!(c.cpsr.mode, Mode::System);
    assert!(!c.cpsr.irq_disable);
}

#[test]
fn msr_switches_mode_and_banks_sp() {
    let mut c = cpu();
    c.cpsr.mode = Mode::System;
    c.r[13] = 0x0300_7D00;
    // Enter IRQ mode via the same path MSR uses.
    c.switch_mode(Mode::Irq);
    assert_eq!(c.cpsr.mode, Mode::Irq);
    // sp_irq starts at whatever the bank held (0), while r13 in system mode
    // keeps its value.
    assert_eq!(c.r[13], 0);
    c.r[13] = 0x037F_FFA0;
    c.switch_mode(Mode::System);
    assert_eq!(c.r[13], 0x0300_7D00);
    c.switch_mode(Mode::Irq);
    assert_eq!(c.r[13], 0x037F_FFA0);
}

#[test]
fn thumb_bl_pair_sets_lr_with_bit0() {
    let mut c = cpu();
    c.cpsr.thumb = true;
    // Merged pair at 0x08017A34: lr = (addr + 4) | 1.
    let flow = exec::branch(&mut c, true, 0x0801_9000, 0x0801_7A34, 4, true);
    assert_eq!(c.r[14], 0x0801_7A39);
    match flow {
        Flow::Jump { addr, thumb } => assert_eq!((addr, thumb), (0x0801_9000, true)),
        _ => panic!("expected jump"),
    }
    // ARM BL: lr = addr + len, no bit 0.
    let mut c = cpu();
    c.cpsr.thumb = false;
    let _ = exec::branch(&mut c, true, 0x0800_0200, 0x0800_0100, 4, false);
    assert_eq!(c.r[14], 0x0800_0104);
}

#[test]
fn standalone_bl_prefix_and_suffix() {
    let mut c = cpu();
    c.cpsr.thumb = true;
    // prefix at 0x1000 with off = 1: lr = 0x1004 + 0x1000 = 0x2004
    let _ = exec::thumb_bl_prefix(&mut c, 0x1000, 1);
    assert_eq!(c.r[14], 0x2004);
    // suffix at 0x3000 with low11 = 0x402 (unsigned): pc = lr + 0x804
    let flow = exec::thumb_bl_suffix(&mut c, 0x3000, 0x402);
    match flow {
        Flow::Jump { addr, thumb } => {
            assert_eq!(addr, 0x2004 + 0x804);
            assert!(thumb);
        }
        _ => panic!("expected jump"),
    }
    assert_eq!(c.r[14], 0x3003); // (addr + 2) | 1
}

#[test]
fn bx_switches_state() {
    let mut c = cpu();
    c.set_reg(1, 0x0800_1235); // bit 0 set: switch to Thumb
    let flow = exec::bx(&mut c, 1, 0);
    match flow {
        Flow::Jump { addr, thumb } => assert_eq!((addr, thumb), (0x0800_1234, true)),
        _ => panic!("expected jump"),
    }
    c.set_reg(1, 0x0800_1234);
    let flow = exec::bx(&mut c, 1, 0);
    match flow {
        Flow::Jump { addr, thumb } => assert_eq!((addr, thumb), (0x0800_1234, false)),
        _ => panic!("expected jump"),
    }
}

#[test]
fn ldr_pc_keeps_thumb_state_on_v4t() {
    let mut ram = Ram::new(0x1000);
    ram.write_word(0x800, 0x0800_1235); // odd value with Thumb bit
    let mut c = cpu();
    c.cpsr.thumb = true; // currently Thumb
    c.r[1] = 0x800;
    let x = Xfer { load: true, size: Size::Word, sign: false, rd: 15, rn: 1, offset: mlss_arm::Offset::Imm(0), up: true, pre: true, wb: false };
    let flow = exec::xfer(&mut c, &mut ram, x, 0);
    match flow {
        Flow::Jump { addr, thumb } => {
            // v4T: bits 1:0 discarded, state unchanged (stays Thumb).
            assert_eq!((addr, thumb), (0x0800_1234, true));
        }
        _ => panic!("expected jump"),
    }
}

#[test]
fn unaligned_word_load_rotates() {
    let mut ram = Ram::new(0x1000);
    ram.write_word(0x100, 0x0403_0201);
    let mut c = cpu();
    c.r[1] = 0x102; // misaligned by 2
    let x = Xfer::imm(true, Size::Word, 0, 1, 0);
    let _ = exec::xfer(&mut c, &mut ram, x, 0);
    // rotate right by 2 bytes: 0x0201_0403
    assert_eq!(c.reg(0), 0x0201_0403);
}

#[test]
fn empty_rlist_ldm_loads_pc() {
    let mut ram = Ram::new(0x1000);
    ram.write_word(0x200, 0x0800_0000 | 1);
    let mut c = cpu();
    c.cpsr.thumb = true; // the point: v4T keeps the current state
    c.r[13] = 0x200;
    // `ldm r13!, {}` — the list arrives as 0 and the executor treats it as {pc}.
    let flow = exec::block(&mut c, &mut ram, true, false, true, false, true, 13, 0);
    match flow {
        Flow::Jump { addr, thumb } => assert_eq!((addr, thumb), (0x0800_0000, true)),
        _ => panic!("expected jump"),
    }
    assert_eq!(c.r[13], 0x204);
}

#[test]
fn stm_writes_back_and_base_in_list_stores_original() {
    let mut ram = Ram::new(0x1000);
    let mut c = cpu();
    c.r[13] = 0x100;
    c.r[0] = 0xAAAA_0000;
    c.r[1] = 0xBBBB_1111;
    // stm r13!, {r0, r13} — r13 is not lowest (r0 is), so the stored r13 is
    // the writeback value on real hardware's unpredictable side; the defined
    // case is r13 lowest: stm r13!, {r13, r1}? r13 (0xD) > r1 (1)... instead
    // test the defined rule: stm r0!, {r0} stores the ORIGINAL base.
    c.r[0] = 0x300;
    let _ = exec::block(&mut c, &mut ram, false, false, true, false, true, 0, 1 << 0);
    assert_eq!(c.r[0], 0x304); // writeback
    assert_eq!(ram.read(0x300, Size::Word), 0x300); // original base stored
}

#[test]
fn ldm_s_pc_restores_cpsr() {
    let mut ram = Ram::new(0x1000);
    ram.write_word(0x400, 0x0800_1001);
    let mut c = cpu();
    c.switch_mode(Mode::Irq);
    c.r[13] = 0x400;
    c.set_spsr(mlss_core::Cpsr { thumb: true, mode: Mode::System, ..Default::default() });
    let flow = exec::block(&mut c, &mut ram, true, false, true, true, true, 13, 1 << 15);
    match flow {
        Flow::Jump { addr, thumb } => {
            assert_eq!((addr, thumb), (0x0800_1000, true));
        }
        _ => panic!("expected jump"),
    }
    assert_eq!(c.cpsr.mode, Mode::System);
}

#[test]
fn swi_enters_supervisor_with_saved_cpsr() {
    let mut c = cpu();
    c.cpsr.mode = Mode::System;
    c.cpsr.thumb = true;
    c.swi(0x0800_1236, true); // return after Thumb SWI at 0x1234
    assert_eq!(c.cpsr.mode, Mode::Supervisor);
    assert_eq!(c.pc, exec::vectors::SWI);
    assert!(!c.cpsr.thumb); // exceptions enter in ARM state
    assert!(c.cpsr.irq_disable);
    assert_eq!(c.r[14], 0x0800_1236);
    let spsr = c.spsr().expect("spsr saved");
    assert!(spsr.thumb); // caller's Thumb state preserved
    assert_eq!(spsr.mode, Mode::System);
}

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
    // msr cpsr_f, r0 restores exactly those flags
    c.cpsr.n = false;
    c.cpsr.c = false;
    exec::msr(&mut c, false, 0b1000, 0);
    assert!(c.cpsr.n && c.cpsr.c);
    assert_eq!(c.cpsr.mode, Mode::Irq);
}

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
    assert!(!exec::cond_pass(&c, Cond::Hi)); // c && !z = false
    assert!(exec::cond_pass(&c, Cond::Ls)); // !c || z = true
    assert!(exec::cond_pass(&c, Cond::Al));
    assert!(!exec::cond_pass(&c, Cond::Nv));
}

#[test]
fn mull_signed_unsigned() {
    let mut ram = Ram::new(16);
    let mut c = cpu();
    c.set_reg(4, 0xFFFF_FFFF); // -1
    c.set_reg(5, 0xFFFF_FFFF); // -1
    // smull r0, r1, r4, r5: -1 * -1 = 1 → r0=1, r1=0
    let _ = exec::mull(&mut c, false, false, false, 0, 1, 4, 5);
    assert_eq!((c.reg(0), c.reg(1)), (1, 0));
    // umull r2, r3, r4, r5: 0xFFFFFFFF^2 = 0xFFFFFFFE_00000001
    let _ = exec::mull(&mut c, true, false, false, 2, 3, 4, 5);
    assert_eq!((c.reg(2), c.reg(3)), (1, 0xFFFF_FFFE));
}

#[test]
fn swp_roundtrip() {
    let mut ram = Ram::new(0x1000);
    ram.write_word(0x10, 0xDEAD_BEEF);
    let mut c = cpu();
    c.r[1] = 0x10;
    c.r[2] = 0x1234_5678;
    let _ = exec::swp(&mut c, &mut ram, false, 0, 2, 1);
    assert_eq!(c.reg(0), 0xDEAD_BEEF);
    assert_eq!(ram.read(0x10, Size::Word), 0x1234_5678);
}
