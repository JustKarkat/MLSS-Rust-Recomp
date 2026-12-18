//! Contract test: randomized io/pal/vram/oam with all modes cycled must
//! never panic, and every produced frame must be fully opaque.

mod common;

use common::*;

#[test]
fn no_panics_random_memory() {
    let mut frame = vec![0u8; FRAME_LEN];
    let mut rng = Rng::new(0xC0F_FEE5);

    for iter in 0..16u32 {
        let mut io = [0u8; IO_LEN];
        let mut pal = [0u8; PAL_LEN];
        let mut vram = [0u8; VRAM_LEN];
        let mut oam = [0u8; OAM_LEN];
        match iter % 4 {
            0 => {} // all zeros
            1 => {
                io.fill(0xFF);
                pal.fill(0xFF);
                vram.fill(0xFF);
                oam.fill(0xFF);
            }
            _ => {
                rng.fill(&mut io);
                rng.fill(&mut pal);
                rng.fill(&mut vram);
                rng.fill(&mut oam);
            }
        }

        // Cycle every DISPCNT mode (0-7; 6/7 are prohibited but must be
        // handled without panicking), with random enable/window bits.
        for mode in 0..=7u16 {
            io[0] = ((rng.next() as u8) & 0xF8) | (mode as u8 & 0x07);
            io[1] = rng.next() as u8;
            mlss_ppu::render_frame(&io, &pal, &vram, &oam, &mut frame);
            for px in frame.chunks_exact(4) {
                assert_eq!(px[3], 255, "frame pixel not opaque (iter {iter}, mode {mode})");
            }
        }
    }

    // Truncated/degenerate input buffers must also be panic-free.
    let mut frame = vec![0u8; FRAME_LEN];
    let io16 = [0u8; 16];
    let pal0: [u8; 0] = [];
    let vram1 = [0x7Fu8; 1];
    let oam3 = [0x55u8; 3];
    mlss_ppu::render_frame(&io16, &pal0, &vram1, &oam3, &mut frame);

    let mut tiny = [0u8; 8];
    mlss_ppu::render_frame(&io16, &pal0, &vram1, &oam3, &mut tiny);
}
