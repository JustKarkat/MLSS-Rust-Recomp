//! The four DMA channels: immediate, HBlank/VBlank, and special (audio FIFO)
//! timing. The `armed` flags live here; transfers run to completion in one
//! pass (real DMA interleaves with the CPU; correctness first here).

use crate::irq::IrqFlag;
use mlss_arm::Size;
use mlss_core::bus::Bus;

#[derive(Default)]
pub struct Dma {
    /// Channels armed for a non-immediate trigger.
    pub(crate) armed: [bool; 4],
}

impl Dma {
    pub fn new() -> Dma {
        Dma { armed: [false; 4] }
    }
}

impl crate::Gba {
    /// A DMA control register was written: immediate channels transfer now,
    /// others arm for their trigger.
    pub fn dma_control_written(&mut self, n: usize) {
        let ctl = self.io.dma_ctl(n);
        if ctl & 0x8000 == 0 {
            self.dma.armed[n] = false;
            return;
        }
        match (ctl >> 12) & 3 {
            0 => transfer_channel(self, n),
            _ => self.dma.armed[n] = true,
        }
    }

    /// Line-boundary trigger: `vblank_started` on line 160, `in_visible` for
    /// HBlank-style triggers.
    pub fn dma_line_event(&mut self, in_visible: bool, vblank_started: bool) {
        for n in 0..4 {
            if !self.dma.armed[n] {
                continue;
            }
            let timing = (self.io.dma_ctl(n) >> 12) & 3;
            if timing == 1 && vblank_started {
                self.dma.armed[n] = false;
                transfer_channel(self, n);
            } else if timing == 2 && in_visible && self.io.vcount() != 0 {
                transfer_channel(self, n);
            }
        }
    }
}

/// Run one channel's whole transfer from its IO registers.
pub fn transfer_channel(gba: &mut crate::Gba, n: usize) {
    let mut src = gba.io.dma_sa(n);
    let mut dst = gba.io.dma_da(n);
    // An EEPROM-window burst starts a fresh chip command.
    let eep_burst = dst & 0x0F00_0000 == 0x0D00_0000 || src & 0x0F00_0000 == 0x0D00_0000;
    if eep_burst {
        gba.eeprom.begin_command();
    }
    if eep_burst {
        gba.eeprom_burst = true;
    }
    let count = gba.io.dma_count(n);
    let ctl = gba.io.dma_ctl(n);
    // TEMP trace: unexpected EEPROM-window bursts.
    if std::env::var("GT_TRACE").is_ok()
        && (dst & 0x0F00_0000 == 0x0D00_0000 || src & 0x0F00_0000 == 0x0D00_0000)
        && !((count == 17 || count == 81) && dst & 0x0F00_0000 == 0x0D00_0000)
        && !(count == 68 && src & 0x0F00_0000 == 0x0D00_0000)
    {
        eprintln!(
            "[DMA3] unexpected eeprom burst src={src:08X} dst={dst:08X} count={count} ctl={ctl:04X}"
        );
    }
    let word = (ctl & 0x0400) != 0;
    let unit: u32 = if word { 4 } else { 2 };
    let size = if word { Size::Word } else { Size::Half };
    let fixed_src = (ctl >> 7) & 1 != 0;
    let dst_mode = (ctl >> 5) & 3;

    for _ in 0..count {
        let v = gba.read(src & !(unit - 1), size);
        let wdst = match dst_mode {
            2 => dst.wrapping_sub(unit),
            _ => dst,
        };
        gba.write(wdst & !(unit - 1), size, v);
        if !fixed_src {
            src = src.wrapping_add(unit);
        }
        dst = match dst_mode {
            0 => dst.wrapping_add(unit),
            2 => dst.wrapping_sub(unit),
            _ => dst,
        };
    }

    if eep_burst {
        gba.eeprom_burst = false;
    }

    // The enable bit clears on completion unless the channel repeats, so
    // busy-wait loops like `DmaCopy32`'s `while (DMA3CNT_H & 0x8000)` see the
    // transfer finish. Repeat keeps the channel armed for its next trigger.
    let repeat = (ctl & 0x0200) != 0;
    let timing = (ctl >> 12) & 3;
    if timing == 0 || !repeat {
        let ctl = gba.io.dma_ctl(n);
        gba.io.set_dma_ctl(n, ctl & !0x8000);
        gba.dma.armed[n] = false;
    }

    gba.io.raise(match n {
        0 => IrqFlag::Dma0,
        1 => IrqFlag::Dma1,
        2 => IrqFlag::Dma2,
        _ => IrqFlag::Dma3,
    });
}
