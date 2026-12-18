//! BGR555 color decoding and BLDCNT color-effect math.
//!
//! All arithmetic works in the 5-bit-per-channel domain, clamping at 31 the
//! way the hardware saturators do, so the result can be expanded exactly once
//! at output time.

/// Expand a BGR555 color (bit 15 ignored) to RGBA8888 with the standard
/// 3-to-8-bit expansion `(c5 << 3) | (c5 >> 2)` and a fully opaque alpha.
#[inline]
pub fn expand(c: u16) -> [u8; 4] {
    let c = (c & 0x7FFF) as u32;
    [
        exp5(c & 0x1F),
        exp5((c >> 5) & 0x1F),
        exp5((c >> 10) & 0x1F),
        255,
    ]
}

#[inline]
fn exp5(c: u32) -> u8 {
    ((c << 3) | (c >> 2)) as u8
}

#[inline]
fn ch(c: u16, shift: u32) -> u32 {
    ((c >> shift) & 0x1F) as u32
}

/// Alpha blend: `out = min(31, (c1*EVA + c2*EVB) / 16)` per channel.
pub fn blend(c1: u16, c2: u16, eva: u32, evb: u32) -> u16 {
    let mut out = 0u16;
    for s in [0u32, 5, 10] {
        let v = (ch(c1, s) * eva + ch(c2, s) * evb) / 16;
        out |= (v.min(31) as u16) << s;
    }
    out
}

/// Brightness increase: `out = c + (31 - c) * EVY / 16` per channel.
pub fn brighten(c: u16, evy: u32) -> u16 {
    let mut out = 0u16;
    for s in [0u32, 5, 10] {
        let v = ch(c, s);
        let v = v + (31 - v) * evy / 16;
        out |= (v.min(31) as u16) << s;
    }
    out
}

/// Brightness decrease: `out = c - c * EVY / 16` per channel.
pub fn darken(c: u16, evy: u32) -> u16 {
    let mut out = 0u16;
    for s in [0u32, 5, 10] {
        let v = ch(c, s);
        // EVY is a raw 5-bit register value; saturate like the hardware.
        let v = v.saturating_sub(v * evy / 16);
        out |= (v.min(31) as u16) << s;
    }
    out
}
