// Transcendental functions shared by every target (ADR 0135). A line-by-line
// port of crates/shiki-interpreter/src/fmath.rs (FreeBSD msun / musl via the
// libm crate), so JavaScript prints the same digits as the interpreter, native
// and wasm instead of whatever the engine's Math library rounds to.
// Copyright (C) 1993, 2004 by Sun Microsystems, Inc. All rights reserved.
// Developed at SunPro, a Sun Microsystems, Inc. business. Permission to use,
// copy, modify, and distribute this software is freely granted, provided
// that this notice is preserved.
const fmView = new DataView(new ArrayBuffer(8));
function fmHi(x) { fmView.setFloat64(0, x); return fmView.getUint32(0); }
function fmLo(x) { fmView.setFloat64(0, x); return fmView.getUint32(4); }
function fmWords(hi, lo) { fmView.setUint32(0, hi >>> 0); fmView.setUint32(4, lo >>> 0); return fmView.getFloat64(0); }
function fmWithHi(x, hi) { return fmWords(hi, fmLo(x)); }
function fmWithLo(x, lo) { return fmWords(fmHi(x), lo); }

function fmScalbn(x, n) {
  const x1p1023 = fmWords(0x7fe00000, 0), x1p53 = fmWords(0x43400000, 0), x1p_1022 = fmWords(0x00100000, 0);
  let y = x;
  if (n > 1023) {
    y *= x1p1023; n -= 1023;
    if (n > 1023) { y *= x1p1023; n -= 1023; if (n > 1023) n = 1023; }
  } else if (n < -1022) {
    y *= x1p_1022 * x1p53; n += 1022 - 53;
    if (n < -1022) { y *= x1p_1022 * x1p53; n += 1022 - 53; if (n < -1022) n = -1022; }
  }
  return y * fmWords((0x3ff + n) << 20, 0);
}

function fmCbrt(x) {
  const B1 = 715094163, B2 = 696219795;
  const P0 = 1.87595182427177009643, P1 = -1.88497979543377169875, P2 = 1.621429720105354466140,
    P3 = -0.758397934778766047437, P4 = 0.145996192886612446982;
  let h = fmHi(x), l = fmLo(x);
  let hx = h & 0x7fffffff;
  if (hx >= 0x7ff00000) return x + x;
  if (hx < 0x00100000) {
    const t = x * fmWords(0x43500000, 0);
    h = fmHi(t); l = fmLo(t);
    hx = h & 0x7fffffff;
    if (hx === 0) return x;
    hx = Math.floor(hx / 3) + B2;
  } else {
    hx = Math.floor(hx / 3) + B1;
  }
  let t = fmWords((h & 0x80000000) | hx, 0);
  let r = (t * t) * (t / x);
  t = t * ((P0 + r * (P1 + r * P2)) + ((r * r) * r) * (P3 + r * P4));
  // Round t to 34 significant bits: add 2^31 to the 64-bit pattern, then
  // clear the low 30 bits.
  let th = fmHi(t), tl = fmLo(t) + 0x80000000;
  if (tl > 0xffffffff) { tl -= 0x100000000; th = (th + 1) >>> 0; }
  t = fmWords(th, tl & 0xc0000000);
  const s = t * t;
  r = x / s;
  const w = t + t;
  r = (r - t) / (w + r);
  return t + t * r;
}

function fmKSin(x, y, iy) {
  const S1 = -1.66666666666666324348e-01, S2 = 8.33333333332248946124e-03, S3 = -1.98412698298579493134e-04,
    S4 = 2.75573137070700676789e-06, S5 = -2.50507602534068634195e-08, S6 = 1.58969099521155010221e-10;
  const z = x * x, w = z * z;
  const r = S2 + z * (S3 + z * S4) + z * w * (S5 + z * S6);
  const v = z * x;
  return iy === 0 ? x + v * (S1 + z * r) : x - ((z * (0.5 * y - v * r) - y) - v * S1);
}

function fmKCos(x, y) {
  const C1 = 4.16666666666666019037e-02, C2 = -1.38888888888741095749e-03, C3 = 2.48015872894767294178e-05,
    C4 = -2.75573143513906633035e-07, C5 = 2.08757232129817482790e-09, C6 = -1.13596475577881948265e-11;
  const z = x * x, w = z * z;
  const r = z * (C1 + z * (C2 + z * C3)) + w * w * (C4 + z * (C5 + z * C6));
  const hz = 0.5 * z;
  const w2 = 1.0 - hz;
  return w2 + (((1.0 - w2) - hz) + (z * r - x * y));
}

const FM_T = [3.33333333333334091986e-01, 1.33333333333201242699e-01, 5.39682539762260521377e-02,
  2.18694882948595424599e-02, 8.86323982359930005737e-03, 3.59207910759131235356e-03,
  1.45620945432529025516e-03, 5.88041240820264096874e-04, 2.46463134818469906812e-04,
  7.81794442939557092300e-05, 7.14072491382608190305e-05, -1.85586374855275456654e-05,
  2.59073051863633712884e-05];
function fmKTan(x, y, odd) {
  const T = FM_T, PIO4 = 7.85398163397448278999e-01, PIO4_LO = 3.06161699786838301793e-17;
  const hx = fmHi(x);
  const big = (hx & 0x7fffffff) >= 0x3FE59428;
  if (big) {
    if (hx >>> 31) { x = -x; y = -y; }
    x = (PIO4 - x) + (PIO4_LO - y);
    y = 0.0;
  }
  const z = x * x, w = z * z;
  let r = T[1] + w * (T[3] + w * (T[5] + w * (T[7] + w * (T[9] + w * T[11]))));
  let v = z * (T[2] + w * (T[4] + w * (T[6] + w * (T[8] + w * (T[10] + w * T[12])))));
  let s = z * x;
  r = y + z * (s * (r + v) + y) + s * T[0];
  const w2 = x + r;
  if (big) {
    s = 1 - 2 * odd;
    v = s - 2.0 * (x + (r - w2 * w2 / (w2 + s)));
    return (hx >>> 31) ? -v : v;
  }
  if (odd === 0) return w2;
  const w0 = fmWithLo(w2, 0);
  v = r - (w0 - x);
  const a = -1.0 / w2;
  const a0 = fmWithLo(a, 0);
  return a0 + a * (1.0 + a0 * w0 + a0 * v);
}

