//! HLE BIOS: the SWI calls the game makes, implemented natively instead of
//! running BIOS ROM bytes (which a ROM dump doesn't contain — the BIOS is
//! console firmware).
//!
//! `dispatch` returns `Done` when the call completed (the CPU continues after
//! the SWI), or `Waiting` when the call must suspend (IntrWait family): the
//! dispatcher leaves `pc` on the SWI and re-enters it until the wait
//! resolves. Unknown SWIs are logged and treated as no-ops so the game keeps
//! running while we implement them.

use crate::Gba;
use mlss_core::bus::Bus;
use mlss_arm::Size;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HleResult {
    Done,
    Waiting,
}

pub struct Bios {
    /// IntrWait family: mask of IF bits being waited on.
    pub waiting_mask: Option<u16>,
    /// VBlankIntrWait's "clear then wait" phase.
    pub waiting_clear: bool,
    /// Unknown SWIs already reported (once each).
    pub unknown: std::collections::BTreeSet<u32>,
    /// SWI numbers seen at least once (diagnostic).
    pub swi_seen: std::collections::BTreeSet<u32>,
    /// Tiny stub image backing reads from 0x00000000.
    rom: [u8; 0x100],
}

impl Default for Bios {
    fn default() -> Self {
        Self::new()
    }
}

impl Bios {
    pub fn new() -> Bios {
        Bios {
            waiting_mask: None,
            waiting_clear: false,
            unknown: std::collections::BTreeSet::new(),
            swi_seen: std::collections::BTreeSet::new(),
            rom: [0; 0x100],
        }
    }

    pub fn rom_area(&self) -> &[u8] {
        &self.rom
    }

    pub fn dispatch(&mut self, gba: &mut Gba, n: u32) -> HleResult {
        if std::env::var("GT_TRACE").is_ok() {
            eprintln!("[SWI] n={:02X} pc={:08X} frame={}", n, gba.cpu.pc, gba.frames);
        }
        // While an IntrWait is suspended, a re-entry of swi 4/5 is the
        // resolution probe. Any OTHER swi (e.g. a decompression call from an
        // IRQ handler) still dispatches normally; the wait state persists.
        let resolving = self.waiting_mask.is_some() && (n == 0x04 || n == 0x05);
        match n {
            0x00 => self.soft_reset(gba),
            0x01 => self.register_ram_reset(gba),
            0x02 => {
                gba.halted = true;
                HleResult::Done
            }
            0x03 => {
                gba.stopped = true;
                HleResult::Done
            }
            0x04 if resolving => self.resolve_wait(gba),
            0x05 if resolving => self.resolve_wait(gba),
            0x04 => self.intr_wait(gba, false),
            0x05 => self.intr_wait(gba, true),
            0x06 => self.div(gba, false),
            0x07 => self.div(gba, true),
            0x08 => self.sqrt(gba),
            0x0A => self.arctan2(gba),
            0x0B => self.cpu_set(gba),
            0x0C => self.cpu_fast_set(gba),
            0x0F => self.bg_affine_set(gba),
            0x10 => self.obj_affine_set(gba),
            0x11 => self.bit_un_pack(gba),
            0x12 => self.lz77(gba, false),
            0x13 => self.lz77(gba, true),
            0x14 => self.diff_filter(gba, false),
            0x16 => self.diff_filter(gba, true),
            0x17 | 0x18 | 0x19 | 0x1A | 0x1B => {
                // Sound driver family: MLSS uses its own engine (m4a) with
                // these as thin wrappers; stubs until audio lands.
                self.note_unknown(gba, n)
            }
            other => self.note_unknown(gba, other),
        }
    }

