//! Port of the boot intro sequence: `class CompanyIntro` from
//! `src/title_screen.cpp` (lines 77–340 of the reference). Nintendo and
//! AlphaDream logos with the falling-plumbers bounce, white flash, fades and
//! the button hand-off into `TitleScreen`.
//!
//! Faithfulness notes:
//! * State numbering, timers and the odd `verticalOffset ^= 512` flash trick
//!   are kept exactly as the original.
//! * The Mario/Luigi sprites need the sprite subsystem (OAM + animation
//!   engine) — their physics runs here but rendering them lands when
//!   `sprite` is ported (tracked as TODO(sprite)).
//! * `brightness` drives the original's BLDCNT/BLDY white fade; natively we
//!   hand it to the renderer's brightness stage.

use crate::Lcdc;
use crate::AssetPack;

/// Asset ROM offsets (from the reference's assets.json, 'us' variant).
pub mod assets {
    pub const NINTENDO_LOGO_TILES: u32 = 0x083A_2B48; // MLZ
    pub const NINTENDO_LOGO_TILEMAP: u32 = 0x083A_2F98; // 1280 B raw
    pub const NINTENDO_LOGO_PAL: u32 = 0x083A_3498; // 32 B
    pub const ALPHADREAM_TILES: u32 = 0x083A_34B8; // MLZ
    pub const ALPHADREAM_TILEMAP: u32 = 0x083A_3860; // 1280 B raw
    pub const ALPHADREAM_PAL: u32 = 0x083A_3D60; // 32 B
}

/// Button bitmasks matching the original's input word.
pub const KEY_A: u16 = 1 << 0;
pub const KEY_B: u16 = 1 << 1;
pub const KEY_START: u16 = 1 << 3;
pub const KEY_UP: u16 = 1 << 6;
pub const KEY_DOWN: u16 = 1 << 7;

/// Where the intro hands off when it finishes.
pub enum Next {
    KeepGoing,
    TitleScreen,
}

pub struct CompanyIntro<'a> {
    pub state: u8,
    pub brightness: i32,
    pub velocity: i32,
    pub acceleration: i32,
    /// BG0VOFS in 8.8 fixed point (the original's `verticalOffset`).
    pub vertical_offset: i32,
    /// Mario/Luigi positions, 8.8 fixed.
    pub x_pos_mario: i32,
    pub y_pos_mario: i32,
    pub x_pos_luigi: i32,
    pub y_pos_luigi: i32,
    /// Set while the plumbers are still falling; cleared when they land.
    pub flags: u8,
    /// "pressed this frame" — button-down edges (A|B|Start matter).
    pub raw_input_pressed: u16,
    /// Which logo page is staged (0 = Nintendo, 3 = AlphaDream).
    pub staged_logo: u8,
    /// The ROM every asset and sprite bank read comes from.
    pub rom: &'a [u8],
    /// Ripped asset pack, preferred over ROM when available.
    pub pack: Option<&'a AssetPack>,
    /// `gSpriteContext` for this screen's sprites.
    pub sprites: crate::sprite::SpriteContext<'a>,
    /// Live sprite list indices (mario, luigi, alphaDreamLogo).
    pub mario: usize,
    pub luigi: usize,
    pub alpha_dream_logo: usize,
}

impl<'a> CompanyIntro<'a> {
    /// The constructor: loads the Nintendo logo BGS exactly as the original
    /// (`CompanyIntro::CompanyIntro`), starts the sprite context, walks the
    /// two plumbers in (bank-0 ids 1/2, animation 12, shown), and stages the
    /// bank-0 landing sprites 13/14 — natively an eager decompress, where
    /// the original queues background jobs (`sub_80213A0`).
    pub fn new(rom: &'a [u8], pack: Option<&'a AssetPack>, lcdc: &mut Lcdc) -> CompanyIntro<'a> {
        load_logo(rom, pack, lcdc, 0);
        // BUFFER_REG_BG0CNT = CHARBASE(2)|SCREENBASE(28); HOFS 0; VOFS 99.
        lcdc.io[0x008..0x00A]
            .copy_from_slice(&((0x0008u16) | ((28u16) << 8)).to_le_bytes());
        lcdc.io[0x010..0x012].copy_from_slice(&0u16.to_le_bytes());
        lcdc.io[0x012..0x014].copy_from_slice(&99u16.to_le_bytes());
        // backdrop white (palette itself is loaded by load_logo)
        lcdc.pal[0..2].copy_from_slice(&0x7FFFu16.to_le_bytes());

        // sprite_context_init(0, 0, 0, 0x80) + the three sprites
        // (title_screen.cpp:141–161). `field_0_2 = 1` only gates Game Boy
        // Player palettes — irrelevant natively.
        let mut sprites = crate::sprite::SpriteContext::new(rom);
        let mario = sprites.create(2, crate::sprite::sprite_id(0, 1));
        sprites.set_animation(mario, 12, -1);
        sprites.sprite(mario).x_position = 80;
        sprites.sprite(mario).y_position = -35;
        sprites.sprite(mario).h_flip = true;
        let luigi = sprites.create(2, crate::sprite::sprite_id(0, 2));
        sprites.set_animation(luigi, 12, -1);
        sprites.sprite(luigi).x_position = 160;
        sprites.sprite(luigi).y_position = -35;
        let alpha_dream_logo = sprites.create(7, crate::sprite::sprite_id(7, 335));
        sprites.set_animation(alpha_dream_logo, 0, -1);
        sprites.sprite(alpha_dream_logo).x_position = 120;
        sprites.sprite(alpha_dream_logo).y_position = 74;
        // sub_80213A0(0, SPRITE_ID(0, 13/14), -1, 1): pre-warm the landing
        // sprites' tile decompression. The eager port already has the
        // bytes; the queue itself was the point on hardware.

        sprites.show(mario, lcdc);
        sprites.show(luigi, lcdc);

        // BUFFER_REG_DISPCNT = MODE_0 | OBJ_1D | BG0_ON | OBJ_ON.
        lcdc.set_dispcnt(0x1140);