const FM_IPIO2 = [
  0xA2F983, 0x6E4E44, 0x1529FC, 0x2757D1, 0xF534DD, 0xC0DB62, 0x95993C, 0x439041, 0xFE5163,
  0xABDEBB, 0xC561B7, 0x246E3A, 0x424DD2, 0xE00649, 0x2EEA09, 0xD1921C, 0xFE1DEB, 0x1CB129,
  0xA73EE8, 0x8235F5, 0x2EBB44, 0x84E99C, 0x7026B4, 0x5F7E41, 0x3991D6, 0x398353, 0x39F49C,
  0x845F8B, 0xBDF928, 0x3B1FF8, 0x97FFDE, 0x05980F, 0xEF2F11, 0x8B5A0A, 0x6D1F6D, 0x367ECF,
  0x27CB09, 0xB74F46, 0x3F669E, 0x5FEA2D, 0x7527BA, 0xC7EBE5, 0xF17B3D, 0x0739F7, 0x8A5292,
  0xEA6BFB, 0x5FB11F, 0x8D5D08, 0x560330, 0x46FC7B, 0x6BABF0, 0xCFBC20, 0x9AF436, 0x1DA9E3,
  0x91615E, 0xE61B08, 0x659985, 0x5F14A0, 0x68408D, 0xFFD880, 0x4D7327, 0x310606, 0x1556CA,
  0x73A8C9, 0x60E27B, 0xC08C6B];
const FM_PIO2 = [1.57079625129699707031e+00, 7.54978941586159635335e-08, 5.39030252995776476554e-15,
  3.28200341580791294123e-22, 1.27065575308067607349e-29, 1.22933308981111328932e-36,
  2.73370053816464559624e-44, 2.16741683877804819444e-51];

// k_rem_pio2 with prec = 1 (two output words), the only precision used.
function fmRemPio2Large(x, y, e0) {
  const x1p24 = fmWords(0x41700000, 0), x1p_24 = fmWords(0x3e700000, 0);
  const nx = x.length, jk = 4, jp = jk;
  const f = new Array(20).fill(0), fq = new Array(20).fill(0), q = new Array(20).fill(0), iq = new Array(20).fill(0);
  let fw, n, ih, z;
  const jx = nx - 1;
  let jv = Math.trunc((e0 - 3) / 24);
  if (jv < 0) jv = 0;
  let q0 = e0 - 24 * (jv + 1);
  let j = jv - jx;
  const m = jx + jk;
  for (let i = 0; i <= m; i++, j++) f[i] = j < 0 ? 0 : FM_IPIO2[j];
  for (let i = 0; i <= jk; i++) {
    fw = 0;
    for (let k = 0; k <= jx; k++) fw += x[k] * f[jx + i - k];
    q[i] = fw;
  }
  let jz = jk;
  for (;;) {
    let i = 0;
    z = q[jz];
    for (let k = jz; k >= 1; k--) {
      fw = Math.trunc(x1p_24 * z);
      iq[i] = Math.trunc(z - x1p24 * fw);
      z = q[k - 1] + fw;
      i++;
    }
    z = fmScalbn(z, q0);
    z -= 8.0 * Math.floor(z * 0.125);
    n = Math.trunc(z);
    z -= n;
    ih = 0;
    if (q0 > 0) {
      i = iq[jz - 1] >> (24 - q0);
      n += i;
      iq[jz - 1] -= i << (24 - q0);
      ih = iq[jz - 1] >> (23 - q0);
    } else if (q0 === 0) {
      ih = iq[jz - 1] >> 23;
    } else if (z >= 0.5) {
      ih = 2;
    }
    if (ih > 0) {
      n += 1;
      let carry = 0;
      for (let k = 0; k < jz; k++) {
        const v = iq[k];
        if (carry === 0) {
          if (v !== 0) { carry = 1; iq[k] = 0x1000000 - v; }
        } else {
          iq[k] = 0xffffff - v;
        }
      }
      if (q0 === 1) iq[jz - 1] &= 0x7fffff;
      else if (q0 === 2) iq[jz - 1] &= 0x3fffff;
      if (ih === 2) {
        z = 1 - z;
        if (carry !== 0) z -= fmScalbn(1, q0);
      }
    }
    if (z === 0) {
      let acc = 0;
      for (let k = jz - 1; k >= jk; k--) acc |= iq[k];
      if (acc === 0) {
        let k = 1;
        while (iq[jk - k] === 0) k++;
        for (let t = jz + 1; t <= jz + k; t++) {
          f[jx + t] = FM_IPIO2[jv + t];
          fw = 0;
          for (let s = 0; s <= jx; s++) fw += x[s] * f[jx + t - s];
          q[t] = fw;
        }
        jz += k;
        continue;
      }
    }
    break;
  }
  if (z === 0) {
    jz -= 1; q0 -= 24;
    while (iq[jz] === 0) { jz -= 1; q0 -= 24; }
  } else {
    z = fmScalbn(z, -q0);
    if (z >= x1p24) {
      fw = Math.trunc(x1p_24 * z);
      iq[jz] = Math.trunc(z - x1p24 * fw);
      jz += 1; q0 += 24;
      iq[jz] = fw;
    } else {
      iq[jz] = Math.trunc(z);
    }
  }
  fw = fmScalbn(1, q0);
  for (let i = jz; i >= 0; i--) { q[i] = fw * iq[i]; fw *= x1p_24; }
  for (let i = jz; i >= 0; i--) {
    fw = 0;
    for (let k = 0; k <= jp && k <= jz - i; k++) fw += FM_PIO2[k] * q[i + k];
    fq[jz - i] = fw;
  }
  fw = 0;
  for (let i = jz; i >= 0; i--) fw += fq[i];
  y[0] = ih === 0 ? fw : -fw;
  fw = fq[0] - fw;
  for (let i = 1; i <= jz; i++) fw += fq[i];
  y[1] = ih === 0 ? fw : -fw;
  return n & 7;
}

