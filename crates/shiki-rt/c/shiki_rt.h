#ifndef SHIKI_RT_H
#define SHIKI_RT_H
#include <stdint.h>
#include <stddef.h>
#define SHIKI_RT_ABI_VERSION 4u
#if defined(SHIKI_EXPECTED_ABI) && SHIKI_EXPECTED_ABI != SHIKI_RT_ABI_VERSION
#error "Shiki runtime ABI mismatch"
#endif
#define SHIKI_LAYOUT_SLOT_VERSION 4
#define SHIKI_LAYOUT_SLOTS 32
#define SHIKI_LAYOUT_STRIDE 48
#define SHIKI_LAYOUT_KIND 8
#define SHIKI_LAYOUT_BORROWED 12
#define SHIKI_LAYOUT_INNER 16
#define SHIKI_LAYOUT_OWNER 24
#define SHIKI_LAYOUT_PTR 32
#define SHIKI_LAYOUT_LEN 40
#define SHIKI_LAYOUT_H_SIZE 40
#define SHIKI_LAYOUT_H_TAG 8
#define SHIKI_LAYOUT_H_LEN 16
#define SHIKI_LAYOUT_H_DESC 24
#define SHIKI_LAYOUT_FIELDS 32
#define SHIKI_LAYOUT_LANE_WIDTH 40
#define SHIKI_LAYOUT_CAPACITY 64
#define SHIKI_LAYOUT_BUFFER_SIZE 96
#define SHIKI_LAYOUT_DESC_SIZE 24
#define SHIKI_LAYOUT_STORAGE 2
#define SHIKI_LAYOUT_DESC_REFS 3
#define SHIKI_LAYOUT_DESC_ARITY 4
#define SHIKI_LAYOUT_DESC_DEPTH 5
#define SHIKI_LAYOUT_DESC_ALIGN 6
#define SHIKI_LAYOUT_VIEW_SIZE 24
#define SHIKI_LAYOUT_DESC_KINDS 8
#define SHIKI_LAYOUT_TYPED 15
#define SHIKI_LAYOUT_ROWS 16
#define SHIKI_LAYOUT_FIXED_SIZE 64
#define SHIKI_LAYOUT_MAX_ROW 192
#define SHIKI_LAYOUT_TYPED_VALUE 2048
#define SHIKI_LAYOUT_STAGE_ROW 4096
#define SHIKI_LAYOUT_STATIC_DESC 8192
#define SHIKI_LAYOUT_DIRECT_ROW 16384
#define SHIKI_LAYOUT_CTX_SIZE 88
#define SHIKI_LAYOUT_DEPTH_OFFSET 0
#define SHIKI_LAYOUT_LIMIT_OFFSET 4
#define SHIKI_LAYOUT_FRAME_OFFSET 16
#define SHIKI_LAYOUT_CALLERS 80
#define SHIKI_SLOT_VERSION SHIKI_LAYOUT_SLOT_VERSION
#define DEPTH 10000
#define SHIKI_VALUE_DEPTH 100000
#define LIMIT 32
typedef uint32_t U;
typedef struct { U file, start, end; } Span;
typedef struct { U code; Span span; const char *message; size_t len; U frame; } Trap;
typedef struct {
    U depth, limit;
    const U *cancel;
    U frame;
    Trap trap;
    const void *callbacks;
    void *user;
    U *callers;
} Context;

typedef char check_span[sizeof(Span) == 12 ? 1 : -1];
typedef char check_trap[sizeof(Trap) == 40 && offsetof(Trap, message) == 16 &&
                        offsetof(Trap, frame) == 32 ? 1 : -1];
typedef char check_context[sizeof(Context) == SHIKI_LAYOUT_CTX_SIZE && offsetof(Context, cancel) == 8 &&
                           offsetof(Context, frame) == 16 && offsetof(Context, trap) == 24 &&
                           offsetof(Context, user) == 72 ? 1 : -1];
extern const U shiki_program_abi_version;
U shiki_rt_version(void);
U shiki_rt_check_abi(U expected);
#ifdef SHIKI_JIT
#define shiki_rt_trap shiki_jit_trap
#endif
U shiki_rt_trap(Context *, const Trap *);
#endif
