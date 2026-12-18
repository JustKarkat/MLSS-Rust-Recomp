//! Contract test: minimal mode-0 setup (one tile, one screen entry, palette)
//! with exact pixel colors asserted at exact coordinates, plus scroll.

mod common;

use common::*;

#[test]
fn mode0_first_tile() {
    let mut io = [0u8; IO_LEN];
    let mut pal = [0u8; PAL_LEN];
    let mut vram = [0u8; VRAM_LEN];
    let oam = [0u8; OAM_LEN];

    // DISPCNT: mode 0, BG0 enable (bit 8).
    io[0] = 0x00;
    io[1] = 0x01;
    // BG0CNT = 0x0100: priority 0, char base 0, 4bpp, no mosaic, screen base
    // block 1 (map at VRAM 0x0800, keeping it clear of tile data at block 0),
    // size 0 (256x256). Scroll registers default to 0.
    w16(&mut io, 0x008, 0x0100);

    // Palette: backdrop black, index 1 red, 2 green, 3 blue.
    w16(&mut pal, 0x00, 0x0000);
    w16(&mut pal, 0x02, 0x001F); // red
    w16(&mut pal, 0x04, 0x03E0); // green
    w16(&mut pal, 0x06, 0x7C00); // blue

    // Tile 0: row 0 all color 1, row 1 all color 2, row 2 all color 3,
    // rows 3-7 transparent. (4bpp tile: 4 bytes per row, 2 pixels per byte.)
    for b in vram[0..4].iter_mut() {
        *b = 0x11;
    }
    for b in vram[4..8].iter_mut() {
        *b = 0x22;
    }
    for b in vram[8..12].iter_mut() {
        *b = 0x33;
    }

    // Screen entry 0 = tile 0 (value 0), no flips, palette bank 0. The whole
    // zeroed map therefore shows tile 0 repeated.
    let mut frame = vec![0u8; FRAME_LEN];
    mlss_ppu::render_frame(&io, &pal, &vram, &oam, &mut frame);

    assert_eq!(pixel(&frame, 0, 0), [255, 0, 0, 255], "tile row 0 red");
    assert_eq!(pixel(&frame, 7, 0), [255, 0, 0, 255], "tile row 0 red @x7");
    assert_eq!(pixel(&frame, 3, 1), [0, 255, 0, 255], "tile row 1 green");
    assert_eq!(pixel(&frame, 2, 2), [0, 0, 255, 255], "tile row 2 blue");
    assert_eq!(pixel(&frame, 0, 3), [0, 0, 0, 255], "transparent -> backdrop");
    assert_eq!(pixel(&frame, 239, 159), [0, 0, 0, 255], "far corner backdrop");

    // Scroll: BG0VOFS = 2 shifts the map up, so screen (0,0) now samples
    // tile row 2 (blue), and screen (0,2) samples transparent tile row 4.
    w16(&mut io, 0x012, 2);
    mlss_ppu::render_frame(&io, &pal, &vram, &oam, &mut frame);
    assert_eq!(pixel(&frame, 0, 0), [0, 0, 255, 255], "vscroll=2 blue");
    assert_eq!(pixel(&frame, 0, 2), [0, 0, 0, 255], "vscroll=2 transparent");
}