const FM_INV_PIO2 = 6.36619772367581382433e-01, FM_PIO2_1 = 1.57079632673412561417e+00,
  FM_PIO2_1T = 6.07710050650619224932e-11, FM_PIO2_2 = 6.07710050630396597660e-11,
  FM_PIO2_2T = 2.02226624879595063154e-21, FM_PIO2_3 = 2.02226624871116645580e-21,
  FM_PIO2_3T = 8.47842766036889956997e-32, FM_TO_INT = 1.5 / 2.2204460492503131e-16;
function fmRemPio2Medium(x, ix) {
  const fn = (x * FM_INV_PIO2 + FM_TO_INT) - FM_TO_INT;
  const n = fn | 0;
  let r = x - fn * FM_PIO2_1;
  let w = fn * FM_PIO2_1T;
  let y0 = r - w;
  const ex = ix >>> 20;
  let ey = (fmHi(y0) >>> 20) & 0x7ff;
  if (ex - ey > 16) {
    let t = r;
    w = fn * FM_PIO2_2;
    r = t - w;
    w = fn * FM_PIO2_2T - ((t - r) - w);
    y0 = r - w;
    ey = (fmHi(y0) >>> 20) & 0x7ff;
    if (ex - ey > 49) {
      t = r;
      w = fn * FM_PIO2_3;
      r = t - w;
      w = fn * FM_PIO2_3T - ((t - r) - w);
      y0 = r - w;
    }
  }
  return [n, y0, (r - y0) - w];
}

function fmRemPio2(x) {
  const hx = fmHi(x);
  const sign = hx >>> 31;
  const ix = hx & 0x7fffffff;
  const near = (k) => {
    if (sign === 0) {
      const z = x - k * FM_PIO2_1, y0 = z - k * FM_PIO2_1T;
      return [k, y0, (z - y0) - k * FM_PIO2_1T];
    }
    const z = x + k * FM_PIO2_1, y0 = z + k * FM_PIO2_1T;
    return [-k, y0, (z - y0) + k * FM_PIO2_1T];
  };
  if (ix <= 0x400f6a7a) {
    if ((ix & 0xfffff) === 0x921fb) return fmRemPio2Medium(x, ix);
    return near(ix <= 0x4002d97c ? 1 : 2);
  }
  if (ix <= 0x401c463b) {
    if (ix <= 0x4015fdbc) {
      if (ix === 0x4012d97c) return fmRemPio2Medium(x, ix);
      return near(3);
    }
    if (ix === 0x401921fb) return fmRemPio2Medium(x, ix);
    return near(4);
  }
  if (ix < 0x413921fb) return fmRemPio2Medium(x, ix);
  if (ix >= 0x7ff00000) { const y0 = x - x; return [0, y0, y0]; }
  let z = fmWords((hx & 0x000fffff) | ((0x3ff + 23) << 20), fmLo(x));
  const x1p24 = fmWords(0x41700000, 0);
  const tx = [0, 0, 0];
  for (let i = 0; i < 2; i++) { tx[i] = Math.trunc(z); z = (z - tx[i]) * x1p24; }
  tx[2] = z;
  let i = 2;
  while (i !== 0 && tx[i] === 0) i--;
  const ty = [0, 0];
  const n = fmRemPio2Large(tx.slice(0, i + 1), ty, (ix >> 20) - (0x3ff + 23));
  return sign !== 0 ? [-n, -ty[0], -ty[1]] : [n, ty[0], ty[1]];
}

function fmSin(x) {
  const ix = fmHi(x) & 0x7fffffff;
  if (ix <= 0x3fe921fb) return ix < 0x3e500000 ? x : fmKSin(x, 0, 0);
  if (ix >= 0x7ff00000) return x - x;
  const [n, y0, y1] = fmRemPio2(x);
  switch (n & 3) {
    case 0: return fmKSin(y0, y1, 1);
    case 1: return fmKCos(y0, y1);
    case 2: return -fmKSin(y0, y1, 1);
    default: return -fmKCos(y0, y1);
  }
}

function fmCos(x) {
  const ix = fmHi(x) & 0x7fffffff;
  if (ix <= 0x3fe921fb) {
    if (ix < 0x3e46a09e && Math.trunc(x) === 0) return 1.0;
    return fmKCos(x, 0);
  }
  if (ix >= 0x7ff00000) return x - x;
  const [n, y0, y1] = fmRemPio2(x);
  switch (n & 3) {
    case 0: return fmKCos(y0, y1);
    case 1: return -fmKSin(y0, y1, 1);
    case 2: return -fmKCos(y0, y1);
    default: return fmKSin(y0, y1, 1);
  }
}

function fmTan(x) {
  const ix = fmHi(x) & 0x7fffffff;
  if (ix <= 0x3fe921fb) return ix < 0x3e400000 ? x : fmKTan(x, 0, 0);
  if (ix >= 0x7ff00000) return Number.isNaN(x) ? x + x : NaN;
  const [n, y0, y1] = fmRemPio2(x);
  return fmKTan(y0, y1, n & 1);
}

const FM_PIO2_HI = 1.57079632679489655800e+00, FM_PIO2_LO = 6.12323399573676603587e-17;
function fmAsinR(z) {
  const p = z * (1.66666666666666657415e-01 + z * (-3.25565818622400915405e-01 + z * (2.01212532134862925881e-01 +
    z * (-4.00555345006794114027e-02 + z * (7.91534994289814532176e-04 + z * 3.47933107596021167570e-05)))));
  const q = 1.0 + z * (-2.40339491173441421878e+00 + z * (2.02094576023350569471e+00 +
    z * (-6.88283971605453293030e-01 + z * 7.70381505559019352791e-02)));
  return p / q;
}

