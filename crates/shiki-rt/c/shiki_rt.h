#ifndef SHIKI_RT_H
#define SHIKI_RT_H
#include <stdint.h>
#include <stddef.h>
#define SHIKI_RT_ABI_VERSION 3u
#if defined(SHIKI_EXPECTED_ABI) && SHIKI_EXPECTED_ABI != SHIKI_RT_ABI_VERSION
#error "Shiki runtime ABI mismatch"
#endif
#define SHIKI_SLOT_VERSION 3u
#define DEPTH 10000
#define SHIKI_VALUE_DEPTH 100000
#define LIMIT 32
typedef uint32_t U;
typedef struct { U file, start, end; } Span;
typedef struct { U code; Span span; const char *message; size_t len; U frame; } Trap;
typedef struct {
    U depth;
    const U *cancel;
    U frame;
    Trap trap;
    const void *callbacks;
    void *user;
} Context;

typedef char check_span[sizeof(Span) == 12 ? 1 : -1];
typedef char check_trap[sizeof(Trap) == 40 && offsetof(Trap, message) == 16 &&
                        offsetof(Trap, frame) == 32 ? 1 : -1];
typedef char check_context[sizeof(Context) == 80 && offsetof(Context, cancel) == 8 &&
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
