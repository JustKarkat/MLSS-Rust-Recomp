//! Smoke example: load real MLSS assets from the ROM on disk.
//!
//! Usage:
//!   cargo run -p mlss-gba --example rip_rom_assets \
//!       [/path/to/Mario & Luigi - Superstar Saga (USA).gba] \
//!       [path/to/pack/manifest.json] [output dir]
//!
//! Defaults to the known ROM and `pack/manifest.json` relative to the
//! workspace root. Decodes a handful of title-screen assets and a sound
//! sample, cross-checks against the ripped `pack/` files, and writes decoded
//! blobs to the output dir (default `./mlss-rip-out`).

use mlss_gba::Rom;
use std::env;
use std::fs;
use std::path::PathBuf;

const DEFAULT_ROM: &str = "/mnt/8tb/My Retro Games/GBA/Mario & Luigi - Superstar Saga (USA).gba";
const DEFAULT_MANIFEST: &str = "../../pack/manifest.json";

fn main() {
    let args: Vec<String> = env::args().collect();
    let rom_path = args.get(1).map(PathBuf::from).unwrap_or_else(default_rom);
    let manifest_path = args
        .get(2)
        .map(PathBuf::from)
        .unwrap_or_else(default_manifest);
    let out_dir = args
        .get(3)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("mlss-rip-out"));

    fs::create_dir_all(&out_dir).expect("create output dir");

    let rom = Rom::from_path(&rom_path).expect("read ROM");
    eprintln!("ROM: {} bytes", rom.len());

    let table = mlss_gba::AssetTable::from_manifest_file(&manifest_path)
        .expect("read pack/manifest.json");
    eprintln!("manifest entries: {}", table.entries().len());

    // --- title screen palette (raw BGR555) ---
    let pal = find_by_label(&table, "nintendo_logo.pal");
    let palette = mlss_gba::load_palette(&rom, pal).expect("nintendo_logo.pal");
    let pack_root = manifest_path.parent().expect("manifest has a parent dir");
    let expected = fs::read(pack_root.join("title_screen/nintendo_logo.pal"));
    if let Ok(expected) = expected {
        let bytes: Vec<u8> = palette.colors.iter().flat_map(|c| c.to_le_bytes()).collect();
        eprintln!("palette matches pack file: {}", bytes == expected);
    }
    stage_palette(&palette);

    // --- title screen tiles (MLZ-compressed 4bpp) ---
    let tile = find_by_label(&table, "nintendo_logo.4bpp.png");
    let tiles = mlss_gba::load_tiles4bpp(&rom, tile).expect("nintendo_logo.4bpp");
    eprintln!(
        "tiles: {} tiles = {} bytes (declared {})",
        tiles.tile_count(),
        tiles.data.len(),
        tile.size
    );
    assert_eq!(tiles.data.len(), tile.size);
    fs::write(out_dir.join("nintendo_logo.4bpp.dec"), &tiles.data).unwrap();

    // stage tiles into BG VRAM the way the PPU expects them
    let mut vram = vec![0u8; 0x4000]; // one 16 KiB BG char block
    tiles.write_to(&mut vram, 0).unwrap();

    // --- title screen tilemap (raw SCR entries) ---
    let tm = find_by_label(&table, "nintendo_logo_tilemap.bin");
    let tilemap = mlss_gba::load_tilemap(&rom, tm).expect("nintendo_logo_tilemap.bin");
    eprintln!("tilemap: {} SCR entries", tilemap.entry_count());
    fs::write(
        out_dir.join("nintendo_logo_tilemap.dec"),
        &tilemap.entries.iter().flat_map(|e| e.to_le_bytes()).collect::<Vec<_>>(),
    )
    .unwrap();

    // --- sound sample (raw 8-bit PCM + 16-byte header) ---
    let snd = find_by_label(&table, "sample_000.wav");
    let sample = mlss_gba::load_pcm_sample(&rom, snd).expect("sample_000.wav");
    eprintln!(
        "sample_000: {:.0} Hz, {} bytes PCM, loop_start={}, flags={:08X}",
        sample.rate_hz,
        sample.data.len(),
        sample.loop_start,
        sample.flags
    );
    fs::write(
        out_dir.join("sample_000.pcm"),
        sample
            .data
            .iter()
            .map(|b| (*b as i8) as u8)
            .collect::<Vec<_>>(),
    )
    .unwrap();

    eprintln!("wrote decoded assets to {:?}", out_dir);
    eprintln!("OK");
}

fn default_rom() -> PathBuf {
    PathBuf::from(DEFAULT_ROM)
}

fn default_manifest() -> PathBuf {
    PathBuf::from(
        env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string()),
    )
    .join(DEFAULT_MANIFEST)
}

fn find_by_label<'a>(table: &'a mlss_gba::AssetTable, needle: &str) -> &'a mlss_gba::Asset {
    table
        .entries()
        .iter()
        .find(|e| e.label.contains(needle))
        .unwrap_or_else(|| panic!("no manifest entry containing {needle:?}"))
}

fn stage_palette(palette: &mlss_gba::Palette) {
    // Stage into the 256-entry BG palette RAM the PPU reads (mlss_ppu).
    let mut pal_ram = [0u16; 256];
    palette.write_to(&mut pal_ram, 0).unwrap();
    eprintln!(
        "first BG palette colors: {:04X} {:04X} {:04X}",
        pal_ram[0], pal_ram[1], pal_ram[2]
    );
    assert!(palette.colors.len() <= 256);
}