    fn resolve_wait(&mut self, gba: &mut Gba) -> HleResult {
        let Some(mask) = self.waiting_mask else {
            return HleResult::Done;
        };
        if self.waiting_clear {
            // VBlankIntrWait first pass: discard the stale vblank flag —
            // both the IF latch and the IntrWait shadow at 0x3007FF8 — then
            // wait for a fresh one.
            let cur = gba.io.iflags();
            gba.io.set_iflags(cur & !(1 << 0));
            gba.clear_intr_check(1 << 0);
            self.waiting_clear = false;
            return HleResult::Waiting;
        }
        // The wait releases when the awaited bit appears in the IntrWait
        // shadow (games OR their flag in from inside the IRQ handler) or is
        // still set in IF. Polling IF alone would deadlock: IntrMain acks
        // the IF bit *before* dispatching the handler.
        if gba.intr_check() & mask != 0 || gba.io.iflags() & mask != 0 {
            // Consume the event: ack the IF bits and clear the shadow bits
            // we waited on, as the BIOS does.
            let cur = gba.io.iflags();
            gba.io.set_iflags(cur & !mask);
            gba.clear_intr_check(mask);
            self.waiting_mask = None;
            HleResult::Done
        } else {
            gba.halted = true;
            HleResult::Waiting
        }
    }

    fn intr_wait(&mut self, gba: &mut Gba, vblank: bool) -> HleResult {
        if vblank {
            // swi 5 VBlankIntrWait: wait one clean vblank. The discard runs
            // on the first resolution probe (`waiting_clear`).
            self.waiting_mask = Some(1 << 0);
            self.waiting_clear = true;
        } else {
            // swi 4 IntrWait: r0 = discard old flags, r1 = which interrupts.
            let discard = gba.cpu.reg(0) & 1 != 0;
            // Bit 0 is OR-ed in so the wait can never hang on a flag no
            // source ever raises; a wake without the requested bit simply
            // re-halts.
            let mask = (gba.cpu.reg(1) as u16 & 0x3FFF) | 1;
            if discard {
                let cur = gba.io.iflags();
                gba.io.set_iflags(cur & !mask);
                gba.clear_intr_check(mask);
            }
            self.waiting_mask = Some(mask);
            self.waiting_clear = false;
        }
        HleResult::Waiting
    }

    fn note_unknown(&mut self, _gba: &mut Gba, n: u32) -> HleResult {
        if self.unknown.insert(n) {
            #[cfg(debug_assertions)]
            eprintln!("mlss-gba: SWI 0x{n:02X} not implemented (no-op)");
        }
        HleResult::Done
    }

    fn soft_reset(&mut self, gba: &mut Gba) -> HleResult {
        // Real SoftReset jumps through the ROM header reset vector with
        // 0x02 stored at 0x03007FFA. Our boot() covers the common case.
        gba.boot();
        HleResult::Done
    }

    fn register_ram_reset(&mut self, gba: &mut Gba) -> HleResult {
        let flags = gba.cpu.reg(0);
        if flags & (1 << 0) != 0 {
            gba.ewram = [0; 0x4_0000];
        }
        if flags & (1 << 1) != 0 {
            gba.iwram = [0; 0x8000];
        }
        if flags & (1 << 3) != 0 {
            gba.pal = [0; 0x400];
        }
        if flags & (1 << 4) != 0 {
            gba.vram = [0; 0x1_8000];
        }
        if flags & (1 << 5) != 0 {
            gba.oam = [0; 0x400];
        }
        if flags & (1 << 6) != 0 {
            gba.io.b[0..0x5C].fill(0);
        }
        HleResult::Done
    }

    fn div(&mut self, gba: &mut Gba, div_arm: bool) -> HleResult {
        let c = &mut gba.cpu;
        let (num, den) = if div_arm {
            (c.reg(1) as i32, c.reg(0) as i32)
        } else {
            (c.reg(0) as i32, c.reg(1) as i32)
        };
        if den == 0 {
            // Hardware saturates; games never divide by zero.
            c.r[0] = if num < 0 { 0x7FFF_FFFF } else { 0x7FFF_FFFF };
            c.r[1] = num as u32;
            c.r[3] = num.unsigned_abs();
            return HleResult::Done;
        }
        let q = num.wrapping_div(den);
        let r = num.wrapping_rem(den);
        c.r[0] = q as u32;
        c.r[1] = r as u32;
        c.r[3] = q.unsigned_abs();
        HleResult::Done
    }

