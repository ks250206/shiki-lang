#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#define API __declspec(dllexport)
#else
#define API
#endif
typedef struct { uint8_t *data; size_t len; } Buffer;

static char *error(const char *message) {
    char *p = malloc(strlen(message) + 1);
    if (!p) abort();
    return strcpy(p, message);
}
static char *copy_buffer(Buffer src, Buffer *out) {
    if (src.len && !src.data) return error("invalid managed buffer");
    uint8_t *p = malloc(src.len ? src.len : 1);
    if (!p) return error("allocation failed");
    if (src.len) memcpy(p, src.data, src.len);
    *out = (Buffer){p, src.len};
    return NULL;
}
API void shiki_free_error(char *p) { free(p); }
API void shiki_free_bytes(Buffer b) { free(b.data); }
API void shiki_cs_free_bytes(Buffer b) { free(b.data); }
API void shiki_cs_free_i64(Buffer b) { free(b.data); }
API void shiki_cs_free_f32(Buffer b) { free(b.data); }
API void shiki_cs_free_f64(Buffer b) { free(b.data); }
API uint8_t shiki_cs_abi(uint32_t version, uint32_t ptr, uint32_t buffer) {
    return version == 1 && ptr == sizeof(void *) && buffer == sizeof(Buffer);
}
