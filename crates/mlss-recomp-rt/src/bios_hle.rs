//! GBA BIOS high-level emulation (HLE) for the SWI numbers games actually use.
//!
//! Generic over [`Mem`] so every routine is unit-testable without a GBA, ROM
//! or BIOS image. SWI numbers follow GBATEK:
//!
//! | n    | name                   | n    | name                    |
//! |------|------------------------|------|-------------------------|
//! | 0x00 | SoftReset              | 0x0E | BgAffineSet             |
//! | 0x01 | RegisterRamReset       | 0x0F | ObjAffineSet            |
//! | 0x02 | Halt                   | 0x10 | BitUnPack               |
//! | 0x03 | Stop/Sleep             | 0x11 | LZ77UnCompWram          |
//! | 0x04 | IntrWait               | 0x12 | LZ77UnCompVram          |
//! | 0x05 | VBlankIntrWait         | 0x13 | HuffUnComp              |
//! | 0x06 | Div                    | 0x14 | RLUnCompWram            |
//! | 0x07 | DivArm                 | 0x15 | RLUnCompVram            |
//! | 0x08 | Sqrt                   | 0x16 | Diff8bitUnFilterWram    |
//! | 0x09 | ArcTan                 | 0x17 | Diff8bitUnFilterVram    |
//! | 0x0A | ArcTan2                | 0x18 | Diff16bitUnFilter       |
//! | 0x0B | CpuSet                 | 0x19 | SoundBiasChange         |
//! | 0x0C | CpuFastSet             | 0x0D | GetBiosChecksum         |
//!
//! Accuracy notes (so the next person knows what to distrust):
//! * Div/Sqrt/ArcTan/ArcTan2/CpuSet/CpuFastSet/LZ77/RL/Diff/BitUnPack follow
//!   the documented algorithms exactly.
//! * BgAffineSet/ObjAffineSet use a computed 1.14 sine table; the real BIOS
//!   table may differ by 1 LSB in places. ObjAffineSet assumes an 8-byte
//!   source stride (6 bytes of data + padding): VERIFY against a game that
//!   uses it before trusting it.
//! * Sound-driver SWIs (0x1A-0x1F) and MultiBoot (0x25) are NOT implemented
//!   and return [`Hle::Unimplemented`].

use crate::interp::Mem;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hle {
    /// Fully serviced; registers/memory already updated.
    Done,
    /// Halt (SWI 2) / Stop (SWI 3): wait for the next interrupt.
    Halt,
    /// IntrWait / VBlankIntrWait: `discard_old` clears matching BIOS flags first.
    IntrWait { discard_old: bool, mask: u16 },
    /// SoftReset: caller must perform the reset and jump to `entry`.
    SoftReset { entry: u32 },
    /// Not implemented here.
    Unimplemented,
}

pub const BIOS_IF_ADDR: u32 = 0x0300_7FF8;
pub const IRQ_HANDLER_ADDR: u32 = 0x0300_7FFC;
pub const RESET_FLAG_ADDR: u32 = 0x0300_7FFA;

