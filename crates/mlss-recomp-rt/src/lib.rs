//! mlss-recomp-rt — Rust implementation of the gbarecomp runtime ABI
//! over mlss-gba hardware. Provides the symbols that the
//! c2rust-translated MLSS corpus expects.

pub mod cpu;
pub mod interp;
pub mod bios_hle;
pub mod abi;
pub mod bus;
pub mod hooks;
pub mod runtime;

// Re-export key types for the generated code
pub use cpu::{ArmCpuState, ArmState, CpsrFlags};
pub use abi::*;
pub use bus::*;
pub use hooks::*;
pub use runtime::*;

// Global state (mirrors the C globals in gbarecomp runtime)
#[no_mangle]
pub static mut g_cpu: ArmCpuState = ArmCpuState::new();

#[no_mangle]
pub static mut g_runtime_native_ram_base: u32 = 0;

#[no_mangle]
pub static mut g_runtime_tail_arg: u32 = 0;

#[no_mangle]
pub static mut g_runtime_force_interp_step_active: i32 = 0;

#[no_mangle]
pub static mut g_runtime_bus_read_override: Option<extern "C" fn(u32, u32) -> u32> = None;

#[no_mangle]
pub static mut g_runtime_dispatch_observer: Option<extern "C" fn(u32, u32)> = None;

#[no_mangle]
pub static mut g_runtime_force_interp_hook: Option<extern "C" fn(*mut ArmCpuState, u32, bool) -> bool> = None;

#[no_mangle]
pub static mut g_runtime_mp2k_dispatch_hook: Option<extern "C" fn(u32, u32, u32, u32, u32)> = None;

#[no_mangle]
pub static mut g_runtime_native_ram_code_source: Option<extern "C" fn(u32, u32) -> u32> = None;

#[no_mangle]
pub static mut g_runtime_ram_code_view: Option<extern "C" fn(u32, u32, u32) -> u32> = None;

#[no_mangle]
pub static mut g_runtime_ram_dispatch_hook: Option<extern "C" fn(u32, u32) -> i32> = None;

// Runtime counters
#[no_mangle]
pub static mut g_runtime_compiled_guest_instructions: u64 = 0;

#[no_mangle]
pub static mut g_runtime_cycles: u64 = 0;

#[no_mangle]
pub static mut g_runtime_slow_path: u32 = 0; // C: uint32_t (was `bool`: C writes would overflow into neighbouring statics)

#[no_mangle]
pub static mut g_runtime_resume_pc: u32 = 0;

// Structured-execution trace gate (C: `extern unsigned g_runtime_trace_enabled`)
#[no_mangle]
pub static mut g_runtime_trace_enabled: u32 = 0;

// Call-return ledger eviction counter (C: unsigned long long)
#[no_mangle]
pub static mut g_runtime_call_return_evictions: u64 = 0;

/// GBA bus wait states, read directly by generated code (`RuntimeWaitTable`).
/// Layout MUST match the C header byte-for-byte: u8 arrays n16/s16/n32/s32,
/// then two u32s of prefetch model state.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RuntimeWaitTable {
    pub n16: [u8; 16],
    pub s16: [u8; 16],
    pub n32: [u8; 16],
    pub s32: [u8; 16],
    pub prefetch: u32,
    pub last_prefetched_pc: u32,
}

impl RuntimeWaitTable {
    pub const fn new() -> Self {
        Self {
            n16: [0; 16],
            s16: [0; 16],
            n32: [0; 16],
            s32: [0; 16],
            prefetch: 0,
            last_prefetched_pc: 0,
        }
    }
}

impl Default for RuntimeWaitTable {
    fn default() -> Self {
        Self::new()
    }
}

/// Legacy alias
pub type RuntimeWaits = RuntimeWaitTable;

#[no_mangle]
pub static mut g_runtime_waits: RuntimeWaitTable = RuntimeWaitTable::new();

// Function entry hook
#[no_mangle]
pub static mut g_runtime_fn_entry_hook: Option<extern "C" fn(u32)> = None;

/// HLE SWI hook consulted by `runtime_swi` before SVC-mode entry.
/// None (default) = pure LLE.
#[no_mangle]
pub static mut g_runtime_swi_hle_hook: Option<extern "C" fn(u32) -> i32> = None;

/// Panic hook for the translated corpus: a codegen gap aborts loudly.
#[no_mangle]
pub extern "C" fn runtime_unimplemented_op(op_name: *const std::os::raw::c_char, pc: u32) -> ! {
    // C: void runtime_unimplemented_op(const char* op_name, uint32_t pc)
    let name = if op_name.is_null() {
        std::borrow::Cow::Borrowed("<null>")
    } else {
        unsafe { std::ffi::CStr::from_ptr(op_name) }.to_string_lossy()
    };
    panic!("codegen gap: unimplemented op `{name}` at pc={pc:#010x}");
}
