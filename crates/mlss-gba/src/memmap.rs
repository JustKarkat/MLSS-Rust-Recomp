//! Address routing for the GBA memory map, including the register-file side
//! effects (timer control edges, DMA triggers, halt, save chip).

use mlss_arm::Size;

pub fn read(g: &mut crate::Gba, addr: u32, size: Size) -> u32 {
    let a = addr & 0x0FFF_FFFF;
    match a >> 24 {
        0x0 => read_block(&g.bios_hle.rom_area(), a, size), // BIOS: HLE stubs only
        0x1 => read_block(&g.bios_hle.rom_area(), a, size), // unused mirror of BIOS
        0x2 => read_block(&g.ewram, a & 0x3_FFFF, size),
        // IWRAM 32K at 0x03000000, mirrored at 0x03008000..0x03010000.
        0x3 => read_block(&g.iwram, a & 0x7FFF, size),
        0x4 => {
        // 0x04000000-0x040003FF: I/O registers
        // 0x04000400-0x040007FF: OAM (Object Attribute Memory)
        if a >= 0x04000400 {
            read_block(&g.oam, (a - 0x04000400) as u32, size)
        } else {
            read_io(g, a & 0x3FF, size)
        }
    }
        0x5 => read_block(&g.pal, a & 0x3FF, size),
        0x6 => read_vram(g, a, size),
        0x7 => read_block(&g.oam, a & 0x3FF, size),
        0x8 | 0x9 | 0xA | 0xB | 0xC => read_rom(g, a, size),
        0xD => {
            // EEPROM window: the save chip streams one bit per access on
            // bit 0 (the driver talks to it through DMA3 halfword bursts).
            let bit = g.eeprom.read_bit() as u32;
            match size {
                Size::Word => {
                    // Two pops for a word (DMA uses halfwords; keep order).
                    let bit2 = g.eeprom.read_bit() as u32;
                    bit | (bit2 << 16)
                }
                _ => bit,
            }
        }
        0xE | 0xF => {
            let mask = (g.sram.len() - 1) as u32;
            read_block(&g.sram, a & mask, size)
        }
        _ => 0,
    }
}

fn read_block(buf: &[u8], off: u32, size: Size) -> u32 {
    let off = off as usize;
    let off = off % buf.len().max(1);
    match size {
        Size::Byte => *buf.get(off).unwrap_or(&0) as u32,
        Size::Half => {
            u16::from_le_bytes([*buf.get(off).unwrap_or(&0), *buf.get(off + 1).unwrap_or(&0)]) as u32
        }
        Size::Word => u32::from_le_bytes([
            *buf.get(off).unwrap_or(&0),
            *buf.get(off + 1).unwrap_or(&0),
            *buf.get(off + 2).unwrap_or(&0),
            *buf.get(off + 3).unwrap_or(&0),
        ]),
    }
}

/// Map a 0x06xxxxxx address into the 96 KiB VRAM array.
///
/// VRAM is 128 KiB of address space: 0x00000-0x17FFF is real memory
/// (64 KiB BG + 32 KiB OBJ) and 0x18000-0x1FFFF mirrors the OBJ block
/// (0x10000-0x17FFF). The mirror starts at 0x18000, NOT 0x14000: folding
/// from 0x14000 sends the upper half of OBJ tile memory (tiles 512+) into
/// BG memory, which corrupts both sprites and backgrounds.
#[inline]
fn vram_offset(addr: u32) -> u32 {
    let a = addr & 0x1_FFFF;
    if a >= 0x1_8000 {
        a - 0x8000
    } else {
        a
    }
}

fn read_vram(g: &crate::Gba, addr: u32, size: Size) -> u32 {
    read_block(&g.vram, vram_offset(addr), size)
}

fn read_rom(g: &crate::Gba, addr: u32, size: Size) -> u32 {
    // ROM: up to 32MB, mirrors every 32MB. EO/upper addresses (cart EEPROM)
    // read as open bus until the save chip is wired.
    let off = addr & 0x01FF_FFFF;
    let len = g.rom.len() as u32;
    if off + size_bytes(size) <= len {
        read_block(&g.rom, off, size)
    } else {
        0
    }
}

