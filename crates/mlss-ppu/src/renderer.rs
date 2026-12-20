//! Line compositor: layer ordering, windows, and BLDCNT color effects.
//!
//! Each visible scanline is rendered into per-layer row buffers, then
//! composed top-to-bottom per pixel. OBJs get one row per priority level so
//! per-sprite priority interleaves correctly with BG priorities (OBJ beats BG
//! at equal priority; lower BG index beats higher BG index at equal
//! priority). Windows then gate which layers and effects are active per
//! pixel, and the BLDCNT effect is applied to the top color with the color
//! directly beneath it.

use crate::bg;
use crate::color;
use crate::mem::Mem;
use crate::obj;
use crate::SCREEN_W;

pub type Row = [Option<u16>; SCREEN_W];

/// Composable layers. `Obj(p)` is the OBJ priority level.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layer {
    Bg(usize),
    Obj(u8),
    Bd,
}

pub struct ObjLayers {
    pub rows: [Row; 4],
    pub semi: [[bool; SCREEN_W]; 4],
    pub win: [bool; SCREEN_W],
}

pub struct Renderer {
    bg_rows: [Row; 4],
    obj: ObjLayers,
}

impl Renderer {
    pub fn new() -> Renderer {
        Renderer {
            bg_rows: [[None; SCREEN_W]; 4],
            obj: ObjLayers {
                rows: [[None; SCREEN_W]; 4],
                semi: [[false; SCREEN_W]; 4],
                win: [false; SCREEN_W],
            },
        }
    }

    /// Render every enabled layer for scanline `y` into the row buffers.
    ///
    /// `bg1_hofs` overrides the BG1HOFS register for this scanline (per-
    /// scanline HBlank DMA, e.g. the title screen's 5-band sky parallax).
    pub fn render_line(
        &mut self,
        mem: &Mem,
        dispcnt: u16,
        mode: u16,
        y: usize,
        aff2: &bg::AffineState,
        aff3: &bg::AffineState,
        bg1_hofs: Option<u16>,
    ) {
        self.bg_rows = [[None; SCREEN_W]; 4];
        self.obj.rows = [[None; SCREEN_W]; 4];
        self.obj.semi = [[false; SCREEN_W]; 4];
        self.obj.win = [false; SCREEN_W];

        let mosaic = bg::MosaicBg::read(mem);
        match mode {
            0 => {
                for b in 0..4 {
                    if dispcnt & (0x100 << b) != 0 {
                        bg::render_text_bg_row(
                            mem,
                            b,
                            y,
                            &mosaic,
                            &mut self.bg_rows[b],
                            if b == 1 { bg1_hofs } else { None },
                        );
                    }
                }
            }
            1 => {
                for b in 0..2 {
                    if dispcnt & (0x100 << b) != 0 {
                        bg::render_text_bg_row(
                            mem,
                            b,
                            y,
                            &mosaic,
                            &mut self.bg_rows[b],
                            if b == 1 { bg1_hofs } else { None },
                        );
                    }
                }
                if (dispcnt & 0x400) != 0 {
                    bg::render_affine_bg_row(mem, 2, y, aff2, &mosaic, &mut self.bg_rows[2]);
                }
            }
            2 => {
                if (dispcnt & 0x400) != 0 {
                    bg::render_affine_bg_row(mem, 2, y, aff2, &mosaic, &mut self.bg_rows[2]);
                }
                if (dispcnt & 0x800) != 0 {
                    bg::render_affine_bg_row(mem, 3, y, aff3, &mosaic, &mut self.bg_rows[3]);
                }
            }
            3 | 4 | 5 => {
                if (dispcnt & 0x400) != 0 {
                    let page = (dispcnt & 0x0010) != 0;
                    bg::render_bitmap_bg_row(mem, mode, page, y, &mut self.bg_rows[2]);
                }
            }
            _ => {} // modes 6/7 prohibited: backdrop only
        }

        if (dispcnt & 0x1000) != 0 || (dispcnt & 0x8000) != 0 {
            obj::render_obj_row(mem, dispcnt, mode, y, &mut self.obj);
        }
    }

