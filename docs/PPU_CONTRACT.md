# mlss-ppu contract

You own **every file under `crates/mlss-ppu/`** and the `[dependencies]`
section of `crates/mlss-ppu/Cargo.toml`. Do not modify any other crate. If
you believe another crate has a bug, report it in your final message instead
of editing it.

## Goal

Implement a GBA PPU (ARM7TDMI-era, Mode 0–5) in `crates/mlss-ppu/src/lib.rs`
(add submodules as you see fit). It renders complete frames from raw memory
state, usable from `mlss-gba`'s run loop.

## Required public API (exact)

```rust
pub const SCREEN_W: usize = 240;
pub const SCREEN_H: usize = 160;

/// RGBA8888, row-major, SCREEN_W * SCREEN_H * 4 bytes.
pub type Frame = [u8];

/// Render one full frame.
///
/// * `io`    — the 1 KiB I/O register block (little-endian bytes) from
///   `mlss_gba::Io::b`. Relevant registers: DISPCNT 0x000, BGCNT 0x008..0x00E,
///   BG_palettes 0x0E0..0x0A8? (BGxHOFS etc. 0x010..0x01F, BGxVOFS 0x020..0x02F,
///   BG2/BG3 affine params 0x030..0x05F, WIN0/1 0x040..0x04D, IN 0x048/0x049,
///   BLDCNT 0x050, BLDALPHA 0x052, BLDY 0x054). MOSAIC 0x04C.
/// * `pal`   — 1 KiB palette RAM (BGR555 colors, bit 15 unused).
/// * `vram`  — 96 KiB VRAM (character/tile data, screen entries, bitmaps).
/// * `oam`   — 1 KiB OAM.
/// * `frame` — output, cleared to opaque black by the caller OR by you;
///   you must write every pixel every call.
pub fn render_frame(io: &[u8], pal: &[u8], vram: &[u8], oam: &[u8], frame: &mut [u8]);
```

Keep this exact signature — `mlss-gba` will call it as
`mlss_ppu::render_frame(&gba.io.b, &gba.pal, &gba.vram, &gba.oam, &mut gba.fb.0)`.

## Functional scope

1. **Display modes** (DISPCNT bits 0–2):
   - Mode 0: 4 text BGs (BG0–BG3), 4bpp/8bpp tiles, 256/one-palette, screen
     entries with flips/palette bank/priority, scroll via BGxHOFS/VOFS,
     256x256/512x256/256x512/512x512 map sizes.
   - Mode 1: text BG0/BG1 + affine BG2.
   - Mode 2: affine BG2/BG3 (16-bit screen entries, 128x128–1024x1024 maps,
     wraparound bit, affine matrices from BG2PA..BG3DV registers).
   - Mode 3: 240x160 16bpp direct-color bitmap.
   - Mode 4: 240x160 8bpp paletted bitmap, page flip via DISPCNT bit 4.
   - Mode 5: 160x128 16bpp bitmap, page flip, centered on the 240x160 screen.
   - Forced blank (DISPCNT bit 7): screen paints white.
2. **Sprites (OBJ)**: OAM attrs 0–2 (affine, size, tile/bitmap addressing,
   flips, palette, priority), 1D/2D mapping (DISPCNT bit 6), affine via OAM
   pa/pb/pc/pd, matrix disable bit, OBJ window bit. Modes 3/4/5 bitmap OBJs.
3. **Priorities**: BG priority (BGCNT bits 0–1) then OBJ priority (attr 2
   bits 10–11); lower number = on top; OBJ beats BG at equal priority.
   OBJ vs BG order resolved per DISPCNT bit 12/13 enables.
4. **Windows** (WIN0/WIN1 + OBJ window + OUT): window enable bits in
   DISPCNT 13–15, WIN0/1 horizontal/vertical regs, WININ/WINOUT control
   bits (per-window BG/OBJ/blend enables).
5. **Color effects** (BLDCNT): first/second target selection, mode
   (none/alpha/lighten/darken), BLDALPHA coefficients, BLDY amount.
6. **Mosaic** (register 0x04C) for BG and OBJ when enabled per layer.

## Quality bar

- `#![forbid(unsafe_code)]`.
- No panics on any input: every VRAM/OAM/pal index must be masked. Run the
  renderer over randomized memory in a test (`proptest`-style loop with a
  plain RNG or a simple xorshift is fine — do NOT add heavy deps) and assert
  it never panics.
- Colors: BGR555 → RGBA8888 with the standard 3→8-bit expansion
  `(c5 << 3) | (c5 >> 2)`; alpha byte 255 (the blend is done in-render).
- If a feature is too intricate, implement it accurately for the common case
  and add a `// TODO(accuracy):` comment — but windows/blend/priority MUST
  be correct because MLSS leans on them.

## Tests (in `crates/mlss-ppu/tests/`)

- `no_panics_random_memory`: randomized io/pal/vram/oam, all modes cycled,
  never panics.
- `mode3_solid_color`: write one BGR555 color across mode-3 VRAM, assert
  every frame pixel matches the expanded color.
- `mode0_first_tile`: minimal mode-0 setup (one tile, one screen entry,
  palette), assert specific pixel colors at specific coordinates.
- `forced_blank_is_white`: DISPCNT bit 7 set → all pixels 255,255,255,255.
- `sprite_priority_over_bg`: OBJ pixel beats BG0 at equal priority.

## Verify before finishing

```
export RUSTUP_HOME=$HOME/.rustup CARGO_HOME=$HOME/.cargo PATH=$HOME/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin:$PATH
cargo check -p mlss-ppu
cargo test -p mlss-ppu
```

Both must pass from the workspace root `/home/joshuashearussell/Documents/Experiments/mlss-rs`.
Do not run plain `cargo` — it fails on this machine with an "unknown proxy"
error unless the env above is set.

## Report back

- What you implemented, what is TODO(accuracy)
- Test output summary (pass counts)
- Any contract ambiguities you resolved and how
