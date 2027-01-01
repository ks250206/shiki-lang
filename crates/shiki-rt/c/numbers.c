#include <float.h>
#include <math.h>
#ifdef SHIKI_BOOTSTRAP_NUMBERS
#define SHIKI_COMPILER_NUMBERS
#define rt_number(counts, ...) SHIKI_BOOTSTRAP_NUMBERS(__VA_ARGS__)
#else
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// C99 port of backend/javascript/fmath.mjs and fmath.rs (ADR 0135).
// Keep their evaluation order even on machines with fused multiply-add.
// Copyright (C) 1993, 2004 by Sun Microsystems, Inc. All rights reserved.
// Developed at SunPro, a Sun Microsystems, Inc. business. Permission to use,
// copy, modify, and distribute this software is freely granted, provided
// that this notice is preserved.
#if defined(__clang__)
#pragma STDC FP_CONTRACT OFF
#elif defined(__GNUC__)
#pragma GCC optimize("fp-contract=off")
#elif defined(_MSC_VER)
#pragma float_control(precise, on)
#endif
static uint64_t fmBits(double x) {
  uint64_t b;
  memcpy(&b, &x, 8);
  return b;
}
static uint32_t fmHi(double x) { return fmBits(x) >> 32; }
static uint32_t fmLo(double x) { return (uint32_t)fmBits(x); }
static double fmWords(uint32_t hi, uint32_t lo) {
  uint64_t b = ((uint64_t)hi << 32) | lo;
  double x;
  memcpy(&x, &b, 8);
  return x;
}
static double fmWithHi(double x, uint32_t h) { return fmWords(h, fmLo(x)); }
static double fmWithLo(double x, uint32_t l) { return fmWords(fmHi(x), l); }
typedef struct {
  int n;
  double hi, lo;
} FmAngle;
typedef struct {
  double hi, lo;
} FmSquare;
typedef struct {
  double k, f, hfsq, s, r;
  int special;
} FmLog;
static double fmScalbn(double x, int n) {
  const double x1p1023 = fmWords(0x7fe00000, 0), x1p53 = fmWords(0x43400000, 0),
               x1p_1022 = fmWords(0x00100000, 0);
  double y = x;
  if (n > 1023) {
    y *= x1p1023;
    n -= 1023;
    if (n > 1023) {
      y *= x1p1023;
      n -= 1023;
      if (n > 1023)
        n = 1023;
    }
  } else if (n < -1022) {
    y *= x1p_1022 * x1p53;
    n += 1022 - 53;
    if (n < -1022) {
      y *= x1p_1022 * x1p53;
      n += 1022 - 53;
      if (n < -1022)
        n = -1022;
    }
  }
  return y * fmWords((0x3ff + n) << 20, 0);
}

static double fmCbrt(double x) {
  const uint32_t B1 = 715094163, B2 = 696219795;
  const double P0 = 1.87595182427177009643, P1 = -1.88497979543377169875,
               P2 = 1.621429720105354466140, P3 = -0.758397934778766047437,
               P4 = 0.145996192886612446982;
  uint32_t h = fmHi(x);
  uint32_t hx = h & 0x7fffffff;
  if (hx >= 0x7ff00000)
    return x + x;
  if (hx < 0x00100000) {
    const double t = x * fmWords(0x43500000, 0);
    h = fmHi(t);
    hx = h & 0x7fffffff;
    if (hx == 0)
      return x;
    hx = hx / 3 + B2;
  } else {
    hx = hx / 3 + B1;
  }
  double t = fmWords((h & 0x80000000) | hx, 0);
  double r = (t * t) * (t / x);
  t = t * ((P0 + r * (P1 + r * P2)) + ((r * r) * r) * (P3 + r * P4));
  // Round t to 34 significant bits: add 2^31 to the 64-bit pattern, then
  // clear the low 30 bits.
  uint32_t th = fmHi(t);
  uint64_t tl = (uint64_t)fmLo(t) + 0x80000000;
  if (tl > 0xffffffff) {
    tl -= 0x100000000;
    th = (th + 1);
  }
  t = fmWords(th, tl & 0xc0000000);
  const double s = t * t;
  r = x / s;
  const double w = t + t;
  r = (r - t) / (w + r);
  return t + t * r;
}

static double fmKSin(double x, double y, int iy) {
  const double S1 = -1.66666666666666324348e-01,
               S2 = 8.33333333332248946124e-03,
               S3 = -1.98412698298579493134e-04,
               S4 = 2.75573137070700676789e-06,
               S5 = -2.50507602534068634195e-08,
               S6 = 1.58969099521155010221e-10;
  const double z = x * x, w = z * z;
  const double r = S2 + z * (S3 + z * S4) + z * w * (S5 + z * S6);
  const double v = z * x;
  return iy == 0 ? x + v * (S1 + z * r)
                 : x - ((z * (0.5 * y - v * r) - y) - v * S1);
}

static double fmKCos(double x, double y) {
  const double C1 = 4.16666666666666019037e-02,
               C2 = -1.38888888888741095749e-03,
               C3 = 2.48015872894767294178e-05,
               C4 = -2.75573143513906633035e-07,
               C5 = 2.08757232129817482790e-09,
               C6 = -1.13596475577881948265e-11;
  const double z = x * x, w = z * z;
  const double r =
      z * (C1 + z * (C2 + z * C3)) + w * w * (C4 + z * (C5 + z * C6));
  const double hz = 0.5 * z;
  const double w2 = 1.0 - hz;
  return w2 + (((1.0 - w2) - hz) + (z * r - x * y));
}

static const double FM_T[] = {
    3.33333333333334091986e-01, 1.33333333333201242699e-01,
    5.39682539762260521377e-02, 2.18694882948595424599e-02,
    8.86323982359930005737e-03, 3.59207910759131235356e-03,
    1.45620945432529025516e-03, 5.88041240820264096874e-04,
    2.46463134818469906812e-04, 7.81794442939557092300e-05,
    7.14072491382608190305e-05, -1.85586374855275456654e-05,
    2.59073051863633712884e-05};
static double fmKTan(double x, double y, int odd) {
  const double *T = FM_T;
  const double PIO4 = 7.85398163397448278999e-01,
               PIO4_LO = 3.06161699786838301793e-17;
  const uint32_t hx = fmHi(x);
  const int big = (hx & 0x7fffffff) >= 0x3FE59428;
  if (big) {
    if (hx >> 31) {
      x = -x;
      y = -y;
    }
    x = (PIO4 - x) + (PIO4_LO - y);
    y = 0.0;
  }
  const double z = x * x, w = z * z;
  double r =
      T[1] + w * (T[3] + w * (T[5] + w * (T[7] + w * (T[9] + w * T[11]))));
  double v =
      z *
      (T[2] + w * (T[4] + w * (T[6] + w * (T[8] + w * (T[10] + w * T[12])))));
  double s = z * x;
  r = y + z * (s * (r + v) + y) + s * T[0];
  const double w2 = x + r;
  if (big) {
    s = 1 - 2 * odd;
    v = s - 2.0 * (x + (r - w2 * w2 / (w2 + s)));
    return (hx >> 31) ? -v : v;
  }
  if (odd == 0)
    return w2;
  const double w0 = fmWithLo(w2, 0);
  v = r - (w0 - x);
  const double a = -1.0 / w2;
  const double a0 = fmWithLo(a, 0);
  return a0 + a * (1.0 + a0 * w0 + a0 * v);
}

static const double FM_IPIO2[] = {
    0xA2F983, 0x6E4E44, 0x1529FC, 0x2757D1, 0xF534DD, 0xC0DB62, 0x95993C,
    0x439041, 0xFE5163, 0xABDEBB, 0xC561B7, 0x246E3A, 0x424DD2, 0xE00649,
    0x2EEA09, 0xD1921C, 0xFE1DEB, 0x1CB129, 0xA73EE8, 0x8235F5, 0x2EBB44,
    0x84E99C, 0x7026B4, 0x5F7E41, 0x3991D6, 0x398353, 0x39F49C, 0x845F8B,
    0xBDF928, 0x3B1FF8, 0x97FFDE, 0x05980F, 0xEF2F11, 0x8B5A0A, 0x6D1F6D,
    0x367ECF, 0x27CB09, 0xB74F46, 0x3F669E, 0x5FEA2D, 0x7527BA, 0xC7EBE5,
    0xF17B3D, 0x0739F7, 0x8A5292, 0xEA6BFB, 0x5FB11F, 0x8D5D08, 0x560330,
    0x46FC7B, 0x6BABF0, 0xCFBC20, 0x9AF436, 0x1DA9E3, 0x91615E, 0xE61B08,
    0x659985, 0x5F14A0, 0x68408D, 0xFFD880, 0x4D7327, 0x310606, 0x1556CA,
    0x73A8C9, 0x60E27B, 0xC08C6B};