    fn sqrt(&mut self, gba: &mut Gba) -> HleResult {
        let v = gba.cpu.reg(0) as u64;
        gba.cpu.r[0] = (v as f64).sqrt() as u32;
        HleResult::Done
    }

    fn arctan2(&mut self, gba: &mut Gba) -> HleResult {
        // BIOS convention: result in a binary circle where 0x4000 == pi.
        let (x, y) = (gba.cpu.reg(0) as i16 as i64, gba.cpu.reg(1) as i16 as i64);
        let angle = (-(y as f64)).atan2(x as f64); // radians, -pi..pi
        let mut v = ((angle / std::f64::consts::PI) * 16384.0).round() as i64;
        if v < 0 {
            v += 0x8000;
        }
        gba.cpu.r[0] = v as u16 as u32;
        HleResult::Done
    }

    fn cpu_set(&mut self, gba: &mut Gba) -> HleResult {
        let src = gba.cpu.reg(0) & !3;
        let dst = gba.cpu.reg(1) & !3;
        let ctrl = gba.cpu.reg(2);
        let _ = (src, dst, ctrl);
        let count = (ctrl & 0x1F_FFFF) as usize;
        let fill = ctrl & 0x0100_0000 != 0;
        let size = if ctrl & 0x0400_0000 != 0 { Size::Word } else { Size::Half };
        let unit = size_bytes(size);
        let mut off = 0u32;
        if fill {
            let v = gba.read(src, size);
            for _ in 0..count {
                gba.write(dst + off, size, v);
                off += unit;
            }
        } else {
            for _ in 0..count {
                let v = gba.read(src + off, size);
                gba.write(dst + off, size, v);
                off += unit;
            }
        }
        HleResult::Done
    }

    fn cpu_fast_set(&mut self, gba: &mut Gba) -> HleResult {
        let src = gba.cpu.reg(0) & !3;
        let dst = gba.cpu.reg(1) & !3;
        let ctrl = gba.cpu.reg(2);
        let words = ((ctrl & 0x1F_FFFF) as usize).max(1);
        let fill = ctrl & 0x0100_0000 != 0;
        if fill {
            let v = gba.read(src, Size::Word);
            for i in 0..words {
                gba.write(dst + (i * 4) as u32, Size::Word, v);
            }
        } else {
            for i in 0..words {
                let v = gba.read(src + (i * 4) as u32, Size::Word);
                gba.write(dst + (i * 4) as u32, Size::Word, v);
            }
        }
        HleResult::Done
    }

    /// LZ77UnCompWram (0x12) / LZ77UnCompVram (0x13, halfword-safe).
    fn lz77(&mut self, gba: &mut Gba, vram_safe: bool) -> HleResult {
        let src = gba.cpu.reg(0);
        let dst = gba.cpu.reg(1) & !1;
        let mut sp = src as usize;
        let mut dp = dst;
        let header = gba.read(sp as u32, Size::Word);
        sp += 4;
        if header & 0xFF != 0x10 {
            self.note_unknown(gba, 0xF1);
            return HleResult::Done;
        }
        let out_len = (header >> 8) as usize & 0xFF_FFFF;
        let mut written = 0usize;
        while written < out_len {
            let flags = gba.read(sp as u32, Size::Byte) as u8;
            sp += 1;
            for bit in 0..8u32 {
                if written >= out_len {
                    break;
                }
                let data = gba.read(sp as u32, Size::Byte) as u8;
                sp += 1;
                if flags & (0x80 >> bit) != 0 {
                    let lo = gba.read(sp as u32, Size::Byte) as u8;
                    sp += 1;
                    let b = (data as u16) << 8 | lo as u16;
                    let length = ((b >> 4) & 0xF) as usize + 3;
                    let disp = (b & 0xFFF) as usize + 1;
                    for _ in 0..length {
                        let back = (dp.wrapping_sub(disp as u32)) as usize;
                        let byte = if vram_safe {
                            gba.read(back as u32, Size::Byte) as u8
                        } else {
                            read_dest(gba, back)
                        };
                        gba.write(dp, Size::Byte, byte as u32);
                        dp += 1;
                        written += 1;
                        if written >= out_len {
                            break;
                        }
                    }
                } else {
                    gba.write(dp, Size::Byte, data as u32);
                    dp += 1;
                    written += 1;
                }
            }
        }
        gba.cpu.r[0] = sp as u32;
        HleResult::Done
    }

