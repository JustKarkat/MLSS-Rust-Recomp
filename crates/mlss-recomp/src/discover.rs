//! Code discovery: recursive descent through the ROM to separate code from
//! literal pools and data, find function entries, and build basic blocks.
//!
//! GBA code interleaves literal pools with instructions, so linear sweep is
//! useless; recursive descent from roots skips pools naturally. This ROM also
//! keeps ~684 KB of song data *inside* the code section, full of words that
//! look like code addresses, so pointer-derived roots are "candidates" until
//! the code they reach validates:
//!
//! * no undefined instructions,
//! * no overlap with instruction boundaries of already-accepted code,
//! * nothing running off the end of the ROM.
//!
//! Anything reached through a `BL` from accepted code is trusted.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use mlss_arm::{decode_arm, decode_thumb, Cond, Instr, Kind, Op, Op2};

/// A code location plus its instruction set.
pub type Loc = (u32, bool);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum EntryKind {
    Root,
    /// Target of a `BL` from trusted code.
    Called,
    /// Target of a data pointer sitting in a table of such pointers.
    Pointer,
    /// Target of an isolated data pointer.
    PointerSolo,
    /// Target of a `BL` from pointer-derived code.
    CalledByPointer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decoded {
    pub ins: Instr,
    /// 4 for a Thumb `BL` pair, otherwise the instruction length.
    pub len: u32,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub start: Loc,
    /// Address after the last instruction.
    pub end: u32,
    /// Intra-function successors (fall-through + branch targets).
    pub succ: Vec<Loc>,
    /// Unconditional branch straight into another function's entry.
    pub tail: Option<Loc>,
    /// Calls made from this block: (site, callee); callee `None` = indirect.
    pub calls: Vec<(u32, Option<Loc>)>,
}

#[derive(Clone, Debug)]
pub struct Function {
    pub entry: Loc,
    pub blocks: Vec<Block>,
    pub name: String,
}

/// `0x0000` filler (`movs rN, rN` in Thumb, `andeq r0, r0, r0` in ARM).
fn is_degenerate(ins: &Instr) -> bool {
    ins.raw == 0
}

/// Canonical function opening: `push {..., lr}` (Thumb) or the equivalent
/// `stmdb sp!, {..., lr}` (ARM).
fn opens_prologue(d: &Decoded) -> bool {
        matches!(
            d.ins.op,
            Op::Block { load: false, p: true, u: false, s: false, w: true, rn: 13, list }
                if list & (1 << 14) != 0
        )
}

/// A leaf that hands control back to the caller.
fn is_return(ins: &Instr) -> bool {
    match ins.op {
        Op::BranchX { rm } => rm == 14,
        Op::Block { load, list, .. } => load && list & 0x8000 != 0,
        Op::Dp { op: mlss_arm::AluOp::Mov, rd: 15, ref op2, .. } => {
            matches!(op2, Op2::Reg { rm: 14, .. })
        }
        _ => false,
    }
}

/// One root's worth of newly decoded code, before it is accepted.
struct Expansion {
    instrs: BTreeMap<Loc, Decoded>,
    calls: BTreeMap<u32, Option<Loc>>,
    literal_loads: BTreeMap<u32, u32>,
    conflicts: usize,
    undefined: usize,
    ran_off: usize,
    /// Instructions that are the canonical `0x0000` / `movs rN, rN` filler.
    degenerate: usize,
    /// Leaves that return (`bx lr`, `pop {pc}`, `mov pc, lr`, ...).
    returns: usize,
    /// Successors that landed on already-accepted code.
    joins: usize,
}

pub struct Discovery {
    pub base: u32,
    pub rom: Vec<u8>,
    /// Every accepted instruction, keyed by (address, thumb).
    pub instrs: BTreeMap<Loc, Decoded>,
    /// Locations that can be entered directly (function entries), including
    /// rejected pointer candidates (see [`Discovery::is_rejected`]).
    pub entries: BTreeMap<Loc, EntryKind>,
    /// `BL` call sites: site -> callee (None = indirect).
    pub calls: BTreeMap<u32, Option<Loc>>,
    /// `ldr rX, =imm` sites -> address of the literal word.
    pub literal_loads: BTreeMap<u32, u32>,
    /// Pointer candidates that were rejected.
    pub rejected: Vec<Loc>,
    /// Entries reached from a trusted root (not merely via a data pointer).
    pub trusted: BTreeSet<Loc>,
}

impl Discovery {
    pub fn new(base: u32, rom: Vec<u8>) -> Discovery {
        Discovery {
            base,
            rom,
            instrs: BTreeMap::new(),
            entries: BTreeMap::new(),
            calls: BTreeMap::new(),
            literal_loads: BTreeMap::new(),
            rejected: Vec::new(),
            trusted: BTreeSet::new(),
        }
    }

    pub fn read16(&self, addr: u32) -> Option<u16> {
        let off = addr.wrapping_sub(self.base) as usize;
        let b = self.rom.get(off..off + 2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn read32(&self, addr: u32) -> Option<u32> {
        let off = addr.wrapping_sub(self.base) as usize;
        let b = self.rom.get(off..off + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Address of a PC-relative access (`rn == 15`) with the alignment rule of
    /// the instruction set.
    pub fn pc_relative_addr(&self, ins: &Instr, offset: u32) -> u32 {
        match ins.kind {
            Kind::Arm => ins.addr + 8 + offset,
            // Thumb format 6 literal loads align PC down to a multiple of 4.
            Kind::Thumb => ((ins.addr + 4) & !3) + offset,
        }
    }

    /// Decode at `addr`. A Thumb `BL` prefix directly followed by its suffix
    /// is decoded as a single 4-byte `Branch { link: true }`.
    pub fn decode_at(&self, addr: u32, thumb: bool) -> Option<Instr> {
        if thumb {
            let hw = self.read16(addr)?;
            let next = self.read16(addr + 2);
            let mut ins = decode_thumb(addr, hw, next);
            if let Op::BlPrefix { .. } = ins.op {
                if let Some(n) = next.filter(|n| Instr::is_thumb_bl_suffix(*n)) {
                    ins.op = Op::Branch { link: true };
                    ins.raw = hw as u32 | ((n as u32) << 16);
                }
            }
            Some(ins)
        } else {
            Some(decode_arm(addr, self.read32(addr)?))
        }
    }

    /// Successors of an instruction, plus the call it makes (if any). `len`
    /// is the decoded length: a merged Thumb `BL` pair is 4 bytes even though
    /// the instruction set is 2-byte, and the suffix halfword must not leak
    /// in as a fall-through successor.
    pub fn flow(&self, ins: &Instr, len: u32) -> (Vec<Loc>, Option<Option<Loc>>) {
        let thumb = ins.kind == Kind::Thumb;
        let next = (ins.addr + len, thumb);
        let mut succ = vec![next];
        let mut call = None;
        let unconditional = thumb || ins.cond == Cond::Al;
        match ins.op {
            Op::Branch { link } => {
                if link {
                    call = Some(Some((ins.target, thumb)));
                } else if unconditional {
                    succ = vec![(ins.target, thumb)];
                } else {
                    succ.push((ins.target, thumb));
                }
            }
            Op::BlSuffix { .. } => call = Some(None),
            Op::BranchX { .. } => succ.clear(),
            Op::Dp { op, rd, ref op2, .. } if rd == 15 => {
                // `mov pc, #imm` is a direct jump (state kept on v4T).
                match op2 {
                    Op2::Imm(v) if !op.is_test() => succ = vec![(v & !1, thumb)],
                    _ => succ.clear(),
                }
            }
            Op::Xfer(x) if x.load && x.rd == 15 => {
                if x.rn == 15 {
                    if let mlss_arm::Offset::Imm(off) = x.offset {
                        // `ldr pc, =const`: v4T ignores bit 0.
                        match self.read32(self.pc_relative_addr(ins, off)) {
                            Some(v) => succ = vec![(v & !1, thumb)],
                            None => succ.clear(),
                        }
                    } else {
                        succ.clear();
                    }
                } else {
                    succ.clear();
                }
            }
            Op::Block { load, list, .. } if load && (list & 0x8000 != 0 || list == 0) => succ.clear(),
            Op::Undefined => succ.clear(),
            _ => {}
        }
        (succ, call)
    }

    fn in_code_range(&self, addr: u32, thumb: bool, limit: u32) -> bool {
        addr >= self.base + 0xC0 && addr < limit && addr & 1 == 0 && (thumb || addr & 3 == 0)
    }

    /// Does an instruction at `loc` of length `len` disagree with accepted
    /// instruction boundaries?
    fn overlaps(&self, map: &BTreeMap<Loc, Decoded>, loc: Loc, len: u32) -> bool {
        let (addr, thumb) = loc;
        // The other instruction set decoded at the same address.
        if self.instrs.contains_key(&(addr, !thumb)) {
            return true;
        }
        for a in [addr.wrapping_sub(2), addr.wrapping_sub(4)] {
            for m in [&self.instrs, map] {
                if let Some(d) = m.get(&(a, thumb)) {
                    if a.wrapping_add(d.len) > addr {
                        return true;
                    }
                }
            }
        }
        let mut a = addr + 2;
        while a < addr + len {
            for m in [&self.instrs, map] {
                if m.contains_key(&(a, thumb)) {
                    return true;
                }
            }
            a += 2;
        }
        false
    }

    /// Decode everything reachable from `root` that is not already accepted.
    /// Calls are recorded, not followed.
    fn explore(&self, root: Loc, limit: u32) -> Expansion {
        let mut exp = Expansion {
            instrs: BTreeMap::new(),
            calls: BTreeMap::new(),
            literal_loads: BTreeMap::new(),
            conflicts: 0,
            undefined: 0,
            ran_off: 0,
            degenerate: 0,
            returns: 0,
            joins: 0,
        };
        let mut queue: VecDeque<Loc> = VecDeque::new();
        queue.push_back(root);
        while let Some(loc) = queue.pop_front() {
            if self.instrs.contains_key(&loc) {
                exp.joins += 1;
                continue;
            }
            if exp.instrs.contains_key(&loc) {
                continue;
            }
            if !self.in_code_range(loc.0, loc.1, limit) {
                exp.ran_off += 1;
                continue;
            }
            let Some(ins) = self.decode_at(loc.0, loc.1) else {
                exp.ran_off += 1;
                continue;
            };
            let len = if ins.kind == Kind::Thumb && ins.raw > 0xFFFF { 4 } else { ins.kind.len() };
            if self.overlaps(&exp.instrs, loc, len) {
                exp.conflicts += 1;
                if std::env::var_os("MLSS_DISCOVERY_DEBUG").is_some() {
                    eprintln!(
                        "    conflict at 0x{:08X} {} raw=0x{:08X}",
                        loc.0,
                        if loc.1 { "thumb" } else { "arm" },
                        ins.raw
                    );
                }
                continue;
            }
            let (succ, call) = self.flow(&ins, len);
            exp.instrs.insert(loc, Decoded { ins, len });
            if is_degenerate(&ins) {
                exp.degenerate += 1;
            }
            if is_return(&ins) {
                exp.returns += 1;
            }
            if matches!(ins.op, Op::Undefined) {
                exp.undefined += 1;
                continue;
            }
            if let Op::Xfer(x) = ins.op {
                if x.rn == 15 && x.load {
                    if let mlss_arm::Offset::Imm(off) = x.offset {
                        exp.literal_loads.insert(ins.addr, self.pc_relative_addr(&ins, off));
                    }
                }
            }
            if let Some(callee) = call {
                exp.calls.insert(ins.addr, callee);
            }
            for s in succ {
                queue.push_back(s);
            }
        }
        exp
    }

    #[allow(clippy::too_many_arguments)]
    fn accept(
        &mut self,
        root: Loc,
        kind: EntryKind,
        trusted: bool,
        exp: Expansion,
        queue: &mut VecDeque<(Loc, EntryKind, bool)>,
        limit: u32,
    ) {
        for (site, callee) in exp.calls {
            self.calls.insert(site, callee);
            if let Some(c) = callee {
                if self.in_code_range(c.0, c.1, limit) {
                    // Trust never flows out of pointer-derived code.
                    let k = if trusted { EntryKind::Called } else { EntryKind::CalledByPointer };
                    queue.push_back((c, k, trusted));
                }
            }
        }
        self.literal_loads.extend(exp.literal_loads);
        self.instrs.extend(exp.instrs);
        self.entries.insert(root, kind);
        if trusted {
            self.trusted.insert(root);
        }
    }

    /// Discover code. `roots` are trusted; pointer candidates are validated.
    pub fn run(&mut self, code_end: u32, roots: impl IntoIterator<Item = Loc>) {
        let limit = code_end.min(self.base + self.rom.len() as u32);
        let mut queue: VecDeque<(Loc, EntryKind, bool)> =
            roots.into_iter().filter(|r| self.in_code_range(r.0, r.1, limit)).map(|r| (r, EntryKind::Root, true)).collect();
        self.drain(&mut queue, limit);
        if std::env::var_os("MLSS_DISCOVERY_DEBUG").is_some() {
            eprintln!(
                "trusted pass: {} instrs ({} trusted entries), {} calls, {} rejects",
                self.instrs.len(),
                self.trusted.len(),
                self.calls.len(),
                self.rejected.len()
            );
        }
        // a run of such words (a vtable, a callback table) is much stronger
        // evidence than an isolated one.
        for _round in 0..8 {
            let mut lookalike = vec![false; self.rom.len() / 4];
            for off in (0xC0..self.rom.len() - 3).step_by(4) {
                let Some(v) = self.read32(self.base + off as u32) else { continue };
                let thumb = v & 1 != 0;
                if !self.in_code_range(v & !1, thumb, limit) {
                    continue;
                }
                // ARM code is rare in this game; demand a word-aligned pointer.
                if !thumb && v & 3 != 0 {
                    continue;
                }
                lookalike[off / 4] = true;
            }
            let mut queue: VecDeque<(Loc, EntryKind, bool)> = VecDeque::new();
            let n = lookalike.len();
            for w in 0x40..n {
                if !lookalike[w] {
                    continue;
                }
                let addr = self.base + (w * 4) as u32;
                if self.covered(addr) {
                    continue;
                }
                let v = self.read32(addr).unwrap_or(0);
                let target = (v & !1, v & 1 != 0);
                if self.entries.contains_key(&target) || !self.in_code_range(target.0, target.1, limit) {
                    continue;
                }
                let run = (w > 0 && lookalike[w - 1]) || (w + 1 < n && lookalike[w + 1]);
                let kind = if run { EntryKind::Pointer } else { EntryKind::PointerSolo };
                queue.push_back((target, kind, false));
            }
            let before = self.instrs.len();
            self.drain(&mut queue, limit);
            if self.instrs.len() == before {
                break;
            }
        }
    }

    fn drain(&mut self, queue: &mut VecDeque<(Loc, EntryKind, bool)>, limit: u32) {
        while let Some((root, kind, trusted)) = queue.pop_front() {
            if !self.in_code_range(root.0, root.1, limit) {
                continue;
            }
            if self.entries.contains_key(&root) {
                if trusted && !self.trusted.contains(&root) {
                    // Reached by real code after all: upgrade.
                    self.trusted.insert(root);
                    self.entries.insert(root, EntryKind::Called);
                }
                continue;
            }
            let known = self.instrs.contains_key(&root);
            let exp = self.explore(root, limit);
            if trusted && std::env::var_os("MLSS_DISCOVERY_DEBUG").is_some() {
                eprintln!(
                    "  trusted root 0x{:08X} {} kind={:?} instrs={} calls={} conflicts={} undefined={} ran_off={} joins={} returns={}",
                    root.0, if root.1 { "thumb" } else { "arm  " }, kind, exp.instrs.len(), exp.calls.len(),
                    exp.conflicts, exp.undefined, exp.ran_off, exp.joins, exp.returns
                );
            }
            let ok = trusted || self.validate(&exp, kind == EntryKind::PointerSolo);
            if ok {
                self.accept(root, if known { EntryKind::Pointer } else { kind }, trusted, exp, queue, limit);
            } else {
                self.rejected.push(root);
                self.entries.insert(root, kind); // remember, do not retry
            }
        }
    }

    /// Structural validation of pointer-derived code.
    fn validate(&self, exp: &Expansion, solo: bool) -> bool {
        if exp.instrs.is_empty() || exp.conflicts != 0 || exp.undefined != 0 || exp.ran_off != 0 {
            return false;
        }
        let total = exp.instrs.len();
        if exp.degenerate * 20 > total {
            return false;
        }
        let known_calls = exp.calls.values().filter(|c| matches!(c, Some(t) if self.entries.contains_key(t))).count();
        let strong = exp.returns + known_calls;
        if solo {
            // An isolated look-alike word must either open with a canonical
            // prologue or otherwise look like a real routine.
            let first = exp.instrs.values().next().expect("nonempty");
            return (strong > 0 && total >= 2) || opens_prologue(first);
        }
        strong + exp.joins > 0
    }

    fn covered(&self, addr: u32) -> bool {
        for ((a, _), d) in self.instrs.range(((addr.saturating_sub(6), false)..=(addr, true))) {
            if *a <= addr && a.wrapping_add(d.len) > addr {
                return true;
            }
        }
        false
    }

    /// True if `loc` is an entry that was rejected as a pointer candidate.
    pub fn is_rejected(&self, loc: Loc) -> bool {
        self.rejected.contains(&loc)
    }

    /// Split the accepted instructions into basic blocks, then group blocks
    /// into functions by following everything except calls and tail branches.
    pub fn functions(&self) -> Vec<Function> {
        let mut starts: BTreeSet<Loc> = self
            .entries
            .keys()
            .copied()
            .filter(|l| !self.is_rejected(*l))
            .collect();
        for (loc, d) in &self.instrs {
            let (succ, call) = self.flow(&d.ins, d.len);
            if call.is_some() || d.ins.may_transfer() {
                starts.extend(succ);
                starts.insert((d.ins.next_addr(), loc.1));
            }
        }

        let locs: Vec<Loc> = self.instrs.keys().copied().collect();
        let blocks = Self::build_blocks(self, &locs, &starts);

        let mut funcs: Vec<Function> = Vec::new();
        for (&entry, _) in &self.entries {
            if self.is_rejected(entry) {
                continue;
            }
            let mut seen: BTreeSet<Loc> = BTreeSet::new();
            let mut queue: VecDeque<Loc> = VecDeque::new();
            queue.push_back(entry);
            while let Some(l) = queue.pop_front() {
                if !seen.insert(l) {
                    continue;
                }
                if let Some(b) = blocks.get(&l) {
                    queue.extend(b.succ.iter().copied());
                }
            }
            let mut fblocks: Vec<Block> = seen.iter().filter_map(|l| blocks.get(l).cloned()).collect();
            fblocks.sort_by_key(|b| b.start);
            funcs.push(Function {
                entry,
                blocks: fblocks,
                name: format!("sub_{:08X}", entry.0),
            });
        }
        funcs.sort_by_key(|f| f.entry);
        funcs
    }

    fn build_blocks(&self, locs: &[Loc], starts: &BTreeSet<Loc>) -> BTreeMap<Loc, Block> {
        let mut blocks: BTreeMap<Loc, Block> = BTreeMap::new();
        let mut i = 0;
        while i < locs.len() {
            let start = locs[i];
            let thumb = start.1;
            let mut j = i;
            let mut end;
            let mut succ: Vec<Loc> = Vec::new();
            let mut tail = None;
            let mut calls = Vec::new();
            loop {
                let loc = locs[j];
                let d = &self.instrs[&loc];
                end = loc.0 + d.len;
                let (s, call) = self.flow(&d.ins, d.len);
                if let Some(c) = call {
                    calls.push((loc.0, c));
                }
                let transfer = d.ins.may_transfer() || matches!(d.ins.op, Op::Undefined);
                if transfer {
                    let unconditional = thumb || d.ins.cond == Cond::Al;
                    match d.ins.op {
                        // An unconditional branch to another entry is a tail call.
                        Op::Branch { link: false } if unconditional => {
                            let t = (d.ins.target, thumb);
                            if self.entries.contains_key(&t) {
                                tail = Some(t);
                            } else {
                                succ.push(t);
                            }
                        }
                        // A direct jump through a literal to another entry.
                        _ if s.len() == 1 && s[0].0 != d.ins.next_addr() => {
                            let t = s[0];
                            if self.entries.contains_key(&t) {
                                tail = Some(t);
                            } else {
                                succ.push(t);
                            }
                        }
                        _ => succ.extend(s),
                    }
                    break;
                }
                j += 1;
                if j >= locs.len() {
                    break;
                }
                let next_loc = locs[j];
                if next_loc != (end, thumb) || starts.contains(&next_loc) {
                    break;
                }
            }
            blocks.insert(start, Block { start, end, succ, tail, calls });
            i = j + 1;
        }
        blocks
    }
}
