//! GBA APU: four PSG channels (square ×2, wave, noise) plus Direct Sound FIFOs,
//! mixed to stereo output. Runs at the GBA CPU clock (16.78 MHz) and produces
//! stereo f32 samples at 32768 Hz for consumption by cpal.

#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};

// Master clock: 16.78 MHz.
pub const CLOCK_HZ: u32 = 16_777_216;

// Native APU output sample rate (GBA hardware rate).
pub const SAMPLE_RATE: u32 = 32768;

// Number of CPU cycles per output sample.
pub const CYCLES_PER_SAMPLE: u32 = CLOCK_HZ / SAMPLE_RATE; // ~512 cycles/sample

// Sound register offsets within the I/O block (0x04000000 base).
pub const REG_SOUND1CNT_L: usize = 0x60;
pub const REG_SOUND1CNT_H: usize = 0x62;
pub const REG_SOUND1CNT_X: usize = 0x64;
pub const REG_SOUND2CNT_L: usize = 0x68;
pub const REG_SOUND2CNT_H: usize = 0x6C;
pub const REG_SOUND3CNT_L: usize = 0x70;
pub const REG_SOUND3CNT_H: usize = 0x72;
pub const REG_SOUND3CNT_X: usize = 0x74;
pub const REG_WAVE_RAM: usize = 0x78; // 32 bytes (64 4-bit samples, 2 per byte)
pub const REG_WAVE_RAM_WRAP: usize = REG_WAVE_RAM + 31;
pub const REG_SOUND4CNT_L: usize = 0x78;
pub const REG_SOUND4CNT_H: usize = 0x7C;
pub const REG_SOUND4CNT_X: usize = 0x80;
pub const REG_SOUNDCNT_L: usize = 0x84;
pub const REG_SOUNDCNT_H: usize = 0x86;
pub const REG_SOUNDCNT_X: usize = 0x88;
pub const REG_SOUNDBIAS: usize = 0x8C;
pub const REG_FIFO_A: usize = 0xA0;
pub const REG_FIFO_B: usize = 0xA4;

// ---------------------------------------------------------------------------
// Duty cycle patterns for square channels (4 steps × 8 duty positions).
// Each entry is a 16-bit mask where bit i = 1 means output high at step i.
// ---------------------------------------------------------------------------
const DUTY_PATTERNS: [[u16; 8]; 4] = [
    [0x00FF, 0x00FF, 0x00FF, 0x00FF, 0xFF00, 0xFF00, 0xFF00, 0xFF00], // 12.5%
    [0x0FFF, 0x0FFF, 0x0FFF, 0x0FFF, 0xF000, 0xF000, 0xF000, 0xF000], // 25%
    [0x3FFF, 0x3FFF, 0x3FFF, 0x3FFF, 0xC000, 0xC000, 0xC000, 0xC000], // 50%
    [0x3FFF, 0x3FFF, 0x3FFF, 0x3FFF, 0xFC00, 0xFC00, 0xFC00, 0xFC00], // 75%
];

// ---------------------------------------------------------------------------
// Square wave channel (channels 1 and 2).
// ---------------------------------------------------------------------------

struct SquareChannel {
    /// DAC power (channel enabled).
    dac_enabled: bool,
    /// Duty ratio (0=12.5%, 1=25%, 2=50%, 3=75%).
    duty: u8,
    /// Current duty step (0-7).
    duty_step: u8,
    /// Length counter (0-63).
    length: u16,
    /// Stop when length expires.
    length_enable: bool,
    /// Frequency register (11 bits).
    freq: u16,
    /// Frequency timer (cycles remaining).
    freq_timer: u32,
    /// Frequency timer reload value.
    freq_period: u32,
    /// Envelope volume (0-15).
    env_vol: u8,
    /// Envelope direction (true = increase).
    env_dir: bool,
    /// Envelope step period.
    env_period: u8,
    /// Envelope timer (cycles remaining).
    env_timer: u8,
    /// Sweep enabled.
    sweep_enabled: bool,
    /// Sweep period.
    sweep_period: u8,
    /// Sweep timer (cycles remaining).
    sweep_timer: u8,
    /// Sweep shift count.
    sweep_shift: u8,
    /// Sweep direction (true = decrease).
    sweep_dir: bool,
    /// Initial/restart flag (latch).
    initial: bool,
}

