#ifndef SHIKI_PROVIDERS_H
#define SHIKI_PROVIDERS_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
#define SHIKI_PROVIDER_ABI_VERSION 1u
#define SHIKI_PROVIDER_MAX_INPUTS 8u
#define SHIKI_PROVIDER_OK 0u
#define SHIKI_PROVIDER_ERROR 1u
#define SHIKI_PROVIDER_PANIC 2u
typedef struct { const uint8_t *data; size_t len; } ShikiProviderInput;
typedef struct { uint8_t *data; size_t len; } ShikiProviderBuffer;

uint32_t shiki_provider_v1_abi_version(void);
void shiki_provider_v1_free(ShikiProviderBuffer *out);

/* inputs[0] is the operation name. Count includes it (1 to SHIKI_PROVIDER_MAX_INPUTS). See ADR 0313.
 * Borrow inputs until return. Pass a fresh, disjoint out descriptor.
 * Free each result through this archive. Errors leave out empty. */
typedef uint32_t ShikiProviderCall(const ShikiProviderInput *inputs,
                                  size_t count, ShikiProviderBuffer *out);
ShikiProviderCall shiki_provider_v1_crypto;
ShikiProviderCall shiki_provider_v1_pattern;
ShikiProviderCall shiki_provider_v1_calendar;
ShikiProviderCall shiki_provider_v1_compress;
ShikiProviderCall shiki_provider_v1_raster;
ShikiProviderCall shiki_provider_v1_exact;
ShikiProviderCall shiki_provider_v1_formats;
ShikiProviderCall shiki_provider_v1_binary;
ShikiProviderCall shiki_provider_v1_science;
ShikiProviderCall shiki_provider_v1_unicode;

/* Optional native fast path (ADR 0431). Borrow op and two bigint-le operands.
 * op is add, sub, mul, div, rem or compare. Inputs may alias one another.
 * The initialized dst buffer must be disjoint from the inputs. Return the
 * length of the canonical result in dst (ASCII -1, 0 or 1 for compare).
 * Zero requests fallback to v1. Discard the contents of dst in that case. */
size_t shiki_bigint_binary(const void *op, size_t op_len, const void *a, size_t a_len,
                           const void *b, size_t b_len, void *dst, size_t capacity);

/* Streams that wrap another stream (ADR 0382). A handle keeps only the state
 * of the codec or archive. Several threads may call it at the same time, but
 * all except one get the error "stream busy". */
typedef struct ShikiProviderStream ShikiProviderStream;
typedef struct { const int64_t *data; size_t len; } ShikiProviderInts;

/* What a handle asks of the wrapped stream. `n` is the most bytes to read and
 * `data` the bytes to write. `a` is the offset of READ_AT and the number of
 * the archive entry of both WINDOW operations. */
#define SHIKI_STREAM_READ 0u
#define SHIKI_STREAM_READ_AT 1u
#define SHIKI_STREAM_READ_WINDOW 2u
#define SHIKI_STREAM_WRITE 3u
#define SHIKI_STREAM_WRITE_WINDOW 4u
#define SHIKI_STREAM_FLUSH 5u
/* Return 0 with the bytes read, 1 at the end of the stream, or 2 with an error
 * text in `reply`. They must stay valid until the next call or the return of
 * shiki_provider_v1_stream_call. */
typedef uint32_t ShikiProviderStreamIo(void *context, uint32_t op, int64_t a, size_t n,
                                      ShikiProviderInput data, ShikiProviderInput *reply);
typedef struct { void *context; ShikiProviderStreamIo *call; } ShikiProviderStreamInner;

typedef struct {
    ShikiProviderInput name, data;
    ShikiProviderInts ints;
    int64_t a, b;
    size_t chunk, line;    /* the largest byte read and line */
} ShikiProviderStreamRequest;

/* The kind of a reply. INTS holds int64_t in the byte order of the host. */
#define SHIKI_STREAM_UNIT 0u
#define SHIKI_STREAM_NONE 1u
#define SHIKI_STREAM_BYTES 2u
#define SHIKI_STREAM_TEXT 3u
#define SHIKI_STREAM_INTS 4u
#define SHIKI_STREAM_ERROR 5u
/* Free `error` and `out` with shiki_provider_v1_free after every call. */
uint32_t shiki_provider_v1_stream_open(ShikiProviderInput name, ShikiProviderInput kind,
                                       ShikiProviderInts params, ShikiProviderStream **out,
                                       ShikiProviderBuffer *error);
uint32_t shiki_provider_v1_stream_call(const ShikiProviderStream *stream,
                                       const ShikiProviderStreamRequest *request,
                                       const ShikiProviderStreamInner *inner,
                                       ShikiProviderBuffer *out);
void shiki_provider_v1_stream_drop(ShikiProviderStream *stream);
#ifdef __cplusplus
}
#endif
#endif
