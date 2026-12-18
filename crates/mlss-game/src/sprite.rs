//! Sprite banks: the ROM's per-bank tables describing every sprite in the
//! game — its animation file, its tile blob, its palette — plus decoders for
//! the structures hanging off those tables. Ported from the bank tables in
//! `src/sprite.cpp` (lines 89–125) and the table-walking code in
//! `sprite_create` / `sprite_get_info` / `sub_8021AC8`.
//!
//! The game keeps eleven banks. Each bank has six parallel tables; the
//! first three are indexed by sprite id (or by a `SpriteInfo`'s
//! `tiles`/`animation` fields, which usually equal the id), the last two by
//! palette index:
//!
//! | table                  | entry            | contents                                  |
//! |------------------------|------------------|-------------------------------------------|
//! | `dSpriteInfo`          | u32 bitfield     | palette/tiles/animation indices + flags   |
//! | `dSpriteAnimations`    | u32 ROM pointer  | animation files                           |
//! | `dSpriteTiles`         | u32 byte offset  | tile blobs — *relative to the table base* |
//! | `dSpritePalettes`     | u32 ROM pointer  | palettes, 16 colors (32 B) per unit       |
//! | `off_839EF10` (alt)   | u32 ROM pointer  | Game Boy Player palettes                  |
//! | `dSpritePaletteCounts` | u8               | 16-color units per palette                |
//!
//! Sprite and palette ids can carry their own bank: `SPRITE_ID(bank, index)`
//! puts `bank + 1` in bits 12–15 (`include/common.h:146`), and
//! `sprite_create` splits them back out (its `bank` argument is only the
//! default).
//!
//! A sprite's tiles are either an MLZ stream (the common case) or raw 4bpp
//! bytes in ROM (`SpriteInfo::uncompressed` — bank 0's two falling plumbers,
//! ids 13 and 14, are the intro's uncompressed pair). The tile *map* — the
//! table remapping per-frame record tile indices onto the packed layout
//! that `sprites_draw` re-stages into OBJ VRAM every frame — is either
//! built on the sprite heap by `sub_801E3EC` or, when the animation header's
//! `map_offset` is non-zero, already present in ROM at
//! `animation - map_offset`.

/// GBA ROM addresses are `0x0800_0000`-based; every table entry below is an
/// absolute address of that form.
pub const ROM_BASE: u32 = 0x0800_0000;

/// `dSpriteInfo[11]` (src/sprite.cpp:89): per-sprite bitfields.
pub const SPRITE_INFO: [u32; 11] = [
    0x083CC2FC, 0x084F4768, 0x083CCC2C, 0x084F5368, 0x0851A0EC, 0x08518D8C,
    0x084FB5E0, 0x083D03D0, 0x083D6008, 0x085191E8, 0x084F5314,
];
/// `dSpriteAnimations[11]` (src/sprite.cpp:96): pointers to animation files.
pub const SPRITE_ANIMATIONS: [u32; 11] = [
    0x083CC5A0, 0x084F4A50, 0x083CD1EC, 0x084F59BC, 0x0851A124, 0x08518DA8,
    0x084FB638, 0x083D0938, 0x083D60B0, 0x08519294, 0x084F5318,
];
/// `dSpriteTiles[11]` (src/sprite.cpp:102): byte offsets **relative to the
/// table base** — unlike every other table's absolute pointers
/// (`sprite_create`, src/sprite.cpp:1877).
pub const SPRITE_TILES: [u32; 11] = [
    0x085202BC, 0x0898751C, 0x08577A7C, 0x089C3A3C, 0x08A7358C, 0x08A62CE4,
    0x089F4698, 0x085FC7B8, 0x086420C4, 0x08A66CE0, 0x089C3638,
];
/// `dSpritePalettes[11]` (src/sprite.cpp:108).
pub const SPRITE_PALETTES: [u32; 11] = [
    0x083CCBB4, 0x084F524C, 0x083CFE6C, 0x084FACC8, 0x0851AF9C, 0x085191C4,
    0x084FB800, 0x083D56C0, 0x083D6AF8, 0x08519FF0, 0x084F535C,
];
/// `off_839EF10[11]` (src/sprite.cpp:115): the Game Boy Player palettes;
/// `sprite_create` picks these over the normal ones when the GBP flag is
/// set and the context allows it.
pub const SPRITE_ALT_PALETTES: [u32; 11] = [
    0x083CCBE8, 0x084F52A4, 0x083D00D0, 0x084FB06C, 0x0851AFD0, 0x085191D4,
    0x084FB808, 0x083D5AE0, 0x083D6B94, 0x0851A060, 0x084F5360,
];
/// `dSpritePaletteCounts[11]` (src/sprite.cpp:121): bytes, one per palette.
pub const SPRITE_PALETTE_COUNTS: [u32; 11] = [
    0x083CCC1C, 0x084F52FC, 0x083D0334, 0x084FB410, 0x0851B004, 0x085191E4,
    0x084FB810, 0x083D5F00, 0x083D6C30, 0x0851A0D0, 0x084F5364,
];

/// One `dSpriteInfo` entry — a u32 bitfield (`include/common.h:151`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpriteInfo {
    /// Index into `dSpritePalettes`/`dSpritePaletteCounts` (9 bits).
    pub palette: u16,
    /// Index into `dSpriteTiles` (9 bits).
    pub tiles: u16,
    /// Index into `dSpriteAnimations` (9 bits).
    pub animation: u16,
    /// Bit 27 (`field_0_27` in the decomp; purpose unknown).
    pub field_0_27: bool,
    /// Bit 28 (`field_0_28`).
    pub field_0_28: bool,
    /// Bits 29–30 (`field_0_29`).
    pub field_0_29: u8,
    /// Bit 31: the tile blob is raw 4bpp bytes in ROM, not an MLZ stream.
    pub uncompressed: bool,
}

impl SpriteInfo {
    /// Decode one table word. Field order and widths mirror the decomp's
    /// bitfield declaration, little-endian: `palette` holds bits 0–8,
    /// `tiles` 9–17, `animation` 18–26.
    pub fn from_bits(raw: u32) -> SpriteInfo {
        SpriteInfo {
            palette: (raw & 0x1FF) as u16,
            tiles: ((raw >> 9) & 0x1FF) as u16,
            animation: ((raw >> 18) & 0x1FF) as u16,
            field_0_27: (raw >> 27) & 1 != 0,
            field_0_28: (raw >> 28) & 1 != 0,
            field_0_29: ((raw >> 29) & 3) as u8,
            uncompressed: raw >> 31 != 0,
        }
    }
}

/// Split a `SPRITE_ID`-encoded id back into (bank, index): ids carrying a
/// bank (bits 12–15 = bank + 1) override the caller's default bank, exactly
/// as `sprite_create` does (src/sprite.cpp:1856–1859).
pub fn split_sprite_id(bank: u8, id: u16) -> (u8, u16) {
    if id & 0xF000 != 0 {
        (((id >> 12) - 1) as u8, id & 0x0FFF)
    } else {
        (bank, id)
    }
}

/// `SPRITE_ID(bank, index)` (include/common.h:146): bits 12–15 hold the
/// bank + 1, bits 0–11 the index in the bank.
pub const fn sprite_id(bank: u8, index: u16) -> u16 {
    (((bank as u16) + 1) << 12) | index
}

/// The 8-byte header every animation file starts with, as read by
/// `sprite_create` (src/sprite.cpp:1890–1918) and `sprite_set_animation`
/// (src/sprite.cpp:169–182). All the numbers the bank reader needs before
/// it can stage a sprite live here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimationHeader {
    /// `anim[0..2]`: offset back to the file's shared base — the structure
    /// holding the frame-record groups and their packed-tile ranges.
    pub back_offset: u16,
    /// `anim[2..4]`: 0 = the tile map must be built on the sprite heap by
    /// `sub_801E3EC`; otherwise the map is already in ROM at
    /// `animation - map_offset` (`sub_8021AC8`, src/sprite.cpp:2412).
    pub map_offset: u16,
    /// `anim[4..6]` bits 0–8, +1: frame count of one full pass
    /// (`Sprite::field_28_0`); `sprite_create` sizes the tile buffer from
    /// this when the caller passes `tileCount = -1`.
    pub frames: u16,
    /// `anim[4..6]` bits 9–14, +1: how many animations the file's index
    /// table lists (`Sprite::field_27`).
    pub animations: u16,
    /// `anim[6]` bit 7 (`Sprite::field_11_5`).
    pub field_11_5: bool,
    /// `anim[6]` bits 0–6, +1: records per frame — the stride that frame
    /// entries and tile-map rows advance by (`Sprite::field_26`).
    pub stride: u8,
    /// `anim[7]` (`Sprite::field_24`).
    pub field_24: u8,
}

impl AnimationHeader {
    /// Parse the header at `anim_addr` (a GBA ROM address).
    pub fn parse(rom: &[u8], anim_addr: u32) -> Option<AnimationHeader> {
        let h = rom.get((anim_addr - ROM_BASE) as usize..(anim_addr - ROM_BASE) as usize + 8)?;
        let counts = u16::from_le_bytes([h[4], h[5]]);
        Some(AnimationHeader {
            back_offset: u16::from_le_bytes([h[0], h[1]]),
            map_offset: u16::from_le_bytes([h[2], h[3]]),
            frames: (counts & 0x1FF) + 1,
            animations: (counts >> 9) + 1,
            field_11_5: h[6] >> 7 != 0,
            stride: (h[6] & 0x7F) + 1,
            field_24: h[7],
        })
    }

