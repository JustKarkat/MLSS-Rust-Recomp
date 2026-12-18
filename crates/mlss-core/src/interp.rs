//! The interpreter: decode-and-execute loop over any [`Bus`].
//!
//! It is the reference implementation the recompiled code is differentially
//! tested against, the fallback for code static discovery missed, and the
//! debugger's stepping engine.

use crate::bus::{Bus, Flow};
use crate::cpu::Cpu;
use crate::exec;
use mlss_arm::{decode_arm, decode_thumb, Instr, Op};

/// One decoded instruction with its true (merged) length.
pub struct Decoded {
    pub ins: Instr,
    pub len: u32,
}

/// The interpreter over a bus. Memory reads for instruction fetches go through
/// the same bus as data (GBA self-modifying code and I/O visibility demand it).
pub struct Interp<B: Bus> {
    pub cpu: Cpu,
    pub bus: B,
}

impl<B: Bus> Interp<B> {
    pub fn new(bus: B) -> Interp<B> {
        Interp { cpu: Cpu::new(), bus }
    }

    /// Read the instruction stream at `pc` honoring the bus.
    fn fetch_decode(&mut self) -> Decoded {
        let thumb = self.cpu.cpsr.thumb;
        let pc = self.cpu.pc;
        fetch_decode(&mut self.bus, pc, thumb)
    }

    /// Execute one instruction. Returns false when a stop condition fired.
    pub fn step(&mut self) -> bool {
        let d = self.fetch_decode();
        step_instruction(&mut self.cpu, &mut self.bus, &d);

        if self.cpu.pending_cycles != 0 {
            let c = std::mem::take(&mut self.cpu.pending_cycles);
            self.bus.sync(c);
        }
        true
    }
}

/// Fetch + decode one instruction from any bus. Mirrors
/// `Discovery::decode_at`: an adjacent Thumb BL pair is one 4-byte
/// `Branch { link: true }`.
pub fn fetch_decode(bus: &mut dyn Bus, pc: u32, thumb: bool) -> Decoded {
    use mlss_arm::Size;
    if thumb {
        let hw = bus.read(pc & !1, Size::Half) as u16;
        // Only peek at the next halfword when it matters (BL prefix).
        let next = if Instr::is_thumb_bl_prefix(hw) {
            Some(bus.read((pc & !1) + 2, Size::Half) as u16)
        } else {
            None
        };
        let mut ins = decode_thumb(pc & !1, hw, next);
        let mut len = 2u32;
        if let Op::BlPrefix { .. } = ins.op {
            if let Some(n) = next.filter(|n| Instr::is_thumb_bl_suffix(*n)) {
                ins.op = Op::Branch { link: true };
                ins.raw = hw as u32 | ((n as u32) << 16);
                len = 4;
            }
        }
        Decoded { ins, len }
    } else {
        let raw = bus.read(pc & !3, Size::Word);
        Decoded { ins: decode_arm(pc & !3, raw), len: 4 }
    }
}

