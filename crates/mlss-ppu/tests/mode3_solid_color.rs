//! Contract test: a mode-3 bitmap filled with one BGR555 color must produce
//! that exact color expanded to RGBA8888 at every pixel.

mod common;

use common::*;

#[test]
fn mode3_solid_color() {
    let mut io = [0u8; IO_LEN];
    let pal = [0u8; PAL_LEN];
    let mut vram = [0u8; VRAM_LEN];
    let oam = [0u8; OAM_LEN];

    // DISPCNT: mode 3 (bits 0-2), BG2 enable (bit 10) for the bitmap BG.
    io[0] = 0x03;
    io[1] = 0x04;

    // One color across the whole 240x160 bitmap: 0x1EAD (r5=13, g5=21, b5=7).
    let color: u16 = 0x1EAD;
    for i in (0..240 * 160 * 2).step_by(2) {
        vram[i] = (color & 0xFF) as u8;
        vram[i + 1] = (color >> 8) as u8;
    }

    let mut frame = vec![0u8; FRAME_LEN];
    mlss_ppu::render_frame(&io, &pal, &vram, &oam, &mut frame);

    // Standard 3->8 bit expansion: (c5 << 3) | (c5 >> 2).
    let expected = [107u8, 173, 57, 255];
    for y in 0..160 {
        for x in 0..240 {
            assert_eq!(
                pixel(&frame, x, y),
                expected,
                "mode3 pixel ({x},{y}) wrong"
            );
        }
    }
}