        CompanyIntro {
            state: 0,
            brightness: 0,
            velocity: 0,
            acceleration: 117,
            vertical_offset: 25344, // 99 << 8
            x_pos_mario: 20480,
            y_pos_mario: -8960,
            x_pos_luigi: 40960,
            y_pos_luigi: -8960,
            flags: 1,
            raw_input_pressed: 0,
            staged_logo: 0,
            rom,
            pack,
            sprites,
            mario,
            luigi,
            alpha_dream_logo,
        }
    }

    /// Swap the BG page over to the AlphaDream logo (original state 3 tail).
    fn load_alphadream(&mut self, rom: &[u8], pack: Option<&AssetPack>, lcdc: &mut Lcdc) {
        load_logo(rom, pack, lcdc, 3);
        lcdc.io[0x008..0x00A]
            .copy_from_slice(&((0x000Cu16) | ((29u16) << 8)).to_le_bytes()); // CHARBASE(3)|SCREENBASE(29)
        lcdc.pal[0..2].copy_from_slice(&0x7FFFu16.to_le_bytes());
        self.staged_logo = 3;
    }

    /// One frame of `CompanyIntro::update`. Returns `Next::TitleScreen` when
    /// the original would `delete this` and construct the TitleScreen.
    pub fn update(&mut self, lcdc: &mut Lcdc) -> Next {
        let rom = self.rom;
        match self.state {
            // Falling plumbers accelerate; when the scroll bottoms out the
            // screen flashes (state 1 begins).
            0 => {
                self.y_pos_mario += self.velocity;
                self.y_pos_luigi += self.velocity;
                self.vertical_offset -= self.velocity;
                self.velocity += self.acceleration;
                if self.vertical_offset <= 0 {
                    self.brightness = 16;
                    self.vertical_offset = 0;
                    self.velocity = -1324;
                    // play_sfx_80195B4(134) — TODO(audio)
                    self.state = 1;
                }
            }
            // Screen-shake flash: XOR low bits of the scroll while fading.
            1 => {
                self.vertical_offset ^= if self.brightness > 10 { 512 } else { 256 };
                self.brightness -= 1;
                if self.brightness == 0 {
                    self.brightness = 100;
                    lcdc.io[0x012..0x014].copy_from_slice(&0u16.to_le_bytes());
                    self.state = 2;
                }
            }
            // Logo holds ~100 frames; a chime plays at 80 (TODO(audio)).
            2 => {
                if self.brightness == 80 {
                    // play_sfx_80195B4(221)
                }
                self.brightness -= 1;
                if self.brightness == 0 {
                    self.brightness = 16;
                    // BLDCNT = TGT1_ALL | LIGHTEN; BLDY = 0 → fade-to-white out.
                    lcdc.io[0x050..0x052].copy_from_slice(&0x00BFu16.to_le_bytes());
                    lcdc.io[0x054..0x056].copy_from_slice(&0u16.to_le_bytes());
                    self.state = 3;
                }
            }
            3 => {
                self.brightness -= 1;
                lcdc.io[0x054..0x056].copy_from_slice(&((16 - self.brightness) as u16).to_le_bytes());
                if self.brightness == 0 {
                    self.sprites.hide(self.mario);
                    self.sprites.hide(self.luigi);
                    self.load_alphadream(rom, self.pack, lcdc);
                    self.sprites.show(self.alpha_dream_logo, lcdc);
                    self.sprites.sprite(self.alpha_dream_logo).paused = true;
                    self.brightness = 16;
                    self.state = 4;
                }
            }
            // Fade back in; a button press skips ahead.
            4 => {
                self.brightness -= 1;
                lcdc.io[0x054..0x056].copy_from_slice(&(self.brightness as u16).to_le_bytes());
                let pressed = self.raw_input_pressed & (KEY_A | KEY_B | KEY_START);
                if pressed != 0 {
                    self.brightness = 16 - self.brightness;
                    self.state = 6;
                } else if self.brightness == 0 {
                    self.brightness = 120;
                    self.sprites.sprite(self.alpha_dream_logo).paused = false;
                    self.sprites.sprite(self.alpha_dream_logo).end_action =
                        crate::sprite::AnimationEndAction::Stop;
                    self.state = 5;
                }
            }
            5 => {
                let pressed = self.raw_input_pressed & (KEY_A | KEY_B | KEY_START);
                if pressed == 0 {
                    self.brightness -= 1;
                    if self.brightness != 0 {
                        // The original `break`s here, skipping the tail.
                        self.finish_frame(lcdc);
                        return Next::KeepGoing;
                    }
                }
                self.brightness = 16;
                self.state = 6;
            }
            // Fade the AlphaDream logo back out, then hand off.
            6 => {
                self.brightness -= 1;
                lcdc.io[0x054..0x056].copy_from_slice(&((16 - self.brightness) as u16).to_le_bytes());
                if self.brightness == 0 {
                    return Next::TitleScreen;
                }
            }
            _ => {}
        }

        // Shared plumber physics for states < 3 (the original's tail block):
        // converge horizontally, fall, and at the landing swap both plumbers
        // onto the bank-0 landing sprites (13/14) that play once and stop
        // (title_screen.cpp:313–337).
        if self.state < 3 {
            if self.state != 0 && self.flags != 0 {
                self.x_pos_mario -= 384;
                self.x_pos_luigi += 384;
                self.y_pos_mario += self.velocity;
                self.y_pos_luigi += self.velocity;
                self.velocity += self.acceleration;
                if self.y_pos_mario >= 24064 {
                    self.y_pos_mario = 24064;
                    self.y_pos_luigi = 24064;

                    let (mario, luigi) = (self.mario, self.luigi);
                    self.sprites.change(mario, 2, crate::sprite::sprite_id(0, 13));
                    self.sprites.set_animation(mario, 0, -1);
                    self.sprites.show(mario, lcdc);
                    self.sprites.sprite(mario).h_flip ^= true;
                    self.sprites.sprite(mario).end_action =
                        crate::sprite::AnimationEndAction::Stop;

                    self.sprites.change(luigi, 2, crate::sprite::sprite_id(0, 14));
                    self.sprites.set_animation(luigi, 0, -1);
                    self.sprites.show(luigi, lcdc);
                    self.sprites.sprite(luigi).end_action =
                        crate::sprite::AnimationEndAction::Stop;
                    self.flags = 0;
                }
            }
            let vofs = (self.vertical_offset / 256) as u16;
            lcdc.io[0x012..0x014].copy_from_slice(&vofs.to_le_bytes());
            let (mario, luigi) = (self.mario, self.luigi);
            self.sprites.sprite(mario).x_position = (self.x_pos_mario / 256) as i16;
            self.sprites.sprite(mario).y_position = (self.y_pos_mario / 256) as i16;
            self.sprites.sprite(luigi).x_position = (self.x_pos_luigi / 256) as i16;
            self.sprites.sprite(luigi).y_position = (self.y_pos_luigi / 256) as i16;
        }

        self.finish_frame(lcdc);
        Next::KeepGoing
    }

    /// The per-frame sprite pipeline the original runs after the game logic:
    /// `sprites_update()` (title_screen.cpp:346) and, in its draw process,
    /// `sprites_draw` → OAM sort → shadow-OAM copy.
    fn finish_frame(&mut self, lcdc: &mut Lcdc) {
        self.sprites.update();
        self.sprites.draw(lcdc);
    }
}

