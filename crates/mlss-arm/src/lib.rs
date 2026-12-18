//! ARM7TDMI (ARMv4T) instruction decoder, semantic IR and disassembler.
//!
//! This crate is deliberately pure: it turns machine code into a small semantic
//! IR ([`Op`]) plus a readable listing. Execution lives in `mlss-core` and
//! static translation lives in `mlss-recomp`; both consume the same [`Instr`]s,
//! so a quirk only has to be understood once.
//!
//! ARM7TDMI specifics that later layers rely on (and that this decoder keeps
//! visible in the IR rather than "fixing up"):
//!
//! * `MRS`/`MSR` on v4T live in the data-processing opcode space (and, for
//!   ARM6/7 compatibility, in the coprocessor space as `MRC`/`MCR p14/p15`).
//! * There is no `BLX`, no `MSR #imm`, no `CBZ`, no extend instructions.
//! * `BL` is a prefix/suffix pair; the suffix is valid on its own and computes
//!   its target from whatever is in `r14` at the time.

#![forbid(unsafe_code)]

mod decode;
mod disasm;
mod ir;

pub use decode::{decode_arm, decode_thumb};
pub use disasm::{disasm, reg_name};
pub use ir::*;
