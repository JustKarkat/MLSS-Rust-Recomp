//! Per-scanline BG1HOFS override (HBlank DMA model, title-screen sky parallax).
//!
//! BG1 shows a tile of 1px vertical stripes (palette 1/2 alternating). With
//! BG1HOFS 0 the first pixel is palette 1; with BG1HOFS 1 it is palette 2.
//! `render_frame_hofs` must apply the override per scanline, so a table that
//! switches mid-frame shifts only the lower half.

use mlss_ppu::{render_frame, render_frame_hofs, SCREEN_H, SCREEN_W};

fn setup() -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut io = vec![0u8; 0x400];
    // DISPCNT: BG1 only.
    io[0x000..0x002].copy_from_slice(&0x0200u16.to_le_bytes());
    // BG1CNT: prio 0, char base 0, screen base 1 (0x800), 256x256, 4bpp.
    io[0x00A..0x00C].copy_from_slice(&0x0100u16.to_le_bytes());

    let mut pal = vec![0u8; 0x400];
    pal[2..4].copy_from_slice(&0x7FFFu16.to_le_bytes()); // idx 1: white
    pal[4..6].copy_from_slice(&0x001Fu16.to_le_bytes()); // idx 2: red

    let mut vram = vec![0u8; 0x10000];
    // Tile 1 at char base 0: every byte 0x21 -> even px = idx 1 (white),
    // odd px = idx 2 (red), i.e. 1px stripes.
    for b in &mut vram[32..64] {
        *b = 0x21;
    }
    // Screen block 1 at 0x800: fill the full 256x256 map (2 KiB) with
    // screen entry 1 (tile 1).
    for chunk in vram[0x800..0x1000].chunks_exact_mut(2) {
        chunk.copy_from_slice(&1u16.to_le_bytes());
    }

    let oam = vec![0u8; 0x400];
    (io, pal, vram, oam)
}

fn pixel_at(frame: &[u8], x: usize, y: usize) -> [u8; 4] {
    let p = (y * SCREEN_W + x) * 4;
    [frame[p], frame[p + 1], frame[p + 2], frame[p + 3]]
}

#[test]
fn no_override_matches_hofs_register() {
    let (io, pal, vram, oam) = setup();
    let mut frame = vec![0u8; SCREEN_W * SCREEN_H * 4];
    render_frame(&io, &pal, &vram, &oam, &mut frame);
    // BG1HOFS register is 0: first pixel is palette idx 1 (white).
    assert_eq!(pixel_at(&frame, 0, 10), [255, 255, 255, 255]);
}

#[test]
fn override_shifts_every_scanline() {
    let (io, pal, vram, oam) = setup();
    let mut frame = vec![0u8; SCREEN_W * SCREEN_H * 4];
    render_frame_hofs(
        &io,
        &pal,
        &vram,
        &oam,
        &mut frame,
        &[1; SCREEN_H],
    );
    // BG1HOFS override 1 shifts the stripes one pixel: idx 2 (red).
    assert_eq!(pixel_at(&frame, 0, 10), [255, 0, 0, 255]);
    assert_eq!(pixel_at(&frame, 0, 150), [255, 0, 0, 255]);
}

#[test]
fn override_is_per_scanline() {
    let (io, pal, vram, oam) = setup();
    let mut table = [0u16; SCREEN_H];
    for hofs in table.iter_mut().skip(80) {
        *hofs = 1;
    }
    let mut frame = vec![0u8; SCREEN_W * SCREEN_H * 4];
    render_frame_hofs(&io, &pal, &vram, &oam, &mut frame, &table);
    // Upper half unshifted (white), lower half shifted (red).
    assert_eq!(pixel_at(&frame, 0, 10), [255, 255, 255, 255]);
    assert_eq!(pixel_at(&frame, 0, 79), [255, 255, 255, 255]);
    assert_eq!(pixel_at(&frame, 0, 80), [255, 0, 0, 255]);
    assert_eq!(pixel_at(&frame, 0, 150), [255, 0, 0, 255]);
}
