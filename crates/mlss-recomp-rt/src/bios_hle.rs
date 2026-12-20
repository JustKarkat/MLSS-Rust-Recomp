//! High-level emulation of the GBA BIOS calls the recompiled game relies on.
//!
//! The previous `runtime_swi` used an invented SWI table in which CpuSet,
//! CpuFastSet and the decompressors were silent no-ops, so tile, tilemap and
//! OAM data the game expected the BIOS to copy/decompress never reached
//! VRAM. That shows up as missing background bands, garbled sprites and
//! dropped letters on the title screen.
//!
//! This module implements the calls with the real BIOS numbering (GBATEK)
//! on top of the runtime bus.
//!
//! Registers are taken from / returned in `g_cpu.R`.

use crate::g_cpu;
use crate::runtime::{
    bus_read_u16, bus_read_u32, bus_read_u8, bus_write_u16, bus_write_u32, bus_write_u8,
};

pub const BIOS_IF_ADDR: u32 = 0x0300_7FF8;
pub const IRQ_HANDLER_ADDR: u32 = 0x0300_7FFC;

#[inline]
fn reg(i: usize) -> u32 {
    unsafe { g_cpu.R[i] }
}

#[inline]
fn set_reg(i: usize, v: u32) {
    unsafe { g_cpu.R[i] = v }
}

/// Handle a data-processing BIOS call. Returns `true` if `n` was handled.
/// Control-flow calls (SoftReset, Halt, IntrWait, ...) stay in `runtime_swi`.
pub fn swi(n: u32) -> bool {
    // ARM-state SWIs carry the number in the top byte of the 24-bit comment.
    let n = if n > 0xFF && n & 0xFFFF == 0 { n >> 16 } else { n };
    match n {
        0x06 => div(false),
        0x07 => div(true),
        0x08 => sqrt(),
        0x0A => arctan2(),
        0x0B => cpu_set(),
        0x0C => cpu_fast_set(),
        0x0E => bg_affine_set(),
        0x0F => obj_affine_set(),
        0x10 => bit_unpack(),
        0x11 | 0x12 => lz77(),
        0x14 | 0x15 => rl_uncomp(),
        0x16 | 0x17 => diff_unfilter(1),
        0x18 => diff_unfilter(2),
        _ => return false,
    }
    true
}

fn div(arm: bool) {
    let (num, den) = if arm {
        (reg(1) as i32, reg(0) as i32)
    } else {
        (reg(0) as i32, reg(1) as i32)
    };
    if den == 0 {
        // Real BIOS hangs/garbage; keep the registers sane instead.
        set_reg(0, if num < 0 { (-1i32) as u32 } else { 1 });
        set_reg(1, num as u32);
        set_reg(3, 1);
        return;
    }
    let q = num.wrapping_div(den);
    let r = num.wrapping_rem(den);
    set_reg(0, q as u32);
    set_reg(1, r as u32);
    set_reg(3, q.unsigned_abs());
}

fn sqrt() {
    let v = reg(0);
    let mut r = (v as f64).sqrt() as u32;
    while (r as u64) * (r as u64) > v as u64 {
        r -= 1;
    }
    while ((r + 1) as u64) * ((r + 1) as u64) <= v as u64 {
        r += 1;
    }
    set_reg(0, r);
}

fn arctan2() {
    let x = reg(0) as i16 as f64;
    let y = reg(1) as i16 as f64;
    let mut a = y.atan2(x) / (2.0 * std::f64::consts::PI);
    if a < 0.0 {
        a += 1.0;
    }
    set_reg(0, ((a * 65536.0) as u32) & 0xFFFF);
}

/// SWI 0x0B CpuSet: r0 src, r1 dst, r2 = count | fill<<24 | word<<26.
fn cpu_set() {
    let ctrl = reg(2);
    let count = ctrl & 0x1F_FFFF;
    let fill = ctrl & (1 << 24) != 0;
    let word = ctrl & (1 << 26) != 0;
    let (mut src, mut dst) = (reg(0), reg(1));
    if word {
        src &= !3;
        dst &= !3;
        let fill_val = if fill { bus_read_u32(src) } else { 0 };
        for _ in 0..count {
            let v = if fill { fill_val } else { bus_read_u32(src) };
            bus_write_u32(dst, v);
            if !fill {
                src = src.wrapping_add(4);
            }
            dst = dst.wrapping_add(4);
        }
    } else {
        src &= !1;
        dst &= !1;
        let fill_val = if fill { bus_read_u16(src) } else { 0 };
        for _ in 0..count {
            let v = if fill { fill_val } else { bus_read_u16(src) };
            bus_write_u16(dst, v);
            if !fill {
                src = src.wrapping_add(2);
            }
            dst = dst.wrapping_add(2);
        }
    }
}

