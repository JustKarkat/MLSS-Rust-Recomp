#include "runtime_arm.h"

void gf_start_vector(void) {
    uint32_t _blk = 0u;
    if (g_runtime_resume_pc) {
        uint32_t _resume = g_runtime_resume_pc; g_runtime_resume_pc = 0u;
        switch (_resume) {
        case 0x080000C4u:
            (g_runtime_compiled_guest_instructions) += 11u;
            goto L_080000C4;
        case 0x080000C8u:
            (g_runtime_compiled_guest_instructions) += 10u;
            goto L_080000C8;
        case 0x080000CCu:
            (g_runtime_compiled_guest_instructions) += 9u;
            goto L_080000CC;
        case 0x080000D0u:
            (g_runtime_compiled_guest_instructions) += 8u;
            goto L_080000D0;
        case 0x080000D4u:
            (g_runtime_compiled_guest_instructions) += 7u;
            goto L_080000D4;
        case 0x080000D8u:
            (g_runtime_compiled_guest_instructions) += 6u;
            goto L_080000D8;
        case 0x080000DCu:
            (g_runtime_compiled_guest_instructions) += 5u;
            goto L_080000DC;
        case 0x080000E0u:
            (g_runtime_compiled_guest_instructions) += 4u;
            goto L_080000E0;
        case 0x080000E4u:
            (g_runtime_compiled_guest_instructions) += 3u;
            goto L_080000E4;
        case 0x080000E8u:
            (g_runtime_compiled_guest_instructions) += 2u;
            goto L_080000E8;
        case 0x080000ECu:
            (g_runtime_compiled_guest_instructions) += 1u;
            goto L_080000EC;
        default: break;
        }
    }
L_080000C0:
    (g_runtime_compiled_guest_instructions) += 12u;
    g_cpu.R[15] = 0x080000C0u;
    const uint32_t _pend_080000C0 = _blk; _blk = 0u;
    uint32_t _cyc_080000C0 = _pend_080000C0 + 1u + (uint32_t)g_runtime_waits.s32[8];
    uint32_t _r_080000C0 = 0x00000012u;
    g_cpu.R[0] = _r_080000C0;
    g_cpu.R[15] = 0x080000C4u;
    _blk = _cyc_080000C0;
L_080000C4:
    g_cpu.R[15] = 0x080000C4u;
    const uint32_t _pend_080000C4 = _blk; _blk = 0u;
    uint32_t _cyc_080000C4 = _pend_080000C4 + 1u + (uint32_t)g_runtime_waits.s32[8];
    uint32_t _msrv_080000C4 = g_cpu.R[0];
    runtime_msr_cpsr(_msrv_080000C4, 9u);
    g_cpu.R[15] = 0x080000C8u;
    _blk = _cyc_080000C4;
L_080000C8:
    g_cpu.R[15] = 0x080000C8u;
    const uint32_t _pend_080000C8 = _blk; _blk = 0u;
    uint32_t _cyc_080000C8 = _pend_080000C8 + 2u + (uint32_t)g_runtime_waits.n32[8];
    uint32_t _base_080000C8 = 0x080000D0u;
    uint32_t _off_080000C8 = 0x0000002Cu;
    uint32_t _ea_080000C8 = _base_080000C8 + _off_080000C8;
    uint32_t _post_080000C8 = _base_080000C8 + _off_080000C8;
    uint32_t _mc_080000C8 = runtime_mem_cycles(_ea_080000C8, 4u, 0u);
    _cyc_080000C8 += _mc_080000C8;
    _cyc_080000C8 += runtime_prefetch_adjust(_mc_080000C8 + 1u, _ea_080000C8, 0x080000C8u, 0u);
    uint32_t _val_080000C8 = bus_read32(_ea_080000C8);
    g_cpu.R[13] = _val_080000C8;
    g_cpu.R[15] = 0x080000CCu;
    _blk = _cyc_080000C8;
L_080000CC:
    g_cpu.R[15] = 0x080000CCu;
    const uint32_t _pend_080000CC = _blk; _blk = 0u;
    uint32_t _cyc_080000CC = _pend_080000CC + 1u + (uint32_t)g_runtime_waits.s32[8];
    g_cpu.R[15] = 0x080000D0u;
    _blk = _cyc_080000CC;
L_080000D0:
    g_cpu.R[15] = 0x080000D0u;
    const uint32_t _pend_080000D0 = _blk; _blk = 0u;
    uint32_t _cyc_080000D0 = _pend_080000D0 + 1u + (uint32_t)g_runtime_waits.s32[8];
    g_cpu.R[15] = 0x080000D4u;
    _blk = _cyc_080000D0;
L_080000D4:
    g_cpu.R[15] = 0x080000D4u;
    const uint32_t _pend_080000D4 = _blk; _blk = 0u;
    uint32_t _cyc_080000D4 = _pend_080000D4 + 1u + (uint32_t)g_runtime_waits.s32[8];
    g_cpu.R[15] = 0x080000D8u;
    _blk = _cyc_080000D4;
L_080000D8:
    g_cpu.R[15] = 0x080000D8u;
    const uint32_t _pend_080000D8 = _blk; _blk = 0u;
    uint32_t _cyc_080000D8 = _pend_080000D8 + 1u + (uint32_t)g_runtime_waits.s32[8];
    g_cpu.R[15] = 0x080000DCu;
    _blk = _cyc_080000D8;
L_080000DC:
    g_cpu.R[15] = 0x080000DCu;
    const uint32_t _pend_080000DC = _blk; _blk = 0u;
    uint32_t _cyc_080000DC = _pend_080000DC + 1u + (uint32_t)g_runtime_waits.s32[8];
    g_cpu.R[15] = 0x080000E0u;
    _blk = _cyc_080000DC;
L_080000E0:
    g_cpu.R[15] = 0x080000E0u;
    const uint32_t _pend_080000E0 = _blk; _blk = 0u;
    uint32_t _cyc_080000E0 = _pend_080000E0 + 1u + (uint32_t)g_runtime_waits.s32[8];
    g_cpu.R[15] = 0x080000E4u;
    _blk = _cyc_080000E0;
L_080000E4:
    g_cpu.R[15] = 0x080000E4u;
    const uint32_t _pend_080000E4 = _blk; _blk = 0u;
    uint32_t _cyc_080000E4 = _pend_080000E4 + 1u + (uint32_t)g_runtime_waits.s32[8];
    g_cpu.R[15] = 0x080000E8u;
    _blk = _cyc_080000E4;
L_080000E8:
    g_cpu.R[15] = 0x080000E8u;
    const uint32_t _pend_080000E8 = _blk; _blk = 0u;
    uint32_t _cyc_080000E8 = _pend_080000E8 + 1u + (uint32_t)g_runtime_waits.s32[8];
    g_cpu.R[15] = 0x080000ECu;
    _blk = _cyc_080000E8;
L_080000EC:
    g_cpu.R[15] = 0x080000ECu;
    const uint32_t _pend_080000EC = _blk; _blk = 0u;
    uint32_t _cyc_080000EC = _pend_080000EC + 1u + (uint32_t)g_runtime_waits.s32[8];
    runtime_dispatch(0x080000F0u);
}
