//! Ground-truth decode vectors, hand-derived from the ARMv4T encoding tables.
//! Every vector is checked field-by-field; these are the encodings that matter
//! for the recompiled game, especially the ones easy to get subtly wrong
//! (BX, MSR masks, Thumb format 2/8/9 field positions).

use mlss_arm::*;

fn t(hw: u16) -> Instr {
    decode_thumb(0x0800_0000, hw, None)
}

fn ta(hw: u16, next: u16) -> Instr {
    decode_thumb(0x0800_0000, hw, Some(next))
}

fn a(raw: u32) -> Instr {
    decode_arm(0x0800_0000, raw)
}

fn dp(ins: &Instr) -> (&'static str, bool, Reg, Reg, Op2) {
    match ins.op {
        Op::Dp { op, s, rd, rn, op2 } => (op.mnemonic(), s, rd, rn, op2),
        _ => panic!("expected Dp, got {:?}", ins.op),
    }
}

fn xfer(ins: &Instr) -> Xfer {
    match ins.op {
        Op::Xfer(x) => x,
        _ => panic!("expected Xfer, got {:?}", ins.op),
    }
}

fn is_undefined(ins: &Instr) {
    assert_eq!(ins.op, Op::Undefined, "expected Undefined, got {:?}", ins.op);
}

// ---------------------------------------------------------------- Thumb

#[test]
fn thumb_format_2_third_operand_lives_in_bits_8_6() {
    // 000 11 I op Rn/imm3 Rs Rd
    let ins = t(0x1C40); // adds r0, r0, #1
    let (m, s, rd, rn, op2) = dp(&ins);
    assert_eq!((m, s, rd, rn), ("add", true, 0, 0));
    assert_eq!(op2, Op2::Imm(1));

    let ins = t(0x188B); // adds r3, r1, r2
    let (m, s, rd, rn, op2) = dp(&ins);
    assert_eq!((m, s, rd, rn), ("add", true, 3, 1));
    assert_eq!(op2, Op2::Reg { rm: 2, ty: Shift::Lsl, amt: Amount::Imm(0) });

    let ins = t(0x1A8B); // subs r3, r1, r2
    let (m, _, rd, rn, op2) = dp(&ins);
    assert_eq!((m, rd, rn), ("sub", 3, 1));
    assert_eq!(op2, Op2::Reg { rm: 2, ty: Shift::Lsl, amt: Amount::Imm(0) });

    let ins = t(0x1F34); // subs r4, r6, #4
    let (m, _, rd, rn, op2) = dp(&ins);
    assert_eq!((m, rd, rn), ("sub", 4, 6));
    assert_eq!(op2, Op2::Imm(4));
}

#[test]
fn thumb_format_1_shift() {
    let ins = t(0x00C8); // lsls r0, r1, #3
    let (m, s, rd, rn, op2) = dp(&ins);
    assert_eq!((m, s, rd, rn), ("mov", true, 0, 0));
    assert_eq!(op2, Op2::Reg { rm: 1, ty: Shift::Lsl, amt: Amount::Imm(3) });

    let ins = t(0x0489); // lsls r1, r1, #18
    let (_, _, rd, _, op2) = dp(&ins);
    assert_eq!(rd, 1);
    assert_eq!(op2, Op2::Reg { rm: 1, ty: Shift::Lsl, amt: Amount::Imm(18) });
}

#[test]
fn thumb_format_3_immediate_ops() {
    let ins = t(0x2003); // movs r0, #3
    assert_eq!(dp(&ins), ("mov", true, 0, 0, Op2::Imm(3)));
    let ins = t(0x2801); // cmp r0, #1
    assert_eq!(dp(&ins), ("cmp", true, 0, 0, Op2::Imm(1)));
    let ins = t(0x30FC); // adds r0, #0xFC
    assert_eq!(dp(&ins), ("add", true, 0, 0, Op2::Imm(0xFC)));
    let ins = t(0x3CC0); // subs r4, #0xC0
    assert_eq!(dp(&ins), ("sub", true, 4, 4, Op2::Imm(0xC0)));
}

