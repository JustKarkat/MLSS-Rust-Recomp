//! Rust emitter: lifts discovered functions to Rust source that calls the
//! shared executors in `mlss-core`. The emitted code is designed to be
//! differential-tested against the interpreter and hand-optimized by
//! hand-written overrides in `mlss-game`.
//!
//! Shape of an emitted function (one per discovered function):
//!
//! ```rust,ignore
//! pub fn f_08018FC4<B: Bus>(cpu: &mut Cpu<B>, bb: u32) -> Flow {
//!     loop {
//!         match bb {
//!             0 => {
//!                 // 08018FC4  B570       push {r4-r6, lr}
//!                 let _ = exec::block(cpu, bus, true, false, true, false, true, 13, 0x70);
//!                 bb = 1;
//!             }
//!             1 => { ... }
//!         }
//!     }
//! }
//! ```
//!
//! The dispatcher in `mlss-core` is a flat jump table keyed by the current
//! program counter. Every basic block start is a dispatch entry.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use mlss_arm::{disasm, Instr, Kind, Op, Size};

use crate::discover::{Decoded, Discovery, EntryKind, Function};

/// Header comment placed at the top of every emitted file.
const FILE_HEADER: &str = "//! GENERATED CODE — do not edit directly.\n\
//! Machine: ARM7TDMI (v4T). Source: Mario & Luigi: Superstar Saga.\n\
//! Build with `cargo build --release` from the workspace root.\n\
//! Overrides live in `mlss-game` (hand-written, address-matched).\n\
";

/// Mapping from address -> function name (for the dispatcher).
#[derive(Clone, Debug)]
pub struct SymbolMap {
    pub entries: BTreeMap<u32, String>,
}

impl SymbolMap {
    pub fn new() -> Self {
        SymbolMap { entries: BTreeMap::new() }
    }
}

fn bb_name(addr: u32, thumb: bool) -> String {
    format!("f_{:08X}{}", addr, if thumb { "_t" } else { "" })
}

/// Description of one emitted function's entry point for the dispatcher.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub pc: u32,
    pub thumb: bool,
    /// Basic blocks: (start_pc, thumb) -> basic block index inside the function
    pub blocks: BTreeMap<(u32, bool), u32>,
}

/// Emit the complete generated crate (`mlss-gen`) source tree.
pub fn emit_crate(
    d: &Discovery,
    funcs: &[Function],
    out_dir: &std::path::Path,
    symbol_map: &mut SymbolMap,
) -> std::io::Result<()> {
    std::fs::create_dir_all(out_dir.join("src"))?;

    // Collect all basic block entry points across all functions.
    let mut entries: Vec<Entry> = Vec::new();
    for f in funcs {
        let name = bb_name(f.entry.0, f.entry.1);
        let mut blocks = BTreeMap::new();
        for (i, b) in f.blocks.iter().enumerate() {
            blocks.insert(b.start, i as u32);
        }
        entries.push(Entry { name: name.clone(), pc: f.entry.0, thumb: f.entry.1, blocks });
        symbol_map.entries.insert(f.entry.0, name);
    }

    // Generate lib.rs (dispatcher + function modules)
    let lib_rs = emit_lib_rs(d, funcs, &entries);
    std::fs::write(out_dir.join("src/lib.rs"), lib_rs)?;

    // Generate one module per function (or shard by hash if many).
    // For MLSS (~9k funcs) we shard by stable hash.
    emit_function_modules(d, funcs, &out_dir.join("src"))?;

    // Cargo.toml for mlss-gen
    let cargo_toml = r#"[package]
name = "mlss-gen"
version = "0.1.0"
edition = "2021"
publish = false

[dependencies]
mlss-core = { path = "../mlss-core" }
mlss-arm = { path = "../mlss-arm" }
"#;
    std::fs::write(out_dir.join("Cargo.toml"), cargo_toml)?;

    Ok(())
}

