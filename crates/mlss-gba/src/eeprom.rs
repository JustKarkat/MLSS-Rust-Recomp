//! The cartridge EEPROM save chip behind the 0x0D000000 DMA window.
//!
//! The game's driver (eeprom.c) bit-bangs a command over DMA3 to the chip
//! window: one bit per halfword, taken from bit 0. MLSS configures the
//! 64Kbit layout (14-bit addresses) before its first access, and its command
//! encoding is `1 1 <addr14>` for reads and `1 0 <addr14> <64 data bits>`
//! for writes. After a read the chip streams `4 junk bits + 64 data bits`;
//! after a write the window reads back ready (1).
//!
//! Storage replays bits verbatim: the driver streams write data LSB-first
//! and re-assembles reads from the same order, so a write followed by the
//! driver's compare sees exactly what it wrote without any word-endian
//! reasoning.

/// Entries: 14-bit address space, 64 data bits each.
const ENTRY_BITS: u32 = 64;
const ADDRESS_WIDTH: u32 = 14;
const ENTRIES: usize = 1 << ADDRESS_WIDTH;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// Waiting for the leading request bit.
    WaitReq,
    /// Saw the request `1`; this bit selects read (`1`) or write (`0`).
    Type,
    /// Collecting the address, MSB first.
    Address,
    /// Write in flight: collecting 64 data bits, LSB first.
    Data,
}

pub struct Eeprom {
    pub data: Vec<u64>,
    phase: Phase,
    /// Next command bit selects read when set (captured in [`Phase::Type`]).
    is_read: bool,
    /// Address being collected / written entry.
    addr: usize,
    /// Address-phase bits remaining.
    addr_bits: u32,
    /// Data-phase bits stored so far.
    stored: u32,
    /// Data-phase bits in stream order.
    bits: u64,
    /// Output bit stream (front popped first). Junk bits (0) precede read
    /// data like the real chip; an idle chip reads ready (1).
    out: std::collections::VecDeque<u8>,
    /// Completed writes (diagnostic).
    pub writes: u32,
    /// Completed reads (diagnostic).
    pub reads: u32,
    /// Commands decoded (diagnostic).
    pub commands: u32,
}

impl Default for Eeprom {
    fn default() -> Self {
        Self::new()
    }
}

impl Eeprom {
    pub fn new() -> Eeprom {
        Eeprom {
            // Erased EEPROM cells read as 1s, not 0s — drivers detect the
            // erased state by looking for all-ones.
            data: vec![u64::MAX; ENTRIES],
            phase: Phase::WaitReq,
            is_read: true,
            addr: 0,
            addr_bits: 0,
            stored: 0,
            bits: 0,
            out: std::collections::VecDeque::new(),
            writes: 0,
            reads: 0,
            commands: 0,
        }
    }

    /// A new DMA burst is about to hit the window: the chip drops any
    /// half-fed command. The driver's bursts carry a trailing uninitialized
    /// halfword, so a stale partial state must never bleed into the next
    /// command.
    pub fn begin_command(&mut self) {
        self.phase = Phase::WaitReq;
        self.out.clear();
    }

    /// A halfword written to the chip window: its bit 0 is the next command
    /// bit.
    pub fn write_bit(&mut self, bit: u8) {
        let bit = bit & 1;
        if self.commands >= 1022 && self.commands <= 1026 {
            eprintln!("[EEPROM] bit cmd#{} phase={:?} bit={}", self.commands, self.phase, bit);
        }
        match self.phase {
            Phase::WaitReq => {
                if bit == 1 {
                    self.phase = Phase::Type;
                }
            }
            Phase::Type => {
                self.is_read = bit == 1;
                self.addr = 0;
                self.addr_bits = ADDRESS_WIDTH;
                self.phase = Phase::Address;
            }
            Phase::Address => {
                self.addr = (self.addr << 1) | (bit as usize);
                self.addr_bits -= 1;
                if self.addr_bits == 0 {
                    self.addr &= ENTRIES - 1;
                    if self.is_read {
                        if self.commands < 8 || self.reads > 8192 && self.reads < 8210 {
                            eprintln!("[EEPROM] cmd#{} read addr={} w={} r={}", self.commands, self.addr, self.writes, self.reads);
                        }
                    } else if self.writes < 10 {
                        eprintln!("[EEPROM] cmd#{} WRITE addr={} w={} r={}", self.commands, self.addr, self.writes, self.reads);
                    }
                    self.commands += 1;
                    if self.is_read {
                        self.queue_read();
                        self.phase = Phase::WaitReq;
                    } else {
                        self.stored = 0;
                        self.bits = 0;
                        self.phase = Phase::Data;
                    }
                }
            }
            Phase::Data => {
                self.bits |= (bit as u64) << self.stored;
                self.stored += 1;
                if self.stored == ENTRY_BITS {
                    self.data[self.addr] = self.bits;
                    self.writes += 1;
                    eprintln!("[EEPROM] write#{} addr={} reads={}", self.writes, self.addr, self.reads);
                    self.out.clear(); // chip busy: ready comes after
                    self.phase = Phase::WaitReq;
                }
            }
        }
    }

