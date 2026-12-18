//! The GBA hardware model around the CPU core: memory map, I/O registers,
//! timers, DMA, interrupt plumbing, HLE BIOS, and the save chip.
//!
//! Timing model: coarse-but-honest. `Bus::sync` advances video lines, timers,
//! and fires DMA triggers; the CPU halts on `swi 2`/`swi 4` until an IRQ is
//! pending. Everything the CPU observes (I/O reads) is computed from this
//! state, so the game sees a machine that behaves, not one that looks busy.

#![forbid(unsafe_code)]

mod apu;
mod assets;
mod bios;
mod mlz;
mod dma;
mod eeprom;
mod io;
mod irq;
mod memmap;
mod rom;
mod timer;

#[cfg(feature = "audio")]
mod audio;

pub use apu::Apu;
pub use assets::*;
#[allow(unused_imports)]
pub use mlz::*;
#[cfg(feature = "audio")]
pub use audio::AudioOutput;
pub use bios::{Bios, HleResult};
pub use dma::Dma;
pub use eeprom::Eeprom;
pub use io::Io;
pub use irq::IrqFlag;
pub use rom::*;
pub use timer::Timers;

use mlss_core::bus::Bus;
use mlss_core::cpu::{Cpu, Mode};
use mlss_arm::Size;

/// Master clock: 16.78 MHz.
pub const CLOCK_HZ: u32 = 16_777_216;
pub const CYCLES_PER_SCANLINE: u32 = 1232;
pub const SCANLINES_PER_FRAME: u32 = 228; // 160 visible + 68 vblank
pub const CYCLES_PER_FRAME: u32 = CYCLES_PER_SCANLINE * SCANLINES_PER_FRAME;
pub const SCREEN_W: usize = 240;
pub const SCREEN_H: usize = 160;

/// Resume address of the emulated BIOS IRQ trampoline. The real BIOS IRQ
/// handler lives at 0x134; a dispatched handler returns to it with `bx lr`,
/// and the epilogue then performs `subs pc, lr, #4`. Our trampoline parks the
/// handler's `lr` here and finishes the return itself (see `run_frame`).
const IRQ_BIOS_RESUME: u32 = 0x134;

/// A completed frame in RGBA8888, row-major.
pub struct FrameBuffer(pub Vec<u8>);

impl FrameBuffer {
    pub fn new() -> FrameBuffer {
        FrameBuffer(vec![0; SCREEN_W * SCREEN_H * 4])
    }
}

impl Default for FrameBuffer {
    fn default() -> Self {
        Self::new()
    }
}

/// Buttons, active-low in KEYINPUT (bit set = released).
#[derive(Clone, Copy, Default, Debug)]
pub struct Input {
    pub a: bool,
    pub b: bool,
    pub select: bool,
    pub start: bool,
    pub right: bool,
    pub left: bool,
    pub up: bool,
    pub down: bool,
    pub r: bool,
    pub l: bool,
}

impl Input {
    fn keyinput(&self) -> u16 {
        let mut v = 0x03FF;
        for (pressed, bit) in [
            (self.a, 0u16),
            (self.b, 1),
            (self.select, 2),
            (self.start, 3),
            (self.right, 4),
            (self.left, 5),
            (self.up, 6),
            (self.down, 7),
            (self.r, 8),
            (self.l, 9),
        ] {
            if pressed {
                v &= !(1 << bit);
            }
        }
        v
    }
}

/// Frame output sink.
pub trait FrameSink {
    fn frame(&mut self, _fb: &FrameBuffer) {}
}

/// The whole console.
pub struct Gba {
    pub cpu: Cpu,
    pub rom: Vec<u8>,
    pub iwram: [u8; 0x8000],
    pub ewram: [u8; 0x4_0000],
    pub pal: [u8; 0x400],
    pub vram: [u8; 0x1_8000],
    pub oam: [u8; 0x400],
    pub sram: Vec<u8>,
    pub io: Io,
    pub timers: Timers,
    pub dma: Dma,
    pub apu: Apu,
    pub bios_hle: Bios,
    /// Cartridge EEPROM save chip (0x0D000000 DMA window).
    pub eeprom: Eeprom,
    pub input: Input,
    pub halted: bool,
    pub stopped: bool,
    pub frame_ready: bool,
    pub fb: FrameBuffer,
    /// Position within the current video frame.
    pub cycles_into_frame: u32,
    pub frames: u64,
    /// If set, stop after this many steps (debugger entry point).
    pub step_limit: Option<u64>,
    /// While an IRQ-dispatched handler is running: the hardware-style return
    /// address (interrupted pc + 4). `None` when no handler is in flight.
    irq_return: Option<u32>,
    /// TEMP: a DMA burst is touching the EEPROM window.
    pub eeprom_burst: bool,
    /// TEMP: pc of the instruction being executed (for bus-side diagnostics).
    pub cur_pc: u32,
    /// TEMP: previous pc.
    pub debug_prev_pc: u32,
    /// TEMP: background-task dump flag.
    pub bt_dumped: bool,
    /// TEMP: frame-14 trace flags.
    pub trace_f14: bool,
    pub trace_lines: u32,
    pub bad_pc_reported: bool,
    pub bad_pc_reported2: bool,
    pub reboot_count: u32,
    pub pc_trace: std::collections::VecDeque<u32>,
}