    /// Diff8bitUnFilterWram (0x14) / Diff16bitUnFilter (0x16).
    fn diff_filter(&mut self, gba: &mut Gba, wide: bool) -> HleResult {
        let src = gba.cpu.reg(0) as usize;
        let dst = gba.cpu.reg(1);
        let header = gba.read(src as u32, Size::Word);
        let tag = if wide { 0x16 } else { 0x14 };
        if header & 0xFF != tag && header & 0xFF != 0x08 {
            self.note_unknown(gba, tag);
            return HleResult::Done;
        }
        let out_len = (header >> 8) as usize & 0xFF_FFFF;
        let mut sp = src + 4;
        let mut dp = dst;
        let mut prev: u32 = 0;
        let mut written = 0usize;
        while written < out_len {
            let raw = gba.read(sp as u32, Size::Byte) as u8;
            sp += 1;
            prev = prev.wrapping_add(raw as u32);
            gba.write(dp, Size::Byte, prev & 0xFF);
            dp += 1;
            written += 1;
        }
        let _ = wide;
        gba.cpu.r[0] = sp as u32;
        HleResult::Done
    }

    /// BitUnPack (0x11): r0 src, r1 dst, r2 pointer to unpack parameters
    /// (u32 data_size, u32 src_offset, u16 config: bit width/zero/nybble
    /// arrangement).
    fn bit_un_pack(&mut self, gba: &mut Gba) -> HleResult {
        let src = gba.cpu.reg(0) as usize;
        let dst = gba.cpu.reg(1);
        let pu = gba.cpu.reg(2) as usize;
        let header = gba.read(src as u32, Size::Word);
        if header & 0xFF != 0x11 {
            self.note_unknown(gba, 0x11);
            return HleResult::Done;
        }
        let _data_size = (header >> 8) as usize & 0xFF_FFFF; // TODO(bios): BitUnPack length bound
        let u_data_size = gba.read(pu as u32, Size::Word) as usize;
        let _u_src_offset = gba.read((pu + 4) as u32, Size::Word) as usize; // TODO(bios): zero-data offset
        let config = gba.read((pu + 8) as u32, Size::Half) as u16;
        let src_bits = (config & 0xF) as u32;
        let zero_bits = ((config >> 4) & 0xF) as u32;
        let word_writes = (config & 0x0100) != 0;

        let mut sp = src + 4;
        let mut dp = dst;
        let mut acc: u32 = 0;
        let mut acc_bits = 0u32;
        let mut done = 0usize;
        while done < u_data_size {
            let raw = gba.read(sp as u32, Size::Byte) as u32;
            sp += 1;
            for half in 0..2 {
                let v = (raw >> (half * 4)) & 0xF;
                if v == 0 && zero_bits > 0 {
                    acc |= ((1u32 << zero_bits) - 1) << acc_bits;
                    acc_bits += zero_bits;
                } else {
                    acc |= (v & ((1 << src_bits) - 1).max(1)) << acc_bits;
                    acc_bits += src_bits.max(1);
                }
                while acc_bits >= 8 {
                    let byte = acc & 0xFF;
                    gba.write(dp, Size::Byte, byte);
                    dp += 1;
                    acc >>= 8;
                    acc_bits -= 8;
                    done += 1;
                    if done >= u_data_size {
                        break;
                    }
                }
            }
            if done >= u_data_size {
                break;
            }
        }
        if word_writes {
            while (dp - dst) % 4 != 0 {
                gba.write(dp, Size::Byte, 0);
                dp += 1;
            }
        }
        gba.cpu.r[0] = sp as u32;
        HleResult::Done
    }

