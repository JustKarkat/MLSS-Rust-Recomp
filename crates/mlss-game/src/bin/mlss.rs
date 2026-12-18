//! The launcher: `mlss <rom.gba>` — verifies the ROM, runs the native game.
//!
//! Loop: update the active screen process at 60 Hz, render its LCDC state
//! through mlss-ppu, present in a window. This is the port's main loop —
//! the same shape as AgbMain's, but native.
//!
//! If a `pack/` directory with a `manifest.json` exists next to the ROM,
//! assets are loaded from the pack instead of the ROM (pack preferred over ROM).

use mlss_game::title_screen::{CompanyIntro, Next, TitleScreen};
use mlss_game::Lcdc;
use std::path::Path;

const W: usize = 240;
const H: usize = 160;
const FRAME_US: u64 = 1_000_000 / 60;

fn rgba_to_u32(rgba: &[u8]) -> u32 {
    // minifb wants 0xAARRGGBB.
    0xFF00_0000 | ((rgba[0] as u32) << 16) | ((rgba[1] as u32) << 8) | (rgba[2] as u32)
}

enum Screen<'a> {
    Intro(CompanyIntro<'a>),
    Title(TitleScreen<'a>),
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: mlss <rom.gba> [--frames N]");
        std::process::exit(2);
    }
    let rom_path = &args[1];
    let rom = std::fs::read(rom_path)?;
    let frame_cap = args
        .windows(2)
        .find(|w| w[0] == "--frames")
        .and_then(|w| w[1].parse::<u64>().ok());

    // Prefer ripped asset pack over ROM when available.
    let pack_path = Path::new("pack");
    let asset_pack = if pack_path.join("manifest.json").exists() {
        eprintln!("Loading asset pack from pack/");
        Some(mlss_game::AssetPack::load(&pack_path.join("manifest.json"))?)
    } else {
        None
    };

    // AgbMain init → CompanyIntro (the ported boot intro).
    let mut lcdc = Lcdc::new();
    let mut screen = Screen::Intro(CompanyIntro::new(&rom, asset_pack.as_ref(), &mut lcdc));

    let mut frame = vec![0u8; W * H * 4];
    let mut buf = vec![0u32; W * H];

    let run_headless = frame_cap.is_some();
    let mut window = if run_headless {
        None
    } else {
        use minifb::{Window, WindowOptions};
        let mut win = Window::new(
            "Mario & Luigi: Superstar Saga — native recomp",
            W,
            H,
            WindowOptions::default(),
        )?;
        win.set_target_fps(60);
        Some(win)
    };

    let mut t0 = std::time::Instant::now();
    let mut n: u64 = 0;
    let mut prev_keys: u16 = 0; // Previous frame's key state, for edge detection
    loop {
        // Input (windowed only; headless runs without input).
        if let Some(win) = &mut window {
            win.update_with_buffer(&buf, W, H)?;
            let down = |k: minifb::Key| win.is_key_down(k);
            let mut down_bits = 0u16;
            if down(minifb::Key::Z) {
                down_bits |= mlss_game::title_screen::KEY_A;
            }
            if down(minifb::Key::X) {
                down_bits |= mlss_game::title_screen::KEY_B;
            }
            if down(minifb::Key::Enter) {
                down_bits |= mlss_game::title_screen::KEY_START;
            }
            if down(minifb::Key::Up) {
                down_bits |= mlss_game::title_screen::KEY_UP;
            }
            if down(minifb::Key::Down) {
                down_bits |= mlss_game::title_screen::KEY_DOWN;
            }
            // Edge-triggered input: pressed = down & ~prev (GBA behavior)
            let pressed = down_bits & !prev_keys;
            prev_keys = down_bits;
            match &mut screen {
                Screen::Intro(intro) => intro.raw_input_pressed = pressed,
                // The title runs the GBA key-repeat pipeline (held keys
                // re-trigger every 2 frames after a 10-frame delay).
                Screen::Title(title) => title.set_raw_input_held(down_bits),
            }
            if win.is_key_down(minifb::Key::Escape) {
                break;
            }
        }

        match &mut screen {
            Screen::Intro(intro) => match intro.update(&mut lcdc) {
                Next::TitleScreen => {
                    screen = Screen::Title(TitleScreen::new(
                        &rom,
                        asset_pack.as_ref(),
                        &mut lcdc,
                    ));
                }
                Next::KeepGoing => {}
            },
            Screen::Title(title) => {
                title.update(&mut lcdc);
            }
        }

        match &screen {
            // The title screen DMA-scrolls BG1 per scanline (sky parallax).
            Screen::Title(title) => mlss_ppu::render_frame_hofs(
                &lcdc.io,
                &lcdc.pal,
                &lcdc.vram,
                &lcdc.oam,
                &mut frame,
                &title.sky_line_scroll,
            ),
            _ => mlss_ppu::render_frame(&lcdc.io, &lcdc.pal, &lcdc.vram, &lcdc.oam, &mut frame),
        }
        for (dst, px) in buf.iter_mut().zip(frame.chunks_exact(4)) {
            *dst = rgba_to_u32(px);
        }

        if let Some(cap) = frame_cap {
            if n == cap {
                let out = format!("shot_{n:04}.png");
                let file = std::io::BufWriter::new(std::fs::File::create(&out)?);
                let mut enc = png::Encoder::new(file, W as u32, H as u32);
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                let mut w = enc.write_header()?;
                w.write_image_data(&frame)?;
                eprintln!("headless: saved {out} at frame {n}");
                break;
            }
        }

        n += 1;
        if run_headless {
            let elapsed = t0.elapsed().as_micros() as u64;
            if elapsed < FRAME_US {
                std::thread::sleep(std::time::Duration::from_micros(FRAME_US - elapsed));
            }
            t0 = std::time::Instant::now();
        }
    }
    Ok(())
}