/// SWI 0x0C CpuFastSet: word copy/fill, length rounded up to 8 words.
fn cpu_fast_set() {
    let ctrl = reg(2);
    let count = ((ctrl & 0x1F_FFFF) + 7) & !7;
    let fill = ctrl & (1 << 24) != 0;
    let (mut src, mut dst) = (reg(0) & !3, reg(1) & !3);
    let fill_val = if fill { bus_read_u32(src) } else { 0 };
    for _ in 0..count {
        let v = if fill { fill_val } else { bus_read_u32(src) };
        bus_write_u32(dst, v);
        if !fill {
            src = src.wrapping_add(4);
        }
        dst = dst.wrapping_add(4);
    }
}

/// SWI 0x11/0x12 LZ77UnComp (Wram / Vram). Output goes through the bus byte
/// by byte; back-references read the destination back through the bus.
fn lz77() {
    let mut src = reg(0);
    let mut dst = reg(1);
    let header = bus_read_u32(src);
    src = src.wrapping_add(4);
    if header & 0xF0 != 0x10 {
        return;
    }
    let len = (header >> 8) as usize;
    let start = dst;
    let mut out = 0usize;
    while out < len {
        let flags = bus_read_u8(src);
        src = src.wrapping_add(1);
        for bit in 0..8 {
            if out >= len {
                break;
            }
            if flags & (0x80 >> bit) != 0 {
                let b0 = bus_read_u8(src) as u32;
                let b1 = bus_read_u8(src.wrapping_add(1)) as u32;
                src = src.wrapping_add(2);
                let n = (b0 >> 4) as usize + 3;
                let disp = (((b0 & 0xF) << 8) | b1) + 1;
                for _ in 0..n {
                    if out >= len {
                        break;
                    }
                    let v = bus_read_u8(dst.wrapping_sub(disp));
                    bus_write_u8(dst, v);
                    dst = dst.wrapping_add(1);
                    out += 1;
                }
            } else {
                let v = bus_read_u8(src);
                src = src.wrapping_add(1);
                bus_write_u8(dst, v);
                dst = dst.wrapping_add(1);
                out += 1;
            }
        }
    }
    let _ = start;
}

/// SWI 0x14/0x15 RLUnComp.
fn rl_uncomp() {
    let mut src = reg(0);
    let mut dst = reg(1);
    let header = bus_read_u32(src);
    src = src.wrapping_add(4);
    if header & 0xF0 != 0x30 {
        return;
    }
    let len = (header >> 8) as usize;
    let mut out = 0usize;
    while out < len {
        let flag = bus_read_u8(src);
        src = src.wrapping_add(1);
        if flag & 0x80 != 0 {
            let n = (flag & 0x7F) as usize + 3;
            let v = bus_read_u8(src);
            src = src.wrapping_add(1);
            for _ in 0..n {
                if out >= len {
                    break;
                }
                bus_write_u8(dst, v);
                dst = dst.wrapping_add(1);
                out += 1;
            }
        } else {
            let n = (flag & 0x7F) as usize + 1;
            for _ in 0..n {
                if out >= len {
                    break;
                }
                let v = bus_read_u8(src);
                src = src.wrapping_add(1);
                bus_write_u8(dst, v);
                dst = dst.wrapping_add(1);
                out += 1;
            }
        }
    }
}

/// SWI 0x16/0x17/0x18 Diff unfilter (8-bit or 16-bit deltas).
fn diff_unfilter(unit: u32) {
    let mut src = reg(0);
    let mut dst = reg(1);
    let header = bus_read_u32(src);
    src = src.wrapping_add(4);
    if header & 0xF0 != 0x80 {
        return;
    }
    let len = (header >> 8) as usize;
    let mut acc: u32 = 0;
    let mut out = 0usize;
    while out < len {
        if unit == 1 {
            acc = acc.wrapping_add(bus_read_u8(src) as u32) & 0xFF;
            bus_write_u8(dst, acc as u8);
        } else {
            acc = acc.wrapping_add(bus_read_u16(src) as u32) & 0xFFFF;
            bus_write_u16(dst, acc as u16);
        }
        src = src.wrapping_add(unit);
        dst = dst.wrapping_add(unit);
        out += unit as usize;
    }
}

