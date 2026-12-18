//! Hand-written reimplementation of Mario & Luigi: Superstar Saga.
//!
//! This crate IS the game: readable Rust modules that recreate each of the
//! original subsystems' behavior, using assets ripped from the ROM by
//! `mlss-rom` and rendered through `mlss-ppu`. There is no emulator here —
//! the game's own data structures (the LCDC buffers: palette, VRAM, OAM and
//! the display registers) are plain Rust arrays that the ported subsystems
//! populate exactly as the original code did, and the renderer turns them
//! into a frame.
//!
//! Module map mirrors the reference decomp's source tree so a reader can go
//! from `.c` to `.rs` one-to-one:
//!
//! | reference                  | here            | role                            |
//! |----------------------------|-----------------|---------------------------------|
//! | `asm/crt0.s` + `main.cpp`  | `init`          | native setup + boot flow        |
//! | `src/title_screen.c`       | `title_screen`  | first screen                    |
//! | `src/heap.c`               | `heap`          | the game's block allocator      |
//!
//! Dev-only: `mlss-core`'s interpreter is the equivalence oracle for
//! differential tests of ported logic. It never ships in this crate.

#![forbid(unsafe_code)]

pub mod init;
pub mod sprite;
pub mod title_screen;

pub use init::Game;

/// The display-side memory the game code writes and the renderer reads.
/// Sizes match the GBA exactly so ported code keeps the original's
/// constants and quirks (VRAM mirroring, palette halves, OAM gaps).
pub struct Lcdc {
    /// Palette RAM: 512 colors BGR555 (BG half at 0x000, OBJ half at 0x200).
    pub pal: [u8; 0x400],
    /// VRAM 96 KiB (BG tiles/maps 0x000..0x10000, OBJ tiles 0x10000..0x18000).
    pub vram: [u8; 0x1_8000],
    /// OAM: 128 sprites × 8 bytes (attrs 0-2 + affine matrix slots).
    pub oam: [u8; 0x400],
    /// The display register block, byte form (DISPCNT at 0x000, etc.) — the
    /// renderer reads its config from here, same as the original.
    pub io: [u8; 0x400],
}

impl Lcdc {
    pub fn new() -> Lcdc {
        Lcdc { pal: [0; 0x400], vram: [0; 0x1_8000], oam: [0; 0x400], io: [0; 0x400] }
    }
}

impl Default for Lcdc {
    fn default() -> Self {
        Self::new()
    }
}

impl Lcdc {
    /// `REG_DISPCNT` view.
    pub fn dispcnt(&self) -> u16 {
        u16::from_le_bytes([self.io[0], self.io[1]])
    }
    pub fn set_dispcnt(&mut self, v: u16) {
        self.io[0..2].copy_from_slice(&v.to_le_bytes());
    }
    /// Halfword store into VRAM with the original's mirror semantics
    /// (0x400..0x8000 of the 96K region aliases as on hardware).
    pub fn vram_write16(&mut self, addr: u32, v: u16) {
        let a = (addr & 0x1_FFFF) as usize;
        let a = if a >= 0x1_4000 { a - 0x8000 } else { a };
        self.vram[a..a + 2].copy_from_slice(&v.to_le_bytes());
    }
}

/// An ripped-asset pack: decompressed blobs keyed by ROM source address.
pub struct AssetPack {
    pub entries: std::collections::BTreeMap<u32, Vec<u8>>,
}

impl AssetPack {
    pub fn load(manifest_path: &std::path::Path) -> anyhow::Result<AssetPack> {
        let manifest = std::fs::read_to_string(manifest_path)?;
        #[derive(serde::Deserialize)]
        struct Entry {
            rom_addr: u32,
            file: String,
        }
        #[derive(serde::Deserialize)]
        struct Manifest {
            assets: Vec<Entry>,
        }
        let m: Manifest = serde_json::from_str(&manifest)?;
        let dir = manifest_path.parent().unwrap_or_else(|| std::path::Path::new("."));
        let mut entries = std::collections::BTreeMap::new();
        for e in m.assets {
            let data = std::fs::read(dir.join(&e.file))?;
            entries.insert(e.rom_addr, data);
        }
        Ok(AssetPack { entries })
    }
}