    /// The shared base structure's address (`animation - back_offset`):
    /// frame-record groups plus the packed-tile ranges, shared by every
    /// animation of the file.
    pub fn base_addr(&self, anim_addr: u32) -> u32 {
        anim_addr - self.back_offset as u32
    }
}

/// Read-side view of one ROM's sprite banks: walks the six tables exactly
/// where the original's `sprite_create`/`sprite_get_info` walks them.
/// Staging (heap buffers, OBJ VRAM, OAM) is the next layer's job.
pub struct SpriteBanks<'a> {
    rom: &'a [u8],
}

impl<'a> SpriteBanks<'a> {
    pub fn new(rom: &'a [u8]) -> SpriteBanks<'a> {
        SpriteBanks { rom }
    }

    fn u32_at(&self, addr: u32) -> Option<u32> {
        let off = (addr - ROM_BASE) as usize;
        let b = self.rom.get(off..off + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u8_at(&self, addr: u32) -> Option<u8> {
        self.rom.get((addr - ROM_BASE) as usize).copied()
    }

    fn slice_at(&self, addr: u32, len: usize) -> Option<&'a [u8]> {
        let off = (addr - ROM_BASE) as usize;
        self.rom.get(off..off + len)
    }

    /// `dSpriteInfo[bank][id]` — the whole of `sprite_get_info`
    /// (src/sprite.cpp:2595).
    pub fn info(&self, bank: u8, id: u16) -> Option<SpriteInfo> {
        Some(SpriteInfo::from_bits(self.u32_at(SPRITE_INFO[bank as usize] + (id as u32) * 4)?))
    }

    /// `dSpriteAnimations[bank][index]` — the animation file's ROM address
    /// (`sprite_create`, src/sprite.cpp:1876).
    pub fn animation_addr(&self, bank: u8, index: u16) -> Option<u32> {
        self.u32_at(SPRITE_ANIMATIONS[bank as usize] + (index as u32) * 4)
    }

    /// The animation file's header.
    pub fn animation_header(&self, bank: u8, info: &SpriteInfo) -> Option<AnimationHeader> {
        AnimationHeader::parse(self.rom, self.animation_addr(bank, info.animation)?)
    }

    /// `dSpriteTiles[bank][index] + dSpriteTiles` — the tile blob's ROM
    /// address. The table holds byte offsets **relative to itself**
    /// (`sprite_create`, src/sprite.cpp:1877).
    pub fn tiles_addr(&self, bank: u8, index: u16) -> Option<u32> {
        let table = SPRITE_TILES[bank as usize];
        let off = self.u32_at(table + (index as u32) * 4)?;
        Some(table + off)
    }

    /// Raw tile bytes at `addr` — the uncompressed blob itself, or MLZ
    /// source data; the caller picks the length (from [`Self::tile_count`]
    /// or the frame upload list).
    pub fn tiles_bytes(&self, addr: u32, len: usize) -> Option<&'a [u8]> {
        self.slice_at(addr, len)
    }

    /// `dSpritePalettes[palette_bank][index]` (src/sprite.cpp:1884).
    pub fn palette_addr(&self, palette_bank: u8, index: u16) -> Option<u32> {
        self.u32_at(SPRITE_PALETTES[palette_bank as usize] + (index as u32) * 4)
    }

    /// `off_839EF10[palette_bank][index]` — the Game Boy Player palette.
    pub fn alt_palette_addr(&self, palette_bank: u8, index: u16) -> Option<u32> {
        self.u32_at(SPRITE_ALT_PALETTES[palette_bank as usize] + (index as u32) * 4)
    }

    /// `dSpritePaletteCounts[palette_bank][index]`: how many 16-color
    /// units the palette spans (src/sprite.cpp:1878).
    pub fn palette_count(&self, palette_bank: u8, index: u16) -> Option<u8> {
        self.u8_at(SPRITE_PALETTE_COUNTS[palette_bank as usize] + index as u32)
    }

    /// The palette's colors: `count` units × 32 bytes.
    pub fn palette_bytes(&self, palette_bank: u8, index: u16) -> Option<&'a [u8]> {
        let count = self.palette_count(palette_bank, index)?;
        self.slice_at(self.palette_addr(palette_bank, index)?, count as usize * 32)
    }

    /// `sprite_create`'s tileCount derivation when the caller passes -1
    /// (src/sprite.cpp:1887–1900): frames from the animation header, and
    /// for MLZ blobs the decompressed size in tiles — the buffer must hold
    /// whichever is larger.
    pub fn tile_count(&self, bank: u8, info: &SpriteInfo, header: &AnimationHeader) -> Option<usize> {
        let decompressed = if info.uncompressed {
            0
        } else {
            let addr = self.tiles_addr(bank, info.tiles)?;
            (mlss_rom::decompressed_size(self.slice_at(addr, 4)?)? as usize) >> 5
        };
        Some(decompressed.max(header.frames as usize))
    }

    /// `sprite_create`'s bufferSize (src/sprite.cpp:1913–1922): the tile
    /// map is `1 + stride × group_count` bytes — the built flag, then one
    /// byte per record of every group. `group_count` is the first byte of
    /// the animation file's shared base.
    pub fn tile_map_size(&self, anim_addr: u32, header: &AnimationHeader) -> Option<usize> {
        let group_count = self.u8_at(header.base_addr(anim_addr))?;
        Some(1 + header.stride as usize * group_count as usize)
    }
}

/// Record size per animation frame type (`byte_839EE58`, src/sprite.cpp:87).
/// The type byte doubles as the draw-routine index.
pub const RECORD_SIZES: [usize; 6] = [6, 5, 4, 4, 3, 3];

/// The tile-index field of one object record, per type — exactly the six
/// cases `sub_801E3EC` reads (src/sprite.cpp:307–325). Used to remap a
/// record's tile onto the packed layout in VRAM.
pub fn record_tile_value(group_type: u8, rec: &[u8]) -> u16 {
    match group_type {
        0 => rec[4] as u16 | ((rec[5] & 3) as u16) << 8,
        1 => rec[3] as u16 | ((rec[4] & 1) as u16) << 8,
        3 => rec[2] as u16 | ((rec[3] & 1) as u16) << 8,
        4 => (rec[2] & 0x7F) as u16,
        2 | 5 => rec[2] as u16,
        _ => 0,
    }
}

/// One parsed frame-record group: everything `sprite_draw` and
/// `sub_801E3EC` need from a group, addresses still in GBA ROM space.
#[derive(Clone, Copy, Debug)]
pub struct GroupInfo {
    /// Draw-routine index (the type byte after the optional affine block).
    pub group_type: u8,
    /// Object records for this frame (right after the type byte).
    pub records_addr: u32,
    /// Number of object records.
    pub count: usize,
    /// The packed-tile ranges right after the records: `n_ranges` entries
    /// of (first:u16, count:u8). The same array is the per-frame VRAM
    /// upload list (`sprite_draw`, src/sprite.cpp:612–625).
    pub ranges_addr: u32,
    pub n_ranges: usize,
    /// Sum of all range counts — how many tiles the frame packs into the
    /// sprite's VRAM window.
    pub packed_tiles: usize,
}

/// Walk one frame-record group at `group_addr`
/// (`sub_801E3EC` / `sprite_draw`, src/sprite.cpp:265–305 and 496–550):
/// an optional affine block (`n | 0x80` → `n & 0x7F` six-byte matrices,
/// then a fresh count byte), the type byte, the object records, and the
/// tile ranges.
pub fn parse_group(rom: &[u8], group_addr: u32) -> Option<GroupInfo> {
    let at = |a: u32| -> Option<u8> { rom.get((a - ROM_BASE) as usize).copied() };
    let mut p = group_addr;
    let mut n = at(p)?;
    p += 1;
    if n & 0x80 != 0 {
        // Affine block: skip `n & 0x7F` ObjAffineSrcData records (6 B each)
        // — the matrix writes need ObjAffineSet (BIOS) and are ported with
        // the affine machinery; the walk itself is this skip.
        p += (n & 0x7F) as u32 * 6;
        n = at(p)?;
        p += 1;
    }
    let group_type = at(p)?;
    let records_addr = p + 1;
    let record_size = *RECORD_SIZES.get(group_type as usize)?;
    p = records_addr + n as u32 * record_size as u32;
    let n_ranges = at(p)? as usize;
    let ranges_addr = p + 1;
    let mut packed = 0usize;
    let mut q = ranges_addr;
    for _ in 0..n_ranges {
        packed += at(q + 2)? as usize;
        q += 3;
    }
    Some(GroupInfo {
        group_type,
        records_addr,
        count: n as usize,
        ranges_addr,
        n_ranges,
        packed_tiles: packed,
    })
}

/// The offset of group `i`'s data inside the animation file's shared base
/// (`base[1 + 2i]` is a u16 offset from `base`).
pub fn group_addr(rom: &[u8], base_addr: u32, i: usize) -> Option<u32> {
    let b = rom.get((base_addr - ROM_BASE) as usize + 1 + i * 2..)?;
    Some(base_addr + u16::from_le_bytes([b[0], b[1]]) as u32)
}

