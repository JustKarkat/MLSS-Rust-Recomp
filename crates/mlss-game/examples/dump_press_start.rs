use mlss_game::title_screen::{CompanyIntro, Next, TitleScreen, KEY_START};
use mlss_game::Lcdc;
use mlss_ppu::render_frame_hofs;

fn main() {
    let rom = std::fs::read("/home/joshuashearussell/Downloads/Mario & Luigi - Superstar Saga (USA)/Mario & Luigi - Superstar Saga (USA).gba").unwrap();
    let mut lcdc = Lcdc::new();
    let mut intro = CompanyIntro::new(&rom, None, &mut lcdc);
    // Run intro to handoff
    loop {
        match intro.update(&mut lcdc) {
            Next::TitleScreen => break,
            Next::KeepGoing => {}
        }
    }
    let mut title = TitleScreen::new(&rom, None, &mut lcdc);
    let mut tframes = 0u32;
    let mut skip_pressed = false;
    let mut cap = [false; 6];
    loop {
        title.raw_input_pressed = 0;
        if !skip_pressed && title.state as u8 == 1 && title.timer > 70 {
            title.raw_input_pressed = KEY_START;
            skip_pressed = true;
        }
        match title.update(&mut lcdc) {
            Next::TitleScreen => break,
            Next::KeepGoing => {}
        }
        tframes += 1;
        if !cap[0] && title.state as u8 == 1 && title.states[0] == 4 && title.timer == 0 {
            capture(&title, &lcdc, "100_suitcase_landed");
            cap[0] = true;
        }
        // ML text zoom start (capture a few frames in, after BG2 renders)
        if !cap[1] && title.state as u8 == 1 && title.states[1] == 0 && title.timer > 5 {
            capture(&title, &lcdc, "110_ml_text_zoom_start");
            cap[1] = true;
        }
        if !cap[2] && title.state as u8 == 1 && title.states[2] == 0 && title.timer > 32 {
            capture(&title, &lcdc, "120_ss_text");
            cap[2] = true;
        }
        if !cap[3] && title.state as u8 == 1 && title.states[3] == 0 && title.timer > 64 {
            capture(&title, &lcdc, "130_license_text");
            cap[3] = true;
        }
        if !cap[4] && title.state as u8 == 2 && title.brightness < 20 {
            capture(&title, &lcdc, "140_press_start_show");
            cap[4] = true;
        }
        // 60 frames after press-start shows: sky bands shift at different
        // speeds (band0 -0x40, band1 -0x80, band2 -0x40, band3 -0x20, band4 0).
        if !cap[5] && cap[4] && tframes % 60 == 0 && tframes > 100 {
            capture(&title, &lcdc, "150_sky_parallax_check");
            // Same frame with OBJs disabled: isolates BG-only content.
            let mut io = lcdc.io;
            let d = u16::from_le_bytes([io[0], io[1]]) & !0x1000;
            io[0..2].copy_from_slice(&d.to_le_bytes());
            let lcdc_no_obj = mlss_game::Lcdc {
                pal: lcdc.pal,
                vram: lcdc.vram,
                oam: lcdc.oam,
                io,
            };
            capture(&title, &lcdc_no_obj, "160_bg_only");
            cap[5] = true;
        }
        if tframes > 2000 {
            eprintln!("title ran too long");
            break;
        }
    }
    eprintln!("done after {tframes} frames");
}

fn capture(title: &TitleScreen, lcdc: &Lcdc, name: &str) {
    let mut frame = vec![0u8; 240 * 160 * 4];
    render_frame_hofs(
        &lcdc.io,
        &lcdc.pal,
        &lcdc.vram,
        &lcdc.oam,
        &mut frame,
        &title.sky_line_scroll,
    );
    let path = format!("/home/joshuashearussell/Documents/Experiments/mlss-rs/docs/screenshots/intro_beats/{name}.png");
    let file = std::fs::File::create(&path).unwrap();
    let mut enc = png::Encoder::new(file, 240, 160);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().unwrap();
    w.write_image_data(&frame).unwrap();
    eprintln!("wrote {path}");
}