static const double FM_PIO2[] = {
    1.57079625129699707031e+00, 7.54978941586159635335e-08,
    5.39030252995776476554e-15, 3.28200341580791294123e-22,
    1.27065575308067607349e-29, 1.22933308981111328932e-36,
    2.73370053816464559624e-44, 2.16741683877804819444e-51};

// k_rem_pio2 with prec = 1 (two output words), the only precision used.
static int fmRemPio2Large(const double *x, int nx, double *y, int e0) {
  const double x1p24 = fmWords(0x41700000, 0), x1p_24 = fmWords(0x3e700000, 0);
  int jk = 4, jp = jk;
  double f[20] = {0}, fq[20] = {0}, q[20] = {0};
  int iq[20] = {0};
  double fw, z;
  int n, ih;
  const int jx = nx - 1;
  int jv = (e0 - 3) / 24;
  if (jv < 0)
    jv = 0;
  int q0 = e0 - 24 * (jv + 1);
  int j = jv - jx;
  const int m = jx + jk;
  for (int i = 0; i <= m; i++, j++)
    f[i] = j < 0 ? 0 : FM_IPIO2[j];
  for (int i = 0; i <= jk; i++) {
    fw = 0;
    for (int k = 0; k <= jx; k++)
      fw += x[k] * f[jx + i - k];
    q[i] = fw;
  }
  int jz = jk;
  for (;;) {
    int i = 0;
    z = q[jz];
    for (int k = jz; k >= 1; k--) {
      fw = trunc(x1p_24 * z);
      iq[i] = trunc(z - x1p24 * fw);
      z = q[k - 1] + fw;
      i++;
    }
    z = fmScalbn(z, q0);
    z -= 8.0 * floor(z * 0.125);
    n = trunc(z);
    z -= n;
    ih = 0;
    if (q0 > 0) {
      i = iq[jz - 1] >> (24 - q0);
      n += i;
      iq[jz - 1] -= i << (24 - q0);
      ih = iq[jz - 1] >> (23 - q0);
    } else if (q0 == 0) {
      ih = iq[jz - 1] >> 23;
    } else if (z >= 0.5) {
      ih = 2;
    }
    if (ih > 0) {
      n += 1;
      int carry = 0;
      for (int k = 0; k < jz; k++) {
        int v = iq[k];
        if (carry == 0) {
          if (v != 0) {
            carry = 1;
            iq[k] = 0x1000000 - v;
          }
        } else {
          iq[k] = 0xffffff - v;
        }
      }
      if (q0 == 1)
        iq[jz - 1] &= 0x7fffff;
      else if (q0 == 2)
        iq[jz - 1] &= 0x3fffff;
      if (ih == 2) {
        z = 1 - z;
        if (carry != 0)
          z -= fmScalbn(1, q0);
      }
    }
    if (z == 0) {
      int acc = 0;
      for (int k = jz - 1; k >= jk; k--)
        acc |= iq[k];
      if (acc == 0) {
        int k = 1;
        while (iq[jk - k] == 0)
          k++;
        for (int t = jz + 1; t <= jz + k; t++) {
          f[jx + t] = FM_IPIO2[jv + t];
          fw = 0;
          for (int s = 0; s <= jx; s++)
            fw += x[s] * f[jx + t - s];
          q[t] = fw;
        }
        jz += k;
        continue;
      }
    }
    break;
  }
  if (z == 0) {
    jz -= 1;
    q0 -= 24;
    while (iq[jz] == 0) {
      jz -= 1;
      q0 -= 24;
    }
  } else {
    z = fmScalbn(z, -q0);
    if (z >= x1p24) {
      fw = trunc(x1p_24 * z);
      iq[jz] = trunc(z - x1p24 * fw);
      jz += 1;
      q0 += 24;
      iq[jz] = fw;
    } else {
      iq[jz] = trunc(z);
    }
  }
  fw = fmScalbn(1, q0);
  for (int i = jz; i >= 0; i--) {
    q[i] = fw * iq[i];
    fw *= x1p_24;
  }
  for (int i = jz; i >= 0; i--) {
    fw = 0;
    for (int k = 0; k <= jp && k <= jz - i; k++)
      fw += FM_PIO2[k] * q[i + k];
    fq[jz - i] = fw;
  }
  fw = 0;
  for (int i = jz; i >= 0; i--)
    fw += fq[i];
  y[0] = ih == 0 ? fw : -fw;
  fw = fq[0] - fw;
  for (int i = 1; i <= jz; i++)
    fw += fq[i];
  y[1] = ih == 0 ? fw : -fw;
  return n & 7;
}

static const double FM_INV_PIO2 = 6.36619772367581382433e-01,
                    FM_PIO2_1 = 1.57079632673412561417e+00,
                    FM_PIO2_1T = 6.07710050650619224932e-11,
                    FM_PIO2_2 = 6.07710050630396597660e-11,
                    FM_PIO2_2T = 2.02226624879595063154e-21,
                    FM_PIO2_3 = 2.02226624871116645580e-21,
                    FM_PIO2_3T = 8.47842766036889956997e-32,
                    FM_TO_INT = 1.5 / 2.2204460492503131e-16;
static FmAngle fmRemPio2Medium(double x, int ix) {
  const double fn = (x * FM_INV_PIO2 + FM_TO_INT) - FM_TO_INT;
  int n = (int)fn;
  double r = x - fn * FM_PIO2_1;
  double w = fn * FM_PIO2_1T;
  double y0 = r - w;
  const int ex = ix >> 20;
  int ey = (fmHi(y0) >> 20) & 0x7ff;
  if (ex - ey > 16) {
    double t = r;
    w = fn * FM_PIO2_2;
    r = t - w;
    w = fn * FM_PIO2_2T - ((t - r) - w);
    y0 = r - w;
    ey = (fmHi(y0) >> 20) & 0x7ff;
    if (ex - ey > 49) {
      t = r;
      w = fn * FM_PIO2_3;
      r = t - w;
      w = fn * FM_PIO2_3T - ((t - r) - w);
      y0 = r - w;
    }
  }
  return (FmAngle){n, y0, (r - y0) - w};
}

static FmAngle fmNear(double x, int sign, int k) {
  if (sign == 0) {
    const double z = x - k * FM_PIO2_1, y0 = z - k * FM_PIO2_1T;
    return (FmAngle){k, y0, (z - y0) - k * FM_PIO2_1T};
  }
  const double z = x + k * FM_PIO2_1, y0 = z + k * FM_PIO2_1T;
  return (FmAngle){-k, y0, (z - y0) + k * FM_PIO2_1T};
}
static FmAngle fmRemPio2(double x) {
  const uint32_t hx = fmHi(x);
  const int sign = hx >> 31;
  const uint32_t ix = hx & 0x7fffffff;

  if (ix <= 0x400f6a7a) {
    if ((ix & 0xfffff) == 0x921fb)
      return fmRemPio2Medium(x, ix);
    return fmNear(x, sign, ix <= 0x4002d97c ? 1 : 2);
  }
  if (ix <= 0x401c463b) {
    if (ix <= 0x4015fdbc) {
      if (ix == 0x4012d97c)
        return fmRemPio2Medium(x, ix);
      return fmNear(x, sign, 3);
    }
    if (ix == 0x401921fb)
      return fmRemPio2Medium(x, ix);
    return fmNear(x, sign, 4);
  }
  if (ix < 0x413921fb)
    return fmRemPio2Medium(x, ix);
  if (ix >= 0x7ff00000) {
    const double y0 = x - x;
    return (FmAngle){0, y0, y0};
  }
  double z = fmWords((hx & 0x000fffff) | ((0x3ff + 23) << 20), fmLo(x));
  const double x1p24 = fmWords(0x41700000, 0);
  double tx[] = {0, 0, 0};
  for (int i = 0; i < 2; i++) {
    tx[i] = trunc(z);
    z = (z - tx[i]) * x1p24;
  }
  tx[2] = z;
  int i = 2;
  while (i != 0 && tx[i] == 0)
    i--;
  double ty[] = {0, 0};
  const int n = fmRemPio2Large(tx, i + 1, ty, (ix >> 20) - (0x3ff + 23));
  return sign ? (FmAngle){-n, -ty[0], -ty[1]} : (FmAngle){n, ty[0], ty[1]};
}

