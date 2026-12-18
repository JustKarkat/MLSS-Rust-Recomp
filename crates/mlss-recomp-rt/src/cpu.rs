//! CPU state and ARM helpers — byte-for-byte match with the C ABI
//! (`arm-recomp-core/profiles/armv4t_gba/runtime_arm_types.h`).

/// ARM CPU state (matches C `struct ArmCpuState` exactly).
///
/// Cross-module contract: the compiled guest corpus reads/writes this through
/// the C ABI, so field order and size MUST match the header.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ArmCpuState {
    pub R: [u32; 16],
    pub cpsr: u32,

    // Banked storage. SPSR for User/System is undefined and unused.
    pub banked_sp: [u32; 6],
    pub banked_lr: [u32; 6],
    pub banked_spsr: [u32; 6],

    // R8..R12 have a parallel bank for FIQ. The active values live
    // in R[8..12]; the inactive bank is mirrored here.
    pub r8_12_user: [u32; 5],
    pub r8_12_fiq: [u32; 5],
}

impl Default for ArmCpuState {
    fn default() -> Self {
        Self::new()
    }
}

impl ArmCpuState {
    pub const fn new() -> Self {
        Self {
            R: [0; 16],
            cpsr: 0,
            banked_sp: [0; 6],
            banked_lr: [0; 6],
            banked_spsr: [0; 6],
            r8_12_user: [0; 5],
            r8_12_fiq: [0; 5],
        }
    }

    pub fn cpsr(&self) -> u32 { self.cpsr }
    pub fn set_cpsr(&mut self, v: u32) { self.cpsr = v; }
    /// SPSR of the current mode (bank slot 0 == User/System == unused there).
    pub fn spsr(&self) -> u32 { self.banked_spsr[0] }
    pub fn set_spsr(&mut self, v: u32) { self.banked_spsr[0] = v; }

    pub fn set_nz(&mut self, result: u32) {
        let n = (result & (1 << 31)) != 0;
        let z = result == 0;
        self.cpsr = (self.cpsr & !(0xC000_0000)) | ((n as u32) << 31) | ((z as u32) << 30);
    }

    /// ARM immediate decode
    pub fn arm_immediate(instr: u32, imm: u32) -> u32 {
        let value = (instr & 0xFF) as u32;
        let rotate = ((instr >> 8) & 0xF) as u32 * 2;
        value.rotate_right(rotate) | (imm & 0xFFFFFF00u32)
    }
}

/// ARM state wrapper for compatibility
pub type ArmState = ArmCpuState;

/// CPSR flags
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpsrFlags {
    N = 1 << 31,
    Z = 1 << 30,
    C = 1 << 29,
    V = 1 << 28,
}
