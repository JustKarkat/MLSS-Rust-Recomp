//! The semantic IR: what an instruction *means*, with every ARM7TDMI quirk
//! kept visible instead of normalised away.

/// Instruction set the instruction belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Arm,
    Thumb,
}

impl Kind {
    /// Size of one instruction in bytes.
    pub const fn len(self) -> u32 {
        match self {
            Kind::Arm => 4,
            Kind::Thumb => 2,
        }
    }

    /// Value of `r15` as seen by an instruction at `addr` (the pipeline offset).
    #[inline]
    pub const fn pc_value(self, addr: u32) -> u32 {
        match self {
            Kind::Arm => addr + 8,
            Kind::Thumb => addr + 4,
        }
    }
}

/// Condition field. `Nv` only exists for encodings that borrow the cond field
/// for data (`SWI 0xFFxxxxxx`); it executes as "never".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Cond {
    Eq = 0x0,
    Ne = 0x1,
    Cs = 0x2,
    Cc = 0x3,
    Mi = 0x4,
    Pl = 0x5,
    Vs = 0x6,
    Vc = 0x7,
    Hi = 0x8,
    Ls = 0x9,
    Ge = 0xA,
    Lt = 0xB,
    Gt = 0xC,
    Le = 0xD,
    Al = 0xE,
    Nv = 0xF,
}

impl Cond {
    pub const ALL: [Cond; 16] = [
        Cond::Eq,
        Cond::Ne,
        Cond::Cs,
        Cond::Cc,
        Cond::Mi,
        Cond::Pl,
        Cond::Vs,
        Cond::Vc,
        Cond::Hi,
        Cond::Ls,
        Cond::Ge,
        Cond::Lt,
        Cond::Gt,
        Cond::Le,
        Cond::Al,
        Cond::Nv,
    ];

    pub const fn from_bits(v: u8) -> Cond {
        Cond::ALL[(v & 0xF) as usize]
    }

    pub const fn mnemonic(self) -> &'static str {
        match self {
            Cond::Eq => "eq",
            Cond::Ne => "ne",
            Cond::Cs => "cs",
            Cond::Cc => "cc",
            Cond::Mi => "mi",
            Cond::Pl => "pl",
            Cond::Vs => "vs",
            Cond::Vc => "vc",
            Cond::Hi => "hi",
            Cond::Ls => "ls",
            Cond::Ge => "ge",
            Cond::Lt => "lt",
            Cond::Gt => "gt",
            Cond::Le => "le",
            Cond::Al => "",
            Cond::Nv => "nv",
        }
    }
}

/// Register index (`r0..r15`).
pub type Reg = u8;

/// Data-processing operation (ARM encoding order; also reused for Thumb).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum AluOp {
    And = 0x0,
    Eor = 0x1,
    Sub = 0x2,
    Rsb = 0x3,
    Add = 0x4,
    Adc = 0x5,
    Sbc = 0x6,
    Rsc = 0x7,
    Tst = 0x8,
    Teq = 0x9,
    Cmp = 0xA,
    Cmn = 0xB,
    Orr = 0xC,
    Mov = 0xD,
    Bic = 0xE,
    Mvn = 0xF,
}

const ALU_OPS: [AluOp; 16] = [
    AluOp::And,
    AluOp::Eor,
    AluOp::Sub,
    AluOp::Rsb,
    AluOp::Add,
    AluOp::Adc,
    AluOp::Sbc,
    AluOp::Rsc,
    AluOp::Tst,
    AluOp::Teq,
    AluOp::Cmp,
    AluOp::Cmn,
    AluOp::Orr,
    AluOp::Mov,
    AluOp::Bic,
    AluOp::Mvn,
];

impl AluOp {
    pub const fn from_bits(v: u8) -> AluOp {
        ALU_OPS[(v & 0xF) as usize]
    }

