//! Vertical slice: decompress the Nintendo-logo tiles straight from the ROM,
//! stage them in the LCDC buffers exactly as `CompanyIntro` does, and render
//! one frame through mlss-ppu. This is the native port's "hello world".
//!
//! Usage: render_logo <rom> <tiles_addr_hex> <out.png>

use mlss_game::Game;

fn write_png(path: &str, frame: &[u8]) -> anyhow::Result<()> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, 240, 160);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header()?;
    writer.write_image_data(frame)?;
    Ok(())
}

// Asset addresses from the decomp's assets.json ('us' ROM offsets).
// Usage: render_logo <rom> <tiles_addr> <out.png> [tilemap_addr] [pal_addr]
const NINTENDO_LOGO_TILEMAP: usize = 0x3A2F98; // -> BG_SCREEN_ADDR(28)
const NINTENDO_LOGO_PAL: usize = 0x3A3498; // -> BG palette (32B = 16 colors)

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let rom = std::fs::read(&args[1])?;
    let stream_off = usize::from_str_radix(args[2].trim_start_matches("0x"), 16)?;
    let out_png = args[3].clone();

    // gDecompress(dNintendoLogoTiles, cgdw) — native equivalent:
    let stream = &rom[stream_off..];
    let declared = mlss_rom::decompressed_size(stream).ok_or(anyhow::anyhow!("bad header"))?;
    let mut tiles = Vec::new();
    let used = mlss_rom::decompress(stream, &mut tiles)?;
    eprintln!(
        "logo tiles: declared {declared}B, produced {}B, consumed {used}B",
        tiles.len()
    );
    anyhow::ensure!(tiles.len() == declared as usize, "size mismatch");

    let mut g = Game::new();

    // CpuFastCopy(cgdw, BG_CHAR_ADDR(2), size) — char blocks are 16 KiB:
    // block 2 = VRAM 0x8000.
    g.lcdc.vram[0x8000..0x8000 + tiles.len()].copy_from_slice(&tiles);

    // CpuFastCopy(dNintendoLogoTilemap, BG_SCREEN_ADDR(28), sizeof(tilemap))
    let tm = args
        .get(4)
        .map_or(Ok(NINTENDO_LOGO_TILEMAP), |a| usize::from_str_radix(a.trim_start_matches("0x"), 16))?;
    let pal = args
        .get(5)
        .map_or(Ok(NINTENDO_LOGO_PAL), |a| usize::from_str_radix(a.trim_start_matches("0x"), 16))?;
    let tilemap = &rom[tm..tm + 1280];
    g.lcdc.vram[0xE000..0xE000 + 1280].copy_from_slice(tilemap);

    // CpuFastCopy(dNintendoLogoPalette, BUFFER_BG_PLTT, sizeof(palette))
    g.lcdc.pal[0..32].copy_from_slice(&rom[pal..pal + 32]);

    // BUFFER_REG_BG0CNT = CHARBASE(2) | SCREENBASE(28); scroll 0.
    g.lcdc.io[0x008..0x00A]
        .copy_from_slice(&((0x0008u16) | ((28u16) << 8)).to_le_bytes()); // CHARBASE(2) | SCREENBASE(28)
    g.lcdc.io[0x010..0x012].copy_from_slice(&0u16.to_le_bytes());
    g.lcdc.io[0x012..0x014].copy_from_slice(&0u16.to_le_bytes());

    // BUFFER_REG_DISPCNT = MODE_0 | BG0_ON.
    g.lcdc.set_dispcnt(0x0100); // MODE_0 (no mode bits) | BG0_ON

    // Diagnostics.
    eprintln!(
        "dispcnt=0x{:04X} bg0cnt=0x{:04X}",
        g.lcdc.dispcnt(),
        u16::from_le_bytes([g.lcdc.io[8], g.lcdc.io[9]])
    );
    let se: Vec<u16> = (0..6)
        .map(|i| u16::from_le_bytes([g.lcdc.vram[0xE000 + i * 2], g.lcdc.vram[0xE001 + i * 2]]))
        .collect();
    let se2: Vec<u16> = (0..4)
        .map(|i| {
            let cell = 8 * 32 + 7 + i; // logo row 8, col 7+
            u16::from_le_bytes([g.lcdc.vram[0xE000 + cell * 2], g.lcdc.vram[0xE001 + cell * 2]])
        })
        .collect();
    eprintln!("map head={se:X?} logo-row cells={se2:X?}");
    eprintln!("pal[0..8] = {:02X?}", &g.lcdc.pal[0..8]);

    // Render.
    let mut frame = vec![0u8; 240 * 160 * 4];
    mlss_ppu::render_frame(&g.lcdc.io, &g.lcdc.pal, &g.lcdc.vram, &g.lcdc.oam, &mut frame);
    write_png(&out_png, &frame)?;
    eprintln!("wrote {out_png}");
    Ok(())
}
