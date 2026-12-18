//! Instruction-level trace of the first N steps after boot.

use mlss_gba::Gba;

const ROM_PATH: &str =
    "/home/joshuashearussell/Downloads/Mario & Luigi - Superstar Saga (USA)/Mario & Luigi - Superstar Saga (USA).gba";

#[test]
#[ignore = "diagnostic"]
fn first_300_steps() {
    let rom = std::fs::read(ROM_PATH).expect("ROM present");
    let mut gba = Gba::new(rom);
    gba.boot();
    for i in 0..300 {
        let pc = gba.cpu.pc;
        let mut cpu = std::mem::take(&mut gba.cpu);
        let d = mlss_core::interp::fetch_decode(&mut gba, cpu.pc, cpu.cpsr.thumb);
        let text = mlss_arm::disasm(&d.ins);
        mlss_core::interp::step_instruction(&mut cpu, &mut gba, &d);
        let internal = cpu.pending_cycles;
        gba.cpu = cpu;
        gba.sync(3 + internal);
        if i < 60 || (i > 29 && pc > 0x0800_010C && pc < 0x0800_0300) {
            eprintln!(
                "{i:4} pc=0x{pc:08X} {} sp=0x{:08X} mode={:?} | {text}",
                if gba.cpu.cpsr.thumb { "t" } else { "a" },
                gba.cpu.r[13],
                gba.cpu.cpsr.mode
            );
        }
    }
}
