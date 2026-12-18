//! Decoding of ARM and Thumb machine code into the semantic IR.

use crate::ir::*;

#[inline]
const fn sx(v: u32, bits: u32) -> i32 {
    let shift = 32 - bits;
    ((v << shift) as i32) >> shift
}

fn dp(op: AluOp, s: bool, rd: Reg, rn: Reg, op2: Op2) -> Op {
    Op::Dp { op, s, rd, rn, op2 }
}

/// Thumb format 4 ALU operations (`010000 oooo sss dddd`).
fn thumb_alu(n: u8, rd: Reg, rs: Reg) -> Op {
    match n {
        0 => dp(AluOp::And, true, rd, rs, Op2::reg(rd)),
        1 => dp(AluOp::Eor, true, rd, rs, Op2::reg(rd)),
        2 | 3 | 4 | 7 => {
            let ty = match n {
                2 => Shift::Lsl,
                3 => Shift::Lsr,
                4 => Shift::Asr,
                _ => Shift::Ror,
            };
            dp(AluOp::Mov, true, rd, 0, Op2::Reg { rm: rd, ty, amt: Amount::Reg(rs) })
        }
        5 => dp(AluOp::Adc, true, rd, rs, Op2::reg(rd)),
        6 => dp(AluOp::Sbc, true, rd, rs, Op2::reg(rd)),
        8 => dp(AluOp::Tst, true, 0, rd, Op2::reg(rs)),
        9 => dp(AluOp::Rsb, true, rd, rs, Op2::Imm(0)),
        10 => dp(AluOp::Cmp, true, 0, rd, Op2::reg(rs)),
        11 => dp(AluOp::Cmn, true, 0, rd, Op2::reg(rs)),
        12 => dp(AluOp::Orr, true, rd, rs, Op2::reg(rd)),
        13 => Op::Mul { acc: false, s: true, rd, rm: rd, rs, rn: 0 },
        14 => dp(AluOp::Bic, true, rd, rs, Op2::reg(rd)),
        _ => dp(AluOp::Mvn, true, rd, 0, Op2::reg(rs)),
    }
}

fn arm_xfer(raw: u32, rd: Reg, rn: Reg, offset: Offset) -> Op {
    Op::Xfer(Xfer {
        load: raw & (1 << 20) != 0,
        size: if raw & (1 << 22) != 0 { Size::Byte } else { Size::Word },
        sign: false,
        rd,
        rn,
        offset,
        up: raw & (1 << 23) != 0,
        pre: raw & (1 << 24) != 0,
        wb: raw & (1 << 21) != 0,
    })
}

