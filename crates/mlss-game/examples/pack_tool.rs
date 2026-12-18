//! Pack tool: rips all assets from the ROM, decompresses MLZ streams, and writes
//! them to `pack/` with a manifest mapping ROM addresses to pack file names.
//!
//! Usage: pack_tool <rom.gba> <assets.json> <pack_dir>
//!
//! Reads each asset from assets.json, decompresses MLZ streams from the ROM,
//! writes decompressed blobs to pack/<path>, and writes pack/manifest.json
//! mapping ROM addresses to pack file names.

use std::fs;
use std::path::Path;

#[derive(serde::Deserialize)]
struct AssetEntry {
    path: String,
    addr: serde_json::Value,
    size: usize,
    #[serde(default)]
    compressed: bool,
    #[serde(default)]
    width: usize,
    #[serde(default)]
    palette: Option<String>,
}

#[derive(serde::Serialize)]
struct PackEntry {
    rom_addr: u32,
    file: String,
    size: usize,
}

#[derive(serde::Serialize)]
struct PackManifest {
    assets: Vec<PackEntry>,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        eprintln!("usage: pack_tool <rom.gba> <assets.json> <pack_dir>");
        std::process::exit(2);
    }
    let rom_path = &args[1];
    let assets_path = &args[2];
    let pack_dir = Path::new(&args[3]);

    let rom = std::fs::read(rom_path).expect("failed to read ROM");
    let assets_text = std::fs::read_to_string(assets_path)
        .expect("failed to read assets.json");
    let assets: Vec<AssetEntry> = serde_json::from_str(&assets_text)
        .expect("failed to parse assets.json");

    fs::create_dir_all(pack_dir).expect("failed to create pack directory");

    let mut pack_entries = Vec::new();

    for asset in assets.into_iter() {
        let addr_str = asset.addr.get("us")
            .and_then(|v| v.as_str())
            .expect("asset missing addr.us");
        let addr = u32::from_str_radix(addr_str.trim_start_matches("0x"), 16)
            .expect("invalid addr.us");
        let rom_off = addr - 0x0800_0000;

        let stream = &rom[rom_off as usize..];
        let mut data = Vec::new();

        if asset.compressed {
            let used = mlss_rom::decompress(stream, &mut data)
                .unwrap_or_else(|e| panic!("MLZ decode of asset {} at 0x{:08X} failed: {}", asset.path, addr, e));
            assert!(used > 0, "decompressed 0 bytes for {}", asset.path);
        } else {
            let size = asset.size;
            data.extend_from_slice(&stream[..size]);
        }

        if data.len() != asset.size {
            eprintln!(
                "WARNING: asset {}: expected {} bytes (stored), got {} bytes (decompressed)",
                asset.path, asset.size, data.len()
            );
        }

        let out_path = pack_dir.join(&asset.path);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).ok();
        }
        std::fs::write(&out_path, &data).unwrap_or_else(|e| {
            panic!("failed to write {}: {}", asset.path, e);
        });

        pack_entries.push(PackEntry {
            rom_addr: addr,
            file: asset.path.clone(),
            size: data.len(),
        });

        eprintln!("ripped {} ({} bytes) from 0x{:08X}", asset.path, data.len(), addr);
    }

    let entry_count = pack_entries.len();
    let manifest = PackManifest { assets: pack_entries };
    let manifest_path = pack_dir.join("manifest.json");
    let manifest_text = serde_json::to_string_pretty(&manifest).unwrap();
    std::fs::write(&manifest_path, manifest_text).unwrap();
    eprintln!("wrote {} with {} assets", manifest_path.display(), entry_count);
}
