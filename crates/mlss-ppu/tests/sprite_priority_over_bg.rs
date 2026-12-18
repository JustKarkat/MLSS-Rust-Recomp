//! Contract test: an OBJ pixel beats BG0 at equal priority (and loses when
//! its priority is numerically higher).

mod common;

use common::*;

#[test]
fn sprite_priority_over_bg() {
    let mut io = [0u8; IO_LEN];
    let mut pal = [0u8; PAL_LEN];
    let mut vram = [0u8; VRAM_LEN];
    let mut oam = [0u8; OAM_LEN];

    // DISPCNT: mode 0, BG0 enable (bit 8), OBJ enable (bit 12).
    io[0] = 0x00;
    io[1] = 0x11;
    // BG0CNT = 0x0100: screen base block 1 so the zeroed screen entries
    // (all pointing at tile 0) don't alias the tile data at char base 0.
    w16(&mut io, 0x008, 0x0100);

    // BG0 tile 0: solid color index 1 (green), shown everywhere via SE 0.
    for b in vram[0..32].iter_mut() {
        *b = 0x11;
    }
    w16(&mut pal, 0x00, 0x0000); // backdrop black
    w16(&mut pal, 0x02, 0x03E0); // BG color 1 = green

    // OBJ tile 1: first tile of OBJ VRAM (tile 1 => byte offset 32), solid
    // color index 1 in OBJ palette bank 0 (red).
    for b in vram[0x1_0020..0x1_0040].iter_mut() {
        *b = 0x11;
    }
    w16(&mut pal, 0x202, 0x001F); // OBJ color 1 = red

    // OAM sprite 0: 8x8 square at (10,10), 4bpp, tile 1, priority 0, bank 0.
    w16(&mut oam, 0, 0x000A); // attr0: y=10, normal, square, 4bpp
    w16(&mut oam, 2, 0x000A); // attr1: x=10, no flips, size 0
    w16(&mut oam, 4, 0x0001); // attr2: tile 1, priority 0, palette 0

    let mut frame = vec![0u8; FRAME_LEN];
    mlss_ppu::render_frame(&io, &pal, &vram, &oam, &mut frame);

    // Sprite spans x 10..18, y 10..18 and wins the tie against BG0 (prio 0).
    assert_eq!(pixel(&frame, 10, 10), [255, 0, 0, 255], "sprite top-left");
    assert_eq!(pixel(&frame, 12, 12), [255, 0, 0, 255], "sprite center");
    assert_eq!(pixel(&frame, 17, 17), [255, 0, 0, 255], "sprite bottom-right");
    assert_eq!(pixel(&frame, 9, 10), [0, 255, 0, 255], "BG left of sprite");
    assert_eq!(pixel(&frame, 18, 12), [0, 255, 0, 255], "BG right of sprite");
    // The solid BG0 tile covers the whole screen, so the backdrop is never
    // visible here; the far corner is plain BG0 green.
    assert_eq!(pixel(&frame, 0, 0), [0, 255, 0, 255], "BG0 fills the screen");

    // Now drop the sprite to priority 3: BG0 (priority 0) must cover it.
    w16(&mut oam, 4, 0x0C01); // attr2: tile 1, priority 3, palette 0
    mlss_ppu::render_frame(&io, &pal, &vram, &oam, &mut frame);
    assert_eq!(pixel(&frame, 12, 12), [0, 255, 0, 255], "BG wins at prio 0 vs OBJ prio 3");
    assert_eq!(pixel(&frame, 0, 0), [0, 255, 0, 255]);
}
