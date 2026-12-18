//! Static recompiler: discovers code in the ROM, lifts ARM/Thumb to Rust.
//!
//! Two halves:
//!
//! * [`discover`] — recursive descent through the ROM's machine code to find
//!   instructions, function entries and basic blocks (code and literal pools
//!   are interleaved, so linear sweep does not work).
//! * [`lift`] — turns each function into Rust source: a list of executor calls
//!   with constant arguments, one per instruction, with the original
//!   instruction kept as a comment. The generated code *is* the game's code,
//!   quirk for quirk; hand-written modules in `mlss-game` replace it by address.

#![forbid(unsafe_code)]

pub mod discover;
pub mod lift;
pub mod emit;

pub use discover::{Discovery, EntryKind, Function};
pub use emit::{emit_crate, SymbolMap};
pub use lift::{listing, short_desc, swi_name};
