//! One-off probe: bank 9 sprites, their tiles blobs, ranges and MLZ sizes.
use mlss_game::sprite::{SpriteBanks, SpriteInfo, RECORD_SIZES};
use mlss_rom::decompressed_size;

fn main() {
    let rom = std::fs::read("/home/joshuashearussell/Downloads/Mario & Luigi - Superstar Saga (USA)/Mario & Luigi - Superstar Saga (USA).gba").unwrap();
    let banks = SpriteBanks::new(&rom);
    let base = 0x0800_0000u32;

    // All bank-9 sprites the title screen instantiates.
    for idx in [0u16, 1, 2, 5, 10, 11] {
        let info = match banks.info(9, idx) {
            Some(i) => i,
            None => break,
        };
        let addr = banks.tiles_addr(9, info.tiles).unwrap();
        let off = addr - base;
        let dsz = decompressed_size(&rom[off as usize..off as usize + 4]).unwrap_or(0);
        println!(
            "sprite 9/#{idx}: tiles={} anim={} blob@{addr:08X} (file off {off:06X}) MLZ dec={dsz} ({} tiles)",
            info.tiles,
            info.animation,
            dsz >> 5,
        );
        dump_group(&rom, banks.animation_addr(9, info.animation).unwrap() - base, dsz);
        println!("---");
    }
}

/// Dump one animation group: records, ranges/copy-list, and whether every
/// copy-list tile lies inside the MLZ decompressed blob.
fn dump_group(rom: &[u8], anim_off: u32, blob_bytes: u32) {
    let file = anim_off as usize;
    let back = rom[file] as usize | ((rom[file + 1] as usize) << 8);
    let base = file - back;
    let count = rom[base] as usize;
    let stride = ((rom[file + 6] & 0x7F) as usize) + 1;
    println!("  anim file: base={base:06X} groups={count} stride={stride}");
    for g in 0..count {
        let gp =
            base + ((rom[base + g * 2 + 1] as usize) | ((rom[base + g * 2 + 2] as usize) << 8));
        let mut n = rom[gp] as usize;
        let mut p = gp + 1;
        if n & 0x80 != 0 {
            n &= 0x7F;
            p += n * 6;
            n = rom[p] as usize;
            p += 1;
        }
        let ty = rom[p] as usize;
        let rs = RECORD_SIZES.get(ty).copied().unwrap_or(0);
        let q = p + 1 + n * rs;
        let tc = rom[q] as usize;
        let mut max_tile = 0usize;
        let mut total = 0usize;
        let mut ranges = Vec::new();
        for j in 0..tc {
            let r = q + 1 + j * 3;
            let first = rom[r] as usize | ((rom[r + 1] as usize & 3) << 8);
            let cnt = rom[r + 2] as usize;
            max_tile = max_tile.max(first + cnt);
            total += cnt;
            ranges.push((first, cnt));
        }
        // Record tile values and their remaps; flag uncovered values.
        let mut recs = String::new();
        let mut uncovered = 0usize;
        for k in 0..n {
            let rec = &rom[p + 1 + k * rs..p + 1 + (k + 1) * rs];
            let value = mlss_game::sprite::record_tile_value(ty as u8, rec) as usize;
            let remap = ranges
                .iter()
                .scan(0usize, |off, (first, cnt)| {
                    let o = *off;
                    *off += cnt;
                    Some((first, cnt, o))
                })
                .find(|(first, cnt, _)| value >= **first && value < **first + **cnt)
                .map(|(first, _, off)| value - first + off);
            match remap {
                Some(t) => recs.push_str(&format!("{value}->{t} ")),
                None => {
                    recs.push_str(&format!("{value}->?? "));
                    uncovered += 1;
                }
            }
        }
        let rstr: String = ranges.iter().map(|(f, c)| format!("({f},{c}) ")).collect();
        // The copy list is THE SAME bytes as the ranges, read as
        // (blob_tile:u10, size_tiles:u8). Flag any blob tile past the blob.
        let blob_tiles = (blob_bytes >> 5) as usize;
        let mut oob = 0usize;
        let mut copy = String::new();
        for (first, cnt) in &ranges {
            if *first >= blob_tiles {
                oob += 1;
            }
            copy.push_str(&format!("(blob_tile={first},size={cnt}) "));
        }
        println!(
            "  group {g}: @{gp:06X} n={n} type={ty} rs={rs} ranges[{tc}]= {rstr}| max_tile={max_tile} total_tiles={total} blob_tiles={blob_tiles} uncovered={uncovered} copy_oob={oob}",
        );
        if oob > 0 {
            println!("    copylist: {copy}");
        }
        if uncovered > 0 || g == 0 {
            println!("    records: {recs}");
        }
    }
}