impl Gba {
    pub fn new(rom: Vec<u8>) -> Gba {
        Gba {
            cpu: Cpu::new(),
            rom,
            iwram: [0; 0x8000],
            ewram: [0; 0x4_0000],
            pal: [0; 0x400],
            vram: [0; 0x1_8000],
            oam: [0; 0x400],
            sram: vec![0xFF; 0x1_0000],
            io: Io::new(),
            timers: Timers::new(),
            dma: Dma::new(),
            apu: Apu::new(),
            bios_hle: Bios::new(),
            eeprom: Eeprom::new(),
            input: Input::default(),
            halted: false,
            stopped: false,
            frame_ready: false,
            fb: FrameBuffer::new(),
            cycles_into_frame: 0,
            frames: 0,
            step_limit: None,
            irq_return: None,
            eeprom_burst: false,
            cur_pc: 0,
            debug_prev_pc: 0,
            bt_dumped: false,
            trace_f14: false,
            trace_lines: 0,
            bad_pc_reported: false,
            bad_pc_reported2: false,
            reboot_count: 0,
            pc_trace: std::collections::VecDeque::with_capacity(700),
        }
    }

    /// Reset like the BIOS does. Real hardware enters the BIOS at 0x0000_0000,
    /// which jumps to 0x0800_0000; our HLE BIOS skips straight there. The ROM
    /// header has no entry vector — `_start` at 0x0800_0000 is ARM `b Init`.
    /// crt0 (0x0800_00C0) sets up stacks, copies .data, zeroes .bss, and
    /// installs the IRQ handler before AgbMain ever runs — entering anywhere
    /// else runs the game on an uninitialized machine.
    pub fn boot(&mut self) {
        self.cpu = Cpu::new();
        self.cpu.pc = 0x0800_0000;
        self.cpu.cpsr.thumb = false;
        self.cpu.cpsr.mode = Mode::System;
        // crt0 switches modes itself; start unmasked like post-BIOS hardware.
        self.cpu.cpsr.irq_disable = false;
        self.cpu.cpsr.fiq_disable = false;
        self.halted = false;
        self.stopped = false;
        self.irq_return = None;
    }

    /// The BIOS "master interrupt check" shadow at 0x03007FF8. The real BIOS
    /// IRQ path keeps `IE & IF` here, and `IntrWait` polls it — games' IRQ
    /// handlers OR their flag in (`INTR_CHECK |= flag`) to release the wait.
    pub fn intr_check(&self) -> u16 {
        u16::from_le_bytes(self.iwram[0x7FF8..0x7FFA].try_into().unwrap())
    }

    /// Clear bits in the master interrupt check shadow.
    pub fn clear_intr_check(&mut self, mask: u16) {
        let cur = self.intr_check();
        let v = cur & !mask;
        self.iwram[0x7FF8..0x7FFA].copy_from_slice(&v.to_le_bytes());
    }

    fn read_rom_word(&self, off: u32) -> u32 {
        let off = off as usize;
        if off + 4 <= self.rom.len() {
            u32::from_le_bytes(self.rom[off..off + 4].try_into().unwrap())
        } else {
            0
        }
    }

    /// Advance hardware by `cycles`.
    pub fn sync(&mut self, cycles: u32) {
        if cycles == 0 {
            return;
        }
        self.timers.sync(&mut self.io, cycles);
        self.apu.step(cycles);
        let prev_line = self.cycles_into_frame / CYCLES_PER_SCANLINE;
        self.cycles_into_frame = (self.cycles_into_frame + cycles) % CYCLES_PER_FRAME;
        let line = self.cycles_into_frame / CYCLES_PER_SCANLINE;
        if line != prev_line {
            self.io.set_vcount(line as u16);
            self.io.update_vcount(line as u16);
            let vblank_started = line == 160;
            let in_visible = line < 160;
            // DISPSTAT status halves track the video position: bit 0 is the
            // vblank flag the game polls, bit 1 is hblank (start-of-line is
            // never in hblank in this coarse model).
            let mut stat = self.io.dispstat();
            stat = (stat & !0x0003) | u16::from(line >= 160);
            self.io.set_dispstat(stat);
            // IRQ sources are gated by DISPSTAT enables, exactly like
            // hardware: a game that never sets bit 3 never sees a vblank
            // interrupt flag.
            if vblank_started {
                if stat & (1 << 3) != 0 {
                    self.io.raise(IrqFlag::VBlank);
                }
            } else if in_visible && stat & (1 << 4) != 0 {
                self.io.raise(IrqFlag::HBlank);
            }
            self.dma_line_event(in_visible, vblank_started);
            if line == 0 {
                self.frames += 1;
                self.frame_ready = true;
            }
        }
    }