static double fmSin(double x) {
  const uint32_t ix = fmHi(x) & 0x7fffffff;
  if (ix <= 0x3fe921fb)
    return ix < 0x3e500000 ? x : fmKSin(x, 0, 0);
  if (ix >= 0x7ff00000)
    return x - x;
  FmAngle angle = fmRemPio2(x);
  int n = angle.n;
  double y0 = angle.hi, y1 = angle.lo;
  switch (n & 3) {
  case 0:
    return fmKSin(y0, y1, 1);
  case 1:
    return fmKCos(y0, y1);
  case 2:
    return -fmKSin(y0, y1, 1);
  default:
    return -fmKCos(y0, y1);
  }
}

static double fmCos(double x) {
  const uint32_t ix = fmHi(x) & 0x7fffffff;
  if (ix <= 0x3fe921fb) {
    if (ix < 0x3e46a09e && trunc(x) == 0)
      return 1.0;
    return fmKCos(x, 0);
  }
  if (ix >= 0x7ff00000)
    return x - x;
  FmAngle angle = fmRemPio2(x);
  int n = angle.n;
  double y0 = angle.hi, y1 = angle.lo;
  switch (n & 3) {
  case 0:
    return fmKCos(y0, y1);
  case 1:
    return -fmKSin(y0, y1, 1);
  case 2:
    return -fmKCos(y0, y1);
  default:
    return fmKSin(y0, y1, 1);
  }
}

// Invalid arithmetic generates opposite NaN signs on x86 and AArch64.
// Preserve propagated NaNs, but fix the bits of a new domain error (ADR 0135).
static double fmDomainNan(double x) {
  return isnan(x) ? x + x : fmWords(0x7ff80000, 0);
}

static double fmTan(double x) {
  const uint32_t ix = fmHi(x) & 0x7fffffff;
  if (ix <= 0x3fe921fb)
    return ix < 0x3e400000 ? x : fmKTan(x, 0, 0);
  if (ix >= 0x7ff00000)
    return fmDomainNan(x);
  FmAngle angle = fmRemPio2(x);
  int n = angle.n;
  double y0 = angle.hi, y1 = angle.lo;
  return fmKTan(y0, y1, n & 1);
}

static const double FM_PIO2_HI = 1.57079632679489655800e+00,
                    FM_PIO2_LO = 6.12323399573676603587e-17;
static double fmAsinR(double z) {
  const double p = z * (1.66666666666666657415e-01 +
                        z * (-3.25565818622400915405e-01 +
                             z * (2.01212532134862925881e-01 +
                                  z * (-4.00555345006794114027e-02 +
                                       z * (7.91534994289814532176e-04 +
                                            z * 3.47933107596021167570e-05)))));
  const double q = 1.0 + z * (-2.40339491173441421878e+00 +
                              z * (2.02094576023350569471e+00 +
                                   z * (-6.88283971605453293030e-01 +
                                        z * 7.70381505559019352791e-02)));
  return p / q;
}

static double fmAsin(double x) {
  const uint32_t hx = fmHi(x), ix = hx & 0x7fffffff;
  if (ix >= 0x3ff00000) {
    if (((ix - 0x3ff00000) | fmLo(x)) == 0)
      return x * FM_PIO2_HI + fmWords(0x38700000, 0);
    return fmDomainNan(x);
  }
  if (ix < 0x3fe00000) {
    if (ix >= 0x00100000 && ix < 0x3e500000)
      return x;
    return x + x * fmAsinR(x * x);
  }
  const double z = (1.0 - fabs(x)) * 0.5;
  const double s = sqrt(z);
  const double r = fmAsinR(z);
  if (ix >= 0x3fef3333) {
    x = FM_PIO2_HI - (2 * (s + s * r) - FM_PIO2_LO);
  } else {
    const double f = fmWithLo(s, 0);
    const double c = (z - f * f) / (s + f);
    x = 0.5 * FM_PIO2_HI -
        (2.0 * s * r - (FM_PIO2_LO - 2.0 * c) - (0.5 * FM_PIO2_HI - 2.0 * f));
  }
  return (hx >> 31) ? -x : x;
}

static double fmAcos(double x) {
  const double tiny = fmWords(0x38700000, 0);
  const uint32_t hx = fmHi(x), ix = hx & 0x7fffffff;
  if (ix >= 0x3ff00000) {
    if (((ix - 0x3ff00000) | fmLo(x)) == 0)
      return (hx >> 31) ? 2 * FM_PIO2_HI + tiny : 0;
    return fmDomainNan(x);
  }
  if (ix < 0x3fe00000) {
    if (ix <= 0x3c600000)
      return FM_PIO2_HI + tiny;
    return FM_PIO2_HI - (x - (FM_PIO2_LO - x * fmAsinR(x * x)));
  }
  if (hx >> 31) {
    const double z = (1.0 + x) * 0.5, s = sqrt(z);
    const double w = fmAsinR(z) * s - FM_PIO2_LO;
    return 2 * (FM_PIO2_HI - (s + w));
  }
  const double z = (1.0 - x) * 0.5, s = sqrt(z);
  const double df = fmWithLo(s, 0);
  const double c = (z - df * df) / (s + df);
  const double w = fmAsinR(z) * s + c;
  return 2 * (df + w);
}

static const double FM_ATANHI[] = {
    4.63647609000806093515e-01, 7.85398163397448278999e-01,
    9.82793723247329054082e-01, 1.57079632679489655800e+00};
static const double FM_ATANLO[] = {
    2.26987774529616870924e-17, 3.06161699786838301793e-17,
    1.39033110312309984516e-17, 6.12323399573676603587e-17};
static const double FM_AT[] = {
    3.33333333333329318027e-01, -1.99999999998764832476e-01,
    1.42857142725034663711e-01, -1.11111104054623557880e-01,
    9.09088713343650656196e-02, -7.69187620504482999495e-02,
    6.66107313738753120669e-02, -5.83357013379057348645e-02,
    4.97687799461593236017e-02, -3.65315727442169155270e-02,
    1.62858201153657823623e-02};
static double fmAtan(double x) {
  const double *AT = FM_AT;
  const uint32_t hx = fmHi(x), sign = hx >> 31, ix = hx & 0x7fffffff;
  if (ix >= 0x44100000) {
    if (isnan(x))
      return x;
    const double z = FM_ATANHI[3] + fmWords(0, 0x03800000);
    return sign ? -z : z;
  }
  int id;
  if (ix < 0x3fdc0000) {
    if (ix < 0x3e400000)
      return x;
    id = -1;
  } else {
    x = fabs(x);
    if (ix < 0x3ff30000) {
      if (ix < 0x3fe60000) {
        x = (2 * x - 1) / (2 + x);
        id = 0;
      } else {
        x = (x - 1) / (x + 1);
        id = 1;
      }
    } else if (ix < 0x40038000) {
      x = (x - 1.5) / (1 + 1.5 * x);
      id = 2;
    } else {
      x = -1 / x;
      id = 3;
    }
  }
  const double z = x * x, w = z * z;
  const double s1 =
      z * (AT[0] +
           w * (AT[2] + w * (AT[4] + w * (AT[6] + w * (AT[8] + w * AT[10])))));
  const double s2 =
      w * (AT[1] + w * (AT[3] + w * (AT[5] + w * (AT[7] + w * AT[9]))));
  if (id < 0)
    return x - x * (s1 + s2);
  const double r = FM_ATANHI[id] - (x * (s1 + s2) - FM_ATANLO[id] - x);
  return sign ? -r : r;
}