/// SWI 0x10 BitUnPack: r0 src, r1 dst, r2 -> {u16 len, u8 src_w, u8 dst_w, u32 offset|zero<<31}.
fn bit_unpack() {
    let mut src = reg(0);
    let mut dst = reg(1);
    let p = reg(2);
    let src_len = bus_read_u16(p) as u32;
    let src_w = bus_read_u8(p + 2) as u32;
    let dst_w = bus_read_u8(p + 3) as u32;
    let off_word = bus_read_u32(p + 4);
    let offset = off_word & 0x7FFF_FFFF;
    let zero_flag = off_word & 0x8000_0000 != 0;
    if !matches!(src_w, 1 | 2 | 4 | 8) || !matches!(dst_w, 1 | 2 | 4 | 8 | 16 | 32) {
        return;
    }
    let mut out_word: u32 = 0;
    let mut out_bits = 0u32;
    for _ in 0..src_len {
        let byte = bus_read_u8(src) as u32;
        src = src.wrapping_add(1);
        let mut b = 0;
        while b < 8 {
            let mut v = (byte >> b) & ((1u32 << src_w) - 1);
            if v != 0 || zero_flag {
                v = v.wrapping_add(offset);
            }
            out_word |= (v & (((1u64 << dst_w) - 1) as u32)) << out_bits;
            out_bits += dst_w;
            if out_bits >= 32 {
                bus_write_u32(dst, out_word);
                dst = dst.wrapping_add(4);
                out_word = 0;
                out_bits = 0;
            }
            b += src_w;
        }
    }
}

fn sin_cos(theta: u16) -> (f64, f64) {
    // Angle lives in the upper 8 bits of the 16-bit field (256 steps/turn).
    let a = (theta >> 8) as f64 * (2.0 * std::f64::consts::PI / 256.0);
    a.sin_cos()
}

/// SWI 0x0F ObjAffineSet: r0 src (8-byte entries), r1 dst, r2 count, r3 stride.
fn obj_affine_set() {
    let (mut src, mut dst) = (reg(0), reg(1));
    let (count, stride) = (reg(2), reg(3));
    for _ in 0..count {
        let sx = bus_read_u16(src) as i16 as f64 / 256.0;
        let sy = bus_read_u16(src + 2) as i16 as f64 / 256.0;
        let (s, c) = sin_cos(bus_read_u16(src + 4));
        let pa = (sx * c * 256.0) as i16;
        let pb = (-sx * s * 256.0) as i16;
        let pc = (sy * s * 256.0) as i16;
        let pd = (sy * c * 256.0) as i16;
        bus_write_u16(dst, pa as u16);
        bus_write_u16(dst.wrapping_add(stride), pb as u16);
        bus_write_u16(dst.wrapping_add(stride * 2), pc as u16);
        bus_write_u16(dst.wrapping_add(stride * 3), pd as u16);
        src = src.wrapping_add(8);
        dst = dst.wrapping_add(stride * 4);
    }
}

