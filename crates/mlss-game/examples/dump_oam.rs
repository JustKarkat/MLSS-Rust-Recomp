use mlss_game::title_screen::{CompanyIntro, Next, ScState, TitleScreen, KEY_START};
use mlss_game::Lcdc;

fn main() {
    let rom = std::fs::read("/home/joshuashearussell/Downloads/Mario & Luigi - Superstar Saga (USA)/Mario & Luigi - Superstar Saga (USA).gba").unwrap();
    let mut lcdc = Lcdc::new();
    let mut intro = CompanyIntro::new(&rom, None, &mut lcdc);
    // Run intro to handoff.
    loop {
        match intro.update(&mut lcdc) { Next::TitleScreen => break, Next::KeepGoing => {} }
    }
    let mut title = TitleScreen::new(&rom, None, &mut lcdc);
    let mut tframes = 0u32;
    let mut skip_pressed = false;
    loop {
        title.raw_input_pressed = 0;
        let tstate = title.state as u8;
        let b = title.brightness;
        if !skip_pressed && tstate == 1 && title.timer > 70 {
            title.raw_input_pressed = KEY_START;
            skip_pressed = true;
            eprintln!("frame {tframes}: skipping suitcase anim at timer={}, state={}", title.timer, tstate);
        }
        match title.update(&mut lcdc) {
            Next::TitleScreen => break,
            Next::KeepGoing => {}
        }
        tframes += 1;
        // Log state transitions
        if tframes % 30 == 0 {
            eprintln!("frame {tframes}: state={} brightness={} suitcase_state={} ml_text_progression={} ml_scale={} ss_state={} license_state={}",
                tstate, b, title.states[0], title.ml_text_progression, title.ml_text_scale_x,
                title.states[2], title.states[3]);
        }
        if tstate == 3 && b < 30 {
            // PressStartWait: dump OAM.
            eprintln!("\n=== OAM at PressStartWait (frame {tframes}, brightness {b}) ===");
            let mut count = 0;
            for i in 0..128 {
                let a0 = u16::from_le_bytes([lcdc.oam[i*8], lcdc.oam[i*8+1]]);
                if a0 & 0x0200 == 0 { // not disabled
                    let a1 = u16::from_le_bytes([lcdc.oam[i*8+2], lcdc.oam[i*8+3]]);
                    let a2 = u16::from_le_bytes([lcdc.oam[i*8+4], lcdc.oam[i*8+5]]);
                    eprintln!("OAM[{}] attr0={:04X} attr1={:04X} attr2={:04X} (y={}, tile={}, pal={})",
                        i, a0, a1, a2, a0 & 0xFF, a2 & 0x3FF, (a2 >> 12) & 0xF);
                    count += 1;
                    if count >= 30 { break; }
                }
            }
            if count == 0 { eprintln!("NO OAM ENTRIES - nothing being drawn"); }
            // Palette slot table + per-sprite claims.
            let slots = title.sprites.palette_slots();
            let masks = title.sprites.palette_masks();
            for (i, e) in slots.iter().enumerate() {
                if *e != 0xFFFF {
                    eprintln!("slot {i}: bank={} idx={} freeable={} claimed_by={:?}",
                        (e >> 10) & 0xF, e & 0x3FF, (e >> 14) & 1,
                        masks.iter().enumerate().filter(|(_, m)| *m >> i & 1 == 1).map(|(j, _)| j).collect::<Vec<_>>());
                    let base = 0x200 + i * 32;
                    eprintln!("        pal[{base:03X}..+32]: {:02X?}", &lcdc.pal[base..base + 16]);
                }
            }
            // Per-sprite tiles-buffer audit vs the true ROM blob.
            use mlss_game::sprite::SpriteBanks;
            use mlss_rom::decompress;
            let banks = SpriteBanks::new(&rom);
            for (i, s) in title.sprites.sprites().iter().enumerate() {
                let expect = banks.tiles_addr(9, s.tiles_index).map(|a| {
                    let mut out = Vec::new();
                    decompress(&rom[(a - 0x0800_0000) as usize..], &mut out).ok();
                    out
                });
                let first_real = expect.as_ref().map(|b| &b[..8.min(b.len())]);
                let first_have = &s.tiles[..8.min(s.tiles.len())];
                let same = first_real
                    .map(|r| first_have == r)
                    .unwrap_or(false);
                eprintln!(
                    "sprite[{i}] id=9/#{} tiles_idx={} buf={}B has_map={} group={} buf0={:?} real0={:?} match={}",
                    s.id, s.tiles_index, s.tiles.len(), s.has_tile_map, s.group,
                    first_have, first_real.map(|b| b.to_vec()).unwrap_or_default(),
                    same,
                );
            }
            // Check palette RAM
            eprintln!("\nOBJ palette slot 0: {:02X?}", &lcdc.pal[0x200..0x204]);
            eprintln!("OBJ palette slot 1: {:02X?}", &lcdc.pal[0x220..0x224]);
            // Check tile data in VRAM at the press start sprite's window
            // (we don't know the window, but check OBJ VRAM start)
            eprintln!("\nOBJ VRAM[0x10000..0x10020]: {:02X?}", &lcdc.vram[0x10000..0x10020]);
            // SS text window (tile 88 → byte 0x1600): live VRAM vs its blob.
            if let Some(ss) = title.sprites.sprites().get(8) {
                use mlss_game::sprite::SpriteBanks;
                use mlss_rom::decompress;
                let banks = SpriteBanks::new(&rom);
                let a = banks.tiles_addr(9, ss.tiles_index).unwrap() - 0x0800_0000;
                let mut blob = Vec::new();
                decompress(&rom[a as usize..], &mut blob).ok();
                eprintln!(
                    "\nSS win@0x{:04X}: vram={:02X?} blob={:02X?}",
                    88 * 32,
                    &lcdc.vram[0x1_0000 + 88 * 32..0x1_0000 + 88 * 32 + 16],
                    &blob[..16.min(blob.len())]
                );
                // Suitcase window (tile 24 → byte 0x300): its group-13 copy
                // list is (blob_tile,size) pairs; blob_tile*32 is the source.
                eprintln!(
                    "SC win@0x{:04X}: vram={:02X?}",
                    24 * 32,
                    &lcdc.vram[0x1_0000 + 24 * 32..0x1_0000 + 24 * 32 + 16]
                );
                // Non-zero density across the whole OBJ area, per 512 B.
                eprintln!("OBJ VRAM non-zero density (512B buckets):");
                for b in (0usize..0x2000).step_by(512) {
                    let nz = lcdc.vram[0x1_0000 + b..0x1_0000 + b + 512]
                        .iter()
                        .filter(|&&x| x != 0)
                        .count();
                    if nz > 0 {
                        eprintln!("  tile {:3}..{:3} @0x{:04X}: {nz}/512 non-zero", b / 32, b / 32 + 16, b);
                    }
                }
            }
            break;
        }
        if tframes > 2000 { eprintln!("never reached press start"); break; }
    }
    eprintln!("total frames: {tframes}");
}