static double fmAtan2(double y, double x) {
  const double PI = 3.1415926535897931160E+00,
               PI_LO = 1.2246467991473531772E-16;
  if (isnan(x) || isnan(y))
    return x + y;
  uint32_t ix = fmHi(x), iy = fmHi(y);
  const uint32_t lx = fmLo(x), ly = fmLo(y);
  if ((((ix - 0x3ff00000)) | lx) == 0)
    return fmAtan(y);
  const int m = ((iy >> 31) & 1) | ((ix >> 30) & 2);
  ix &= 0x7fffffff;
  iy &= 0x7fffffff;
  if ((iy | ly) == 0)
    return m == 0 || m == 1 ? y : m == 2 ? PI : -PI;
  if ((ix | lx) == 0)
    return m & 1 ? -PI / 2 : PI / 2;
  if (ix == 0x7ff00000) {
    if (iy == 0x7ff00000)
      return (double[]){PI / 4, -PI / 4, 3 * PI / 4, -3 * PI / 4}[m];
    return (double[]){0, -0.0, PI, -PI}[m];
  }
  if (ix + (64 << 20) < iy || iy == 0x7ff00000)
    return m & 1 ? -PI / 2 : PI / 2;
  const double z = (m & 2) && iy + (64 << 20) < ix ? 0 : fmAtan(fabs(y / x));
  switch (m) {
  case 0:
    return z;
  case 1:
    return -z;
  case 2:
    return PI - (z - PI_LO);
  default:
    return (z - PI_LO) - PI;
  }
}

static const double FM_LN2_HI = 6.93147180369123816490e-01,
                    FM_LN2_LO = 1.90821492927058770002e-10,
                    FM_INVLN2 = 1.44269504088896338700e+00;
static double fmExp(double x) {
  const double P1 = 1.66666666666666019037e-01,
               P2 = -2.77777777770155933842e-03,
               P3 = 6.61375632143793436117e-05,
               P4 = -1.65339022054652515390e-06,
               P5 = 4.13813679705723846039e-08;
  uint32_t hx = fmHi(x);
  const int sign = hx >> 31;
  hx &= 0x7fffffff;
  if (hx >= 0x4086232b) {
    if (isnan(x))
      return x;
    if (x > 709.782712893383973096)
      return x * fmWords(0x7fe00000, 0);
    if (x < -708.39641853226410622 && x < -745.13321910194110842)
      return 0;
  }
  double hi, lo;
  int k;
  if (hx > 0x3fd62e42) {
    k = hx >= 0x3ff0a2b2 ? trunc(FM_INVLN2 * x + (sign ? -0.5 : 0.5))
                         : 1 - sign - sign;
    hi = x - k * FM_LN2_HI;
    lo = k * FM_LN2_LO;
    x = hi - lo;
  } else if (hx > 0x3e300000) {
    k = 0;
    hi = x;
    lo = 0;
  } else {
    return 1 + x;
  }
  const double xx = x * x;
  const double c = x - xx * (P1 + xx * (P2 + xx * (P3 + xx * (P4 + xx * P5))));
  const double y = 1 + (x * c / (2 - c) - lo + hi);
  return k == 0 ? y : fmScalbn(y, k);
}

static double fmExpm1(double x) {
  const double Q1 = -3.33333333333331316428e-02,
               Q2 = 1.58730158725481460165e-03,
               Q3 = -7.93650757867487942473e-05,
               Q4 = 4.00821782732936239552e-06,
               Q5 = -2.01099218183624371326e-07;
  const uint32_t h = fmHi(x), hx = h & 0x7fffffff, sign = h >> 31;
  if (hx >= 0x4043687A) {
    if (isnan(x))
      return x;
    if (sign)
      return -1;
    if (x > 7.09782712893383973096e+02)
      return x * fmWords(0x7fe00000, 0);
  }
  double hi, lo, c;
  int k;
  if (hx > 0x3fd62e42) {
    if (hx < 0x3FF0A2B2) {
      if (sign == 0) {
        hi = x - FM_LN2_HI;
        lo = FM_LN2_LO;
        k = 1;
      } else {
        hi = x + FM_LN2_HI;
        lo = -FM_LN2_LO;
        k = -1;
      }
    } else {
      k = trunc(FM_INVLN2 * x + (sign ? -0.5 : 0.5));
      hi = x - k * FM_LN2_HI;
      lo = k * FM_LN2_LO;
    }
    x = hi - lo;
    c = (hi - x) - lo;
  } else if (hx < 0x3c900000) {
    return x;
  } else {
    c = 0;
    k = 0;
  }
  const double hfx = 0.5 * x, hxs = x * hfx;
  const double r1 =
      1.0 + hxs * (Q1 + hxs * (Q2 + hxs * (Q3 + hxs * (Q4 + hxs * Q5))));
  const double t = 3.0 - r1 * hfx;
  double e = hxs * ((r1 - t) / (6.0 - x * t));
  if (k == 0)
    return x - (x * e - hxs);
  e = x * (e - c) - c;
  e -= hxs;
  if (k == -1)
    return 0.5 * (x - e) - 0.5;
  if (k == 1)
    return x < -0.25 ? -2.0 * (e - (x + 0.5)) : 1.0 + 2.0 * (x - e);
  const double twopk = fmWords((0x3ffu + k) << 20, 0);
  double y;
  if (k < 0 || k > 56) {
    y = x - e + 1.0;
    y = k == 1024 ? y * 2.0 * fmWords(0x7fe00000, 0) : y * twopk;
    return y - 1.0;
  }
  const double uf = fmWords((0x3ff - k) << 20, 0);
  return k < 20 ? (x - e + (1.0 - uf)) * twopk : (x - (e + uf) + 1.0) * twopk;
}

// The argument reduction shared by log, log2 and log10: either a special
// result or [k, f, hfsq, s, r] with x = 2^k * (1 + f).
static FmLog fmLogReduce(double x) {
  const double LG1 = 6.666666666666735130e-01, LG2 = 3.999999999940941908e-01,
               LG3 = 2.857142874366239149e-01, LG4 = 2.222219843214978396e-01,
               LG5 = 1.818357216161805012e-01, LG6 = 1.531383769920937332e-01,
               LG7 = 1.479819860511658591e-01;
  uint32_t hx = fmHi(x), lx = fmLo(x);
  int k = 0;
  if (hx < 0x00100000 || (hx >> 31) != 0) {
    if (((hx & 0x7fffffff) | lx) == 0)
      return (FmLog){.k = -1 / (x * x), .special = 1};
    if (hx >> 31)
      return (FmLog){.k = (x - x) / 0.0, .special = 1};
    k -= 54;
    x *= fmWords(0x43500000, 0);
    hx = fmHi(x);
    lx = fmLo(x);
  } else if (hx >= 0x7ff00000) {
    return (FmLog){.k = x, .special = 1};
  } else if (hx == 0x3ff00000 && lx == 0) {
    return (FmLog){.k = 0, .special = 1};
  }
  hx += 0x3ff00000 - 0x3fe6a09e;
  k += (hx >> 20) - 0x3ff;
  hx = (hx & 0x000fffff) + 0x3fe6a09e;
  x = fmWords(hx, lx);
  const double f = x - 1.0;
  const double hfsq = 0.5 * f * f;
  const double s = f / (2.0 + f);
  const double z = s * s, w = z * z;
  const double t1 = w * (LG2 + w * (LG4 + w * LG6));
  const double t2 = z * (LG1 + w * (LG3 + w * (LG5 + w * LG7)));
  return (FmLog){k, f, hfsq, s, t2 + t1, 0};
}

static double fmLog(double x) {
  FmLog l = fmLogReduce(x);
  if (l.special)
    return l.k;
  double k = l.k, f = l.f, hfsq = l.hfsq, s = l.s, r = l.r;
  return s * (hfsq + r) + k * FM_LN2_LO - hfsq + f + k * FM_LN2_HI;
}

static double fmLog2(double x) {
  const double IVLN2HI = 1.44269504072144627571e+00,
               IVLN2LO = 1.67517131648865118353e-10;
  FmLog l = fmLogReduce(x);
  if (l.special)
    return l.k;
  double k = l.k, f = l.f, hfsq = l.hfsq, s = l.s, r = l.r;
  const double hi = fmWithLo(f - hfsq, 0);
  const double lo = f - hi - hfsq + s * (hfsq + r);
  double valHi = hi * IVLN2HI;
  double valLo = (lo + hi) * IVLN2LO + lo * IVLN2HI;
  const double w = k + valHi;
  valLo += (k - w) + valHi;
  valHi = w;
  return valLo + valHi;
}