/// SWI 0x0E BgAffineSet: r0 src (20-byte entries), r1 dst (16-byte entries), r2 count.
fn bg_affine_set() {
    let (mut src, mut dst) = (reg(0), reg(1));
    for _ in 0..reg(2) {
        let cx = bus_read_u32(src) as i32 as i64;
        let cy = bus_read_u32(src + 4) as i32 as i64;
        let dx = bus_read_u16(src + 8) as i16 as i64;
        let dy = bus_read_u16(src + 10) as i16 as i64;
        let sx = bus_read_u16(src + 12) as i16 as f64 / 256.0;
        let sy = bus_read_u16(src + 14) as i16 as f64 / 256.0;
        let (s, c) = sin_cos(bus_read_u16(src + 16));
        let pa = (sx * c * 256.0) as i16;
        let pb = (-sx * s * 256.0) as i16;
        let pc = (sy * s * 256.0) as i16;
        let pd = (sy * c * 256.0) as i16;
        let x = cx - (pa as i64 * dx + pb as i64 * dy);
        let y = cy - (pc as i64 * dx + pd as i64 * dy);
        bus_write_u16(dst, pa as u16);
        bus_write_u16(dst + 2, pb as u16);
        bus_write_u16(dst + 4, pc as u16);
        bus_write_u16(dst + 6, pd as u16);
        bus_write_u32(dst + 8, x as u32);
        bus_write_u32(dst + 12, y as u32);
        src = src.wrapping_add(20);
        dst = dst.wrapping_add(16);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::runtime_set_gba_hardware;
    use mlss_gba::Gba;
    use std::sync::Mutex;

    static LOCK: Mutex<()> = Mutex::new(());
    const EW: u32 = 0x0200_0000;

    fn with_gba(f: impl FnOnce()) {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut gba = Box::new(Gba::new(vec![0u8; 0x100]));
        runtime_set_gba_hardware(&mut *gba as *mut Gba);
        f();
    }

    fn regs(r0: u32, r1: u32, r2: u32, r3: u32) {
        unsafe {
            g_cpu.R[0] = r0;
            g_cpu.R[1] = r1;
            g_cpu.R[2] = r2;
            g_cpu.R[3] = r3;
        }
    }

    #[test]
    fn cpu_set_copy_and_fill() {
        with_gba(|| {
            for i in 0..4u32 {
                bus_write_u32(EW + i * 4, 0x1111_1111 * (i + 1));
            }
            regs(EW, EW + 0x100, 4 | (1 << 26), 0);
            assert!(swi(0x0B));
            assert_eq!(bus_read_u32(EW + 0x10C), 0x4444_4444);
            // halfword fill
            bus_write_u16(EW + 0x200, 0xBEEF);
            regs(EW + 0x200, EW + 0x300, 3 | (1 << 24), 0);
            assert!(swi(0x0B));
            assert_eq!(bus_read_u16(EW + 0x304), 0xBEEF);
            assert_eq!(bus_read_u16(EW + 0x306), 0);
        });
    }

    #[test]
    fn cpu_fast_set_rounds_up_to_8_words() {
        with_gba(|| {
            bus_write_u32(EW, 0xCAFE_F00D);
            regs(EW, EW + 0x40, 1 | (1 << 24), 0);
            assert!(swi(0x0C));
            assert_eq!(bus_read_u32(EW + 0x40 + 28), 0xCAFE_F00D);
            assert_eq!(bus_read_u32(EW + 0x40 + 32), 0);
        });
    }

    #[test]
    fn lz77_literal_and_backref() {
        with_gba(|| {
            // Header: type 0x10, 7 output bytes. Flags 0b0100_0000: block 0 is the
            // literal 'A', block 1 is a back-reference (length 6, distance 1).
            let data = [0x10, 7, 0, 0, 0b0100_0000, b'A', 0x30, 0x00];
            for (i, b) in data.iter().enumerate() {
                bus_write_u8(EW + i as u32, *b);
            }
            regs(EW, EW + 0x100, 0, 0);
            assert!(swi(0x12));
            for i in 0..7 {
                assert_eq!(bus_read_u8(EW + 0x100 + i), b'A', "byte {i}");
            }
            assert_eq!(bus_read_u8(EW + 0x107), 0);
        });
    }

    #[test]
    fn rl_uncomp_runs_and_literals() {
        with_gba(|| {
            // len 5: run of 3x 0x7F (flag 0x80), literal run of 2 (flag 0x01).
            let data = [0x30, 5, 0, 0, 0x80, 0x7F, 0x01, 1, 2];
            for (i, b) in data.iter().enumerate() {
                bus_write_u8(EW + i as u32, *b);
            }
            regs(EW, EW + 0x100, 0, 0);
            assert!(swi(0x14));
            let got: Vec<u8> = (0..5).map(|i| bus_read_u8(EW + 0x100 + i)).collect();
            assert_eq!(got, vec![0x7F, 0x7F, 0x7F, 1, 2]);
        });
    }

    #[test]
    fn div_sets_quotient_remainder_abs() {
        with_gba(|| {
            regs((-7i32) as u32, 2, 0, 0);
            assert!(swi(0x06));
            unsafe {
                assert_eq!(g_cpu.R[0] as i32, -3);
                assert_eq!(g_cpu.R[1] as i32, -1);
                assert_eq!(g_cpu.R[3], 3);
            }
        });
    }

    #[test]
    fn control_swis_are_not_claimed() {
        with_gba(|| {
            for n in [0x00, 0x01, 0x02, 0x03, 0x04, 0x05] {
                assert!(!swi(n));
            }
        });
    }
}