#[test]
fn thumb_format_4_alu() {
    let ins = t(0x4088); // lsls r0, r0, r1
    assert_eq!(
        dp(&ins),
        ("mov", true, 0, 0, Op2::Reg { rm: 0, ty: Shift::Lsl, amt: Amount::Reg(1) })
    );
    let ins = t(0x4308); // orrs r0, r1 (r0 |= r1)
    assert_eq!(dp(&ins), ("orr", true, 0, 1, Op2::Reg { rm: 0, ty: Shift::Lsl, amt: Amount::Imm(0) }));
    let ins = t(0x4248); // negs r0, r1 == rsbs r0, r1, #0
    assert_eq!(dp(&ins), ("rsb", true, 0, 1, Op2::Imm(0)));
}

#[test]
fn thumb_bx_and_the_v5_blx_trap() {
    let ins = t(0x4770); // bx lr
    assert_eq!(ins.op, Op::BranchX { rm: 14 });
    let ins = t(0x4700); // bx r0
    assert_eq!(ins.op, Op::BranchX { rm: 0 });
    // H1 set selects the v5T register BLX: unpredictable on v4T.
    is_undefined(&t(0x4780));
    is_undefined(&t(0x47F8)); // blx lr
    // hi-register moves share the space
    let ins = t(0x4649); // mov r1, r9
    let (m, _, rd, _, op2) = dp(&ins);
    assert_eq!((m, rd), ("mov", 1));
    assert_eq!(op2, Op2::Reg { rm: 9, ty: Shift::Lsl, amt: Amount::Imm(0) });
    let ins = t(0x46C0); // mov r8, r8 (the nop): source sits in op2
    assert_eq!(dp(&ins), ("mov", false, 8, 0, Op2::Reg { rm: 8, ty: Shift::Lsl, amt: Amount::Imm(0) }));
    let ins = t(0x4549); // cmp r1, r9
    assert_eq!(dp(&ins), ("cmp", true, 0, 1, Op2::Reg { rm: 9, ty: Shift::Lsl, amt: Amount::Imm(0) }));
}

#[test]
fn thumb_pc_relative_load_uses_bits_10_8_for_rd() {
    let x = xfer(&t(0x48C6)); // ldr r0, [pc, #0x318]
    assert!(x.load);
    assert_eq!(x.rd, 0);
    assert_eq!(x.rn, 15);
    assert_eq!(x.size, Size::Word);
    let x = xfer(&t(0x4DC6)); // ldr r5, [pc, #0x318]
    assert_eq!(x.rd, 5);
}

#[test]
fn thumb_word_byte_load_store() {
    // byte flag = bit 12, load = bit 11 (ROM-verified: strb r0,[r1] = 0x7008).
    let x = xfer(&t(0x6001)); // str r1, [r0]
    assert!(!x.load && x.size == Size::Word && x.rd == 1 && x.rn == 0 && x.offset == Offset::Imm(0));
    let x = xfer(&t(0x6830)); // ldr r0, [r6]
    assert!(x.load && x.size == Size::Word && x.rd == 0 && x.rn == 6 && x.offset == Offset::Imm(0));
    let x = xfer(&t(0x6941)); // ldr r1, [r0, #20]
    assert!(x.load && x.rd == 1 && x.rn == 0 && x.offset == Offset::Imm(20));
    let x = xfer(&t(0x7008)); // strb r0, [r1]
    assert!(!x.load && x.size == Size::Byte && x.rd == 0 && x.rn == 1 && x.offset == Offset::Imm(0));
    let x = xfer(&t(0x7801)); // ldrb r1, [r0]
    assert!(x.load && x.size == Size::Byte && !x.sign && x.rd == 1 && x.rn == 0);
    let x = xfer(&t(0x7BF9)); // ldrb r1, [r7, #15] (byte offsets are unscaled)
    assert!(x.load && x.size == Size::Byte && x.rn == 7 && x.offset == Offset::Imm(15));
}