static double fmLog10(double x) {
  const double IVLN10HI = 4.34294481878168880939e-01,
               IVLN10LO = 2.50829467116452752298e-11,
               LOG10_2HI = 3.01029995663611771306e-01,
               LOG10_2LO = 3.69423907715893078616e-13;
  FmLog l = fmLogReduce(x);
  if (l.special)
    return l.k;
  double k = l.k, f = l.f, hfsq = l.hfsq, s = l.s, r = l.r;
  const double hi = fmWithLo(f - hfsq, 0);
  const double lo = f - hi - hfsq + s * (hfsq + r);
  double valHi = hi * IVLN10HI;
  const double y = k * LOG10_2HI;
  double valLo = k * LOG10_2LO + (lo + hi) * IVLN10LO + lo * IVLN10HI;
  const double w = y + valHi;
  valLo += (y - w) + valHi;
  valHi = w;
  return valLo + valHi;
}

static double fmPow(double x, double y) {
  const double BP[] = {1.0, 1.5}, DP_H[] = {0.0, 5.84962487220764160156e-01},
               DP_L[] = {0.0, 1.35003920212974897128e-08};
  const double TWO53 = 9007199254740992.0, FM_HUGE = 1.0e300, TINY = 1.0e-300;
  const double L1 = 5.99999999999994648725e-01, L2 = 4.28571428578550184252e-01,
               L3 = 3.33333329818377432918e-01, L4 = 2.72728123808534006489e-01,
               L5 = 2.30660745775561754067e-01, L6 = 2.06975017800338417784e-01;
  const double P1 = 1.66666666666666019037e-01,
               P2 = -2.77777777770155933842e-03,
               P3 = 6.61375632143793436117e-05,
               P4 = -1.65339022054652515390e-06,
               P5 = 4.13813679705723846039e-08;
  const double LG2 = 6.93147180559945286227e-01,
               LG2_H = 6.93147182464599609375e-01,
               LG2_L = -1.90465429995776804525e-09;
  const double OVT = 8.0085662595372944372e-017,
               CP = 9.61796693925975554329e-01,
               CP_H = 9.61796700954437255859e-01,
               CP_L = -7.02846165095275826516e-09,
               IVLN2 = 1.44269504088896338700e+00,
               IVLN2_H = 1.44269502162933349609e+00,
               IVLN2_L = 1.92596299112661746887e-08;
  int32_t hx = fmHi(x), hy = fmHi(y);
  uint32_t lx = fmLo(x), ly = fmLo(y);
  uint32_t ix = hx & 0x7fffffff;
  const uint32_t iy = hy & 0x7fffffff;
  if ((iy | ly) == 0)
    return 1.0;
  if (hx == 0x3ff00000 && lx == 0)
    return 1.0;
  if (ix > 0x7ff00000 || (ix == 0x7ff00000 && lx != 0) || iy > 0x7ff00000 ||
      (iy == 0x7ff00000 && ly != 0)) {
    return x + y;
  }
  int yisint = 0, k, j;
  if (hx < 0) {
    if (iy >= 0x43400000) {
      yisint = 2;
    } else if (iy >= 0x3ff00000) {
      k = (iy >> 20) - 0x3ff;
      if (k > 20) {
        j = ly >> (52 - k);
        if (((uint32_t)j << (52 - k)) == ly)
          yisint = 2 - (j & 1);
      } else if (ly == 0) {
        j = iy >> (20 - k);
        if (((uint32_t)j << (20 - k)) == iy)
          yisint = 2 - (j & 1);
      }
    }
  }
  if (ly == 0) {
    if (iy == 0x7ff00000) {
      if (((ix - 0x3ff00000) | lx) == 0)
        return 1.0;
      if (ix >= 0x3ff00000)
        return hy >= 0 ? y : 0.0;
      return hy >= 0 ? 0.0 : -y;
    }
    if (iy == 0x3ff00000)
      return hy >= 0 ? x : 1.0 / x;
    if (hy == 0x40000000)
      return x * x;
    if (hy == 0x3fe00000 && hx >= 0)
      return sqrt(x);
  }
  double ax = fabs(x);
  if (lx == 0 && (ix == 0x7ff00000 || ix == 0 || ix == 0x3ff00000)) {
    double z = ax;
    if (hy < 0)
      z = 1.0 / z;
    if (hx < 0) {
      if (((ix - 0x3ff00000) | yisint) == 0)
        z = -NAN;
      else if (yisint == 1)
        z = -z;
    }
    return z;
  }
  double s = 1.0;
  if (hx < 0) {
    if (yisint == 0)
      return -NAN;
    if (yisint == 1)
      s = -1.0;
  }
  double t1, t2;
  if (iy > 0x41e00000) {
    if (iy > 0x43f00000) {
      if (ix <= 0x3fefffff)
        return hy < 0 ? FM_HUGE * FM_HUGE : TINY * TINY;
      if (ix >= 0x3ff00000)
        return hy > 0 ? FM_HUGE * FM_HUGE : TINY * TINY;
    }
    if (ix < 0x3fefffff)
      return hy < 0 ? s * FM_HUGE * FM_HUGE : s * TINY * TINY;
    if (ix > 0x3ff00000)
      return hy > 0 ? s * FM_HUGE * FM_HUGE : s * TINY * TINY;
    const double t = ax - 1.0;
    const double w =
        (t * t) * (0.5 - t * (0.3333333333333333333333 - t * 0.25));
    const double u = IVLN2_H * t;
    const double v = t * IVLN2_L - w * IVLN2;
    t1 = fmWithLo(u + v, 0);
    t2 = v - (t1 - u);
  } else if (ix == 0x40000000 && lx == 0) {
    // The steps below find exactly log2(2) = 1 + 0. exp2 ends here.
    t1 = 1.0;
    t2 = 0.0;
  } else {
    int n = 0;
    if (ix < 0x00100000) {
      ax *= TWO53;
      n -= 53;
      ix = fmHi(ax);
    }
    n += (ix >> 20) - 0x3ff;
    j = ix & 0x000fffff;
    ix = j | 0x3ff00000;
    int kk;
    if (j <= 0x3988E)
      kk = 0;
    else if (j < 0xBB67A)
      kk = 1;
    else {
      kk = 0;
      n += 1;
      ix -= 0x00100000;
    }
    ax = fmWithHi(ax, ix);
    const double u = ax - BP[kk];
    const double v = 1.0 / (ax + BP[kk]);
    const double ss = u * v;
    const double sH = fmWithLo(ss, 0);
    double tH =
        fmWords((((ix >> 1) | 0x20000000) + 0x00080000 + (kk << 18)), 0);
    double tL = ax - (tH - BP[kk]);
    const double sL = v * ((u - sH * tH) - sH * tL);
    double s2 = ss * ss;
    double r = s2 * s2 *
               (L1 + s2 * (L2 + s2 * (L3 + s2 * (L4 + s2 * (L5 + s2 * L6)))));
    r += sL * (sH + ss);
    s2 = sH * sH;
    tH = fmWithLo(3.0 + s2 + r, 0);
    tL = r - ((tH - 3.0) - s2);
    const double u2 = sH * tH;
    const double v2 = sL * tH + tL * ss;
    const double pH = fmWithLo(u2 + v2, 0);
    const double pL = v2 - (pH - u2);
    const double zH = CP_H * pH;
    const double zL = CP_L * pH + pL * CP + DP_L[kk];
    const double t = n;
    t1 = fmWithLo(((zH + zL) + DP_H[kk]) + t, 0);
    t2 = zL - (((t1 - t) - DP_H[kk]) - zH);
  }
  const double y1 = fmWithLo(y, 0);
  const double pL = (y - y1) * t1 + y * t2;
  double pH = y1 * t1;
  double z = pL + pH;
  j = fmHi(z);
  int32_t i = fmLo(z);
  if (j >= 0x40900000) {
    if (((j - 0x40900000) | i) != 0)
      return s * FM_HUGE * FM_HUGE;
    if (pL + OVT > z - pH)
      return s * FM_HUGE * FM_HUGE;
  } else if ((j & 0x7fffffff) >= 0x4090cc00) {
    if (((((uint32_t)j) - 0xc090cc00) | i) != 0)
      return s * TINY * TINY;
    if (pL <= z - pH)
      return s * TINY * TINY;
  }
  i = j & 0x7fffffff;
  k = (i >> 20) - 0x3ff;
  int n = 0;
  if (i > 0x3fe00000) {
    n = j + (0x00100000 >> (k + 1));
    k = ((n & 0x7fffffff) >> 20) - 0x3ff;
    const double t = fmWords(n & ~(0x000fffff >> k), 0);
    n = ((n & 0x000fffff) | 0x00100000) >> (20 - k);
    if (j < 0)
      n = -n;
    pH -= t;
  }
  const double t = fmWithLo(pL + pH, 0);
  const double u = t * LG2_H;
  const double v = (pL - (t - pH)) * LG2 + t * LG2_L;
  z = u + v;
  const double w = v - (z - u);
  const double tt = z * z;
  const double tt1 =
      z - tt * (P1 + tt * (P2 + tt * (P3 + tt * (P4 + tt * P5))));
  const double r = (z * tt1) / (tt1 - 2.0) - (w + z * w);
  z = 1.0 - (r - z);
  j = fmHi(z);
  j = (j + ((uint32_t)n << 20));
  z = (j >> 20) <= 0 ? fmScalbn(z, n) : fmWithHi(z, j);
  return s * z;
}