/// Bits 27:25 == 0b000: register-operand data processing, multiply, swap,
/// halfword/signed transfers, and the v4T register forms of `MRS`/`MSR`.
fn decode_arm_reg(raw: u32, s: bool, opc: AluOp, rn: Reg, rd: Reg) -> Op {
    // `BX Rm`: `cond 0001 0010 1111 1111 1111 0001 Rm`. Bits 27:25 are 000,
    // so this lives in the data-processing space, not the load/store space.
    if raw & 0x0FFF_FFF0 == 0x012F_FF10 {
        return Op::BranchX { rm: (raw & 0xF) as Reg };
    }
    // PSR transfers hide in the test-op space. `MRS` is
    // `cond 00010 S 00 1111 Rd 0..0` (Rn = r15, S bit clear);
    // `MSR CPSR_<mask>, Rm` is `cond 00010 R 10 mask Rm 0..0`
    // (the field mask occupies the Rn bits, which is why the Rn==15 test
    // cannot see it).
    if raw & 0x0FBF_0FFF == 0x010F_0000 {
        return Op::Mrs { spsr: raw & (1 << 22) != 0, rd };
    }
    if raw & 0x0FB0_FFF0 == 0x0120_F000 {
        return Op::Msr {
            spsr: raw & (1 << 22) != 0,
            mask: ((raw >> 16) & 0xF) as u8,
            rm: (raw & 0xF) as Reg,
        };
    }

    // Bits 7 and 4 both set: the "extra" register classes.
    if raw & 0x90 == 0x90 {
        return match (raw >> 5) & 3 {
            0 => {
                if raw & (1 << 24) != 0 {
                    // SWP/SWPB: `cond 0001 0B00 Rn Rd 0000 1001 Rm`
                    if raw & (1 << 21) != 0 {
                        Op::Undefined
                    } else {
                        Op::Swp { byte: raw & (1 << 22) != 0, rd, rn, rm: (raw & 0xF) as Reg }
                    }
                } else if raw & (1 << 23) != 0 {
                    // `cond 0000 1 U A S RdHi RdLo Rs 1001 Rm`
                    Op::MulLong {
                        u: raw & (1 << 22) != 0,
                        acc: raw & (1 << 21) != 0,
                        s,
                        rdhi: rn,
                        rdlo: rd,
                        rs: ((raw >> 8) & 0xF) as Reg,
                        rm: (raw & 0xF) as Reg,
                    }
                } else if raw & (1 << 22) != 0 {
                    Op::Undefined
                } else {
                    // `cond 0000 00 A S Rd Rn Rs 1001 Rm`
                    Op::Mul {
                        acc: raw & (1 << 21) != 0,
                        s,
                        rd: rn,
                        rn: rd,
                        rs: ((raw >> 8) & 0xF) as Reg,
                        rm: (raw & 0xF) as Reg,
                    }
                }
            }
            sh => {
                // `cond 000 P U I W L Rn Rd imm4/Rm' 1 S H 1 imm4/Rm`
                let offset = if raw & (1 << 22) != 0 {
                    Offset::Imm(((raw >> 4) & 0xF0) | (raw & 0xF))
                } else {
                    Offset::Reg { rm: (raw & 0xF) as Reg, ty: Shift::Lsl, amt: 0 }
                };
                let (size, sign) = match sh {
                    1 => (Size::Half, false),
                    2 => (Size::Byte, true),
                    _ => (Size::Half, true),
                };
                Op::Xfer(Xfer {
                    load: raw & (1 << 20) != 0,
                    size,
                    sign,
                    rd,
                    rn,
                    offset,
                    up: raw & (1 << 23) != 0,
                    pre: raw & (1 << 24) != 0,
                    wb: raw & (1 << 21) != 0,
                })
            }
        };
    }

    let ty = Shift::from_bits(((raw >> 5) & 3) as u8);
    let rm = (raw & 0xF) as Reg;
    let op2 = if raw & 0x10 == 0 {
        Op2::Reg { rm, ty, amt: Amount::Imm(((raw >> 7) & 0x1F) as u8) }
    } else {
        // Register-specified shift; the executor uses the low byte of Rs.
        Op2::Reg { rm, ty, amt: Amount::Reg(((raw >> 8) & 0xF) as Reg) }
    };
    dp(opc, s, rd, rn, op2)
}

