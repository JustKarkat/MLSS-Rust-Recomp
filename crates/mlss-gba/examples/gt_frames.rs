//! Ground-truth harness: run the REAL ROM in the interpreter, tap START to
//! skip the intro, and snapshot frames to PNG for visual diffing against the
//! native port.
use mlss_gba::{Gba, Input};

struct Shot {
    count: u32,
}

impl mlss_gba::FrameSink for Shot {
    fn frame(&mut self, _fb: &mlss_gba::FrameBuffer) {
        self.count += 1;
    }
}

fn write_png(path: &str, frame: &[u8]) {
    let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let mut enc = png::Encoder::new(file, 240, 160);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().unwrap();
    w.write_image_data(frame).unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let rom = std::fs::read(&args[1]).unwrap();
    let dir = args.get(2).cloned().unwrap_or_else(|| "/tmp/gt".into());
    std::fs::create_dir_all(&dir).unwrap();

    let mut gba = Gba::new(rom);
    gba.boot();

    let mut sink = Shot { count: 0 };
    let total: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1500);
    let mut input = Input::default();

    for f in 0..total {
        // Tap START at intro beats to skip logos / the suitcase animation.
        input.start = matches!(f, 60 | 120 | 240);
        gba.input = input;
        let done = gba.run_frame(&mut sink, 1 << 62);
        if f % 60 == 0 || f + 1 == total {
            let dispcnt = u16::from_le_bytes([gba.io.b[0x000], gba.io.b[0x001]]);
            eprintln!(
                "f={f} done={done} pc={:08X} dispcnt={:04X} halted={} steps_frame={} fb_white={} eep_r={} eep_w={} ie={:04X} if_={:04X} ime={} dstat={:04X} vcnt={} i={} mode={:?} shadow={:04X}",
                gba.cpu.pc,
                dispcnt,
                gba.halted,
                sink.count,
                gba.fb.0[0] == 255 && gba.fb.0[1] == 255, gba.eeprom.reads, gba.eeprom.writes, gba.io.ie(), gba.io.iflags(), gba.io.ime(), gba.io.dispstat(), gba.io.vcount(), gba.cpu.cpsr.irq_disable, gba.cpu.cpsr.mode, gba.intr_check(),
            );
            let p = format!("{dir}/{f:04}.png");
            write_png(&p, &gba.fb.0);
            eprintln!("{p}");
        }
    }
}
