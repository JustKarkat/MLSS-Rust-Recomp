//! Text listings. Not a full assembler round-trip: just enough to make
//! hand-porting and diffing against the ROM pleasant.

use crate::ir::*;

const REG_NAMES: [&str; 16] = [
    "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "sp", "lr", "pc",
];

pub const fn reg_name(r: Reg) -> &'static str {
    REG_NAMES[(r & 15) as usize]
}

fn amount_text(ty: Shift, amt: Amount) -> String {
    match amt {
        Amount::Imm(0) => match ty {
            Shift::Lsl => String::new(),
            Shift::Lsr => ", lsr #32".into(),
            Shift::Asr => ", asr #32".into(),
            Shift::Ror => ", rrx".into(),
        },
        Amount::Imm(n) => format!(", {} #{n}", ty.mnemonic()),
        Amount::Reg(r) => format!(", {} {}", ty.mnemonic(), reg_name(r)),
    }
}

fn op2_text(op2: Op2) -> String {
    match op2 {
        Op2::Imm(v) => {
            if v <= 9 { format!("#{v}") } else { format!("#0x{v:X}") }
        }
        Op2::Reg { rm, ty, amt } => {
            let base = reg_name(rm).to_string();
            match (ty, amt) {
                (Shift::Lsl, Amount::Imm(0)) => base,
                (Shift::Lsl, Amount::Reg(0)) => base,
                _ => base + &amount_text(ty, amt),
            }
        }
    }
}

fn offset_text(off: &Offset, up: bool) -> String {
    let sign = if up { "" } else { "-" };
    match off {
        Offset::Imm(0) => String::new(),
        Offset::Imm(v) => {
            if *v <= 9 { format!(", #{sign}{v}") } else { format!(", #{sign}0x{v:X}") }
        }
        Offset::Reg { rm, ty, amt } => {
            let mut s = format!(", #{sign}{}", reg_name(*rm));
            if !matches!((*ty, *amt), (Shift::Lsl, 0)) {
                s.push_str(&amount_text(*ty, Amount::Imm(*amt)));
            }
            s
        }
    }
}

fn reglist_text(list: u16) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut i = 0u32;
    while i < 16 {
        if list & (1 << i) == 0 {
            i += 1;
            continue;
        }
        let start = i;
        while i < 16 && list & (1 << i) != 0 {
            i += 1;
        }
        if i - start >= 3 {
            parts.push(format!("{}-{}", reg_name(start as u8), reg_name((i - 1) as u8)));
        } else {
            for r in start..i {
                parts.push(reg_name(r as u8).to_string());
            }
        }
    }
    parts.join(", ")
}

fn hex(v: u32) -> String {
    format!("0x{v:08X}")
}