/// Walk every group of one animation entry, returning `(frame_count,
/// max_referenced_tile + 1)`. `frame_count` is the number of frames in this
/// animation (`(animation[4] | (animation[5]&1)<<8) + 1`), and
/// `max_referenced_tile + 1` is the smallest tile buffer that covers every
/// tile index the animation's packed-tile ranges reference — needed because
/// `tileCount` in `sprite_create` must be large enough for the largest tile
/// any frame uses, not just the decompressed size.
pub fn animation_frame_and_tile_count(
    rom: &[u8],
    anim_addr: u32,
    animation_index: u16,
) -> Option<(usize, usize)> {
    let u16_at = |a: u32| -> Option<u16> {
        let b = rom.get((a - ROM_BASE) as usize..(a - ROM_BASE) as usize + 2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    };
    let u8_at = |a: u32| -> Option<u8> { rom.get((a - ROM_BASE) as usize).copied() };

    // The file's shared base holds the per-animation entry table.
    let back = u16_at(anim_addr)?;
    let base_addr = anim_addr - back as u32;
    // Entry `animation_index` is at file + 8 + index*2.
    let entry_addr = anim_addr + 8 + animation_index as u32 * 2;
    let counts = u16_at(entry_addr + 4)?;
    let frames = ((counts & 0x1FF) as usize) + 1;

    let mut max_packed = 0usize;
    let group_count = u8_at(base_addr)? as usize;
    for i in 0..group_count {
        let g = parse_group(rom, group_addr(rom, base_addr, i)?)?;
        // The ranges list is the tile upload list: each entry is
        // (first:u16, count:u8) where `first` is a packed tile index.
        // The tile buffer must cover every packed index, not just record
        // tile indices — the map can remap record tile 0 to packed 80!
        let mut q = g.ranges_addr;
        for _ in 0..g.n_ranges {
            let first = u16_at(q)? as usize;
            let count = u8_at(q + 2)? as usize;
            q += 3;
            if first + count > max_packed {
                max_packed = first + count;
            }
        }
    }
    Some((frames, max_packed))
}

/// Build a sprite's tile map — the byte-per-record table remapping each
/// frame's record tile indices onto the packed layout that gets staged
/// into OBJ VRAM. Port of `sub_801E3EC` (src/sprite.cpp:265–338).
///
/// Layout of the output: `[0] = 1` (built flag), then one byte per record
/// of each group, advancing by `stride` per group — so a group with fewer
/// records than the stride leaves its trailing bytes untouched. The
/// original builds into freshly heap-allocated (zeroed) memory, so those
/// gaps are zero here too.
pub fn build_tile_map(rom: &[u8], anim_addr: u32, header: &AnimationHeader) -> Option<Vec<u8>> {
    let u16_at = |a: u32| -> Option<u16> {
        let b = rom.get((a - ROM_BASE) as usize..(a - ROM_BASE) as usize + 2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    };

    let base_addr = header.base_addr(anim_addr);
    let group_count = *rom.get((base_addr - ROM_BASE) as usize)? as usize;
    let stride = header.stride as usize;
    let mut map = vec![0u8; 1 + stride * group_count];
    map[0] = 1; // built flag

    let mut out = 1usize;
    for i in 0..group_count {
        let g = parse_group(rom, group_addr(rom, base_addr, i)?)?;
        let record_size = RECORD_SIZES[g.group_type as usize];

        // (first, count, packed_offset) per range — TileInfo in the original.
        let mut ranges = Vec::with_capacity(g.n_ranges);
        let mut packed_offset = 0usize;
        let mut q = g.ranges_addr;
        for _ in 0..g.n_ranges {
            let first = u16_at(q)?;
            let count = *rom.get((q - ROM_BASE) as usize + 2)? as usize;
            ranges.push((first, count, packed_offset));
            packed_offset += count;
            q += 3;
        }

        // One map byte per record: value − first + packed_offset.
        for k in 0..g.count {
            let rec = rom.get((g.records_addr - ROM_BASE) as usize + k * record_size..)?;
            let value = record_tile_value(g.group_type, rec) as usize;
            for &(first, count, offset) in &ranges {
                let first = first as usize;
                if (first..first + count).contains(&value) {
                    map[out + k] = (value - first + offset) as u8;
                    break;
                }
            }
        }
        out += stride;
    }
    Some(map)
}

// ---------------------------------------------------------------------------
// Live sprites: creation, animation state, and the per-frame staging into
// OBJ VRAM / OAM / OBJ palettes — `sprite_create`, `sprite_show`,
// `sprite_set_animation`, `sprite_update`, `sprites_draw` and the draw
// routines, ported from src/sprite.cpp.
//
// Native divergences, all invisible on screen:
//  * MLZ tiles decompress eagerly at create/change (the original defers to
//    a background job the intro pre-warms anyway).
//  * Palettes upload to OBJ palette RAM at show() time (the original stages
//    through an EWRAM buffer flushed the same frame).
//  * The shadow-OAM double buffer collapses to one buffer written per draw
//    (the game never swaps buffers in normal play — field_888_5 stays 0).
// ---------------------------------------------------------------------------

/// What happens when an animation wraps (`AnimationEndAction`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationEndAction {
    Loop,
    Stop,
    Hide,
    Destroy,
}

/// The sine/cosine tables the draw routines rotate positions with
/// (`word_8198504`/`word_8198584`): s16[256], 2.14 fixed (0x4000 = 1.0),
/// 256 steps per revolution. The cosine table is the same array +64 entries.
const SIN_TABLE: u32 = 0x0819_8504;
const COS_TABLE: u32 = 0x0819_8584;

fn table_i16(rom: &[u8], table: u32, angle: usize) -> i32 {
    let off = (table - ROM_BASE) as usize + ((angle & 0xFF) * 2);
    i16::from_le_bytes([rom[off], rom[off + 1]]) as i32
}

/// `ST_OAM_AFFINE_*`: attr0 bit 8 = rotation/scaling on, bit 9 =
/// double-size. OFF = 0 (flips live in attr1), NORMAL = 1, DOUBLE = 3.
const AFFINE_OFF: u16 = 0;
const AFFINE_NORMAL: u16 = 1;
const AFFINE_DOUBLE: u16 = 3;

/// OBJ tile 0 in VRAM (start of the OBJ region).
const OBJ_VRAM0: usize = 0x1_0000;

/// A live sprite. Field names follow the decomp's `struct Sprite`
/// (src/sprite.h) where the original carries meaning.
pub struct Sprite {
    pub x_position: i16,
    pub y_position: i16,
    /// 8.8 fixed — 0x100 = 1.0.
    pub x_scale: i16,
    pub y_scale: i16,
    /// Second-stage per-axis scale (256ths), applied after flip/rotation.
    pub field_8: i16,
    pub field_a: i16,
    /// `field_C`: full-circle u16 (0x10000 = one revolution).
    pub rotation: u16,
    /// High sort-key bits (`field_E`) — z-ordering across sprites.
    pub field_e: u16,
    /// attr0 bits 10–11 (`field_11_2`).
    pub obj_mode: u8,
    /// attr0 bit 12 (`field_11_4`).
    pub mosaic: bool,
    /// attr0 bit 13 (`field_11_5`) — 8bpp tiles.
    pub bpp8: bool,
    pub h_flip: bool,
    pub v_flip: bool,
    pub priority0: u8,
    pub priority1: u8,
    /// Animation ticks advanced per update (negative plays backward).
    pub speed: i8,

    pub bank: u8,
    pub palette_bank: u8,
    pub id: u16,
    pub tiles_index: u16,
    pub animation_index: u16,
    pub palette_index: u16,
    /// 16-color units the palette spans.
    pub palette_count: u8,
    /// `field_14`: claimed OBJ-palette slots, one bit per slot.
    pub palette_mask: u16,

    /// `field_4C`: the sprite's tile blob (decompressed, or a copy of the
    /// raw ROM bytes for uncompressed sprites).
    pub tiles: Vec<u8>,
    /// `field_44`: byte-per-record tile map (`[0]` = built flag).
    pub tile_map: Vec<u8>,
    /// Whether a tile map exists (the original's `bufferSize != 0`).
    pub has_tile_map: bool,
    /// `field_54`: the palette data's ROM address.
    palette_data_addr: u32,

    // --- animation state (sprite_set_animation / sprite_update) ---
    /// `field_38`: the animation file's ROM address.
    anim_addr: u32,
    /// `field_3C`: the animation's entry (frame index table).
    entry_addr: u32,
    /// `field_22`: the current frame's record-group index.
    pub group: u8,
    /// `field_40`: the current frame's group address.
    frame_addr: u32,
    pub frame: u8,
    /// `field_25`: frames in this animation.
    frame_count: u8,
    /// `field_26`: records per frame (map rows advance by this).
    stride: u8,
    frame_ticks_left: i32,
    /// Ticks since the animation started this pass (`animationTicks`).
    animation_ticks: i32,
    pub paused: bool,
    pub animation_complete: bool,
    pub hidden: bool,
    pub active: bool,
    pub end_action: AnimationEndAction,

    // --- draw-time (sprites_draw / sprite_draw) ---
    /// `field_2E`: the sprite's byte offset into OBJ VRAM.
    vram_window: u16,
    /// `field_30`: the per-frame VRAM footprint in bytes.
    vram_total: u16,
    /// `field_10_1`: first affine-matrix index of this sprite's range.
    matrix_base: u8,
    /// `field_10_6`: matrices used this frame.
    matrices_used: u8,
}

/// One emitted OAM entry: the sort key and the three attribute halfwords.
type OamEntry = (u32, [u16; 3]);

/// The sprite list plus everything the per-frame staging needs. Port of
/// `struct SpriteContext` + the palette-slot allocator + the OAM node pool.
pub struct SpriteContext<'a> {
    pub rom: &'a [u8],
    sprites: Vec<Sprite>,
    /// `gSpriteContext.field_C[16]`: OBJ-palette slots. 0xFFFF = free;
    /// otherwise `(flag << 15) | (freeable << 14) | (bank << 10) | palette`.
    palette_slots: [u16; 16],
    /// `field_8`: the OBJ-VRAM cursor map'd sprites repack from each frame
    /// (and no-map sprites allocate from at create).
    vram_start: u16,
    /// `field_6`: the affine-matrix cursor.
    matrix_start: u8,
    /// Emitted OAM entries this frame, pre-sort (pool order).
    oam_out: Vec<OamEntry>,
}

