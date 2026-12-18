//! The ARM7TDMI CPU model: executors shared by the interpreter and the
//! static recompiler, plus the interpreter itself.
//!
//! Design rules that keep the recompilation honest:
//!
//! * Executors never advance `pc`; they return [`Flow`] and the dispatcher
//!   (interpreter loop or generated block function) applies it. Every block
//!   boundary is therefore an entry point, which is what the generated
//!   dispatcher keys its jump table on.
//! * The CPU's `pc` is the true next-fetch address, not the pipeline-shifted
//!   value. `Cpu::pc_base` supplies the shifted value only where the
//!   architecture reads it (PC-relative addressing).
//! * Memory always goes through [`Bus`], including instruction fetches, so
//!   I/O visibility and wait-state timing have exactly one home.

#![forbid(unsafe_code)]

pub mod bus;
pub mod cpu;
pub mod exec;
pub mod interp;

pub use bus::{Bus, Flow};
pub use cpu::{Cpsr, Cpu, Mode};
pub use interp::Interp;