#[test]
fn thumb_halfword_vs_sp_relative_split() {
    // 0x8xxx is the halfword form, 0x9xxx is SP-relative word form.
    let x = xfer(&t(0x8001)); // strh r1, [r0]
    assert!(!x.load && x.size == Size::Half && x.rd == 1 && x.rn == 0);
    let x = xfer(&t(0x8901)); // ldrh r1, [r0, #8]
    assert!(x.load && x.size == Size::Half && x.offset == Offset::Imm(8));
    let x = xfer(&t(0x9001)); // str r0, [sp, #4]
    assert!(!x.load && x.size == Size::Word && x.rd == 0 && x.rn == 13 && x.offset == Offset::Imm(4));
    let x = xfer(&t(0x9100)); // str r1, [sp]
    assert_eq!((x.rd, x.rn, x.offset), (1, 13, Offset::Imm(0)));
    let x = xfer(&t(0x9B01)); // ldr r3, [sp, #4]
    assert!(x.load && x.rd == 3 && x.rn == 13);
}

#[test]
fn thumb_register_offset_loads() {
    // op field = bits 11:9; these shapes are cross-checked against real
    // compiler output in the reference listing (e.g. 0x5682 = ldsb r2,[r0,r2]).
    let x = xfer(&t(0x5081)); // str r1, [r0, r2]   (000)
    assert!(!x.load && x.size == Size::Word && x.rd == 1 && x.rn == 0);
    assert_eq!(x.offset, Offset::Reg { rm: 2, ty: Shift::Lsl, amt: 0 });
    let x = xfer(&t(0x5881)); // ldr r1, [r0, r2]   (100)
    assert!(x.load && x.size == Size::Word && x.rd == 1 && x.rn == 0);
    assert_eq!(x.offset, Offset::Reg { rm: 2, ty: Shift::Lsl, amt: 0 });
    let x = xfer(&t(0x5281)); // strh r1, [r0, r2]  (001)
    assert!(!x.load && x.size == Size::Half && !x.sign);
    let x = xfer(&t(0x5481)); // strb r1, [r0, r2]  (010)
    assert!(!x.load && x.size == Size::Byte && !x.sign);
    let x = xfer(&t(0x5681)); // ldsb r1, [r0, r2]  (011)
    assert!(x.load && x.size == Size::Byte && x.sign);
    let x = xfer(&t(0x5821)); // ldr r1, [r0, r2]   (100)
    assert!(x.load && x.size == Size::Word && !x.sign);
    let x = xfer(&t(0x5A81)); // ldrb r1, [r0, r2]  (101)
    assert!(x.load && x.size == Size::Byte && !x.sign);
    let x = xfer(&t(0x5C81)); // ldrh r1, [r0, r2]  (110)
    assert!(x.load && x.size == Size::Half && !x.sign);
    let x = xfer(&t(0x5E81)); // ldsh r1, [r0, r2]  (111)
    assert!(x.load && x.size == Size::Half && x.sign);
    // and the two encodings actually found in the ROM:
    let x = xfer(&t(0x5682)); // ldsb r2, [r0, r2]
    assert!(x.load && x.size == Size::Byte && x.sign && x.rd == 2 && x.rn == 0);
    let x = xfer(&t(0x5A09)); // ldrb r1, [r1, r0] (op 101)
    assert!(x.load && x.size == Size::Byte && !x.sign && x.rd == 1 && x.rn == 1);
    let x = xfer(&t(0x5C81)); // ldrh r1, [r0, r2] (op 110)
    assert!(x.load && x.size == Size::Half && !x.sign);
}

#[test]
fn thumb_adr_sp_ops_and_stack_frames() {
    let ins = t(0xA008); // add r0, pc, #32
    assert_eq!(dp(&ins), ("add", false, 0, 15, Op2::Imm(32)));
    let ins = t(0xA801); // add r0, sp, #4
    assert_eq!(dp(&ins), ("add", false, 0, 13, Op2::Imm(4)));
    let ins = t(0xB000); // add sp, #0
    assert_eq!(dp(&ins), ("add", false, 13, 13, Op2::Imm(0)));
    let ins = t(0xB084); // sub sp, #16
    assert_eq!(dp(&ins), ("sub", false, 13, 13, Op2::Imm(16)));
}

