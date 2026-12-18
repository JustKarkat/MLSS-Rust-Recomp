#!/usr/bin/env python3
"""Parse dispatch_table.cpp and generate Rust dispatch module."""

import re
import sys

dispatch_cpp = sys.argv[1]
output_rs = sys.argv[2]

entries = []
funcs = set()

with open(dispatch_cpp) as f:
    for line in f:
        line = line.strip()
        if not line.startswith('{'):
            continue
        # Parse: {0x080000C0u, 0u, 0u, gf_start_vector},
        m = re.match(r'\{0x([0-9A-Fa-f]+)u,\s*(\d)u,\s*(\d)u,\s*(gf_[a-zA-Z0-9_]+)\}', line)
        if not m:
            continue
        addr = int(m.group(1), 16)
        thumb = int(m.group(2))
        func = m.group(4)
        entries.append((addr, thumb, func))
        funcs.add(func)

# Sort by address for binary search
entries.sort(key=lambda x: (x[0], x[1]))

# Generate Rust code
lines = []
lines.append('//! Auto-generated dispatch table from dispatch_table.cpp')
lines.append('//! DO NOT EDIT MANUALLY')
lines.append('')
lines.append('use crate::cpu::ArmCpuState;')
lines.append('')
lines.append('/// Dispatch table entry: (pc_address, thumb_bit, function_pointer)')
lines.append('#[repr(C)]')
lines.append('pub struct DispatchEntry {')
lines.append('    pub pc: u32,')
lines.append('    pub thumb: u8,')
lines.append('    pub func: unsafe extern "C" fn(),')
lines.append('}')
lines.append('')
lines.append('/// Dispatch table, sorted by (pc, thumb) for binary search')
lines.append('pub static DISPATCH_TABLE: &[DispatchEntry] = &[')

for addr, thumb, func in entries:
    lines.append(f'    DispatchEntry {{ pc: 0x{addr:08X}, thumb: {thumb}, func: {func} }},')

lines.append('];')
lines.append('')
lines.append('/// Look up a function by PC address and thumb bit')
lines.append('pub fn dispatch_lookup(pc: u32) -> Option<unsafe extern "C" fn()> {')
lines.append('    let thumb = (pc & 1) as u8;')
lines.append('    let base = pc & !1u32;')
lines.append('')
lines.append('    // Binary search over dispatch table')
lines.append('    let mut lo = 0usize;')
lines.append('    let mut hi = DISPATCH_TABLE.len();')
lines.append('')
lines.append('    while lo < hi {')
lines.append('        let mid = (lo + hi) / 2;')
lines.append('        let entry = &DISPATCH_TABLE[mid];')
lines.append('')
lines.append('        if entry.pc < base {')
lines.append('            lo = mid + 1;')
lines.append('        } else if entry.pc > base {')
lines.append('            hi = mid;')
lines.append('        } else {')
lines.append('            // Same PC, check thumb bit')
lines.append('            if entry.thumb == thumb {')
lines.append('                return Some(entry.func);')
lines.append('            } else if entry.thumb < thumb {')
lines.append('                lo = mid + 1;')
lines.append('            } else {')
lines.append('                hi = mid;')
lines.append('            }')
lines.append('        }')
lines.append('')
lines.append('    }')
lines.append('')
lines.append('    None')
lines.append('}')
lines.append('')

# Generate extern declarations for all unique functions
lines.append('/// External function declarations for all dispatch targets')
lines.append('extern "C" {')
for func in sorted(funcs):
    lines.append(f'    fn {func}();')
lines.append('}')

with open(output_rs, 'w') as f:
    f.write('\n'.join(lines) + '\n')

print(f'Generated {len(entries)} dispatch entries, {len(funcs)} unique functions')