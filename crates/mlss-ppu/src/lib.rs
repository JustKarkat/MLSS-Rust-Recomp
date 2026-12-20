//! GBA scanline renderer (pure function of IO/VRAM/palette/OAM)
//!
//! Renders complete 240x160 RGBA8888 frames from raw hardware state:
//! modes 0-5 (text, affine and bitmap BGs), all OBJ features (1D/2D tile
//! mapping, affine/double-size sprites, bitmap sprites, OBJ window), windows,
//! BLDCNT color effects, priorities and mosaic. Every memory access is
//! masked/bounds-checked so arbitrary input state can never panic.
//!
//! I/O register addresses follow real GBA hardware: DISPCNT 0x000, BGCNT
//! 0x008-0x00E, BG scroll 0x010-0x01F, BG2 affine 0x020-0x02F, BG3 affine
//! 0x030-0x03F, windows 0x040-0x04B, MOSAIC 0x04C, BLDCNT 0x050, BLDALPHA
//! 0x052, BLDY 0x054.
#![forbid(unsafe_code)]

mod bg;
mod color;
mod mem;
mod obj;
mod renderer;

use bg::AffineState;
use mem::Mem;
use renderer::Renderer;

pub const SCREEN_W: usize = 240;
pub const SCREEN_H: usize = 160;

/// RGBA8888, row-major, SCREEN_W * SCREEN_H * 4 bytes.
pub type Frame = [u8];

/// Render one full frame.
///
/// * `io`    — the 1 KiB I/O register block (little-endian bytes).
/// * `pal`   — 1 KiB palette RAM (BGR555 colors, bit 15 unused).
/// * `vram`  — 96 KiB VRAM (character/tile data, screen entries, bitmaps).
/// * `oam`   — 1 KiB OAM.
/// * `frame` — output, exactly SCREEN_W * SCREEN_H * 4 bytes; every pixel is
///   written every call.
pub fn render_frame(io: &[u8], pal: &[u8], vram: &[u8], oam: &[u8], frame: &mut [u8]) {
    render_frame_inner(io, pal, vram, oam, frame, None);
}

/// Render one full frame with a per-scanline BG1HOFS override.
///
/// `bg1_hofs[y]` replaces the BG1HOFS register for scanline `y`, modeling
/// the HBlank DMA the title screen uses for its 5-band sky parallax.
pub fn render_frame_hofs(
    io: &[u8],
    pal: &[u8],
    vram: &[u8],
    oam: &[u8],
    frame: &mut [u8],
    bg1_hofs: &[u16; SCREEN_H],
) {
    render_frame_inner(io, pal, vram, oam, frame, Some(bg1_hofs));
}

fn render_frame_inner(
    io: &[u8],
    pal: &[u8],
    vram: &[u8],
    oam: &[u8],
    frame: &mut [u8],
    bg1_hofs: Option<&[u16; SCREEN_H]>,
) {
    let mem = Mem { io, pal, vram, oam };
    let dispcnt = mem.io16(0x000);

    // Degenerate caller buffer: fill what fits, opacity included.
    if frame.len() < SCREEN_W * SCREEN_H * 4 {
        let blank = (dispcnt & 0x80) != 0;
        for (i, b) in frame.iter_mut().enumerate() {
            *b = if blank || i % 4 == 3 { 255 } else { 0 };
        }
        return;
    }

    // Forced blank paints the whole screen white.
    if (dispcnt & 0x80) != 0 {
        for py in 0..SCREEN_H {
            let off = py * SCREEN_W * 4;
            for x in 0..SCREEN_W {
                let p = off + x * 4;
                frame[p] = 255;
                frame[p + 1] = 255;
                frame[p + 2] = 255;
                frame[p + 3] = 255;
            }
        }
        return;
    }

    let mode = dispcnt & 7;
    let mut r = Renderer::new();
    let mut aff2 = AffineState::load(&mem, 2);
    let mut aff3 = AffineState::load(&mem, 3);
    for y in 0..SCREEN_H {
        let hofs = bg1_hofs.map(|t| t[y]);
        r.render_line(&mem, dispcnt, mode, y, &aff2, &aff3, hofs);
        r.compose_line(&mem, dispcnt, mode, y, frame);
        // Internal affine reference points advance even when the BG is off,
        // matching the hardware counters.
        aff2.advance_line();
        aff3.advance_line();
    }
}
