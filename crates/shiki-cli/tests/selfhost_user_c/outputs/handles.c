#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

/* A stateful potential: create, evaluate, destroy. */
struct potential { double k; };
static int64_t live;

int potential_new(double k, int64_t *out, size_t n) {
    struct potential *p;
    if (k <= 0 || n != 1) return 1;
    p = malloc(sizeof *p);
    if (!p) return 2;
    p->k = k;
    out[0] = (int64_t)(intptr_t)p;
    ++live;
    return 0;
}
int potential_eval(int64_t handle, const double *x, size_t n, double *f,
                   size_t m) {
    const struct potential *p = (const void *)(intptr_t)handle;
    if (!p || n != m) return 3;
    for (size_t i = 0; i < n; ++i) f[i] = -p->k * x[i];
    return 0;
}
int potential_free(int64_t handle) {
    free((void *)(intptr_t)handle);
    --live;
    return 0;
}
int64_t potential_live(void) { return live; }