    /// A halfword read from the chip window: bit 0 carries the next output
    /// bit; an idle chip reads ready (1).
    pub fn read_bit(&mut self) -> u8 {
        self.out.pop_front().unwrap_or(1)
    }

    fn queue_read(&mut self) {
        self.reads += 1;
        for _ in 0..4 {
            self.out.push_back(0); // junk bits
        }
        let bits = self.data[self.addr];
        // The driver streams write data LSB-first per word but assembles
        // reads MSB-first per word — the real chip streams the stored bits
        // back bit-reversed (write bit k is read as output bit 63-k), which
        // is exactly what makes its write-then-compare verify pass.
        for k in 0..ENTRY_BITS {
            self.out.push_back(((bits >> (ENTRY_BITS - 1 - k)) & 1) as u8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed a whole command bit list, MSB-of-stream first.
    fn feed(chip: &mut Eeprom, bits: &[u8]) {
        for b in bits {
            chip.write_bit(*b);
        }
    }

    fn read_req(addr: u32) -> Vec<u8> {
        let mut v = vec![1u8, 1];
        for k in (0..ADDRESS_WIDTH).rev() {
            v.push(((addr >> k) & 1) as u8);
        }
        v
    }

    /// The driver's read assembly: 4 junk bits, then 64 bits assembled
    /// MSB-first into words [3, 2, 1, 0].
    fn driver_assemble(chip: &mut Eeprom) -> [u16; 4] {
        let mut out = [0u16; 4];
        for junk in 0..4 {
            assert_eq!(chip.read_bit(), 0, "junk bit {junk}");
        }
        for i in (0..4).rev() {
            let mut value = 0u16;
            for _ in 0..16 {
                value <<= 1;
                value |= chip.read_bit() as u16;
            }
            out[i] = value;
        }
        out
    }

    #[test]
    fn write_then_read_back_round_trips() {
        let mut chip = Eeprom::new();
        // Write command: 1 0 <addr=5> <64 bits, LSB first per word>.
        let words: [u16; 4] = [0x1234, 0x5679, 0x8081, 0xA5C3];
        let mut cmd = vec![1u8, 0];
        for k in (0..ADDRESS_WIDTH).rev() {
            cmd.push(((5u32 >> k) & 1) as u8);
        }
        for w in &words {
            for k in 0..16 {
                cmd.push(((w >> k) & 1) as u8); // LSB first, like the driver
            }
        }
        feed(&mut chip, &cmd);
        assert_eq!(chip.writes, 1);

        // Read the same entry the way the driver does.
        feed(&mut chip, &read_req(5));
        let back = driver_assemble(&mut chip);
        assert_eq!(back, words);
        // Idle reads report ready.
        assert_eq!(chip.read_bit(), 1);
    }

    #[test]
    fn two_reads_read_the_stream_twice() {
        let mut chip = Eeprom::new();
        let words: [u16; 4] = [0xF00D, 0xCAFE, 0xBEEF, 0xDEAD];
        let mut cmd = vec![1u8, 0];
        for k in (0..ADDRESS_WIDTH).rev() {
            cmd.push(((3u32 >> k) & 1) as u8);
        }
        for w in &words {
            for k in 0..16 {
                cmd.push(((w >> k) & 1) as u8);
            }
        }
        feed(&mut chip, &cmd);
        for _ in 0..2 {
            feed(&mut chip, &read_req(3));
            assert_eq!(driver_assemble(&mut chip), words);
        }
    }
}