    /// Compose scanline `y` (windows + effects + backdrop) into `frame`.
    pub fn compose_line(&self, mem: &Mem, dispcnt: u16, mode: u16, y: usize, frame: &mut [u8]) {
        let winin = mem.io16(0x048);
        let winout = mem.io16(0x04A);
        let bldcnt = mem.io16(0x050);
        let bldalpha = mem.io16(0x052);
        let eva = (bldalpha & 0x1F) as u32;
        let evb = ((bldalpha >> 8) & 0x1F) as u32;
        let evy = (mem.io16(0x054) & 0x1F) as u32;
        let bd = mem.pal_bg16(0);

        // Window spans for this scanline. WIN0 > WIN1 > OBJ window > outside.
        // Window gating only applies when at least one of the DISPCNT window
        // bits is set; with all of them clear, WINOUT is not applied and the
        // DISPCNT enable bits alone control the layers.
        let any_window = (dispcnt & 0xE000) != 0;
        let mut win0_cols = [false; SCREEN_W];
        let mut win1_cols = [false; SCREEN_W];
        let mut win0_row = false;
        let mut win1_row = false;
        if (dispcnt & 0x2000) != 0 {
            let (active, cols) = window_span(mem.io16(0x040), mem.io16(0x044), y);
            if active {
                win0_row = true;
                win0_cols = cols;
            }
        }
        if (dispcnt & 0x4000) != 0 {
            let (active, cols) = window_span(mem.io16(0x042), mem.io16(0x046), y);
            if active {
                win1_row = true;
                win1_cols = cols;
            }
        }

        // Draw order: stable sort by (priority, tie) with OBJ on top of BGs
        // at equal priority and BG0 above BG1..BG3.
        let mut order: [(u8, u8, Layer); 8] = [(0, 0, Layer::Bd); 8];
        let mut n = 0usize;
        for b in 0..4usize {
            if !bg_present_in_mode(mode, b) {
                continue;
            }
            if dispcnt & (0x100 << b) != 0 {
                let prio = (mem.io16(0x008 + b * 2) & 3) as u8;
                order[n] = (prio, 1 + b as u8, Layer::Bg(b));
                n += 1;
            }
        }
        if (dispcnt & 0x1000) != 0 {
            for p in 0..4u8 {
                order[n] = (p, 0, Layer::Obj(p));
                n += 1;
            }
        }
        for i in 1..n {
            let key = order[i];
            let mut j = i;
            while j > 0 && (order[j - 1].0, order[j - 1].1) > (key.0, key.1) {
                order[j] = order[j - 1];
                j -= 1;
            }
            order[j] = key;
        }

        let row_off = y * SCREEN_W * 4;
        for x in 0..SCREEN_W {
            let ctrl: u16 = if !any_window {
                0x3F // no windows: everything enabled, effects active
            } else if win0_row && win0_cols[x] {
                winin & 0xFF
            } else if win1_row && win1_cols[x] {
                (winin >> 8) & 0xFF
            } else if (dispcnt & 0x8000) != 0 && self.obj.win[x] {
                (winout >> 8) & 0xFF
            } else {
                winout & 0xFF
            };

            let mut c1: Option<(u16, Layer)> = None;
            let mut c2: Option<(u16, Layer)> = None;
            for entry in order.iter().take(n) {
                let layer = entry.2;
                if !layer_passes(layer, ctrl, dispcnt) {
                    continue;
                }
                let color = self.layer_pixel(layer, x);
                if let Some(col) = color {
                    if c1.is_none() {
                        c1 = Some((col, layer));
                    } else {
                        c2 = Some((col, layer));
                        break;
                    }
                }
            }
            let (top_col, top_layer) = c1.unwrap_or((bd, Layer::Bd));
            let (below_col, below_layer) = c2.unwrap_or((bd, Layer::Bd));

            let effect = if (ctrl & 0x20) != 0 {
                ((bldcnt >> 6) & 3) as u32
            } else {
                0
            };
            let semi = match top_layer {
                Layer::Obj(p) => self.obj.semi[p as usize][x],
                _ => false,
            };
            let out = apply_effects(
                top_col,
                below_col,
                effect,
                eva,
                evb,
                evy,
                bldcnt,
                semi,
                target1_bit(top_layer),
                target2_bit(below_layer),
            );

            let rgba = color::expand(out);
            let off = row_off + x * 4;
            frame[off] = rgba[0];
            frame[off + 1] = rgba[1];
            frame[off + 2] = rgba[2];
            frame[off + 3] = rgba[3];
        }
    }

