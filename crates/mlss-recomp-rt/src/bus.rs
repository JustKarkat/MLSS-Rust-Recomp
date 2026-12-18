//! Memory bus interface
//!
//! `bus_read_u32`-family and `runtime_mem_cycles` live in `runtime.rs` (they
//! need the GBA hardware pointer). This module keeps the pure-Rust inline
//! helpers used by hand-written runtime code.

#[inline(always)]
pub fn bus_read_u32(addr: u32) -> u32 {
    super::runtime::bus_read_u32(addr)
}

#[inline(always)]
pub fn bus_read_u16(addr: u32) -> u16 {
    super::runtime::bus_read_u16(addr)
}

#[inline(always)]
pub fn bus_read_u8(addr: u32) -> u8 {
    super::runtime::bus_read_u8(addr)
}

#[inline(always)]
pub fn bus_write_u32(addr: u32, val: u32) {
    super::runtime::bus_write_u32(addr, val)
}

#[inline(always)]
pub fn bus_write_u16(addr: u32, val: u16) {
    super::runtime::bus_write_u16(addr, val)
}

#[inline(always)]
pub fn bus_write_u8(addr: u32, val: u8) {
    super::runtime::bus_write_u8(addr, val)
}
