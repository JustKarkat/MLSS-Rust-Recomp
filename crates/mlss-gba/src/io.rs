//! The I/O register block (0x04000000..0x04000400), stored as raw bytes so
//! the PPU/APU can be handed plain slices, with named helpers for the
//! registers the machine logic itself drives.

use crate::irq::IrqFlag;

#[derive(Clone)]
pub struct Io {
    pub b: [u8; 0x400],
}

impl Default for Io {
    fn default() -> Self {
        Self::new()
    }
}

impl Io {
    pub fn new() -> Io {
        Io { b: [0; 0x400] }
    }

    pub fn r16(&self, off: usize) -> u16 {
        u16::from_le_bytes([self.b[off], self.b[off + 1]])
    }
    pub fn w16(&mut self, off: usize, v: u16) {
        self.b[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }

    // --- display ---
    pub fn dispcnt(&self) -> u16 {
        self.r16(0x000)
    }
    pub fn set_dispcnt(&mut self, v: u16) {
        self.w16(0x000, v);
    }

    pub fn dispstat(&self) -> u16 {
        self.r16(0x004)
    }
    pub fn set_dispstat(&mut self, v: u16) {
        self.w16(0x004, v);
    }

    pub fn vcount(&self) -> u16 {
        self.r16(0x006) & 0xFF
    }
    pub fn set_vcount(&mut self, line: u16) {
        let cur = self.r16(0x006);
        self.w16(0x006, (cur & !0xFF) | (line & 0xFF));
    }

    /// VCOUNT match check (DISPSTAT bit 2 is the match flag, bit 5 the IRQ
    /// enable) and its rising-edge IRQ.
    pub fn update_vcount(&mut self, line: u16) {
        let stat = self.r16(0x004);
        let want = (stat >> 8) as u8 as u16;
        let matched = want == (line & 0xFF);
        let was_matched = stat & (1 << 2) != 0;
        let new_stat = if matched { stat | (1 << 2) } else { stat & !(1 << 2) };
        self.w16(0x004, new_stat);
        if matched && !was_matched && stat & (1 << 5) != 0 {
            self.raise_raw(IrqFlag::VCount as u16);
        }
    }

    pub fn bgcnt(&self, n: usize) -> u16 {
        self.r16(0x008 + n * 2)
    }

    // --- interrupts ---
    pub fn ime(&self) -> u16 {
        self.r16(0x208)
    }
    pub fn ie(&self) -> u16 {
        self.r16(0x200)
    }
    pub fn iflags(&self) -> u16 {
        self.r16(0x202)
    }
    pub fn set_iflags(&mut self, v: u16) {
        self.w16(0x202, v);
    }
    pub fn raise(&mut self, flag: IrqFlag) {
        self.raise_raw(flag as u16);
    }
    pub fn raise_raw(&mut self, bits: u16) {
        let cur = self.iflags();
        self.set_iflags(cur | bits);
    }

    // --- input (KEYINPUT is active-low) ---
    pub fn keyinput(&self, keys: &crate::Input) -> u16 {
        keys.keyinput()
    }

    // --- power ---
    pub fn postflg(&self) -> u8 {
        self.b[0x300]
    }
    pub fn set_haltcnt(&mut self, v: u8) {
        self.b[0x301] = v & 0x80;
    }

    // --- timers (control halves live here; counters in Timers) ---
    pub fn tm_cnt_h(&self, n: usize) -> u16 {
        self.r16(0x102 + n * 4)
    }

    // --- DMA (registers live here; transfers in Dma) ---
    pub fn dma_sa(&self, n: usize) -> u32 {
        u32::from_le_bytes([self.b[0xB0 + n * 12], self.b[0xB1 + n * 12], self.b[0xB2 + n * 12], self.b[0xB3 + n * 12]])
            & 0x0FFF_FFFF
    }
    pub fn dma_da(&self, n: usize) -> u32 {
        u32::from_le_bytes([self.b[0xB4 + n * 12], self.b[0xB5 + n * 12], self.b[0xB6 + n * 12], self.b[0xB7 + n * 12]])
            & 0x0FFF_FFFF
    }
    pub fn dma_count(&self, n: usize) -> u32 {
        let v = self.r16(0xB8 + n * 12);
        if n == 3 {
            v as u32 & 0xFFFF
        } else {
            (v as u32 & 0x3FFF).max(1)
        }
    }
    pub fn dma_ctl(&self, n: usize) -> u16 {
        self.r16(0xBA + n * 12)
    }
    pub fn set_dma_ctl(&mut self, n: usize, v: u16) {
        self.w16(0xBA + n * 12, v);
    }
    pub fn set_dma_count(&mut self, n: usize, v: u16) {
        self.w16(0xB8 + n * 12, v);
    }
    pub fn set_dma_sa(&mut self, n: usize, v: u32) {
        self.b[0xB0 + n * 12..0xB4 + n * 12].copy_from_slice(&v.to_le_bytes());
    }
    pub fn set_dma_da(&mut self, n: usize, v: u32) {
        self.b[0xB4 + n * 12..0xB8 + n * 12].copy_from_slice(&v.to_le_bytes());
    }
}
