//! The MLSS (Mario & Luigi: Superstar Saga) Game Boy Advance ROM.
//!
//! The cartridge is mapped at GBA bus address `0x0800_0000`. File offsets and
//! GBA addresses convert by subtracting/adding `0x0800_0000`; addresses mirror
//! through the 32 MiB ROM region exactly like the hardware bus does
//! (see `mlss_gba::memmap`).

use anyhow::{Context, Result};
use crate::mlz;
use std::path::Path;

/// A dumped MLSS ROM image (raw file bytes).
#[derive(Clone, Debug, Default)]
pub struct Rom {
    data: Vec<u8>,
}

/// GBA bus base address of the cartridge ROM.
pub const GBA_ROM_BASE: u32 = 0x0800_0000;
/// Size of the GBA ROM address region before mirroring.
pub const GBA_ROM_REGION: u32 = 0x0200_0000;
/// Mask applied to a GBA address to mirror it into the cartridge image.
pub const GBA_ROM_MASK: u32 = 0x01FF_FFFF;

impl Rom {
    /// Load a ROM from a file path.
    pub fn from_path(path: &Path) -> Result<Self> {
        let data = std::fs::read(path)
            .with_context(|| format!("failed to read ROM {:?}", path))?;
        Ok(Self::from_bytes(data))
    }

    /// Wrap raw ROM file bytes.
    pub fn from_bytes(data: Vec<u8>) -> Self {
        Self { data }
    }

    /// Raw file bytes.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Convert a GBA ROM address (`0x08XXXXXX`) to a file offset. Returns
    /// `None` for addresses outside `0x0800_0000..0x0A00_0000`.
    pub fn gba_to_off(&self, addr: u32) -> Option<usize> {
        if addr >= GBA_ROM_BASE && addr < GBA_ROM_BASE + GBA_ROM_REGION {
            Some((addr - GBA_ROM_BASE) as usize)
        } else {
            None
        }
    }

    /// Convert a file offset to a GBA ROM address (`0x08XXXXXX`).
    pub fn off_to_gba(off: usize) -> Option<u32> {
        if off < GBA_ROM_REGION as usize {
            Some(GBA_ROM_BASE | off as u32)
        } else {
            None
        }
    }

    /// Read `len` bytes at GBA address `addr`. The address is mirrored into
    /// the cartridge image (low 25 bits) and bounds-checked against the ROM
    /// length, like the real bus.
    pub fn read_at(&self, addr: u32, len: usize) -> Result<&[u8]> {
        let off = (addr & GBA_ROM_MASK) as usize;
        self.data
            .get(off..off + len)
            .with_context(|| {
                format!(
                    "ROM read {:08X}+{} out of bounds (len {})",
                    addr,
                    len,
                    self.data.len()
                )
            })
    }

    /// Read a little-endian u16 at GBA address `addr`.
    pub fn read_u16_at(&self, addr: u32) -> Result<u16> {
        let b = self.read_at(addr, 2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    /// Read a little-endian u32 at GBA address `addr`.
    pub fn read_u32_at(&self, addr: u32) -> Result<u32> {
        let b = self.read_at(addr, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Attempt to MLZ-decompress a stream beginning at GBA address `addr`.
    /// Returns `None` when the bytes do not parse as a terminating MLZ stream
    /// (i.e. there is no compressed asset at that address).
    pub fn mlz_at(&self, addr: u32) -> Option<(Vec<u8>, usize)> {
        let off = (addr & GBA_ROM_MASK) as usize;
        mlz::try_decompress_at(&self.data, off)
    }

    /// Declared decompressed size of an MLZ stream at `addr`, or `None` if
    /// the header is unreadable.
    pub fn mlz_decompressed_size(&self, addr: u32) -> Option<u32> {
        let off = (addr & GBA_ROM_MASK) as usize;
        let tail = self.data.get(off..)?;
        mlz::decompressed_size(tail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gba_address_round_trip() {
        let rom = Rom::from_bytes(vec![]);
        for &addr in &[0x0800_0000, 0x083A_3498, 0x08A8_0A68, 0x09FF_FFFF] {
            assert_eq!(
                Rom::off_to_gba(rom.gba_to_off(addr).unwrap()).unwrap(),
                addr
            );
        }
        assert!(rom.gba_to_off(0x07FF_FFFF).is_none());
        assert!(rom.gba_to_off(0x0A00_0000).is_none());
    }

    #[test]
    fn mirroring() {
        let rom = Rom::from_bytes(vec![0x11, 0x22, 0x33, 0x44]);
        assert_eq!(rom.read_u16_at(0x0800_0000).unwrap(), 0x2211);
        // 32 MiB mirror: same bytes at +0x0200_0000.
        assert_eq!(rom.read_u16_at(0x0A00_0000).unwrap(), 0x2211);
        assert!(rom.read_at(0x0800_0004, 1).is_err());
    }
}
