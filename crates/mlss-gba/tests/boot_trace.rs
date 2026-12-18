//! PC-histogram boot trace: find where early init stalls (IME still 0 after
//! many frames). Run: cargo test -p mlss-gba --test boot_trace -- --ignored --nocapture

use mlss_gba::Gba;
use std::collections::BTreeMap;

const ROM_PATH: &str =
    "/home/joshuashearussell/Downloads/Mario & Luigi - Superstar Saga (USA)/Mario & Luigi - Superstar Saga (USA).gba";

struct Silent;
impl mlss_gba::FrameSink for Silent {}

#[test]
#[ignore = "needs the real ROM; diagnostic trace"]
fn boot_pc_histogram() {
    let rom = std::fs::read(ROM_PATH).expect("ROM present");
    let mut gba = Gba::new(rom);
    gba.boot();

    let mut sink = Silent;
    // Run a few frames so AgbMain's CpuSet(&IntrMain, &gIntrMainBuf, 0x180)
    // has executed, then verify the copy byte-matches the ROM source.
    for _ in 0..3 {
        gba.run_frame(&mut sink, 50_000_000);
    }
    let dst = u32::from_le_bytes(gba.iwram[0x7FFC..0x8000].try_into().unwrap());
    eprintln!("INTR_VECTOR=0x{dst:08X}");
    if (0x0300_0000..0x0300_8000).contains(&dst) {
        let d = (dst - 0x0300_0000) as usize;
        let src = &gba.rom[0x10C..0x10C + 768];
        let copied = &gba.iwram[d..d + 768];
        let mismatches: Vec<usize> = src
            .iter()
            .zip(copied.iter())
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| i)
            .take(8)
            .collect();
        if mismatches.is_empty() {
            eprintln!("IntrMain copy: byte-perfect (768 bytes)");
        } else {
            eprintln!("IntrMain copy MISMATCHES at (first 8): {mismatches:?}");
            for &i in &mismatches {
                eprintln!("  [{i:3}] rom=0x{:02X} ram=0x{:02X}", src[i], copied[i]);
            }
        }
    }
    let mut hist: BTreeMap<u32, u64> = BTreeMap::new();
    let mut last_call: BTreeMap<u32, u32> = BTreeMap::new(); // lr -> count
    let mut total = 0u64;
    for _ in 0..30 {
        gba.run_frame(&mut sink, 50_000_000);
    }
    // Sample 20 frames of execution.
    for _ in 0..20 {
        gba.frame_ready = false;
        for _ in 0..3_000_000 {
            if gba.frame_ready {
                break;
            }
            if gba.halted {
                if gba.io.ime() != 0 && (gba.io.ie() & gba.io.iflags()) != 0 && !gba.cpu.cpsr.irq_disable {
                    gba.halted = false;
                } else {
                    gba.sync(1232);
                    continue;
                }
            }
            let mut cpu = std::mem::take(&mut gba.cpu);
            *hist.entry(cpu.pc & !1).or_insert(0) += 1;
            *last_call.entry(cpu.r[14] & !1).or_insert(0) += 1;
            let d = mlss_core::interp::fetch_decode(&mut gba, cpu.pc, cpu.cpsr.thumb);
            mlss_core::interp::step_instruction(&mut cpu, &mut gba, &d);
            let internal = cpu.pending_cycles;
            gba.cpu = cpu;
            gba.sync(3 + internal);
            total += 1;
        }
    }

    eprintln!("total sampled steps: {total}");
    eprintln!("IME={} IE=0x{:04X} IF=0x{:04X} pc=0x{:08X} lr=0x{:08X}",
        gba.io.ime(), gba.io.ie(), gba.io.iflags(), gba.cpu.pc, gba.cpu.r[14]);
    eprintln!("--- top 20 PCs ---");
    let mut pcs: Vec<_> = hist.iter().collect();
    pcs.sort_by_key(|(_, c)| std::cmp::Reverse(**c));
    for (pc, c) in pcs.iter().take(20) {
        eprintln!("  0x{pc:08X}  {c}");
    }
    eprintln!("--- top 10 LR targets (loop return addresses) ---");
    let mut lrs: Vec<_> = last_call.iter().collect();
    lrs.sort_by_key(|(_, c)| std::cmp::Reverse(**c));
    for (lr, c) in lrs.iter().take(10) {
        eprintln!("  0x{lr:08X}  {c}");
    }
}