impl SquareChannel {
    fn new() -> Self {
        SquareChannel {
            dac_enabled: false,
            duty: 0,
            duty_step: 0,
            length: 0,
            length_enable: false,
            freq: 0,
            freq_timer: 0,
            freq_period: 0,
            env_vol: 0,
            env_dir: false,
            env_period: 0,
            env_timer: 0,
            sweep_enabled: false,
            sweep_period: 0,
            sweep_timer: 0,
            sweep_shift: 0,
            sweep_dir: false,
            initial: false,
        }
    }

    /// Compute the frequency period from the 11-bit freq register.
    fn set_freq(&mut self, f: u16) {
        self.freq = f & 0x7FF;
        self.freq_period = (2048u32 - self.freq as u32) * 4;
        if self.freq_period == 0 {
            self.freq_period = 1;
        }
    }

    /// Get the current waveform output (-1.0 to +1.0) before volume/envelope.
    fn output(&self) -> f32 {
        if !self.dac_enabled {
            return 0.0;
        }
        let mask = DUTY_PATTERNS[self.duty as usize][self.duty_step as usize];
        let high = (mask >> self.duty_step) & 1 != 0;
        if high { 1.0 } else { -1.0 }
    }

    /// Advance one CPU cycle. Returns true if the waveform stepped.
    fn tick(&mut self) -> bool {
        if !self.dac_enabled {
            return false;
        }
        if self.freq_timer > 0 {
            self.freq_timer -= 1;
            return false;
        }
        self.freq_timer = self.freq_period;
        self.duty_step = (self.duty_step + 1) & 7;
        true
    }

    /// Advance the length counter. Returns true if expired.
    fn tick_length(&mut self) -> bool {
        if !self.length_enable || self.length == 0 {
            return false;
        }
        self.length -= 1;
        self.length == 0
    }

    /// Advance the envelope.
    fn tick_envelope(&mut self) {
        if self.env_period == 0 {
            return;
        }
        self.env_timer = self.env_timer.saturating_sub(1);
        if self.env_timer == 0 {
            self.env_timer = self.env_period;
            if self.env_dir {
                if self.env_vol < 15 {
                    self.env_vol += 1;
                }
            } else {
                if self.env_vol > 0 {
                    self.env_vol -= 1;
                }
            }
        }
    }

    /// Advance the sweep. Returns true if channel should be disabled.
    fn tick_sweep(&mut self) -> bool {
        if !self.sweep_enabled || self.sweep_shift == 0 {
            return false;
        }
        self.sweep_timer = self.sweep_timer.saturating_sub(1);
        if self.sweep_timer == 0 {
            self.sweep_timer = self.sweep_period;
            let shifted = self.freq >> self.sweep_shift;
            let new_freq = if self.sweep_dir {
                self.freq.wrapping_sub(shifted)
            } else {
                self.freq.wrapping_add(shifted)
            };
            if new_freq > 0x7FF {
                return true; // disable channel
            }
            self.freq = new_freq as u16;
            self.set_freq(self.freq);
        }
        false
    }

    /// Trigger (restart) the channel.
    fn trigger(&mut self) {
        self.dac_enabled = true;
        self.freq_timer = self.freq_period;
        self.duty_step = 0;
        if self.length == 0 {
            self.length = 64;
        }
        self.env_timer = if self.env_period == 0 { 0 } else { self.env_period };
        self.sweep_timer = if self.sweep_period == 0 { 0 } else { self.sweep_period };
        self.initial = false;
    }