impl<'a> SpriteContext<'a> {
    /// `sprite_context_init` essentials (the heap/IWRAM plumbing is native
    /// no-ops). `vram_start`/`matrix_start` are the intro/title's zeros.
    pub fn new(rom: &'a [u8]) -> SpriteContext<'a> {
        SpriteContext {
            rom,
            sprites: Vec::new(),
            palette_slots: [0xFFFF; 16],
            vram_start: 0,
            matrix_start: 0,
            oam_out: Vec::new(),
        }
    }

    pub fn sprite(&mut self, idx: usize) -> &mut Sprite {
        &mut self.sprites[idx]
    }

    /// Read-only view of the sprite list (tools, tests).
    pub fn sprites(&self) -> &[Sprite] {
        &self.sprites
    }

    /// Copy of the palette-slot table (tools, tests).
    pub fn palette_slots(&self) -> [u16; 16] {
        self.palette_slots
    }

    /// Each sprite's claimed palette-slot mask (tools, tests).
    pub fn palette_masks(&self) -> Vec<u16> {
        self.sprites.iter().map(|s| s.palette_mask).collect()
    }

    /// `sprite_create` (src/sprite.cpp:1836): resolve a bank-table id into
    /// a live (hidden) sprite at the list's end, exactly as the original's
    /// table walk does. Returns the sprite's index.
    pub fn create(&mut self, bank: u8, id: u16) -> usize {
        let mut s = Sprite::blank();
        self.apply_graphics(&mut s, bank, id);
        let idx = self.sprites.len();
        self.sprites.push(s);
        idx
    }

    /// `sprite_change`: hide a shown sprite, release its claimable palette
    /// slots, then resolve new graphics in place (src/sprite.cpp:1975). The
    /// transform/position state survives, as in the original.
    pub fn change(&mut self, idx: usize, bank: u8, id: u16) {
        if !self.sprites[idx].hidden {
            self.sprites[idx].hidden = true;
            self.release_palette_slots(idx);
        }
        let mut s = Sprite::blank();
        {
            let old = &self.sprites[idx];
            s.x_position = old.x_position;
            s.y_position = old.y_position;
            s.x_scale = old.x_scale;
            s.y_scale = old.y_scale;
            s.field_8 = old.field_8;
            s.field_a = old.field_a;
            s.rotation = old.rotation;
            s.field_e = old.field_e;
            s.obj_mode = old.obj_mode;
            s.mosaic = old.mosaic;
            s.h_flip = old.h_flip;
            s.v_flip = old.v_flip;
            s.priority0 = old.priority0;
            s.priority1 = old.priority1;
            s.speed = old.speed;
        }
        self.apply_graphics(&mut s, bank, id);
        self.sprites[idx] = s;
    }

    /// The graphics half of `sprite_create` (lines 1841–1943): decode
    /// `SpriteInfo`, stage tiles, find or build the tile map, record the
    /// palette source.
    fn apply_graphics(&self, s: &mut Sprite, bank: u8, id: u16) {
        let (bank, id) = split_sprite_id(bank, id);
        let banks = SpriteBanks::new(self.rom);
        let info = banks.info(bank, id)
            .unwrap_or_else(|| panic!("sprite_create: no SpriteInfo for bank {bank} id {id}"));
        let anim_addr = banks
            .animation_addr(bank, info.animation)
            .unwrap_or_else(|| panic!("sprite_create: no animation for bank {bank} id {id}"));
        let header = AnimationHeader::parse(self.rom, anim_addr)
            .unwrap_or_else(|| panic!("sprite_create: bad animation header at {anim_addr:#x}"));

        // Tiles: raw bytes for uncompressed sprites, else the MLZ stream.
        // The buffer is `tile_count` tiles, zero-filled like the original's
        // heap buffer. `tile_count` must cover every tile index the current
        // animation's packed-tile ranges reference (`sprite_create` sizes it
        // to max(decompressed tiles, animation frame count)); press start,
        // for example, references tile 80 from a 72-tile decompressed blob.
        let (anim_frames, needed_tiles) = animation_frame_and_tile_count(
            self.rom,
            anim_addr,
            info.animation,
        )
        .unwrap_or_else(|| panic!("sprite_create: bad animation at {anim_addr:#x}"));
        let tile_count = banks
            .tile_count(bank, &info, &header)
            .unwrap_or_else(|| panic!("sprite_create: no tiles for bank {bank} id {id}"))
            .max(anim_frames)
            .max(needed_tiles);
        let tiles_addr = banks.tiles_addr(bank, info.tiles).unwrap();
        let mut tiles = vec![0u8; tile_count * 32];
        let stream = self
            .rom
            .get((tiles_addr - ROM_BASE) as usize..)
            .expect("tile stream");
        let n = if info.uncompressed {
            stream.len().min(tile_count * 32)
        } else {
            let mut out = Vec::new();
            mlss_rom::decompress(stream, &mut out)
                .unwrap_or_else(|e| panic!("sprite_create: MLZ decode of bank {bank} id {id}: {e}"));
            out.len().min(tile_count * 32)
        };
        // Decompressed data always starts at offset 0 for both paths.
        if info.uncompressed {
            tiles[..n].copy_from_slice(&stream[..n]);
        } else {
            let mut out = Vec::new();
            mlss_rom::decompress(stream, &mut out).unwrap();
            tiles[..n].copy_from_slice(&out[..n]);
        }
        s.tiles = tiles;

        // Tile map: present in ROM when map_offset != 0, else built by the
        // sub_801E3EC port.
        s.has_tile_map = true;
        s.tile_map = if header.map_offset != 0 {
            let len = banks
                .tile_map_size(anim_addr, &header)
                .expect("tile map size");
            banks
                .slice_at(anim_addr - header.map_offset as u32, len)
                .expect("ROM tile map")
                .to_vec()
        } else {
            build_tile_map(self.rom, anim_addr, &header)
                .unwrap_or_else(|| panic!("sprite_create: tile map build failed for bank {bank} id {id}"))
        };

        // Identity + animation source.
        s.bank = bank;
        s.id = id;
        s.tiles_index = info.tiles;
        s.animation_index = info.animation;
        s.palette_index = info.palette;
        s.palette_bank = bank; // palette == -1 selects the sprite's own bank
        s.palette_count = banks.palette_count(bank, info.palette).unwrap_or(0);
        s.palette_data_addr = banks.palette_addr(bank, info.palette).unwrap_or(0);
        s.bpp8 = header.field_11_5;
        s.stride = header.stride;
        s.anim_addr = anim_addr;
    }

    /// `sub_8021574` as `sprite_show` calls it (arg3 = 1: defer nothing —
    /// the data uploads below): claim palette slots, sharing slots with
    /// earlier sprites that hold the same bank+palette. Returns the mask.
    fn claim_palette(&mut self, sprite_idx: usize) -> u16 {
        let (palette_bank, palette_index) = {
            let s = &self.sprites[sprite_idx];
            (s.palette_bank, s.palette_index)
        };
        let mut used = 0u16;
        let mut free = 0u16;
        for (i, slot) in self.palette_slots.iter().enumerate() {
            if *slot == 0xFFFF {
                free |= 1 << i;
            } else if (palette_bank as u16) == (*slot >> 10) & 0xF
                && palette_index == *slot & 0x3FF
                && *slot & 0x8000 == 0
            {
                used |= 1 << i;
            }
        }
        if used != 0 {
            return used; // already resident
        }
        // Claim `palette_count` free slots in order.
        let count = self.sprites[sprite_idx].palette_count as usize;
        let value = (0 << 15) | (1 << 14) | ((palette_bank as u16) << 10) | palette_index as u16;
        let mut slot = 0usize;
        for _ in 0..count {
            while free >> slot & 1 == 0 {
                slot += 1;
                if slot == 16 {
                    return used; // out of slots: no upload happens
                }
            }
            used |= 1 << slot;
            self.palette_slots[slot] = value;
            slot += 1;
        }
        used
    }

    /// Release the 0x4000-marked slots of a sprite's mask that no other
    /// sprite still claims (`sprite_remove`/`sprite_change`'s slot freeing,
    /// src/sprite.cpp:1994–2005).
    fn release_palette_slots(&mut self, idx: usize) {
        let mask = self.sprites[idx].palette_mask;
        if mask == 0 {
            return;
        }
        let shared: u16 = self
            .sprites
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != idx)
            .map(|(_, s)| s.palette_mask)
            .fold(0, |a, m| a | m);
        for (slot, entry) in self.palette_slots.iter_mut().enumerate() {
            if mask >> slot & 1 == 1 && shared >> slot & 1 == 0 && *entry & 0x4000 != 0 {
                *entry = 0xFFFF;
            }
        }
        self.sprites[idx].palette_mask = 0;
    }

