#include <stdint.h>
#include <stdbool.h>

// Core types from the decompiled source
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef signed char s8;
typedef signed short s16;
typedef signed int s32;

// CPU state (from ArmCpuState)
typedef struct {
    uint32_t R[16];
    uint32_t cpsr;
    uint32_t spsr[6];
    uint32_t banked_sp[6];
    uint32_t banked_lr[6];
    uint32_t banked_spsr[6];
    uint32_t fiq_r8, fiq_r9, fiq_r10, fiq_r11, fiq_r12;
} ArmCpuState;

// Runtime state
typedef struct {
    uint16_t s16[16];
    uint16_t n16[16];
} RuntimeWaits;

// Function declarations from the decompiled source
void runtime_dispatch(uint32_t target_pc);
void runtime_tick(uint32_t cycles);
void runtime_call_push_return(uint32_t return_pc);
bool runtime_call_should_return(uint32_t return_pc);
void runtime_call_cancel_return(uint32_t return_pc);
bool runtime_instruction_run_block_boundary(uint32_t block_cycles, uint64_t *instr_count, uint32_t cycles);
uint32_t runtime_instruction_run_tick(uint32_t cycles);
uint32_t runtime_mem_cycles(uint32_t addr, uint32_t size, uint32_t is_write);
uint32_t runtime_mul_cycles(uint32_t mul_op, uint32_t mul_res);
uint32_t runtime_prefetch_adjust(uint32_t cycles, uint32_t addr, uint32_t pc, uint32_t is_sequential);
uint32_t runtime_refill_cycles(uint32_t cycles);
void runtime_msr_cpsr(uint32_t cpsr);
uint32_t runtime_mrs_cpsr(void);
void runtime_msr_spsr(uint32_t spsr);
uint32_t runtime_mrs_spsr(void);
void runtime_write_user_reg(uint32_t reg, uint32_t value);
bool runtime_native_ram_instruction_matches(uint32_t ram_base, uint32_t opcode, uint32_t size);
bool runtime_native_ram_instruction_matches_masked(uint32_t ram_base, uint32_t opcode, uint32_t mask, uint32_t size);
uint32_t runtime_native_arm_immediate(uint32_t instr, uint32_t imm);
bool runtime_idle_backedge(uint32_t pc);
bool runtime_trace_enabled(void);
void runtime_trace_event(uint32_t kind, uint32_t pc, uint32_t arg1, uint32_t arg2, uint32_t arg3);
void runtime_register_compiled_guest_instruction_accounting(void);
void runtime_register_native_image_dependencies(void);
void runtime_register_native_mp2k_bindings(void);
void runtime_register_native_ram_templates(void);

bool arm_cond_passes(uint32_t cond);
void arm_set_nz(uint32_t result);
void arm_set_nzcv_add(uint32_t a, uint32_t b, uint32_t result);
void arm_set_nzcv_adc(uint32_t a, uint32_t b, uint32_t result);
void arm_set_nzcv_sub(uint32_t a, uint32_t b, uint32_t result);
void arm_set_nzcv_logic(uint32_t result);
uint32_t arm_immediate(uint32_t instr, uint32_t imm);
uint32_t cpsr_c(void);

// Global state
extern struct ArmCpuState g_cpu;
extern uint32_t g_runtime_native_ram_base;
extern uint32_t g_runtime_tail_arg;
extern int g_runtime_force_interp_step_active;
extern uint64_t g_runtime_compiled_guest_instructions;
extern uint64_t g_runtime_cycles;
extern bool g_runtime_slow_path;
extern uint32_t g_runtime_resume_pc;
extern uint32_t g_runtime_fn_entry_hook;
extern uint32_t g_runtime_tail_arg;
extern uint32_t g_runtime_native_ram_base;
extern int g_runtime_force_interp_step_active;