#[test]
fn thumb_push_pop() {
    let ins = t(0xB500); // push {lr}
    match ins.op {
        Op::Block { load, p, u, s, w, rn, list } => {
            assert!(!load && p && !u && !s && w && rn == 13);
            assert_eq!(list, 1 << 14);
        }
        _ => panic!("expected Block, got {:?}", ins.op),
    }
    let ins = t(0xB5F0); // push {r4-r7, lr}
    match ins.op {
        Op::Block { list, .. } => assert_eq!(list, 0xF0 | (1 << 14)),
        _ => panic!("expected Block, got {:?}", ins.op),
    }
    let ins = t(0xBD01); // pop {r0, pc}
    match ins.op {
        Op::Block { load, list, .. } => {
            assert!(load);
            assert_eq!(list, 1 | (1 << 15));
        }
        _ => panic!("expected Block, got {:?}", ins.op),
    }
    let ins = t(0xBC01); // pop {r0} (no pc)
    match ins.op {
        Op::Block { load, list, .. } => {
            assert!(load);
            assert_eq!(list, 1);
        }
        _ => panic!("expected Block, got {:?}", ins.op),
    }
}

#[test]
fn thumb_multibyte_load_store_branches_swi() {
    let ins = t(0xC008); // stmia r0!, {r3}
    match ins.op {
        Op::Block { load, w, rn, list, .. } => {
            assert!(!load && w && rn == 0 && list == 1 << 3);
        }
        _ => panic!("expected Block, got {:?}", ins.op),
    }
    let ins = t(0xCC01); // ldmia r4!, {r0}
    match ins.op {
        Op::Block { load, rn, list, .. } => {
            assert!(load && rn == 4 && list == 1);
        }
        _ => panic!("expected Block, got {:?}", ins.op),
    }
    let ins = t(0xD00F); // beq +0x1E
    assert_eq!(ins.cond, Cond::Eq);
    assert_eq!(ins.op, Op::Branch { link: false });
    assert_eq!(ins.target, 0x0800_0004 + 0x1E);
    let ins = t(0xE7FE); // b . (infinite loop at the instruction)
    assert_eq!(ins.op, Op::Branch { link: false });
    assert_eq!(ins.target, 0x0800_0000);
    let ins = t(0xDF02); // swi 2
    assert_eq!(ins.op, Op::Swi { n: 2 });
    // cond=AL in the Bcond slot (0xDExx) is UDF on v4T; 0xE000 is an
    // unconditional branch, not an undefined encoding.
    is_undefined(&t(0xDE00));
    assert!(matches!(t(0xE000).op, Op::Branch { link: false }));
}

#[test]
fn thumb_bl_pair_target_has_no_bit0() {
    // prefix 0xF001 (high = 1 << 12), suffix 0xF802 (low = 2 << 1).
    // The pair's offset is ONE 23-bit signed value (high<<12)|low<<1.
    // decode_thumb alone does not merge the pair; it annotates the prefix
    // target. `Discovery::decode_at` does the merging into a 4-byte Branch.
    let ins = ta(0xF001, 0xF802);
    assert!(matches!(ins.op, Op::BlPrefix { off: 1 }));
    assert_eq!(ins.target, 0x0800_0004 + 0x1000 + 4);
    assert!(ins.target & 1 == 0);
    let ins = t(0xF001);
    assert!(matches!(ins.op, Op::BlPrefix { off: 1 }));
    assert_eq!(ins.target, 0);
    // suffix halves are UNSIGNED; the pair sign comes from the combined field
    let ins = t(0xFC02);
    assert!(matches!(ins.op, Op::BlSuffix { off: 0x402 }));
    // negative pair: combined (0x7FF<<12)|(0x7FE<<1) = 0x7FFFFC -> -4
    let ins = ta(0xF7FF, 0xFFFE);
    assert_eq!(ins.target, 0x0800_0004u32.wrapping_sub(4));

}

// ------------------------------------------------------------------- ARM

#[test]
fn arm_bx_decodes_in_the_dp_space() {
    let ins = a(0xE12F_FF11); // bx r1
    assert_eq!(ins.op, Op::BranchX { rm: 1 });
    let ins = a(0xE12F_FF10); // bx r0
    assert_eq!(ins.op, Op::BranchX { rm: 0 });
    let ins = a(0x112F_FF1E); // bxne lr
    assert_eq!(ins.cond, Cond::Ne);
    assert_eq!(ins.op, Op::BranchX { rm: 14 });
}