    /// Mix output scaled by envelope volume (0-15 → 0.0-1.0).
    fn mixed_output(&self) -> f32 {
        if !self.dac_enabled || self.length == 0 {
            return 0.0;
        }
        self.output() * (self.env_vol as f32 / 15.0)
    }
}

// ---------------------------------------------------------------------------
// Wave channel (channel 3).
// ---------------------------------------------------------------------------

struct WaveChannel {
    /// DAC power (channel enabled).
    dac_enabled: bool,
    /// Output level shift (0-3, right shift amount).
    output_level: u8,
    /// Length counter (0-255).
    length: u16,
    /// Stop when length expires.
    length_enable: bool,
    /// Frequency register (11 bits).
    freq: u16,
    /// Frequency timer.
    freq_timer: u32,
    /// Frequency timer reload value.
    freq_period: u32,
    /// Wave RAM: 32 samples, each 4-bit, stored as bytes (2 samples per byte).
    wave_ram: [u8; 32],
    /// Current sample index (0-31).
    sample_index: u8,
}

impl WaveChannel {
    fn new() -> Self {
        WaveChannel {
            dac_enabled: false,
            output_level: 0,
            length: 0,
            length_enable: false,
            freq: 0,
            freq_timer: 0,
            freq_period: 0,
            wave_ram: [0; 32],
            sample_index: 0,
        }
    }

    fn set_freq(&mut self, f: u16) {
        self.freq = f & 0x7FF;
        self.freq_period = (2048u32 - self.freq as u32) * 8;
        if self.freq_period == 0 {
            self.freq_period = 1;
        }
    }

    fn tick(&mut self) -> bool {
        if !self.dac_enabled {
            return false;
        }
        if self.freq_timer > 0 {
            self.freq_timer -= 1;
            return false;
        }
        self.freq_timer = self.freq_period;
        self.sample_index = (self.sample_index + 1) & 31;
        true
    }

    fn tick_length(&mut self) -> bool {
        if !self.length_enable || self.length == 0 {
            return false;
        }
        self.length -= 1;
        self.length == 0
    }

    fn trigger(&mut self) {
        self.dac_enabled = true;
        self.freq_timer = self.freq_period;
        self.sample_index = 0;
        if self.length == 0 {
            self.length = 256;
        }
    }

    /// Get the current wave sample as a signed value (-1.0 to +1.0).
    fn sample(&self) -> i8 {
        let byte = self.wave_ram[self.sample_index as usize];
        let nibble = if self.sample_index & 1 == 0 {
            byte & 0x0F
        } else {
            byte >> 4
        };
        // 4-bit signed: map 0..16 to -8..+7
        (nibble as i8).wrapping_sub(8)
    }

    fn mixed_output(&self) -> f32 {
        if !self.dac_enabled || self.length == 0 {
            return 0.0;
        }
        let s = self.sample() as f32;
        // Apply output level shift (0-3 bits right).
        let shifted = s / (1 << self.output_level) as f32;
        shifted / 8.0 // normalize to -1..+1
    }
}

// ---------------------------------------------------------------------------
// Noise channel (channel 4).
// ---------------------------------------------------------------------------

struct NoiseChannel {
    /// DAC power (channel enabled).
    dac_enabled: bool,
    /// Length counter (0-63).
    length: u16,
    /// Stop when length expires.
    length_enable: bool,
    /// Polynomial counter mode (false = 15-bit, true = 7-bit).
    poly_mode: bool,
    /// Divisor code (0-3).
    divisor: u8,
    /// Shift clock (0-3 for ratio, 4-14 for divisor).
    shift_clock: u8,
    /// Frequency timer.
    freq_timer: u32,
    /// Frequency timer reload value.
    freq_period: u32,
    /// LFSR state (15-bit).
    lfsr: u16,
    /// Envelope volume (0-15).
    env_vol: u8,
    /// Envelope direction (true = increase).
    env_dir: bool,
    /// Envelope step period.
    env_period: u8,
    /// Envelope timer.
    env_timer: u8,
}

