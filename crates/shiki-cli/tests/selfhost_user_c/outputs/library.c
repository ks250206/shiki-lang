#include <math.h>
#include <stddef.h>
#include <stdint.h>

/* The conventional shape of a numeric library entry point. */
int forces(const double *x, size_t n, double *out, size_t m) {
    if (m != n) return 3;
    for (size_t i = 0; i < n; ++i) out[i] = -2.0 * x[i];
    return 0;
}
int fused(const double *a, size_t n, const double *b, size_t m, double k,
          double *out, size_t len) {
    if (n != m || n != len) return -7;
    for (size_t i = 0; i < n; ++i) out[i] = a[i] * k + b[i];
    return 0;
}
/* Eight scalars of every kind, all in registers on arm64. */
double mixed(int a, double b, uint8_t c, float d, int64_t e, int f, double g,
             int h) {
    return a + 10 * b + 100.0 * c + 1000.0 * d + 1e4 * (double)e + 1e5 * f +
           1e6 * g + 1e7 * h;
}
/* The arrays fill x0 to x7 on arm64, so the scalars go to the stack. Apple
 * packs them at offsets 0, 4, 8 and 12. Elsewhere each has eight bytes. */
int64_t packed(const double *a, size_t na, const int64_t *b, size_t nb,
               const float *c, size_t nc, const uint8_t *d, size_t nd,
               uint8_t p, int q, uint8_t r, int s) {
    if (na != 1 || nb != 2 || nc != 3 || nd != 4) return -1;
    if (a[0] != 0.5 || b[1] != -2 || c[2] != 2.5f || !d[3]) return -2;
    if (p > 1 || r > 1) return -3;
    return p + 2 * r + 10 * (int64_t)q + 10000 * (int64_t)s;
}
/* Eight Shiki parameters, sixteen C arguments. */
int arrays(const int64_t *a, size_t na, const double *b, size_t nb,
           const float *c, size_t nc, const uint8_t *d, size_t nd,
           int64_t *oa, size_t ma, double *ob, size_t mb, float *oc, size_t mc,
           uint8_t *od, size_t md) {
    if (na != ma || nb != mb || nc != mc || nd != md) return 1;
    for (size_t i = 0; i < na; ++i) oa[i] = a[na - 1 - i];
    for (size_t i = 0; i < nb; ++i) ob[i] = b[i] / 2;
    for (size_t i = 0; i < nc; ++i) oc[i] = c[i] * 3;
    for (size_t i = 0; i < nd; ++i) od[i] = !d[i];
    return 0;
}
/* Writes nothing: the caller sees the initial contents. */
int untouched(double *out, size_t m, uint8_t *flags, size_t n) {
    for (size_t i = 0; i < m; ++i)
        if (out[i] != 0 || signbit(out[i])) return 1;
    for (size_t i = 0; i < n; ++i)
        if (flags[i]) return 2;
    return 0;
}
int bad_flags(uint8_t *out, size_t n) {
    if (n) out[n - 1] = 2;
    return 0;
}
int negate(int n) { return n == INT32_MIN ? n : -n; }
/* Breaks the promise of const. The caller must not notice. */
int scribble(const double *x, size_t n, double *out, size_t m) {
    double *w = (double *)x;
    for (size_t i = 0; i < n; ++i) w[i] = -1;
    for (size_t i = 0; i < m; ++i) out[i] = i < n ? w[i] : 0;
    return 0;
}
int64_t lengths(const double *x, size_t n, double *out, size_t m) {
    (void)x;
    (void)out;
    return (int64_t)(1000 * n + m);
}