static double fmExpo2(double x) {
  const double scale = fmWords((0x3ff + 1021) << 20, 0);
  return fmExp(x - fmWords(0x40962066, 0x151add8b)) * scale * scale;
}

static double fmSinh(double x) {
  const double h = fmHi(x) >> 31 ? -0.5 : 0.5;
  const double absx = fabs(x);
  const double w = fmHi(absx);
  if (w < 0x40862e42) {
    const double t = fmExpm1(absx);
    if (w < 0x3ff00000) {
      if (w < 0x3ff00000 - (26 << 20))
        return x;
      return h * (2.0 * t - t * t / (t + 1.0));
    }
    return h * (t + t / (t + 1.0));
  }
  return 2.0 * h * fmExpo2(absx);
}

static double fmCosh(double x) {
  x = fabs(x);
  const double w = fmHi(x);
  if (w < 0x3fe62e42) {
    if (w < 0x3ff00000 - (26 << 20))
      return 1;
    const double t = fmExpm1(x);
    return 1 + t * t / (2 * (1 + t));
  }
  if (w < 0x40862e42) {
    const double t = fmExp(x);
    return 0.5 * (t + 1 / t);
  }
  return fmExpo2(x);
}

static double fmTanh(double x) {
  const int sign = fmHi(x) >> 31;
  x = fabs(x);
  const double w = fmHi(x);
  double t;
  if (w > 0x3fe193ea) {
    if (w > 0x40340000) {
      t = 1.0 - 0.0 / x;
    } else {
      t = fmExpm1(2.0 * x);
      t = 1.0 - 2.0 / (t + 2.0);
    }
  } else if (w > 0x3fd058ae) {
    t = fmExpm1(2.0 * x);
    t = t / (t + 2.0);
  } else if (w >= 0x00100000) {
    t = fmExpm1(-2.0 * x);
    t = -t / (t + 2.0);
  } else {
    t = x;
  }
  return sign ? -t : t;
}

static FmSquare fmSq(double x) {
  const double xc = x * (134217728 + 1);
  const double xh = x - xc + xc;
  const double xl = x - xh;
  const double hi = x * x;
  return (FmSquare){hi, xh * xh - hi + 2 * xh * xl + xl * xl};
}

static double fmHypot(double x, double y) {
  // Order |x| >= |y| by bit pattern, so NaN sorts above infinity as in C.
  uint32_t hx = fmHi(x) & 0x7fffffff, lx = fmLo(x), hy = fmHi(y) & 0x7fffffff,
           ly = fmLo(y);
  if (hx < hy || (hx == hy && lx < ly)) {
    uint32_t h = hx, l = lx;
    hx = hy;
    lx = ly;
    hy = h;
    ly = l;
  }
  const int ex = hx >> 20, ey = hy >> 20;
  x = fmWords(hx, lx);
  y = fmWords(hy, ly);
  if (ey == 0x7ff)
    return y;
  if (ex == 0x7ff || (hy | ly) == 0)
    return x;
  if (ex - ey > 64)
    return x + y;
  double z = 1;
  if (ex > 0x3ff + 510) {
    z = fmWords(0x6bb00000, 0);
    x *= fmWords(0x14300000, 0);
    y *= fmWords(0x14300000, 0);
  } else if (ey < 0x3ff - 450) {
    z = fmWords(0x14300000, 0);
    x *= fmWords(0x6bb00000, 0);
    y *= fmWords(0x6bb00000, 0);
  }
  FmSquare a = fmSq(x);
  FmSquare b = fmSq(y);
  return z * sqrt(b.lo + a.lo + b.hi + a.hi);
}

// Match basics::powi even for exponents outside the exact integer range of F64.
static double fmPowi(double x, int64_t n) {
  uint64_t k = n < 0 ? 0 - (uint64_t)n : (uint64_t)n;
  if (n < 0) x = 1 / x;
  double y = 1;
  while (k) {
    if (k & 1) y *= x;
    k >>= 1;
    if (k) x *= x;
  }
  return y;
}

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

static double canonical_nan(double v) {
  uint64_t bits = fmBits(v);
  if ((bits & UINT64_C(0x7fffffffffffffff)) > UINT64_C(0x7ff0000000000000))
    bits = UINT64_C(0x7ff8000000000000);
  memcpy(&v, &bits, sizeof bits);
  return v;
}

/* A decimal number whose digits and power of ten are both exact in binary64.
   One multiplication or division then rounds once, as strtod does. Any other
   spelling or magnitude answers 0. */
static int exact_f64(const unsigned char *p, size_t n, double *value) {
#if defined(FLT_EVAL_METHOD) && FLT_EVAL_METHOD == 0
  static const double tens[] = {
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13,
    1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22
  };
  const uint64_t room = ((UINT64_C(1) << 53) - 9) / 10;
  size_t i = n && p[0] == '-', first = i;
  uint64_t m = 0;
  int power = 0;
  for (; i < n && (unsigned)(p[i] - '0') < 10; ++i) {
    if (m > room) return 0;
    m = 10 * m + (uint64_t)(p[i] - '0');
  }
  if (i == first) return 0;
  if (i < n && p[i] == '.') {
    size_t fraction = ++i;
    for (; i < n && (unsigned)(p[i] - '0') < 10; ++i, --power) {
      if (m > room || power < -40) return 0;
      m = 10 * m + (uint64_t)(p[i] - '0');
    }
    if (i == fraction) return 0;
  }
  if (i < n && (p[i] | 32) == 'e') {
    int negative = ++i < n && p[i] == '-', x = 0;
    if (i < n && (p[i] == '+' || p[i] == '-')) ++i;
    size_t exponent = i;
    for (; i < n && (unsigned)(p[i] - '0') < 10; ++i) {
      if (x > 99) return 0;
      x = 10 * x + (p[i] - '0');
    }
    if (i == exponent) return 0;
    power += negative ? -x : x;
  }
  if (i != n || power < -22 || power > 22) return 0;
  double v = (double)m;
  v = power < 0 ? v / tens[-power] : v * tens[power];
  *value = first ? -v : v;
  return 1;
#else
  (void)p; (void)n; (void)value;
  return 0;
#endif
}

/* Views need a terminator even when their owner has more bytes.
   Keep op 74's historical zero for absent input or allocation failure.
   Callers parsing an Option must use the separate success flag. */
static int parse_f64(Counts *counts, const void *ptr, size_t len, double *value) {
  char local[128], *end;
  *value = 0;
  if (!len || !ptr || len == SIZE_MAX) return 0;
  if (exact_f64(ptr, len, value)) return 1;
  char *s = len < sizeof local ? local : rt_malloc(counts, len + 1);
  if (!s) return 0;
  rt_copy(counts, s, ptr, len);
  s[len] = 0;
  double v = strtod(s, &end);
  int ok = end == s + len && !strchr(" \t\r\n\v\f", s[0]) && !strpbrk(s, "xX(");
  if (s != local) free(s);
  *value = ok ? v : NAN;
  return ok;
}