/// Render one instruction as text, without address or raw bytes.
pub fn disasm(i: &Instr) -> String {
    match i.op {
        Op::Dp { op, s, rd, rn, op2 } => {
            let mut m = String::from(op.mnemonic());
            // The test ops always set flags; only real "S" suffixes are spelled.
            if s && !op.is_test() {
                m.push('s');
            }
            m.push_str(i.cond.mnemonic());
            // `mov pc, lr` and friends are returns/branches; make that visible.
            let dest = if rd == 15 { "pc".to_string() } else { reg_name(rd).to_string() };
            match op {
                AluOp::Tst | AluOp::Teq | AluOp::Cmp | AluOp::Cmn => {
                    format!("{m} {}, {}", reg_name(rn), op2_text(op2))
                }
                AluOp::Mov | AluOp::Mvn => format!("{m} {dest}, {}", op2_text(op2)),
                _ => format!("{m} {dest}, {}, {}", reg_name(rn), op2_text(op2)),
            }
        }
        Op::Mrs { spsr, rd } => format!("mrs {}, {}", reg_name(rd), if spsr { "spsr" } else { "cpsr" }),
        Op::Msr { spsr, mask, rm } => {
            let mut fields = String::new();
            if mask & 1 != 0 {
                fields.push('c');
            }
            if mask & 2 != 0 {
                fields.push('x');
            }
            if mask & 4 != 0 {
                fields.push('s');
            }
            if mask & 8 != 0 {
                fields.push('f');
            }
            format!(
                "msr {}_{fields}, {}",
                if spsr { "spsr" } else { "cpsr" },
                reg_name(rm)
            )
        }
        Op::Mul { acc, s, rd, rm, rs, rn } => {
            if acc {
                format!("mla{}{}, {}, {}, {}", cond_suffix(s, i.cond), reg_name(rd), reg_name(rm), reg_name(rs), reg_name(rn))
            } else {
                format!("mul{}{}, {}, {}", cond_suffix(s, i.cond), reg_name(rd), reg_name(rm), reg_name(rs))
            }
        }
        Op::MulLong { u, acc, s, rdlo, rdhi, rm, rs } => format!(
            "{}m{}l{}{}, {}, {}, {}, {}",
            if u { "u" } else { "s" },
            if acc { "a" } else { "" },
            if s { "s" } else { "" },
            i.cond.mnemonic(),
            reg_name(rdlo),
            reg_name(rdhi),
            reg_name(rm),
            reg_name(rs)
        ),
        Op::Swp { byte, rd, rm, rn } => format!(
            "swp{}{} {}, {}, [{}]",
            if byte { "b" } else { "" },
            i.cond.mnemonic(),
            reg_name(rd),
            reg_name(rm),
            reg_name(rn)
        ),
        Op::Xfer(x) => {
            let mut m = String::from(if x.load { "ldr" } else { "str" });
            if x.sign {
                m.push('s');
            }
            m.push_str(match (x.size, x.sign) {
                (Size::Byte, false) => "b",
                (Size::Half, false) => "h",
                (Size::Byte, true) => "b",
                (Size::Half, true) => "h",
                _ => "",
            });
            m.push_str(i.cond.mnemonic());
            let off = offset_text(&x.offset, x.up);
            let base = reg_name(x.rn);
            let addr = if x.pre {
                format!("[{base}{off}]{}", if x.wb { "!" } else { "" })
            } else {
                format!("[{base}]{off}{}", if x.wb { "" } else { "?" })
            };
            format!("{m} {}, {addr}", reg_name(x.rd))
        }
        Op::Block { load, p, u, s, w, rn, list } => {
            if i.kind == Kind::Thumb && rn == 13 && w && !s {
                if !load && p && !u {
                    return format!("push {{{}}}", reglist_text(list));
                }
                if load && !p && u {
                    return format!("pop {{{}}}", reglist_text(list));
                }
            }
            let mut m = String::from(if load { "ldm" } else { "stm" });
            m.push_str(match (p, u) {
                (true, true) => "ib",
                (true, false) => "db",
                (false, true) => "ia",
                (false, false) => "da",
            });
            if s {
                m.push('^');
            }
            m.push_str(i.cond.mnemonic());
            format!(
                "{} {}{}{}, {{{}}}",
                m,
                reg_name(rn),
                if w { "!" } else { "" },
                "",
                reglist_text(list)
            )
        }
        Op::Branch { link } => {
            let m = if link { "bl" } else { "b" };
            format!("{m}{} {}", i.cond.mnemonic(), hex(i.target))
        }
        Op::BranchX { rm } => format!("bx{} {}", i.cond.mnemonic(), reg_name(rm)),
        Op::BlPrefix { off } => {
            if i.target != 0 {
                format!("bl {}", hex(i.target))
            } else {
                format!("bl <prefix {off:+}>")
            }
        }
        Op::BlSuffix { off } => format!("bl+ {off:+} (suffix)"),
        Op::Swi { n } => format!("swi 0x{n:X}"),
        Op::Undefined => {
            if i.kind == Kind::Thumb {
                format!(".half 0x{:04X}  ; undefined", i.raw)
            } else {
                format!(".word 0x{:08X}  ; undefined", i.raw)
            }
        }
    }
}

fn cond_suffix(s: bool, c: Cond) -> String {
    let mut out = String::new();
    if s {
        out.push('s');
    }
    out.push_str(c.mnemonic());
    out
}