/// Run SWI `n` against `r` (R0-R15 view) and `m`.
pub fn swi<M: Mem>(n: u32, r: &mut [u32; 16], m: &mut M) -> Hle {
    match n {
        0x00 => {
            let entry = if m.read8(RESET_FLAG_ADDR) != 0 { 0x0200_0000 } else { 0x0800_0000 };
            Hle::SoftReset { entry }
        }
        0x01 => { register_ram_reset(r[0], m); Hle::Done }
        0x02 | 0x03 => Hle::Halt,
        0x04 => Hle::IntrWait { discard_old: r[0] != 0, mask: r[1] as u16 },
        0x05 => Hle::IntrWait { discard_old: true, mask: 1 },
        0x06 => { div(r, false); Hle::Done }
        0x07 => { div(r, true); Hle::Done }
        0x08 => { r[0] = isqrt(r[0]); Hle::Done }
        0x09 => { r[0] = arctan(r[0] as i32) as u32; Hle::Done }
        0x0A => { r[0] = (arctan2(r[0] as i32, r[1] as i32) & 0xFFFF) as u32; Hle::Done }
        0x0B => { cpu_set(r[0], r[1], r[2], m); Hle::Done }
        0x0C => { cpu_fast_set(r[0], r[1], r[2], m); Hle::Done }
        0x0D => { r[0] = 0xBAAE_187F; Hle::Done }
        0x0E => { bg_affine_set(r[0], r[1], r[2], m); Hle::Done }
        0x0F => { obj_affine_set(r[0], r[1], r[2], r[3], m); Hle::Done }
        0x10 => { bit_unpack(r[0], r[1], r[2], m); Hle::Done }
        0x11 => { lz77(r[0], r[1], false, m); Hle::Done }
        0x12 => { lz77(r[0], r[1], true, m); Hle::Done }
        0x13 => { huff(r[0], r[1], m); Hle::Done }
        0x14 => { rl(r[0], r[1], false, m); Hle::Done }
        0x15 => { rl(r[0], r[1], true, m); Hle::Done }
        0x16 | 0x17 => { diff_unfilter(r[0], r[1], false, n == 0x17, m); Hle::Done }
        0x18 => { diff_unfilter(r[0], r[1], true, true, m); Hle::Done }
        0x19 => Hle::Done, // SoundBiasChange: no audio effect modelled
        _ => Hle::Unimplemented,
    }
}

// ---------------------------------------------------------------- math ----

fn div(r: &mut [u32; 16], arm: bool) {
    let (num, den) = if arm { (r[1] as i32, r[0] as i32) } else { (r[0] as i32, r[1] as i32) };
    let (q, rem) = if den == 0 {
        // Real BIOS loops forever; return something deterministic instead.
        (if num < 0 { -1 } else { 1 }, num)
    } else {
        (num.wrapping_div(den), num.wrapping_rem(den))
    };
    r[0] = q as u32;
    r[1] = rem as u32;
    r[3] = (q as i32).unsigned_abs();
}

fn isqrt(v: u32) -> u32 {
    let mut lo = 0u64;
    let mut hi = 0x1_0000u64;
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if mid * mid <= v as u64 { lo = mid } else { hi = mid }
    }
    lo as u32
}

pub fn arctan(x: i32) -> i32 {
    let i = -((x.wrapping_mul(x)) >> 14);
    let mut a = ((0xA9 * i) >> 14) + 0x390;
    for k in [0x91C, 0xFB6, 0x16AA, 0x2081, 0x3651, 0xA2F9] {
        a = ((i * a) >> 14) + k;
    }
    (x * a) >> 16
}

pub fn arctan2(x: i32, y: i32) -> i32 {
    if y == 0 {
        return if x >= 0 { 0 } else { 0x8000 };
    }
    if x == 0 {
        return if y >= 0 { 0x4000 } else { 0xC000 };
    }
    if y >= 0 {
        if x >= 0 {
            if x >= y { return arctan((y << 14) / x); }
        } else if -x >= y {
            return arctan((y << 14) / x) + 0x8000;
        }
        0x4000 - arctan((x << 14) / y)
    } else {
        if x <= 0 {
            if -x > -y { return arctan((y << 14) / x) + 0x8000; }
        } else if x >= -y {
            return arctan((y << 14) / x) + 0x10000;
        }
        0xC000 - arctan((x << 14) / y)
    }
}

/// (sin, cos) of a BIOS angle (0..=255 = full turn) in 1.14 fixed point.
fn sincos(theta: u32) -> (i32, i32) {
    let a = (theta & 0xFF) as f64 * std::f64::consts::TAU / 256.0;
    ((a.sin() * 16384.0).round() as i32, (a.cos() * 16384.0).round() as i32)
}

// ------------------------------------------------------------ memory ops ----

