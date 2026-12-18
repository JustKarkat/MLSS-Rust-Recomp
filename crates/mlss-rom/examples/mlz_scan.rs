//! Scan a ROM region for self-terminating MLZ streams, stride 1, with
//! near-miss diagnostics.

use mlss_rom::mlz;

fn main() {
    let path = std::env::args().nth(1).expect("rom path");
    let rom = std::fs::read(&path).expect("read rom");
    let (lo, hi) = match (std::env::args().nth(2), std::env::args().nth(3)) {
        (Some(l), Some(h)) => (
            usize::from_str_radix(l.trim_start_matches("0x"), 16).unwrap(),
            usize::from_str_radix(h.trim_start_matches("0x"), 16).unwrap(),
        ),
        _ => (0x100, rom.len()),
    };
    let mut found = 0usize;
    let mut near_misses = 0usize;
    let t0 = std::time::Instant::now();
    for off in lo..hi.min(rom.len() - 8) {
        let tail = &rom[off..];
        let mut out = Vec::new();
        let (r, produced) = mlz::decompress_diag(tail, &mut out);
        match r {
            Ok(used) if produced >= 0x20 => {
                found += 1;
                if found <= 16 {
                    println!(
                        "0x{off:08X}  src={used:6}B  out={produced:6}B  head={:02X?}",
                        &out[..out.len().min(8)]
                    );
                }
            }
            Err(_) if produced >= 0x400 => {
                near_misses += 1;
                if near_misses <= 8 {
                    println!("NEAR-MISS 0x{off:08X} out={produced:6}B (no terminator)");
                }
            }
            _ => {}
        }
    }
    println!("{found} clean streams, {near_misses} near-misses (>=1KB out), {:?}", t0.elapsed());
}
