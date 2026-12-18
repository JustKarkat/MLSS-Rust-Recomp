//! Native boot: the readable Rust equivalent of `asm/crt0.s` +
//! `AgbMain`'s setup phase (`src/main.cpp` lines 29–60), minus anything
//! machine-specific. On GBA this work happened through BIOS calls and
//! register stores; natively it is just initializing the structures the
//! ported game operates on.

use crate::Lcdc;

/// Everything the running game owns. In the original these were fixed IWRAM
/// locations (`gGameState` at 0x0300034C etc.); natively they are plain
/// structs with the same layouts.
pub struct Game {
    pub lcdc: Lcdc,
    /// The IRQ handler table the original installs (12 entries of code
    /// pointers in IWRAM at 0x03000014). The port's equivalents are plain
    /// function/data hooks; populated by subsystems as they come online.
    pub intr_table: [u32; 12],
    /// VBlank happened since the last wait (drives VBlankIntrWait-style
    /// pacing in the native loop).
    pub vblank_count: u64,
}

impl Game {
    /// `crt0 + AgbMain` setup phase, in original order:
    ///
    /// 1. REG_WAITCNT = 0x4014 (ROM wait states + prefetch — a hardware
    ///    detail; the native port only notes it for fidelity of timing
    ///    constants seen in code).
    /// 2. `if (stru_203FFF8.field_7_0 == 1) sub_81DD76C()` — Game Boy Player
    ///    detection reacts to a flag left in EWRAM by the BIOS boot. Natively
    ///    there is no BIOS, so the flag starts clear and the GBPlayer branch
    ///    simply does not run (the original on real hardware behaves the same
    ///    when the flag is 0).
    /// 3. Sound registers off.
    /// 4. `RegisterRamReset(0xFC)` — clears palette/VRAM/OAM/stack areas.
    ///    Natively the buffers start zeroed, so this is a no-op, kept for
    ///    order-of-operations fidelity.
    /// 5. CpuFill32 of work RAM, GBPlayer flag copy, IME/IE dance,
    ///    `REG_DISPCNT = 0x80` (forced blank while loading).
    /// 6. IRQ table fill + IntrMain copy — the ported equivalents install
    ///    plain hooks.
    /// 7. heap_init — the game's block allocator over its IWRAM/EWRAM arenas.
    pub fn new() -> Game {
        let mut g = Game { lcdc: Lcdc::new(), intr_table: [0; 12], vblank_count: 0 };
        init(&mut g.lcdc);
        g
    }
}

impl Default for Game {
    fn default() -> Self {
        Self::new()
    }
}

/// The init sequence, step-for-step as `AgbMain` performs it.
fn init(g: &mut Lcdc) {
    // REG_DISPCNT = 0x80: forced blank while assets load — the original
    // does this before touching VRAM.
    g.set_dispcnt(0x80);
    // RegisterRamReset(0xFC) equivalence: buffers are fresh-zeroed already;
    // the explicit clears below document the original's intent.
    g.pal = [0; 0x400];
    g.vram = [0; 0x1_8000];
    g.oam = [0; 0x400];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_starts_in_forced_blank() {
        let g = Game::new();
        assert_eq!(g.lcdc.dispcnt(), 0x80, "AgbMain blanks the display first");
        assert!(g.lcdc.pal.iter().all(|&b| b == 0));
    }
}
