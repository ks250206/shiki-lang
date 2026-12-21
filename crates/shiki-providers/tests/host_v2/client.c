#include "shiki_host_v2.h"
#include <assert.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>

static unsigned freed;

static void dispose(uint8_t *data, uint64_t len) {
    /* A deallocator may reenter the provider. */
    assert(shiki_host_v2_close(0) == SHIKI_HOST_V2_INVALID);
    assert(data && len == 1);
    free(data);
    ++freed;
}

static ShikiHostV2Buffer buffer(uint8_t value) {
    uint8_t *data = malloc(1);
    assert(data);
    *data = value;
    return (ShikiHostV2Buffer){ data, 1, dispose };
}

static void counts(uint64_t created, uint64_t released, uint64_t accepted, uint64_t returned) {
    ShikiHostV2TestCounts c;
    assert(shiki_host_v2_test_counts(&c) == SHIKI_HOST_V2_OK);
    assert(c.created == created && c.released == released);
    assert(c.accepted == accepted && c.returned == returned);
    assert(freed == returned);
}

static void read_byte(ShikiHostV2Handle h, uint32_t status, uint8_t expected) {
    uint8_t dst = 99;
    uint64_t written = 99;
    assert(shiki_host_v2_test_read(h, &dst, 1, &written) == status);
    assert(written == (status == SHIKI_HOST_V2_OK));
    assert(dst == (written ? expected : 99));
}

static uint64_t submit(ShikiHostV2Handle h, uint8_t value) {
    ShikiHostV2Buffer b = buffer(value);
    uint64_t ticket = 0;
    assert(shiki_host_v2_test_submit(h, &b, &ticket) == SHIKI_HOST_V2_OK);
    assert(ticket && !b.data && !b.len && !b.release);
    return ticket;
}

static uint32_t start(uint32_t version, ShikiHostV2Handle *out) {
    *out = 0;
    uint32_t status = shiki_host_v2_check_abi(version);
    if (status != SHIKI_HOST_V2_OK) {
        fprintf(stderr, "Host Provider ABI mismatch: expected %u, got %u\n",
                version, shiki_host_v2_abi_version());
        return status;
    }
    return shiki_host_v2_test_create(0, out);
}

