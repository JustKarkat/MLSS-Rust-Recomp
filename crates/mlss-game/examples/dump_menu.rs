//! Screenshot the post-start flow: press START at press-start, capture the
//! suitcase slide/bump-open, the bean throw, each menu row reveal, game
//! select, a selection change, and the fade-out.
use mlss_game::title_screen::{CompanyIntro, Next, TitleScreen, KEY_A, KEY_START, KEY_DOWN};
use mlss_game::Lcdc;
use mlss_ppu::render_frame_hofs;

fn main() {
    let rom = std::fs::read("/home/joshuashearussell/Downloads/Mario & Luigi - Superstar Saga (USA)/Mario & Luigi - Superstar Saga (USA).gba").unwrap();
    let mut lcdc = Lcdc::new();
    let mut intro = CompanyIntro::new(&rom, None, &mut lcdc);
    loop {
        match intro.update(&mut lcdc) {
            Next::TitleScreen => break,
            Next::KeepGoing => {}
        }
    }
    let mut title = TitleScreen::new(&rom, None, &mut lcdc);
    let mut skip_pressed = false;
    let mut start_pressed = false;
    let mut down_pressed = false;
    let mut down_at = 0u32;
    let mut a_pressed = false;
    let mut cap = [false; 8];
    let mut t = 0u32;
    loop {
        title.raw_input_pressed = 0;
        // 1: skip the suitcase animation; 2: confirm press-start; 3: move the
        // selection down; 4: confirm the menu (fade out).
        let s = title.state as u8;
        if !skip_pressed && s == 1 && title.timer > 70 {
            title.raw_input_pressed = KEY_START;
            skip_pressed = true;
        }
        if !start_pressed && s == 3 {
            title.raw_input_pressed = KEY_START;
            start_pressed = true;
        }
        if start_pressed && !down_pressed && s == 5 && t % 5 == 0 {
            title.raw_input_pressed = KEY_DOWN;
            down_pressed = true;
            down_at = t;
        }
        if down_pressed && !a_pressed && s == 5 && t > down_at + 5 {
            title.raw_input_pressed = KEY_A;
            a_pressed = true;
        }

        match title.update(&mut lcdc) {
            Next::TitleScreen => break,
            Next::KeepGoing => {}
        }
        t += 1;

        let mut shot = |name: &str| {
            let mut frame = vec![0u8; 240 * 160 * 4];
            render_frame_hofs(
                &lcdc.io,
                &lcdc.pal,
                &lcdc.vram,
                &lcdc.oam,
                &mut frame,
                &title.sky_line_scroll,
            );
            let path = format!(
                "/home/joshuashearussell/Documents/Experiments/mlss-rs/docs/screenshots/menu_beats/{name}.png"
            );
            let file = std::fs::File::create(&path).unwrap();
            let mut enc = png::Encoder::new(file, 240, 160);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&frame).unwrap();
            eprintln!("wrote {path}");
        };
        let state = title.state as u8;
        // Slide/bump phases keyed off the suitcase item state (6/7) and timer.
        if !cap[0] && state == 4 && title.states[0] == 6 {
            shot("200_slide_left");
            cap[0] = true;
        }
        if !cap[1] && state == 4 && title.states[0] == 7 && title.timer == 16 {
            shot("210_bean_spawned");
            cap[1] = true;
        }
        if !cap[2] && state == 4 && title.states[5] == 1 && title.sprite_idx == 1 {
            shot("220_bean_row3");
            cap[2] = true;
        }
        if !cap[3] && state == 4 && title.states[5] == 1 && title.sprite_idx == 0 {
            shot("230_bean_row1");
            cap[3] = true;
        }
        if !cap[4] && state == 4 && title.states[5] == 2 {
            shot("240_bean_landed_visual");
            cap[4] = true;
        }
        if !cap[5] && state == 5 && t % 2 == 0 {
            shot("250_game_select");
            cap[5] = true;
        }
        if !cap[6] && down_pressed && state == 5 && t > down_at {
            shot("260_selection_moved");
            cap[6] = true;
        }
        if !cap[7] && a_pressed && title.brightness < 8 && state == 6 {
            shot("270_fade_out");
            cap[7] = true;
        }
        if t > 3000 {
            eprintln!("ran too long");
            break;
        }
        if cap.iter().all(|&c| c) {
            break;
        }
    }
    eprintln!("done at frame {t}");
}