fn cpu_set<M: Mem>(src: u32, dst: u32, ctl: u32, m: &mut M) {
    let count = ctl & 0x1F_FFFF;
    let fill = ctl & (1 << 24) != 0;
    let word = ctl & (1 << 26) != 0;
    let step = if word { 4 } else { 2 };
    let (mut s, mut d) = if word { (src & !3, dst & !3) } else { (src & !1, dst & !1) };
    let fill_val = if fill {
        if word { m.read32(s) } else { m.read16(s) as u32 }
    } else { 0 };
    for _ in 0..count {
        let v = if fill { fill_val } else if word { m.read32(s) } else { m.read16(s) as u32 };
        if word { m.write32(d, v) } else { m.write16(d, v as u16) }
        if !fill { s = s.wrapping_add(step); }
        d = d.wrapping_add(step);
    }
}

fn cpu_fast_set<M: Mem>(src: u32, dst: u32, ctl: u32, m: &mut M) {
    let count = ((ctl & 0x1F_FFFF) + 7) & !7;
    let fill = ctl & (1 << 24) != 0;
    let (mut s, mut d) = (src & !3, dst & !3);
    let fill_val = if fill { m.read32(s) } else { 0 };
    for _ in 0..count {
        let v = if fill { fill_val } else { let v = m.read32(s); s = s.wrapping_add(4); v };
        m.write32(d, v);
        d = d.wrapping_add(4);
    }
}

fn register_ram_reset<M: Mem>(flags: u32, m: &mut M) {
    let clear = |m: &mut M, base: u32, len: u32| {
        let mut a = base;
        while a < base + len { m.write32(a, 0); a += 4; }
    };
    if flags & 0x01 != 0 { clear(m, 0x0200_0000, 0x4_0000); }
    if flags & 0x02 != 0 { clear(m, 0x0300_0000, 0x7E00); } // top 0x200 bytes preserved
    if flags & 0x04 != 0 { clear(m, 0x0500_0000, 0x400); }
    if flags & 0x08 != 0 { clear(m, 0x0600_0000, 0x1_8000); }
    if flags & 0x10 != 0 { clear(m, 0x0700_0000, 0x400); }
    if flags & 0x80 != 0 {
        // Display, DMA, timers, interrupt control: zero them, then forced blank.
        for base in [0x0400_0000u32, 0x0400_00B0, 0x0400_0100, 0x0400_0200] {
            let len = match base { 0x0400_0000 => 0x60, 0x0400_00B0 => 0x30, 0x0400_0100 => 0x10, _ => 0x10 };
            clear(m, base, len);
        }
        m.write16(0x0400_0000, 0x0080);
    }
    if flags & 0x20 != 0 { clear(m, 0x0400_0120, 0x10); clear(m, 0x0400_0134, 0x28); }
    if flags & 0x40 != 0 { clear(m, 0x0400_0060, 0x48); m.write16(0x0400_0088, 0x200); }
}

// ----------------------------------------------------------- decompressors --

fn out_write<M: Mem>(m: &mut M, dst: u32, buf: &[u8], vram: bool) {
    if vram {
        for (i, c) in buf.chunks(2).enumerate() {
            let hw = c[0] as u16 | (*c.get(1).unwrap_or(&0) as u16) << 8;
            m.write16((dst & !1).wrapping_add(2 * i as u32), hw);
        }
    } else {
        for (i, b) in buf.iter().enumerate() {
            m.write8(dst.wrapping_add(i as u32), *b);
        }
    }
}

