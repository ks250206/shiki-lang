#include <stdint.h>
#include <stddef.h>

int64_t negative(void) { return INT64_MIN; }
int64_t trace(void) { return 137; }
int64_t depth(int64_t n) { return 2 * n; }
int64_t identity(int64_t n) { return n; }
uint8_t invert(uint8_t b) { return !b; }
uint8_t bad_bool(void) { return UINT8_MAX; }
double total(const double *xs, size_t n, double bias) {
    for (size_t i = 0; i < n; ++i) bias += xs[i];
    return bias;
}
float scale(float k, const float *xs, size_t n) {
    return n ? k * xs[n-1] : 0;
}
int64_t selected(const int64_t *xs, size_t n, const uint8_t *flags, size_t m) {
    int64_t sum = 0;
    for (size_t i = 0; i < n && i < m; ++i) if (flags[i]) sum += xs[i];
    return sum;
}