impl NoiseChannel {
    fn new() -> Self {
        NoiseChannel {
            dac_enabled: false,
            length: 0,
            length_enable: false,
            poly_mode: false,
            divisor: 0,
            shift_clock: 0,
            freq_timer: 0,
            freq_period: 0,
            lfsr: 1,
            env_vol: 0,
            env_dir: false,
            env_period: 0,
            env_timer: 0,
        }
    }

    fn set_divisor(&mut self, d: u8, s: u8) {
        self.divisor = d & 3;
        self.shift_clock = s;
        // Compute period: base = 4 * (2^divisor) * shift_clock_multiplier
        let base: u32 = match self.shift_clock {
            0..=3 => 1 << (self.shift_clock + 4), // ratio: n/16
            _ => 0,
        };
        let mult: u32 = 1 << self.divisor;
        self.freq_period = base * mult;
        if self.freq_period == 0 {
            self.freq_period = 1;
        }
    }

    fn tick(&mut self) -> bool {
        if !self.dac_enabled {
            return false;
        }
        if self.freq_timer > 0 {
            self.freq_timer -= 1;
            return false;
        }
        self.freq_timer = self.freq_period;
        // LFSR step: bit0 = lfsr bit0 ^ lfsr bit1 (for 15-bit) or bit0 ^ bit6 (for 7-bit)
        let tap = if self.poly_mode { 6 } else { 1 };
        let bit = ((self.lfsr >> 0) & 1) ^ ((self.lfsr >> tap) & 1);
        self.lfsr = (self.lfsr >> 1) | (bit << 14);
        true
    }

    fn tick_length(&mut self) -> bool {
        if !self.length_enable || self.length == 0 {
            return false;
        }
        self.length -= 1;
        self.length == 0
    }

    fn tick_envelope(&mut self) {
        if self.env_period == 0 {
            return;
        }
        self.env_timer = self.env_timer.saturating_sub(1);
        if self.env_timer == 0 {
            self.env_timer = self.env_period;
            if self.env_dir {
                if self.env_vol < 15 {
                    self.env_vol += 1;
                }
            } else {
                if self.env_vol > 0 {
                    self.env_vol -= 1;
                }
            }
        }
    }

    fn trigger(&mut self) {
        self.dac_enabled = true;
        self.freq_timer = self.freq_period;
        self.lfsr = 1; // reset LFSR
        if self.length == 0 {
            self.length = 64;
        }
        self.env_timer = if self.env_period == 0 { 0 } else { self.env_period };
    }

    fn mixed_output(&self) -> f32 {
        if !self.dac_enabled || self.length == 0 {
            return 0.0;
        }
        let bit0 = (self.lfsr & 1) as f32;
        self.output() * bit0 * (self.env_vol as f32 / 15.0)
    }

    fn output(&self) -> f32 {
        // LSB of LFSR: 1 = high, 0 = low
        if (self.lfsr & 1) != 0 { 1.0 } else { -1.0 }
    }
}

// ---------------------------------------------------------------------------
// Direct Sound FIFO (channels A and B).
// ---------------------------------------------------------------------------

struct DirectSoundFifo {
    /// FIFO data buffer (32 bytes).
    buf: [u8; 32],
    /// Write index.
    write_idx: usize,
    /// Read index.
    read_idx: usize,
    /// Count of bytes in FIFO.
    count: usize,
    /// DMA request when empty (1 = request DMA).
    dma_request: bool,
    /// Timer index (0 or 1) for FIFO timing.
    timer: u8,
    /// Output level shift.
    output_level: u8,
}

impl DirectSoundFifo {
    fn new() -> Self {
        DirectSoundFifo {
            buf: [0; 32],
            write_idx: 0,
            read_idx: 0,
            count: 0,
            dma_request: true,
            timer: 0,
            output_level: 0,
        }
    }

