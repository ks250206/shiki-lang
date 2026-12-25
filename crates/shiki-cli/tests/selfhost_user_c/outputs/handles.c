#define _POSIX_C_SOURCE 200809L
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <time.h>

/* A stateful potential: create, evaluate, destroy. */
struct potential { double k; };
static int64_t live, evals;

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
    ++evals;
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
int64_t potential_evals(void) { return evals; }

/* Outlast a deadline of 5 ms. C cannot be interrupted. */
static void work(void) {
    struct timespec t = {0, 20 * 1000 * 1000};
    nanosleep(&t, NULL);
}
int potential_slow_new(double k, int64_t *out, size_t n) {
    work();
    return potential_new(k, out, n);
}
int potential_slow_free(int64_t handle) {
    work();
    return potential_free(handle);
}