#[test]
fn arm_mov_pc_lr_and_dp_register() {
    let ins = a(0xE1A0_F00E); // mov pc, lr
    assert_eq!(dp(&ins), ("mov", false, 15, 0, Op2::Reg { rm: 14, ty: Shift::Lsl, amt: Amount::Imm(0) }));
    let ins = a(0xE080_1001); // add r1, r0, r1
    assert_eq!(dp(&ins), ("add", false, 1, 0, Op2::Reg { rm: 1, ty: Shift::Lsl, amt: Amount::Imm(0) }));
    let ins = a(0xE151_0002); // cmp r1, r2
    assert_eq!(dp(&ins), ("cmp", true, 0, 1, Op2::Reg { rm: 2, ty: Shift::Lsl, amt: Amount::Imm(0) }));
    // register-specified shift: add r1, r0, r1, lsl r2 (bit 4 marks Rs valid)
    let ins = a(0xE081_1211);
    assert_eq!(
        dp(&ins),
        ("add", false, 1, 1, Op2::Reg { rm: 1, ty: Shift::Lsl, amt: Amount::Reg(2) })
    );
}

#[test]
fn arm_dp_immediate_rotation() {
    let ins = a(0xE3A0_0000); // mov r0, #0
    assert_eq!(dp(&ins), ("mov", false, 0, 0, Op2::Imm(0)));
    let ins = a(0xE3A0_B802); // mov r11, #0x00020000 (2 ror 16)
    assert_eq!(dp(&ins), ("mov", false, 11, 0, Op2::Imm(0x0002_0000)));
}

#[test]
fn arm_single_register_transfers() {
    let x = xfer(&a(0xE59F_1004)); // ldr r1, [pc, #4]
    assert!(x.load && x.rd == 1 && x.rn == 15 && x.offset == Offset::Imm(4) && x.pre && x.up && !x.wb);
    let x = xfer(&a(0xE581_0000)); // str r0, [r1]
    assert!(!x.load && x.rd == 0 && x.rn == 1 && x.offset == Offset::Imm(0));
    let x = xfer(&a(0xE5D1_3001)); // ldrb r3, [r1, #1]
    assert!(x.load && x.size == Size::Byte && x.rd == 3 && x.offset == Offset::Imm(1));
    // post-indexed: ldr r0, [r1], #4 — the W bit is clear; writeback is
    // implied by !pre and implemented by the executor.
    let x = xfer(&a(0xE491_0004));
    assert!(x.load && !x.pre && !x.wb && x.offset == Offset::Imm(4));
}

#[test]
fn arm_halfword_and_signed_transfers() {
    let x = xfer(&a(0xE1C1_10B0)); // strh r1, [r1]
    assert!(!x.load && x.size == Size::Half && !x.sign && x.offset == Offset::Imm(0));
    let x = xfer(&a(0xE1D1_10B0)); // ldrh r1, [r1]
    assert!(x.load && x.size == Size::Half && !x.sign);
    let x = xfer(&a(0xE191_10D0)); // ldrsb r1, [r1]
    assert!(x.load && x.size == Size::Byte && x.sign);
    let x = xfer(&a(0xE191_10F0)); // ldrsh r1, [r1]
    assert!(x.load && x.size == Size::Half && x.sign);
    let x = xfer(&a(0xE1D1_30BC)); // ldrh r3, [r1, #12]
    assert!(x.load && x.size == Size::Half && x.offset == Offset::Imm(12));
}

#[test]
fn arm_multiply_and_long_multiply() {
    let ins = a(0xE000_1291); // mul r0, r1, r2  (r0 = r1 * r2)
    match ins.op {
        Op::Mul { acc, rd, rm, rs, .. } => {
            assert!(!acc);
            assert_eq!((rd, rm, rs), (0, 1, 2));
        }
        _ => panic!("expected Mul, got {:?}", ins.op),
    }
    let ins = a(0xE0C0_1293); // umull r0, r1, r2, r3 (U = bit 22)
    match ins.op {
        Op::MulLong { u, acc, rdhi, rdlo, rm, rs, .. } => {
            assert!(u && !acc);
            assert_eq!((rdhi, rdlo, rm, rs), (0, 1, 3, 2));
        }
        _ => panic!("expected MulLong, got {:?}", ins.op),
    }
}