/// Decode an ARM (4-byte) instruction located at `addr`.
pub fn decode_arm(addr: u32, raw: u32) -> Instr {
    let mut ins = Instr {
        addr,
        kind: Kind::Arm,
        cond: Cond::from_bits((raw >> 28) as u8),
        op: Op::Undefined,
        target: 0,
        raw,
    };

    // SWI: bits 27:24 = 1111; the condition field plays no part.
    if raw & 0x0F00_0000 == 0x0F00_0000 {
        ins.op = Op::Swi { n: raw & 0x00FF_FFFF };
        return ins;
    }
    // With bits 27:24 != 1111, condition NV encodes nothing on v4T.
    if ins.cond == Cond::Nv {
        return ins;
    }

    let s = raw & (1 << 20) != 0;
    let opc = AluOp::from_bits(((raw >> 21) & 0xF) as u8);
    let rn = ((raw >> 16) & 0xF) as Reg;
    let rd = ((raw >> 12) & 0xF) as Reg;

    ins.op = match (raw >> 25) & 7 {
        0 => decode_arm_reg(raw, s, opc, rn, rd),
        1 => dp(opc, s, rd, rn, Op2::Imm((raw & 0xFF).rotate_right(((raw >> 8) & 0xF) * 2))),
        2 | 3 => {
            if (raw >> 25) & 1 == 1 && raw & 0x10 != 0 {
                Op::Undefined
            } else {
                let offset = if (raw >> 25) & 1 == 0 {
                    Offset::Imm(raw & 0xFFF)
                } else {
                    Offset::Reg {
                        rm: (raw & 0xF) as Reg,
                        ty: Shift::from_bits(((raw >> 5) & 3) as u8),
                        amt: ((raw >> 7) & 0x1F) as u8,
                    }
                };
                arm_xfer(raw, rd, rn, offset)
            }
        }
        4 => Op::Block {
            load: raw & (1 << 20) != 0,
            p: raw & (1 << 24) != 0,
            u: raw & (1 << 23) != 0,
            s: raw & (1 << 22) != 0,
            w: raw & (1 << 21) != 0,
            rn,
            list: (raw & 0xFFFF) as u16,
        },
        5 => {
            ins.target = (addr as i64 + 8 + (sx(raw & 0xFF_FFFF, 24) as i64) * 4) as u32;
            Op::Branch { link: raw & (1 << 24) != 0 }
        }
        6 => Op::Undefined, // coprocessor load/store; the GBA has no coprocessors
        _ => {
            // Coprocessor instructions: the ARM7TDMI has none, so every CDP,
            // MRC and MCR is unpredictable on real hardware. (cond=NV SWI is
            // handled above.)
            Op::Undefined
        }
    };
    ins
}

