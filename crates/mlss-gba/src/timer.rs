//! The four timers: prescaled counters with cascade chaining and overflow
//! IRQs. Register halves live in IO; counter state lives here.

use crate::irq::IrqFlag;
use crate::io::Io;

pub struct Timers {
    /// Current 16-bit counters.
    pub counter: [u16; 4],
    /// Remainder subticks below the prescale resolution.
    sub: [u32; 4],
    /// Reload values latched from CNT_L writes.
    reload: [u16; 4],
    /// Did timer N overflow during the last `sync`? (Read low-to-high by the
    /// cascade chain.)
    overflowed: [bool; 4],
}

impl Default for Timers {
    fn default() -> Self {
        Self::new()
    }
}

impl Timers {
    pub fn new() -> Timers {
        Timers { counter: [0; 4], sub: [0; 4], reload: [0; 4], overflowed: [false; 4] }
    }

    /// CNT_L write: while a timer is disabled this sets the counter directly;
    /// while enabled it only latches the reload for the next wraparound.
    pub fn write_reload(&mut self, n: usize, v: u16, enabled: bool) {
        self.reload[n] = v;
        if !enabled {
            self.counter[n] = v;
            self.sub[n] = 0;
        }
    }

    /// CNT_H write: a rising enable edge loads the counter from the latch.
    pub fn write_control(&mut self, n: usize, old: u16, new: u16) {
        if (old & 0x80) == 0 && (new & 0x80) != 0 {
            self.counter[n] = self.reload[n];
            self.sub[n] = 0;
        }
        if (old & 0x80) != 0 && (new & 0x80) == 0 {
            self.sub[n] = 0;
        }
    }

    /// Advance all timers by `cycles` of the 16.78 MHz clock.
    pub fn sync(&mut self, io: &mut Io, cycles: u32) {
        for n in 0..4 {
            let ctl = io.tm_cnt_h(n);
            self.overflowed[n] = false;
            if ctl & 0x80 == 0 {
                continue;
            }
            if (ctl & 0x04) != 0 {
                // Cascade: counts overflows of the previous timer.
                if n > 0 && self.overflowed[n - 1] {
                    self.overflowed[n] = self.tick(n, io, 1);
                }
                continue;
            }
            let prescale: u32 = match ctl & 0x03 {
                0 => 1,
                1 => 64,
                2 => 256,
                _ => 1024,
            };
            let total = self.sub[n] + cycles;
            let ticks = total / prescale;
            self.sub[n] = total % prescale;
            if ticks > 0 {
                self.overflowed[n] = self.tick(n, io, ticks as u16);
            }
        }
    }

    fn tick(&mut self, n: usize, io: &mut Io, ticks: u16) -> bool {
        let mut c = self.counter[n] as u32 + ticks as u32;
        let mut overflowed = false;
        let period = 0x1_0000 - self.reload[n] as u32;
        while c >= 0x1_0000 {
            c -= period.max(1);
            overflowed = true;
            io.raise(match n {
                0 => IrqFlag::Timer0,
                1 => IrqFlag::Timer1,
                2 => IrqFlag::Timer2,
                _ => IrqFlag::Timer3,
            });
        }
        self.counter[n] = c as u16;
        overflowed
    }

    /// CNT_L read: the live counter.
    pub fn read_count(&self, n: usize) -> u16 {
        self.counter[n]
    }
}