/// Stage one logo page: MLZ tiles → charbase, tilemap → screenbase,
/// palette — the shared tail of both `CompanyIntro` and `TitleScreen` loads.
/// `page` 0 = Nintendo (charbase 2 / screen 28), 3 = AlphaDream (3 / 29).
///
/// When `pack` is `Some`, assets are loaded from the ripped pack first
/// (decompressed blobs), falling back to the ROM MLZ stream otherwise.
fn load_logo(rom: &[u8], pack: Option<&AssetPack>, lcdc: &mut Lcdc, page: u8) {
    // Char blocks are 16 KiB: BG_CHAR_ADDR(2) = 0x8000, (3) = 0xC000.
    let (tiles_at, map_at, pal_at, char_base, screen_base) = match page {
        3 => (
            assets::ALPHADREAM_TILES,
            assets::ALPHADREAM_TILEMAP,
            assets::ALPHADREAM_PAL,
            0xC000usize,
            0xE800usize,
        ),
        _ => (
            assets::NINTENDO_LOGO_TILES,
            assets::NINTENDO_LOGO_TILEMAP,
            assets::NINTENDO_LOGO_PAL,
            0x8000usize,
            0xE000usize,
        ),
    };

    // Tiles: try pack first (decompressed blob), fall back to ROM MLZ stream.
    let tiles = match pack.and_then(|p| p.entries.get(&tiles_at)) {
        Some(data) => data.clone(),
        None => {
            let tiles_off = tiles_at as usize - 0x0800_0000;
            let mut tiles = Vec::new();
            mlss_rom::decompress(&rom[tiles_off..], &mut tiles).expect("logo MLZ stream");
            tiles
        }
    };
    lcdc.vram[char_base..char_base + tiles.len()].copy_from_slice(&tiles);

    // Tilemap: try pack first, fall back to ROM raw bytes.
    let map_data = match pack.and_then(|p| p.entries.get(&map_at)) {
        Some(data) => data.clone(),
        None => {
            let map_off = map_at as usize - 0x0800_0000;
            rom[map_off..map_off + 1280].to_vec()
        }
    };
    lcdc.vram[screen_base..screen_base + map_data.len()].copy_from_slice(&map_data);

    // Palette: try pack first, fall back to ROM raw bytes.
    let pal_data = match pack.and_then(|p| p.entries.get(&pal_at)) {
        Some(data) => data.clone(),
        None => {
            let pal_off = pal_at as usize - 0x0800_0000;
            rom[pal_off..pal_off + 32].to_vec()
        }
    };
    lcdc.pal[0..32].copy_from_slice(&pal_data);
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROM_PATH: &str =
        "/home/joshuashearussell/Downloads/Mario & Luigi - Superstar Saga (USA)/Mario & Luigi - Superstar Saga (USA).gba";

    #[test]
    #[ignore = "needs the real ROM; run with --ignored"]
    fn intro_runs_to_title_handoff() {
        let rom = std::fs::read(ROM_PATH).unwrap();
        let mut lcdc = Lcdc::new();
        let mut intro = CompanyIntro::new(&rom, None, &mut lcdc);
        // No input pressed: the intro runs its natural length (~340 frames).
        let mut frames = 0;
        loop {
            match intro.update(&mut lcdc) {
                Next::TitleScreen => break,
                Next::KeepGoing => {}
            }
            frames += 1;
            assert!(frames < 2000, "intro never finished");
        }
        assert!(frames > 100, "finished suspiciously fast: {frames}");
    }

    /// `set_raw_input_held` (src/main.cpp:560–611): a fresh press repeats
    /// immediately, then — after the 10-frame delay — every 2 held frames.
    #[test]
    fn key_repeat_presses_then_repeats_every_two_frames() {
        let empty: &[u8] = &[];
        let mut title = TitleScreen {
            brightness: 0,
            faded_in: true,
            state: TsState::GameSelect,
            raw_input_pressed: 0,
            raw_input_repeated: 0,
            raw_input_held: 0,
            repeat_timers: [0; 8],
            entry_state_idx: 0,
            is_skipping_suitcase_anim: false,
            skip_suitcase_anim: false,
            timer: 0,
            states: [-1; 6],
            x_pos_suitcase: 0,
            y_pos_suitcase: 0,
            y_velocity_suitcase: 0,
            ml_text_progression: 0,
            ml_text_pos_y: 0,
            ml_text_scale_x: 256,
            ml_text_scale_y: 256,
            ss_text_progression: 0,
            ss_text_pos_y: 0,
            ss_text_scale_x: 256,
            ss_text_scale_y: 256,
            n_text_progression: 0,
            n_text_pos_y: 0,
            n_text_scale_x: 256,
            n_text_scale_y: 256,
            ps_text_pos_y: 0,
            ps_text_velocity: 0,
            x_velocity_suitcase: 0,
            bean_pos_x: 0,
            bean_pos_y: 0,
            bean_vel_x: 0,
            bean_vel_y: 0,
            sprite_idx: 0,
            suitcase_visual_state: 1,
            selection: 0,
            rom: empty,
            pack: None,
            sprites: crate::sprite::SpriteContext::new(empty),
            sprite_suitcase: 0,
            sprite_suitcase_visual: 0,
            sprite_bean_pointer: 0,
            sprite_ss_text: 0,
            sprite_license_text: 0,
            sprite_press_start_text: 0,
            sprite_ml_game_text: 0,
            sprite_mb_game_text: 0,
            sprite_options_text: 0,
            sky_band_scroll: [0; 5],
            sky_line_scroll: [0; 160],
        };

        const KEY_UP: u16 = 1 << 6;
        // Fresh press: pressed and repeated on the same frame.
        title.set_raw_input_held(KEY_UP);
        assert_eq!(title.raw_input_pressed, KEY_UP);
        assert_eq!(title.raw_input_repeated, KEY_UP);

        // Held: silent for the 10-frame delay...
        let mut repeats_at = Vec::new();
        for frame in 1..=40 {
            title.set_raw_input_held(KEY_UP);
            if title.raw_input_repeated != 0 {
                repeats_at.push(frame);
            }
        }
        assert_eq!(repeats_at, vec![10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30, 32, 34, 36, 38, 40]);

        // Release stops repeats entirely.
        title.set_raw_input_held(0);
        assert_eq!(title.raw_input_pressed, 0);
        assert_eq!(title.raw_input_repeated, 0);
        // Non-repeat keys never land in `repeated`.
        title.set_raw_input_held(super::KEY_A);
        assert_eq!(title.raw_input_pressed, super::KEY_A);
        assert_eq!(title.raw_input_repeated, 0);
    }
}

// ---------------------------------------------------------------------------
// TitleScreen (constructor port; the full update state machine follows in a
// later pass — this stage gets the real title art on screen and fades it in).
// ---------------------------------------------------------------------------

/// Title-screen asset ROM offsets (assets.json, 'us').
pub mod title_assets {
    pub const BACKGROUND_TILES: u32 = 0x083A_3D80; // MLZ, 4bpp
    pub const ML_LOGO_TILES: u32 = 0x083A_4874; // MLZ, 8bpp
    pub const COPYRIGHT_TILEMAP: u32 = 0x083A_575C; // 1280 B
    pub const SKY_TILEMAP: u32 = 0x083A_5C5C; // 4096 B
    pub const ML_LOGO_TILEMAP: u32 = 0x083A_6C5C; // 1250 B
    pub const PALETTE: u32 = 0x083A_7140; // 448 B
}

/// `TitleScreen::TitleScreen` BG setup: decompress tiles, place maps, wire
/// BG0 (copyright, pri 2), BG1 (sky, pri 3, 512x256), BG2 (8bpp logo, pri 0,
/// affine — drawn as a static sheet in this pass), full-white fade start.
pub struct TitleScreen<'a> {
    pub brightness: i32,
    /// Set when the fade-in completes.
    pub faded_in: bool,

    /// Top-level state machine state.
    pub state: TsState,
    /// "pressed this frame" — button-down edges (set by the main loop before
    /// each update call).
    pub raw_input_pressed: u16,
    /// "pressed or auto-repeating" — see [`Self::set_raw_input_held`].
    pub raw_input_repeated: u16,
    /// Keys held this frame (the raw KEYINPUT mirror).
    raw_input_held: u16,
    /// Per-key countdowns for the auto-repeat (8 key bits).
    repeat_timers: [i32; 8],

    /// Index into dTitleScreenEntryStates selected after fade-in.
    entry_state_idx: u8,
    is_skipping_suitcase_anim: bool,
    skip_suitcase_anim: bool,
    pub timer: u16,
    pub states: [i8; 6], // one per TS_ITEM_*

    /// Suitcase physics (8.8 fixed).
    pub x_pos_suitcase: i32,
    pub y_pos_suitcase: i32,
    pub y_velocity_suitcase: i32,

    /// ML-logo text zoom.
    pub ml_text_progression: i32,
    pub ml_text_pos_y: i32,
    pub ml_text_scale_x: i32,
    pub ml_text_scale_y: i32,

    /// SUPERSTAR SAGA text zoom.
    pub ss_text_progression: i32,
    pub ss_text_pos_y: i32,
    pub ss_text_scale_x: i32,
    pub ss_text_scale_y: i32,

    /// License text zoom.
    pub n_text_progression: i32,
    pub n_text_pos_y: i32,
    pub n_text_scale_x: i32,
    pub n_text_scale_y: i32,

    /// PRESS START fly-off after the menu is entered (8.8 fixed).
    pub ps_text_pos_y: i32,
    pub ps_text_velocity: i32,

    /// Suitcase slide-left into the bump-open (8.8 fixed).
    pub x_velocity_suitcase: i32,

    /// Bean-pointer physics (the menu selector, 8.8 fixed).
    pub bean_pos_x: i32,
    pub bean_pos_y: i32,
    pub bean_vel_x: i32,
    pub bean_vel_y: i32,
    /// Which menu row the bean is falling toward (counts 2→0).
    pub sprite_idx: i8,
    /// `suitcaseVisualState`: 0=APPEAR, 1=IDLE, 2=DISAPPEAR.
    suitcase_visual_state: u8,
    /// Selected menu row (0=ML, 1=MB, 2=OPTIONS).
    pub selection: i8,

    pub rom: &'a [u8],
    /// Ripped asset pack, preferred over ROM when available.
    pub pack: Option<&'a AssetPack>,
    pub sprites: crate::sprite::SpriteContext<'a>,

    /// Sprite-array indices into `sprites`.
    sprite_suitcase: usize,
    sprite_suitcase_visual: usize,
    sprite_bean_pointer: usize,
    sprite_ss_text: usize,
    sprite_license_text: usize,
    sprite_press_start_text: usize,
    sprite_ml_game_text: usize,
    sprite_mb_game_text: usize,
    sprite_options_text: usize,

    /// Sky parallax scroll: 5 horizontal bands at different speeds.
    /// band_scroll has 8 fractional bits; line_scroll maps each scanline
    /// to its band's BG1HOFS value (per-scanline HBlank DMA equivalent).
    pub sky_band_scroll: [i32; 5],
    pub sky_line_scroll: [u16; 160],
}