#[test]
fn arm_psr_transfers() {
    let ins = a(0xE10F_0000); // mrs r0, cpsr
    match ins.op {
        Op::Mrs { spsr, rd } => assert!(!spsr && rd == 0),
        _ => panic!("expected Mrs, got {:?}", ins.op),
    }
    let ins = a(0xE14F_0000); // mrs r0, spsr (bytes straight from the ROM)
    match ins.op {
        Op::Mrs { spsr, rd } => assert!(spsr && rd == 0),
        _ => panic!("expected Mrs, got {:?}", ins.op),
    }
    let ins = a(0xE10F_3000); // mrs r3, apsr
    match ins.op {
        Op::Mrs { spsr, rd } => assert!(!spsr && rd == 3),
        _ => panic!("expected Mrs, got {:?}", ins.op),
    }
    let ins = a(0xE129_F000); // msr cpsr_fc, r0 (bytes straight from crt0)
    match ins.op {
        Op::Msr { spsr, mask, rm } => assert!(!spsr && mask == 0x9 && rm == 0),
        _ => panic!("expected Msr, got {:?}", ins.op),
    }
    // Partial masks were the old decode's blind spot: the field mask sits in
    // the Rn bits, so the old `rn == 15` guard never saw these.
    let ins = a(0xE121_F001); // msr cpsr_c, r1
    match ins.op {
        Op::Msr { spsr, mask, rm } => assert!(!spsr && mask == 0x1 && rm == 1),
        _ => panic!("expected Msr, got {:?}", ins.op),
    }
    let ins = a(0xE169_F000); // msr spsr_fc, r0
    match ins.op {
        Op::Msr { spsr, mask, rm } => assert!(spsr && mask == 0x9 && rm == 0),
        _ => panic!("expected Msr, got {:?}", ins.op),
    }
    // ...and must not swallow real test ops with S = 0 encodings nearby.
    let ins = a(0xE151_0002); // cmp r1, r2 stays cmp
    assert_eq!(dp(&ins).0, "cmp");
}

#[test]
fn arm_swap_block_transfers_branch() {
    let ins = a(0xE103_1292); // swp r1, r2, [r3]
    match ins.op {
        Op::Swp { byte, rd, rm, rn } => assert!(!byte && rd == 1 && rm == 2 && rn == 3),
        _ => panic!("expected Swp, got {:?}", ins.op),
    }
    let ins = a(0xE92D_4010); // stmdb sp!, {r4, lr}
    match ins.op {
        Op::Block { load, p, u, s, w, rn, list } => {
            assert!(!load && p && !u && !s && w && rn == 13 && list == (1 << 4) | (1 << 14));
        }
        _ => panic!("expected Block, got {:?}", ins.op),
    }
    let ins = a(0xE8BD_8010); // ldmia sp!, {r4, pc}
    match ins.op {
        Op::Block { load, p, u, w, rn, list, .. } => {
            assert!(load && !p && u && w && rn == 13 && list == (1 << 4) | (1 << 15));
        }
        _ => panic!("expected Block, got {:?}", ins.op),
    }
    let ins = a(0xEB00_0002); // bl +8
    assert_eq!(ins.op, Op::Branch { link: true });
    assert_eq!(ins.target, 0x0800_0008 + 8);
    // The ARM7TDMI has no coprocessors: CDP/MRC/MCR are unpredictable.
    is_undefined(&a(0xEE000_010 | 0xEE00_0010)); // cdp p0... (any coproc op)
    is_undefined(&a(0xEE11_0F10)); // mrc p15-style
}

#[test]
fn arm_swi_opcode_lives_in_bits_27_24() {
    let ins = a(0xEF00_0005); // swi 5
    assert_eq!(ins.op, Op::Swi { n: 5 });
    let ins = a(0xFF00_1234); // cond field nibble is part of nothing here
    assert_eq!(ins.op, Op::Swi { n: 0x0012_34 });
    // Bits 27:24 != 1111 with cond = NV: nothing on v4T.
    assert_eq!(a(0xFE00_0000).op, Op::Undefined);
}