/// Emit the top-level lib.rs with dispatcher and module declarations.
fn emit_lib_rs(d: &Discovery, funcs: &[Function], entries: &[Entry]) -> String {
    let mut out = String::new();
    out.push_str(FILE_HEADER);
    out.push_str("\n#![forbid(unsafe_code)]\n\n");

    out.push_str("use mlss_core::{bus::Bus, cpu::Cpu, exec, Flow};\n");
    out.push_str("use mlss_arm::{Instr, Kind};\n\n");

    // Module declarations (shards)
    for (i, shard) in func_shards(funcs, 32).iter().enumerate() {
        out.push_str(&format!("mod shard_{:02};\npub use shard_{:02}::*;\n\n", i, i));
    }

    // Dispatcher table: maps PC -> (function_name, block_index, thumb)
    out.push_str("/// Dispatcher entry: called by the interpreter when PC hits a\n");
    out.push_str("/// basic block start. Returns the new Flow; caller advances PC.\n");
    out.push_str("pub fn dispatch<B: Bus>(cpu: &mut Cpu<B>, bus: &mut B) -> Flow {\n");
    out.push_str("    let pc = cpu.pc;\n");
    out.push_str("    let thumb = cpu.cpsr.thumb;\n");
    out.push_str("    match (pc, thumb) {\n");
    for f in funcs {
        for (bi, b) in f.blocks.iter().enumerate() {
            let name = bb_name(f.entry.0, f.entry.1);
            out.push_str(&format!("        (0x{:08X}, {}) => {{\n", b.start.0, if b.start.1 { "true" } else { "false" }));
            out.push_str(&format!("            {name}::f_{:08X}{suffix}(cpu, bus, {bi})\n", b.start.0, suffix = if f.entry.1 { "_t" } else { "" }, name = name, bi = bi));
            out.push_str("        }\n");
        }
    }
    out.push_str("        _ => Flow::Next, // fall through (should not happen)\n");
    out.push_str("    }\n");
    out.push_str("}\n\n");

    // Re-export the dispatcher
    out.push_str("pub use dispatch;\n");
    out
}

/// Partition functions into shards by stable hash of entry address.
fn func_shards(funcs: &[Function], n: usize) -> Vec<Vec<&Function>> {
    let mut shards: Vec<Vec<&Function>> = vec![Vec::new(); n];
    for f in funcs {
        let h = (f.entry.0.wrapping_mul(0x9E3779B9) >> 16) as usize;
        shards[h % n].push(f);
    }
    shards
}

/// Emit one Rust module per shard, containing all functions in that shard.
fn emit_function_modules(
    d: &Discovery,
    funcs: &[Function],
    src_dir: &std::path::Path,
) -> std::io::Result<()> {
    let shards = func_shards(funcs, 32);
    for (si, shard) in shards.iter().enumerate() {
        let mut out = String::new();
        out.push_str(FILE_HEADER);
        out.push_str("\n");
        out.push_str("use mlss_core::{bus::Bus, cpu::Cpu, exec, Flow};\n");
        out.push_str("use mlss_arm::{Instr, Kind, Op};\n");
        out.push_str("use super::dispatch;\n\n");

        for f in shard {
            emit_function(&mut out, d, f);
        }

        std::fs::write(src_dir.join(format!("shard_{:02}.rs", si)), out)?;
    }
    Ok(())
}