static int64_t rt_number(Counts *counts, U op, int64_t x, int64_t y, int64_t cmp,
                           const void *ptr, size_t len) {
  double a, b, v;
  memcpy(&a, &x, 8);
  memcpy(&b, &y, 8);
  switch (op) {
  case 29: return cmp == 0 ? a == b : cmp == 1 ? a != b : cmp == 2 ? a < b :
                  cmp == 3 ? a <= b : cmp == 4 ? a > b : a >= b;
  case 60: case 61: return x;
  case 62: v = canonical_nan(narrow_number(a, 24, 127)); break;
  case 63: v = canonical_nan(narrow_number(a, 11, 15)); break;
  case 64: v = canonical_nan(narrow_number(a, 8, 127)); break;
  case 65: return !!isinf(a);
  case 66: v = canonical_nan(a + b); break;
  case 67: v = canonical_nan(a - b); break;
  case 68: v = canonical_nan(a * b); break;
  case 69: v = canonical_nan(a / b); break;
  case 70: v = canonical_nan(fmod(a,b)); break;
  case 71: v = -a; break;
  case 72: v = fmPow(a,b); break;
  case 73: return !!isfinite(a);
  case 74: case 75: {
    int ok = parse_f64(counts, ptr, len, &v);
    if (op == 75) return ok;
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
  case 88: v = isnan(a) || b < a ? b : a; break;
  case 89: v = isnan(a) || b > a ? b : a; break;
  case 90: v = fmPowi(a,y); break;
  case 91: v = fmAtan2(a,b); break;
  case 92: v = fmHypot(a,b); break;
  case 93: v = fmSin(a); break;
  case 94: v = fmCos(a); break;
  case 95: v = fmTan(a); break;
  case 96: v = fmAsin(a); break;
  case 97: v = fmAcos(a); break;
  case 98: v = fmAtan(a); break;
  case 99: v = fmExp(a); break;
  case 100: v = fmLog(a); break;
  case 101: v = fmLog10(a); break;
  case 102: v = fmLog2(a); break;
  case 103: v = fmSinh(a); break;
  case 104: v = fmCosh(a); break;
  case 105: v = fmTanh(a); break;
  case 106: v = fmCbrt(a); break;
  default: return 0;
  }
  memcpy(&x, &v, 8);
  return x;
}

#endif

/* The tensor descriptor starts with "Tensor[<dtype>,". Half formats
   use the scalar conversion opcodes, including in the bootstrap runtime. */
enum { REAL_F64 = 0, REAL_F32 = 1, REAL_F16 = 63, REAL_BF16 = 64 };
static int tensor_format(const char *name) {
  if (name[7] == 'B') return REAL_BF16;
  if (name[8] == '1') return REAL_F16;
  return name[8] == '3' ? REAL_F32 : REAL_F64;
}

static double round_half(double x, int format) {
  int64_t bits;
  memcpy(&bits, &x, sizeof bits);
  bits = rt_number(NULL, format, bits, 0, 0, NULL, 0);
  memcpy(&x, &bits, sizeof x);
  return x;
}

/* Schubfach for binary64 (Giulietti, "The Schubfach way to render
   doubles"). The interval is closed for an even binary significand.
   For equally close shortest decimals Rust Display chooses the larger
   magnitude, independently of the parity of the decimal significand. */
typedef struct { uint64_t hi, lo; } DecimalProduct;

static DecimalProduct decimal_mul(uint64_t a, uint64_t b) {
  DecimalProduct p;
#if defined(__SIZEOF_INT128__) && !defined(SHIKI_RT_PORTABLE_DECIMAL)
  __uint128_t v = (__uint128_t)a * b;
  p.hi = (uint64_t)(v >> 64);
  p.lo = (uint64_t)v;
#else
  uint64_t ah = a >> 32, al = (uint32_t)a;
  uint64_t bh = b >> 32, bl = (uint32_t)b;
  uint64_t ll = al * bl, lh = al * bh, hl = ah * bl;
  uint64_t mid = (ll >> 32) + (uint32_t)lh + (uint32_t)hl;
  p.hi = ah * bh + (lh >> 32) + (hl >> 32) + (mid >> 32);
  p.lo = (mid << 32) | (uint32_t)ll;
#endif
  return p;
}

/* One limb of a multiword multiplication, with the carry from below. */
static DecimalProduct decimal_limb(uint64_t a, uint64_t b, uint64_t carry) {
  DecimalProduct p = decimal_mul(a, b);
  p.lo += carry;
  p.hi += p.lo < carry;
  return p;
}

/* C99 division truncates towards zero. Use floor even for negative logs. */
static int decimal_floor(int x, int divisor) {
  return x / divisor - (x % divisor < 0);
}

static int decimal_log2(int e) {
  return decimal_floor(e * 1741647, 1 << 19); // floor(log2(10^e))
}

/* Return floor(10^e * 2^(125 - log2_floor(10^e))) + 1, -292 <= e <= 324.
   Cache every 26th power, retaining a guard limb so that multiplication
   by 5^r and truncation reproduce all 617 floors exactly. Table entries
   are the big-endian limbs of floor(10^b * 2^(191 - log2_floor(10^b)))
   for b = -312, -286, ..., 312. */
static DecimalProduct decimal_power(int e, int log2_e) {
  static const uint64_t powers[][3] = {
    {UINT64_C(0xbc807527ed3e12bc), UINT64_C(0xc605083704f5ecf2), UINT64_C(0x386520ce8b09eb5f)},
    {UINT64_C(0xf3a20279ed56d48a), UINT64_C(0x6b43527578c1110f), UINT64_C(0x4a675bba1b3e4595)},
    {UINT64_C(0x9d71ac8fada6c9b5), UINT64_C(0x6f773fc3603db4a9), UINT64_C(0x463d96ff273dc67d)},
    {UINT64_C(0xcb7ddcdda26da268), UINT64_C(0xa9942f5dcf7dfd09), UINT64_C(0xa65b51e266e44dbc)},
    {UINT64_C(0x8380dea93da4bc60), UINT64_C(0x4247cb9e59f71e6d), UINT64_C(0x78b7ab3af34a60c2)},
    {UINT64_C(0xa9f6d30a038d1dbc), UINT64_C(0x5e9fcf4ccd211f4c), UINT64_C(0x1bba65b9ef753137)},
    {UINT64_C(0xdbac6c247d62a583), UINT64_C(0xdf45f746b74abf39), UINT64_C(0x2aa7e69f329b8dfe)},
    {UINT64_C(0x8df5efabc5979c8f), UINT64_C(0xca8d3ffa1ef463c1), UINT64_C(0xd897747ed9d851e7)},
    {UINT64_C(0xb77ada0617e3bbcb), UINT64_C(0x09ce6ebb40173744), UINT64_C(0x9bf67d8dc7de180c)},
    {UINT64_C(0xed246723473e3813), UINT64_C(0x290123e9aab23b68), UINT64_C(0xa34e57b6d91267cb)},
    {UINT64_C(0x993fe2c6d07b7fab), UINT64_C(0xe546a8038efe4029), UINT64_C(0x259743c548f417eb)},
    {UINT64_C(0xc612062576589dda), UINT64_C(0x95364afe032a819d), UINT64_C(0x3cdc6e306568fc39)},
    {UINT64_C(0x8000000000000000), UINT64_C(0x0000000000000000), UINT64_C(0x0000000000000000)},
    {UINT64_C(0xa56fa5b99019a5c8), UINT64_C(0x0000000000000000), UINT64_C(0x0000000000000000)},
    {UINT64_C(0xd5d238a4abe98068), UINT64_C(0x72a4904598d6d880), UINT64_C(0x0000000000000000)},
    {UINT64_C(0x8a2dbf142dfcc7ab), UINT64_C(0x6e3569326c784337), UINT64_C(0x2a9f4d2505e3a400)},
    {UINT64_C(0xb2977ee300c50fe7), UINT64_C(0x58edec91ec2cb657), UINT64_C(0x862e6bfb46a972f4)},
    {UINT64_C(0xe6d3102ad96cec1d), UINT64_C(0xa60dc059157491e5), UINT64_C(0xf372bd3c103dd9a9)},
    {UINT64_C(0x952ab45cfa97a0b2), UINT64_C(0xdd945a747bf26183), UINT64_C(0x986082ae22e5e130)},
    {UINT64_C(0xc0cb28a98fcf3c7f), UINT64_C(0x84576a1bb416a7dd), UINT64_C(0xf3277f97a37c4634)},
    {UINT64_C(0xf92e0c3537826145), UINT64_C(0xa7709a56ccdf8a82), UINT64_C(0x866caba98a7e2dab)},
    {UINT64_C(0xa1075a24e4421730), UINT64_C(0xb24cf65b8612f81f), UINT64_C(0x9a37d253f9394bb6)},
    {UINT64_C(0xd01fef10a657842c), UINT64_C(0x2d2b7569b0432d85), UINT64_C(0x05ff7caf730b919d)},
    {UINT64_C(0x867f59a9d4bed6c0), UINT64_C(0x49ed8eabcccc485d), UINT64_C(0x5d86c07a6c671faf)},
    {UINT64_C(0xadd57a27d29339f6), UINT64_C(0x79c5db9af1f9b563), UINT64_C(0x511bf4381ab43a40)},
  };
  static const uint64_t five[] = {
    1, 5, 25, 125, 625, 3125, 15625, 78125, 390625, 1953125, 9765625,
    48828125, 244140625, 1220703125, UINT64_C(6103515625), UINT64_C(30517578125),
    UINT64_C(152587890625), UINT64_C(762939453125), UINT64_C(3814697265625),
    UINT64_C(19073486328125), UINT64_C(95367431640625), UINT64_C(476837158203125),
    UINT64_C(2384185791015625), UINT64_C(11920928955078125),
    UINT64_C(59604644775390625), UINT64_C(298023223876953125)
  };
  int r = (e + 312) % 26;
  const uint64_t *p = powers[(e + 312) / 26];
  uint64_t m = five[r];
  DecimalProduct mid = decimal_limb(p[1], m, decimal_mul(p[2], m).hi);
  DecimalProduct top = decimal_limb(p[0], m, mid.hi);
  int shift = log2_e - decimal_log2(e - r) - r + 2; // 2..61
  DecimalProduct g;
  g.hi = (top.hi << (64 - shift)) | (top.lo >> shift);
  g.lo = (top.lo << (64 - shift)) | (mid.lo >> shift);
  if (++g.lo == 0) ++g.hi;
  return g;
}

/* Round the high word to odd. An exact integer can have a nonzero low
   word from rounding the multiplier up. The middle word supplies the
   sticky bit without mistaking that error for a nonzero fraction. */
static uint64_t decimal_odd(DecimalProduct g, uint64_t x) {
  DecimalProduct v = decimal_limb(g.hi, x, decimal_mul(g.lo, x).hi);
  return v.hi | (v.lo > 1);
}

/* For a finite positive magnitude m * 2^q, find the shortest decimal
   digits * 10^k. Return the digits and store k in *power. */
static uint64_t decimal_shortest(uint64_t bits, int *power) {
  int biased = (int)(bits >> 52);
  uint64_t m = bits & UINT64_C(0xfffffffffffff);
  int irregular = biased > 1 && m == 0; // predecessor is half as far away
  if (biased) m |= UINT64_C(1) << 52;
  int q = (biased ? biased : 1) - 1075;
  // k = floor(log10(interval width)), width = 2^q or 3/4 * 2^q.
  int k = decimal_floor(q * 631306 - irregular * 262015, 1 << 21);
  int log2_e = decimal_log2(-k);
  // The high word of (x << h) * g scales x by 2^q / 10^k.
  int h = q + log2_e + 3; // 3..6
  DecimalProduct g = decimal_power(-k, log2_e);
  // Work in quarters of 10^k. Move open endpoints inward for odd m.
  uint64_t left = decimal_odd(g, (4 * m - 2 + irregular) << h) + (m & 1);
  uint64_t right = decimal_odd(g, (4 * m + 2) << h) - (m & 1);
  uint64_t center = decimal_odd(g, (4 * m) << h);
  uint64_t down = center / 4;
  // Width in [1,10) guarantees an integer and at most one multiple of ten.
  uint64_t tens = down / 10 * 10;
  uint64_t digits;
  if (4 * tens >= left) digits = tens;
  else if (4 * (tens + 10) <= right) digits = tens + 10;
  else if (4 * down < left) digits = down + 1;
  else if (4 * (down + 1) > right) digits = down;
  else digits = down + (center >= 4 * down + 2);
  while (digits % 10 == 0) {
    digits /= 10;
    ++k;
  }
  *power = k;
  return digits;
}

static int decimal_digits(uint64_t x, char *text) {
  int n = 0;
  do {
    text[n++] = (char)('0' + x % 10);
    x /= 10;
  } while (x);
  for (int i = 0; i < n / 2; ++i) {
    char c = text[i];
    text[i] = text[n - 1 - i];
    text[n - 1 - i] = c;
  }
  return n;
}

/* The smaller grids use their own round-trip and tie rules. */
static int decimal_narrow(double a, int format, char *text, int *point) {
  for (int i = 0; i <= 16; ++i) {
    snprintf(text, 40, "%.*e", i, a);
    if (format == REAL_F16 || format == REAL_BF16) {
      // Dtype::shortest tests successive significant digits on the target grid.
      if (round_half(strtod(text, NULL), format) == a) break;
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
        snprintf(text, 40, "%.*e", i, up);
        break;
      }
      if (fits) break;
    }
  }
  char *e = strchr(text, 'e');
  *point = atoi(e+1)+1;
  int digits = 0;
  for (char *c = text; c < e; ++c)
    if (*c != '.') text[digits++] = *c;
  return digits;
}