/// Execute one decoded instruction and apply its control flow to `cpu`.
/// Shared by the interpreter and the GBA harness.
pub fn step_instruction<B: Bus>(cpu: &mut Cpu, bus: &mut B, d: &Decoded) {
    use mlss_arm::{Cond, Op};
    let pc = cpu.pc;
    let thumb = cpu.cpsr.thumb;
    let pc_base = Cpu::pc_base(pc, thumb);
    let ins = &d.ins;
    // Thumb non-branch instructions always carry cond = AL, so applying the
    // condition uniformly is correct for both instruction sets.
    let flow = if ins.cond != Cond::Al && !exec::cond_pass(cpu, ins.cond) {
        Flow::Next
    } else {
        match ins.op {
            Op::Dp { op, s, rd, rn, op2 } => exec::alu(cpu, op, s, rd, rn, op2, pc_base),
            Op::Mrs { spsr, rd } => {
                exec::mrs(cpu, spsr, rd);
                Flow::Next
            }
            Op::Msr { spsr, mask, rm } => {
                exec::msr(cpu, spsr, mask, rm);
                Flow::Next
            }
            Op::Mul { acc, s, rd, rm, rs, rn } => exec::mul(cpu, acc, s, rd, rm, rs, rn),
            Op::MulLong { u, acc, s, rdlo, rdhi, rm, rs } => exec::mull(cpu, u, acc, s, rdlo, rdhi, rm, rs),
            Op::Swp { byte, rd, rm, rn } => exec::swp(cpu, bus, byte, rd, rm, rn),
            Op::Xfer(x) => exec::xfer(cpu, bus, x, pc_base),
            Op::Block { load, p, u, s, w, rn, list } => exec::block(cpu, bus, load, p, u, s, w, rn, list),
            Op::Branch { link } => exec::branch(cpu, link, ins.target, pc, d.len, thumb),
            Op::BranchX { rm } => exec::bx(cpu, rm, pc_base),
            Op::BlPrefix { off } => exec::thumb_bl_prefix(cpu, pc, off),
            Op::BlSuffix { off } => exec::thumb_bl_suffix(cpu, pc, off as u32),
            Op::Swi { n } => {
                if !bus.swi(cpu, n) {
                    let ret = pc + if thumb { 2 } else { 4 };
                    cpu.swi(ret, thumb);
                    Flow::Jump { addr: cpu.pc, thumb: false }
                } else {
                    // HLE handled it: resume at whatever pc it left (past the
                    // SWI when done, ON the SWI when suspending).
                    Flow::Jump { addr: cpu.pc, thumb: cpu.cpsr.thumb }
                }
            }
            Op::Undefined => {
                exec::undefined(cpu, pc, d.len);
                Flow::Jump { addr: cpu.pc, thumb: false }
            }
        }
    };
    match flow {
        Flow::Next => cpu.pc = pc + d.len,
        Flow::Jump { addr, thumb: t } => {
            cpu.pc = addr;
            cpu.cpsr.thumb = t;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interprets_a_thumb_add_loop() {
        struct Ram(Vec<u8>);
        impl Bus for Ram {
            fn read(&mut self, a: u32, size: mlss_arm::Size) -> u32 {
                let a = a as usize % self.0.len();
                match size {
                    mlss_arm::Size::Byte => self.0[a] as u32,
                    mlss_arm::Size::Half => u16::from_le_bytes([self.0[a], self.0[a + 1]]) as u32,
                    mlss_arm::Size::Word => u32::from_le_bytes(self.0[a..a + 4].try_into().unwrap()),
                }
            }
            fn write(&mut self, a: u32, size: mlss_arm::Size, v: u32) {
                let a = a as usize % self.0.len();
                match size {
                    mlss_arm::Size::Byte => self.0[a] = v as u8,
                    mlss_arm::Size::Half => self.0[a..a + 2].copy_from_slice(&(v as u16).to_le_bytes()),
                    mlss_arm::Size::Word => self.0[a..a + 4].copy_from_slice(&v.to_le_bytes()),
                }
            }
            fn sync(&mut self, _c: u32) {}
            fn irq_pending(&self) -> bool {
                false
            }
        }

        // mov r0, #0        0x2000
        // mov r1, #5        0x2105
        // add r0, #1        0x3001
        // subs r1, #1       0x3901
        // bne -8 (back to the add)  0xDCFC
        // bx lr                     0x4770
        let code: [u8; 12] = [0x00, 0x20, 0x05, 0x21, 0x01, 0x30, 0x01, 0x39, 0xFC, 0xDC, 0x70, 0x47];
        let mut ram = Ram(code.to_vec());
        let mut interp = Interp::new(ram);
        interp.cpu.pc = 0;
        interp.cpu.cpsr.thumb = true;
        interp.cpu.r[14] = 0xFFFF_FFF0; // sentinel return
        for _ in 0..64 {
            if interp.cpu.pc == 0xFFFF_FFF0 {
                break;
            }
            interp.step();
        }
        assert_eq!(interp.cpu.r[0], 5, "loop should run 5 times");
        assert!(interp.cpu.cpsr.z, "final subs made zero");
    }
}
