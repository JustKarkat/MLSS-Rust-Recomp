//! OBJ (sprite) rendering, one scanline at a time.
//!
//! Sprites are processed in OAM order (index 0 on top when priorities tie);
//! each sprite writes into the priority-row matching its attr2 priority, and
//! only into pixels not already taken by an earlier sprite. OBJ-window sprites
//! (mode 2) never draw color; their opaque texels build the OBJ window mask.

use crate::mem::Mem;
use crate::renderer::ObjLayers;
use crate::SCREEN_W;

pub fn render_obj_row(mem: &Mem, dispcnt: u16, mode: u16, y: usize, layers: &mut ObjLayers) {
    let obj_on = (dispcnt & 0x1000) != 0;
    let objwin_on = (dispcnt & 0x8000) != 0;
    if !obj_on && !objwin_on {
        return;
    }
    let one_dim = (dispcnt & 0x0040) != 0; // DISPCNT bit 6: OBJ 1D tile mapping
    let mosaic_reg = mem.io16(0x04C);
    let m_h = ((mosaic_reg >> 8) & 0xF) as usize + 1;
    let m_v = ((mosaic_reg >> 12) & 0xF) as usize + 1;

    for i in 0..128usize {
        let base = i * 8;
        let a0 = mem.oam16(base);
        let a1 = mem.oam16(base + 2);
        let a2 = mem.oam16(base + 4);

        let rot = (a0 & 0x0100) != 0;
        let double = (a0 & 0x0200) != 0;
        // Double-size applies to both normal and rotated sprites (bit 9 of
        // attr0). A normal double-size sprite (rot=0, double=1) is valid —
        // only prohibited OBJ mode (bits 10-11 = 3) disables the sprite.
        let obj_mode = (a0 >> 10) & 3;
        if obj_mode == 3 {
            continue; // Prohibited: sprite disabled/hidden
        }
        let is_win = obj_mode == 2;
        if is_win {
            if !objwin_on {
                continue;
            }
        } else if !obj_on {
            continue;
        }

        let (w, h) = sprite_size(a0 >> 14, (a1 >> 14) & 3);
        let (bw, bh) = if double { (w * 2, h * 2) } else { (w, h) };

        // OBJ Y is 8 bits and wraps modulo 256, so a sprite with y0 near the
        // bottom of that range (e.g. y0 = 0xF8) is drawn at the top of the
        // screen too.
        let y0 = (a0 & 0xFF) as usize;
        let py = (y + 256 - y0) & 0xFF;
        if py >= bh {
            continue;
        }
        // GBA OBJ X is signed 9-bit: 256->-256, ..., 511->-1. Sign-extend so
        // sprites whose left edge is negative still show their rightmost pixels
        // entering from the left screen edge.
        let mut x0 = (a1 & 0x01FF) as i32;
        if x0 & 0x100 != 0 {
            x0 -= 0x200;
        }

        let color_spec = ((a0 >> 13) & 0x7) as usize;
        let bank = ((a2 >> 12) & 0xF) as usize;
        let tile = (a2 & 0x03FF) as usize;
        // In bitmap modes (3–5) OBJ VRAM starts at 0x14000, so tiles 0-511
        // are not drawable.
        if mode >= 3 && tile < 512 {
            continue;
        }
        let prio = ((a2 >> 10) & 3) as usize;
        let hflip = !rot && (a1 & 0x1000) != 0;
        let vflip = !rot && (a1 & 0x2000) != 0;
        let mosaic_en = (a0 & 0x1000) != 0;
        let semi_sprite = obj_mode == 1;
        let (pa, pb, pc, pd) = if rot {
            affine_params(mem, ((a1 >> 9) & 0x1F) as usize)
        } else {
            (0, 0, 0, 0)
        };

        for px in 0..bw {
            let sx = x0 + px as i32;
            if sx < 0 || sx >= SCREEN_W as i32 {
                continue;
            }
            let sxu = sx as usize;
            // OBJ mosaic quantizes the sprite-local texel grid.
            let (qx, qy) = if mosaic_en {
                (px - px % m_h, py - py % m_v)
            } else {
                (px, py)
            };
            let tex = if rot {
                let half_bw = (bw / 2) as i32;
                let half_bh = (bh / 2) as i32;
                let fx = pa * (qx as i32 - half_bw) + pb * (qy as i32 - half_bh) + (w as i32 / 2) * 256;
                let fy = pc * (qx as i32 - half_bw) + pd * (qy as i32 - half_bh) + (h as i32 / 2) * 256;
                let tx = fx >> 8;
                let ty = fy >> 8;
                if tx < 0 || ty < 0 || tx >= w as i32 || ty >= h as i32 {
                    None
                } else {
                    Some((tx as usize, ty as usize))
                }
            } else {
                Some((
                    if hflip { bw - 1 - qx } else { qx },
                    if vflip { bh - 1 - qy } else { qy },
                ))
            };
            let (tx, ty) = match tex {
                Some(t) => t,
                None => continue,
            };
            let sampled = sample_obj_texel(mem, color_spec, tile, bank, tx, ty, w, one_dim);
            let (color, semi_texel) = match sampled {
                Some(s) => s,
                None => continue,
            };
            if is_win {
                layers.win[sxu] = true;
            } else if layers.rows[prio][sxu].is_none() {
                layers.rows[prio][sxu] = Some(color);
                layers.semi[prio][sxu] = semi_sprite || semi_texel;
            }
        }
    }
}

