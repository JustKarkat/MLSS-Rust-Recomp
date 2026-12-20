//! Background layer rendering: text BGs (mode 0/1), affine BGs (mode 1/2)
//! and bitmap BGs (modes 3/4/5), one scanline at a time.

use crate::mem::Mem;
use crate::renderer::Row;
use crate::SCREEN_W;

/// Per-BG mosaic block sizes (1 = no mosaic), decoded from MOSAIC (0x04C).
pub struct MosaicBg {
    pub h: usize,
    pub v: usize,
}

impl MosaicBg {
    pub fn read(mem: &Mem) -> MosaicBg {
        let m = mem.io16(0x04C);
        MosaicBg {
            h: (m & 0xF) as usize + 1,
            v: ((m >> 4) & 0xF) as usize + 1,
        }
    }
}

/// Affine BG transform state.
///
/// The hardware keeps 28-bit internal reference-point registers that reload
/// from BGxX/BGxY at VBlank and advance by PB/PD at the end of every visible
/// scanline (with PA/PC applied per pixel within the line). We model the same
/// thing: `load()` once per frame at line 0, sample with `x + px*PA`, then
/// `advance_line()` after each rendered line, wrapping at 2^28 like the
/// hardware.
pub struct AffineState {
    pub pa: i32,
    pub pb: i32,
    pub pc: i32,
    pub pd: i32,
    pub x: i32,
    pub y: i32,
}

impl AffineState {
    pub fn load(mem: &Mem, bg: usize) -> AffineState {
        let pbase = if bg == 2 { 0x020 } else { 0x030 };
        let rbase = if bg == 2 { 0x028 } else { 0x038 };
        AffineState {
            pa: mem.io16(pbase) as i16 as i32,
            pb: mem.io16(pbase + 2) as i16 as i32,
            pc: mem.io16(pbase + 4) as i16 as i32,
            pd: mem.io16(pbase + 6) as i16 as i32,
            x: wrap28(mem.io32(rbase) as i32),
            y: wrap28(mem.io32(rbase + 4) as i32),
        }
    }

    /// Apply the end-of-scanline update (PB/PD only; PA/PC are per-pixel
    /// within the line and do NOT carry across scanlines — the hardware
    /// uses the direct formula tex = (BGxX + y*PB + x*PA) / 256).
    pub fn advance_line(&mut self) {
        self.x = wrap28(self.x + self.pb);
        self.y = wrap28(self.y + self.pd);
    }
}

/// Wrap to the hardware's 28-bit signed internal register range.
#[inline]
fn wrap28(v: i32) -> i32 {
    let v = v & 0x0FFF_FFFF;
    if (v & 0x0800_0000) != 0 {
        v | !0x0FFF_FFFF
    } else {
        v
    }
}

/// Render one scanline of a text (mode 0/1) BG.
///
/// 4bpp/8bpp tiles, screen-entry flips/palette bank, HOFS/VOFS scroll and
/// mosaic are all handled. Transparent pixels (color index 0) leave `row[x]`
/// as `None`. `bg1_hofs_override` supersedes the BG1HOFS register for BG 1,
/// modeling a per-scanline HBlank DMA (the title screen's sky parallax).
pub fn render_text_bg_row(
    mem: &Mem,
    bg: usize,
    y: usize,
    mosaic: &MosaicBg,
    row: &mut Row,
    bg1_hofs_override: Option<u16>,
) {
    let cnt = mem.io16(0x008 + bg * 2);
    let eight = (cnt & 0x0080) != 0;
    let mosaic_en = (cnt & 0x0040) != 0;
    let char_base = (((cnt & 0x000C) >> 2) as usize) * 0x4000; // bits 2-3, 16KiB blocks
    let screen_base = (((cnt >> 8) & 0x1F) as usize) << 11; // bits 8-12, *2KiB
    let (mw, mh) = match (cnt >> 14) & 3 {
        0 => (256usize, 256usize),
        1 => (512, 256),
        2 => (256, 512),
        _ => (512, 512),
    };
    let hofs = match bg {
        1 if bg1_hofs_override.is_some() => {
            (bg1_hofs_override.unwrap() as usize) & 0x1FF
        }
        _ => mem.io16(0x010 + bg * 4) as usize & 0x1FF,
    };
    let vofs = mem.io16(0x012 + bg * 4) as usize & 0x1FF;

    for x in 0..SCREEN_W {
        // Mosaic samples the top-left pixel of each MxM screen block.
        let sx = (hofs
            + if mosaic_en { x - x % mosaic.h } else { x })
            & (mw - 1);
        let sy = (vofs
            + if mosaic_en { y - y % mosaic.v } else { y })
            & (mh - 1);
        let se = mem.vram_bg16(screen_base + ((sx >> 3) + (sy >> 3) * (mw >> 3)) * 2) as usize;
        let tile = se & 0x3FF;
        let mut px = sx & 7;
        let mut py = sy & 7;
        if (se & 0x0400) != 0 {
            px = 7 - px;
        }
        if (se & 0x0800) != 0 {
            py = 7 - py;
        }
        let bank = (se >> 12) & 0xF;
        let idx = if eight {
            mem.vram_bg(char_base + tile * 64 + py * 8 + px) as usize
        } else {
            let b = mem.vram_bg(char_base + tile * 32 + py * 4 + (px >> 1));
            if px & 1 != 0 {
                (b >> 4) as usize
            } else {
                (b & 0xF) as usize
            }
        };
        if idx == 0 {
            continue;
        }
        let paddr = if eight { idx * 2 } else { (bank * 16 + idx) * 2 };
        row[x] = Some(mem.pal_bg16(paddr));
    }
}

