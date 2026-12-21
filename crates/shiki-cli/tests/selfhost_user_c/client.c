#include <inttypes.h>
#include <stddef.h>
#include <stdio.h>

int64_t negative(void);
int64_t identity(int64_t);
uint8_t invert(uint8_t);
double total(const double *, size_t, double);
float scale(float, const float *, size_t);
int64_t selected(const int64_t *, size_t, const uint8_t *, size_t);

int main(void) {
    const int64_t xs[] = {-10000000001LL, 12, 10000000043LL};
    const uint8_t flags[] = {1, 0, 1};
    printf("Ok(%" PRId64 ")\n", negative());
    printf("Ok(%" PRId64 ")\n", identity(INT64_MIN));
    printf("Ok(%" PRId64 ")\n", identity(INT64_MAX));
    printf("Ok(%" PRId64 ")\n", identity(-4294967297LL));
    printf("Ok(%s)\n", invert(0) ? "true" : "false");
    printf("Ok(%s)\n", invert(1) ? "true" : "false");
    printf("Ok(%.2f)\n", total((double[]){1.5,2.0}, 2, 0.25));
    printf("Ok(%.1f)\n", total(NULL, 0, -1.5));
    printf("Ok(%.1f)\n", (double)scale(2.0f, (float[]){1.5f,2.25f}, 2));
    printf("Ok(%" PRId64 ")\n", selected(xs, 3, flags, 3));
    return 0;
}
