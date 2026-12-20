//! Differential-test driver for `interp.rs` (no ROM needed).
//!
//! Reads vectors on stdin, one per line:
//!   <T|A> <n_instr> <cpsr> <r0..r14 (15 hex words)> <instr words (hex)...>
//! executes `n_instr` instructions at PC=0x08000100 and prints one line per vector:
//!   OK <r0..r15> <cpsr> <writes>     writes = "-" or "addr/size/val;..."
//!   SWI <n>      (SWI executed)
//!   UNDEF        (interpreter reported Undefined)
//!
//! Memory model (shared with tools/conformance/interp_diff.py): reading any
//! byte that has not been written returns `pattern(addr)`, except the
//! instruction bytes placed at the PC.
//!
//! Driven by:  python3 tools/conformance/interp_diff.py

use mlss_recomp_rt::cpu::ArmCpuState;
use mlss_recomp_rt::interp::{self, Mem, Step};
use std::collections::BTreeMap;
use std::io::{self, BufRead};

const PC0: u32 = 0x0800_0100;

fn pattern(a: u32) -> u8 {
    (a.wrapping_mul(2_654_435_761) >> 13) as u8
}

struct M {
    code: BTreeMap<u32, u8>,
    overlay: BTreeMap<u32, u8>,
    writes: Vec<(u32, u32, u32)>,
}

impl M {
    fn rb(&self, a: u32) -> u8 {
        if let Some(v) = self.overlay.get(&a) { *v }
        else if let Some(v) = self.code.get(&a) { *v }
        else { pattern(a) }
    }
}

impl Mem for M {
    fn read8(&mut self, a: u32) -> u8 { self.rb(a) }
    fn read16(&mut self, a: u32) -> u16 { self.rb(a) as u16 | (self.rb(a.wrapping_add(1)) as u16) << 8 }
    fn read32(&mut self, a: u32) -> u32 { self.read16(a) as u32 | (self.read16(a.wrapping_add(2)) as u32) << 16 }
    fn write8(&mut self, a: u32, v: u8) { self.overlay.insert(a, v); self.writes.push((a, 1, v as u32)); }
    fn write16(&mut self, a: u32, v: u16) {
        self.overlay.insert(a, v as u8);
        self.overlay.insert(a.wrapping_add(1), (v >> 8) as u8);
        self.writes.push((a, 2, v as u32));
    }
    fn write32(&mut self, a: u32, v: u32) {
        for i in 0..4 { self.overlay.insert(a.wrapping_add(i), (v >> (8 * i)) as u8); }
        self.writes.push((a, 4, v));
    }
}

fn hex(s: &str) -> u32 { u32::from_str_radix(s.trim_start_matches("0x"), 16).expect("bad hex") }

fn main() {
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 19 { continue; }
        let thumb = f[0] == "T";
        let n: usize = f[1].parse().unwrap();
        let mut cpu = ArmCpuState::new();
        cpu.cpsr = hex(f[2]);
        for i in 0..15 { cpu.R[i] = hex(f[3 + i]); }
        cpu.R[15] = PC0;
        let mut m = M { code: BTreeMap::new(), overlay: BTreeMap::new(), writes: vec![] };
        let mut a = PC0;
        for w in &f[18..] {
            let v = hex(w);
            if thumb { m.code.insert(a, v as u8); m.code.insert(a + 1, (v >> 8) as u8); a += 2; }
            else { for i in 0..4 { m.code.insert(a + i, (v >> (8 * i)) as u8); } a += 4; }
        }
        let mut out = None;
        for _ in 0..n {
            match interp::step(&mut cpu, &mut m) {
                Step::Next => {}
                Step::Swi(k) => { out = Some(format!("SWI {}", k)); break; }
                Step::Undefined(_) => { out = Some("UNDEF".to_string()); break; }
            }
        }
        let out = out.unwrap_or_else(|| {
            let regs: Vec<String> = cpu.R.iter().map(|r| format!("{:08x}", r)).collect();
            let w = if m.writes.is_empty() { "-".to_string() }
                else { m.writes.iter().map(|(a, s, v)| format!("{:08x}/{}/{:x}", a, s, v)).collect::<Vec<_>>().join(";") };
            format!("OK {} {:08x} {}", regs.join(" "), cpu.cpsr, w)
        });
        println!("{}", out);
    }
}
