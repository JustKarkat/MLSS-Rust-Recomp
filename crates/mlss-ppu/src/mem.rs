//! Masked, panic-free views over the raw GBA memory blocks.
//!
//! Every accessor masks its address into the region it belongs to and
//! bounds-checks against the actual slice length, so randomized or truncated
//! inputs can never panic. VRAM is split the way the hardware splits it: BG
//! data lives in the lower 64 KiB (address wraps mod 0x10000) and OBJ data in
//! the upper 32 KiB (address wraps mod 0x8000 at base 0x06010000).

pub struct Mem<'a> {
    pub io: &'a [u8],
    pub pal: &'a [u8],
    pub vram: &'a [u8],
    pub oam: &'a [u8],
}

impl<'a> Mem<'a> {
    /// Little-endian halfword from the I/O block. Out-of-range reads yield 0.
    #[inline]
    pub fn io16(&self, addr: usize) -> u16 {
        if addr + 2 <= self.io.len() {
            u16::from_le_bytes([self.io[addr], self.io[addr + 1]])
        } else {
            0
        }
    }

    /// Little-endian word from the I/O block. Out-of-range reads yield 0.
    #[inline]
    pub fn io32(&self, addr: usize) -> u32 {
        if addr + 4 <= self.io.len() {
            u32::from_le_bytes([
                self.io[addr],
                self.io[addr + 1],
                self.io[addr + 2],
                self.io[addr + 3],
            ])
        } else {
            0
        }
    }

    #[inline]
    fn pal16(&self, addr: usize) -> u16 {
        if addr + 2 <= self.pal.len() {
            u16::from_le_bytes([self.pal[addr], self.pal[addr + 1]])
        } else {
            0
        }
    }

    /// BG palette entry (BGR555). Wraps within the 512-byte BG palette.
    #[inline]
    pub fn pal_bg16(&self, addr: usize) -> u16 {
        self.pal16(addr & 0x1FF)
    }

    /// OBJ palette entry (BGR555). Wraps within the 512-byte OBJ palette.
    #[inline]
    pub fn pal_obj16(&self, addr: usize) -> u16 {
        self.pal16(0x200 | (addr & 0x1FF))
    }

    /// BG VRAM byte. Addresses wrap modulo the 64 KiB BG character area.
    #[inline]
    pub fn vram_bg(&self, addr: usize) -> u8 {
        let a = addr & 0xFFFF;
        if a < self.vram.len() {
            self.vram[a]
        } else {
            0
        }
    }

    /// BG VRAM halfword (even offsets only). Wraps like `vram_bg`.
    #[inline]
    pub fn vram_bg16(&self, addr: usize) -> u16 {
        let a = addr & 0xFFFF;
        self.vram_bg(a) as u16 | ((self.vram_bg(a + 1) as u16) << 8)
    }

    /// OBJ VRAM byte. Addresses wrap modulo the 32 KiB OBJ character area
    /// located at VRAM base 0x06010000.
    #[inline]
    pub fn vram_obj(&self, addr: usize) -> u8 {
        let a = 0x1_0000 | (addr & 0x7FFF);
        if a < self.vram.len() {
            self.vram[a]
        } else {
            0
        }
    }

    /// OBJ VRAM halfword (even offsets only). Wraps like `vram_obj`.
    #[inline]
    pub fn vram_obj16(&self, addr: usize) -> u16 {
        let a = addr & 0x7FFF;
        self.vram_obj(a) as u16 | ((self.vram_obj(a + 1) as u16) << 8)
    }

    /// OAM halfword. Addresses wrap modulo the 1 KiB OAM.
    #[inline]
    pub fn oam16(&self, addr: usize) -> u16 {
        let a = addr & 0x3FF;
        if a + 2 <= self.oam.len() {
            u16::from_le_bytes([self.oam[a], self.oam[a + 1]])
        } else {
            0
        }
    }
}