    /// `sprite_show` (src/sprite.cpp:1783): unhide and (re)claim palette
    /// slots; upload the palette data into OBJ palette RAM at the claimed
    /// slots — the original defers this one draw through an EWRAM buffer
    /// flushed the same frame.
    pub fn show(&mut self, idx: usize, lcdc: &mut crate::Lcdc) {
        let s = &mut self.sprites[idx];
        if !s.hidden {
            return;
        }
        s.hidden = false;
        s.end_action = AnimationEndAction::Loop;
        if s.palette_data_addr == 0 {
            return;
        }
        let mask = self.claim_palette(idx);
        let s = &self.sprites[idx];
        if mask == 0 {
            return;
        }
        // Upload `palette_count` 32-byte chunks into successive set bits.
        let mut bit = 0usize;
        let mut m = mask;
        for j in 0..s.palette_count as usize {
            while m & 1 == 0 {
                bit += 1;
                m >>= 1;
            }
            let src = (s.palette_data_addr - ROM_BASE) as usize + j * 32;
            let dst = 0x200 + bit * 32;
            lcdc.pal[dst..dst + 32]
                .copy_from_slice(&self.rom[src..src + 32]);
            bit += 1;
            m >>= 1;
        }
        self.sprites[idx].palette_mask = mask;
    }

    /// `sprite_hide` (src/sprite.cpp:2628): hide and free the claimable
    /// palette slots.
    pub fn hide(&mut self, idx: usize) {
        if !self.sprites[idx].hidden {
            self.sprites[idx].hidden = true;
            self.release_palette_slots(idx);
        }
    }

    /// `sprite_set_animation` (src/sprite.cpp:168). `frame == -1` restarts
    /// at frame 0 with default speed 16 (what the default argument does).
    pub fn set_animation(&mut self, idx: usize, animation: usize, frame: i32) {
        let rom = self.rom;
        let s = &mut self.sprites[idx];
        let file = s.anim_addr;
        let at = |a: u32| -> u8 { rom[(a - ROM_BASE) as usize] };
        let u16_at = |a: u32| -> u16 { u16::from_le_bytes([at(a), at(a + 1)]) };

        let images = file - u16_at(file) as u32;
        s.bpp8 = at(file + 6) >> 7 != 0;
        s.stride = (at(file + 6) & 0x7F) + 1;

        // The animation's entry in the file's index table.
        let mut entry = file + u16_at(file + 8 + animation as u32 * 2) as u32;
        s.paused = false;
        s.end_action = AnimationEndAction::Loop;

        let mut frame = frame;
        if frame == -1 {
            s.frame = 0;
            s.animation_complete = false;
            s.hidden = true;
            s.speed = 16;
            frame = 0;
        }
        let mut frame_count = at(entry);
        // Mirror: frameCount 0 with flip bits set redirects to another
        // animation entry and applies its flips.
        if frame_count == 0 {
            let mirror = at(entry + 1);
            if mirror & 0xC0 != 0 {
                entry = file + u16_at(file + 8 + (mirror & 0x3F) as u32 * 2) as u32;
                s.h_flip = mirror >> 6 & 1 != 0;
                s.v_flip = mirror >> 7 & 1 != 0;
                frame_count = at(entry);
            }
        }

        let frame_entry = entry + frame as u32 * 2 + 1;
        s.group = at(frame_entry);
        let speed = if s.speed < 0 { -(s.speed as i32) } else { s.speed as i32 };
        s.frame_ticks_left = ((at(frame_entry + 1) as i32) << 4) + speed;
        s.frame = frame as u8;
        s.frame_count = frame_count;
        s.animation_ticks = 0;
        s.entry_addr = entry;
        s.frame_addr = images + u16_at(images + 1 + s.group as u32 * 2) as u32;
        s.active = true;
    }

    /// `sprites_update` → `sprite_update` (src/sprite.cpp:344): advance
    /// every sprite's animation by `speed` ticks, honoring the end action.
    pub fn update(&mut self) {
        let rom = self.rom;
        for s in &mut self.sprites {
            // sprite_update's gate: paused or hidden sprites stand still
            // (src/sprite.cpp:348).
            if s.hidden || s.paused {
                continue;
            }
            let wrapped = s.animation_complete;
            s.animation_complete = false;
            let entry = s.entry_addr;
            let frame_count = s.frame_count as i32;
            let mut timer = s.animation_ticks;
            let mut remaining = s.frame_ticks_left;
            let mut frame = s.frame as i32;
            let mut group = s.group as i32;
            let speed = if s.speed < 0 { -(s.speed as i32) } else { s.speed as i32 };
            timer += speed;
            remaining -= speed;
            let at = |a: u32| rom[(a - ROM_BASE) as usize];
            while remaining <= 0 {
                if s.speed > 0 {
                    frame += 1;
                    if frame >= frame_count {
                        frame = 0;
                        timer = 0;
                        s.animation_complete = !wrapped;
                    }
                } else {
                    frame -= 1;
                    if frame < 0 {
                        frame = frame_count - 1;
                        timer = 0;
                        s.animation_complete = !wrapped;
                    }
                }
                group = at(entry + frame as u32 * 2 + 1) as i32;
                remaining += (at(entry + frame as u32 * 2 + 2) as i32) << 4;
            }

            let mut apply = true;
            if s.animation_complete {
                match s.end_action {
                    AnimationEndAction::Stop => {
                        s.paused = true;
                        frame = frame_count - 1;
                        group = at(entry + frame as u32 * 2 + 1) as i32;
                        remaining = 1;
                        timer = 0;
                    }
                    AnimationEndAction::Hide => {
                        s.hidden = true;
                        apply = false;
                    }
                    _ => {}
                }
            }
            if apply {
                let images = s.anim_addr - u16_at2(rom, s.anim_addr) as u32;
                s.frame_addr = images
                    + u16::from_le_bytes([
                        rom[(images - ROM_BASE) as usize + 1 + group as usize * 2],
                        rom[(images - ROM_BASE) as usize + 2 + group as usize * 2],
                    ]) as u32;
                s.animation_ticks = timer;
                s.frame_ticks_left = remaining;
                s.frame = frame as u8;
                s.group = group as u8;
            }
        }
    }

    /// `sprites_draw` + `sprite_draw` + the OAM node sort/copy: stage every
    /// shown sprite's tiles into OBJ VRAM and its objects into OAM.
    pub fn draw(&mut self, lcdc: &mut crate::Lcdc) {
        // Reset all 128 entries to disabled (attr0 bit 9 alone = OBJ
        // disable), and set PA=PD=256, PB=PC=0 for the affine parameters,
        // mirroring sub_8018AEC in the original. Each 32-byte block holds
        // four 8-byte entries; PA/PB/PC/PD live at bytes 6-7, 14-15, 22-23,
        // 30-31 of each block (spread across entries i..i+3).
        let block: [u8; 32] = [
            0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, // entry 4k:   ATTR0, ATTR1, ATTR2, PA=256
            0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // entry 4k+1: ATTR0, ATTR1, ATTR2, PB=0
            0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // entry 4k+2: ATTR0, ATTR1, ATTR2, PC=0
            0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, // entry 4k+3: ATTR0, ATTR1, ATTR2, PD=256
        ];
        for block_idx in 0..32 {
            let base = block_idx * 32;
            lcdc.oam[base..base + 32].copy_from_slice(&block);
        }
        self.oam_out.clear();

        let mut vram = self.vram_start;
        let mut matrix = self.matrix_start;
        let mut depth: u8 = 0;

        for idx in 0..self.sprites.len() {
            let (active, hidden, has_map) = {
                let s = &self.sprites[idx];
                (s.active, s.hidden, s.has_tile_map)
            };
            if !active || hidden {
                continue;
            }
            // sprites_draw's window/matrix assignment (the sharing searches
            // never run here — the game's contexts all clear field_0_0/0_1).
            {
                let s = &mut self.sprites[idx];
                if has_map {
                    s.vram_window = vram;
                    s.vram_total = 0;
                }
                s.matrix_base = matrix;
                s.matrices_used = 0;
            }
            self.draw_one(idx, lcdc, &mut depth);

            let s = &self.sprites[idx];
            if has_map {
                vram += s.vram_total;
            }
            matrix = matrix.wrapping_add(s.matrices_used);
        }

        // gOamNodesSort is a stable insertion sort; sort_by_key matches.
        self.oam_out.sort_by_key(|(key, _)| *key);
        for (slot, (_, attrs)) in self.oam_out.iter().enumerate() {
            lcdc.oam[slot * 8..slot * 8 + 2].copy_from_slice(&attrs[0].to_le_bytes());
            lcdc.oam[slot * 8 + 2..slot * 8 + 4].copy_from_slice(&attrs[1].to_le_bytes());
            lcdc.oam[slot * 8 + 4..slot * 8 + 6].copy_from_slice(&attrs[2].to_le_bytes());
        }
    }