impl<'a> TitleScreen<'a> {
    /// `TitleScreen::TitleScreen` BG setup: decompress tiles, place maps, wire
    /// BG0 (copyright, pri 2), BG1 (sky, pri 3, 512x256), BG2 (8bpp logo, pri 0,
    /// affine), full-white fade start, and the nine bank-9 title sprites.
    pub fn new(rom: &'a [u8], pack: Option<&'a AssetPack>, lcdc: &mut Lcdc) -> TitleScreen<'a> {
        const ROM_BASE: u32 = 0x0800_0000;

        lcdc.set_dispcnt(0);
        // backdrop white
        lcdc.pal[0..2].copy_from_slice(&0x7FFFu16.to_le_bytes());

        // Helper: load an asset from pack (decompressed blob) or fall back to
        // ROM MLZ decompression.
        let load_tiles = |addr: u32| -> Vec<u8> {
            match pack.and_then(|p| p.entries.get(&addr)) {
                Some(data) => data.clone(),
                None => {
                    let off = (addr - ROM_BASE) as usize;
                    let mut tiles = Vec::new();
                    mlss_rom::decompress(&rom[off..], &mut tiles).expect("MLZ stream");
                    tiles
                }
            }
        };
        let load_raw = |addr: u32, len: usize| -> Vec<u8> {
            match pack.and_then(|p| p.entries.get(&addr)) {
                Some(data) => data.clone(),
                None => {
                    let off = (addr - ROM_BASE) as usize;
                    rom[off..off + len].to_vec()
                }
            }
        };

        // gDecompress(dTitleScreenBackgroundTiles, cgdw) → BG_CHAR_ADDR(0)
        let tiles = load_tiles(title_assets::BACKGROUND_TILES);
        lcdc.vram[0x0000..0x0000 + tiles.len()].copy_from_slice(&tiles);

        // gDecompress(dMarioAndLuigiLogoTiles, cgdw) → BG_CHAR_ADDR(1)
        let logo_tiles = load_tiles(title_assets::ML_LOGO_TILES);
        lcdc.vram[0x4000..0x4000 + logo_tiles.len()].copy_from_slice(&logo_tiles);

        // Tilemaps: copyright → screen 24 (0xC000), sky → 26 (0xD000), logo → 25 (0xC800).
        let copyright_map = load_raw(title_assets::COPYRIGHT_TILEMAP, 1280);
        lcdc.vram[0xC000..0xC000 + copyright_map.len()].copy_from_slice(&copyright_map);
        let sky_map = load_raw(title_assets::SKY_TILEMAP, 4096);
        lcdc.vram[0xD000..0xD000 + sky_map.len()].copy_from_slice(&sky_map);
        let logo_map = load_raw(title_assets::ML_LOGO_TILEMAP, 1250);
        lcdc.vram[0xC800..0xC800 + logo_map.len()].copy_from_slice(&logo_map);

        // BG0CNT = PRI(2)|CHAR(0)|SCREEN(24) = 0x1802
        lcdc.io[0x008..0x00A].copy_from_slice(&(0x1802u16).to_le_bytes());
        // BG1CNT = PRI(3)|CHAR(0)|SCREEN(26)|512x256 = 0x5A03
        lcdc.io[0x00A..0x00C].copy_from_slice(&(0x5A03u16).to_le_bytes());
        // BG2CNT = PRI(0)|CHAR(1)|256COLOR|SCREEN(25)|AFF256 = 0x5984
        lcdc.io[0x00C..0x00E]
            .copy_from_slice(&(0x5984u16).to_le_bytes()); // PRI(0)|CHAR(1)|256COLOR|SCREEN(25)|AFF256x256
        // scrolls 0
        for a in [0x010usize, 0x012, 0x014, 0x016] {
            lcdc.io[a..a + 2].copy_from_slice(&0u16.to_le_bytes());
        }

        // Full palette (224 colors).
        let pal = load_raw(title_assets::PALETTE, 448);
        lcdc.pal[0..448].copy_from_slice(&pal);
        lcdc.pal[0..2].copy_from_slice(&0x7FFFu16.to_le_bytes()); // backdrop white

        // BLDCNT = TGT1_ALL|LIGHTEN; BLDY=16 (white-out; update() fades in)
        lcdc.io[0x050..0x052].copy_from_slice(&0x00BFu16.to_le_bytes());
        lcdc.io[0x054..0x056].copy_from_slice(&(16u16).to_le_bytes());

        // DISPCNT = MODE_1 | OBJ_1D | BG1_ON | OBJ_ON (selection == 0 path)
        lcdc.set_dispcnt(0x1241);

        // sprite_context_init(0, 0, 0, 0) + the nine bank-9 title sprites
        // (src/title_screen.cpp:408-413).
        let mut sprites = crate::sprite::SpriteContext::new(rom);
        let mut make = |bank: u8, id: u16| {
            sprites.create(bank, crate::sprite::sprite_id(bank, id))
        };
        let sprite_press_start_text = make(9, 5); // TS_SPRITE_PRESS_START_TEXT
        let sprite_bean_pointer = make(9, 1); // TS_SPRITE_BEAN_POINTER
        let sprite_ml_game_text = make(9, 11); // TS_SPRITE_ML_GAME_TEXT
        let sprite_mb_game_text = make(9, 11); // TS_SPRITE_MB_GAME_TEXT
        let sprite_options_text = make(9, 11); // TS_SPRITE_OPTIONS_TEXT
        let sprite_suitcase = make(9, 0); // TS_SPRITE_SUITCASE
        let sprite_license_text = make(9, 1); // TS_SPRITE_LICENSE_TEXT
        let sprite_suitcase_visual = make(9, 2); // TS_SPRITE_SUITCASE_VISUAL
        let sprite_ss_text = make(9, 10); // TS_SPRITE_SS_TEXT

        for idx in 0..9 {
            sprites.set_animation(idx, 0, -1);
        }

        // Suitcase falls in (selection == 0 path).
        let x_pos_suitcase = 30720;
        let y_pos_suitcase = 0;
        let y_velocity_suitcase = 512;
        sprites.set_animation(sprite_suitcase, 0, -1);
        let s = sprites.sprite(sprite_suitcase);
        s.x_position = 120;
        s.y_position = 0;
        s.priority0 = 0;
        s.priority1 = 1;
        s.field_e = 2;
        sprites.show(sprite_suitcase, lcdc);