function fmAsin(x) {
  const hx = fmHi(x), ix = hx & 0x7fffffff;
  if (ix >= 0x3ff00000) {
    if (((ix - 0x3ff00000) | fmLo(x)) === 0) return x * FM_PIO2_HI + fmWords(0x38700000, 0);
    return Number.isNaN(x) ? x + x : NaN;
  }
  if (ix < 0x3fe00000) {
    if (ix >= 0x00100000 && ix < 0x3e500000) return x;
    return x + x * fmAsinR(x * x);
  }
  const z = (1.0 - Math.abs(x)) * 0.5;
  const s = Math.sqrt(z);
  const r = fmAsinR(z);
  if (ix >= 0x3fef3333) {
    x = FM_PIO2_HI - (2 * (s + s * r) - FM_PIO2_LO);
  } else {
    const f = fmWithLo(s, 0);
    const c = (z - f * f) / (s + f);
    x = 0.5 * FM_PIO2_HI - (2.0 * s * r - (FM_PIO2_LO - 2.0 * c) - (0.5 * FM_PIO2_HI - 2.0 * f));
  }
  return (hx >>> 31) ? -x : x;
}

function fmAcos(x) {
  const tiny = fmWords(0x38700000, 0);
  const hx = fmHi(x), ix = hx & 0x7fffffff;
  if (ix >= 0x3ff00000) {
    if (((ix - 0x3ff00000) | fmLo(x)) === 0) return (hx >>> 31) ? 2 * FM_PIO2_HI + tiny : 0;
    return Number.isNaN(x) ? x + x : NaN;
  }
  if (ix < 0x3fe00000) {
    if (ix <= 0x3c600000) return FM_PIO2_HI + tiny;
    return FM_PIO2_HI - (x - (FM_PIO2_LO - x * fmAsinR(x * x)));
  }
  if (hx >>> 31) {
    const z = (1.0 + x) * 0.5, s = Math.sqrt(z);
    const w = fmAsinR(z) * s - FM_PIO2_LO;
    return 2 * (FM_PIO2_HI - (s + w));
  }
  const z = (1.0 - x) * 0.5, s = Math.sqrt(z);
  const df = fmWithLo(s, 0);
  const c = (z - df * df) / (s + df);
  const w = fmAsinR(z) * s + c;
  return 2 * (df + w);
}

const FM_ATANHI = [4.63647609000806093515e-01, 7.85398163397448278999e-01, 9.82793723247329054082e-01, 1.57079632679489655800e+00];
const FM_ATANLO = [2.26987774529616870924e-17, 3.06161699786838301793e-17, 1.39033110312309984516e-17, 6.12323399573676603587e-17];
const FM_AT = [3.33333333333329318027e-01, -1.99999999998764832476e-01, 1.42857142725034663711e-01,
  -1.11111104054623557880e-01, 9.09088713343650656196e-02, -7.69187620504482999495e-02,
  6.66107313738753120669e-02, -5.83357013379057348645e-02, 4.97687799461593236017e-02,
  -3.65315727442169155270e-02, 1.62858201153657823623e-02];
function fmAtan(x) {
  const AT = FM_AT;
  const hx = fmHi(x), sign = hx >>> 31, ix = hx & 0x7fffffff;
  if (ix >= 0x44100000) {
    if (Number.isNaN(x)) return x;
    const z = FM_ATANHI[3] + fmWords(0, 0x03800000);
    return sign ? -z : z;
  }
  let id;
  if (ix < 0x3fdc0000) {
    if (ix < 0x3e400000) return x;
    id = -1;
  } else {
    x = Math.abs(x);
    if (ix < 0x3ff30000) {
      if (ix < 0x3fe60000) { x = (2 * x - 1) / (2 + x); id = 0; }
      else { x = (x - 1) / (x + 1); id = 1; }
    } else if (ix < 0x40038000) { x = (x - 1.5) / (1 + 1.5 * x); id = 2; }
    else { x = -1 / x; id = 3; }
  }
  const z = x * x, w = z * z;
  const s1 = z * (AT[0] + w * (AT[2] + w * (AT[4] + w * (AT[6] + w * (AT[8] + w * AT[10])))));
  const s2 = w * (AT[1] + w * (AT[3] + w * (AT[5] + w * (AT[7] + w * AT[9]))));
  if (id < 0) return x - x * (s1 + s2);
  const r = FM_ATANHI[id] - (x * (s1 + s2) - FM_ATANLO[id] - x);
  return sign ? -r : r;
}

function fmAtan2(y, x) {
  const PI = 3.1415926535897931160E+00, PI_LO = 1.2246467991473531772E-16;
  if (Number.isNaN(x) || Number.isNaN(y)) return x + y;
  let ix = fmHi(x), iy = fmHi(y);
  const lx = fmLo(x), ly = fmLo(y);
  if ((((ix - 0x3ff00000) >>> 0) | lx) === 0) return fmAtan(y);
  const m = ((iy >>> 31) & 1) | ((ix >>> 30) & 2);
  ix &= 0x7fffffff; iy &= 0x7fffffff;
  if ((iy | ly) === 0) return m === 0 || m === 1 ? y : m === 2 ? PI : -PI;
  if ((ix | lx) === 0) return m & 1 ? -PI / 2 : PI / 2;
  if (ix === 0x7ff00000) {
    if (iy === 0x7ff00000) return [PI / 4, -PI / 4, 3 * PI / 4, -3 * PI / 4][m];
    return [0, -0, PI, -PI][m];
  }
  if (ix + (64 << 20) < iy || iy === 0x7ff00000) return m & 1 ? -PI / 2 : PI / 2;
  const z = (m & 2) && iy + (64 << 20) < ix ? 0 : fmAtan(Math.abs(y / x));
  switch (m) {
    case 0: return z;
    case 1: return -z;
    case 2: return PI - (z - PI_LO);
    default: return (z - PI_LO) - PI;
  }
}

const FM_LN2_HI = 6.93147180369123816490e-01, FM_LN2_LO = 1.90821492927058770002e-10,
  FM_INVLN2 = 1.44269504088896338700e+00;