fn size_bytes(size: Size) -> u32 {
    match size {
        Size::Byte => 1,
        Size::Half => 2,
        Size::Word => 4,
    }
}

fn read_io(g: &mut crate::Gba, off: u32, size: Size) -> u32 {
    let off = off as usize;
    // Sound registers (0x60..0xA8) are owned by the APU.
    if off >= crate::apu::REG_SOUND1CNT_L && off <= crate::apu::REG_FIFO_B + 1 {
        match size {
            Size::Half => return g.apu.read16(off) as u32,
            Size::Byte => return g.apu.read16(off & !1) as u32 & 0xFF,
            Size::Word => {
                let lo = g.apu.read16(off) as u32;
                let hi = g.apu.read16(off + 2) as u32;
                return lo | (hi << 16);
            }
        }
    }
    match off {
        // TM0CNT_L..TM3CNT_L read live counters
        0x100 | 0x104 | 0x108 | 0x10C => {
            let n = (off - 0x100) / 4;
            let v = g.timers.read_count(n);
            match size {
                Size::Word => ((g.io.tm_cnt_h(n) as u32) << 16) | v as u32,
                _ => v as u32,
            }
        }
        0x130 => g.io.keyinput(&g.input) as u32, // KEYINPUT (halfword, reads 0xFF back)
        _ => read_block(&g.io.b, off as u32, size),
    }
}

pub fn write(g: &mut crate::Gba, addr: u32, size: Size, value: u32) {
    let a = addr & 0x0FFF_FFFF;
    match a >> 24 {
        0x2 => write_block(&mut g.ewram, a & 0x3_FFFF, size, value),
        0x3 => {
            if a & 0x7FFF >= 0x7FF8 && std::env::var("GT_TRACE").is_ok() {
                eprintln!(
                    "[SHADOW] write {:08X} = {:04X} pc={:08X} frame={}",
                    a,
                    value,
                    g.cur_pc,
                    g.frames
                );
            }
            write_block(&mut g.iwram, a & 0x7FFF, size, value)
        }
        0x4 => {
        // 0x04000000-0x040003FF: I/O registers
        // 0x04000400-0x040007FF: OAM (Object Attribute Memory)
        if a >= 0x04000400 {
            write_block(&mut g.oam, (a - 0x04000400) as u32, size, value)
        } else {
            write_io(g, a & 0x3FF, size, value)
        }
    }
        0x5 => write_block(&mut g.pal, a & 0x3FF, size, value),
        0x6 => write_vram(&mut g.vram, a, size, value),
        0x7 => write_block(&mut g.oam, a & 0x3FF, size, value),
        0xD => {
            // EEPROM window: bit 0 of each access feeds the command stream.
            let bit = match size {
                Size::Word => value as u8,
                _ => value as u8,
            };
            if !g.eeprom_burst {
                eprintln!(
                    "[EEPROM] CPU write to window pc={:08X} val={:04X} sz={:?}",
                    g.cur_pc, value, size
                );
            }
            g.eeprom.write_bit(bit);
        }
        0xE | 0xF => {
            let mask = (g.sram.len() - 1) as u32;
            write_block(&mut g.sram, a & mask, size, value)
        }
        _ => {}
    }
}

fn write_block(buf: &mut [u8], off: u32, size: Size, value: u32) {
    // The bus ignores the low address bits of halfword/word stores.
    let off = match size {
        Size::Byte => off,
        Size::Half => off & !1,
        Size::Word => off & !3,
    } as usize;
    let off = off % buf.len().max(1);
    let bytes = value.to_le_bytes();
    match size {
        Size::Byte => {
            if let Some(p) = buf.get_mut(off) {
                *p = bytes[0];
            }
        }
        Size::Half => {
            if off + 2 <= buf.len() {
                buf[off..off + 2].copy_from_slice(&bytes[..2]);
            }
        }
        Size::Word => {
            if off + 4 <= buf.len() {
                buf[off..off + 4].copy_from_slice(&bytes);
            }
        }
    }
}

