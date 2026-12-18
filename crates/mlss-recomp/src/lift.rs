//! Lifting: functions -> Rust source, and the annotated assembly listing used
//! while hand-porting.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use mlss_arm::{disasm, Instr, Kind, Op, Size};

use crate::discover::{Decoded, Discovery, EntryKind, Function};

fn loc_hex(l: (u32, bool)) -> String {
    format!("0x{:08X}{}", l.0, if l.1 { "" } else { " (arm)" })
}

/// Annotated disassembly of every discovered function. This is the reference
/// a human reads when writing the hand-written version of a function.
pub fn listing(d: &Discovery, funcs: &[Function]) -> String {
    // Which function contains each address (for call annotations).
    let mut owner: BTreeMap<u32, usize> = BTreeMap::new();
    for (i, f) in funcs.iter().enumerate() {
        for b in &f.blocks {
            owner.insert(b.start.0, i);
        }
    }
    // Reverse call graph.
    let mut callers: BTreeMap<(u32, bool), Vec<u32>> = BTreeMap::new();
    for (site, callee) in &d.calls {
        if let Some(c) = callee {
            callers.entry(*c).or_default().push(*site);
        }
    }

    let mut out = String::new();
    let _ = writeln!(out, "; MLSS disassembly listing: {} functions", funcs.len());
    for f in funcs {
        let entry = f.entry;
        let kind = d.entries.get(&entry).copied().unwrap_or(EntryKind::Called);
        let lo = f.blocks.iter().map(|b| b.start.0).min().unwrap_or(entry.0);
        let hi = f.blocks.iter().map(|b| b.end).max().unwrap_or(entry.0);
        let n_instr = f
            .blocks
            .iter()
            .map(|b| {
                d.instrs
                    .range((b.start.0, b.start.1)..(b.end, b.start.1))
                    .filter(|(a, _)| a.0 >= b.start.0 && a.0 < b.end)
                    .count()
            })
            .sum::<usize>();
        let _ = writeln!(
            out,
            "\n; {:<74}\n; {}  {}  size 0x{:X}  blocks {}  instrs {}  entry: {:?}\n; {:<74}",
            "-".repeat(74),
            f.name,
            loc_hex(entry),
            hi - lo,
            f.blocks.len(),
            n_instr,
            kind,
            "-".repeat(74)
        );
        if let Some(cs) = callers.get(&entry) {
            let mut sites: Vec<String> = cs.iter().map(|s| format!("0x{s:08X}")).collect();
            sites.sort();
            sites.dedup();
            if !sites.is_empty() {
                let shown = sites.len().min(12);
                let _ = writeln!(
                    out,
                    "; callers ({}): {}{}",
                    sites.len(),
                    sites[..shown].join(", "),
                    if sites.len() > shown { " ..." } else { "" }
                );
            }
        }

        for b in &f.blocks {
            let _ = writeln!(out, "\nloc_{:08X}:", b.start.0);
            let mut pc = b.start.0;
            let thumb = b.start.1;
            while pc < b.end {
                let Some(dec) = d.instrs.get(&(pc, thumb)) else {
                    let _ = writeln!(out, "  (gap at 0x{pc:08X})");
                    break;
                };
                let ins = &dec.ins;
                let _ = write!(out, "  {:08X}  ", pc);
                if thumb {
                    let _ = write!(out, "{:04X}", ins.raw & 0xFFFF);
                    if dec.len == 4 {
                        let _ = write!(out, " {:04X}", ins.raw >> 16);
                    } else {
                        let _ = write!(out, "     ");
                    }
                } else {
                    let _ = write!(out, "{:08X}  ", ins.raw);
                }
                let _ = write!(out, "  {}", disasm(ins));
                // Annotations.
                if let Some(lit) = d.literal_loads.get(&pc) {
                    if let Some(v) = d.read32(*lit) {
                        let _ = write!(out, "    ; =0x{v:08X}");
                        if is_rom_addr(v) {
                            let _ = write!(out, " (rom+0x{:X})", v - d.base);
                        }
                    }
                }
                match ins.op {
                    Op::Branch { link: true } => {
                        let _ = write!(out, "    ; -> {}", callee_name(d, funcs, &owner, (ins.target, thumb)));
                    }
                    Op::BlSuffix { .. } => out.push_str("    ; -> (indirect via lr)"),
                    Op::BranchX { rm } => {
                        let _ = write!(out, "    ; {}", if rm == 14 { "return" } else { "indirect" });
                    }
                    Op::Swi { n } => {
                        let _ = write!(out, "    ; {}", swi_name(n));
                    }
                    Op::Xfer(x) if x.rn == 15 && x.load && x.rd != 15 => {}
                    _ => {}
                }
                if let Some(c) = d.calls.get(&pc) {
                    if !matches!(ins.op, Op::Branch { link: true }) {
                        let _ = write!(out, "    ; call {:?}", c.map(loc_hex));
                    }
                }
                if matches!(ins.op, Op::Undefined) {
                    out.push_str("    ; !! not an ARMv4T instruction");
                }
                out.push('\n');
                pc += dec.len;
            }
            if let Some(t) = b.tail {
                let _ = writeln!(out, "  ; tail-jump -> {}", callee_name(d, funcs, &owner, t));
            }
        }

        // Literal pools referenced from this function.
        let mut lits: BTreeMap<u32, u32> = BTreeMap::new();
        for b in &f.blocks {
            for (site, lit) in d.literal_loads.range(b.start.0..b.end) {
                let _ = site;
                lits.insert(*lit, b.start.0);
            }
        }
        if !lits.is_empty() {
            let _ = writeln!(out, "\n; literals referenced:");
            for (lit, _) in lits {
                if let Some(v) = d.read32(lit) {
                    let mut note = String::new();
                    if is_rom_addr(v) && (v & 1 == 1 || v & 3 == 0) {
                        note = format!("  ; code/data at 0x{:08X}", v & !1);
                    } else if (0x0200_0000..0x0400_0000).contains(&v) {
                        note = "  ; ram/io address".to_string();
                    }
                    let _ = writeln!(out, "  {:08X}  dc32 0x{v:08X}{note}", lit);
                }
            }
        }
    }
    out
}