    /// Run until a frame boundary is crossed (or the step cap trips).
    /// Returns true if a frame completed.
    pub fn run_frame(&mut self, sink: &mut dyn FrameSink, max_steps: u64) -> bool {
        self.frame_ready = false;
        let mut steps = 0u64;
        let cap = self.step_limit.map_or(max_steps, |l| l.min(max_steps));
        while !self.frame_ready && steps < cap {
            if self.stopped {
                break;
            }
            if self.frames >= 12
                && self.cpu.r[13] == 0
                && !self.bad_pc_reported
            {
                self.bad_pc_reported = true;
                eprintln!(
                    "[SP0] pc={:08X} mode={:?} frame={} prev={:08X}",
                    self.cpu.pc, self.cpu.cpsr.mode, self.frames, self.debug_prev_pc
                );
            }
            if self.frames == 13 && !self.bt_dumped {
                self.bt_dumped = true;
                let w = |off: usize| u32::from_le_bytes(self.iwram[off..off + 4].try_into().unwrap());
                eprintln!(
                    "[BT] nested(0D0C)={} running={} suspended={} task_sp={} main_sp={} resume={} task={:08X}",
                    w(0xD0C),
                    w(0xD40) & 0xFF,
                    w(0xD41) & 0xFF,
                    w(0xD44),
                    w(0xD48),
                    w(0xD4C),
                    w(0xD50)
                );
            }
            if self.frames >= 20 && self.cpu.cpsr.mode == Mode::Undefined && !self.bad_pc_reported2 {
                self.bad_pc_reported2 = true;
                eprintln!(
                    "[UNDEFMODE] pc={:08X} lr={:08X} sp={:08X} frame={} r0={:08X} r1={:08X} r12={:08X}",
                    self.cpu.pc, self.cpu.r[14], self.cpu.r[13], self.frames,
                    self.cpu.r[0], self.cpu.r[1], self.cpu.r[12]
                );
                let tail: Vec<String> = self.pc_trace.iter().rev().take(80).rev().map(|p| format!("{p:08X}")).collect();
                eprintln!("trace: {}", tail.join(" "));
            }
            if self.frames >= 30 && self.halted && !self.bad_pc_reported2 {
                self.bad_pc_reported2 = true;
                eprintln!("[HALT14] pc={:08X} frame={} shadow={:04X} if={:04X}", self.cpu.pc, self.frames, self.intr_check(), self.io.iflags());
                let tail: Vec<String> = self.pc_trace.iter().rev().take(60).rev().map(|p| format!("{p:08X}")).collect();
                eprintln!("trace: {}", tail.join(" "));
            }
            // BIOS IRQ epilogue: a dispatched handler returned to the
            // trampoline address. Perform `ldmfd sp_irq!, {r0-r3, r12, lr};
            // subs pc, lr, #4` — the LR slot comes back off the stack because
            // IntrMain may have rewritten it (background-task suspension).
            if self.irq_return.is_some() && self.cpu.pc == IRQ_BIOS_RESUME {
                let _ = self.irq_return.take().unwrap();
                let sp = self.cpu.r[13] as usize & 0x7FFF;
                let word =
                    |k: usize| u32::from_le_bytes(self.iwram[sp + k..sp + k + 4].try_into().unwrap());
                self.cpu.r[0] = word(0x00);
                self.cpu.r[1] = word(0x04);
                self.cpu.r[2] = word(0x08);
                self.cpu.r[3] = word(0x0C);
                self.cpu.r[12] = word(0x10);
                let lr_value = word(0x14);
                self.cpu.r[13] = self.cpu.r[13].wrapping_add(24);
                if let Some(cpsr) = self.cpu.spsrs[Mode::Irq.bank()].take() {
                    self.cpu.switch_mode(cpsr.mode);
                    self.cpu.cpsr = cpsr;
                }
                self.cpu.pc = lr_value.wrapping_sub(4);
            }
            if self.halted {
                if self.bus_irq_pending() {
                    self.halted = false;
                    // HLE suspend (IntrWait) resolves by re-reading IF; the
                    // SWI re-executes because pc still points at it.
                    continue;
                }
                // Idle 1 scanline at a time so video keeps advancing.
                self.sync(CYCLES_PER_SCANLINE);
                steps += 1;
                continue;
            }
            if self.bus_irq_pending() && !self.cpu.cpsr.irq_disable {
                let ret = self.cpu.pc + 4;
                let old = self.cpu.cpsr;
                let r0 = self.cpu.r[0];
                let r1 = self.cpu.r[1];
                let r2 = self.cpu.r[2];
                let r3 = self.cpu.r[3];
                let r12 = self.cpu.r[12];
                self.cpu.exception_entry(mlss_core::exec::vectors::IRQ, Mode::Irq, ret, old);
                // The real BIOS vector at 0x18 runs a handler that
                // `stmfd sp_irq!, {r0-r3, r12, lr}` before jumping to the
                // pointer the game installs at 0x03007FFC (`IntrMain`), and
                // finishes with `ldmfd sp!, {r0-r3, r12, lr};
                // subs pc, lr, #4`. Games depend on BOTH halves: MLSS's
                // IntrMain reads the saved-LR slot at [sp_irq+0x14] and
                // rewrites it to redirect an IRQ that hits the background
                // task into `suspendBackgroundTask`.
                self.cpu.r[13] = self.cpu.r[13].wrapping_sub(24);
                let sp = self.cpu.r[13] as usize & 0x7FFF;
                for (k, v) in [r0, r1, r2, r3, r12, ret].iter().enumerate() {
                    let a = sp + k * 4;
                    self.iwram[a..a + 4].copy_from_slice(&v.to_le_bytes());
                }
                let handler = u32::from_le_bytes(self.iwram[0x7FFC..0x8000].try_into().unwrap());
                if handler != 0 {
                    if self.frames == 14 {
                        self.trace_f14 = true;
                    }
                    self.irq_return = Some(ret);
                    self.cpu.r[14] = IRQ_BIOS_RESUME;
                    self.cpu.pc = handler & !1;
                    self.cpu.cpsr.thumb = handler & 1 != 0;
                }
                // handler == 0 (never installed): fall through to the vector
                // itself, like a BIOS-less machine.
            }
            if self.eeprom.commands == 2000 && !self.bad_pc_reported {
                self.bad_pc_reported = true;
                eprintln!("[WCHAIN] pc={:08X} lr={:08X} sp={:08X} frame={}", self.cpu.pc, self.cpu.r[14], self.cpu.r[13], self.frames);
                let sp = self.cpu.r[13] & !3;
                for k in 0..48u32 {
                    let a = sp.wrapping_add(k * 4);
                    if a & 0xFFFF >= 0x7FC0 { break; }
                    let v = u32::from_le_bytes(self.iwram[(a & 0x7FFF) as usize..(a & 0x7FFF) as usize + 4].try_into().unwrap());
                    if (0x0800_0000..0x0880_0000).contains(&v) {
                        eprintln!("  sp+{:3} = {:08X}", k * 4, v);
                    }
                }
            }
            if self.cpu.pc == 0x0800_00C0 {
                self.reboot_count += 1;
                if self.reboot_count == 2 && !self.bad_pc_reported2 {
                    self.bad_pc_reported2 = true;
                    eprintln!("[REBOOT] pc=080000C0 lr={:08X} sp={:08X} frame={}", self.cpu.r[14], self.cpu.r[13], self.frames);
                    let tail: Vec<String> = self.pc_trace.iter().rev().take(40).rev().map(|p| format!("{p:08X}")).collect();
                    eprintln!("trace: {}", tail.join(" "));
                }
            }
            if self.eeprom.reads == 8250 && !self.bad_pc_reported2 {
                self.bad_pc_reported = true;
                eprintln!("[W20] pc={:08X} lr={:08X} sp={:08X} frame={}", self.cpu.pc, self.cpu.r[14], self.cpu.r[13], self.frames);
                let tail: Vec<String> = self.pc_trace.iter().rev().take(60).rev().map(|p| format!("{p:08X}")).collect();
                eprintln!("trace: {}", tail.join(" "));
            }
            let pc = self.cpu.pc;
            if pc >= 0x0800_0000 || (0x0200_0000..0x0400_0000).contains(&pc) {
                if self.pc_trace.len() >= 600 { self.pc_trace.pop_front(); }
                self.pc_trace.push_back(pc);
            }
            self.debug_prev_pc = self.cpu.pc;
            if std::env::var("GT_TRACE").is_ok()
                && self.frames >= 13
                && self.cpu.cpsr.mode != Mode::User
                && self.cpu.r[13] != 0
                && self.cpu.r[13] < 0x0300_0000
                && !self.bad_pc_reported
            {
                self.bad_pc_reported = true;
                let prev = self.debug_prev_pc;
                let hw = self.read(prev & !1, Size::Half);
                eprintln!(
                    "[SPBAD] r13={:08X} from instr {:08X} = {:04X} mode={:?} frame={}",
                    self.cpu.r[13],
                    prev,
                    hw,
                    self.cpu.cpsr.mode,
                    self.frames
                );
            }
            // Split-borrow: move the CPU out, run one instruction against
            // the bus (which is `self` minus the CPU), move it back.
            if self.frames >= 13
                && self.cpu.banks[Mode::Irq.bank()].0 != 0x0300_7FA0
                && !self.bad_pc_reported
            {
                self.bad_pc_reported = true;
                eprintln!(
                    "[SPZERO] pc={:08X} mode={:?} irq_bank_sp={:08X} r13={:08X} frame={}",
                    self.cpu.pc,
                    self.cpu.cpsr.mode,
                    self.cpu.banks[Mode::Irq.bank()].0,
                    self.cpu.r[13],
                    self.frames
                );
            }
            let mut cpu = std::mem::take(&mut self.cpu);
            self.cur_pc = cpu.pc;
            let d = mlss_core::interp::fetch_decode(self, cpu.pc, cpu.cpsr.thumb);
            mlss_core::interp::step_instruction(&mut cpu, self, &d);
            // TAKE the internal-cycle charge: mul/mull accrue into
            // `pending_cycles`, and it must be consumed exactly once per
            // instruction — reading it without clearing lets it accumulate
            // forever, warping every timer and video counter.
            let internal = std::mem::take(&mut cpu.pending_cycles);
            self.cpu = cpu;
            // Charge a flat per-instruction cost. Proper wait-state timing
            // (S/N cycles, ROM 16-bit fetches) refines this later; without a
            // per-step charge the video counters never advance at all.
            self.sync(3 + internal);
            steps += 1;
        }
        if self.frame_ready {
            // Real scanline renderer (mlss-ppu): a full frame from the live
            // register block and memories. Forced blank (DISPCNT bit 7)
            // paints white inside the renderer.
            mlss_ppu::render_frame(&self.io.b, &self.pal, &self.vram, &self.oam, &mut self.fb.0);
            sink.frame(&self.fb);
        }
        self.frame_ready
    }

