//! Regression tests for sprite rendering bugs seen in the recomp player:
//! 8bpp tile addressing, Y wrap-around, and high (512+) OBJ tile numbers.

mod common;

use common::*;

fn base() -> ([u8; IO_LEN], [u8; PAL_LEN], Vec<u8>, [u8; OAM_LEN]) {
    let mut io = [0u8; IO_LEN];
    let mut pal = [0u8; PAL_LEN];
    let vram = vec![0u8; VRAM_LEN];
    let mut oam = [0u8; OAM_LEN];
    // Mode 0, OBJ on, 1D mapping; no BGs. Backdrop black.
    w16(&mut io, 0x000, 0x1040);
    w16(&mut pal, 0x00, 0x0000);
    w16(&mut pal, 0x202, 0x001F); // OBJ pal 1 = red (4bpp idx1 / 8bpp idx1)
    w16(&mut pal, 0x204, 0x03E0); // OBJ pal 2 = green (8bpp idx2)
    // Hide all other sprites (rot=0, double=1).
    for i in 0..128 {
        w16(&mut oam, i * 8, 0x0200);
    }
    (io, pal, vram, oam)
}

#[test]
fn obj_8bpp_uses_32_byte_tile_numbers() {
    let (io, pal, mut vram, mut oam) = base();
    // 8bpp 8x8 sprite using tile number 2 => byte offset 2*32 = 64.
    for b in vram[0x1_0040..0x1_0080].iter_mut() {
        *b = 1; // one 8bpp tile (64 bytes) of color index 1
    }
    // A decoy at the old (buggy) offset tile*64 = 128 with a different color.
    for b in vram[0x1_0080..0x1_00C0].iter_mut() {
        *b = 2;
    }
    w16(&mut oam, 0, 0x2000 | 20); // 8bpp, y=20
    w16(&mut oam, 2, 20); // x=20
    w16(&mut oam, 4, 2); // tile 2
    let mut frame = vec![0u8; FRAME_LEN];
    mlss_ppu::render_frame(&io, &pal, &vram, &oam, &mut frame);
    assert_eq!(pixel(&frame, 20, 20), [255, 0, 0, 255]);
    assert_eq!(pixel(&frame, 27, 27), [255, 0, 0, 255]);
}

#[test]
fn obj_y_wraps_modulo_256() {
    let (io, pal, mut vram, mut oam) = base();
    for b in vram[0x1_0020..0x1_0040].iter_mut() {
        *b = 0x11;
    }
    // 8x8 sprite at y=252: rows 252..256 are off-screen, rows 256..260 wrap to 0..4.
    w16(&mut oam, 0, 252);
    w16(&mut oam, 2, 30);
    w16(&mut oam, 4, 1);
    let mut frame = vec![0u8; FRAME_LEN];
    mlss_ppu::render_frame(&io, &pal, &vram, &oam, &mut frame);
    assert_eq!(pixel(&frame, 30, 0), [255, 0, 0, 255], "wrapped row 0");
    assert_eq!(pixel(&frame, 30, 3), [255, 0, 0, 255], "wrapped row 3");
    assert_eq!(pixel(&frame, 30, 4), [0, 0, 0, 255], "past sprite bottom");
}

#[test]
fn obj_high_tile_numbers_read_upper_obj_vram() {
    let (io, pal, mut vram, mut oam) = base();
    // Tile 600 => 0x10000 + 600*32 = 0x14B00 (inside the 0x14000+ half).
    let off = 0x1_0000 + 600 * 32;
    for b in vram[off..off + 32].iter_mut() {
        *b = 0x11;
    }
    w16(&mut oam, 0, 40);
    w16(&mut oam, 2, 40);
    w16(&mut oam, 4, 600);
    let mut frame = vec![0u8; FRAME_LEN];
    mlss_ppu::render_frame(&io, &pal, &vram, &oam, &mut frame);
    assert_eq!(pixel(&frame, 40, 40), [255, 0, 0, 255]);
}