fn is_rom_addr(v: u32) -> bool {
    v & 0xF000_0000 == 0x0800_0000
}

fn callee_name(
    d: &Discovery,
    funcs: &[Function],
    owner: &BTreeMap<u32, usize>,
    target: (u32, bool),
) -> String {
    let idx = funcs.iter().position(|f| f.entry == target);
    match idx {
        Some(i) => format!("{} @0x{:08X}", funcs[i].name, target.0),
        None => {
            let _ = (d, owner);
            format!("0x{:08X}{}", target.0, if target.1 { "" } else { " (arm)" })
        }
    }
}

pub fn swi_name(n: u32) -> &'static str {
    match n {
        0x00 => "SoftReset",
        0x01 => "RegisterRamReset",
        0x02 => "Halt",
        0x03 => "Stop",
        0x04 => "IntrWait",
        0x05 => "VBlankIntrWait",
        0x06 => "Div",
        0x07 => "DivArm",
        0x08 => "Sqrt",
        0x09 => "ArcTan",
        0x0A => "ArcTan2",
        0x0B => "CPUSet",
        0x0C => "CPUFastSet",
        0x0D => "GetBiosCheckSum",
        0x0E => "BgAffineSet",
        0x0F => "ObjAffineSet",
        0x10 => "BitUnPack",
        0x11 => "LZ77UnCompWram",
        0x12 => "LZ77UnCompVram",
        0x13 => "HuffUnComp",
        0x14 => "RLUnCompWram",
        0x15 => "RLUnCompVram",
        0x16 => "Diff8bitUnFilterWram",
        0x17 => "Diff8bitUnFilterHalfWram",
        0x18 => "Diff8bitUnFilterVram",
        0x19 => "Diff16bitUnFilterWram",
        0x1A => "SoundDriverInit",
        0x1B => "SoundDriverMode",
        0x1C => "SoundDriverMain",
        0x1D => "SoundBias",
        0x1E => "SoundDriverVSync",
        0x1F => "SoundChannelIrqBitMap / MidiKey2Freq",
        0x20 => "SoundDriverVSyncOff",
        0x21 => "SoundDriverClock",
        0x22 => "GetJumpList",
        0x23 => "SoundDriverSetMB",
        0x27 => "SoundDriverZramAuto",
        0x28 => "SoundDriverUnsetMB",
        0x29 => "SoundHardReset",
        _ => "unknown",
    }
}

/// Utility used by the emitter: describe an instruction briefly for comments.
pub fn short_desc(dec: &Decoded) -> String {
    let s = disasm(&dec.ins);
    match dec.ins.op {
        Op::Xfer(x) if x.rn == 15 && x.size == Size::Word => s,
        _ => s,
    }
}

#[allow(dead_code)]
fn _kind(_: Kind, _: Instr) {}