/// Emit a single function as `pub fn f_XXXXXXXX<B: Bus>(cpu, bus, bb) -> Flow`.
fn emit_function(out: &mut String, d: &Discovery, f: &Function) {
    let name = bb_name(f.entry.0, f.entry.1);
    let thumb = f.entry.1;
    let suffix = if thumb { "_t" } else { "" };

    writeln!(out).unwrap();
    writeln!(out, "// ============================================================").unwrap();
    writeln!(out, "// {} @0x{:08X}  size 0x{:X}  blocks {}  entry: {:?}", name, f.entry.0, f.blocks.last().map_or(0, |b| b.end - f.entry.0), f.blocks.len(), d.entries.get(&f.entry)).unwrap();
    writeln!(out, "// ============================================================").unwrap();
    writeln!(out, "pub fn f_{:08X}{suffix}<B: Bus>(cpu: &mut Cpu<B>, bus: &mut B, mut bb: u32) -> Flow {{", f.entry.0).unwrap();
    writeln!(out, "    loop {{").unwrap();
    writeln!(out, "        match bb {{").unwrap();

    let mut pc_to_bb: BTreeMap<(u32, bool), u32> = BTreeMap::new();
    for (bi, b) in f.blocks.iter().enumerate() {
        pc_to_bb.insert(b.start, bi as u32);
    }

    for (bi, b) in f.blocks.iter().enumerate() {
        writeln!(out, "            {bi} => {{").unwrap();
        writeln!(out, "                // block @0x{:08X} ({})", b.start.0, if b.start.1 { "thumb" } else { "arm" }).unwrap();

        let mut pc = b.start.0;
        let mut local_idx = 0;
        while pc < b.end {
            let Some(dec) = d.instrs.get(&(pc, thumb)) else {
                writeln!(out, "                    // gap at 0x{pc:08X}").unwrap();
                break;
            };
            let ins = &dec.ins;

            // Original disassembly as trailing comment
            let asm = disasm(ins);
            let bytes = if thumb {
                if dec.len == 4 {
                    format!("{:04X} {:04X}", ins.raw & 0xFFFF, ins.raw >> 16)
                } else {
                    format!("{:04X}", ins.raw & 0xFFFF)
                }
            } else {
                format!("{:08X}", ins.raw)
            };
            writeln!(out, "                    // {pc:08X}  {bytes}  {asm}").unwrap();

            // Emit the executor call
            let exec_call = emit_instruction(d, f, &pc_to_bb, thumb, pc, ins, local_idx);
            if !exec_call.is_empty() {
                writeln!(out, "                    {exec_call}").unwrap();
            }

            // Advance PC
            writeln!(out, "                    bb = {next_bb};", next_bb = pc + dec.len).unwrap();
            pc += dec.len;
            local_idx += 1;
        }

        // Tail jump
        if let Some(t) = b.tail {
            let target_name = bb_name(t.0, t.1);
            writeln!(out, "                    // tail-jump -> {} @0x{:08X}", target_name, t.0).unwrap();
            writeln!(out, "                    return {target_name}::f_{:08X}{suffix}(cpu, bus, 0);", t.0, suffix = if t.1 { "_t" } else { "" }).unwrap();
        } else {
            // Fall-through to next block index in this function
            if bi + 1 < f.blocks.len() {
                writeln!(out, "                    bb = {next_bb};", next_bb = bi + 1).unwrap();
            } else {
                writeln!(out, "                    return Flow::Next;").unwrap();
            }
        }

        writeln!(out, "            }}").unwrap();
    }

    writeln!(out, "        }}").unwrap();
    writeln!(out, "    }}").unwrap();
    writeln!(out, "}}").unwrap();
}