    fn bus_irq_pending(&self) -> bool {
        self.io.ime() != 0 && (self.io.ie() & self.io.iflags()) != 0
    }
}

impl Bus for Gba {
    fn read(&mut self, addr: u32, size: Size) -> u32 {
        memmap::read(self, addr, size)
    }

    fn write(&mut self, addr: u32, size: Size, value: u32) {
        // TEMP: log writes into the IRQ stack window during the task era.
        let a = addr & 0x0FFF_FFFF;
        if a >= 0x0300_7F00 && a < 0x0300_7FA0 && self.frames >= 13 && self.frames <= 16 {
            eprintln!(
                "[IRQSTACK] write {:08X} = {:08X} pc={:08X} frame={}",
                a, value, self.cur_pc, self.frames
            );
        }
        memmap::write(self, addr, size, value)
    }

    fn sync(&mut self, cycles: u32) {
        Gba::sync(self, cycles)
    }

    fn irq_pending(&self) -> bool {
        self.bus_irq_pending()
    }

    fn swi(&mut self, cpu: &mut Cpu, n: u32) -> bool {
        // Split-borrow: both the CPU and the BIOS state live outside `self`
        // while the run loop executes. Swap the EXECUTING cpu into place so
        // the HLE reads real registers (bios.dispatch works on self.cpu),
        // then swap everything back.
        let mut bios = std::mem::take(&mut self.bios_hle);
        std::mem::swap(&mut self.cpu, cpu);
        let result = bios.dispatch(self, n);
        std::mem::swap(&mut self.cpu, cpu);
        self.bios_hle = bios;
        match result {
            HleResult::Done => {
                // Advance past the SWI (2 bytes Thumb, 4 ARM).
                cpu.pc += if cpu.cpsr.thumb { 2 } else { 4 };
                true
            }
            HleResult::Waiting => {
                // Leave pc on the SWI; the run loop idles until IF has the
                // awaited bit, then re-executes the SWI to complete the call.
                true
            }
        }
    }
}