/// The 12 standard OBJ shapes (attr0 shape x attr1 size); shape 3 is
/// prohibited and is treated as 8x8.
fn sprite_size(shape: u16, size: u16) -> (usize, usize) {
    match (shape, size) {
        (0, 0) => (8, 8),
        (0, 1) => (16, 16),
        (0, 2) => (32, 32),
        (0, 3) => (64, 64),
        (1, 0) => (16, 8),
        (1, 1) => (32, 8),
        (1, 2) => (32, 16),
        (1, 3) => (64, 32),
        (2, 0) => (8, 16),
        (2, 1) => (8, 32),
        (2, 2) => (16, 32),
        (2, 3) => (32, 64),
        _ => (8, 8),
    }
}

/// Read the PA/PB/PC/PD rotation matrix (8.8 fixed point) for parameter group
/// `param`. The 32 matrices live in the OAM gaps: PA at 6 + n*32, PB at
/// 8 + n*32, PC at 10 + n*32, PD at 12 + n*32.
fn affine_params(mem: &Mem, param: usize) -> (i32, i32, i32, i32) {
    let base = param * 32;
    (
        mem.oam16(base + 6) as i16 as i32,
        mem.oam16(base + 8) as i16 as i32,
        mem.oam16(base + 10) as i16 as i32,
        mem.oam16(base + 12) as i16 as i32,
    )
}

/// Sample one OBJ texel.
///
/// Returns `(bgr555, is_semi_transparent)`. Tile sprites use the OBJ palette;
/// bitmap sprites (attr0 color/spec 2-5, modes 3/4/5) read direct color or
/// 4bpp palette data from OBJ VRAM with attr2 bits 0-8 as the 32-byte base.
fn sample_obj_texel(
    mem: &Mem,
    color_spec: usize,
    tile: usize,
    bank: usize,
    tx: usize,
    ty: usize,
    w: usize,
    one_dim: bool,
) -> Option<(u16, bool)> {
    match color_spec {
        0 => {
            // 4bpp tile sprite (16/16 palettes)
            let tc = tx / 8;
            let tr = ty / 8;
            let addr = if one_dim {
                tile * 32 + tr * (w / 8) * 32 + tc * 32 + (ty % 8) * 4 + ((tx % 8) >> 1)
            } else {
                ((tile + tc + tr * 32) & 0x3FF) * 32 + (ty % 8) * 4 + ((tx % 8) >> 1)
            };
            let b = mem.vram_obj(addr);
            let idx = if tx % 2 == 1 {
                (b >> 4) as usize
            } else {
                (b & 0xF) as usize
            };
            if idx == 0 {
                None
            } else {
                Some((mem.pal_obj16((bank * 16 + idx) * 2), false))
            }
        }
        1 => {
            // 8bpp tile sprite (256/1 palette)
            let tc = tx / 8;
            let tr = ty / 8;
            // The tile number always counts 32-byte blocks, even for 8bpp, where
            // each tile spans two blocks (hence the *32 base and *64 tile step).
            // In 2D mapping a tile row is 32 blocks (1024 bytes) apart.
            let addr = if one_dim {
                tile * 32 + tr * (w / 8) * 64 + tc * 64 + (ty % 8) * 8 + (tx % 8)
            } else {
                ((tile * 32) + tr * 1024 + tc * 64 + (ty % 8) * 8 + (tx % 8)) & 0x7FFF
            };
            let idx = mem.vram_obj(addr) as usize;
            if idx == 0 {
                None
            } else {
                Some((mem.pal_obj16(idx * 2), false))
            }
        }
        2 | 3 => {
            // Direct-color bitmap OBJ (modes 3/5): 64x64 or 32x64 texels.
            // Value 0 is transparent; bit 15 marks a semi-transparent texel.
            let tw = if color_spec == 2 { 64 } else { 32 };
            let base = (tile & 0x1FF) * 32;
            let v = mem.vram_obj16(base + (ty * tw + tx) * 2);
            if v == 0 {
                None
            } else {
                Some((v & 0x7FFF, (v & 0x8000) != 0))
            }
        }
        4 | 5 => {
            // 4bpp bitmap OBJ (mode 4): 64x64 or 32x64 texels, palette
            // offset = attr2 bits 12-15 * 16 within the OBJ palette.
            let tw = if color_spec == 4 { 64 } else { 32 };
            let base = (tile & 0x1FF) * 32;
            let idx = mem.vram_obj(base + ty * tw + tx) as usize;
            if idx == 0 {
                None
            } else {
                Some((mem.pal_obj16((bank * 16 + idx) * 2), false))
            }
        }
        _ => None, // attr0 bits 13-15 = 6/7 prohibited
    }
}