    fn write_byte(&mut self, v: u8) {
        self.buf[self.write_idx] = v;
        self.write_idx = (self.write_idx + 1) & 31;
        if self.count < 32 {
            self.count += 1;
        }
    }

    fn read_byte(&mut self) -> Option<u8> {
        if self.count == 0 {
            self.dma_request = true;
            return None;
        }
        let v = self.buf[self.read_idx];
        self.read_idx = (self.read_idx + 1) & 31;
        self.count -= 1;
        Some(v)
    }

    fn mixed_output(&self) -> f32 {
        if self.count == 0 {
            return 0.0;
        }
        // Peek at next byte without consuming.
        let v = self.buf[self.read_idx] as i8;
        v as f32 / 127.0
    }
}

// ---------------------------------------------------------------------------
// Stereo sample.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
pub struct StereoSample {
    pub left: f32,
    pub right: f32,
}

// ---------------------------------------------------------------------------
// Main APU.
// ---------------------------------------------------------------------------

pub struct Apu {
    /// Raw I/O register block for sound (0x04000060..0x040000A8).
    regs: [u8; 0x48],
    /// Channel 1 (square with sweep).
    ch1: SquareChannel,
    /// Channel 2 (square).
    ch2: SquareChannel,
    /// Channel 3 (wave).
    ch3: WaveChannel,
    /// Channel 4 (noise).
    ch4: NoiseChannel,
    /// Direct Sound FIFO A.
    fifo_a: DirectSoundFifo,
    /// Direct Sound FIFO B.
    fifo_b: DirectSoundFifo,
    /// Master enable (SOUNDCNT_X bit 7).
    master_enabled: bool,
    /// Master volume (SOUNDCNT_H bits 1-0).
    master_volume: u8,
    /// Cycle counter since last output sample.
    cycle_acc: u32,
    /// Output sample buffer (push from emulator thread).
    output: Arc<Mutex<Vec<StereoSample>>>,
}