    fn layer_pixel(&self, layer: Layer, x: usize) -> Option<u16> {
        match layer {
            Layer::Bg(i) => self.bg_rows[i][x],
            Layer::Obj(p) => self.obj.rows[p as usize][x],
            Layer::Bd => None, // the backdrop color is substituted by the caller
        }
    }
}

fn apply_effects(
    top_col: u16,
    below_col: u16,
    effect: u32,
    eva: u32,
    evb: u32,
    evy: u32,
    bldcnt: u16,
    semi: bool,
    t1_bit: u16,
    t2_bit: u16,
) -> u16 {
    // Semi-transparent OBJ pixels are always a 1st target and always use
    // alpha blending regardless of BLDCNT (GBATEK); blending takes priority
    // over brightness effects. The window color-math bit still gates them
    // (effect == 0 when the active window has color math disabled).
    let t1 = bldcnt & t1_bit != 0;
    let t2 = bldcnt & t2_bit != 0;
    if semi {
        if effect != 0 {
            color::blend(top_col, below_col, eva, evb)
        } else {
            top_col
        }
    } else if t1 {
        match effect {
            1 => {
                if t2 {
                    color::blend(top_col, below_col, eva, evb)
                } else {
                    top_col
                }
            }
            2 => color::brighten(top_col, evy),
            3 => color::darken(top_col, evy),
            _ => top_col,
        }
    } else {
        top_col
    }
}

// Small helpers ----------------------------------------------------------

fn bg_present_in_mode(mode: u16, bg: usize) -> bool {
    match mode {
        0 => true,
        1 => bg <= 2,
        2 => bg >= 2,
        3..=5 => bg == 2,
        _ => false,
    }
}

fn layer_passes(layer: Layer, ctrl: u16, dispcnt: u16) -> bool {
    match layer {
        Layer::Bd => true, // backdrop is never window-gated
        Layer::Bg(i) => dispcnt & (0x100 << i) != 0 && ctrl & (1 << i) != 0,
        Layer::Obj(_) => (dispcnt & 0x1000) != 0,
    }
}

fn target1_bit(layer: Layer) -> u16 {
    match layer {
        Layer::Bg(i) => 1 << i,
        Layer::Obj(_) => 0x10,
        Layer::Bd => 0x20,
    }
}

fn target2_bit(layer: Layer) -> u16 {
    match layer {
        Layer::Bg(i) => 0x100 << i,
        Layer::Obj(_) => 0x1000,
        Layer::Bd => 0x2000,
    }
}

/// Window region for one scanline from WINxH/WINxV. Per hardware, X2 > 240
/// or X2 < X1 is interpreted as X2 = 240 (same for Y2 against 192), so an
/// inverted X range extends to the right screen edge rather than vanishing.
fn window_span(h: u16, v: u16, y: usize) -> (bool, [bool; SCREEN_W]) {
    let x1 = (h >> 8) as usize;
    let mut x2 = (h & 0xFF) as usize;
    if x2 < x1 || x2 > SCREEN_W {
        x2 = SCREEN_W;
    }
    let y1 = (v >> 8) as usize;
    let mut y2 = (v & 0xFF) as usize;
    if y2 < y1 || y2 > 192 {
        y2 = 192;
    }
    if !(y1 <= y && y < y2) {
        return (false, [false; SCREEN_W]);
    }
    let mut cols = [false; SCREEN_W];
    let start = x1.min(SCREEN_W);
    if start < x2 {
        for c in &mut cols[start..x2] {
            *c = true;
        }
    }
    (true, cols)
}