    pub const fn mnemonic(self) -> &'static str {
        match self {
            AluOp::And => "and",
            AluOp::Eor => "eor",
            AluOp::Sub => "sub",
            AluOp::Rsb => "rsb",
            AluOp::Add => "add",
            AluOp::Adc => "adc",
            AluOp::Sbc => "sbc",
            AluOp::Rsc => "rsc",
            AluOp::Tst => "tst",
            AluOp::Teq => "teq",
            AluOp::Cmp => "cmp",
            AluOp::Cmn => "cmn",
            AluOp::Orr => "orr",
            AluOp::Mov => "mov",
            AluOp::Bic => "bic",
            AluOp::Mvn => "mvn",
        }
    }

    /// The four test ops: they only write flags (and double as the v4T
    /// `MRS`/`MSR` encoding space when `Rn` is `r15`).
    pub const fn is_test(self) -> bool {
        matches!(self, AluOp::Tst | AluOp::Teq | AluOp::Cmp | AluOp::Cmn)
    }

    pub const fn is_logical(self) -> bool {
        matches!(
            self,
            AluOp::And | AluOp::Eor | AluOp::Tst | AluOp::Teq | AluOp::Orr | AluOp::Mov | AluOp::Bic | AluOp::Mvn
        )
    }
}

/// Shift type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Shift {
    Lsl = 0,
    Lsr = 1,
    Asr = 2,
    Ror = 3,
}

impl Shift {
    pub const fn from_bits(v: u8) -> Shift {
        [Shift::Lsl, Shift::Lsr, Shift::Asr, Shift::Ror][(v & 3) as usize]
    }

    pub const fn mnemonic(self) -> &'static str {
        match self {
            Shift::Lsl => "lsl",
            Shift::Lsr => "lsr",
            Shift::Asr => "asr",
            Shift::Ror => "ror",
        }
    }
}

/// Shift amount source. For [`Amount::Imm`] the v4T conventions apply in the
/// executor (`LSL #0` = no shift, `LSR #0` = 32, `ASR #0` = 32, `ROR #0` = RRX).
/// For [`Amount::Reg`] a zero register value means "no shift, carry unchanged".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Amount {
    Imm(u8),
    Reg(Reg),
}

/// Flex operand 2 of a data-processing instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op2 {
    /// An immediate, already rotated. Shifter carry-out is the old `C` flag.
    Imm(u32),
    /// A (possibly shifted) register.
    Reg { rm: Reg, ty: Shift, amt: Amount },
}

impl Op2 {
    /// Unshifted register operand.
    pub const fn reg(rm: Reg) -> Op2 {
        Op2::Reg { rm, ty: Shift::Lsl, amt: Amount::Imm(0) }
    }
}

/// Access size. `Word` loads rotate unaligned data on this core.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Size {
    Byte = 0,
    Half = 1,
    Word = 2,
}

/// Offset of a single-register load/store.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Offset {
    /// Unsigned immediate; the `up` flag of [`Xfer`] gives its sign.
    Imm(u32),
    /// Unshifted/scaled register; the `up` flag of [`Xfer`] gives its sign.
    Reg { rm: Reg, ty: Shift, amt: u8 },
}

/// Single-register load/store (`LDR/STR/LDRB/STRB/LDRH/STRH/LDRSB/LDRSH`,
/// and every Thumb load/store format). `rn == 15` means PC-relative; the
/// executor applies the alignment rule of the instruction set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Xfer {
    pub load: bool,
    pub size: Size,
    /// Sign-extend the loaded value (byte or halfword loads only).
    pub sign: bool,
    pub rd: Reg,
    pub rn: Reg,
    pub offset: Offset,
    /// Add (`true`) or subtract (`false`) the offset.
    pub up: bool,
    /// Pre-index (`true`) or post-index (`false`).
    pub pre: bool,
    /// Write the final address back to `rn`.
    pub wb: bool,
}

impl Xfer {
    /// Plain `LDR Rd, [Rn, #imm]` / `STR` (the shape every Thumb format uses).
    pub const fn imm(load: bool, size: Size, rd: Reg, rn: Reg, off: u32) -> Xfer {
        Xfer { load, size, sign: false, rd, rn, offset: Offset::Imm(off), up: true, pre: true, wb: false }
    }
}

