//! Game asset loading: tiles, tilemaps, palettes, PCM samples and sprite/OAM
//! data, ripped straight from the MLSS ROM.
//!
//! Assets are addressed by GBA bus address (`0x08XXXXXX`; see [`crate::Rom`]
//! for the address translation). Many blobs are stored compressed with the
//! game's own MLZ LZ77 variant ([`crate::mlz`]); each [`Asset`] carries its
//! compression flag and the loaders transparently decompress on demand.
//!
//! Decoded tile data matches the layout the GBA PPU expects:
//! * 4bpp tiles: 32 bytes per 8x8 tile, 2 pixels per byte (low nibble first)
//! * 8bpp tiles: 64 bytes per 8x8 tile, 1 pixel per byte
//! * tilemaps: arrays of little-endian SCR entries (see the `scr` module)
//! * palettes: arrays of little-endian BGR555 u16 colors
//! * OAM: arrays of 4-halfword entries (attr0, attr1, attr2, attr3)

use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use std::path::Path;

use crate::mlz;
use crate::Rom;

/// Compression state of a ROM blob.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Compression {
    #[default]
    None,
    Mlz,
}

/// What kind of asset an entry describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetKind {
    Tiles4bpp,
    Tiles8bpp,
    Tilemap,
    Palette,
    PcmSample,
    Oam,
}

/// One entry in an asset table: where the blob lives in the ROM and how to
/// interpret it. `size` is the declared *decompressed* size in bytes.
/// `label` is a human-readable name (e.g. the pack-relative file name).
#[derive(Clone, Debug)]
pub struct Asset {
    pub kind: AssetKind,
    pub gba_addr: u32,
    pub size: usize,
    pub compression: Compression,
    pub label: String,
}

impl Asset {
    pub fn new(
        kind: AssetKind,
        gba_addr: u32,
        size: usize,
        compression: Compression,
        label: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            gba_addr,
            size,
            compression,
            label: label.into(),
        }
    }
}

/// A collection of asset entries, e.g. one screen's worth of graphics.
#[derive(Clone, Debug, Default)]
pub struct AssetTable {
    entries: Vec<Asset>,
}

impl AssetTable {
    pub fn new(entries: Vec<Asset>) -> Self {
        Self { entries }
    }

    pub fn entries(&self) -> &[Asset] {
        &self.entries
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Asset> {
        self.entries.iter()
    }

    /// Find the entry whose GBA address matches exactly.
    pub fn find_by_addr(&self, gba_addr: u32) -> Option<&Asset> {
        self.entries.iter().find(|e| e.gba_addr == gba_addr)
    }

    /// Build a table from a ripped `pack/manifest.json` file produced
    /// alongside this project (entries carry `rom_addr`, `file`, `size`).
    /// Tile graphics (`.4bpp`/`.8bpp` in the file name) are assumed
    /// MLZ-compressed; palettes, tilemaps and samples are raw.
    pub fn from_manifest_file(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read manifest {:?}", path))?;
        let manifest: Manifest =
            serde_json::from_str(&text).with_context(|| format!("failed to parse manifest {:?}", path))?;
        let mut entries = Vec::with_capacity(manifest.assets.len());
        for item in manifest.assets {
            let (kind, compression) = kind_and_compression(&item.file);
            entries.push(Asset::new(
                kind,
                item.rom_addr,
                item.size,
                compression,
                item.file,
            ));
        }
        Ok(Self { entries })
    }
}

#[derive(Deserialize)]
struct Manifest {
    assets: Vec<ManifestEntry>,
}

#[derive(Deserialize)]
struct ManifestEntry {
    rom_addr: u32,
    file: String,
    size: usize,
}

fn kind_and_compression(file: &str) -> (AssetKind, Compression) {
    let lower = file.to_lowercase();
    if lower.contains(".4bpp") {
        (AssetKind::Tiles4bpp, Compression::Mlz)
    } else if lower.contains(".8bpp") {
        (AssetKind::Tiles8bpp, Compression::Mlz)
    } else if lower.ends_with(".pal") || lower.ends_with(".gbapal") {
        (AssetKind::Palette, Compression::None)
    } else if lower.contains("_tilemap") || lower.ends_with(".bin") {
        (AssetKind::Tilemap, Compression::None)
    } else if lower.ends_with(".wav") {
        (AssetKind::PcmSample, Compression::None)
    } else {
        // Unknown export: assume raw bytes.
        (AssetKind::Tilemap, Compression::None)
    }
}

// ---------------------------------------------------------------------------
// Decoded assets

/// Decoded 4bpp tile data: `tile_count * 32` bytes, one 8x8 tile per 32-byte
/// block, 2 pixels per byte (low nibble = left pixel).
#[derive(Clone, Debug, Default)]
pub struct Tiles4bpp {
    pub data: Vec<u8>,
}

impl Tiles4bpp {
    pub const BYTES_PER_TILE: usize = 32;
    pub const TILE_W: usize = 8;
    pub const TILE_H: usize = 8;

