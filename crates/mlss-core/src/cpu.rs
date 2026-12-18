//! ARM7TDMI CPU state: registers, banking, CPSR with the v4T quirks visible.

use mlss_arm::Reg;

/// CPU modes, encoded as the real 5-bit mode field values so `MRS`/`MSR` and
/// the SPSR plumbing stay literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Mode {
    User = 0x10,
    Fiq = 0x11,
    Irq = 0x12,
    Supervisor = 0x13,
    Abort = 0x17,
    Undefined = 0x1B,
    System = 0x1F,
}

impl Mode {
    pub const fn from_bits(v: u8) -> Mode {
        match v & 0x1F {
            0x10 => Mode::User,
            0x11 => Mode::Fiq,
            0x12 => Mode::Irq,
            0x13 => Mode::Supervisor,
            0x17 => Mode::Abort,
            0x1B => Mode::Undefined,
            0x1F => Mode::System,
            _ => Mode::User, // unpredictable encodings behave as user
        }
    }

    /// Modes with their own banked `sp`/`lr` (user and system share one bank).
    pub const fn has_own_bank(self) -> bool {
        !matches!(self, Mode::User | Mode::System)
    }

    /// Modes with an SPSR (all except user and system).
    pub const fn has_spsr(self) -> bool {
        self.has_own_bank()
    }

    /// Bank slot index for `sp`/`lr`; user and system share slot 0.
    pub const fn bank(self) -> usize {
        match self {
            Mode::User | Mode::System => 0,
            Mode::Fiq => 1,
            Mode::Irq => 2,
            Mode::Supervisor => 3,
            Mode::Abort => 4,
            Mode::Undefined => 5,
        }
    }
}

/// Decomposed CPSR. Flags live unpacked so the executor hot path avoids
/// shift/mask round trips; `MRS`/`MSR` compose and decompose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cpsr {
    pub n: bool,
    pub z: bool,
    pub c: bool,
    pub v: bool,
    /// IRQ disable (I bit).
    pub irq_disable: bool,
    /// FIQ disable (F bit); the GBA has no FIQ source but games toggle it.
    pub fiq_disable: bool,
    /// Thumb state (T bit).
    pub thumb: bool,
    pub mode: Mode,
}

impl Default for Cpsr {
    fn default() -> Self {
        Cpsr { n: false, z: false, c: false, v: false, irq_disable: false, fiq_disable: false, thumb: false, mode: Mode::User }
    }
}

impl Cpsr {
    pub fn from_u32(v: u32) -> Cpsr {
        Cpsr {
            n: v & (1 << 31) != 0,
            z: v & (1 << 30) != 0,
            c: v & (1 << 29) != 0,
            v: v & (1 << 28) != 0,
            irq_disable: v & (1 << 7) != 0,
            fiq_disable: v & (1 << 6) != 0,
            thumb: v & (1 << 5) != 0,
            mode: Mode::from_bits(v as u8),
        }
    }

    pub fn to_u32(self) -> u32 {
        let mut v = (self.mode as u32) & 0x1F;
        if self.thumb {
            v |= 1 << 5;
        }
        if self.fiq_disable {
            v |= 1 << 6;
        }
        if self.irq_disable {
            v |= 1 << 7;
        }
        if self.v {
            v |= 1 << 28;
        }
        if self.c {
            v |= 1 << 29;
        }
        if self.z {
            v |= 1 << 30;
        }
        if self.n {
            v |= 1 << 31;
        }
        v
    }
}

/// The CPU. `r[13]`/`r[14]` hold the *current mode's* bank contents; other
/// modes' values live in `banks`, and FIQ additionally banks `r8`-`r12`.
pub struct Cpu {
    pub r: [u32; 16],
    pub cpsr: Cpsr,
    /// Banked `r13`/`r14` per mode slot ([`Mode::bank`]).
    pub banks: [(u32, u32); 6],
    /// Banked SPSR per mode slot; `None` for user/system.
    pub spsrs: [Option<Cpsr>; 6],
    /// FIQ's private `r8`-`r12`.
    pub fiq_bank: [u32; 5],
    /// The out-of-FIQ `r8`-`r12`, stashed while in FIQ mode.
    pub nonfiq_r8_r12: [u32; 5],
    /// Address of the next instruction to fetch, WITHOUT the pipeline offset.
    /// Executors add the offset explicitly where the architecture demands it;
    /// the dispatcher needs the true address to know what to fetch next.
    pub pc: u32,
    /// Internal-op cycles accrued by executors (multiplies, etc.), flushed to
    /// the bus by the dispatcher.
    pub pending_cycles: u32,
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    pub fn new() -> Cpu {
        Cpu {
            r: [0; 16],
            cpsr: Cpsr {
                mode: Mode::Supervisor,
                irq_disable: true,
                fiq_disable: true,
                ..Cpsr::default()
            },
            banks: [(0, 0); 6],
            spsrs: [None; 6],
            fiq_bank: [0; 5],
            nonfiq_r8_r12: [0; 5],
            pc: 0,
            pending_cycles: 0,
        }
    }

    #[inline]
    pub fn reg(&self, r: Reg) -> u32 {
        self.r[(r & 15) as usize]
    }

    #[inline]
    pub fn set_reg(&mut self, r: Reg, v: u32) {
        self.r[(r & 15) as usize] = v;
    }

    /// Switch mode. `r13`/`r14` re-bank when the slot changes; FIQ additionally
    /// swaps `r8`-`r12`. On the ARM7TDMI a mode change to the *current* mode
    /// does not re-bank.
    pub fn switch_mode(&mut self, new: Mode) {
        let old = self.cpsr.mode;
        if old.bank() != new.bank() {
            let ob = old.bank();
            let nb = new.bank();
            self.banks[ob] = (self.r[13], self.r[14]);
            let (sp, lr) = self.banks[nb];
            self.r[13] = sp;
            self.r[14] = lr;
        }
        if (old == Mode::Fiq) != (new == Mode::Fiq) {
            if new == Mode::Fiq {
                self.nonfiq_r8_r12.copy_from_slice(&self.r[8..13]);
                let bank = self.fiq_bank;
                self.r[8..13].copy_from_slice(&bank);
            } else {
                self.fiq_bank.copy_from_slice(&self.r[8..13]);
                let saved = self.nonfiq_r8_r12;
                self.r[8..13].copy_from_slice(&saved);
            }
        }
        self.cpsr.mode = new;
    }

    /// Current mode's SPSR, if it has one.
    pub fn spsr(&self) -> Option<Cpsr> {
        self.spsrs[self.cpsr.mode.bank()]
    }

    pub fn set_spsr(&mut self, v: Cpsr) {
        let b = self.cpsr.mode.bank();
        if self.cpsr.mode.has_spsr() {
            self.spsrs[b] = Some(v);
        }
    }
}