/// Decode a Thumb (2-byte) instruction located at `addr`. `next` is the
/// halfword that follows, when known; it is only used to annotate a `BL`
/// prefix with its real destination for listings.
pub fn decode_thumb(addr: u32, hw: u16, next: Option<u16>) -> Instr {
    let mut ins = Instr {
        addr,
        kind: Kind::Thumb,
        cond: Cond::Al,
        op: Op::Undefined,
        target: 0,
        raw: hw as u32,
    };
    let rd = (hw & 7) as Reg;
    let rs = ((hw >> 3) & 7) as Reg;
    let imm5 = ((hw >> 6) & 0x1F) as u32;
    let imm8 = (hw & 0xFF) as u32;

    ins.op = match hw >> 13 {
        0 => match (hw >> 11) & 3 {
            // Format 1: shift by immediate.
            ty @ 0..=2 => dp(
                AluOp::Mov,
                true,
                rd,
                0,
                Op2::Reg { rm: rs, ty: Shift::from_bits(ty as u8), amt: Amount::Imm(imm5 as u8) },
            ),
            // Format 2: add/subtract, register or 3-bit immediate. The third
            // operand lives in bits 8:6 either way.
            _ => {
                let op = if hw & (1 << 9) != 0 { AluOp::Sub } else { AluOp::Add };
                let third = (imm5 & 7) as Reg;
                let op2 = if hw & (1 << 10) != 0 { Op2::Imm(third as u32) } else { Op2::reg(third) };
                dp(op, true, rd, rs, op2)
            }
        },
        // Format 3: mov/cmp/add/sub with an 8-bit immediate. The op field is
        // bits 12:11 (the boundaries are 0x2000/0x2800/0x3000/0x3800).
        1 => {
            let rd3 = ((hw >> 8) & 7) as Reg;
            match (hw >> 11) & 3 {
                0 => dp(AluOp::Mov, true, rd3, 0, Op2::Imm(imm8)),
                1 => dp(AluOp::Cmp, true, 0, rd3, Op2::Imm(imm8)),
                2 => dp(AluOp::Add, true, rd3, rd3, Op2::Imm(imm8)),
                _ => dp(AluOp::Sub, true, rd3, rd3, Op2::Imm(imm8)),
            }
        }
        2 => {
            if hw & 0x1000 != 0 {
                // 0x5000..=0x5FFF: register-offset loads/stores. Bits 11:9
                // select the op; bits 8:6 Ro, 5:3 Rb, 2:0 Rd.
                //   000 STR  001 STRH  010 STRB  011 LDRSB
                //   100 LDR  101 LDRB  110 LDRH  111 LDRSH
                let ro = ((hw >> 6) & 7) as Reg;
                let reg_off = Offset::Reg { rm: ro, ty: Shift::Lsl, amt: 0 };
                let (load, size, sign) = match (hw >> 9) & 7 {
                    0 => (false, Size::Word, false),
                    1 => (false, Size::Half, false),
                    2 => (false, Size::Byte, false),
                    3 => (true, Size::Byte, true),
                    4 => (true, Size::Word, false),
                    5 => (true, Size::Byte, false),
                    6 => (true, Size::Half, false),
                    _ => (true, Size::Half, true),
                };
                Op::Xfer(Xfer {
                    load,
                    size,
                    sign,
                    rd,
                    rn: rs,
                    offset: reg_off,
                    up: true,
                    pre: true,
                    wb: false,
                })
            } else {
                match (hw >> 10) & 3 {
                    // Format 4: ALU operations.
                    0 => thumb_alu(((hw >> 6) & 0xF) as u8, rd, rs),
                    // Format 5: hi-register operations / BX.
                    1 => {
                        let rs = rs | if hw & 0x40 != 0 { 8 } else { 0 };
                        let rd = rd | if hw & 0x80 != 0 { 8 } else { 0 };
                        match (hw >> 8) & 3 {
                            0 => dp(AluOp::Add, false, rd, rd, Op2::reg(rs)),
                            1 => dp(AluOp::Cmp, true, 0, rd, Op2::reg(rs)),
                            2 => dp(AluOp::Mov, false, rd, 0, Op2::reg(rs)),
                            _ => {
                                // op=11: `bx` has H1 clear; H1 set is the v5T
                                // `blx` register form, unpredictable on v4T.
                                if hw & 0x80 == 0 { Op::BranchX { rm: rs } } else { Op::Undefined }
                            }
                        }
                    }
                    // Format 6: load from PC-relative address (aligned to 4).
                    // Destination is bits 10:8, not the low three.
                    _ => Op::Xfer(Xfer::imm(
                        true,
                        Size::Word,
                        ((hw >> 8) & 7) as Reg,
                        15,
                        imm8 * 4,
                    )),
                }
            }
        }
        // Format 7: load/store word or byte with immediate offset. The byte
        // flag is bit 12 (`strb` = 0x70xx, `ldrb` = 0x78xx), load is bit 11,
        // and imm5 is bits 10:6 scaled ×4 for words.
        3 => Op::Xfer(Xfer::imm(
            hw & 0x800 != 0,
            if hw & 0x1000 != 0 { Size::Byte } else { Size::Word },
            rd,
            rs,
            if hw & 0x1000 != 0 { imm5 } else { imm5 * 4 },
        )),
        4 => {
            if hw >> 12 == 8 {
                // Format 8: load/store halfword with immediate offset.
                Op::Xfer(Xfer::imm(hw & 0x800 != 0, Size::Half, rd, rs, imm5 * 2))
            } else {
                // Format 9: load/store word relative to SP (0x9000..=0x9FFF).
                Op::Xfer(Xfer::imm(hw & 0x800 != 0, Size::Word, ((hw >> 8) & 7) as Reg, 13, imm8 * 4))
            }
        }
        5 => match (hw >> 11) & 3 {
            // Format 10: load address (PC-relative, aligned to 4 / SP-relative).
            0 => dp(AluOp::Add, false, ((hw >> 8) & 7) as Reg, 15, Op2::Imm(imm8 * 4)),
            1 => dp(AluOp::Add, false, ((hw >> 8) & 7) as Reg, 13, Op2::Imm(imm8 * 4)),
            _ => match (hw >> 8) & 0xF {
                // Format 11: add offset to SP.
                0 => {
                    let imm = (hw & 0x7F) as u32 * 4;
                    let op = if hw & 0x80 != 0 { AluOp::Sub } else { AluOp::Add };
                    dp(op, false, 13, 13, Op2::Imm(imm))
                }
                // Format 12: PUSH {list, lr} == STMDB sp!. The M bit is lr.
                4 | 5 => Op::Block {
                    load: false,
                    p: true,
                    u: false,
                    s: false,
                    w: true,
                    rn: 13,
                    list: (hw & 0xFF) as u16 | if hw & 0x100 != 0 { 1 << 14 } else { 0 },
                },
                // Format 12: POP {list, pc} == LDMIA sp!.
                0xC | 0xD => Op::Block {
                    load: true,
                    p: false,
                    u: true,
                    s: false,
                    w: true,
                    rn: 13,
                    list: (hw & 0xFF) as u16 | if hw & 0x100 != 0 { 0x8000 } else { 0 },
                },
                // SXTH/SXTB, CPS, BKPT...: ARMv5T/v6, undefined here.
                _ => Op::Undefined,
            },
        },
        6 => {
            if hw & 0x1000 == 0 {
                // Format 16: STMIA/LDMIA Rb!, list — Rb is bits 10:8; the low
                // byte is the register list.
                Op::Block {
                    load: hw & 0x800 != 0,
                    p: false,
                    u: true,
                    s: false,
                    w: true,
                    rn: ((hw >> 8) & 7) as Reg,
                    list: (hw & 0xFF) as u16,
                }
            } else if hw & 0x0F00 == 0x0F00 {
                // Format 15: software interrupt.
                Op::Swi { n: imm8 }
            } else {
                // Format 14: conditional branch. cond=AL is UDF on v4T.
                let cond = Cond::from_bits(((hw >> 8) & 0xF) as u8);
                if cond == Cond::Al {
                    Op::Undefined
                } else {
                    ins.cond = cond;
                    ins.target = (addr + 4).wrapping_add((sx(imm8, 8) as u32) << 1);
                    Op::Branch { link: false }
                }
            }
        }
        _ => match hw >> 11 {
            // Format 16: unconditional branch.
            0b11100 => {
                ins.target = (addr + 4).wrapping_add((sx(hw as u32 & 0x7FF, 11) as u32) << 1);
                Op::Branch { link: false }
            }
                // Format 17 prefix/suffix. The pair encodes ONE 23-bit signed
                // offset: (high11 << 12) | (low11 << 1). The low half is
                // UNSIGNED — the sign lives in the combined value only.
                // Prefix alone: lr = (pc+4) + sx(high11,11)<<12.
                // Suffix alone: pc = lr + (low11 << 1) (unsigned), then
                // lr = (pc+2)|1.
                0b11110 => {
                    let off = sx(hw as u32 & 0x7FF, 11);
                    if let Some(n) = next.filter(|n| Instr::is_thumb_bl_suffix(*n)) {
                        let high = (hw as u32 & 0x7FF) << 12;
                        let low = (n as u32 & 0x7FF) << 1;
                        let mut full = high | low;
                        if full >= 1 << 22 {
                            full = full.wrapping_sub(1 << 23);
                        }
                        ins.target = (addr + 4).wrapping_add(full);
                    }
                    Op::BlPrefix { off }
                }
            // Format 17 suffix: target = lr + off<<1; lr = (pc+2)|1
            0b11111 => Op::BlSuffix { off: (hw & 0x7FF) as i32 },
            // 0xE800..=0xEFFF: undefined on v4T.
            _ => Op::Undefined,
        },
    };
    ins
}