    pub fn tile_count(&self) -> usize {
        self.data.len() / Self::BYTES_PER_TILE
    }

    /// Copy decoded tiles into `vram` at byte offset `base`.
    pub fn write_to(&self, vram: &mut [u8], base: usize) -> Result<()> {
        let end = base
            .checked_add(self.data.len())
            .context("4bpp tile base offset overflow")?;
        let vram_len = vram.len();
        let dst = vram
            .get_mut(base..end)
            .with_context(|| {
                format!(
                    "4bpp tiles ({} bytes) at vram+{base} out of bounds (len {})",
                    self.data.len(),
                    vram_len
                )
            })?;
        dst.copy_from_slice(&self.data);
        Ok(())
    }
}

/// Decoded 8bpp tile data: `tile_count * 64` bytes.
#[derive(Clone, Debug, Default)]
pub struct Tiles8bpp {
    pub data: Vec<u8>,
}

impl Tiles8bpp {
    pub const BYTES_PER_TILE: usize = 64;
    pub const TILE_W: usize = 8;
    pub const TILE_H: usize = 8;

    pub fn tile_count(&self) -> usize {
        self.data.len() / Self::BYTES_PER_TILE
    }

    /// Copy decoded tiles into `vram` at byte offset `base`.
    pub fn write_to(&self, vram: &mut [u8], base: usize) -> Result<()> {
        let end = base
            .checked_add(self.data.len())
            .context("8bpp tile base offset overflow")?;
        let vram_len = vram.len();
        let dst = vram
            .get_mut(base..end)
            .with_context(|| {
                format!(
                    "8bpp tiles ({} bytes) at vram+{base} out of bounds (len {})",
                    self.data.len(),
                    vram_len
                )
            })?;
        dst.copy_from_slice(&self.data);
        Ok(())
    }
}

/// Decoded tilemap: SCR entries as little-endian u16s.
///
/// Entry bit layout (matches `mlss_ppu::bg`):
/// * bits 0-9   tile index
/// * bit 10     horizontal flip
/// * bit 11     vertical flip
/// * bits 12-14 palette bank
/// * bit 15     priority
#[derive(Clone, Debug, Default)]
pub struct Tilemap {
    pub entries: Vec<u16>,
}

impl Tilemap {
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Copy screen entries into `vram` at byte offset `base` as u16 LE.
    pub fn write_to(&self, vram: &mut [u8], base: usize) -> Result<()> {
        for (i, &entry) in self.entries.iter().enumerate() {
            let off = base.checked_add(i * 2).context("tilemap offset overflow")?;
            let vram_len = vram.len();
            let dst = vram
                .get_mut(off..off + 2)
                .with_context(|| {
                    format!(
                        "tilemap entry {i} at vram+{off} out of bounds (len {})",
                        vram_len
                    )
                })?;
            dst.copy_from_slice(&entry.to_le_bytes());
        }
        Ok(())
    }
}

/// Palette colors in little-endian BGR555.
#[derive(Clone, Debug, Default)]
pub struct Palette {
    pub colors: Vec<u16>,
}

impl Palette {
    pub fn color_count(&self) -> usize {
        self.colors.len()
    }