/// Render one scanline of an affine (rotation/scaling) BG.
///
/// Affine screen entries are 8-bit tile numbers (0-255), maps are square
/// 128<<size pixels, bit 13 of BGCNT is the wraparound flag and bit 4 doubles
/// as the mosaic enable. Always 8bpp/one palette.
pub fn render_affine_bg_row(
    mem: &Mem,
    bg: usize,
    y: usize,
    st: &AffineState,
    mosaic: &MosaicBg,
    row: &mut Row,
) {
    let cnt = mem.io16(0x008 + bg * 2);
    let char_base = (((cnt & 0x003C) >> 2) as usize) * 0x4000; // bits 2-5, 16KiB blocks
    let screen_base = (((cnt >> 8) & 0x1F) as usize) << 11; // bits 8-12, *2KiB
    let dim = 128usize << ((cnt >> 14) & 3); // bits 14-15: 128/256/512/1024
    let wrap = (cnt & 0x2000) != 0;
    let mosaic_en = (cnt & 0x0010) != 0; // BGCNT bit 4 (shared with char base)

    for x in 0..SCREEN_W {
        let qx = if mosaic_en { x - x % mosaic.h } else { x };
        let qy = if mosaic_en { y - y % mosaic.v } else { y };
        let fx = st.x + (qx as i32) * st.pa;
        let fy = st.y + (qy as i32) * st.pc;
        let tx = fx >> 8;
        let ty = fy >> 8;
        let (tx, ty) = if wrap {
            (
                (tx & (dim as i32 - 1)) as usize,
                (ty & (dim as i32 - 1)) as usize,
            )
        } else if tx < 0 || ty < 0 || tx >= dim as i32 || ty >= dim as i32 {
            continue;
        } else {
            (tx as usize, ty as usize)
        };
        let se_off = screen_base + (ty >> 3) * (dim >> 3) + (tx >> 3);
        let tile = mem.vram_bg(se_off) as usize & 0xFF;
        let idx = mem.vram_bg(char_base + tile * 64 + (ty & 7) * 8 + (tx & 7)) as usize;
        if idx == 0 {
            continue;
        }
        row[x] = Some(mem.pal_bg16(idx * 2));
    }
}

/// Render one scanline of a bitmap BG (modes 3/4/5, always BG2).
///
/// * mode 3: 240x160 16bpp direct color (fully opaque).
/// * mode 4: 240x160 8bpp, page-flipped via DISPCNT bit 4, color 0 transparent.
/// * mode 5: 160x128 16bpp page-flipped, centered; outside the 160x128 area
///   the layer is transparent (backdrop shows).
pub fn render_bitmap_bg_row(mem: &Mem, mode: u16, page: bool, y: usize, row: &mut Row) {
    let page_base = if page { 0xA000 } else { 0 };
    match mode {
        3 => {
            for x in 0..SCREEN_W {
                row[x] = Some(mem.vram_bg16((y * SCREEN_W + x) * 2) & 0x7FFF);
            }
        }
        4 => {
            for x in 0..SCREEN_W {
                let idx = mem.vram_bg(page_base + y * SCREEN_W + x) as usize;
                if idx != 0 {
                    row[x] = Some(mem.pal_bg16(idx * 2));
                }
            }
        }
        5 => {
            if y < 128 {
                for x in 0..160 {
                    row[x] = Some(mem.vram_bg16(page_base + (y * 160 + x) * 2) & 0x7FFF);
                }
            }
        }
        _ => {}
    }
}
