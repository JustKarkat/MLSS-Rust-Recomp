//! ABI definitions and re-exports

pub use crate::cpu::*;
pub use crate::bus::*;
pub use crate::hooks::*;
pub use crate::runtime::*;

// Re-export key functions with C-compatible names
pub use crate::runtime::{
    runtime_dispatch,
    runtime_tick,
    runtime_call_push_return,
    runtime_call_should_return,
    runtime_call_cancel_return,
    runtime_instruction_run_block_boundary,
    runtime_instruction_run_tick,
    runtime_mul_cycles,
    runtime_prefetch_adjust,
    runtime_refill_cycles,
    runtime_msr_cpsr,
    runtime_msr_cpsr_flags,
    runtime_mrs_cpsr,
    runtime_msr_spsr,
    runtime_mrs_spsr,
    runtime_write_user_reg,
    runtime_native_ram_instruction_matches,
    runtime_native_ram_instruction_matches_masked,
    runtime_native_arm_immediate,
    runtime_idle_backedge,
    runtime_trace_enabled,
    runtime_trace_event,
    runtime_register_compiled_guest_instruction_accounting,
    runtime_register_native_image_dependencies,
    runtime_register_native_mp2k_bindings,
    runtime_register_native_ram_templates,
};

// runtime_mem_cycles lives in runtime (it touches the GBA hardware pointer);
// `pub use crate::runtime::*` above already re-exports it.