    /// BgAffineSet (0x0F): compute affine matrices for backgrounds from
    /// scale/rotation/position inputs.
    fn bg_affine_set(&mut self, gba: &mut Gba) -> HleResult {
        let src = gba.cpu.reg(0);
        let dst = gba.cpu.reg(1);
        let count = gba.cpu.reg(2);
        for i in 0..count {
            let s = src + (i as u32) * 0x20;
            let d = dst + (i as u32) * 0x8;
            let cx = gba.read(s, Size::Word) as i32; // center x
            let cy = gba.read(s + 4, Size::Word) as i32;
            let dx = gba.read(s + 8, Size::Word) as i16 as i32; // display x
            let dy = gba.read(s + 12, Size::Word) as i16 as i32;
            let scale_x = gba.read(s + 16, Size::Word) as i16; // 8.8 fixed
            let scale_y = gba.read(s + 20, Size::Word) as i16;
            let theta = gba.read(s + 24, Size::Half); // binary radians
            let ang = (theta as i32) as f64 * std::f64::consts::PI / 32768.0;
            let (sinv, cosv) = ang.sin_cos();
            let sx = scale_x as f64 / 256.0;
            let sy = scale_y as f64 / 256.0;
            let pa = (cosv * sx * 256.0) as i16;
            let pb = (-sinv * sy * 256.0) as i16;
            let pc = (sinv * sx * 256.0) as i16;
            let pd = (cosv * sy * 256.0) as i16;
            let x = cx - (dx as f64 * pa as f64 + dy as f64 * pc as f64) as i32 / 256;
            let y = cy - (dx as f64 * pb as f64 + dy as f64 * pd as f64) as i32 / 256;
            gba.write(d, Size::Half, pa as u16 as u32);
            gba.write(d + 2, Size::Half, pb as u16 as u32);
            gba.write(d + 4, Size::Half, pc as u16 as u32);
            gba.write(d + 6, Size::Half, pd as u16 as u32);
            gba.write(d + 8, Size::Word, x as u32);
            gba.write(d + 12, Size::Word, y as u32);
        }
        HleResult::Done
    }

    /// ObjAffineSet (0x10): same math, sprites, alpha in 8.8.
    fn obj_affine_set(&mut self, gba: &mut Gba) -> HleResult {
        let src = gba.cpu.reg(0);
        let dst = gba.cpu.reg(1);
        let count = gba.cpu.reg(2);
        let stride = gba.cpu.reg(3);
        for i in 0..count {
            let s = src + (i as u32) * 8;
            let d = dst + (i as u32) * stride;
            let scale_x = gba.read(s, Size::Word) as i16;
            let scale_y = gba.read(s + 4, Size::Word) as i16;
            let theta = gba.read(s + 8, Size::Half);
            let ang = (theta as i32) as f64 * std::f64::consts::PI / 32768.0;
            let (sinv, cosv) = ang.sin_cos();
            let sx = scale_x as f64 / 256.0;
            let sy = scale_y as f64 / 256.0;
            gba.write(d, Size::Half, (cosv * sx * 256.0) as i16 as u16 as u32);
            gba.write(d + stride, Size::Half, (-sinv * sx * 256.0) as i16 as u16 as u32);
            gba.write(d + stride * 2, Size::Half, (sinv * sy * 256.0) as i16 as u16 as u32);
            gba.write(d + stride * 3, Size::Half, (cosv * sy * 256.0) as i16 as u16 as u32);
        }
        HleResult::Done
    }
}

fn size_bytes(size: Size) -> u32 {
    match size {
        Size::Byte => 1,
        Size::Half => 2,
        Size::Word => 4,
    }
}

fn read_dest(gba: &Gba, addr: usize) -> u8 {
    // Read back from RAM destinations without recursing through Bus.
    let a = addr & 0x0FFF_FFFF;
    match a >> 24 {
        0x2 => gba.ewram[a as usize & 0x3_FFFF],
        0x3 => gba.iwram[a as usize & 0x7FFF],
        _ => 0,
    }
}