int main(void) {
    ShikiHostV2Handle h = 99;
    assert(start(1, &h) == SHIKI_HOST_V2_VERSION && !h);
    assert(shiki_host_v2_abi_version() == SHIKI_HOST_V2_ABI_VERSION);
    assert(shiki_host_v2_test_create(0, NULL) == SHIKI_HOST_V2_ARGUMENT);
    counts(0, 0, 0, 0);
    h = 99;
    assert(shiki_host_v2_test_create(1, &h) == SHIKI_HOST_V2_FAILED && !h);
    counts(1, 1, 0, 0);

    assert(start(SHIKI_HOST_V2_ABI_VERSION, &h) == SHIKI_HOST_V2_OK && h);
    read_byte(h, SHIKI_HOST_V2_OK, 0);
    read_byte(0, SHIKI_HOST_V2_INVALID, 0);
    read_byte(h ^ (UINT64_C(1) << 32), SHIKI_HOST_V2_INVALID, 0);
    uint64_t n = 99;
    assert(shiki_host_v2_test_read(h, NULL, 1, &n) == SHIKI_HOST_V2_ARGUMENT && !n);
    uint64_t first = submit(h, 42);
    counts(2, 1, 1, 0);
    ShikiHostV2Buffer b = buffer(7);
    uint8_t *original = b.data;
    n = 99;
    assert(shiki_host_v2_test_submit(h, &b, &n) == SHIKI_HOST_V2_BUSY && !n);
    assert(b.data == original && b.len == 1 && b.release == dispose);
    assert(shiki_host_v2_test_complete(h, first) == SHIKI_HOST_V2_OK);
    read_byte(h, SHIKI_HOST_V2_OK, 42);
    assert(shiki_host_v2_test_submit(h, &b, &n) == SHIKI_HOST_V2_OK && n != first);
    assert(shiki_host_v2_cancel(h, first) == SHIKI_HOST_V2_FINISHED);
    assert(shiki_host_v2_cancel(h, n) == SHIKI_HOST_V2_OK);
    assert(shiki_host_v2_test_complete(h, n) == SHIKI_HOST_V2_FINISHED);
    read_byte(h, SHIKI_HOST_V2_OK, 42);
    counts(2, 1, 2, 2);

    n = submit(h, 8);
    assert(shiki_host_v2_close(h) == SHIKI_HOST_V2_OK);
    assert(shiki_host_v2_close(h) == SHIKI_HOST_V2_OK);
    assert(shiki_host_v2_test_complete(h, n) == SHIKI_HOST_V2_CLOSED);
    read_byte(h, SHIKI_HOST_V2_CLOSED, 0);
    counts(2, 1, 3, 3);
    assert(shiki_host_v2_release(h) == SHIKI_HOST_V2_OK);
    assert(shiki_host_v2_release(h) == SHIKI_HOST_V2_INVALID);
    read_byte(h, SHIKI_HOST_V2_INVALID, 0);
    counts(2, 2, 3, 3);

    ShikiHostV2Handle next;
    assert(start(SHIKI_HOST_V2_ABI_VERSION, &next) == SHIKI_HOST_V2_OK && next != h);
    assert(shiki_host_v2_close(h) == SHIKI_HOST_V2_INVALID);
    submit(next, 9);
    assert(shiki_host_v2_release(next) == SHIKI_HOST_V2_OK); /* unwind */
    counts(3, 3, 4, 4);

    /* Exhaust the four-entry fixture. Failed publication rolls back only
     * the new allocation and preserves every other generation. */
    ShikiHostV2Handle live[4];
    for (unsigned i = 0; i < 4; ++i)
        assert(start(SHIKI_HOST_V2_ABI_VERSION, &live[i]) == SHIKI_HOST_V2_OK);
    h = 99;
    assert(shiki_host_v2_test_create(0, &h) == SHIKI_HOST_V2_BUSY && !h);
    counts(8, 4, 4, 4);
    for (unsigned i = 0; i < 4; ++i) {
        read_byte(live[i], SHIKI_HOST_V2_OK, 0);
        assert(shiki_host_v2_close(live[i]) == SHIKI_HOST_V2_OK);
        assert(shiki_host_v2_release(live[i]) == SHIKI_HOST_V2_OK);
    }
    counts(8, 8, 4, 4);

    /* The Rust test compares every field offset, size, alignment and code. */
    struct aligned_buffer { char tag; ShikiHostV2Buffer b; };
    struct aligned_counts { char tag; ShikiHostV2TestCounts c; };
    printf("%zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu\n",
           sizeof(ShikiHostV2Handle), sizeof(ShikiHostV2Buffer), offsetof(struct aligned_buffer, b),
           offsetof(ShikiHostV2Buffer, data), offsetof(ShikiHostV2Buffer, len),
           offsetof(ShikiHostV2Buffer, release), sizeof(ShikiHostV2TestCounts),
           offsetof(struct aligned_counts, c), offsetof(ShikiHostV2TestCounts, created),
           offsetof(ShikiHostV2TestCounts, released), offsetof(ShikiHostV2TestCounts, accepted),
           offsetof(ShikiHostV2TestCounts, returned));
    printf("%u %u %u %u %u %u %u %u %u %u\n", SHIKI_HOST_V2_ABI_VERSION, SHIKI_HOST_V2_OK,
           SHIKI_HOST_V2_VERSION, SHIKI_HOST_V2_ARGUMENT, SHIKI_HOST_V2_INVALID,
           SHIKI_HOST_V2_CLOSED, SHIKI_HOST_V2_BUSY, SHIKI_HOST_V2_FINISHED,
           SHIKI_HOST_V2_DENIED, SHIKI_HOST_V2_FAILED);
    return 0;
}