impl Apu {
    pub fn new() -> Self {
        Apu {
            regs: [0; 0x48],
            ch1: SquareChannel::new(),
            ch2: SquareChannel::new(),
            ch3: WaveChannel::new(),
            ch4: NoiseChannel::new(),
            fifo_a: DirectSoundFifo::new(),
            fifo_b: DirectSoundFifo::new(),
            master_enabled: false,
            master_volume: 0,
            cycle_acc: 0,
            output: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Output buffer handle (clonable, shared with audio output thread).
    pub fn output_handle(&self) -> Arc<Mutex<Vec<StereoSample>>> {
        Arc::clone(&self.output)
    }

    // --- register access ---------------------------------------------------

    /// Read a 16-bit sound register at the given I/O offset.
    pub fn read16(&mut self, off: usize) -> u16 {
        let idx = off - REG_SOUND1CNT_L;
        if idx + 1 >= self.regs.len() {
            return 0;
        }
        u16::from_le_bytes([self.regs[idx], self.regs[idx + 1]])
    }

    /// Write a 16-bit sound register at the given I/O offset.
    pub fn write16(&mut self, off: usize, v: u16) {
        let idx = off - REG_SOUND1CNT_L;
        if idx + 1 >= self.regs.len() {
            return;
        }
        self.regs[idx] = v as u8;
        self.regs[idx + 1] = (v >> 8) as u8;
        self.apply_register_write(off, v);
    }

    fn apply_register_write(&mut self, off: usize, v: u16) {
        match off {
            REG_SOUND1CNT_L => {
                // Sweep register
                self.ch1.sweep_enabled = v & 0x8000 != 0;
                self.ch1.sweep_shift = ((v >> 12) & 7) as u8;
                self.ch1.sweep_dir = v & 0x0800 != 0;
                self.ch1.sweep_period = ((v >> 8) & 7) as u8;
                self.ch1.sweep_timer = if self.ch1.sweep_period == 0 { 0 } else { self.ch1.sweep_period };
                // sweep_negate derived from sweep_dir (stored for APU logic)
            }
            REG_SOUND1CNT_H => {
                self.ch1.duty = ((v >> 14) & 3) as u8;
                self.ch1.length_enable = v & 0x0800 != 0;
                self.ch1.env_period = ((v >> 8) & 7) as u8;
                self.ch1.env_dir = v & 0x0080 != 0;
                self.ch1.env_vol = (v & 0x007F) as u8;
            }
            REG_SOUND1CNT_X => {
                if v & 0x8000 != 0 {
                    // Initial/restart
                    self.ch1.trigger();
                }
                self.ch1.length_enable = v & 0x4000 != 0;
                self.ch1.set_freq(v & 0x07FF);
            }
            REG_SOUND2CNT_L => {
                self.ch2.duty = ((v >> 14) & 3) as u8;
                self.ch2.length_enable = v & 0x0800 != 0;
                self.ch2.env_period = ((v >> 8) & 7) as u8;
                self.ch2.env_dir = v & 0x0080 != 0;
                self.ch2.env_vol = (v & 0x007F) as u8;
            }
            REG_SOUND2CNT_H => {
                if v & 0x8000 != 0 {
                    self.ch2.trigger();
                }
                self.ch2.length_enable = v & 0x4000 != 0;
                self.ch2.set_freq(v & 0x07FF);
            }
            REG_SOUND3CNT_L => {
                // Bit 7: DAC power (channel on/off)
                self.ch3.dac_enabled = v & 0x80 != 0;
                self.ch3.output_level = ((v >> 5) & 3) as u8;
            }
            REG_SOUND3CNT_H => {
                self.ch3.length_enable = v & 0x4000 != 0;
                if v & 0x8000 != 0 {
                    self.ch3.trigger();
                }
            }
            REG_SOUND3CNT_X => {
                if v & 0x8000 != 0 {
                    self.ch3.trigger();
                }
                self.ch3.length_enable = v & 0x4000 != 0;
                self.ch3.set_freq(v & 0x07FF);
            }
            _ if off >= REG_WAVE_RAM && off <= REG_WAVE_RAM + 31 => {
                // Wave RAM: bytes 0x78-0x77 hold 32 bytes (64 nibbles).
                let woff = off - REG_WAVE_RAM;
                if woff < 32 {
                    self.ch3.wave_ram[woff] = v as u8;
                }
            }
            REG_SOUND4CNT_L => {
                self.ch4.length_enable = v & 0x0800 != 0;
                self.ch4.env_period = ((v >> 8) & 7) as u8;
                self.ch4.env_dir = v & 0x0080 != 0;
                self.ch4.env_vol = (v & 0x007F) as u8;
            }
            REG_SOUND4CNT_H => {
                if v & 0x8000 != 0 {
                    self.ch4.trigger();
                }
                self.ch4.length_enable = v & 0x4000 != 0;
                self.ch4.poly_mode = v & 0x0040 != 0;
                self.ch4.set_divisor(((v >> 4) & 3) as u8, (v & 0x000F) as u8);
            }
            REG_SOUND4CNT_X => {
                if v & 0x8000 != 0 {
                    self.ch4.trigger();
                }
                self.ch4.length_enable = v & 0x4000 != 0;
            }
            REG_SOUNDCNT_L => {
                // Master output control (left/right mixing, output ratio).
                // Store raw; applied at mix time.
            }
            REG_SOUNDCNT_H => {
                // Mixer control.
                self.master_volume = (v & 3) as u8;
            }
            REG_SOUNDCNT_X => {
                self.master_enabled = v & 0x8000 != 0;
            }
            REG_SOUNDBIAS => {
                // Direct sound bias - stored but not modeled.
            }
            REG_FIFO_A => {
                self.fifo_a.write_byte(v as u8);
            }
            REG_FIFO_B => {
                self.fifo_b.write_byte(v as u8);
            }
            _ => {}
        }
    }

    // --- stepping ----------------------------------------------------------

    /// Advance the APU by `cycles` CPU cycles. Generates output samples
    /// whenever enough cycles have accumulated for one output sample.
    pub fn step(&mut self, cycles: u32) {
        if !self.master_enabled {
            // Even when disabled, accumulate cycles so timing stays aligned.
            self.cycle_acc += cycles;
            while self.cycle_acc >= CYCLES_PER_SAMPLE {
                self.cycle_acc -= CYCLES_PER_SAMPLE;
                self.push_sample(0.0, 0.0);
            }
            return;
        }

        let mut cycles_left = cycles;
        while cycles_left > 0 {
            let step = cycles_left.min(CYCLES_PER_SAMPLE - self.cycle_acc);
            self.cycle_acc += step;
            cycles_left -= step;

            if self.cycle_acc >= CYCLES_PER_SAMPLE {
                self.cycle_acc -= CYCLES_PER_SAMPLE;
                self.tick_channels();
                let s = self.mix();
                self.push_sample(s.left, s.right);
            }
        }
    }

    fn tick_channels(&mut self) {
        // Advance each channel by one output-sample period.
        // In a more accurate model we'd track sub-sample timing, but this
        // keeps things simple: each channel ticks once per output sample.

        // Channel 1
        self.ch1.tick();
        self.ch1.tick_envelope();
        self.ch1.tick_sweep();
        if self.ch1.tick_length() {
            self.ch1.dac_enabled = false;
        }

        // Channel 2
        self.ch2.tick();
        self.ch2.tick_envelope();
        if self.ch2.tick_length() {
            self.ch2.dac_enabled = false;
        }

        // Channel 3
        self.ch3.tick();
        if self.ch3.tick_length() {
            self.ch3.dac_enabled = false;
        }

        // Channel 4
        self.ch4.tick();
        self.ch4.tick_envelope();
        if self.ch4.tick_length() {
            self.ch4.dac_enabled = false;
        }

        // Direct sound FIFOs are fed by DMA; they don't tick here.
    }

    fn mix(&self) -> StereoSample {
        if !self.master_enabled {
            return StereoSample { left: 0.0, right: 0.0 };
        }

        let ch1 = self.ch1.mixed_output();
        let ch2 = self.ch2.mixed_output();
        let ch3 = self.ch3.mixed_output();
        let ch4 = self.ch4.mixed_output();
        let dsa = self.fifo_a.mixed_output();
        let dsb = self.fifo_b.mixed_output();

        // Sum PSG channels.
        let psg = ch1 + ch2 + ch3 + ch4;
        // Sum direct sound.
        let direct = dsa + dsb;

        // Master volume: 0=25%, 1=50%, 2=100%, 3=50% (muted?)
        let vol = match self.master_volume {
            0 => 0.25,
            1 => 0.50,
            2 => 1.00,
            _ => 0.50,
        };

        // SOUNDCNT_L controls left/right output mixing. For now, mix
        // everything to both channels equally.
        let left = (psg + direct) * vol;
        let right = left;

        StereoSample { left, right }
    }

    fn push_sample(&mut self, left: f32, right: f32) {
        let mut buf = self.output.lock().unwrap();
        buf.push(StereoSample { left, right });
        // Keep buffer bounded to avoid unbounded memory growth.
        if buf.len() > 8192 {
            let len = buf.len();
            buf.drain(0..len - 4096);
        }
    }

    // --- Draining samples for the audio thread -----------------------------

    /// Drain up to `n` samples from the output buffer. Returns the count
    /// actually drained. Silence (zeros) fills any shortfall in `out`.
    pub fn drain(&self, out: &mut [StereoSample]) -> usize {
        let mut buf = self.output.lock().unwrap();
        let n = out.len().min(buf.len());
        for i in 0..n {
            out[i] = buf.remove(0);
        }
        for i in n..out.len() {
            out[i] = StereoSample::default();
        }
        n
    }
}

impl Default for Apu {
    fn default() -> Self {
        Self::new()
    }
}