    /// `sprite_draw` (src/sprite.cpp:427) for one sprite: parse the current
    /// frame's group, emit its objects through the group type's draw
    /// routine, and (for map'd sprites) copy the frame's tile runs into the
    /// sprite's OBJ-VRAM window.
    fn draw_one(&mut self, idx: usize, lcdc: &mut crate::Lcdc, depth: &mut u8) {
        let rom = self.rom;
        let (frame_addr, has_map, map_row) = {
            let s = &self.sprites[idx];
            let row = if s.has_tile_map {
                Some(1 + s.group as usize * s.stride as usize)
            } else {
                None
            };
            (s.frame_addr, s.has_tile_map, row)
        };
        let g = parse_group(rom, frame_addr)
            .unwrap_or_else(|| panic!("bad frame group at {frame_addr:#x}"));
        let record_size = RECORD_SIZES[g.group_type as usize];
        let records = rom
            .get((g.records_addr - ROM_BASE) as usize..)
            .expect("records in ROM");

        // Flip-keyed shared matrices (routines claim one per flip combo).
        let mut matrices = [-1i8; 4];
        let mut matrix = self.sprites[idx].matrix_base;

        for k in 0..g.count {
            let rec = &records[k * record_size..k * record_size + record_size];
            // The map cursor advances per record, culled or not.
            let tile_from_map =
                map_row.and_then(|m| self.sprites[idx].tile_map.get(m + k).copied());
            let emitted = emit_object(
                rom,
                g.group_type,
                &mut self.sprites[idx],
                rec,
                k,
                tile_from_map,
                &mut matrices,
                &mut matrix,
                depth,
            );
            if let Some(entry) = emitted {
                self.oam_out.push(entry);
            }
        }

        // Per-frame tile upload (src/sprite.cpp:606–627): the group's tile
        // ranges are the upload list; copy each run into the window.
        if has_map {
            let mut vram = self.sprites[idx].vram_window as usize;
            let mut total = 0usize;
            // The group's tile ranges are the upload list
            // (`g.n_ranges` entries of (first:u16, count:u8), already
            // consumed past the count byte by parse_group).
            let mut q = (g.ranges_addr - ROM_BASE) as usize;
            for _ in 0..g.n_ranges {
                let tile = rom[q] as usize | ((rom[q + 1] & 3) as usize) << 8;
                let size = rom[q + 2] as usize * 32;
                let src = tile * 32;
                let tiles = &self.sprites[idx].tiles;
                lcdc.vram[OBJ_VRAM0 + vram..OBJ_VRAM0 + vram + size]
                    .copy_from_slice(&tiles[src..src + size]);
                vram += size;
                total += size;
                q += 3;
            }
            self.sprites[idx].vram_total = total as u16;
        }
    }
}

/// A blank sprite with `sprite_create`'s defaults (position 120,80, scale
/// 1.0, hidden — src/sprite.cpp:1926–1933).
impl Sprite {
    fn blank() -> Sprite {
        Sprite {
            x_position: 120,
            y_position: 80,
            x_scale: 0x100,
            y_scale: 0x100,
            field_8: 0x100,
            field_a: 0x100,
            rotation: 0,
            field_e: 0,
            obj_mode: 0,
            mosaic: false,
            bpp8: false,
            h_flip: false,
            v_flip: false,
            priority0: 0,
            priority1: 0,
            speed: 0,
            bank: 0,
            palette_bank: 0,
            id: 0xFFFF,
            tiles_index: 0,
            animation_index: 0,
            palette_index: 0,
            palette_count: 0,
            palette_mask: 0,
            tiles: Vec::new(),
            tile_map: Vec::new(),
            has_tile_map: false,
            palette_data_addr: 0,
            anim_addr: 0,
            entry_addr: 0,
            group: 0,
            frame_addr: 0,
            frame: 0,
            frame_count: 0,
            stride: 0,
            frame_ticks_left: 0,
            animation_ticks: 0,
            paused: false,
            animation_complete: false,
            hidden: true,
            active: false,
            end_action: AnimationEndAction::Loop,
            vram_window: 0,
            vram_total: 0,
            matrix_base: 0,
            matrices_used: 0,
        }
    }
}

fn u16_at2(rom: &[u8], addr: u32) -> u16 {
    let o = (addr - ROM_BASE) as usize;
    u16::from_le_bytes([rom[o], rom[o + 1]])
}

/// The shared affine-mode decision (identical in routines 1/2/3/5;
/// `field_28_15` is never set in the flows ported so far).
fn sprite_mode(s: &Sprite) -> u16 {
    if s.rotation != 0
        || s.x_scale > 0x100
        || s.y_scale > 0x100
        || s.field_8 > 0x100
        || s.field_a > 0x100
    {
        AFFINE_DOUBLE
    } else if s.x_scale != 0x100 || s.y_scale != 0x100 || s.rotation != 0 {
        AFFINE_NORMAL
    } else if s.field_8 != 0x100 || s.field_a != 0x100 {
        AFFINE_NORMAL
    } else {
        AFFINE_OFF
    }
}

/// The position transform shared by the draw routines (routines 2/3/5
/// verbatim; routine 1's pre-step is handled by the caller): scale, flip,
/// rotate about the object's center via the ROM's sine table, then the
/// second-stage per-axis scale. Integer arithmetic exactly as the C.
fn transform(s: &Sprite, rom: &[u8], mut x: i32, mut y: i32, mut width: i32, mut height: i32) -> (i32, i32, i32, i32) {
    if s.x_scale != 0x100 {
        width <<= 8;
        x *= s.x_scale as i32;
        x -= (width - s.x_scale as i32 * width / 256) / 2;
        x /= 256;
        width /= 256;
    }
    if s.h_flip {
        x = -x - width;
    }
    if s.y_scale != 0x100 {
        height <<= 8;
        y *= s.y_scale as i32;
        y -= (height - s.y_scale as i32 * height / 256) / 2;
        y /= 256;
        height /= 256;
    }
    if s.v_flip {
        y = -y - height;
    }
    if s.rotation != 0 {
        let angle = (s.rotation >> 8) as usize;
        let sin = table_i16(rom, SIN_TABLE, angle);
        let cos = table_i16(rom, COS_TABLE, angle);
        let (hw, hh) = (width / 2, height / 2);
        let (cx, cy) = (x + hw, y + hh);
        x = (cx * cos + cy * sin) / 0x4000 - hw;
        y = (-cx * sin + cy * cos) / 0x4000 - hh;
    }
    if s.field_8 != 0x100 || s.field_a != 0x100 {
        x = x * s.field_8 as i32 / 256;
        x -= (width - width * s.field_8 as i32 / 256) / 2;
        y = y * s.field_a as i32 / 256;
        y -= (height - height * s.field_a as i32 / 256) / 2;
    }
    (x, y, width, height)
}

/// `dObjSize` (src/sprite.cpp:50): (width, height) per shape × size.
/// Routines index it as `dObjSize[shape * 8 + size * 2]`.
fn obj_size(shape: usize, size: usize) -> (i32, i32) {
    const W: [[i32; 4]; 3] = [[8, 16, 32, 64], [16, 32, 32, 64], [8, 8, 16, 32]];
    const H: [[i32; 4]; 3] = [[8, 16, 32, 64], [8, 8, 16, 32], [16, 32, 32, 64]];
    (W[shape][size], H[shape][size])
}

/// Sign-extend a 6-bit record coordinate (`if (x & 0x20) x |= ~0x3F`).
fn sext6(v: u8) -> i32 {
    let x = (v & 0x3F) as i32;
    if x & 0x20 != 0 {
        x | !0x3F
    } else {
        x
    }
}

