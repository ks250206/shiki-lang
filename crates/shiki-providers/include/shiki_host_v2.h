#ifndef SHIKI_HOST_V2_H
#define SHIKI_HOST_V2_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

/* Native C ABI, ADR 0349. Check the version before any resource call. */
#define SHIKI_HOST_V2_ABI_VERSION 2u
#define SHIKI_HOST_V2_OK 0u
#define SHIKI_HOST_V2_VERSION 1u
#define SHIKI_HOST_V2_ARGUMENT 2u
#define SHIKI_HOST_V2_INVALID 3u
#define SHIKI_HOST_V2_CLOSED 4u
#define SHIKI_HOST_V2_BUSY 5u
#define SHIKI_HOST_V2_FINISHED 6u
#define SHIKI_HOST_V2_DENIED 7u
#define SHIKI_HOST_V2_FAILED 8u

typedef uint64_t ShikiHostV2Handle; /* opaque, zero is never valid */
typedef struct {
    uint8_t *data;
    uint64_t len;
    void (*release)(uint8_t *, uint64_t);
} ShikiHostV2Buffer;

uint32_t shiki_host_v2_abi_version(void);
uint32_t shiki_host_v2_check_abi(uint32_t expected);
/* Close is idempotent. Release consumes the sole ownership token, even
 * without close. Both retire pending work before reclaiming its buffer. */
uint32_t shiki_host_v2_close(ShikiHostV2Handle handle);
uint32_t shiki_host_v2_release(ShikiHostV2Handle handle);
uint32_t shiki_host_v2_cancel(ShikiHostV2Handle handle, uint64_t ticket);

/* Conformance fixture only. Fresh, disjoint scalar/struct outs are zero
 * on error. A null out is rejected. No borrowed pointer survives return. */
typedef struct {
    uint64_t created, released, accepted, returned;
} ShikiHostV2TestCounts;
uint32_t shiki_host_v2_test_counts(ShikiHostV2TestCounts *out);
uint32_t shiki_host_v2_test_create(uint32_t fail_after_init, ShikiHostV2Handle *out);
/* Borrow dst[0..capacity] exclusively. Success writes one byte, initially
 * zero, then the first byte from the last completed submission. */
uint32_t shiki_host_v2_test_read(ShikiHostV2Handle handle, uint8_t *dst,
                                 uint64_t capacity, uint64_t *written);
/* Success moves a nonempty allocation, clears *buffer and issues a ticket.
 * On failure the caller still owns *buffer, unchanged. release(data,len)
 * must be callable on any thread, exactly once, without unwinding. */
uint32_t shiki_host_v2_test_submit(ShikiHostV2Handle handle,
                                   ShikiHostV2Buffer *buffer, uint64_t *ticket);
uint32_t shiki_host_v2_test_complete(ShikiHostV2Handle handle, uint64_t ticket);

#ifdef __cplusplus
}
#endif
#endif