function fmExp(x) {
  const P1 = 1.66666666666666019037e-01, P2 = -2.77777777770155933842e-03, P3 = 6.61375632143793436117e-05,
    P4 = -1.65339022054652515390e-06, P5 = 4.13813679705723846039e-08;
  let hx = fmHi(x);
  const sign = hx >>> 31;
  hx &= 0x7fffffff;
  if (hx >= 0x4086232b) {
    if (Number.isNaN(x)) return x;
    if (x > 709.782712893383973096) return x * fmWords(0x7fe00000, 0);
    if (x < -708.39641853226410622 && x < -745.13321910194110842) return 0;
  }
  let hi, lo, k;
  if (hx > 0x3fd62e42) {
    k = hx >= 0x3ff0a2b2 ? Math.trunc(FM_INVLN2 * x + (sign ? -0.5 : 0.5)) : 1 - sign - sign;
    hi = x - k * FM_LN2_HI;
    lo = k * FM_LN2_LO;
    x = hi - lo;
  } else if (hx > 0x3e300000) {
    k = 0; hi = x; lo = 0;
  } else {
    return 1 + x;
  }
  const xx = x * x;
  const c = x - xx * (P1 + xx * (P2 + xx * (P3 + xx * (P4 + xx * P5))));
  const y = 1 + (x * c / (2 - c) - lo + hi);
  return k === 0 ? y : fmScalbn(y, k);
}

function fmExpm1(x) {
  const Q1 = -3.33333333333331316428e-02, Q2 = 1.58730158725481460165e-03, Q3 = -7.93650757867487942473e-05,
    Q4 = 4.00821782732936239552e-06, Q5 = -2.01099218183624371326e-07;
  const h = fmHi(x), hx = h & 0x7fffffff, sign = h >>> 31;
  if (hx >= 0x4043687A) {
    if (Number.isNaN(x)) return x;
    if (sign) return -1;
    if (x > 7.09782712893383973096e+02) return x * fmWords(0x7fe00000, 0);
  }
  let hi, lo, k, c;
  if (hx > 0x3fd62e42) {
    if (hx < 0x3FF0A2B2) {
      if (sign === 0) { hi = x - FM_LN2_HI; lo = FM_LN2_LO; k = 1; }
      else { hi = x + FM_LN2_HI; lo = -FM_LN2_LO; k = -1; }
    } else {
      k = Math.trunc(FM_INVLN2 * x + (sign ? -0.5 : 0.5));
      hi = x - k * FM_LN2_HI;
      lo = k * FM_LN2_LO;
    }
    x = hi - lo;
    c = (hi - x) - lo;
  } else if (hx < 0x3c900000) {
    return x;
  } else {
    c = 0; k = 0;
  }
  const hfx = 0.5 * x, hxs = x * hfx;
  const r1 = 1.0 + hxs * (Q1 + hxs * (Q2 + hxs * (Q3 + hxs * (Q4 + hxs * Q5))));
  const t = 3.0 - r1 * hfx;
  let e = hxs * ((r1 - t) / (6.0 - x * t));
  if (k === 0) return x - (x * e - hxs);
  e = x * (e - c) - c;
  e -= hxs;
  if (k === -1) return 0.5 * (x - e) - 0.5;
  if (k === 1) return x < -0.25 ? -2.0 * (e - (x + 0.5)) : 1.0 + 2.0 * (x - e);
  const twopk = fmWords((0x3ff + k) << 20, 0);
  let y;
  if (k < 0 || k > 56) {
    y = x - e + 1.0;
    y = k === 1024 ? y * 2.0 * fmWords(0x7fe00000, 0) : y * twopk;
    return y - 1.0;
  }
  const uf = fmWords((0x3ff - k) << 20, 0);
  return k < 20 ? (x - e + (1.0 - uf)) * twopk : (x - (e + uf) + 1.0) * twopk;
}

// The argument reduction shared by log, log2 and log10: either a special
// result or [k, f, hfsq, s, r] with x = 2^k * (1 + f).
function fmLogReduce(x) {
  const LG1 = 6.666666666666735130e-01, LG2 = 3.999999999940941908e-01, LG3 = 2.857142874366239149e-01,
    LG4 = 2.222219843214978396e-01, LG5 = 1.818357216161805012e-01, LG6 = 1.531383769920937332e-01,
    LG7 = 1.479819860511658591e-01;
  let hx = fmHi(x), lx = fmLo(x);
  let k = 0;
  if (hx < 0x00100000 || (hx >>> 31) !== 0) {
    if (((hx & 0x7fffffff) | lx) === 0) return -1 / (x * x);
    if (hx >>> 31) return (x - x) / 0.0;
    k -= 54;
    x *= fmWords(0x43500000, 0);
    hx = fmHi(x); lx = fmLo(x);
  } else if (hx >= 0x7ff00000) {
    return x;
  } else if (hx === 0x3ff00000 && lx === 0) {
    return 0;
  }
  hx += 0x3ff00000 - 0x3fe6a09e;
  k += (hx >>> 20) - 0x3ff;
  hx = (hx & 0x000fffff) + 0x3fe6a09e;
  x = fmWords(hx, lx);
  const f = x - 1.0;
  const hfsq = 0.5 * f * f;
  const s = f / (2.0 + f);
  const z = s * s, w = z * z;
  const t1 = w * (LG2 + w * (LG4 + w * LG6));
  const t2 = z * (LG1 + w * (LG3 + w * (LG5 + w * LG7)));
  return [k, f, hfsq, s, t2 + t1];
}

function fmLog(x) {
  const reduced = fmLogReduce(x);
  if (typeof reduced === "number") return reduced;
  const [k, f, hfsq, s, r] = reduced;
  return s * (hfsq + r) + k * FM_LN2_LO - hfsq + f + k * FM_LN2_HI;
}

function fmLog2(x) {
  const IVLN2HI = 1.44269504072144627571e+00, IVLN2LO = 1.67517131648865118353e-10;
  const reduced = fmLogReduce(x);
  if (typeof reduced === "number") return reduced;
  const [k, f, hfsq, s, r] = reduced;
  const hi = fmWithLo(f - hfsq, 0);
  const lo = f - hi - hfsq + s * (hfsq + r);
  let valHi = hi * IVLN2HI;
  let valLo = (lo + hi) * IVLN2LO + lo * IVLN2HI;
  const w = k + valHi;
  valLo += (k - w) + valHi;
  valHi = w;
  return valLo + valHi;
}