/// Emit one instruction's executor call(s).
fn emit_instruction(
    d: &Discovery,
    f: &Function,
    pc_to_bb: &BTreeMap<(u32, bool), u32>,
    thumb: bool,
    pc: u32,
    ins: &Instr,
    local_idx: usize,
) -> String {
    use mlss_arm::Op;
    match ins.op {
        Op::Dp { op, s, rd, rn, op2 } => {
            let op2_str = op2_to_str(&op2);
            format!("exec::alu(cpu, mlss_arm::AluOp::{}, {}, {}, {}, {});", op_str(op), s, rd, rn, op2_str)
        }
        Op::Mrs { spsr, rd } => format!("exec::mrs(cpu, {}, {});", spsr, rd),
        Op::Msr { spsr, mask, rm } => format!("exec::msr(cpu, {}, 0x{:02X}, {});", spsr, mask, rm),
        Op::Mul { acc, s, rd, rm, rs, rn } => format!("exec::mul(cpu, {}, {}, {}, {}, {}, {});", acc, s, rd, rm, rs, rn),
        Op::MulLong { u, acc, s, rdlo, rdhi, rm, rs } => format!("exec::mull(cpu, {}, {}, {}, {}, {}, {}, {});", u, acc, s, rdlo, rdhi, rm, rs),
        Op::Swp { byte, rd, rm, rn } => format!("exec::swp(cpu, bus, {}, {}, {}, {});", byte, rd, rm, rn),
        Op::Xfer(x) => {
            let off = offset_to_str(&x.offset);
            format!("exec::xfer(cpu, bus, mlss_arm::Xfer {{ load: {}, size: mlss_arm::Size::{:?}, sign: {}, rd: {}, rn: {}, offset: {}, up: {}, pre: {}, wb: {} }}, pc_base);", x.load, x.size, x.sign, x.rd, x.rn, off, x.up, x.pre, x.wb)
        }
        Op::Block { load, p, u, s, w, rn, list } => {
            format!("exec::block(cpu, bus, {}, {}, {}, {}, {}, {}, 0x{:04X});", load, p, u, s, w, rn, list)
        }
        Op::Branch { link } => {
            if thumb {
                let target = ins.target;
                if let Some(target_bb) = pc_to_bb.get(&(target, thumb)) {
                    format!("return exec::branch(cpu, {}, 0x{:08X}, pc, bb_len, {});", link, target, thumb)
                } else {
                    // Indirect or out-of-function target
                    format!("let flow = exec::branch(cpu, {}, 0x{:08X}, pc, bb_len, {}); if let Flow::Jump {{ addr, thumb }} = flow {{ return Flow::Jump {{ addr, thumb }}; }} flow", link, target, thumb)
                }
            } else {
                format!("let flow = exec::branch(cpu, {}, 0x{:08X}, pc, bb_len, {}); if let Flow::Jump {{ addr, thumb }} = flow {{ return Flow::Jump {{ addr, thumb }}; }} flow", link, ins.target, thumb)
            }
        }
        Op::BranchX { rm } => format!("exec::bx(cpu, {}, pc_base);", rm),
        Op::BlPrefix { off } => format!("exec::thumb_bl_prefix(cpu, pc, {});", off),
        Op::BlSuffix { off } => format!("let flow = exec::thumb_bl_suffix(cpu, pc, {}); if let Flow::Jump {{ addr, thumb }} = flow {{ return Flow::Jump {{ addr, thumb }}; }} flow", off),
        Op::Swi { n } => {
            let name = swi_name(n);
            format!("if !bus.swi(cpu, {n}) {{ let ret = pc + 2; cpu.swi(ret, true); return Flow::Jump {{ addr: cpu.pc, thumb: false }}; }} // SWI {name}")
        }
        Op::Undefined => format!("exec::undefined(cpu, pc, {}); return Flow::Jump {{ addr: cpu.pc, thumb: false }};", ins.len()),
    }
}

fn op_str(op: mlss_arm::AluOp) -> &'static str {
    match op {
        mlss_arm::AluOp::And => "And",
        mlss_arm::AluOp::Eor => "Eor",
        mlss_arm::AluOp::Sub => "Sub",
        mlss_arm::AluOp::Rsb => "Rsb",
        mlss_arm::AluOp::Add => "Add",
        mlss_arm::AluOp::Adc => "Adc",
        mlss_arm::AluOp::Sbc => "Sbc",
        mlss_arm::AluOp::Rsc => "Rsc",
        mlss_arm::AluOp::Tst => "Tst",
        mlss_arm::AluOp::Teq => "Teq",
        mlss_arm::AluOp::Cmp => "Cmp",
        mlss_arm::AluOp::Cmn => "Cmn",
        mlss_arm::AluOp::Orr => "Orr",
        mlss_arm::AluOp::Mov => "Mov",
        mlss_arm::AluOp::Bic => "Bic",
        mlss_arm::AluOp::Mvn => "Mvn",
    }
}

fn op2_to_str(op2: &mlss_arm::Op2) -> String {
    use mlss_arm::{Op2, Shift, Amount};
    match op2 {
        Op2::Imm(v) => format!("mlss_arm::Op2::Imm(0x{:08X})", v),
        Op2::Reg { rm, ty, amt } => {
            let amt_str = match amt {
                Amount::Imm(n) => format!("mlss_arm::Amount::Imm({})", n),
                Amount::Reg(r) => format!("mlss_arm::Amount::Reg({})", r),
            };
            format!("mlss_arm::Op2::Reg {{ rm: {}, ty: mlss_arm::Shift::{:?}, amt: {} }}", rm, ty, amt_str)
        }
    }
}

fn offset_to_str(off: &mlss_arm::Offset) -> String {
    use mlss_arm::{Offset, Shift, Amount};
    match off {
        Offset::Imm(v) => format!("mlss_arm::Offset::Imm({})", v),
        Offset::Reg { rm, ty, amt } => {
            format!("mlss_arm::Offset::Reg {{ rm: {}, ty: mlss_arm::Shift::{:?}, amt: {} }}", rm, ty, amt)
        }
    }
}

fn swi_name(n: u32) -> &'static str {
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
