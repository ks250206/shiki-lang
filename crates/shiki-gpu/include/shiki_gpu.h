#ifndef SHIKI_GPU_H
#define SHIKI_GPU_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

#define SHIKI_GPU_ABI_VERSION 1
uint32_t shiki_gpu_v1_abi_version(void);
/* Borrow an immutable compiler-generated v1 Core image for this call.
 * The image is data, never source or WGSL. No device handles escape.
 * Returns 0 on success, 1 on failure. Diagnostics go to stderr. */
uint32_t shiki_gpu_v1_run(const uint8_t *image, size_t len, uint32_t json);

#ifdef __cplusplus
}
#endif
#endif