        TitleScreen {
            brightness: 16,
            faded_in: false,
            state: TsState::FadeIn,
            raw_input_pressed: 0,
            raw_input_repeated: 0,
            raw_input_held: 0,
            repeat_timers: [0; 8],
            entry_state_idx: 0,
            is_skipping_suitcase_anim: false,
            skip_suitcase_anim: true,
            timer: 0,
            states: [ScState::Falling as i8, -1, -1, -1, -1, -1],
            x_pos_suitcase,
            y_pos_suitcase,
            y_velocity_suitcase,
            ml_text_progression: 0,
            ml_text_pos_y: 37120,
            ml_text_scale_x: 51,
            ml_text_scale_y: 51,
            ss_text_progression: 0,
            ss_text_pos_y: 37376,
            ss_text_scale_x: 51,
            ss_text_scale_y: 51,
            n_text_progression: 1945,
            n_text_pos_y: 36608,
            n_text_scale_x: 51,
            n_text_scale_y: 51,
            ps_text_pos_y: 0,
            ps_text_velocity: 0,
            x_velocity_suitcase: 0,
            bean_pos_x: 0,
            bean_pos_y: 0,
            bean_vel_x: 0,
            bean_vel_y: 0,
            sprite_idx: 0,
            // TS_SV_STATE_APPEAR.
            suitcase_visual_state: 0,
            selection: 0,
            rom,
            pack,
            sprites,
            sprite_suitcase,
            sprite_suitcase_visual,
            sprite_bean_pointer,
            sprite_ss_text,
            sprite_license_text,
            sprite_press_start_text,
            sprite_ml_game_text,
            sprite_mb_game_text,
            sprite_options_text,
            sky_band_scroll: [0; 5],
            sky_line_scroll: [0; 160],
        }
    }

    /// Feed this frame's held-key bits (src/main.cpp:560–611 key repeat):
    /// computes `raw_input_pressed` edges and `raw_input_repeated` — a fresh
    /// D-pad press repeats immediately, then every `REPEAT_INTERVAL` frames
    /// once `REPEAT_DELAY` frames have been held.
    pub fn set_raw_input_held(&mut self, down: u16) {
        const REPEAT_KEYS: u16 = 0xF0; // RIGHT | LEFT | UP | DOWN
        const REPEAT_DELAY: i32 = 10; // repeatDelay = 0xA
        const REPEAT_INTERVAL: i32 = 2;

        let pressed = down & !self.raw_input_held;
        self.raw_input_pressed = pressed;
        let mut repeated = pressed & REPEAT_KEYS;
        for bit in 0..8u16 {
            let key = 1 << bit;
            if REPEAT_KEYS & key == 0 {
                continue;
            }
            if pressed & key != 0 {
                self.repeat_timers[bit as usize] = REPEAT_DELAY;
            } else if down & key != 0 {
                self.repeat_timers[bit as usize] -= 1;
                if self.repeat_timers[bit as usize] == 0 {
                    repeated |= key;
                    self.repeat_timers[bit as usize] = REPEAT_INTERVAL;
                }
            }
        }
        self.raw_input_repeated = repeated;
        self.raw_input_held = down;
    }

    /// One frame of `TitleScreen::update` (src/title_screen.cpp:655–888).
    pub fn update(&mut self, lcdc: &mut Lcdc) -> Next {
        // Sky parallax scroll (title_screen_scroll_sky_vblank).
        self.scroll_sky_vblank();

        // sprites_update() — animation ticks (top of C update).
        self.sprites.update();

        match self.state {
            TsState::FadeIn => {
                self.brightness -= 1;
                lcdc.io[0x054..0x056]
                    .copy_from_slice(&(self.brightness as u16).to_le_bytes());
                if self.brightness == 0 {
                    self.state = TsState::ENTRY_STATES[self.entry_state_idx as usize];
                    if self.state == TsState::PressStartShow {
                        self.brightness = 60;
                    }
                }
            }
            TsState::TitleAnimation => {
                // Suitcase physics.
                match ScState::from_i8(self.states[TsItem::Suitcase as usize]) {
                    ScState::Falling => {
                        self.y_pos_suitcase += self.y_velocity_suitcase;
                        self.y_velocity_suitcase += 32;
                        if self.y_pos_suitcase > 35839 {
                            self.y_pos_suitcase = 35840;
                            self.sprites
                                .set_animation(self.sprite_suitcase, 1, 0);
                            self.sprites.sprite(self.sprite_suitcase).end_action =
                                crate::sprite::AnimationEndAction::Stop;
                            self.states[TsItem::Suitcase as usize] = ScState::HitGround as i8;
                        }
                    }
                    ScState::HitGround => {
                        if self.sprites.sprite(self.sprite_suitcase).animation_complete {
                            self.sprites
                                .set_animation(self.sprite_suitcase, 2, 0);
                            self.sprites.sprite(self.sprite_suitcase).end_action =
                                crate::sprite::AnimationEndAction::Stop;
                            self.states[TsItem::Suitcase as usize] = ScState::FallOver as i8;
                        }
                    }
                    ScState::FallOver => {
                        if self.sprites.sprite(self.sprite_suitcase).animation_complete {
                            self.sprites
                                .set_animation(self.sprite_suitcase, 3, 0);
                            self.sprites.sprite(self.sprite_suitcase).end_action =
                                crate::sprite::AnimationEndAction::Stop;
                            self.states[TsItem::Suitcase as usize] = ScState::Open as i8;
                        }
                    }
                    ScState::Open => {
                        if self.sprites.sprite(self.sprite_suitcase).animation_complete {
                            self.sprites
                                .set_animation(self.sprite_suitcase, 4, 0);
                            // BG2 on + ML text zoom begins.
                            lcdc.set_dispcnt(lcdc.dispcnt() | 0x0400); // BG2_ON
                            self.ml_text_progression = 2560;
                            self.ml_text_pos_y = 37120;
                            self.ml_text_scale_x = 51;
                            self.ml_text_scale_y = 51;
                            self.states[TsItem::Suitcase as usize] = ScState::OpenWait as i8;
                            self.states[TsItem::MlLogo as usize] = 0;
                            self.timer = 0;
                        }
                    }
                    ScState::OpenWait => {
                        if self.timer < 0xFFFF {
                            match self.timer {
                                32 => {
                                    self.ss_text_progression = 2470;
                                    self.ss_text_pos_y = 37376;
                                    self.ss_text_scale_x = 51;
                                    self.ss_text_scale_y = 51;
                                    self.sprites
                                        .set_animation(self.sprite_ss_text, 0, 0);
                                    let s = self.sprites.sprite(self.sprite_ss_text);
                                    s.x_position = 121;
                                    s.y_position = 146;
                                    s.x_scale = 51;
                                    s.y_scale = 51;
                                    s.priority0 = 1;
                                    s.priority1 = 1;
                                    s.field_e = 0;
                                    self.sprites.show(self.sprite_ss_text, lcdc);
                                    self.states[TsItem::SsText as usize] = 0;
                                }
                                64 => {
                                    self.n_text_progression = 1945;
                                    self.n_text_pos_y = 36608;
                                    self.n_text_scale_x = 51;
                                    self.n_text_scale_y = 51;
                                    self.sprites
                                        .set_animation(self.sprite_license_text, 0, 0);
                                    let s = self.sprites.sprite(self.sprite_license_text);
                                    s.x_position = 118;
                                    s.y_position = 143;
                                    s.x_scale = 51;
                                    s.y_scale = 51;
                                    s.priority0 = 1;
                                    s.priority1 = 1;
                                    s.field_e = 0;
                                    self.sprites.show(self.sprite_license_text, lcdc);
                                    self.states[TsItem::LicenseText as usize] = 0;
                                }
                                _ => {}
                            }
                            self.timer += 1;
                        }
                    }
                    ScState::Close => {
                        if self.sprites.sprite(self.sprite_suitcase).animation_complete {
                            self.sprites
                                .set_animation(self.sprite_suitcase, 2, 0);
                            self.sprites.sprite(self.sprite_suitcase).paused = true;
                            self.sprites.hide(self.sprite_license_text);
                            self.states[TsItem::Suitcase as usize] = -1;
                            lcdc.io[0x008..0x00A]
                                .copy_from_slice(&((2u16 | (24u16) << 8)).to_le_bytes());
                            lcdc.io[0x010..0x012].copy_from_slice(&0u16.to_le_bytes());
                            lcdc.io[0x012..0x014].copy_from_slice(&0u16.to_le_bytes());
                            lcdc.set_dispcnt(lcdc.dispcnt() | 0x0100); // BG0_ON
                            if !self.is_skipping_suitcase_anim {
                                self.brightness = 60;
                                self.state = TsState::PressStartShow;
                            }
                        }
                    }
                    _ => {}
                }

                // ML-logo text zoom.
                match self.states[TsItem::MlLogo as usize] {
                    0 => {
                        self.ml_text_progression -= 98;
                        self.ml_text_pos_y -= self.ml_text_progression;
                        self.ml_text_scale_x += 5;
                        self.ml_text_scale_y = self.ml_text_scale_x;
                        if self.ml_text_scale_x > 255 {
                            lcdc.io[0x00C..0x00E]
                                .copy_from_slice(&(0x5985u16).to_le_bytes()); // BG2CNT pri1|char1|256c|screen25|aff256
                            self.ml_text_scale_x = 256;
                            self.states[TsItem::MlLogo as usize] = 1;
                            self.ml_text_progression = 0;
                        }
                    }
                    1 => {
                        let p = self.ml_text_progression as usize;
                        if p < TEXT_SCALES.len() {
                            self.ml_text_scale_x = TEXT_SCALES[p] as i32;
                            self.ml_text_scale_y = self.ml_text_scale_x;
                        }
                        self.ml_text_progression += 1;
                        if self.ml_text_progression as u16 == 17 {
                            self.states[TsItem::MlLogo as usize] = -1;
                        }
                    }
                    _ => {}
                }
                // BgAffineSet(alpha=0) every frame while ML logo is active.
                if self.states[TsItem::MlLogo as usize] >= 0 {
                    let sx = div_text_scale(self.ml_text_scale_x);
                    let sy = div_text_scale(self.ml_text_scale_y);
                    let (_pa, _pb, _pc, _pd, dx, dy) = bg_affine_set_alpha0(
                        self.rom,
                        sx,
                        sy,
                        30720, // texX
                        0x4000, // texY
                        120, // scrX
                        self.ml_text_pos_y / 256, // scrY
                    );
                    lcdc.io[0x020..0x022]
                        .copy_from_slice(&(sx as u16).to_le_bytes()); // BG2PA
                    lcdc.io[0x022..0x024].copy_from_slice(&0u16.to_le_bytes()); // BG2PB
                    lcdc.io[0x024..0x026].copy_from_slice(&0u16.to_le_bytes()); // BG2PC
                    lcdc.io[0x026..0x028]
                        .copy_from_slice(&(sy as u16).to_le_bytes()); // BG2PD
                    lcdc.io[0x028..0x02C].copy_from_slice(&(dx as u32).to_le_bytes()); // BG2X
                    lcdc.io[0x02C..0x030].copy_from_slice(&(dy as u32).to_le_bytes()); // BG2Y
                }

                // SS text zoom.
                match self.states[TsItem::SsText as usize] {
                    0 => {
                        self.ss_text_progression -= 98;
                        self.ss_text_pos_y -= self.ss_text_progression;
                        self.ss_text_scale_x += 5;
                        self.ss_text_scale_y = self.ss_text_scale_x;
                        if self.ss_text_scale_x > 255 {
                            self.ss_text_scale_x = 256;
                            self.states[TsItem::SsText as usize] = 1;
                            self.ss_text_progression = 0;
                        }
                    }
                    1 => {
                        let p = self.ss_text_progression as usize;
                        if p < TEXT_SCALES.len() {
                            self.ss_text_scale_x = TEXT_SCALES[p] as i32;
                            self.ss_text_scale_y = self.ss_text_scale_x;
                        }
                        self.ss_text_progression += 1;
                        if self.ss_text_progression as u16 == 17 {
                            self.states[TsItem::SsText as usize] = -1;
                        }
                    }
                    _ => {}
                }
                if self.states[TsItem::SsText as usize] >= 0 {
                    let s = self.sprites.sprite(self.sprite_ss_text);
                    s.y_position = (self.ss_text_pos_y / 256) as i16;
                    s.x_scale = self.ss_text_scale_x as i16;
                    s.y_scale = self.ss_text_scale_y as i16;
                }

                // License text zoom.
                match self.states[TsItem::LicenseText as usize] {
                    0 => {
                        self.n_text_progression -= 98;
                        if self.n_text_progression < 0 {
                            let s = self.sprites.sprite(self.sprite_license_text);
                            s.priority0 = 0;
                            s.priority1 = 0;
                        }
                        self.n_text_pos_y -= self.n_text_progression;
                        self.n_text_scale_x += 5;
                        self.n_text_scale_y = self.n_text_scale_x;
                        if self.n_text_scale_x > 255 {
                            self.n_text_scale_x = 256;
                            self.states[TsItem::LicenseText as usize] = 1;
                            self.n_text_progression = 0;
                        }
                    }
                    1 => {
                        let p = self.n_text_progression as usize;
                        if p < TEXT_SCALES.len() {
                            self.n_text_scale_x = TEXT_SCALES[p] as i32;
                            self.n_text_scale_y = self.n_text_scale_x;
                        }
                        self.n_text_progression += 1;
                        if self.n_text_progression as u16 == 17 {
                            self.states[TsItem::LicenseText as usize] = -1;
                        }
                    }
                    _ => {}
                }
                if self.states[TsItem::LicenseText as usize] >= 0 {
                    let s = self.sprites.sprite(self.sprite_license_text);
                    s.y_position = (self.n_text_pos_y / 256) as i16;
                    s.x_scale = self.n_text_scale_x as i16;
                    s.y_scale = self.n_text_scale_y as i16;
                }

                // Suitcase position each frame.
                let s = self.sprites.sprite(self.sprite_suitcase);
                s.x_position = (self.x_pos_suitcase / 256) as i16;
                s.y_position = (self.y_pos_suitcase / 256) as i16;

                // Suitcase-anim skip via any button press.
                if !self.is_skipping_suitcase_anim {
                    if self.skip_suitcase_anim && self.raw_input_pressed != 0 {
                        self.is_skipping_suitcase_anim = true;
                        self.brightness = 16;
                    }
    } else {
        self.brightness -= 1;
        lcdc.io[0x054..0x056]
            .copy_from_slice(&((16 - self.brightness) as u16).to_le_bytes());
        if self.brightness == 0 {
            self.state = TsState::FadeIn;
            self.entry_state_idx = 1;
            self.brightness = 16;
            self.prepare_press_start(lcdc);
            lcdc.set_dispcnt(
                lcdc.dispcnt() | 0x0100 | 0x0200 | 0x1000, // BG0_ON | BG1_ON | OBJ_ON
            );
        }
    }
            }
            TsState::PressStartShow => {
                self.brightness -= 1;
                if self.brightness == 0 {
                    self.ps_text_pos_y = 30720;
                    self.sprites
                        .set_animation(self.sprite_press_start_text, 0, 0);
                    let s = self.sprites.sprite(self.sprite_press_start_text);
                    s.x_position = 120;
                    s.y_position = 120;
                    s.priority0 = 0;
                    s.priority1 = 0;
                    s.field_e = 0;
                    self.sprites.show(self.sprite_press_start_text, lcdc);
                    self.state = TsState::PressStartWait;
                }
            }
            TsState::PressStartWait => {
                if self.raw_input_pressed & (KEY_A | KEY_START) != 0 {
                    self.ps_text_velocity = 0;
                    self.states[TsItem::PressStartText as usize] = 2;
                    self.x_velocity_suitcase = 0;
                    self.states[TsItem::Suitcase as usize] = ScState::MoveLeft as i8;
                    // play_sfx_80195B4(96, -1) — audio not ported.
                    self.state = TsState::SuitcaseOpens;
                }
            }
            TsState::SuitcaseOpens => {
                // The item loop of TS_STATE_SUITCASE_OPENS: three items have
                // states >= 0 — suitcase, press-start text, bean pointer.
                match ScState::from_i8(self.states[TsItem::Suitcase as usize]) {
                    ScState::MoveLeft => {
                        self.x_velocity_suitcase -= 102;
                        self.x_pos_suitcase += self.x_velocity_suitcase;
                        if self.x_pos_suitcase <= 0x2000 {
                            self.x_pos_suitcase = 0x4000;
                            self.sprites.set_animation(self.sprite_suitcase, 6, 0);
                            self.timer = 0;
                            self.states[TsItem::Suitcase as usize] = ScState::BumpOpen as i8;
                        }
                    }
                    ScState::BumpOpen => {
                        if self.sprites.sprite(self.sprite_suitcase).animation_complete {
                            self.sprites.set_animation(self.sprite_suitcase, 4, 0);
                            self.states[TsItem::Suitcase as usize] = -1;
                        }
                        if self.timer < 0xFFFF {
                            if self.timer == 15 {
                                // The bean-pointer menu selector is thrown in.
                                self.bean_pos_x = 0x4000;
                                self.bean_pos_y = 33280;
                                self.bean_vel_x = 384;
                                self.bean_vel_y = 1536;
                                self.sprites
                                    .set_animation(self.sprite_bean_pointer, 11, 0);
                                let s = self.sprites.sprite(self.sprite_bean_pointer);
                                s.x_position = 64;
                                s.y_position = 130;
                                s.priority0 = 0;
                                s.priority1 = 0;
                                s.field_e = 0;
                                self.sprites.show(self.sprite_bean_pointer, lcdc);
                                self.states[TsItem::Pointer as usize] = 0;
                            }
                            self.timer += 1;
                        }
                    }
                    _ => {}
                }
                {
                    let s = self.sprites.sprite(self.sprite_suitcase);
                    s.x_position = (self.x_pos_suitcase / 256) as i16;
                    s.y_position = (self.y_pos_suitcase / 256) as i16;
                }

                // Press-start text falls off the bottom of the screen.
                if self.states[TsItem::PressStartText as usize] == 2 {
                    self.ps_text_velocity -= 98;
                    self.ps_text_pos_y -= self.ps_text_velocity;
                    if self.ps_text_pos_y > 45055 {
                        self.sprites.hide(self.sprite_press_start_text);
                        self.states[TsItem::PressStartText as usize] = -1;
                    }
                    let s = self.sprites.sprite(self.sprite_press_start_text);
                    s.y_position = (self.ps_text_pos_y / 256) as i16;
                }

                // The bean bounces up the menu rows, revealing each entry.
                match self.states[TsItem::Pointer as usize] {
                    0 => {
                        self.bean_vel_y -= 98;
                        self.bean_pos_y -= self.bean_vel_y;
                        self.bean_pos_x += self.bean_vel_x;
                        if self.bean_vel_y < 0 && self.bean_pos_y > 35839 {
                            self.bean_pos_y = 35840;
                            self.sprite_idx = 2;
                            self.states[TsItem::Pointer as usize] = 1;
                        }
                    }
                    1 => {
                        if self.bean_pos_y / 256 <= 20 * self.sprite_idx as i32 + 92 {
                            let menu_sprite = [
                                self.sprite_ml_game_text,
                                self.sprite_mb_game_text,
                                self.sprite_options_text,
                            ][self.sprite_idx as usize];
                            self.sprites.set_animation(menu_sprite, self.sprite_idx as usize + 3, 0);
                            let s = self.sprites.sprite(menu_sprite);
                            s.x_position = 180;
                            s.y_position = 20 * self.sprite_idx as i16 + 100;
                            self.sprites.show(menu_sprite, lcdc);

                            if self.sprite_idx == 0 {
                                self.sprites
                                    .set_animation(self.sprite_bean_pointer, 12, 0);
                                self.states[TsItem::Pointer as usize] = 2;
                            } else {
                                self.sprite_idx -= 1;
                            }
                        }
                        if self.states[TsItem::Pointer as usize] == 1 {
                            self.bean_pos_y -= 1536;
                        }
                    }
                    2 => {
                        if self.sprites.sprite(self.sprite_bean_pointer).animation_complete {
                            self.sprites
                                .set_animation(self.sprite_bean_pointer, 13, 0);
                            self.sprites
                                .set_animation(self.sprite_suitcase_visual, 0, 0);
                            let s = self.sprites.sprite(self.sprite_suitcase_visual);
                            s.x_position = 64;
                            s.y_position = 140;
                            s.priority0 = 1;
                            s.field_e = 1;
                            self.sprites.show(self.sprite_suitcase_visual, lcdc);
                            self.suitcase_visual_state = 0; // TS_SV_STATE_APPEAR

                            // WIN0 covers no visible rows (y 160..192) — the
                            // original enables it with WININ BG-only + color
                            // math and full WINOUT; replicate verbatim.
                            let d = u16::from_le_bytes([lcdc.io[0], lcdc.io[1]]) | 0x2000;
                            lcdc.io[0..2].copy_from_slice(&d.to_le_bytes());
                            lcdc.io[0x040] = 0xF0;
                            lcdc.io[0x041] = 0x00;
                            lcdc.io[0x044] = 0xA0;
                            lcdc.io[0x045] = 0x90;
                            lcdc.io[0x048] |= 0x0F; // WIN0: BG0-3
                            lcdc.io[0x048] &= !0x10; // WIN0: no OBJ
                            lcdc.io[0x048] |= 0x20; // WIN0: color math
                            lcdc.io[0x04A] |= 0x3F; // outside: everything

                            // multiplayer_serial_enable() — native no-op.
                            self.state = TsState::GameSelect;
                        }
                    }
                    _ => {}
                }
                {
                    let s = self.sprites.sprite(self.sprite_bean_pointer);
                    s.x_position = (self.bean_pos_x / 256) as i16;
                    s.y_position = (self.bean_pos_y / 256) as i16;
                }
            }
            TsState::GameSelect => {
                if self.raw_input_pressed & (KEY_A | KEY_START) != 0 {
                    // BLDCNT = TGT1_ALL|LIGHTEN; BLDY = 0 (fade-out begins).
                    lcdc.io[0x050..0x052].copy_from_slice(&0x00BFu16.to_le_bytes());
                    lcdc.io[0x054..0x056].copy_from_slice(&(0u16).to_le_bytes());
                    self.brightness = 16;
                    // play_sfx_80195B4(96, -1) + sub_80193B4 — audio/irq not ported.
                    self.state = TsState::FadeOut;
                } else {
                    // Menu nav keys off rawInput.repeated: a fresh press and
                    // the held-key auto-repeat both move the selection.
                    let prev = self.selection;
                    if self.raw_input_repeated & KEY_UP != 0 {
                        self.selection -= 1;
                        if self.selection < 0 {
                            self.selection = 2;
                        }
                    } else if self.raw_input_repeated & KEY_DOWN != 0 {
                        self.selection += 1;
                        if self.selection > 2 {
                            self.selection = 0;
                        }
                    }
                    if self.selection != prev {
                        // play_sfx_80195B4(95, -1) — audio not ported.
                        if self.suitcase_visual_state != 2 {
                            self.sprites.set_animation(
                                self.sprite_suitcase_visual,
                                (3 * self.selection + 2) as usize,
                                0,
                            );
                        }
                        self.suitcase_visual_state = 2; // TS_SV_STATE_DISAPPEAR
                        let s = self.sprites.sprite(self.sprite_bean_pointer);
                        s.y_position = 20 * self.selection as i16 + 92;
                    }
                }
            }
            TsState::FadeOut => {
                self.brightness -= 1;
                lcdc.io[0x054..0x056]
                    .copy_from_slice(&((16 - self.brightness) as u16).to_le_bytes());
                if self.brightness == 0 {
                    // The original hands off to LoadMenu / soft reset /
                    // OptionsMenu by selection. Those processes aren't
                    // ported; hold the white frame.
                }
            }
            _ => {}
        }

        // The mbsv (suitcase-visual) process tail: cycles the suitcase
        // contents through appear/idle/disappear loop anims.
        match self.suitcase_visual_state {
            0 => {
                if self.sprites.sprite(self.sprite_suitcase_visual).animation_complete {
                    self.sprites.set_animation(
                        self.sprite_suitcase_visual,
                        (3 * self.selection + 1) as usize,
                        0,
                    );
                    self.suitcase_visual_state = 1; // IDLE
                }
            }
            2 => {
                if self.sprites.sprite(self.sprite_suitcase_visual).animation_complete {
                    self.sprites.set_animation(
                        self.sprite_suitcase_visual,
                        (3 * self.selection) as usize,
                        0,
                    );
                    self.suitcase_visual_state = 0; // APPEAR
                }
            }
            _ => {}
        }

        self.finish_frame(lcdc);
        Next::KeepGoing
    }

    /// `preparePressStart` (src/title_screen.cpp:483–527).
    pub fn prepare_press_start(&mut self, lcdc: &mut Lcdc) {
        // Hide the license text; re-stage SS text below the logo.
        self.sprites.hide(self.sprite_license_text);
        self.sprites.set_animation(self.sprite_ss_text, 0, 0);
        let s = self.sprites.sprite(self.sprite_ss_text);
        s.x_position = 121;
        s.y_position = 80;
        s.x_scale = 256;
        s.y_scale = 256;
        s.priority0 = 0;
        s.priority1 = 0;
        s.field_e = 2;
        self.sprites.show(self.sprite_ss_text, lcdc);

        // Park the closed suitcase at the bottom of the screen.
        self.sprites.set_animation(self.sprite_suitcase, 2, 0);
        let s = self.sprites.sprite(self.sprite_suitcase);
        s.x_position = 120;
        s.y_position = 140;
        s.priority0 = 0;
        s.priority1 = 1;
        s.field_e = 2;
        s.paused = true;
        self.sprites.show(self.sprite_suitcase, lcdc);

        self.x_pos_suitcase = 30720; // 120 << 8
        self.y_pos_suitcase = 35840; // 140 << 8
        self.skip_suitcase_anim = false;

        // BG2 affine identity: PA=PD=256 (8.8), PB=PC=0, X/Y=0.
        lcdc.io[0x020..0x022].copy_from_slice(&256u16.to_le_bytes()); // BG2PA
        lcdc.io[0x022..0x024].copy_from_slice(&0u16.to_le_bytes()); // BG2PB
        lcdc.io[0x024..0x026].copy_from_slice(&0u16.to_le_bytes()); // BG2PC
        lcdc.io[0x026..0x028].copy_from_slice(&256u16.to_le_bytes()); // BG2PD
        lcdc.io[0x028..0x02C].copy_from_slice(&0u32.to_le_bytes()); // BG2X
        lcdc.io[0x02C..0x030].copy_from_slice(&0u32.to_le_bytes()); // BG2Y
        // BG0CNT = PRI(2)|SCREENBASE(24) (charbase stays 0)
        lcdc.io[0x008..0x00A]
            .copy_from_slice(&((2u16 | (24u16) << 8)).to_le_bytes());
        lcdc.io[0x010..0x012].copy_from_slice(&0u16.to_le_bytes());
        lcdc.io[0x012..0x014].copy_from_slice(&0u16.to_le_bytes());

        // Reset the ML-logo BG2 state and retire the suitcase item.
        self.ml_text_pos_y = 0;
        self.ml_text_scale_x = 256;
        self.ml_text_scale_y = 256;
        self.states[TsItem::Suitcase as usize] = -1;
    }

    /// `finish_frame` — `sprites_draw` → OAM sort → shadow-OAM copy.
    fn finish_frame(&mut self, lcdc: &mut Lcdc) {
        self.sprites.draw(lcdc);
    }

    /// `title_screen_scroll_sky_vblank` (src/title_screen.cpp:613–653):
    /// scrolls 5 sky bands at different speeds and builds a per-scanline
    /// BG1HOFS table (native equivalent of the HBlank DMA).
    fn scroll_sky_vblank(&mut self) {
        const SKY_BAND_COUNT: usize = 5;
        const SKY_BAND_ENDS: [usize; SKY_BAND_COUNT] = [15, 63, 95, 111, 158];

        // Move the sky bands to the left, each at its own speed. The
        // bottom band (band 4) stays in place.
        self.sky_band_scroll[0] -= 0x40;
        self.sky_band_scroll[1] -= 0x80;
        self.sky_band_scroll[2] -= 0x40;
        self.sky_band_scroll[3] -= 0x20;

        // Give every scanline the scroll of the band it is in.
        let mut line = 0usize;
        for band in 0..SKY_BAND_COUNT {
            let scroll = (self.sky_band_scroll[band] / 256) as i32 as u16;
            let last_line = SKY_BAND_ENDS[band];
            while line <= last_line {
                self.sky_line_scroll[line] = scroll;
                line += 1;
            }
        }
    }
}

