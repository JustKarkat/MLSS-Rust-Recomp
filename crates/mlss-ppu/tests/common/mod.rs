//! Shared helpers for the mlss-ppu contract tests: a tiny dependency-free
//! xorshift RNG and frame-pixel access.

// Each test binary includes this module and uses a different subset of it.
#![allow(dead_code)]

pub const IO_LEN: usize = 0x400;
pub const PAL_LEN: usize = 0x400;
pub const VRAM_LEN: usize = 0x1_8000;
pub const OAM_LEN: usize = 0x400;
pub const FRAME_LEN: usize = 240 * 160 * 4;

/// xorshift64* — deterministic, dependency-free.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn fill(&mut self, buf: &mut [u8]) {
        let mut i = 0;
        while i < buf.len() {
            let word = self.next().to_le_bytes();
            let n = (buf.len() - i).min(8);
            buf[i..i + n].copy_from_slice(&word[..n]);
            i += n;
        }
    }
}

/// Read one RGBA8888 pixel from a frame buffer.
pub fn pixel(frame: &[u8], x: usize, y: usize) -> [u8; 4] {
    let off = (y * 240 + x) * 4;
    [frame[off], frame[off + 1], frame[off + 2], frame[off + 3]]
}

/// Write a little-endian u16 into a buffer at `addr`.
pub fn w16(buf: &mut [u8], addr: usize, v: u16) {
    buf[addr] = (v & 0xFF) as u8;
    buf[addr + 1] = (v >> 8) as u8;
}
