//! Contract test: DISPCNT bit 7 (forced blank) paints every pixel white.

mod common;

use common::*;

#[test]
fn forced_blank_is_white() {
    // Junk memory state that would otherwise produce visible colors.
    let mut io = [0xA5u8; IO_LEN];
    let pal = [0x7Fu8; PAL_LEN];
    let mut vram = [0x7Fu8; VRAM_LEN];
    let oam = [0x7Fu8; OAM_LEN];
    for i in 0..VRAM_LEN {
        vram[i] = (i as u8) | 0x40;
    }

    // DISPCNT: forced blank set, mode bits and enables randomized.
    io[0] = 0x87;
    io[1] = 0xFF;

    let mut frame = vec![0u8; FRAME_LEN];
    mlss_ppu::render_frame(&io, &pal, &vram, &oam, &mut frame);

    for y in 0..160 {
        for x in 0..240 {
            assert_eq!(pixel(&frame, x, y), [255, 255, 255, 255]);
        }
    }
}
