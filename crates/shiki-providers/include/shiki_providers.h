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
#ifdef __cplusplus
}
#endif
#endif
