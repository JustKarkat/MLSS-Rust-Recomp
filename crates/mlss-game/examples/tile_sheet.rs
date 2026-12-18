//! Render the decoded logo tile sheet (49 tiles, 7 per row) as PNG.
use mlss_game::Lcdc;

fn write_png(path: &str, frame: &[u8]) -> anyhow::Result<()> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, 240, 160);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header()?;
    writer.write_image_data(frame)?;
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let rom = std::fs::read(&args[1])?;
    let stream_off = usize::from_str_radix(args[2].trim_start_matches("0x"), 16)?;
    let out_png = args[3].clone();

    let stream = &rom[stream_off..];
    let mut tiles = Vec::new();
    mlss_rom::decompress(stream, &mut tiles)?;
    eprintln!("decoded {}B = {} tiles of 32B", tiles.len(), tiles.len() / 32);

    let mut g = Lcdc::new();
    let base = usize::from(std::env::args().nth(4).map_or(0u16, |a| {
        ((u16::from_str_radix(&a, 16).unwrap() & 0x3) << 14)
    }));
    eprintln!("tiles -> VRAM 0x{base:04X}");
    g.vram[base..base + tiles.len()].copy_from_slice(&tiles);
    // identity map: tile N at map cell N (4bpp, bank 0)
    for se in 0..(32 * 20) {
        let addr: u32 = 0xE000 + se * 2;
        let v: u16 = se as u16;
        g.vram[addr as usize..addr as usize + 2].copy_from_slice(&v.to_le_bytes());
    }
    // gray ramp for all 16 colors
    for i in 0..16usize {
        let c = (i * 15) as u16;
        let v: u16 = c | (c << 5) | (c << 10);
        g.pal[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
    }
    // BG0CNT: charbase (arg 4 or 0), screenbase 28; mode 0 + BG0
    let cb = std::env::args().nth(4).map_or(0u16, |a| {
        (((u16::from_str_radix(&a, 16).unwrap() & 0x3) as u16) << 2)
    });
    eprintln!("charbase field = {cb}");
    g.io[0x008..0x00A].copy_from_slice(&((cb) | ((28u16) << 8)).to_le_bytes());
    g.set_dispcnt(0x0101);

    let mut frame = vec![0u8; 240 * 160 * 4];
    mlss_ppu::render_frame(&g.io, &g.pal, &g.vram, &g.oam, &mut frame);
    write_png(&out_png, &frame)?;
    eprintln!("wrote {out_png}");
    Ok(())
}