/* The longest finite binary64 spelling fits in the caller's 384 bytes. */
static size_t decimal_text(int64_t bits, unsigned char *out, size_t cap, int format, int debug) {
  if (cap < 384) return 0;
  uint64_t magnitude = (uint64_t)bits & INT64_MAX;
  if (magnitude > UINT64_C(0x7ff0000000000000)) { memcpy(out, "NaN", 3); return 3; }
  size_t n = 0;
  if (bits < 0) out[n++] = '-';
  if (magnitude == UINT64_C(0x7ff0000000000000)) { memcpy(out+n, "inf", 3); return n+3; }
  char text[40];
  int digits, point;
  if (format == REAL_F64) {
    int power = 0;
    uint64_t m = magnitude ? decimal_shortest(magnitude, &power) : 0;
    digits = decimal_digits(m, text);
    point = digits + power;
  } else {
    double a;
    memcpy(&a, &magnitude, sizeof a);
    digits = decimal_narrow(a, format, text, &point);
  }
  if (((debug == 1 && (point <= -4 || point > 16)) ||
       (debug == 2 && (point <= -6 || point > 9))) && magnitude) {
    out[n++] = text[0];
    if (digits > 1) out[n++] = '.';
    for (int i = 1; i < digits; ++i) out[n++] = text[i];
    out[n++] = 'e';
    int exponent = point - 1;
    if (exponent < 0) { out[n++] = '-'; exponent = -exponent; }
    return n + (size_t)decimal_digits((uint64_t)exponent, (char *)out + n);
  }
  if (point <= 0) out[n++] = '0';
  for (int i = point < 0 ? point : 0; i < digits || i < point; ++i) {
    if (i == point) out[n++] = '.';
    out[n++] = i >= 0 && i < digits ? text[i] : '0';
  }
  if (debug == 1 && digits <= point) { out[n++] = '.'; out[n++] = '0'; }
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

/* One digit, `digits` decimals and the exponent without padding: 1.50e7.
   The caller has the capacity of fixed_text. */
static inline size_t scientific_text(int64_t bits, int64_t digits, char *out) {
  double x;
  memcpy(&x, &bits, sizeof x);
  if (digits < 0 || digits > FIXED_DIGITS) return 0;
  if (!isfinite(x))
    return decimal_text(bits, (unsigned char *)out, FIXED_CAP, 0, 0);
  int n = snprintf(out, FIXED_CAP, "%.*e", (int)digits, x);
  if (n < 0 || n >= FIXED_CAP) return 0;
  char *e = strrchr(out, 'e');
  if (digits) e[-digits - 1] = '.';
  int exponent = atoi(e + 1);
  return (size_t)(e - out) + (size_t)snprintf(e, 8, "e%d", exponent);
}

#ifndef SHIKI_BOOTSTRAP_NUMBERS
static size_t user_float_text(int64_t bits, unsigned char *out, size_t cap) {
  return decimal_text(bits, out, cap, 0, 0);
}
#define SHIKI_BOOTSTRAP_TEXT user_float_text
#endif