    /// Copy colors into `pal` at halfword index `base`.
    pub fn write_to(&self, pal: &mut [u16], base: usize) -> Result<()> {
        for (i, &color) in self.colors.iter().enumerate() {
            let off = base.checked_add(i).context("palette base offset overflow")?;
            let pal_len = pal.len();
            *pal
                .get_mut(off)
                .with_context(|| {
                    format!(
                        "palette color {i} at pal+{off} out of bounds (len {})",
                        pal_len
                    )
                })? = color;
        }
        Ok(())
    }
}

/// 8-bit signed PCM sample, as stored in the game's sound bank.
#[derive(Clone, Debug)]
pub struct PcmSample {
    pub flags: u32,
    /// Playback rate field as stored (`Hz * 1024`).
    pub rate: u32,
    /// Effective sample rate in Hz (`rate / 1024`).
    pub rate_hz: f64,
    pub loop_start: u32,
    pub data: Vec<i8>,
}

/// One OAM entry (4 halfwords: attr0, attr1, attr2, attr3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OamEntry {
    pub attr0: u16,
    pub attr1: u16,
    pub attr2: u16,
    pub attr3: u16,
}

/// Copy OAM entries into `oam` at byte offset `base` (8 bytes per entry).
pub fn write_oam_entries(entries: &[OamEntry], oam: &mut [u8], base: usize) -> Result<()> {
    for (i, entry) in entries.iter().enumerate() {
        let off = base.checked_add(i * 8).context("OAM offset overflow")?;
        let oam_len = oam.len();
        let dst = oam
            .get_mut(off..off + 8)
            .with_context(|| {
                format!(
                    "OAM entry {i} at oam+{off} out of bounds (len {})",
                    oam_len
                )
            })?;
        dst.copy_from_slice(&[
            entry.attr0.to_le_bytes(),
            entry.attr1.to_le_bytes(),
            entry.attr2.to_le_bytes(),
            entry.attr3.to_le_bytes(),
        ].concat());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Bitfield accessors for tilemap (SCR) entries

pub mod scr {
    /// Tile index mask (bits 0-9).
    pub const TILE_MASK: u16 = 0x03FF;
    /// Horizontal flip (bit 10).
    pub const HFLIP: u16 = 0x0400;
    /// Vertical flip (bit 11).
    pub const VFLIP: u16 = 0x0800;
    /// Palette bank mask (bits 12-14).
    pub const PALETTE_MASK: u16 = 0x7000;
    /// Priority (bit 15).
    pub const PRIORITY: u16 = 0x8000;

    pub fn tile(entry: u16) -> u16 {
        entry & TILE_MASK
    }
    pub fn hflip(entry: u16) -> bool {
        entry & HFLIP != 0
    }
    pub fn vflip(entry: u16) -> bool {
        entry & VFLIP != 0
    }
    pub fn palette(entry: u16) -> u16 {
        (entry & PALETTE_MASK) >> 12
    }
    pub fn priority(entry: u16) -> bool {
        entry & PRIORITY != 0
    }

    pub fn make(tile: u16, hflip: bool, vflip: bool, palette: u16, priority: bool) -> u16 {
        (tile & TILE_MASK)
            | (u16::from(hflip) << 10)
            | (u16::from(vflip) << 11)
            | ((palette & 7) << 12)
            | (u16::from(priority) << 15)
    }
}

// ---------------------------------------------------------------------------
// Loading

/// Read the stored bytes for `asset` from `rom`, decompressing with MLZ when
/// the entry's compression flag says so.
///
/// On success the produced length equals `asset.size`.
pub fn load_blob(rom: &Rom, asset: &Asset) -> Result<Vec<u8>> {
    let off = rom
        .gba_to_off(asset.gba_addr)
        .with_context(|| format!("asset at {:08X} is not a cartridge address", asset.gba_addr))?;
    match asset.compression {
        Compression::Mlz => {
            let (data, consumed) = mlz::try_decompress_at(rom.data(), off).with_context(|| {
                format!(
                    "MLZ stream at {:08X} (after {} header bytes) does not terminate cleanly",
                    asset.gba_addr, off
                )
            })?;
            if data.len() != asset.size {
                bail!(
                    "asset at {:08X}: MLZ declared {} bytes but produced {} (consumed {consumed} source bytes)",
                    asset.gba_addr,
                    asset.size,
                    data.len()
                );
            }
            Ok(data)
        }
        Compression::None => {
            let end = off
                .checked_add(asset.size)
                .context("asset size overflow")?;
            let rom_len = rom.data().len();
            rom.data()
                .get(off..end)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "asset at {:08X}+{} out of bounds (len {})",
                        asset.gba_addr,
                        asset.size,
                        rom_len
                    )
                })
                .map(|b| b.to_vec())
        }
    }
}