/// The semantic content of one instruction. Control-flow targets that depend on
/// the instruction address live in [`Instr::target`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    /// Data processing (`DP<cond>{S} Rd, Rn, Op2`). Also carries Thumb formats
    /// 1-5: every Thumb shift/ALU op is expressible as an ARM data-processing op.
    Dp { op: AluOp, s: bool, rd: Reg, rn: Reg, op2: Op2 },
    /// `MRS Rd, CPSR/SPSR`
    Mrs { spsr: bool, rd: Reg },
    /// `MSR CPSR/SPSR_<mask>, Rm`
    Msr { spsr: bool, mask: u8, rm: Reg },
    /// `MUL`/`MLA`: `rd = rm * rs (+ rn)`
    Mul { acc: bool, s: bool, rd: Reg, rm: Reg, rs: Reg, rn: Reg },
    /// `UMULL/UMLAL/SMULL/SMLAL`: `rdhi:rdlo = rm * rs (+ rdhi:rdlo)`
    MulLong { u: bool, acc: bool, s: bool, rdlo: Reg, rdhi: Reg, rm: Reg, rs: Reg },
    /// `SWP`/`SWPB`
    Swp { byte: bool, rd: Reg, rm: Reg, rn: Reg },
    Xfer(Xfer),
    /// `LDM/STM` (and Thumb `PUSH/POP/STMIA/LDMIA`, which are the same
    /// operation with Thumb timing).
    Block { load: bool, p: bool, u: bool, s: bool, w: bool, rn: Reg, list: u16 },
    /// `B`/`BL` and Thumb `B`. Destination in [`Instr::target`].
    Branch { link: bool },
    /// `BX Rm`
    BranchX { rm: Reg },
    /// First halfword of a Thumb `BL`: `lr = ((pc+4)|1) + off<<12`.
    BlPrefix { off: i32 },
    /// Second halfword of a Thumb `BL`: `target = lr + off<<1`, then
    /// `lr = (pc+2)|1`.
    BlSuffix { off: i32 },
    /// `SWI #n`
    Swi { n: u32 },
    /// Not an ARMv4T instruction (or unpredictable on this core).
    Undefined,
}

/// A decoded instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Instr {
    pub addr: u32,
    pub kind: Kind,
    pub cond: Cond,
    pub op: Op,
    /// Branch destination for [`Op::Branch`], and for a [`Op::BlPrefix`] that
    /// is directly followed by its suffix (for listings). Zero otherwise.
    pub target: u32,
    pub raw: u32,
}

impl Instr {
    /// Length in bytes. A Thumb `BL` prefix reports 2 (the suffix is its own
    /// instruction).
    pub const fn len(&self) -> u32 {
        self.kind.len()
    }

    /// Address of the next sequential instruction.
    pub const fn next_addr(&self) -> u32 {
        self.addr + self.kind.len()
    }

    /// True when executing this instruction can change `pc` by something other
    /// than falling through to the next instruction.
    pub fn may_transfer(&self) -> bool {
        match self.op {
            Op::Branch { .. } | Op::BranchX { .. } | Op::BlSuffix { .. } => true,
            // On ARM7TDMI an empty register list transfers (or loads) r15.
            Op::Dp { rd, .. } | Op::Xfer(Xfer { rd, .. }) => rd == 15,
            Op::Block { load, list, .. } => load && (list & 0x8000 != 0 || list == 0),
            _ => false,
        }
    }

    /// True when this instruction *always* leaves the fall-through path
    /// (an unconditional branch/return), so no later instruction can be reached
    /// from it by falling through.
    pub fn is_unconditional_transfer(&self) -> bool {
        let al = self.kind == Kind::Thumb || self.cond == Cond::Al;
        match self.op {
            Op::Branch { .. } | Op::BranchX { .. } | Op::BlSuffix { .. } => al,
            Op::Dp { rd, .. } | Op::Xfer(Xfer { rd, .. }) => rd == 15 && al,
            Op::Block { load, list, .. } => load && (list & 0x8000 != 0) && al,
            _ => false,
        }
    }

    /// Thumb `BL` suffix halfword (`0xF800..=0xFFFF`).
    pub const fn is_thumb_bl_suffix(hw: u16) -> bool {
        hw & 0xF800 == 0xF800
    }

    /// Thumb `BL` prefix halfword (`0xF000..=0xF7FF`).
    pub const fn is_thumb_bl_prefix(hw: u16) -> bool {
        hw & 0xF800 == 0xF000
    }
}
