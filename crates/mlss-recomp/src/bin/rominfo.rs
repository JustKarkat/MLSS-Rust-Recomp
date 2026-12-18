//! Code-discovery statistics and a full annotated listing for a ROM.
//!
//!     rominfo <rom.gba> [--list <out.lst>] [--code-end 0x081DD800]
use std::collections::BTreeMap;
use std::time::Instant;

use mlss_arm::Op;
use mlss_recomp::discover::{Discovery, EntryKind};

fn parse_hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).expect("hex number")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rom_path = args.first().expect("rom path");
    let mut list_path: Option<String> = None;
    let mut roots_path: Option<String> = None;
    let mut code_end = 0x081D_D800u32;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--list" => list_path = Some(args[i + 1].clone()),
            "--roots" => roots_path = Some(args[i + 1].clone()),
            "--code-end" => code_end = parse_hex(&args[i + 1]),
            _ => {}
        }
        i += 2;
    }

    let rom = std::fs::read(rom_path).expect("read ROM");
    let base = 0x0800_0000u32;
    let mut d = Discovery::new(base, rom);

    // Roots: reset vector target, crt0 pieces, the IRQ handler the crt0
    // installs, and the entry point stored at 0x108.
    let mut roots: Vec<(u32, bool)> = vec![(base + 0xC0, false), (base + 0xF0, false), (base + 0x10C, false)];
    if let Some(e) = d.read32(base + 0x108) {
        roots.push((e & !1, e & 1 != 0));
    }
    // Symbol-map roots (reference listing addresses), all trusted.
    if let Some(path) = &roots_path {
        for line in std::fs::read_to_string(path).expect("read roots").lines() {
            let line = line.trim();
            if line.len() < 9 {
                continue;
            }
            let addr = u32::from_str_radix(&line[..8], 16).expect("root addr");
            let thumb = line[9..].starts_with('t');
            roots.push((addr, thumb));
        }
        println!("loaded {} extra roots from {}", roots.len(), path);
    }
    let t0 = Instant::now();
    d.run(base + code_end, roots);
    let elapsed = t0.elapsed();

    let funcs = d.functions();
    let mut by_kind = BTreeMap::<bool, usize>::new();
    let mut by_op = BTreeMap::<&'static str, usize>::new();
    let mut bytes = 0usize;
    let mut lit_words = 0usize;
    for (loc, dec) in &d.instrs {
        *by_kind.entry(loc.1).or_default() += 1;
        bytes += dec.len as usize;
        let name = op_name(&dec.ins.op);
        *by_op.entry(name).or_default() += 1;
    }
    let swis: BTreeMap<u32, usize> = d
        .instrs
        .values()
        .filter_map(|dec| match dec.ins.op {
            Op::Swi { n } => Some(n),
            _ => None,
        })
        .fold(BTreeMap::new(), |mut m, n| {
            *m.entry(n).or_default() += 1;
            m
        });
    let mut entry_kinds = BTreeMap::<EntryKind, usize>::new();
    for k in d.entries.values() {
        *entry_kinds.entry(*k).or_default() += 1;
    }
    let mut ind_calls = 0usize;
    for c in d.calls.values() {
        if c.is_none() {
            ind_calls += 1;
        }
    }
    for (_, a) in &d.literal_loads {
        let _ = a;
        lit_words += 1;
    }

    println!("discovery: {:?}  code_end=0x{:08X}", elapsed, code_end);
    println!("instructions: {} (thumb {}, arm {}), {} bytes", d.instrs.len(), by_kind.get(&true).copied().unwrap_or(0), by_kind.get(&false).copied().unwrap_or(0), bytes);
    println!("functions:   {}  (roots {}, called {}, pointers {})", funcs.len(), entry_kinds.get(&EntryKind::Root).copied().unwrap_or(0), entry_kinds.get(&EntryKind::Called).copied().unwrap_or(0), entry_kinds.get(&EntryKind::Pointer).copied().unwrap_or(0));
    println!("call sites:  {} (indirect {})", d.calls.len(), ind_calls);
    println!("literal loads: {lit_words}   rejected pointer candidates: {}", d.rejected.len());
    println!("code coverage of [0x100, code_end): {:.1}%", bytes as f64 / (code_end - base - 0x100) as f64 * 100.0);
    println!("top ops:");
    let mut ops: Vec<_> = by_op.into_iter().collect();
    ops.sort_by(|a, b| b.1.cmp(&a.1));
    for (n, c) in ops.iter().take(24) {
        println!("  {:<22} {}", n, c);
    }
    println!("SWI numbers used: {:?}", swis);

    // Biggest runs inside the code range that are neither code nor referenced literals.
    let mut gaps: Vec<(u32, u32)> = Vec::new();
    {
        let mut covered = vec![0u8; (code_end - base) as usize];
        for (loc, dec) in &d.instrs {
            let s = (loc.0 - base) as usize;
            for k in s..s + dec.len as usize {
                if k < covered.len() {
                    covered[k] = 1;
                }
            }
        }
        for (_, a) in &d.literal_loads {
            let s = (a - base) as usize;
            for k in s..s + 4 {
                if k < covered.len() {
                    covered[k] = 1;
                }
            }
        }
        let mut start = 0xC0usize;
        for k in 0xC0..covered.len() {
            if covered[k] == 0 {
                continue;
            }
            if k - start >= 0x40 {
                gaps.push((base + start as u32, (k - start) as u32));
            }
            start = k + 1;
        }
        gaps.sort_by(|a, b| b.1.cmp(&a.1));
    }
    println!("largest unclassified gaps in code range ({} gaps >= 0x40):", gaps.len());
    for (a, n) in gaps.iter().take(30) {
        let word = d.read32(*a).unwrap_or(0);
        println!("  0x{a:08X}  len 0x{n:X}  first word 0x{word:08X}");
    }

    if let Some(path) = list_path {
        let text = mlss_recomp::lift::listing(&d, &funcs);
        std::fs::write(&path, text).expect("write listing");
        println!("wrote listing to {path}");
    }
}

fn op_name(op: &Op) -> &'static str {
    match op {
        Op::Dp { .. } => "dp",
        Op::Mrs { .. } => "mrs",
        Op::Msr { .. } => "msr",
        Op::Mul { .. } => "mul",
        Op::MulLong { .. } => "mull",
        Op::Swp { .. } => "swp",
        Op::Xfer(x) => match (x.load, x.size) {
            (true, mlss_arm::Size::Word) => "ldr",
            (false, mlss_arm::Size::Word) => "str",
            (true, _) => "ldrb/h/s",
            (false, _) => "strb/h",
        },
        Op::Block { load, .. } => if *load { "ldm" } else { "stm" },
        Op::Branch { link } => if *link { "bl" } else { "b" },
        Op::BranchX { .. } => "bx",
        Op::BlPrefix { .. } => "bl-prefix",
        Op::BlSuffix { .. } => "bl-suffix",
        Op::Swi { .. } => "swi",
        Op::Undefined => "UNDEFINED",
    }
}