fn lz77<M: Mem>(src: u32, dst: u32, vram: bool, m: &mut M) {
    let hdr = m.read32(src);
    let size = (hdr >> 8) as usize;
    let mut s = src + 4;
    let mut out: Vec<u8> = Vec::with_capacity(size);
    while out.len() < size {
        let flags = m.read8(s); s += 1;
        for bit in 0..8 {
            if out.len() >= size { break; }
            if flags & (0x80 >> bit) == 0 {
                out.push(m.read8(s)); s += 1;
            } else {
                let b0 = m.read8(s) as usize;
                let b1 = m.read8(s + 1) as usize;
                s += 2;
                let len = (b0 >> 4) + 3;
                let disp = (((b0 & 0xF) << 8) | b1) + 1;
                for _ in 0..len {
                    if out.len() >= size { break; }
                    let v = if disp <= out.len() { out[out.len() - disp] } else { 0 };
                    out.push(v);
                }
            }
        }
    }
    out_write(m, dst, &out, vram);
}

fn rl<M: Mem>(src: u32, dst: u32, vram: bool, m: &mut M) {
    let hdr = m.read32(src);
    let size = (hdr >> 8) as usize;
    let mut s = src + 4;
    let mut out: Vec<u8> = Vec::with_capacity(size);
    while out.len() < size {
        let f = m.read8(s); s += 1;
        if f & 0x80 != 0 {
            let len = (f & 0x7F) as usize + 3;
            let v = m.read8(s); s += 1;
            for _ in 0..len { if out.len() < size { out.push(v); } }
        } else {
            let len = (f & 0x7F) as usize + 1;
            for _ in 0..len { let v = m.read8(s); s += 1; if out.len() < size { out.push(v); } }
        }
    }
    out_write(m, dst, &out, vram);
}

fn diff_unfilter<M: Mem>(src: u32, dst: u32, wide: bool, vram: bool, m: &mut M) {
    let hdr = m.read32(src);
    let size = (hdr >> 8) as usize;
    let mut out: Vec<u8> = Vec::with_capacity(size);
    if wide {
        let mut acc = 0u16;
        for i in 0..size / 2 {
            acc = acc.wrapping_add(m.read16(src + 4 + 2 * i as u32));
            out.extend_from_slice(&acc.to_le_bytes());
        }
    } else {
        let mut acc = 0u8;
        for i in 0..size {
            acc = acc.wrapping_add(m.read8(src + 4 + i as u32));
            out.push(acc);
        }
    }
    out_write(m, dst, &out, vram);
}

fn huff<M: Mem>(src: u32, dst: u32, m: &mut M) {
    let hdr = m.read32(src);
    let bits = hdr & 0xF; // 4 or 8
    let size = (hdr >> 8) as usize;
    let tree = src + 4;
    let tree_len = (m.read8(tree) as u32 + 1) * 2;
    let root = tree + 1;
    let mut s = tree + tree_len; // bitstream (32-bit words, MSB first)
    let mut out: Vec<u8> = Vec::with_capacity(size);
    let (mut word, mut left) = (0u32, 0u32);
    let mut node = root;
    let mut nib: Option<u8> = None;
    while out.len() < size {
        if left == 0 { word = m.read32(s); s += 4; left = 32; }
        let bit = (word >> 31) & 1;
        word <<= 1; left -= 1;
        let nb = m.read8(node);
        let next = (node & !1).wrapping_add(((nb & 0x3F) as u32) * 2 + 2 + bit);
        let is_data = nb & (0x80 >> bit) != 0;
        if is_data {
            let v = m.read8(next);
            if bits == 8 { out.push(v); }
            else if let Some(lo) = nib.take() { out.push(lo | (v << 4)); }
            else { nib = Some(v & 0xF); }
            node = root;
        } else {
            node = next;
        }
    }
    // Huffman output is always written as 32-bit words.
    for (i, c) in out.chunks(4).enumerate() {
        let mut w = 0u32;
        for (j, b) in c.iter().enumerate() { w |= (*b as u32) << (8 * j); }
        m.write32((dst & !3).wrapping_add(4 * i as u32), w);
    }
}