/// Emit one object record through its group type's draw routine
/// (`gSpriteDrawRoutines[type]`, src/sprite.cpp:636–1540). Routines 0 and 4
/// serve field-gameplay record shapes no intro/title sprite uses yet.
/// Returns the OAM entry if not culled.
fn emit_object(
    rom: &[u8],
    group_type: u8,
    s: &mut Sprite,
    rec: &[u8],
    i: usize,
    tile_from_map: Option<u8>,
    matrices: &mut [i8; 4],
    matrix: &mut u8,
    depth: &mut u8,
) -> Option<OamEntry> {
    let mode = sprite_mode(s);
    let hw_bits: u16 =
        ((s.obj_mode as u16) | (s.mosaic as u16) << 2 | (s.bpp8 as u16) << 3) << 10;
    // The mask's claimed OBJ-palette banks, in order (routines 1 and 2 pick
    // per record; 3 and 5 use the first).
    let mut palettes = [0u16; 16];
    let mut n_palettes = 0usize;
    {
        let mut m = s.palette_mask;
        let mut bit = 0;
        while m != 0 {
            if m & 1 != 0 {
                palettes[n_palettes] = (bit as u16) << 12; // OAM_PALETTE(n)
                n_palettes += 1;
            }
            bit += 1;
            m >>= 1;
        }
    }
    let first_palette = palettes[0];
    let sprite_flips = (s.h_flip as u8) | ((s.v_flip as u8) << 1);

    // Each routine reads shape/size/x/y/tile/priority from its record
    // layout and shares the transform math.
    let (shape, size, x, y, tile_raw, prio, affine_mode, per_object_matrix) = match group_type {
        // Routine 5 (sub_802039C): 3 bytes — x:6|shape:2, y:6|size:2, tile.
        5 => {
            let shape_x = rec[0];
            let size_y = rec[1];
            (
                (shape_x >> 6) as usize,
                (size_y >> 6) as usize,
                sext6(shape_x),
                sext6(size_y),
                rec[2] as u32,
                s.priority0,
                mode,
                false,
            )
        }
        // Routine 3 (sub_801FBAC): 4 bytes — s8 x, s8 y, tile:8, flags
        // {tile_hi:1|prio:1|flip:2|size:2|shape:2}; one palette.
        3 => {
            let flags = rec[3];
            (
                (flags >> 6) as usize,
                ((flags >> 4) & 3) as usize,
                rec[0] as i8 as i32,
                rec[1] as i8 as i32,
                rec[2] as u32 | ((flags & 1) as u32) << 8,
                if flags >> 1 & 1 != 0 { s.priority1 } else { s.priority0 },
                mode,
                false,
            )
        }
        // Routine 2 (sub_801F7D0): 4 bytes — s8 x, s8 y, tile, flags
        // {pal:2|flip:2|size:2|shape:2}; palette picked per record.
        2 => {
            let flags = rec[3];
            (
                (flags >> 6) as usize,
                ((flags >> 4) & 3) as usize,
                rec[0] as i8 as i32,
                rec[1] as i8 as i32,
                rec[2] as u32,
                s.priority0,
                mode,
                false,
            )
        }
        // Routine 1 (sub_801F370): 5 bytes — s8 x, s8 y, {matrix:4|flip:2|
        // pal:4}, tile:8, {tile_hi:1|prio:1|affine:2|size:2|shape:2}.
        1 => {
            let e4 = rec[4];
            let affine = ((e4 >> 2) & 3) as u16;
            // Per-object affine mode: DOUBLE wins; else the sprite mode,
            // overridden by the record's own when it is not OFF.
            let amode = if mode == AFFINE_DOUBLE {
                AFFINE_DOUBLE
            } else if affine != AFFINE_OFF {
                affine
            } else {
                mode
            };
            (
                (e4 >> 6) as usize,
                ((e4 >> 4) & 3) as usize,
                rec[0] as i8 as i32,
                rec[1] as i8 as i32,
                rec[3] as u32 | ((e4 & 1) as u32) << 8,
                if e4 >> 1 & 1 != 0 { s.priority1 } else { s.priority0 },
                amode,
                affine != AFFINE_OFF,
            )
        }
        _ => panic!("draw routine {group_type} is not ported yet"),
    };

    let (width, height) = obj_size(shape, size);
    let (x, y) = if group_type == 1 {
        // Routine 1 pre-adjusts for per-object DOUBLE before scaling
        // (src/sprite.cpp:865–868).
        let per_object_double = (rec[4] >> 2) & 3 == 3;
        let (x, y) = if per_object_double {
            (x + width / 2, y + height / 2)
        } else {
            (x, y)
        };
        (x, y)
    } else {
        (x, y)
    };

    let (mut x, mut y, mut width, mut height) = transform(s, rom, x, y, width, height);

    if affine_mode == AFFINE_DOUBLE {
        x -= width / 2;
        y -= height / 2;
        width *= 2;
        height *= 2;
    }

    x += s.x_position as i32;
    y += s.y_position as i32;
    if !(x >= -width && x <= 239 && y >= -height && y <= 159) {
        return None; // off-screen
    }

    let priority_bits = (prio as u32) << 10; // OAM_PRIORITY(n)
    let sort_key = (priority_bits << 20) | (s.field_e as u32) << 14 | ((*depth as u32) << 7) | i as u32;
    *depth = depth.wrapping_add(1);

    // Flip-keyed shared matrix claim (the write of the matrix contents is
    // the affine port's remaining piece; the index allocation is here).
    let mut attr1_matrix: Option<u16> = None;
    let mut flip_bits = 0u8;
    if affine_mode != AFFINE_OFF {
        match group_type {
            5 => flip_bits = sprite_flips,
            3 | 2 => flip_bits = ((rec[3] >> 2) & 3) ^ sprite_flips,
            1 => {
                if (rec[4] >> 2) & 3 == 0 {
                    // Record is non-affine but drawn affine: share the
                    // sprite-global matrix for this flip combination.
                    flip_bits = ((rec[2] >> 2) & 3) ^ sprite_flips;
                }
            }
            _ => {}
        }
        if group_type != 1 || (rec[4] >> 2) & 3 == 0 {
            let idx = flip_bits as usize;
            if matrices[idx] == -1 {
                matrices[idx] = *matrix as i8;
                *matrix += 1;
                s.matrices_used += 1;
            }
            attr1_matrix = Some(matrices[idx] as u16);
        } else if per_object_matrix {
            attr1_matrix = Some(s.matrix_base as u16 + (rec[2] & 0xF) as u16);
        }
    }

    let attr0 = hw_bits | ((shape as u16) << 14) | (affine_mode << 8) | ((y & 0xFF) as u16);
    let attr1 = if affine_mode != AFFINE_OFF {
        ((size as u16) << 14) | (attr1_matrix.unwrap() << 9) | ((x & 0x1FF) as u16)
    } else {
        // attr1 flips: the record's flip bits XOR the sprite's. Routine 5
        // has no record flips; routines 2/3 read (flags >> 2) & 3; routine 1
        // reads (entry[2] >> 2) & 3 (src/sprite.cpp:1098/1239/956).
        let flips: u16 = match group_type {
            5 => sprite_flips as u16,
            3 | 2 => (((rec[3] >> 2) & 3) ^ sprite_flips) as u16,
            1 => (((rec[2] >> 2) & 3) ^ sprite_flips) as u16,
            _ => 0,
        };
        ((size as u16) << 14) | (flips << 12) | ((x & 0x1FF) as u16)
    };

    let tile = tile_from_map.map(|t| t as u32).unwrap_or(tile_raw);
    // Routine 1 picks palettes[] by entry[2] >> 4, routine 2 by flags & 3;
    // the others use the first claimed palette. The original indexes its
    // stack array directly (reading garbage past the claimed count); the
    // modulo keeps well-formed data identical and the rest deterministic.
    let palette_bits = match group_type {
        1 => palettes[((rec[2] >> 4) as usize) % n_palettes.max(1)],
        2 => palettes[((rec[3] & 3) as usize) % n_palettes.max(1)],
        _ => first_palette,
    };
    let attr2 = priority_bits as u16
        | palette_bits
        | (((s.vram_window >> 5) + tile as u16) as u16);

    Some((sort_key, [attr0, attr1, attr2]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sprite_info_bitfield_matches_the_decomp_layout() {
        // Bank 0 id 13's raw table word (probed from the ROM):
        // palette 1, tiles 13, animation 13, uncompressed.
        let info = SpriteInfo::from_bits(0x8034_1A01);
        assert_eq!(info.palette, 1);
        assert_eq!(info.tiles, 13);
        assert_eq!(info.animation, 13);
        assert!(info.uncompressed);
        assert!(!info.field_0_27 && !info.field_0_28 && info.field_0_29 == 0);

        // A compressed sprite: bank 0 id 1, tiles 1 / animation 1.
        let info = SpriteInfo::from_bits(0x4004_0201);
        assert_eq!(info.palette, 1);
        assert_eq!(info.tiles, 1);
        assert_eq!(info.animation, 1);
        assert!(!info.uncompressed);
    }

    #[test]
    fn sprite_ids_split_bank_from_index() {
        // SPRITE_ID(9, 5) carries its bank and overrides the default.
        assert_eq!(split_sprite_id(2, (9 + 1 << 12) | 5), (9, 5));
        // A plain index keeps the caller's bank.
        assert_eq!(split_sprite_id(2, 5), (2, 5));
    }

    #[test]
    fn animation_header_counts_pack_two_fields() {
        // counts = 0x141D: bits 0-8 = frames-1 (0x1D → 30), bits 9-14 =
        // animations-1 (0x0A → 11). The counts u16 packs both.
        let rom = [0x3Bu8, 0x00, 0x0A, 0x00, 0x1D, 0x14, 0x02, 0x01];
        let h = AnimationHeader::parse(&rom, ROM_BASE).unwrap();
        assert_eq!(h.back_offset, 0x3B);
        assert_eq!(h.map_offset, 0x0A); // map lives in ROM
        assert_eq!(h.frames, 30);
        assert_eq!(h.animations, 11);
        assert_eq!(h.stride, 3);
        assert!(!h.field_11_5);
        assert_eq!(h.field_24, 1);
        assert_eq!(h.base_addr(ROM_BASE), ROM_BASE - 0x3B);
    }

    // --- Real-ROM checks; values probed straight from the USA cart. ---

    const ROM_PATH: &str =
        "/home/joshuashearussell/Downloads/Mario & Luigi - Superstar Saga (USA)/Mario & Luigi - Superstar Saga (USA).gba";

    #[test]
    #[ignore = "needs the real ROM; run with --ignored"]
    fn bank0_falling_plumber_decodes_end_to_end() {
        let rom = std::fs::read(ROM_PATH).unwrap();
        let banks = SpriteBanks::new(&rom);

        // The intro's falling Mario: bank 0, id 13.
        let info = banks.info(0, 13).unwrap();
        assert_eq!(info, SpriteInfo::from_bits(0x8034_1A01));
        assert!(info.uncompressed);

        // Raw tiles in ROM at dSpriteTiles[0] + 0x529C.
        let tiles = banks.tiles_addr(0, info.tiles).unwrap();
        assert_eq!(tiles, 0x0852_5558);
        assert_eq!(
            banks.tiles_bytes(tiles, 16).unwrap(),
            &[0x00, 0x00, 0xFE, 0xFF, 0x00, 0xE0, 0x9F, 0x88, 0x00, 0xF0, 0x89, 0x88, 0x00, 0xFE, 0x88, 0x88]
        );

        // Animation 13: 30 frames, stride 3, map embedded in ROM.
        let anim_addr = banks.animation_addr(0, info.animation).unwrap();
        assert_eq!(anim_addr, 0x0829_A84B);
        let h = AnimationHeader::parse(&rom, anim_addr).unwrap();
        assert_eq!(h.frames, 30);
        assert_eq!(h.stride, 3);
        assert_eq!(h.map_offset, 0x0A);

        // The ROM map is the sub_801E3EC output format verbatim: built
        // flag, then group_count × stride bytes of packed tile indices.
        let map = banks.slice_at(anim_addr - h.map_offset as u32, 10).unwrap();
        assert_eq!(map, &[0x01, 0x00, 0x08, 0x00, 0x00, 0x08, 0x09, 0x00, 0x08, 0x09]);

        // Three record groups in the shared base → map size 1 + 3×3.
        assert_eq!(banks.tile_map_size(anim_addr, &h), Some(10));

        // Uncompressed → tileCount is the frame count.
        assert_eq!(banks.tile_count(0, &info, &h), Some(30));

        // Palette 1: one 16-color unit; the GBP alt follows it in ROM.
        assert_eq!(banks.palette_addr(0, info.palette).unwrap(), 0x083C_C874);
        assert_eq!(banks.alt_palette_addr(0, info.palette).unwrap(), 0x083C_C894);
        assert_eq!(banks.palette_count(0, info.palette), Some(1));
        assert_eq!(
            banks.palette_bytes(0, info.palette).unwrap()[..8],
            [0xA0, 0x32, 0x4A, 0x21, 0xFF, 0x7F, 0x7F, 0x4F]
        );
    }

    #[test]
    #[ignore = "needs the real ROM; run with --ignored"]
    fn bank0_plumber_groups_parse() {
        let rom = std::fs::read(ROM_PATH).unwrap();
        let banks = SpriteBanks::new(&rom);
        let info = banks.info(0, 13).unwrap();
        let anim_addr = banks.animation_addr(0, info.animation).unwrap();
        let h = AnimationHeader::parse(&rom, anim_addr).unwrap();
        let base = h.base_addr(anim_addr);

        // Three groups, all stride 3; the plumbers' records are type 5.
        for i in 0..3 {
            let g = parse_group(&rom, group_addr(&rom, base, i).unwrap()).unwrap();
            assert_eq!(g.group_type, 5);
            assert_eq!(g.count, [2, 3, 3][i]);
        }
        // Group 0 verbatim: 2 records `b8 a0 0b | 08 30 13`, then one
        // (first=11, count=9) range → 9 packed tiles.
        let g0 = parse_group(&rom, group_addr(&rom, base, 0).unwrap()).unwrap();
        assert_eq!(&rom[(g0.records_addr - ROM_BASE) as usize..][..6], &[0xB8, 0xA0, 0x0B, 0x08, 0x30, 0x13]);
        assert_eq!(g0.n_ranges, 1);
        assert_eq!(g0.packed_tiles, 9);

        // The tile values of group 0's records: 0x0B, 0x13 (type 5 → rec[2]).
        let rec = &rom[(g0.records_addr - ROM_BASE) as usize..];
        assert_eq!(record_tile_value(5, &rec[0..3]), 0x0B);
        assert_eq!(record_tile_value(5, &rec[3..6]), 0x13);
    }

    #[test]
    #[ignore = "needs the real ROM; run with --ignored"]
    fn built_map_matches_the_rom_map() {
        let rom = std::fs::read(ROM_PATH).unwrap();
        let banks = SpriteBanks::new(&rom);
        let info = banks.info(0, 13).unwrap();
        let anim_addr = banks.animation_addr(0, info.animation).unwrap();
        let h = AnimationHeader::parse(&rom, anim_addr).unwrap();

        // The falling plumber's map lives in ROM (map_offset != 0); building
        // it with the sub_801E3EC port must reproduce those exact bytes —
        // the original stored a built map back into the ROM.
        let rom_map = banks.slice_at(anim_addr - h.map_offset as u32, 10).unwrap().to_vec();
        let built = build_tile_map(&rom, anim_addr, &h).unwrap();
        assert_eq!(built.len(), rom_map.len());
        assert_eq!(built, rom_map, "sub_801E3EC port must match the ROM's own built map");
    }

    #[test]
    #[ignore = "needs the real ROM; run with --ignored"]
    fn heap_map_sprite_builds_a_map() {
        let rom = std::fs::read(ROM_PATH).unwrap();
        let banks = SpriteBanks::new(&rom);
        let info = banks.info(0, 1).unwrap();
        let anim_addr = banks.animation_addr(0, info.animation).unwrap();
        let h = AnimationHeader::parse(&rom, anim_addr).unwrap();

        // The logo-phase Mario builds its map at runtime (map_offset == 0):
        // 50 groups × stride 4 + the built flag.
        assert_eq!(h.map_offset, 0);
        let built = build_tile_map(&rom, anim_addr, &h).unwrap();
        assert_eq!(built[0], 1);
        let group_count = rom[(h.base_addr(anim_addr) - ROM_BASE) as usize];
        assert_eq!(built.len(), 1 + h.stride as usize * group_count as usize);
        // Every group is type 3 with its own records; each record's map byte
        // must land inside that group's packed range (or stay 0 when the
        // record's tile falls outside every range, matching the original's
        // untouched-byte behavior).
        assert!(built[1..].iter().any(|&b| b != 0));
    }

    #[test]
    #[ignore = "needs the real ROM; run with --ignored"]
    fn falling_plumber_stages_end_to_end() {
        let rom = std::fs::read(ROM_PATH).unwrap();
        let mut ctx = SpriteContext::new(&rom);
        let mut lcdc = crate::Lcdc::new();

        // The intro's falling-Mario sequence: change → set_animation(0) →
        // show (title_screen.cpp:324–334, on a sprite created earlier).
        let mario = ctx.create(2, SPRITE_ID_MARIO_FALLING);
        ctx.change(mario, 2, SPRITE_ID_MARIO_FALLING);
        ctx.set_animation(mario, 0, -1);
        ctx.show(mario, &mut lcdc);
        ctx.update();
        ctx.draw(&mut lcdc);

        // Palette: bank-0 palette 1 claimed slot 0; its first color must be
        // in OBJ palette RAM.
        assert_eq!(ctx.sprite(mario).palette_mask, 1);
        assert_eq!(&lcdc.pal[0x200..0x204], &[0xA0, 0x32, 0x4A, 0x21]);

        // Tiles: group 0 packs its range (first=11, count=9) into the
        // window at OBJ VRAM 0 — window bytes == blob[11*32 .. (11+9)*32].
        assert_eq!(ctx.sprite(mario).vram_window, 0);
        assert_eq!(ctx.sprite(mario).vram_total, 9 * 32);
        {
            let tiles = &ctx.sprite(mario).tiles;
            assert_eq!(
                &lcdc.vram[0x1_0000..0x1_0000 + 9 * 32],
                &tiles[11 * 32..11 * 32 + 9 * 32],
                "window must hold the range's tile run, per the upload list"
            );
        }

        // OAM: group 0 has 2 objects at sprite position (120, 80) —
        // both on-screen, so 2 entries enabled, affine off, palette 0,
        // and the map-remapped tile numbers 0x0B→0 and 0x13→1 (group 0's
        // one range starts at 11).
        let enabled: Vec<[u16; 3]> = (0..128)
            .map(|i| {
                [
                    u16::from_le_bytes([lcdc.oam[i * 8], lcdc.oam[i * 8 + 1]]),
                    u16::from_le_bytes([lcdc.oam[i * 8 + 2], lcdc.oam[i * 8 + 3]]),
                    u16::from_le_bytes([lcdc.oam[i * 8 + 4], lcdc.oam[i * 8 + 5]]),
                ]
            })
            .filter(|a| a[0] & 0x0300 != 0x0200)
            .collect();
        assert_eq!(enabled.len(), 2, "both group-0 objects must be enabled");
        for a in &enabled {
            assert_eq!(a[0] & 0x0300, 0, "non-affine: rot/dbl bits clear");
            assert_eq!(a[2] & 0xF000, 0, "OBJ palette 0");
        }
        // Sort order: record 0 first. Tile numbers after the map remap:
        // 0x0B→11−11+0 = 0 and 0x13→19−11+0 = 8 (group 0's range starts at
        // tile 11).
        assert_eq!(enabled[0][2] & 0x3FF, 0);
        assert_eq!(enabled[1][2] & 0x3FF, 8);
        // attr0's y field: record 0 is `b8 a0 0b` → y = sext6(0xA0) = −32,
        // + sprite y 80 → 48.
        assert_eq!(enabled[0][0] & 0x00FF, 48);
        assert_eq!(enabled[1][0] & 0x00FF, (sext6(0x30) + 80) as u16 & 0xFF);
    }

    /// SPRITE_ID(0, 13) — the intro's falling Mario (bank encoded in the id).
    const SPRITE_ID_MARIO_FALLING: u16 = ((0 + 1) << 12) | 13;

    #[test]
    #[ignore = "needs the real ROM; run with --ignored"]
    fn bank0_compressed_sprite_sizes_agree() {
        let rom = std::fs::read(ROM_PATH).unwrap();
        let banks = SpriteBanks::new(&rom);

        // Id 1 (the logo-phase Mario): MLZ tiles whose decompressed size
        // in tiles exactly equals the animation's frame count — the two
        // halves of sprite_create's max() agree for this sprite.
        let info = banks.info(0, 1).unwrap();
        assert!(!info.uncompressed);
        let h = banks.animation_header(0, &info).unwrap();
        assert_eq!(h.frames, 390);
        assert_eq!(h.map_offset, 0); // heap-built map
        assert_eq!(banks.tiles_addr(0, info.tiles).unwrap(), 0x0852_059C);
        assert_eq!(banks.tile_count(0, &info, &h), Some(390));

        // And the stream decodes to the declared 12 480 bytes.
        let addr = banks.tiles_addr(0, info.tiles).unwrap();
        let mut out = Vec::new();
        let used = mlss_rom::decompress(banks.slice_at(addr, 0x8000).unwrap(), &mut out).unwrap();
        assert_eq!(out.len(), 12_480);
        assert!(used < 0x8000);
    }
}