/// Raw bytes with MLZ auto-detect.
///
/// When `asset.compression` is unset, tries MLZ first and falls back to raw
/// bytes if the stream does not terminate cleanly or its length disagrees
/// with the declared size (MLZ has no magic bytes, so the length check is
/// what keeps false positives out). When set, behaves like [`load_blob`].
pub fn load_blob_auto(rom: &Rom, asset: &Asset) -> Result<Vec<u8>> {
    match asset.compression {
        Compression::Mlz => load_blob(rom, asset),
        Compression::None => {
            let off = rom
                .gba_to_off(asset.gba_addr)
                .with_context(|| format!("asset at {:08X} is not a cartridge address", asset.gba_addr))?;
            if let Some((data, _)) = mlz::try_decompress_at(rom.data(), off) {
                if data.len() == asset.size {
                    return Ok(data);
                }
            }
            let end = off.checked_add(asset.size).context("asset size overflow")?;
            let rom_len = rom.data().len();
            rom.data()
                .get(off..end)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "asset at {:08X}+{} out of bounds (len {})",
                        asset.gba_addr,
                        asset.size,
                        rom_len
                    )
                })
                .map(|b| b.to_vec())
        }
    }
}

/// Decode 4bpp tiles for `asset` from `rom`.
pub fn load_tiles4bpp(rom: &Rom, asset: &Asset) -> Result<Tiles4bpp> {
    let data = load_blob(rom, asset)?;
    ensure!(
        data.len() % Tiles4bpp::BYTES_PER_TILE == 0,
        "4bpp asset at {:08X}: {} bytes is not a whole number of 32-byte tiles",
        asset.gba_addr,
        data.len()
    );
    Ok(Tiles4bpp { data })
}

/// Decode 8bpp tiles for `asset` from `rom`.
pub fn load_tiles8bpp(rom: &Rom, asset: &Asset) -> Result<Tiles8bpp> {
    let data = load_blob(rom, asset)?;
    ensure!(
        data.len() % Tiles8bpp::BYTES_PER_TILE == 0,
        "8bpp asset at {:08X}: {} bytes is not a whole number of 64-byte tiles",
        asset.gba_addr,
        data.len()
    );
    Ok(Tiles8bpp { data })
}

/// Decode a tilemap (array of SCR entries) for `asset` from `rom`.
pub fn load_tilemap(rom: &Rom, asset: &Asset) -> Result<Tilemap> {
    let data = load_blob(rom, asset)?;
    ensure!(
        data.len() % 2 == 0,
        "tilemap at {:08X}: {} bytes is not a whole number of u16 screen entries",
        asset.gba_addr,
        data.len()
    );
    let entries = data
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Ok(Tilemap { entries })
}

/// Decode a palette (array of BGR555 colors) for `asset` from `rom`.
pub fn load_palette(rom: &Rom, asset: &Asset) -> Result<Palette> {
    let data = load_blob(rom, asset)?;
    ensure!(
        data.len() % 2 == 0,
        "palette at {:08X}: {} bytes is not a whole number of BGR555 colors",
        asset.gba_addr,
        data.len()
    );
    let colors = data
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Ok(Palette { colors })
}