fn bit_unpack<M: Mem>(src: u32, dst: u32, info: u32, m: &mut M) {
    let len = m.read16(info) as u32;
    let sw = m.read8(info + 2) as u32;
    let dw = m.read8(info + 3) as u32;
    let off = m.read32(info + 4);
    let zero_flag = off & 0x8000_0000 != 0;
    let off = off & 0x7FFF_FFFF;
    let (mut out, mut ob, mut dst) = (0u32, 0u32, dst & !3);
    for i in 0..len {
        let b = m.read8(src + i) as u32;
        let mut sb = 0;
        while sb < 8 {
            let mut v = (b >> sb) & ((1 << sw) - 1);
            if v != 0 || zero_flag { v = v.wrapping_add(off); }
            out |= (v & ((1u64 << dw) - 1) as u32) << ob;
            ob += dw;
            if ob >= 32 { m.write32(dst, out); dst += 4; out = 0; ob = 0; }
            sb += sw;
        }
    }
}

fn bg_affine_set<M: Mem>(src: u32, dst: u32, count: u32, m: &mut M) {
    let (mut s, mut d) = (src, dst);
    for _ in 0..count {
        let ox = m.read32(s) as i32;
        let oy = m.read32(s + 4) as i32;
        let cx = m.read16(s + 8) as i16 as i32;
        let cy = m.read16(s + 10) as i16 as i32;
        let sx = m.read16(s + 12) as i16 as i32;
        let sy = m.read16(s + 14) as i16 as i32;
        let (sin, cos) = sincos(m.read16(s + 16) as u32 >> 8);
        let pa = (cos * sx) >> 14;
        let pb = -((sin * sx) >> 14);
        let pc = (sin * sy) >> 14;
        let pd = (cos * sy) >> 14;
        let sx0 = ox.wrapping_sub(pa * cx + pb * cy);
        let sy0 = oy.wrapping_sub(pc * cx + pd * cy);
        m.write16(d, pa as u16);
        m.write16(d + 2, pb as u16);
        m.write16(d + 4, pc as u16);
        m.write16(d + 6, pd as u16);
        m.write32(d + 8, sx0 as u32);
        m.write32(d + 12, sy0 as u32);
        s += 20;
        d += 16;
    }
}