function fmLog10(x) {
  const IVLN10HI = 4.34294481878168880939e-01, IVLN10LO = 2.50829467116452752298e-11,
    LOG10_2HI = 3.01029995663611771306e-01, LOG10_2LO = 3.69423907715893078616e-13;
  const reduced = fmLogReduce(x);
  if (typeof reduced === "number") return reduced;
  const [k, f, hfsq, s, r] = reduced;
  const hi = fmWithLo(f - hfsq, 0);
  const lo = f - hi - hfsq + s * (hfsq + r);
  let valHi = hi * IVLN10HI;
  const y = k * LOG10_2HI;
  let valLo = k * LOG10_2LO + (lo + hi) * IVLN10LO + lo * IVLN10HI;
  const w = y + valHi;
  valLo += (y - w) + valHi;
  valHi = w;
  return valLo + valHi;
}

function fmPow(x, y) {
  const BP = [1.0, 1.5], DP_H = [0.0, 5.84962487220764160156e-01], DP_L = [0.0, 1.35003920212974897128e-08];
  const TWO53 = 9007199254740992.0, HUGE = 1.0e300, TINY = 1.0e-300;
  const L1 = 5.99999999999994648725e-01, L2 = 4.28571428578550184252e-01, L3 = 3.33333329818377432918e-01,
    L4 = 2.72728123808534006489e-01, L5 = 2.30660745775561754067e-01, L6 = 2.06975017800338417784e-01;
  const P1 = 1.66666666666666019037e-01, P2 = -2.77777777770155933842e-03, P3 = 6.61375632143793436117e-05,
    P4 = -1.65339022054652515390e-06, P5 = 4.13813679705723846039e-08;
  const LG2 = 6.93147180559945286227e-01, LG2_H = 6.93147182464599609375e-01, LG2_L = -1.90465429995776804525e-09;
  const OVT = 8.0085662595372944372e-017, CP = 9.61796693925975554329e-01, CP_H = 9.61796700954437255859e-01,
    CP_L = -7.02846165095275826516e-09, IVLN2 = 1.44269504088896338700e+00, IVLN2_H = 1.44269502162933349609e+00,
    IVLN2_L = 1.92596299112661746887e-08;
  const hx = fmHi(x) | 0, lx = fmLo(x), hy = fmHi(y) | 0, ly = fmLo(y);
  let ix = hx & 0x7fffffff;
  const iy = hy & 0x7fffffff;
  if ((iy | ly) === 0) return 1.0;
  if (hx === 0x3ff00000 && lx === 0) return 1.0;
  if (ix > 0x7ff00000 || (ix === 0x7ff00000 && lx !== 0) || iy > 0x7ff00000 || (iy === 0x7ff00000 && ly !== 0)) {
    return x + y;
  }
  let yisint = 0, k, j;
  if (hx < 0) {
    if (iy >= 0x43400000) {
      yisint = 2;
    } else if (iy >= 0x3ff00000) {
      k = (iy >> 20) - 0x3ff;
      if (k > 20) {
        j = ly >>> (52 - k);
        if ((j << (52 - k)) === (ly | 0)) yisint = 2 - (j & 1);
      } else if (ly === 0) {
        j = iy >> (20 - k);
        if ((j << (20 - k)) === iy) yisint = 2 - (j & 1);
      }
    }
  }
  if (ly === 0) {
    if (iy === 0x7ff00000) {
      if (((ix - 0x3ff00000) | lx) === 0) return 1.0;
      if (ix >= 0x3ff00000) return hy >= 0 ? y : 0.0;
      return hy >= 0 ? 0.0 : -y;
    }
    if (iy === 0x3ff00000) return hy >= 0 ? x : 1.0 / x;
    if (hy === 0x40000000) return x * x;
    if (hy === 0x3fe00000 && hx >= 0) return Math.sqrt(x);
  }
  let ax = Math.abs(x);
  if (lx === 0 && (ix === 0x7ff00000 || ix === 0 || ix === 0x3ff00000)) {
    let z = ax;
    if (hy < 0) z = 1.0 / z;
    if (hx < 0) {
      if (((ix - 0x3ff00000) | yisint) === 0) z = (z - z) / (z - z);
      else if (yisint === 1) z = -z;
    }
    return z;
  }
  let s = 1.0;
  if (hx < 0) {
    if (yisint === 0) return (x - x) / (x - x);
    if (yisint === 1) s = -1.0;
  }
  let t1, t2;
  if (iy > 0x41e00000) {
    if (iy > 0x43f00000) {
      if (ix <= 0x3fefffff) return hy < 0 ? HUGE * HUGE : TINY * TINY;
      if (ix >= 0x3ff00000) return hy > 0 ? HUGE * HUGE : TINY * TINY;
    }
    if (ix < 0x3fefffff) return hy < 0 ? s * HUGE * HUGE : s * TINY * TINY;
    if (ix > 0x3ff00000) return hy > 0 ? s * HUGE * HUGE : s * TINY * TINY;
    const t = ax - 1.0;
    const w = (t * t) * (0.5 - t * (0.3333333333333333333333 - t * 0.25));
    const u = IVLN2_H * t;
    const v = t * IVLN2_L - w * IVLN2;
    t1 = fmWithLo(u + v, 0);
    t2 = v - (t1 - u);
  } else {
    let n = 0;
    if (ix < 0x00100000) {
      ax *= TWO53;
      n -= 53;
      ix = fmHi(ax) | 0;
    }
    n += (ix >> 20) - 0x3ff;
    j = ix & 0x000fffff;
    ix = j | 0x3ff00000;
    let kk;
    if (j <= 0x3988E) kk = 0;
    else if (j < 0xBB67A) kk = 1;
    else { kk = 0; n += 1; ix -= 0x00100000; }
    ax = fmWithHi(ax, ix);
    const u = ax - BP[kk];
    const v = 1.0 / (ax + BP[kk]);
    const ss = u * v;
    const sH = fmWithLo(ss, 0);
    let tH = fmWords((((ix >>> 1) | 0x20000000) + 0x00080000 + (kk << 18)) >>> 0, 0);
    let tL = ax - (tH - BP[kk]);
    const sL = v * ((u - sH * tH) - sH * tL);
    let s2 = ss * ss;
    let r = s2 * s2 * (L1 + s2 * (L2 + s2 * (L3 + s2 * (L4 + s2 * (L5 + s2 * L6)))));
    r += sL * (sH + ss);
    s2 = sH * sH;
    tH = fmWithLo(3.0 + s2 + r, 0);
    tL = r - ((tH - 3.0) - s2);
    const u2 = sH * tH;
    const v2 = sL * tH + tL * ss;
    const pH = fmWithLo(u2 + v2, 0);
    const pL = v2 - (pH - u2);
    const zH = CP_H * pH;
    const zL = CP_L * pH + pL * CP + DP_L[kk];
    const t = n;
    t1 = fmWithLo(((zH + zL) + DP_H[kk]) + t, 0);
    t2 = zL - (((t1 - t) - DP_H[kk]) - zH);
  }
  const y1 = fmWithLo(y, 0);
  const pL = (y - y1) * t1 + y * t2;
  let pH = y1 * t1;
  let z = pL + pH;
  j = fmHi(z) | 0;
  let i = fmLo(z) | 0;
  if (j >= 0x40900000) {
    if (((j - 0x40900000) | i) !== 0) return s * HUGE * HUGE;
    if (pL + OVT > z - pH) return s * HUGE * HUGE;
  } else if ((j & 0x7fffffff) >= 0x4090cc00) {
    if ((((j >>> 0) - 0xc090cc00) | i) !== 0) return s * TINY * TINY;
    if (pL <= z - pH) return s * TINY * TINY;
  }
  i = j & 0x7fffffff;
  k = (i >> 20) - 0x3ff;
  let n = 0;
  if (i > 0x3fe00000) {
    n = j + (0x00100000 >> (k + 1));
    k = ((n & 0x7fffffff) >> 20) - 0x3ff;
    const t = fmWords(n & ~(0x000fffff >> k), 0);
    n = ((n & 0x000fffff) | 0x00100000) >> (20 - k);
    if (j < 0) n = -n;
    pH -= t;
  }
  const t = fmWithLo(pL + pH, 0);
  const u = t * LG2_H;
  const v = (pL - (t - pH)) * LG2 + t * LG2_L;
  z = u + v;
  const w = v - (z - u);
  const tt = z * z;
  const tt1 = z - tt * (P1 + tt * (P2 + tt * (P3 + tt * (P4 + tt * P5))));
  const r = (z * tt1) / (tt1 - 2.0) - (w + z * w);
  z = 1.0 - (r - z);
  j = fmHi(z) | 0;
  j = (j + (n << 20)) | 0;
  z = (j >> 20) <= 0 ? fmScalbn(z, n) : fmWithHi(z, j);
  return s * z;
}