/// Index of each TS_ITEM_* in `states`.
enum TsItem {
    Suitcase = 0,
    MlLogo = 1,
    SsText = 2,
    LicenseText = 3,
    PressStartText = 4,
    Pointer = 5,
}

/// TitleScreen state machine (include/title_screen.h:8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TsState {
    FadeIn = 0,
    TitleAnimation,
    PressStartShow,
    PressStartWait,
    SuitcaseOpens,
    GameSelect,
    FadeOut,
}

impl TsState {
    /// `dTitleScreenEntryStates` (src/title_screen.cpp:98): the state selected
    /// after fade-in, indexed by entryStateIdx.
    const ENTRY_STATES: [TsState; 3] = [
        TsState::TitleAnimation,
        TsState::PressStartShow,
        TsState::GameSelect,
    ];
}

/// Suitcase sub-states (include/title_screen.h:36).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScState {
    Falling = 0,
    HitGround,
    FallOver,
    Open,
    OpenWait,
    Close,
    MoveLeft,
    BumpOpen,
}

impl ScState {
    pub fn from_i8(v: i8) -> ScState {
        match v {
            0 => ScState::Falling,
            1 => ScState::HitGround,
            2 => ScState::FallOver,
            3 => ScState::Open,
            4 => ScState::OpenWait,
            5 => ScState::Close,
            6 => ScState::MoveLeft,
            _ => ScState::BumpOpen,
        }
    }
}

