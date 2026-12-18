//! End-to-end smoke test: boot the real ROM in the interpreter and verify
//! the CPU makes progress through crt0 into the game. Not a PPU test — the
//! framebuffer is still the stub gradient; this validates CPU + memory + BIOS
//! HLE wiring end to end.

use mlss_core::cpu::Mode;
use mlss_gba::Gba;

const ROM_PATH: &str =
    "/home/joshuashearussell/Downloads/Mario & Luigi - Superstar Saga (USA)/Mario & Luigi - Superstar Saga (USA).gba";

struct Silent;
impl mlss_gba::FrameSink for Silent {}

#[test]
#[ignore = "needs the real ROM on disk; run with `cargo test -- --ignored`"]
fn boots_and_runs_frames() {
    let rom = std::fs::read(ROM_PATH).expect("ROM present");
    let mut gba = Gba::new(rom);
    gba.boot();

    let mut sink = Silent;
    let mut frames = 0;
    let mut last_pc = gba.cpu.pc;
    let mut stuck = 0;
    for _ in 0..600 {
        gba.run_frame(&mut sink, 50_000_000);
        frames += 1;
        if gba.cpu.pc == last_pc {
            stuck += 1;
        } else {
            stuck = 0;
        }
        last_pc = gba.cpu.pc;
        if stuck > 30 {
            break;
        }
    }
    eprintln!(
        "frames={} pc=0x{:08X} thumb={} mode={:?} halted={} ime={} ie=0x{:04X} if=0x{:04X}",
        frames,
        gba.cpu.pc,
        gba.cpu.cpsr.thumb,
        gba.cpu.cpsr.mode,
        gba.halted,
        gba.io.ime(),
        gba.io.ie(),
        gba.io.iflags()
    );
    assert!(frames > 0);
    // crt0 must actually run: SP (System mode) = 0x03007D00 and the IRQ
    // handler pointer at 0x03007FFC = IntrMain (0x0800010C).
    let irq_ptr = u32::from_le_bytes(gba.iwram[0x7FFC..0x8000].try_into().unwrap());
    eprintln!("sp(SYS)=0x{:08X} irq_handler=0x{irq_ptr:08X}", {
        // Read SP via a mode switch round-trip on a scratch copy.
        let mut probe = mlss_core::Cpu::new();
        probe.switch_mode(mlss_core::Mode::System);
        gba.cpu.r[13]
    });
    assert_eq!(gba.cpu.r[13], 0x0300_7D00, "crt0 did not install the system stack (sp)");
    assert_eq!(irq_ptr, 0x0800_010C, "crt0 did not install the IRQ handler");
}

#[test]
fn boot_enters_at_rom_start_in_arm_state() {
    // The GBA has no entry-point vector at 0x108 — hardware enters the BIOS,
    // which jumps to 0x08000000 (ARM `_start`). The word at 0x108 is plain
    // header data and must be ignored.
    let mut rom = vec![0u8; 0x200];
    rom[0x108..0x10C].copy_from_slice(&0x0800_01C1u32.to_le_bytes()); // decoy
    let mut gba = Gba::new(rom);
    gba.boot();
    assert_eq!(gba.cpu.pc, 0x0800_0000);
    assert!(!gba.cpu.cpsr.thumb);
    assert_eq!(gba.cpu.cpsr.mode, Mode::System);
}