fn write_vram(buf: &mut [u8], addr: u32, size: Size, value: u32) {
    write_block(buf, vram_offset(addr), size, value);
}

fn write_io(g: &mut crate::Gba, off: u32, size: Size, value: u32) {
    let off = off as usize;
    // Sound registers (0x60..0xA8) are owned by the APU.
    if off >= crate::apu::REG_SOUND1CNT_L && off <= crate::apu::REG_FIFO_B + 1 {
        match size {
            Size::Half => g.apu.write16(off, value as u16),
            Size::Byte => {
                // Byte write to a 16-bit register: only the low byte matters
                // for our purposes; write to the aligned half.
                let aligned = off & !1;
                let cur = g.apu.read16(aligned);
                let v = if off & 1 == 0 {
                    (cur & 0xFF00) | (value as u16 & 0x00FF)
                } else {
                    (cur & 0x00FF) | ((value as u16 & 0x00FF) << 8)
                };
                g.apu.write16(aligned, v);
            }
            Size::Word => {
                g.apu.write16(off, value as u16);
                g.apu.write16(off + 2, (value >> 16) as u16);
            }
        }
        return;
    }

    // A word write to TMxCNT_L also carries the control half (CNT_H at
    // off+2); capture the old control so the enable edge can be applied.
    let tm_word = size == Size::Word
        && matches!(off, 0x100 | 0x104 | 0x108 | 0x10C);
    let old_ctl = if tm_word {
        Some(g.io.tm_cnt_h((off - 0x100) / 4))
    } else {
        None
    };
    // REG_IF (0x202) is write-1-to-clear: route any write that touches it
    // through read-modify-clear so neighbouring flags survive. IntrMain acks
    // a single flag with `strh flag, [REG_IF]` — a raw store would wipe every
    // other pending interrupt.
    let touches_if = match size {
        Size::Byte => off == 0x202 || off == 0x203,
        _ => off < 0x204 && off + 2 > 0x202,
    };
    if touches_if {
        match size {
            Size::Byte => {
                let shift = if off == 0x203 { 8 } else { 0 };
                let clear = ((value as u16) << shift) & 0xFFFF;
                let cur = g.io.iflags();
                g.io.set_iflags(cur & !clear);
            }
            Size::Half => {
                let cur = g.io.iflags();
                g.io.set_iflags(cur & !(value as u16));
            }
            Size::Word => {
                if off == 0x200 {
                    // Low half is REG_IE (plain store), high half is REG_IF.
                    g.io.w16(0x200, value as u16);
                    let cur = g.io.iflags();
                    g.io.set_iflags(cur & !((value >> 16) as u16));
                } else {
                    let cur = g.io.iflags();
                    g.io.set_iflags(cur & !(value as u16));
                }
            }
        }
        return;
    }

    // Apply the write to raw bytes first (16-bit registers written bytewise
    // are rare; the game uses aligned halves).
    match size {
        Size::Byte => {
            if off < g.io.b.len() {
                g.io.b[off] = value as u8;
            }
        }
        _ => {
            let v = value as u16;
            if off + 2 <= g.io.b.len() {
                g.io.b[off..off + 2].copy_from_slice(&v.to_le_bytes());
            }
            if size == Size::Word && off + 4 <= g.io.b.len() {
                g.io.b[off + 2..off + 4].copy_from_slice(&((value >> 16) as u16).to_le_bytes());
            }
        }
    }

    // Side effects.
    match off {
        0x000 => {
            eprintln!(
                "[DISPCNT] {:04X} (was {:04X}) pc={:08X} frame={}",
                value as u16,
                g.io.dispcnt(),
                g.cur_pc,
                g.frames
            );
        }
        0x004..=0x005 => {} // DISPSTAT written by software; fine
        0x100 | 0x104 | 0x108 | 0x10C => {
            let n = (off - 0x100) / 4;
            let enabled = (g.io.tm_cnt_h(n) & 0x80) != 0;
            g.timers.write_reload(n, value as u16, enabled);
            // A word write carries the control half too: apply the enable
            // edge so timers started with `TMxCNT = reload | ctrl << 16`
            // actually start.
            if size == Size::Word {
                let old = old_ctl.unwrap_or(0);
                let new = g.io.tm_cnt_h(n);
                g.timers.write_control(n, old, new);
            }
        }
        0x102 | 0x106 | 0x10A | 0x10E => {
            let n = (off - 0x102) / 4;
            let old = g.io.tm_cnt_h(n) & !0x80 | (g.io.tm_cnt_h(n) & 0x80);
            g.timers.write_control(n, old, value as u16);
        }
        0x0BA | 0x0C6 | 0x0D2 | 0x0DE => {
            let n = match off {
                0x0BA => 0,
                0x0C6 => 1,
                0x0D2 => 2,
                _ => 3,
            };
            g.dma_control_written(n);
        }
        // DmaSet games start a channel with ONE word write to the CNT_L|CNT_H
        // pair (0xB8/0xC4/0xD0/0xDC): the control halfword lands with the
        // count and must trigger like a control-halfword write.
        0x0B8 | 0x0C4 | 0x0D0 | 0x0DC if size == Size::Word => {
            let n = match off {
                0x0B8 => 0,
                0x0C4 => 1,
                0x0D0 => 2,
                _ => 3,
            };
            if n == 3 && std::env::var("GT_TRACE").is_ok() {
                let sa = g.io.dma_sa(3);
                let da = g.io.dma_da(3);
                eprintln!(
                    "[DMA3] start pc={:08X} sa={sa:08X} da={da:08X} cnt={:08X}",
                    g.cur_pc, value
                );
            }
            g.dma_control_written(n);
        }
        0x301 => {
            // HALTCNT: 0x80 = stop, 0 = halt
            if (value & 0x80) != 0 {
                g.stopped = true;
            } else {
                g.halted = true;
            }
        }
        0x208 => {
            // IME
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vram_mirror_starts_at_0x18000() {
        // Offsets below 0x18000 are identity (BG 64K + OBJ 32K).
        assert_eq!(vram_offset(0x0600_0000), 0x0_0000);
        assert_eq!(vram_offset(0x0600_FFFF), 0x0_FFFF);
        assert_eq!(vram_offset(0x0601_4000), 0x1_4000); // upper OBJ tiles
        assert_eq!(vram_offset(0x0601_7FFF), 0x1_7FFF);
        // 0x18000-0x1FFFF mirrors 0x10000-0x17FFF.
        assert_eq!(vram_offset(0x0601_8000), 0x1_0000);
        assert_eq!(vram_offset(0x0601_FFFF), 0x1_7FFF);
        // And the whole 128K repeats every 0x20000.
        assert_eq!(vram_offset(0x0602_0000), 0x0_0000);
    }

    #[test]
    fn upper_obj_vram_does_not_alias_bg_vram() {
        let mut buf = vec![0u8; 0x1_8000];
        write_vram(&mut buf, 0x0601_4000, Size::Word, 0xDEAD_BEEF);
        assert_eq!(&buf[0x1_4000..0x1_4004], &[0xEF, 0xBE, 0xAD, 0xDE]);
        assert!(buf[0xC000..0x1_0000].iter().all(|&b| b == 0));
    }

    #[test]
    fn halfword_and_word_writes_are_aligned() {
        let mut buf = vec![0u8; 16];
        write_block(&mut buf, 3, Size::Half, 0xAABB);
        assert_eq!(&buf[2..4], &[0xBB, 0xAA]);
        write_block(&mut buf, 9, Size::Word, 0x1122_3344);
        assert_eq!(&buf[8..12], &[0x44, 0x33, 0x22, 0x11]);
    }
}