/// Per-frame scale table for the ML / SS / license text zoom (18 entries,
/// 256 = 1.0).
const TEXT_SCALES: [i16; 18] = [
    256, 256, 261, 250, 266, 245, 271, 240, 276, 235, 281, 230, 284, 227, 286, 225, 289, 222,
];

/// `IWRAM_DIV(0x10000, x)` — the per-axis affine scale the title text uses
/// (src/title_screen.cpp:823).
fn div_text_scale(x: i32) -> i32 {
    0x10000 / x
}

/// `BgAffineSet` with alpha == 0 (the only mode the title screen uses):
/// builds the BG2 affine matrix from sx/sy/tex/scr. Outputs are the
/// BG2PA..BG2PD and BG2X/BG2Y register values (8.8 fixed).
fn bg_affine_set_alpha0(
    _rom: &[u8],
    sx: i32,
    sy: i32,
    _tex_x: i32,
    _tex_y: i32,
    scr_x: i32,
    scr_y: i32,
) -> (u16, u16, u16, u16, i32, i32) {
    // alpha == 0: sin = 0, cos = 0x4000 (2.14 one) → pa=sx, pd=sy, pb=pc=0.
    let dx = (scr_x << 8) - (sx * _tex_x >> 8);
    let dy = (scr_y << 8) - (sy * _tex_y >> 8);
    (sx as u16, 0, 0, sy as u16, dx, dy)
}
