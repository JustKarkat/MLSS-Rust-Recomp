//! Run the ported CompanyIntro state machine frame-by-frame against the real
//! ROM assets and screenshot key beats: the Nintendo logo reveal (post-flash,
//! state 2), and the AlphaDream logo (state 4/5).

use mlss_game::title_screen::{CompanyIntro, Next, ScState, TitleScreen, KEY_START};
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
    let dir = args.get(2).cloned().unwrap_or_else(|| "/tmp/intro".into());
    std::fs::create_dir_all(&dir)?;

    let mut lcdc = Lcdc::new();
    let mut intro = CompanyIntro::new(&rom, None, &mut lcdc);

    let mut frame = vec![0u8; 240 * 160 * 4];
    let mut frames = 0u32;
    let mut landed = false;
    fn shot(dir: &str, f: &Lcdc, frame: &mut [u8], tag: &str) {
        mlss_ppu::render_frame(&f.io, &f.pal, &f.vram, &f.oam, frame);
        let p = format!("{dir}/{tag}.png");
        write_png(&p, frame).unwrap();
        eprintln!("wrote {p}");
    }

    // Beat 1: first frame after load (logo below the fold, VOFFS=99).
    mlss_ppu::render_frame(&lcdc.io, &lcdc.pal, &lcdc.vram, &lcdc.oam, &mut frame);
    write_png(&format!("{dir}/000_construction.png"), &frame)?;

    loop {
        intro.raw_input_pressed = 0;
        match intro.update(&mut lcdc) {
            Next::TitleScreen => break,
            Next::KeepGoing => {}
        }
        frames += 1;
        let in_state = intro.state;
        let b = intro.brightness;

        // Landmarks, mirroring the original's timeline:
        if in_state == 0 && intro.vertical_offset <= 0 && b == 16 {
            shot(&dir, &lcdc, &mut frame, "010_state0_bottomed");
        }
        if in_state == 2 && b == 99 {
            shot(&dir, &lcdc, &mut frame, "020_nintendo_logo_holding");
        }
        // The plumbers hit the ground: sprite_change to bank-0 ids 13/14,
        // landing animation (plays once, then stops).
        if !landed && intro.flags == 0 {
            landed = true;
            shot(&dir, &lcdc, &mut frame, "022_plumbers_landed");
        }
        if in_state == 2 && b == 80 {
            shot(&dir, &lcdc, &mut frame, "021_nintendo_chime");
        }
        if in_state == 3 && b == 8 {
            shot(&dir, &lcdc, &mut frame, "030_fading_to_white");
        }
        if in_state == 4 && b == 15 {
            shot(&dir, &lcdc, &mut frame, "040_alphadream_revealed");
        }
        if frames > 2000 {
            anyhow::bail!("intro never finished");
        }
    }
    eprintln!("intro finished after {frames} frames");

    // --- TitleScreen ---
    let mut title = TitleScreen::new(&rom, None, &mut lcdc);
    let mut tframes = 0u32;
    let mut cap = [false; 5]; // suitcase, ml, ss, license, press_start
    let mut skip_pressed = false;
    loop {
        title.raw_input_pressed = 0;
        let tstate = title.state as u8;

        // Beat detection on the pre-update state (each fires once).
        if !cap[0] && tstate == 1 && title.states[0] == ScState::OpenWait as i8 {
            shot(&dir, &lcdc, &mut frame, "100_suitcase_landed");
            cap[0] = true;
        }
        if !cap[1] && tstate == 1 && title.states[1] == 0 {
            shot(&dir, &lcdc, &mut frame, "110_ml_text_zoom_start");
            cap[1] = true;
        }
        if !cap[2] && tstate == 1 && title.states[2] == 0 {
            shot(&dir, &lcdc, &mut frame, "120_ss_text");
            cap[2] = true;
        }
        if !cap[3] && tstate == 1 && title.states[3] == 0 {
            shot(&dir, &lcdc, &mut frame, "130_license_text");
            cap[3] = true;
        }
        if !cap[4] && tstate == 3 {
            shot(&dir, &lcdc, &mut frame, "140_press_start_show");
            cap[4] = true;
        }

        // Auto-skip the suitcase animation once the license text has appeared,
        // mirroring a player pressing Start (headless has no input).
        if !skip_pressed && tstate == 1 && title.timer > 70 {
            title.raw_input_pressed = KEY_START;
            skip_pressed = true;
        }

        match title.update(&mut lcdc) {
            Next::TitleScreen => break,
            Next::KeepGoing => {}
        }
        tframes += 1;
        if tframes > 2000 {
            anyhow::bail!("title never settled");
        }
        if cap.iter().all(|&c| c) && tframes > 30 {
            break;
        }
    }
    eprintln!("title settled after {tframes} frames");
    Ok(())
}
