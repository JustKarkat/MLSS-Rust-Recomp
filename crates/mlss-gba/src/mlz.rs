//! MLZ decompression — the game's custom LZ77 variant.
//!
//! Mario & Luigi: Superstar Saga does not use the GBA BIOS LZ77; its assets
//! are stored in the "MLZ" byte-oriented LZ stream with a 0x400-byte rolling
//! window, decompressed by the routine at ROM `0x0800_0534`.
//!
//! The canonical implementation — ported behavior-for-behavior from the game's
//! own `asm/decompress.s`, including the quirks (variable-length size header
//! whose stored value is one less than the true size, the self-overlapping
//! `-0x400` window displacement, the `0x7F 0xFF` terminator inside the
//! copy-output command) — lives in [`mlss_rom::mlz`]. This module re-exports
//! it so the GBA crate exposes a single asset-loading surface.
//!
//! Stream layout:
//!
//! ```text
//! var   decompressed size, variable-length: first byte's low 6 bits are the
//!       size's low part; its top 2 bits count 1..3 continuation bytes that
//!       follow big-endian. The decompressor skips exactly these 1..4 bytes.
//! ...   commands until the terminator
//!
//! Commands (top three bits of the command byte):
//!   0xxxxxxx: copy LLLL+2 bytes from out - 0x400 + (DD<<8 | DD)   (terminator: 0x7F 0xFF)
//!   100NNNNN: NNNNN+1 literal bytes
//!   101NNNNN: (0x00, literal) pairs, N+1 of them
//!   110NNNNN: byte V repeated NNNNN+2 times
//!   111NNNNN: NNNNN+1 zeros (NNNNN < 31)
//!   11111111 NNNNNNNN: NNNNNNNN+32 zeros
//! ```

// Re-export the canonical implementation from mlss-rom.
pub use mlss_rom::mlz::{
    decompress, decompressed_size, header_len, try_decompress_at, MlzError,
};

#[doc(inline)]
pub use mlss_rom::mlz::decompress_diag;