fn obj_affine_set<M: Mem>(src: u32, dst: u32, count: u32, stride: u32, m: &mut M) {
    let (mut s, mut d) = (src, dst);
    for _ in 0..count {
        let sx = m.read16(s) as i16 as i32;
        let sy = m.read16(s + 2) as i16 as i32;
        let (sin, cos) = sincos(m.read16(s + 4) as u32 >> 8);
        m.write16(d, ((sx * cos) >> 14) as u16);
        m.write16(d + stride, (-((sx * sin) >> 14)) as u16);
        m.write16(d + 2 * stride, ((sy * sin) >> 14) as u16);
        m.write16(d + 3 * stride, ((sy * cos) >> 14) as u16);
        s += 8;
        d += 4 * stride;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct TM(HashMap<u32, u8>);
    impl Mem for TM {
        fn read8(&mut self, a: u32) -> u8 { *self.0.get(&a).unwrap_or(&0) }
        fn read16(&mut self, a: u32) -> u16 { self.read8(a) as u16 | (self.read8(a + 1) as u16) << 8 }
        fn read32(&mut self, a: u32) -> u32 { self.read16(a) as u32 | (self.read16(a + 2) as u32) << 16 }
        fn write8(&mut self, a: u32, v: u8) { self.0.insert(a, v); }
        fn write16(&mut self, a: u32, v: u16) { self.write8(a, v as u8); self.write8(a + 1, (v >> 8) as u8); }
        fn write32(&mut self, a: u32, v: u32) { self.write16(a, v as u16); self.write16(a + 2, (v >> 16) as u16); }
    }
    fn put(m: &mut TM, a: u32, b: &[u8]) { for (i, x) in b.iter().enumerate() { m.write8(a + i as u32, *x); } }

    #[test]
    fn div_and_divarm() {
        let mut r = [0u32; 16];
        r[0] = (-7i32) as u32; r[1] = 2;
        swi(6, &mut r, &mut TM::default());
        assert_eq!((r[0] as i32, r[1] as i32, r[3]), (-3, -1, 3));
        r[0] = 2; r[1] = (-7i32) as u32;
        swi(7, &mut r, &mut TM::default());
        assert_eq!((r[0] as i32, r[1] as i32), (-3, -1));
    }

    #[test]
    fn sqrt_values() {
        for (i, o) in [(0, 0), (1, 1), (15, 3), (16, 4), (0xFFFF_FFFF, 65535)] {
            let mut r = [0u32; 16]; r[0] = i;
            swi(8, &mut r, &mut TM::default());
            assert_eq!(r[0], o);
        }
    }

    #[test]
    fn arctan2_quadrants() {
        assert_eq!(arctan2(1, 0), 0);
        assert_eq!(arctan2(0, 1), 0x4000);
        assert_eq!(arctan2(-1, 0), 0x8000);
        assert_eq!(arctan2(0, -1), 0xC000);
        assert!((arctan2(1, 1) - 0x2000).abs() <= 2);
    }

    #[test]
    fn cpuset_copy_and_fill() {
        let mut m = TM::default();
        put(&mut m, 0x0200_0000, &[1, 2, 3, 4, 5, 6, 7, 8]);
        let mut r = [0u32; 16];
        r[0] = 0x0200_0000; r[1] = 0x0200_0100; r[2] = 2 | (1 << 26); // 2 words copy
        swi(0x0B, &mut r, &mut m);
        assert_eq!(m.read32(0x0200_0104), 0x0807_0605);
        r[0] = 0x0200_0000; r[1] = 0x0200_0200; r[2] = 3 | (1 << 24); // 3 halfwords fill
        swi(0x0B, &mut r, &mut m);
        assert_eq!((m.read16(0x0200_0200), m.read16(0x0200_0204)), (0x0201, 0x0201));
    }

    #[test]
    fn lz77_roundtrip_small() {
        let mut m = TM::default();
        // header: type 0x10, size 8; flags 0b0100_0000 -> lit,lit? build: "ABAB..." via ref
        // literals 'A','B' then ref len 6 disp 2  => ABABABAB
        put(&mut m, 0x0200_0000, &[0x10, 8, 0, 0, 0b0010_0000, b'A', b'B', 0x30 | 0, 0x01]);
        // flags: bit7=0 lit(A), bit6=0 lit(B), bit5=1 ref: b0=0x30 (len 3+3=6, disp hi=0) b1=0x01 (disp 2)
        let mut r = [0u32; 16]; r[0] = 0x0200_0000; r[1] = 0x0200_0100;
        swi(0x11, &mut r, &mut m);
        let got: Vec<u8> = (0..8).map(|i| m.read8(0x0200_0100 + i)).collect();
        assert_eq!(&got, b"ABABABAB");
    }

    #[test]
    fn rl_and_diff() {
        let mut m = TM::default();
        put(&mut m, 0x0200_0000, &[0x30, 6, 0, 0, 0x80 | 3, 7, 0x00, 9]); // 6x7 then 1 literal 9 (size 6 -> clipped)
        let mut r = [0u32; 16]; r[0] = 0x0200_0000; r[1] = 0x0200_0100;
        swi(0x14, &mut r, &mut m);
        assert_eq!((0..6).map(|i| m.read8(0x0200_0100 + i)).collect::<Vec<_>>(), vec![7; 6]);
        put(&mut m, 0x0200_0200, &[0x80, 4, 0, 0, 1, 1, 1, 1]);
        r[0] = 0x0200_0200; r[1] = 0x0200_0300;
        swi(0x16, &mut r, &mut m);
        assert_eq!((0..4).map(|i| m.read8(0x0200_0300 + i)).collect::<Vec<_>>(), vec![1, 2, 3, 4]);
    }

    #[test]
    fn unknown_swi_is_flagged() {
        assert_eq!(swi(0x1F, &mut [0; 16], &mut TM::default()), Hle::Unimplemented);
    }
}
