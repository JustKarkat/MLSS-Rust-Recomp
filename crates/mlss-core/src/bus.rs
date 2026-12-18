//! CPU-visible bus interface and control flow results.
//!
//! The executors are generic over [`Bus`] so the same code drives the
//! interpreter, the GBA hardware model, and the differential-test rig.

use crate::cpu::Cpu;
use mlss_arm::Size;

/// What happened after one instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// Keep executing sequentially; the dispatcher adds the instruction's
    /// own length to `pc`.
    Next,
    /// Transfer control to `addr`, in `thumb` state. Bit 0 of `addr` is the
    /// Thumb bit on entry paths the executors build themselves; the dispatcher
    /// normalises with `& !1` and uses `thumb` directly.
    Jump { addr: u32, thumb: bool },
}

/// Memory the CPU can see, with lazy cycle accounting.
///
/// All addresses arrive masked to 32 bits and word-aligned as the instruction
/// specified; unaligned CPU accesses rotate rather than fault (ARM7TDMI), and
/// that rotation is the executor's job, not the bus's.
pub trait Bus {
    fn read(&mut self, addr: u32, size: Size) -> u32;
    fn write(&mut self, addr: u32, size: Size, value: u32);

    /// Account for `cycles` spent since the last call (timers, video, DMA).
    fn sync(&mut self, cycles: u32);

    /// An IRQ has been raised and is not masked by IE/IME.
    fn irq_pending(&self) -> bool;

    /// Software interrupt hook. Return `true` when handled (e.g. HLE'd BIOS
    /// call); `false` lets the CPU take the real exception into the BIOS
    /// vector at 0x08.
    ///
    /// On `true` the dispatcher jumps to the *current* `cpu.pc`: a completed
    /// call advances `pc` past the SWI itself; a suspending call (IntrWait
    /// family) leaves `pc` on the SWI so it re-enters after the wait.
    fn swi(&mut self, _cpu: &mut Cpu, _n: u32) -> bool {
        false
    }
}