function fmExpo2(x) {
  const scale = fmWords((0x3ff + 1021) << 20, 0);
  return fmExp(x - fmWords(0x40962066, 0x151add8b)) * scale * scale;
}

function fmSinh(x) {
  const h = fmHi(x) >>> 31 ? -0.5 : 0.5;
  const absx = Math.abs(x);
  const w = fmHi(absx);
  if (w < 0x40862e42) {
    const t = fmExpm1(absx);
    if (w < 0x3ff00000) {
      if (w < 0x3ff00000 - (26 << 20)) return x;
      return h * (2.0 * t - t * t / (t + 1.0));
    }
    return h * (t + t / (t + 1.0));
  }
  return 2.0 * h * fmExpo2(absx);
}

function fmCosh(x) {
  x = Math.abs(x);
  const w = fmHi(x);
  if (w < 0x3fe62e42) {
    if (w < 0x3ff00000 - (26 << 20)) return 1;
    const t = fmExpm1(x);
    return 1 + t * t / (2 * (1 + t));
  }
  if (w < 0x40862e42) {
    const t = fmExp(x);
    return 0.5 * (t + 1 / t);
  }
  return fmExpo2(x);
}

function fmTanh(x) {
  const sign = fmHi(x) >>> 31;
  x = Math.abs(x);
  const w = fmHi(x);
  let t;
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

function fmSq(x) {
  const xc = x * (134217728 + 1);
  const xh = x - xc + xc;
  const xl = x - xh;
  const hi = x * x;
  return [hi, xh * xh - hi + 2 * xh * xl + xl * xl];
}

function fmHypot(x, y) {
  // Order |x| >= |y| by bit pattern, so NaN sorts above infinity as in C.
  let hx = fmHi(x) & 0x7fffffff, lx = fmLo(x), hy = fmHi(y) & 0x7fffffff, ly = fmLo(y);
  if (hx < hy || (hx === hy && lx < ly)) { [hx, lx, hy, ly] = [hy, ly, hx, lx]; }
  const ex = hx >>> 20, ey = hy >>> 20;
  x = fmWords(hx, lx);
  y = fmWords(hy, ly);
  if (ey === 0x7ff) return y;
  if (ex === 0x7ff || (hy | ly) === 0) return x;
  if (ex - ey > 64) return x + y;
  let z = 1;
  if (ex > 0x3ff + 510) {
    z = fmWords(0x6bb00000, 0); x *= fmWords(0x14300000, 0); y *= fmWords(0x14300000, 0);
  } else if (ey < 0x3ff - 450) {
    z = fmWords(0x14300000, 0); x *= fmWords(0x6bb00000, 0); y *= fmWords(0x6bb00000, 0);
  }
  const [hxx, lxx] = fmSq(x);
  const [hyy, lyy] = fmSq(y);
  return z * Math.sqrt(lyy + lxx + hyy + hxx);
}

function fmLog1p(x) {
  const LG1 = 6.666666666666735130e-01, LG2 = 3.999999999940941908e-01, LG3 = 2.857142874366239149e-01,
    LG4 = 2.222219843214978396e-01, LG5 = 1.818357216161805012e-01, LG6 = 1.531383769920937332e-01,
    LG7 = 1.479819860511658591e-01;
  const hx = fmHi(x);
  let k = 1, c = 0, f = 0;
  if (hx < 0x3fda827a || (hx >>> 31) !== 0) {
    if (hx >= 0xbff00000) return x === -1 ? x / 0.0 : (x - x) / 0.0;
    if (((hx << 1) >>> 0) < (0x3ca00000 << 1)) return x;
    if (hx <= 0xbfd2bec4) { k = 0; c = 0; f = x; }
  } else if (hx >= 0x7ff00000) {
    return x;
  }
  if (k > 0) {
    const u = 1 + x;
    let hu = fmHi(u);
    hu += 0x3ff00000 - 0x3fe6a09e;
    k = (hu >>> 20) - 0x3ff;
    if (k < 54) {
      c = k >= 2 ? 1 - (u - x) : x - (u - 1);
      c /= u;
    } else {
      c = 0;
    }
    hu = (hu & 0x000fffff) + 0x3fe6a09e;
    f = fmWords(hu, fmLo(u)) - 1;
  }
  const hfsq = 0.5 * f * f;
  const s = f / (2.0 + f);
  const z = s * s, w = z * z;
  const t1 = w * (LG2 + w * (LG4 + w * LG6));
  const t2 = z * (LG1 + w * (LG3 + w * (LG5 + w * LG7)));
  const r = t2 + t1;
  return s * (hfsq + r) + (k * FM_LN2_LO + c) - hfsq + f + k * FM_LN2_HI;
}

const FM_LN2 = 0.693147180559945309417232121458176568;
function fmAsinh(x) {
  const h = fmHi(x), e = (h >>> 20) & 0x7ff, sign = h >>> 31;
  x = Math.abs(x);
  if (e >= 0x3ff + 26) x = fmLog(x) + FM_LN2;
  else if (e >= 0x3ff + 1) x = fmLog(2.0 * x + 1.0 / (Math.sqrt(x * x + 1.0) + x));
  else if (e >= 0x3ff - 26) x = fmLog1p(x + x * x / (Math.sqrt(x * x + 1.0) + 1.0));
  return sign ? -x : x;
}

function fmAcosh(x) {
  if (x < 1.0) return NaN;
  const e = (fmHi(x) >>> 20) & 0x7ff;
  if (e < 0x3ff + 1) return fmLog1p(x - 1.0 + Math.sqrt((x - 1.0) * (x - 1.0) + 2.0 * (x - 1.0)));
  if (e < 0x3ff + 26) return fmLog(2.0 * x - 1.0 / (x + Math.sqrt(x * x - 1.0)));
  return fmLog(x) + FM_LN2;
}

function fmAtanh(x) {
  const h = fmHi(x), e = (h >>> 20) & 0x7ff, sign = h >>> 31;
  let y = Math.abs(x);
  if (e < 0x3ff - 1) {
    if (e >= 0x3ff - 32) y = 0.5 * fmLog1p(2.0 * y + 2.0 * y * y / (1.0 - y));
  } else {
    y = 0.5 * fmLog1p(2.0 * (y / (1.0 - y)));
  }
  return sign ? -y : y;
}

// Correctly rounded x * y + z (F64.mul_add, ADR 0137), mirroring fma in
// fmath.rs: the exact sum as a BigInt, rounded once at the precision of
// the result (fewer bits when it is subnormal).
function fmaF64(x, y, z) {
  if (!Number.isFinite(x) || !Number.isFinite(y)) return x * y + z;
  // A finite product never cancels an infinity, even if it overflows.
  if (!Number.isFinite(z)) return z;
  if (x === 0 || y === 0) return x * y + z;
  // One rounding of the exact product keeps the sign of a tiny result.
  if (z === 0) return x * y;
  const p = x * y, ap = Math.abs(p);
  if (ap >= 2 ** -900 && ap < 2 ** 1000 && Math.abs(x) < 2 ** 995 && Math.abs(y) < 2 ** 995) {
    // Dekker's exact product error: when it is zero, p + z rounds once.
    const split = (a) => { const t = 134217729 * a; const hi = t - (t - a); return [hi, a - hi]; };
    const [xh, xl] = split(x), [yh, yl] = split(y);
    if (((xh * yh - p) + xh * yl + xl * yh) + xl * yl === 0) return p + z;
  }
  const parts = (d) => {
    const hi = fmHi(d), exp = (hi >>> 20) & 0x7ff;
    let mant = (BigInt(hi & 0xfffff) << 32n) | BigInt(fmLo(d));
    if (exp !== 0) mant |= 1n << 52n;
    return [hi >>> 31 ? -mant : mant, Math.max(exp, 1) - 1075];
  };
  const [mx, ex] = parts(x), [my, ey] = parts(y), [mz, ez] = parts(z);
  const ep = ex + ey, e = Math.min(ep, ez);
  const sum = ((mx * my) << BigInt(ep - e)) + (mz << BigInt(ez - e));
  if (sum === 0n) return 0;
  const mag = sum < 0n ? -sum : sum;
  const top = mag.toString(2).length - 1;
  // Keep 53 bits, or fewer where the result is subnormal.
  const cut = Math.max(top - 52, -1074 - e);
  let kept = mag, scale = e;
  if (cut > 0) {
    const c = BigInt(cut), half = 1n << (c - 1n), dropped = mag & ((1n << c) - 1n);
    kept = mag >> c;
    if (dropped > half || (dropped === half && (kept & 1n) === 1n)) kept += 1n;
    scale += cut;
  }
  // kept < 2^54 is exact; each scaling step is exact or overflows.
  let r = Number(kept);
  while (scale > 1000) { r *= 2 ** 1000; scale -= 1000; }
  while (scale < -1000) { r *= 2 ** -1000; scale += 1000; }
  r *= 2 ** scale;
  return sum < 0n ? -r : r;
}

export {
  fmPow, fmAtan2, fmHypot, fmSin, fmCos, fmTan, fmAsin, fmAcos, fmAtan,
  fmExp, fmLog, fmLog10, fmLog2, fmSinh, fmCosh, fmTanh, fmCbrt,
};
