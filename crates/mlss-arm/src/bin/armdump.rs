//! Disassemble a range of a raw binary (default: a GBA ROM).
//!
//!     armdump <file> <offset> <len> <arm|thumb> [--base 0x08000000]
use std::env;
use std::process::ExitCode;

fn parse_num(s: &str) -> u64 {
    let s = s.trim();
    let (radix, body) = if let Some(r) = s.strip_prefix("0x") {
        (16, r)
    } else if let Some(r) = s.strip_prefix("0b") {
        (2, r)
    } else {
        (10, s)
    };
    u64::from_str_radix(body, radix).expect("number")
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 4 {
        eprintln!("usage: armdump <file> <offset> <len> <arm|thumb> [--base 0x08000000]");
        return ExitCode::from(2);
    }
    let data = std::fs::read(&args[0]).expect("read file");
    let off = parse_num(&args[1]) as usize;
    let len = parse_num(&args[2]) as usize;
    let thumb = match args[3].as_str() {
        "thumb" => true,
        "arm" => false,
        other => {
            eprintln!("kind must be arm|thumb, got {other}");
            return ExitCode::from(2);
        }
    };
    let mut base = 0x0800_0000u64;
    if let Some(p) = args.iter().position(|a| a == "--base") {
        base = parse_num(&args[p + 1]);
    }
    let kind = if thumb { mlss_arm::Kind::Thumb } else { mlss_arm::Kind::Arm };
    let mut pc = off;
    let mut last_bl_prefix: Option<mlss_arm::Instr> = None;
    while pc + kind.len() as usize <= off + len && pc + 4 <= data.len() {
        let addr = (base + pc as u64) as u32;
        if thumb {
            let hw = u16::from_le_bytes([data[pc], data[pc + 1]]);
            let next = data.get(pc + 2..pc + 4).map(|b| u16::from_le_bytes([b[0], b[1]]));
            let ins = mlss_arm::decode_thumb(addr, hw, next);
            if let Some(p) = last_bl_prefix.take() {
                if mlss_arm::Instr::is_thumb_bl_suffix(hw) {
                    // Merged pair: print once, at the prefix.
                    println!(
                        "{:08X}  {:08X}  {}",
                        p.addr,
                        (p.raw as u32) << 16 | hw as u32,
                        mlss_arm::disasm(&p)
                    );
                    pc += 2;
                    continue;
                }
                println!("{:08X}  {:04X}  {}", p.addr, p.raw, mlss_arm::disasm(&p));
            }
            if matches!(ins.op, mlss_arm::Op::BlPrefix { .. }) {
                last_bl_prefix = Some(ins);
            } else {
                println!("{:08X}  {:04X}      {}", addr, hw, mlss_arm::disasm(&ins));
            }
            pc += 2;
        } else {
            let raw = u32::from_le_bytes([data[pc], data[pc + 1], data[pc + 2], data[pc + 3]]);
            let ins = mlss_arm::decode_arm(addr, raw);
            println!("{:08X}  {:08X}  {}", addr, raw, mlss_arm::disasm(&ins));
            pc += 4;
        }
    }
    ExitCode::SUCCESS
}
