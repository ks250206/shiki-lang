// Binary64 differential probe for abi_boundaries.rs. Each line carries the
// input bits and the native Display, tensor Debug and quantity spellings.
#include <assert.h>
#include <float.h>
#include <inttypes.h>
#include <stdlib.h>
#include <string.h>

typedef uint32_t U;
typedef struct Counts Counts;
static void *rt_malloc(Counts *c, size_t n) { (void)c; return malloc(n); }
static void rt_copy(Counts *c, void *d, const void *s, size_t n) { (void)c; memcpy(d, s, n); }
#include "../c/numbers.c"

static void probe(uint64_t bits) {
  int64_t word;
  memcpy(&word, &bits, sizeof word);
  unsigned char buf[384];
  printf("%016" PRIx64, bits);
  for (int mode = 0; mode < 3; ++mode) {
    size_t n = mode ? decimal_text(word, buf, sizeof buf, tensor_format("Tensor[F64,"), mode)
                    : user_float_text(word, buf, sizeof buf);
    assert(n && n < sizeof buf);
    putchar(' ');
    fwrite(buf, 1, n, stdout);
  }
  putchar('\n');
}

static void neighbors(double x) {
  for (int sign = 0; sign < 2; ++sign) {
    double v = sign ? -x : x;
    probe(fmBits(nextafter(v, -INFINITY)));
    probe(fmBits(v));
    probe(fmBits(nextafter(v, INFINITY)));
  }
}

int main(int argc, char **argv) {
  unsigned char guard[383] = {42};
  assert(!user_float_text(0, guard, sizeof guard) && guard[0] == 42);
  for (uint64_t sign = 0; sign < 2; ++sign) {
    probe((sign << 63) | UINT64_C(0x7ff0000000000000));
    probe((sign << 63) | UINT64_C(0x7ff0000000000001));
    probe((sign << 63) | UINT64_C(0x7ff8000000000000));
    probe((sign << 63) | UINT64_C(0x7fffffffffffffff));
  }
  neighbors(0.0);
  neighbors(DBL_MIN);
  neighbors(DBL_MAX);
  for (int q = -1074; q <= 1023; ++q) neighbors(ldexp(1.0, q));
  for (int k = -324; k <= 308; ++k) {
    char text[16];
    snprintf(text, sizeof text, "1e%d", k);
    neighbors(strtod(text, NULL));
  }
  // .25 and .75 halfway between tenths at binary spacings of .125 and .25.
  // Exercise both even and odd last retained digits and binary endpoints.
  for (int i = 0; i < 64; ++i) {
    neighbors(0x1p49 + i + 0.25);
    neighbors(0x1p49 + i + 0.75);
    neighbors(0x1p50 + i + 0.25);
    neighbors(0x1p50 + i + 0.75);
  }
  uint64_t state = UINT64_C(0x123456789abcdef0);
  unsigned long count = argc == 2 ? strtoul(argv[1], NULL, 10) : 10000;
  for (unsigned long i = 0; i < count; ++i) {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    probe(state);
  }
  return ferror(stdout);
}
