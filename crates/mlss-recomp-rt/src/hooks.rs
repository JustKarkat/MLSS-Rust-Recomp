//! Runtime hooks

/// Function entry hook type
pub type RuntimeFnEntryHook = extern "C" fn(u32);

/// Force interpreter hook type
pub type RuntimeForceInterpHook = extern "C" fn(*mut super::cpu::ArmCpuState, u32, bool) -> bool;

/// MP2K dispatch hook type
pub type RuntimeMp2kDispatchHook = extern "C" fn(u32, u32, u32, u32, u32);

/// Native RAM code source hook type
pub type RuntimeNativeRamCodeSourceHook = extern "C" fn(u32, u32) -> u32;

/// RAM code view hook type
pub type RuntimeRamCodeViewHook = extern "C" fn(u32, u32, u32) -> u32;

/// RAM dispatch hook type
pub type RuntimeRamDispatchHook = extern "C" fn(u32, u32);

/// Bus read override hook type
pub type RuntimeBusReadOverrideHook = extern "C" fn(u32, u32) -> u32;

/// Dispatch observer hook type
pub type RuntimeDispatchObserverHook = extern "C" fn(u32, u32);