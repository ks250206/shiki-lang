#include <math.h>
#ifndef SHIKI_BOOTSTRAP_NUMBERS
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* Round binary64 to a smaller binary format, including subnormals. */
static double narrow_number(double a, int precision, int emax) {
  if (!isfinite(a) || a == 0) return a;
  int exponent;
  double x = fabs(a);
  frexp(x, &exponent);
  int shift = (exponent < 2-emax ? 2-emax : exponent) - precision;
  double rounded = ldexp(nearbyint(ldexp(x, -shift)), shift);
  return copysign(rounded >= ldexp(1, emax+1) ? INFINITY : rounded, a);
}

static int64_t user_number(U op, int64_t x, int64_t y, int64_t cmp,
                           const void *ptr, size_t len) {
  double a, b, v;
  memcpy(&a, &x, 8);
  memcpy(&b, &y, 8);
  switch (op) {
  case 29: return cmp == 0 ? a == b : cmp == 1 ? a != b : cmp == 2 ? a < b :
                  cmp == 3 ? a <= b : cmp == 4 ? a > b : a >= b;
  case 60: case 61: return x;
  case 62: v = narrow_number(a, 24, 127); break;
  case 63: v = narrow_number(a, 11, 15); break;
  case 64: v = narrow_number(a, 8, 127); break;
  case 65: return !!isinf(a);
  case 66: v = a + b; break;
  case 67: v = a - b; break;
  case 68: v = a * b; break;
  case 69: v = a / b; break;
  case 70: v = fmod(a,b); break;
  case 71: v = -a; break;
  case 72: v = pow(a,b); break;
  case 73: return !!isfinite(a);
  case 74: case 75: {
    if (!len || !ptr || len == SIZE_MAX) return 0;
    char *s = malloc(len+1), *end;
    if (!s) return 0;
    memcpy(s, ptr, len);
    s[len] = 0;
    v = strtod(s, &end);
    int ok = end == s+len && !strchr(" \t\r\n\v\f", s[0]) && !strpbrk(s, "xX(");
    free(s);
    if (op == 75) return ok;
    if (!ok) v = NAN;
    break;
  }
  case 76: v = (double)x; break;
  case 77: return isnan(a) ? 0 : a >= 0x1p63 ? INT64_MAX :
                  a <= -0x1p63 ? INT64_MIN : (int64_t)a;
  case 78: return !!isnan(a);
  case 82: v = fabs(a); break;
  case 83: v = sqrt(a); break;
  case 84: v = floor(a); break;
  case 85: v = ceil(a); break;
  case 86: v = round(a); break;
  case 87: v = trunc(a); break;
  case 88: v = fmin(a,b); break;
  case 89: v = fmax(a,b); break;
  case 90: v = pow(a,(double)y); break;
  case 91: v = atan2(a,b); break;
  case 92: v = hypot(a,b); break;
  case 93: v = sin(a); break;
  case 94: v = cos(a); break;
  case 95: v = tan(a); break;
  case 96: v = asin(a); break;
  case 97: v = acos(a); break;
  case 98: v = atan(a); break;
  case 99: v = exp(a); break;
  case 100: v = log(a); break;
  case 101: v = log10(a); break;
  case 102: v = log2(a); break;
  case 103: v = sinh(a); break;
  case 104: v = cosh(a); break;
  case 105: v = tanh(a); break;
  case 106: v = cbrt(a); break;
  default: return 0;
  }
  memcpy(&x, &v, 8);
  return x;
}

#endif

/* Find the first precision that round-trips, then expand the exponent.
   The longest finite binary64 spelling fits in the caller's 384 bytes. */
static size_t decimal_text(int64_t bits, unsigned char *out, size_t cap, int single, int debug) {
  double a;
  memcpy(&a, &bits, 8);
  if (cap < 384) return 0;
  if (isnan(a)) { memcpy(out, "NaN", 3); return 3; }
  size_t n = 0;
  if (signbit(a)) out[n++] = '-';
  if (isinf(a)) { memcpy(out+n, "inf", 3); return n+3; }
  a = fabs(a);
  char text[40];
  for (int i = 0; i <= 16; ++i) {
    snprintf(text, sizeof text, "%.*e", i, a);
    if (!single) {
      if (strtod(text, NULL) == a) break;
    } else {
      // Rust Display chooses the larger decimal on an exact tie.
      // Also try the upper neighbour at asymmetric power-of-two boundaries.
      char *exponent = strchr(text, 'e');
      int power = atoi(exponent + 1) - i;
      int64_t units = 0;
      for (char *c = text; c < exponent; ++c)
        if (*c != '.') units = 10 * units + (*c - '0');
      char next[40];
      snprintf(next, sizeof next, "%" PRId64 "e%d", units + 1, power);
      double y = strtod(text, NULL), up = strtod(next, NULL);
      int fits = (double)(float)y == a;
      double scaled = power < 0 ? a * pow(10, -power) : a / pow(10, power);
      if ((double)(float)up == a && (!fits || scaled == (double)units + 0.5)) {
        snprintf(text, sizeof text, "%.*e", i, up);
        break;
      }
      if (fits) break;
    }
  }
  char *e = strchr(text, 'e');
  int point = atoi(e+1)+1;
  int digits = 0;
  for (char *c = text; c < e; ++c)
    if (*c != '.') text[digits++] = *c;
  if (debug && a && (point <= -4 || point > 16)) {
    out[n++] = text[0];
    if (digits > 1) out[n++] = '.';
    for (int i = 1; i < digits; ++i) out[n++] = text[i];
    return n + (size_t)snprintf((char *)out+n, cap-n, "e%d", point - 1);
  }
  if (point <= 0) out[n++] = '0';
  for (int i = point < 0 ? point : 0; i < digits || i < point; ++i) {
    if (i == point) out[n++] = '.';
    out[n++] = i >= 0 && i < digits ? text[i] : '0';
  }
  if (debug && digits <= point) { out[n++] = '.'; out[n++] = '0'; }
  return n;
}

/* The public to_fixed prelude checks finiteness and 0..18. Interpolation
   uses the Core primitive directly, with the evaluator's wider limit. */
enum { FIXED_DIGITS = 1024, FIXED_CAP = 1 + 309 + 1 + FIXED_DIGITS + 1 };
static inline size_t fixed_text(int64_t bits, int64_t digits, char *out) {
  double x;
  memcpy(&x, &bits, sizeof x);
  if (digits < 0 || digits > FIXED_DIGITS) return 0;
  if (!isfinite(x))
    return decimal_text(bits, (unsigned char *)out, FIXED_CAP, 0, 0);
  // Round the binary64 directly, including ties to even and signed zero.
  int n = snprintf(out, FIXED_CAP, "%.*f", (int)digits, x);
  if (n < 0 || n >= FIXED_CAP) return 0;
  if (digits) out[n - digits - 1] = '.';
  return (size_t)n;
}

#ifndef SHIKI_BOOTSTRAP_NUMBERS
static size_t user_float_text(int64_t bits, unsigned char *out, size_t cap) {
  return decimal_text(bits, out, cap, 0, 0);
}
#define SHIKI_BOOTSTRAP_NUMBERS user_number
#define SHIKI_BOOTSTRAP_TEXT user_float_text
#endif
