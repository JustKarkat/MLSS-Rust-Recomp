# MLSS-Rust-Recomp

**Mario & Luigi: Superstar Saga (USA) — Native Rust Recompilation**

A native recompilation of Mario & Luigi: Superstar Saga for the Game Boy Advance, written entirely in Rust. Not an emulator — the GBA ROM code is translated to native Rust via c2rust and runs directly on your host CPU, using the original ROM's assets.

## What is this?

This is a **native recompilation** (recomp), not an emulator. The GBA's ARM7TDMI code has been statically translated to Rust, which runs natively on your CPU. Only the ROM's assets (graphics, audio, etc.) are loaded at runtime — no emulation of GBA behavior is recreated from scratch.

## Repository contents

```
mlss-rs/
├── crates/
│   ├── mlss-core/          # ARM7TDMI CPU model, interpreter, execution engine
│   ├── mlss-arm/           # ARM7TDMI instruction decoder, semantic IR
│   ├── mlss-gba/           # GBA hardware model: memory map, IO, DMA, timers, BIOS LLE, APU
│   ├── mlss-ppu/           # GBA PPU renderer: modes 0-5, OBJs, windows, blending, mosaic
│   ├── mlss-player/        # Main binary: runtime ABI, dispatch loop, game loop
│   ├── mlss-recomp-rt/     # Runtime ABI: 35 C-compatible symbols for translated code
│   ├── mlss-recomp/        # ROM analysis tools
│   ├── mlss-rom/           # ROM inventory, MLZ decompression, asset ripping
│   ├── mlss-game/          # Game-specific components
│   └── mlss-gen/           # Code generation tools
├── recomp-mlss/            # c2rust-generated C corpus (15,230 functions)
├── recomp-mlss-translated/ # c2rust-translated Rust source
├── recomp-mlss-rust/       # Transpiled Rust corpus
├── gen_dispatch.py         # Dispatch table generator
└── recomp-mlss/            # gbarecomp reference toolchain
```

## Key features

- **Full C→Rust conversion**: All 15,230 functions translated from the GBA ROM via c2rust
- **35-symbol Rust runtime ABI**: Complete C ABI compatibility for translated code
- **GBA hardware model**: Memory map, I/O registers, DMA, timers, IRQ, BIOS LLE
- **PPU renderer**: Modes 0-5, Object Attribute Memory (OAM), windows, color blending, mosaic effects
- **APU**: 4 sound channels (square ×2, wave, noise) + Direct Sound channels
- **Asset loading**: MLZ compression, tilemaps, palettes, PCM samples
- **wgpu renderer**: Hardware-accelerated graphics output

## Build

Requires Rust nightly (for wgpu graphics):

```bash
cd crates/mlss-player
cargo build --release
```

The binary will be at `target/release/mlss-player`.

## Running

You need a copy of the Mario & Luigi: Superstar Saga (USA) GBA ROM. Place it as `mlss.gba` in the project root or pass it with `--rom`:

```bash
cargo run --release -- --rom /path/to/mlss.gba
```

Or place `mlss.gba` in the same directory as the binary and run:
```
./target/release/mlss-player
```

## Controls

| Key | GBA Button |
|-----|------------|
| Z | A |
| X | B |
| Shift | Select |
| Enter | Start |
| Arrow keys | D-pad |
| A | R |
| S | L |

## Project structure

- `crates/mlss-recomp-rt/` — Runtime ABI (35 C-compatible symbols)
- `crates/mlss-gba/` — GBA hardware model
- `crates/mlss-ppu/` — PPU renderer
- `crates/mlss-player` — Main binary + dispatch loop
- `recomp-mlss-translated/` — c2rust-translated Rust source (15,230 functions)

## License

This project is for educational and preservation purposes. You must own a legal copy of Mario & Luigi: Superstar Saga to use the ROM with this recompilation.

No Nintendo code, assets, or ROM images are included in this repository.

## Developer tooling

ROM-free self-test: `bash tools/selftest.sh`. ROM-side diagnostics (disassembly, miss-log analysis, reference traces) and the
contributor guide are in [`docs/LOCAL_AGENT_GUIDE.md`](docs/LOCAL_AGENT_GUIDE.md).
