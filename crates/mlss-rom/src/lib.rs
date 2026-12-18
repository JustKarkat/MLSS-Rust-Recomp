//! ROM identification, asset ripping (lossless pack + exports) and format
//! decoders. The flagship decoder is [`mlz`]: the game's own compression,
//! ported behavior-for-behavior from `asm/decompress.s`.

#![forbid(unsafe_code)]

pub mod mlz;
pub mod sample;

pub use mlz::{decompressed_size, decompress, try_decompress_at, MlzError};
pub use sample::{scan_samples, write_wav, Sample};