/// Decode an 8-bit signed PCM sample for `asset` from `rom`.
///
/// Expects the 16-byte sample header (flags, rate, loop start, length)
/// followed by signed 8-bit PCM data, per `mlss_rom::sample::Sample`.
pub fn load_pcm_sample(rom: &Rom, asset: &Asset) -> Result<PcmSample> {
    let off = rom
        .gba_to_off(asset.gba_addr)
        .with_context(|| format!("sample at {:08X} is not a cartridge address", asset.gba_addr))?;
    let sample = mlss_rom::sample::Sample::parse(rom.data(), off)
        .ok_or_else(|| {
            anyhow::anyhow!("sample at {:08X} is not a valid PCM sample", asset.gba_addr)
        })?;
    Ok(PcmSample {
        flags: sample.flags,
        rate: sample.rate,
        rate_hz: sample.rate_hz,
        loop_start: sample.loop_start,
        data: sample.data,
    })
}

/// Decode OAM entries for `asset` from `rom`.
pub fn load_oam_entries(rom: &Rom, asset: &Asset) -> Result<Vec<OamEntry>> {
    let data = load_blob(rom, asset)?;
    ensure!(
        data.len() % 8 == 0,
        "OAM asset at {:08X}: {} bytes is not a whole number of 8-byte entries",
        asset.gba_addr,
        data.len()
    );
    let entries = data
        .chunks_exact(8)
        .map(|c| OamEntry {
            attr0: u16::from_le_bytes([c[0], c[1]]),
            attr1: u16::from_le_bytes([c[2], c[3]]),
            attr2: u16::from_le_bytes([c[4], c[5]]),
            attr3: u16::from_le_bytes([c[6], c[7]]),
        })
        .collect();
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// VLE-encode a size the way the game writes it (stored = size - 1).
    fn vle_size(size: u32) -> Vec<u8> {
        let stored = size - 1;
        let low = (stored & 0x3F) as u8;
        let rest = stored >> 6;
        let cont = if rest == 0 {
            0
        } else if rest < 0x100 {
            1
        } else if rest < 0x10000 {
            2
        } else {
            3
        };
        let mut out = vec![low | (cont << 6)];
        for i in 0..cont {
            out.push((rest >> (8 * i)) as u8);
        }
        out
    }

    fn rom_with(bytes: &[u8]) -> Rom {
        // File offset 0 is GBA address 0x0800_0000, so bytes start there.
        Rom::from_bytes(bytes.to_vec())
    }

    #[test]
    fn load_mlz_asset() {
        // "abcabc": 3 literals then a back-reference of distance 3, count 3.
        let body = [0x82, b'a', b'b', b'c', 0x07, 0xFD, 0x7F, 0xFF];
        let mut stream = vle_size(6);
        stream.extend_from_slice(&body);
        let rom = rom_with(&stream);
        let asset = Asset::new(AssetKind::Tiles4bpp, 0x0800_0000, 6, Compression::Mlz, "");
        let data = load_blob(&rom, &asset).unwrap();
        assert_eq!(data, b"abcabc");
    }

    #[test]
    fn load_raw_asset() {
        let rom = rom_with(&[0x11, 0x22, 0x33, 0x44]);
        let asset = Asset::new(AssetKind::Palette, 0x0800_0000, 4, Compression::None, "");
        assert_eq!(load_blob(&rom, &asset).unwrap(), [0x11, 0x22, 0x33, 0x44]);
    }

    #[test]
    fn auto_detect_mlz() {
        let body = [0x82, b'a', b'b', b'c', 0x07, 0xFD, 0x7F, 0xFF];
        let mut stream = vle_size(6);
        stream.extend_from_slice(&body);
        let rom = rom_with(&stream);
        let asset = Asset::new(AssetKind::Tiles4bpp, 0x0800_0000, 6, Compression::None, "");
        assert_eq!(load_blob_auto(&rom, &asset).unwrap(), b"abcabc");
    }

    #[test]
    fn auto_detect_falls_back_to_raw() {
        // 6 bytes that do not terminate as MLZ: raw instead.
        let rom = rom_with(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
        let asset = Asset::new(AssetKind::Palette, 0x0800_0000, 6, Compression::None, "");
        assert_eq!(load_blob_auto(&rom, &asset).unwrap(), [0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
    }

    #[test]
    fn tiles4bpp_round_trip() {
        // 32 literal bytes (0x9F: n=31 -> 32 literals), then terminator.
        let mut body = vec![0x9F];
        body.extend(std::iter::repeat(0x11u8).take(32));
        body.extend_from_slice(&[0x7F, 0xFF]);
        let mut stream = vle_size(32);
        stream.extend_from_slice(&body);
        let rom = rom_with(&stream);
        let asset = Asset::new(AssetKind::Tiles4bpp, 0x0800_0000, 32, Compression::Mlz, "");
        let tiles = load_tiles4bpp(&rom, &asset).unwrap();
        assert_eq!(tiles.tile_count(), 1);
        assert_eq!(tiles.data, std::iter::repeat(0x11u8).take(32).collect::<Vec<_>>());
    }

    #[test]
    fn tilemap_parse_and_write() {
        let rom = rom_with(&[
            0x2C, 0x00, // entry 44
            0x01, 0x10, // entry 0x1001: tile 1, palette bank 1
            0xFF, 0xFF, // priority + hflip + vflip + tile 1023
        ]);
        let asset = Asset::new(AssetKind::Tilemap, 0x0800_0000, 6, Compression::None, "");
        let tm = load_tilemap(&rom, &asset).unwrap();
        assert_eq!(tm.entries, [44, 0x1001, 0xFFFF]);
        assert_eq!(scr::tile(tm.entries[1]), 1);
        assert!(!scr::hflip(tm.entries[1]));
        assert_eq!(scr::palette(tm.entries[1]), 1);
        assert!(scr::hflip(tm.entries[2]));
        assert!(scr::vflip(tm.entries[2]));
        assert_eq!(scr::tile(tm.entries[2]), 0x3FF);

        let mut vram = vec![0u8; 16];
        tm.write_to(&mut vram, 2).unwrap();
        assert_eq!(&vram[2..8], &[0x2C, 0x00, 0x01, 0x10, 0xFF, 0xFF]);
        assert!(tm.write_to(&mut vec![0u8; 2], 0).is_err());
    }

    #[test]
    fn palette_parse_and_write() {
        let rom = rom_with(&[0xDF, 0x62, 0x00, 0x00, 0xFF, 0x7F]);
        let asset = Asset::new(AssetKind::Palette, 0x0800_0000, 6, Compression::None, "");
        let pal = load_palette(&rom, &asset).unwrap();
        assert_eq!(pal.colors, [0x62DF, 0x0000, 0x7FFF]);

        let mut buffer = [0u16; 4];
        pal.write_to(&mut buffer, 1).unwrap();
        assert_eq!(buffer, [0, 0x62DF, 0x0000, 0x7FFF]);
    }

    #[test]
    fn oam_entries_parse_and_write() {
        let rom = rom_with(&[
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // entry 0
            0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // entry 1
        ]);
        let asset = Asset::new(AssetKind::Oam, 0x0800_0000, 16, Compression::None, "");
        let entries = load_oam_entries(&rom, &asset).unwrap();
        assert_eq!(
            entries,
            [
                OamEntry::default(),
                OamEntry {
                    attr0: 0xFFFF,
                    attr1: 0xFFFF,
                    attr2: 0xFFFF,
                    attr3: 0xFFFF,
                }
            ]
        );

        let mut oam = vec![0u8; 32];
        write_oam_entries(&entries, &mut oam, 8).unwrap();
        // entry 0 (all zero) lands at oam[8..16]; entry 1 (all 0xFF) at oam[16..24].
        assert_eq!(&oam[8..16], &[0u8; 8]);
        assert_eq!(&oam[16..24], &[0xFF; 8]);
        assert!(write_oam_entries(&entries, &mut vec![0u8; 4], 0).is_err());
    }

    #[test]
    fn out_of_bounds_is_rejected() {
        let rom = rom_with(&[0x11, 0x22]);
        let asset = Asset::new(AssetKind::Palette, 0x0800_0000, 4, Compression::None, "");
        assert!(load_blob(&rom, &asset).is_err());
    }
}
