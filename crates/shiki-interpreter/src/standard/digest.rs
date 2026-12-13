//! Dependency-free digests and identifiers shared by every target.
//!
//! Each algorithm follows its published reference: RFC 1321 (MD5),
//! FIPS 180-4 (SHA-1, SHA-256, SHA-512), FIPS 202 (SHA3-256, SHA3-512),
//! the BLAKE3 reference implementation, xxHash 0.8 (XXH64, XXH3-128),
//! SipHash-2-4, RFC 2104 (HMAC), RFC 9562 (UUID), the ULID specification
//! and nanoid's `customRandom`. Only `std` arithmetic is used, so the
//! interpreter, native and WebAssembly builds produce identical bytes.
//!
//! Streaming hashers are plain byte arrays owned by the guest. Every update
//! decodes and validates the state, so a damaged state yields `Err` and never
//! a panic, an unbounded allocation or a silently wrapped length counter.
use super::{Data, array_slice, bytes, int, result, string, text};
use crate::value::Value as V;
use shiki_syntax::{Fallible, Literal as L, Span};

/// Total bytes one streaming hasher may absorb: 2^61 - 1 keeps every bit
/// length inside the 64-bit counters of MD5, SHA-1 and SHA-2.
const STREAM_LIMIT: u64 = (1 << 61) - 1;
const STATE_MAGIC: u8 = 0x53;
const STATE_VERSION: u8 = 1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Alg {
    Md5 = 1,
    Sha1 = 2,
    Sha256 = 3,
    Sha512 = 4,
    Sha3_256 = 5,
    Sha3_512 = 6,
    Blake3 = 7,
    Xxh64 = 8,
    Xxh3_128 = 9,
}

const ALGS: [Alg; 9] = [
    Alg::Md5,
    Alg::Sha1,
    Alg::Sha256,
    Alg::Sha512,
    Alg::Sha3_256,
    Alg::Sha3_512,
    Alg::Blake3,
    Alg::Xxh64,
    Alg::Xxh3_128,
];

fn algorithm(name: &str) -> Data<Alg> {
    Ok(match name {
        "md5" => Alg::Md5,
        "sha1" => Alg::Sha1,
        "sha256" => Alg::Sha256,
        "sha512" => Alg::Sha512,
        "sha3-256" => Alg::Sha3_256,
        "sha3-512" => Alg::Sha3_512,
        "blake3" => Alg::Blake3,
        "xxh64" => Alg::Xxh64,
        "xxh3-128" => Alg::Xxh3_128,
        _ => return Err(format!("unknown hash algorithm {name:?}")),
    })
}

fn seed_of(alg: Alg, seed: i64) -> Data<u64> {
    if seed != 0 && !matches!(alg, Alg::Xxh64 | Alg::Xxh3_128) {
        return Err("only xxh64 and xxh3-128 accept a seed".into());
    }
    Ok(seed as u64)
}

// ---------------------------------------------------------------------------
// Block buffering shared by the Merkle–Damgård and sponge constructions.

fn absorb(buf: &mut Vec<u8>, block: usize, mut data: &[u8], mut f: impl FnMut(&[u8])) {
    if !buf.is_empty() {
        let take = (block - buf.len()).min(data.len());
        buf.extend_from_slice(&data[..take]);
        data = &data[take..];
        if buf.len() == block {
            f(buf);
            buf.clear();
        }
    }
    while data.len() >= block {
        f(&data[..block]);
        data = &data[block..];
    }
    buf.extend_from_slice(data);
}

// ---------------------------------------------------------------------------
// MD5 (RFC 1321), SHA-1 and SHA-256 (FIPS 180-4): 32-bit words, 64-byte blocks.

const MD5_K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];
const MD5_S: [u32; 16] = [7, 12, 17, 22, 5, 9, 14, 20, 4, 11, 16, 23, 6, 10, 15, 21];

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];
const SHA256_IV: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

fn md5_compress(h: &mut [u32; 8], block: &[u8]) {
    let mut m = [0u32; 16];
    for (w, c) in m.iter_mut().zip(block.as_chunks::<4>().0) {
        *w = u32::from_le_bytes(*c);
    }
    let (mut a, mut b, mut c, mut d) = (h[0], h[1], h[2], h[3]);
    for i in 0..64 {
        let (f, g) = match i / 16 {
            0 => ((b & c) | (!b & d), i),
            1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
            2 => (b ^ c ^ d, (3 * i + 5) % 16),
            _ => (c ^ (b | !d), (7 * i) % 16),
        };
        let rotated = a
            .wrapping_add(f)
            .wrapping_add(MD5_K[i])
            .wrapping_add(m[g])
            .rotate_left(MD5_S[(i / 16) * 4 + i % 4]);
        a = d;
        d = c;
        c = b;
        b = b.wrapping_add(rotated);
    }
    for (x, y) in h.iter_mut().zip([a, b, c, d]) {
        *x = x.wrapping_add(y);
    }
}

fn sha1_compress(h: &mut [u32; 8], block: &[u8]) {
    let mut w = [0u32; 80];
    for (x, c) in w.iter_mut().zip(block.as_chunks::<4>().0) {
        *x = u32::from_be_bytes(*c);
    }
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
    let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
    for (i, &wi) in w.iter().enumerate() {
        let (f, k) = match i / 20 {
            0 => ((b & c) | (!b & d), 0x5a827999),
            1 => (b ^ c ^ d, 0x6ed9eba1),
            2 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
            _ => (b ^ c ^ d, 0xca62c1d6),
        };
        let t = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(wi);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = t;
    }
    for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
        *x = x.wrapping_add(y);
    }
}

fn sha256_compress(h: &mut [u32; 8], block: &[u8]) {
    let mut w = [0u32; 64];
    for (x, c) in w.iter_mut().zip(block.as_chunks::<4>().0) {
        *x = u32::from_be_bytes(*c);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let mut s = *h;
    for (k, wi) in SHA256_K.iter().zip(w) {
        let s1 = s[4].rotate_right(6) ^ s[4].rotate_right(11) ^ s[4].rotate_right(25);
        let ch = (s[4] & s[5]) ^ (!s[4] & s[6]);
        let t1 = s[7]
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(*k)
            .wrapping_add(wi);
        let s0 = s[0].rotate_right(2) ^ s[0].rotate_right(13) ^ s[0].rotate_right(22);
        let maj = (s[0] & s[1]) ^ (s[0] & s[2]) ^ (s[1] & s[2]);
        let t2 = s0.wrapping_add(maj);
        s = [
            t1.wrapping_add(t2),
            s[0],
            s[1],
            s[2],
            s[3].wrapping_add(t1),
            s[4],
            s[5],
            s[6],
        ];
    }
    for (x, y) in h.iter_mut().zip(s) {
        *x = x.wrapping_add(y);
    }
}

struct Md {
    alg: Alg,
    h: [u32; 8],
    buf: Vec<u8>,
}

impl Md {
    fn new(alg: Alg) -> Self {
        let h = match alg {
            Alg::Md5 => [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0, 0, 0, 0],
            Alg::Sha1 => [
                0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0, 0, 0, 0,
            ],
            _ => SHA256_IV,
        };
        Md {
            alg,
            h,
            buf: Vec::with_capacity(64),
        }
    }

    fn words(&self) -> usize {
        match self.alg {
            Alg::Md5 => 4,
            Alg::Sha1 => 5,
            _ => 8,
        }
    }

    fn feed(&mut self, data: &[u8]) {
        let (alg, h) = (self.alg, &mut self.h);
        absorb(&mut self.buf, 64, data, |block| match alg {
            Alg::Md5 => md5_compress(h, block),
            Alg::Sha1 => sha1_compress(h, block),
            _ => sha256_compress(h, block),
        });
    }

    fn finish(mut self, total: u64) -> Vec<u8> {
        let bits = total << 3;
        let mut pad = vec![0x80u8];
        pad.resize(1 + (119 - (total % 64) as usize) % 64, 0);
        if self.alg == Alg::Md5 {
            pad.extend_from_slice(&bits.to_le_bytes());
        } else {
            pad.extend_from_slice(&bits.to_be_bytes());
        }
        self.feed(&pad);
        let words = self.words();
        let mut out = Vec::with_capacity(words * 4);
        for w in &self.h[..words] {
            if self.alg == Alg::Md5 {
                out.extend_from_slice(&w.to_le_bytes());
            } else {
                out.extend_from_slice(&w.to_be_bytes());
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// SHA-512 (FIPS 180-4): 64-bit words, 128-byte blocks.

const SHA512_K: [u64; 80] = [
    0x428a2f98d728ae22,
    0x7137449123ef65cd,
    0xb5c0fbcfec4d3b2f,
    0xe9b5dba58189dbbc,
    0x3956c25bf348b538,
    0x59f111f1b605d019,
    0x923f82a4af194f9b,
    0xab1c5ed5da6d8118,
    0xd807aa98a3030242,
    0x12835b0145706fbe,
    0x243185be4ee4b28c,
    0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,
    0x80deb1fe3b1696b1,
    0x9bdc06a725c71235,
    0xc19bf174cf692694,
    0xe49b69c19ef14ad2,
    0xefbe4786384f25e3,
    0x0fc19dc68b8cd5b5,
    0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,
    0x4a7484aa6ea6e483,
    0x5cb0a9dcbd41fbd4,
    0x76f988da831153b5,
    0x983e5152ee66dfab,
    0xa831c66d2db43210,
    0xb00327c898fb213f,
    0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,
    0xd5a79147930aa725,
    0x06ca6351e003826f,
    0x142929670a0e6e70,
    0x27b70a8546d22ffc,
    0x2e1b21385c26c926,
    0x4d2c6dfc5ac42aed,
    0x53380d139d95b3df,
    0x650a73548baf63de,
    0x766a0abb3c77b2a8,
    0x81c2c92e47edaee6,
    0x92722c851482353b,
    0xa2bfe8a14cf10364,
    0xa81a664bbc423001,
    0xc24b8b70d0f89791,
    0xc76c51a30654be30,
    0xd192e819d6ef5218,
    0xd69906245565a910,
    0xf40e35855771202a,
    0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,
    0x1e376c085141ab53,
    0x2748774cdf8eeb99,
    0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,
    0x4ed8aa4ae3418acb,
    0x5b9cca4f7763e373,
    0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,
    0x78a5636f43172f60,
    0x84c87814a1f0ab72,
    0x8cc702081a6439ec,
    0x90befffa23631e28,
    0xa4506cebde82bde9,
    0xbef9a3f7b2c67915,
    0xc67178f2e372532b,
    0xca273eceea26619c,
    0xd186b8c721c0c207,
    0xeada7dd6cde0eb1e,
    0xf57d4f7fee6ed178,
    0x06f067aa72176fba,
    0x0a637dc5a2c898a6,
    0x113f9804bef90dae,
    0x1b710b35131c471b,
    0x28db77f523047d84,
    0x32caab7b40c72493,
    0x3c9ebe0a15c9bebc,
    0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,
    0x597f299cfc657e2a,
    0x5fcb6fab3ad6faec,
    0x6c44198c4a475817,
];
const SHA512_IV: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];

fn sha512_compress(h: &mut [u64; 8], block: &[u8]) {
    let mut w = [0u64; 80];
    for (x, c) in w.iter_mut().zip(block.as_chunks::<8>().0) {
        *x = u64::from_be_bytes(*c);
    }
    for i in 16..80 {
        let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
        let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let mut s = *h;
    for (k, wi) in SHA512_K.iter().zip(w) {
        let s1 = s[4].rotate_right(14) ^ s[4].rotate_right(18) ^ s[4].rotate_right(41);
        let ch = (s[4] & s[5]) ^ (!s[4] & s[6]);
        let t1 = s[7]
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(*k)
            .wrapping_add(wi);
        let s0 = s[0].rotate_right(28) ^ s[0].rotate_right(34) ^ s[0].rotate_right(39);
        let maj = (s[0] & s[1]) ^ (s[0] & s[2]) ^ (s[1] & s[2]);
        let t2 = s0.wrapping_add(maj);
        s = [
            t1.wrapping_add(t2),
            s[0],
            s[1],
            s[2],
            s[3].wrapping_add(t1),
            s[4],
            s[5],
            s[6],
        ];
    }
    for (x, y) in h.iter_mut().zip(s) {
        *x = x.wrapping_add(y);
    }
}

struct Sha512 {
    h: [u64; 8],
    buf: Vec<u8>,
}

impl Sha512 {
    fn new() -> Self {
        Sha512 {
            h: SHA512_IV,
            buf: Vec::with_capacity(128),
        }
    }

    fn feed(&mut self, data: &[u8]) {
        let h = &mut self.h;
        absorb(&mut self.buf, 128, data, |block| sha512_compress(h, block));
    }

    fn finish(mut self, total: u64) -> Vec<u8> {
        let mut pad = vec![0x80u8];
        pad.resize(1 + (239 - (total % 128) as usize) % 128, 0);
        pad.extend_from_slice(&(u128::from(total) << 3).to_be_bytes());
        self.feed(&pad);
        self.h.iter().flat_map(|w| w.to_be_bytes()).collect()
    }
}

// ---------------------------------------------------------------------------
// SHA-3 (FIPS 202): Keccak-f[1600] sponge with the 0x06 domain separator.

const KECCAK_RC: [u64; 24] = [
    0x0000000000000001,
    0x0000000000008082,
    0x800000000000808a,
    0x8000000080008000,
    0x000000000000808b,
    0x0000000080000001,
    0x8000000080008081,
    0x8000000000008009,
    0x000000000000008a,
    0x0000000000000088,
    0x0000000080008009,
    0x000000008000000a,
    0x000000008000808b,
    0x800000000000008b,
    0x8000000000008089,
    0x8000000000008003,
    0x8000000000008002,
    0x8000000000000080,
    0x000000000000800a,
    0x800000008000000a,
    0x8000000080008081,
    0x8000000000008080,
    0x0000000080000001,
    0x8000000080008008,
];
// Rotation offsets along the pi permutation's lane cycle starting at lane 1.
const KECCAK_RHO: [u32; 24] = [
    1, 3, 6, 10, 15, 21, 28, 36, 45, 55, 2, 14, 27, 41, 56, 8, 25, 43, 62, 18, 39, 61, 20, 44,
];
const KECCAK_PI: [usize; 24] = [
    10, 7, 11, 17, 18, 3, 5, 16, 8, 21, 24, 4, 15, 23, 19, 13, 12, 2, 20, 14, 22, 9, 6, 1,
];

fn keccak_f(a: &mut [u64; 25]) {
    for rc in KECCAK_RC {
        let mut c = [0u64; 5];
        for (x, cx) in c.iter_mut().enumerate() {
            *cx = a[x] ^ a[x + 5] ^ a[x + 10] ^ a[x + 15] ^ a[x + 20];
        }
        for x in 0..5 {
            let d = c[(x + 4) % 5] ^ c[(x + 1) % 5].rotate_left(1);
            for y in 0..5 {
                a[x + 5 * y] ^= d;
            }
        }
        let mut last = a[1];
        for (&j, &r) in KECCAK_PI.iter().zip(&KECCAK_RHO) {
            let next = a[j];
            a[j] = last.rotate_left(r);
            last = next;
        }
        for y in 0..5 {
            let row = [
                a[5 * y],
                a[5 * y + 1],
                a[5 * y + 2],
                a[5 * y + 3],
                a[5 * y + 4],
            ];
            for x in 0..5 {
                a[5 * y + x] = row[x] ^ (!row[(x + 1) % 5] & row[(x + 2) % 5]);
            }
        }
        a[0] ^= rc;
    }
}

struct Keccak {
    rate: usize,
    out: usize,
    a: [u64; 25],
    buf: Vec<u8>,
}

impl Keccak {
    fn new(alg: Alg) -> Self {
        let out = if alg == Alg::Sha3_256 { 32 } else { 64 };
        Keccak {
            rate: 200 - 2 * out,
            out,
            a: [0; 25],
            buf: Vec::with_capacity(200),
        }
    }

    fn feed(&mut self, data: &[u8]) {
        let a = &mut self.a;
        absorb(&mut self.buf, self.rate, data, |block| {
            for (lane, c) in a.iter_mut().zip(block.as_chunks::<8>().0) {
                *lane ^= u64::from_le_bytes(*c);
            }
            keccak_f(a);
        });
    }

    fn finish(mut self) -> Vec<u8> {
        let mut pad = vec![0u8; self.rate - self.buf.len()];
        pad[0] = 0x06;
        *pad.last_mut().unwrap() |= 0x80;
        self.feed(&pad);
        let mut out: Vec<u8> = self.a.iter().flat_map(|w| w.to_le_bytes()).collect();
        out.truncate(self.out);
        out
    }
}

// ---------------------------------------------------------------------------
// BLAKE3, following the reference implementation's chunk and tree logic.

const B3_IV: [u32; 8] = SHA256_IV;
const B3_SCHEDULE: [[usize; 16]; 7] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8],
    [3, 4, 10, 12, 13, 2, 7, 14, 6, 5, 9, 0, 11, 15, 8, 1],
    [10, 7, 12, 9, 14, 3, 13, 15, 4, 0, 11, 2, 5, 8, 1, 6],
    [12, 13, 9, 11, 15, 10, 14, 8, 7, 2, 5, 3, 0, 1, 6, 4],
    [9, 14, 11, 5, 8, 12, 15, 1, 13, 3, 0, 10, 2, 6, 4, 7],
    [11, 15, 5, 0, 1, 9, 8, 6, 14, 10, 2, 12, 3, 4, 7, 13],
];
const B3_CHUNK_START: u32 = 1;
const B3_CHUNK_END: u32 = 2;
const B3_PARENT: u32 = 4;
const B3_ROOT: u32 = 8;
const B3_KEYED: u32 = 16;
const B3_DERIVE_CONTEXT: u32 = 32;
const B3_DERIVE_MATERIAL: u32 = 64;
const B3_CHUNK: usize = 1024;
/// 2^54 chunks of 1 KiB cover the whole 64-bit length space.
const B3_STACK: usize = 54;

#[inline(always)]
fn b3_g(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, x: u32, y: u32) {
    s[a] = s[a].wrapping_add(s[b]).wrapping_add(x);
    s[d] = (s[d] ^ s[a]).rotate_right(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_right(12);
    s[a] = s[a].wrapping_add(s[b]).wrapping_add(y);
    s[d] = (s[d] ^ s[a]).rotate_right(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_right(7);
}

fn b3_compress(cv: &[u32; 8], block: &[u32; 16], counter: u64, len: u32, flags: u32) -> [u32; 16] {
    let mut s = [
        cv[0],
        cv[1],
        cv[2],
        cv[3],
        cv[4],
        cv[5],
        cv[6],
        cv[7],
        B3_IV[0],
        B3_IV[1],
        B3_IV[2],
        B3_IV[3],
        counter as u32,
        (counter >> 32) as u32,
        len,
        flags,
    ];
    for sched in &B3_SCHEDULE {
        b3_g(&mut s, 0, 4, 8, 12, block[sched[0]], block[sched[1]]);
        b3_g(&mut s, 1, 5, 9, 13, block[sched[2]], block[sched[3]]);
        b3_g(&mut s, 2, 6, 10, 14, block[sched[4]], block[sched[5]]);
        b3_g(&mut s, 3, 7, 11, 15, block[sched[6]], block[sched[7]]);
        b3_g(&mut s, 0, 5, 10, 15, block[sched[8]], block[sched[9]]);
        b3_g(&mut s, 1, 6, 11, 12, block[sched[10]], block[sched[11]]);
        b3_g(&mut s, 2, 7, 8, 13, block[sched[12]], block[sched[13]]);
        b3_g(&mut s, 3, 4, 9, 14, block[sched[14]], block[sched[15]]);
    }
    for i in 0..8 {
        s[i] ^= s[i + 8];
        s[i + 8] ^= cv[i];
    }
    s
}

fn b3_words(block: &[u8; 64]) -> [u32; 16] {
    let mut m = [0u32; 16];
    for (w, c) in m.iter_mut().zip(block.as_chunks::<4>().0) {
        *w = u32::from_le_bytes(*c);
    }
    m
}

fn b3_first8(s: [u32; 16]) -> [u32; 8] {
    let mut cv = [0u32; 8];
    cv.copy_from_slice(&s[..8]);
    cv
}

struct B3Output {
    cv: [u32; 8],
    block: [u32; 16],
    counter: u64,
    len: u32,
    flags: u32,
}

impl B3Output {
    fn chaining_value(&self) -> [u32; 8] {
        b3_first8(b3_compress(
            &self.cv,
            &self.block,
            self.counter,
            self.len,
            self.flags,
        ))
    }

    fn root(&self, length: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(length);
        let mut counter = 0u64;
        while out.len() < length {
            let words = b3_compress(
                &self.cv,
                &self.block,
                counter,
                self.len,
                self.flags | B3_ROOT,
            );
            for w in words {
                for b in w.to_le_bytes() {
                    if out.len() < length {
                        out.push(b);
                    }
                }
            }
            counter += 1;
        }
        out
    }
}

struct Blake3 {
    key: [u32; 8],
    flags: u32,
    cv: [u32; 8],
    counter: u64,
    block: [u8; 64],
    block_len: usize,
    compressed: usize,
    stack: Vec<[u32; 8]>,
}

impl Blake3 {
    fn new(key: [u32; 8], flags: u32) -> Self {
        Blake3 {
            key,
            flags,
            cv: key,
            counter: 0,
            block: [0; 64],
            block_len: 0,
            compressed: 0,
            stack: Vec::new(),
        }
    }

    fn chunk_len(&self) -> usize {
        64 * self.compressed + self.block_len
    }

    fn start_flag(&self) -> u32 {
        if self.compressed == 0 {
            B3_CHUNK_START
        } else {
            0
        }
    }

    fn chunk_output(&self) -> B3Output {
        B3Output {
            cv: self.cv,
            block: b3_words(&self.block),
            counter: self.counter,
            len: self.block_len as u32,
            flags: self.flags | self.start_flag() | B3_CHUNK_END,
        }
    }

    fn parent(&self, left: &[u32; 8], right: &[u32; 8]) -> B3Output {
        let mut block = [0u32; 16];
        block[..8].copy_from_slice(left);
        block[8..].copy_from_slice(right);
        B3Output {
            cv: self.key,
            block,
            counter: 0,
            len: 64,
            flags: self.flags | B3_PARENT,
        }
    }

    fn push_chunk(&mut self, mut cv: [u32; 8], mut total: u64) {
        while total & 1 == 0 {
            let Some(left) = self.stack.pop() else { break };
            cv = self.parent(&left, &cv).chaining_value();
            total >>= 1;
        }
        self.stack.push(cv);
    }

    fn feed(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            if self.chunk_len() == B3_CHUNK {
                let cv = self.chunk_output().chaining_value();
                let total = self.counter + 1;
                self.push_chunk(cv, total);
                self.cv = self.key;
                self.counter = total;
                self.block = [0; 64];
                self.block_len = 0;
                self.compressed = 0;
            }
            if self.block_len == 64 {
                let words = b3_words(&self.block);
                self.cv = b3_first8(b3_compress(
                    &self.cv,
                    &words,
                    self.counter,
                    64,
                    self.flags | self.start_flag(),
                ));
                self.compressed += 1;
                self.block = [0; 64];
                self.block_len = 0;
            }
            let want = (B3_CHUNK - self.chunk_len()).min(64 - self.block_len);
            let take = want.min(data.len());
            self.block[self.block_len..self.block_len + take].copy_from_slice(&data[..take]);
            self.block_len += take;
            data = &data[take..];
        }
    }

    fn output(&self) -> B3Output {
        let mut output = self.chunk_output();
        for left in self.stack.iter().rev() {
            output = self.parent(left, &output.chaining_value());
        }
        output
    }

    fn finish(&self, length: usize) -> Vec<u8> {
        self.output().root(length)
    }
}

fn blake3_key(key: &[u8; 32]) -> [u32; 8] {
    let mut words = [0u32; 8];
    for (w, c) in words.iter_mut().zip(key.as_chunks::<4>().0) {
        *w = u32::from_le_bytes(*c);
    }
    words
}

// ---------------------------------------------------------------------------
// xxHash: XXH64 and XXH3-128 (reference 0.8, scalar path).

const P32_1: u64 = 0x9E3779B1;
const P32_2: u64 = 0x85EBCA77;
const P32_3: u64 = 0xC2B2AE3D;
const P64_1: u64 = 0x9E3779B185EBCA87;
const P64_2: u64 = 0xC2B2AE3D27D4EB4F;
const P64_3: u64 = 0x165667B19E3779F9;
const P64_4: u64 = 0x85EBCA77C2B2AE63;
const P64_5: u64 = 0x27D4EB2F165667C5;
const PRIME_MX1: u64 = 0x165667919E3779F9;
const PRIME_MX2: u64 = 0x9FB21C651E98DF25;

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}
fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn xxh64_round(acc: u64, input: u64) -> u64 {
    acc.wrapping_add(input.wrapping_mul(P64_2))
        .rotate_left(31)
        .wrapping_mul(P64_1)
}

fn xxh64_merge(acc: u64, val: u64) -> u64 {
    (acc ^ xxh64_round(0, val))
        .wrapping_mul(P64_1)
        .wrapping_add(P64_4)
}

fn xxh64_avalanche(mut h: u64) -> u64 {
    h ^= h >> 33;
    h = h.wrapping_mul(P64_2);
    h ^= h >> 29;
    h = h.wrapping_mul(P64_3);
    h ^ (h >> 32)
}

struct Xxh64 {
    seed: u64,
    v: [u64; 4],
    buf: Vec<u8>,
}

impl Xxh64 {
    fn new(seed: u64) -> Self {
        Xxh64 {
            seed,
            v: [
                seed.wrapping_add(P64_1).wrapping_add(P64_2),
                seed.wrapping_add(P64_2),
                seed,
                seed.wrapping_sub(P64_1),
            ],
            buf: Vec::with_capacity(32),
        }
    }

    fn feed(&mut self, data: &[u8]) {
        let v = &mut self.v;
        absorb(&mut self.buf, 32, data, |stripe| {
            for (i, lane) in v.iter_mut().enumerate() {
                *lane = xxh64_round(*lane, le64(stripe, i * 8));
            }
        });
    }

    fn finish(&self, total: u64) -> u64 {
        let mut h = if total >= 32 {
            let [v1, v2, v3, v4] = self.v;
            let mut h = v1
                .rotate_left(1)
                .wrapping_add(v2.rotate_left(7))
                .wrapping_add(v3.rotate_left(12))
                .wrapping_add(v4.rotate_left(18));
            for v in self.v {
                h = xxh64_merge(h, v);
            }
            h
        } else {
            self.seed.wrapping_add(P64_5)
        };
        h = h.wrapping_add(total);
        let mut rest = &self.buf[..];
        while rest.len() >= 8 {
            h ^= xxh64_round(0, le64(rest, 0));
            h = h.rotate_left(27).wrapping_mul(P64_1).wrapping_add(P64_4);
            rest = &rest[8..];
        }
        if rest.len() >= 4 {
            h ^= u64::from(le32(rest, 0)).wrapping_mul(P64_1);
            h = h.rotate_left(23).wrapping_mul(P64_2).wrapping_add(P64_3);
            rest = &rest[4..];
        }
        for &b in rest {
            h ^= u64::from(b).wrapping_mul(P64_5);
            h = h.rotate_left(11).wrapping_mul(P64_1);
        }
        xxh64_avalanche(h)
    }
}

const XXH3_SECRET: [u8; 192] = [
    0xb8, 0xfe, 0x6c, 0x39, 0x23, 0xa4, 0x4b, 0xbe, 0x7c, 0x01, 0x81, 0x2c, 0xf7, 0x21, 0xad, 0x1c,
    0xde, 0xd4, 0x6d, 0xe9, 0x83, 0x90, 0x97, 0xdb, 0x72, 0x40, 0xa4, 0xa4, 0xb7, 0xb3, 0x67, 0x1f,
    0xcb, 0x79, 0xe6, 0x4e, 0xcc, 0xc0, 0xe5, 0x78, 0x82, 0x5a, 0xd0, 0x7d, 0xcc, 0xff, 0x72, 0x21,
    0xb8, 0x08, 0x46, 0x74, 0xf7, 0x43, 0x24, 0x8e, 0xe0, 0x35, 0x90, 0xe6, 0x81, 0x3a, 0x26, 0x4c,
    0x3c, 0x28, 0x52, 0xbb, 0x91, 0xc3, 0x00, 0xcb, 0x88, 0xd0, 0x65, 0x8b, 0x1b, 0x53, 0x2e, 0xa3,
    0x71, 0x64, 0x48, 0x97, 0xa2, 0x0d, 0xf9, 0x4e, 0x38, 0x19, 0xef, 0x46, 0xa9, 0xde, 0xac, 0xd8,
    0xa8, 0xfa, 0x76, 0x3f, 0xe3, 0x9c, 0x34, 0x3f, 0xf9, 0xdc, 0xbb, 0xc7, 0xc7, 0x0b, 0x4f, 0x1d,
    0x8a, 0x51, 0xe0, 0x4b, 0xcd, 0xb4, 0x59, 0x31, 0xc8, 0x9f, 0x7e, 0xc9, 0xd9, 0x78, 0x73, 0x64,
    0xea, 0xc5, 0xac, 0x83, 0x34, 0xd3, 0xeb, 0xc3, 0xc5, 0x81, 0xa0, 0xff, 0xfa, 0x13, 0x63, 0xeb,
    0x17, 0x0d, 0xdd, 0x51, 0xb7, 0xf0, 0xda, 0x49, 0xd3, 0x16, 0x55, 0x26, 0x29, 0xd4, 0x68, 0x9e,
    0x2b, 0x16, 0xbe, 0x58, 0x7d, 0x47, 0xa1, 0xfc, 0x8f, 0xf8, 0xb8, 0xd1, 0x7a, 0xd0, 0x31, 0xce,
    0x45, 0xcb, 0x3a, 0x8f, 0x95, 0x16, 0x04, 0x28, 0xaf, 0xd7, 0xfb, 0xca, 0xbb, 0x4b, 0x40, 0x7e,
];
const XXH3_MIDSIZE: usize = 240;
const XXH3_STRIPE: usize = 64;
const XXH3_STRIPES_PER_BLOCK: usize = (192 - XXH3_STRIPE) / 8;

fn mul128(a: u64, b: u64) -> (u64, u64) {
    let p = u128::from(a) * u128::from(b);
    (p as u64, (p >> 64) as u64)
}
fn fold64(a: u64, b: u64) -> u64 {
    let (lo, hi) = mul128(a, b);
    lo ^ hi
}
fn xxh3_avalanche(mut h: u64) -> u64 {
    h ^= h >> 37;
    h = h.wrapping_mul(PRIME_MX1);
    h ^ (h >> 32)
}
fn xxh3_mix16(input: &[u8], at: usize, secret: &[u8], s: usize, seed: u64) -> u64 {
    fold64(
        le64(input, at) ^ le64(secret, s).wrapping_add(seed),
        le64(input, at + 8) ^ le64(secret, s + 8).wrapping_sub(seed),
    )
}
fn xxh3_mix32(
    acc: (u64, u64),
    input: &[u8],
    a: usize,
    b: usize,
    s: usize,
    seed: u64,
) -> (u64, u64) {
    let secret = &XXH3_SECRET[..];
    let mut lo = acc.0.wrapping_add(xxh3_mix16(input, a, secret, s, seed));
    lo ^= le64(input, b).wrapping_add(le64(input, b + 8));
    let mut hi = acc
        .1
        .wrapping_add(xxh3_mix16(input, b, secret, s + 16, seed));
    hi ^= le64(input, a).wrapping_add(le64(input, a + 8));
    (lo, hi)
}

fn xxh3_finish_mid(acc: (u64, u64), len: u64, seed: u64) -> (u64, u64) {
    let lo = acc.0.wrapping_add(acc.1);
    let hi = acc
        .0
        .wrapping_mul(P64_1)
        .wrapping_add(acc.1.wrapping_mul(P64_4))
        .wrapping_add(len.wrapping_sub(seed).wrapping_mul(P64_2));
    (xxh3_avalanche(lo), 0u64.wrapping_sub(xxh3_avalanche(hi)))
}

/// XXH3-128 of at most 240 bytes; returns (low64, high64).
fn xxh3_128_short(input: &[u8], seed: u64) -> (u64, u64) {
    let s = &XXH3_SECRET;
    let len = input.len();
    let len64 = len as u64;
    match len {
        0 => {
            let bl = le64(s, 64) ^ le64(s, 72);
            let bh = le64(s, 80) ^ le64(s, 88);
            (xxh64_avalanche(seed ^ bl), xxh64_avalanche(seed ^ bh))
        }
        1..=3 => {
            let (c1, c2, c3) = (input[0], input[len >> 1], input[len - 1]);
            let combinedl =
                (u32::from(c1) << 16) | (u32::from(c2) << 24) | u32::from(c3) | ((len as u32) << 8);
            let combinedh = combinedl.swap_bytes().rotate_left(13);
            let bitflipl = u64::from(le32(s, 0) ^ le32(s, 4)).wrapping_add(seed);
            let bitfliph = u64::from(le32(s, 8) ^ le32(s, 12)).wrapping_sub(seed);
            (
                xxh64_avalanche(u64::from(combinedl) ^ bitflipl),
                xxh64_avalanche(u64::from(combinedh) ^ bitfliph),
            )
        }
        4..=8 => {
            let seed = seed ^ (u64::from((seed as u32).swap_bytes()) << 32);
            let input_lo = u64::from(le32(input, 0));
            let input_hi = u64::from(le32(input, len - 4));
            let input64 = input_lo.wrapping_add(input_hi << 32);
            let bitflip = (le64(s, 16) ^ le64(s, 24)).wrapping_add(seed);
            let keyed = input64 ^ bitflip;
            let (mut lo, mut hi) = mul128(keyed, P64_1.wrapping_add(len64 << 2));
            hi = hi.wrapping_add(lo << 1);
            lo ^= hi >> 3;
            lo ^= lo >> 35;
            lo = lo.wrapping_mul(PRIME_MX2);
            lo ^= lo >> 28;
            (lo, xxh3_avalanche(hi))
        }
        9..=16 => {
            let bitflipl = (le64(s, 32) ^ le64(s, 40)).wrapping_sub(seed);
            let bitfliph = (le64(s, 48) ^ le64(s, 56)).wrapping_add(seed);
            let input_lo = le64(input, 0);
            let mut input_hi = le64(input, len - 8);
            let (mut lo, mut hi) = mul128(input_lo ^ input_hi ^ bitflipl, P64_1);
            lo = lo.wrapping_add((len64 - 1) << 54);
            input_hi ^= bitfliph;
            hi = hi
                .wrapping_add(input_hi)
                .wrapping_add(u64::from(input_hi as u32).wrapping_mul(P32_2 - 1));
            lo ^= hi.swap_bytes();
            let (h_lo, h_hi) = mul128(lo, P64_2);
            let h_hi = h_hi.wrapping_add(hi.wrapping_mul(P64_2));
            (xxh3_avalanche(h_lo), xxh3_avalanche(h_hi))
        }
        17..=128 => {
            let mut acc = (len64.wrapping_mul(P64_1), 0);
            if len > 32 {
                if len > 64 {
                    if len > 96 {
                        acc = xxh3_mix32(acc, input, 48, len - 64, 96, seed);
                    }
                    acc = xxh3_mix32(acc, input, 32, len - 48, 64, seed);
                }
                acc = xxh3_mix32(acc, input, 16, len - 32, 32, seed);
            }
            acc = xxh3_mix32(acc, input, 0, len - 16, 0, seed);
            xxh3_finish_mid(acc, len64, seed)
        }
        _ => {
            let mut acc = (len64.wrapping_mul(P64_1), 0);
            let mut i = 32;
            while i < 160 {
                acc = xxh3_mix32(acc, input, i - 32, i - 16, i - 32, seed);
                i += 32;
            }
            acc = (xxh3_avalanche(acc.0), xxh3_avalanche(acc.1));
            i = 160;
            while i <= len {
                acc = xxh3_mix32(acc, input, i - 32, i - 16, 3 + i - 160, seed);
                i += 32;
            }
            acc = xxh3_mix32(
                acc,
                input,
                len - 16,
                len - 32,
                136 - 17 - 16,
                0u64.wrapping_sub(seed),
            );
            xxh3_finish_mid(acc, len64, seed)
        }
    }
}

fn xxh3_custom_secret(seed: u64) -> [u8; 192] {
    let mut secret = XXH3_SECRET;
    if seed != 0 {
        for i in 0..12 {
            let lo = le64(&XXH3_SECRET, 16 * i).wrapping_add(seed);
            let hi = le64(&XXH3_SECRET, 16 * i + 8).wrapping_sub(seed);
            secret[16 * i..16 * i + 8].copy_from_slice(&lo.to_le_bytes());
            secret[16 * i + 8..16 * i + 16].copy_from_slice(&hi.to_le_bytes());
        }
    }
    secret
}

fn xxh3_accumulate(acc: &mut [u64; 8], stripe: &[u8], secret: &[u8]) {
    for lane in 0..8 {
        let data = le64(stripe, lane * 8);
        let key = data ^ le64(secret, lane * 8);
        acc[lane ^ 1] = acc[lane ^ 1].wrapping_add(data);
        acc[lane] = acc[lane].wrapping_add((key & 0xFFFF_FFFF).wrapping_mul(key >> 32));
    }
}

fn xxh3_scramble(acc: &mut [u64; 8], secret: &[u8]) {
    for (lane, a) in acc.iter_mut().enumerate() {
        let mut v = *a;
        v ^= v >> 47;
        v ^= le64(secret, lane * 8);
        *a = v.wrapping_mul(P32_1);
    }
}

fn xxh3_merge(acc: &[u64; 8], secret: &[u8], start: u64) -> u64 {
    let mut result = start;
    for i in 0..4 {
        result = result.wrapping_add(fold64(
            acc[2 * i] ^ le64(secret, 16 * i),
            acc[2 * i + 1] ^ le64(secret, 16 * i + 8),
        ));
    }
    xxh3_avalanche(result)
}

const XXH3_INIT_ACC: [u64; 8] = [P32_3, P64_1, P64_2, P64_3, P64_4, P32_2, P64_5, P32_1];

/// Streaming XXH3-128. While at most 240 bytes have arrived the input is kept
/// whole for the short-input path. Past that, a stripe is accumulated only
/// once at least one more byte follows it, exactly as the one-shot loop
/// does, and the last accumulated stripe is kept for the final overlapping
/// stripe.
struct Xxh3 {
    seed: u64,
    secret: [u8; 192],
    acc: [u64; 8],
    stripes: usize,
    prev: [u8; 64],
    buf: Vec<u8>,
}

impl Xxh3 {
    fn new(seed: u64) -> Self {
        Xxh3 {
            seed,
            secret: xxh3_custom_secret(seed),
            acc: XXH3_INIT_ACC,
            stripes: 0,
            prev: [0; 64],
            buf: Vec::new(),
        }
    }

    fn feed(&mut self, data: &[u8], total_after: u64) {
        if total_after <= XXH3_MIDSIZE as u64 {
            self.buf.extend_from_slice(data);
            return;
        }
        let mut last_stripe: Option<[u8; XXH3_STRIPE]> = None;
        // Flush any buffered bytes first when combined with `data` they exceed one stripe.
        let mut rest = data;
        if !self.buf.is_empty() {
            if self.buf.len() + rest.len() > XXH3_STRIPE {
                if self.buf.len() <= XXH3_STRIPE {
                    let take = XXH3_STRIPE - self.buf.len();
                    self.buf.extend_from_slice(&rest[..take]);
                    rest = &rest[take..];
                    xxh3_accumulate(&mut self.acc, &self.buf, &self.secret[self.stripes * 8..]);
                    self.stripes += 1;
                    if self.stripes == XXH3_STRIPES_PER_BLOCK {
                        xxh3_scramble(&mut self.acc, &self.secret[192 - XXH3_STRIPE..]);
                        self.stripes = 0;
                    }
                    let mut saved = [0u8; XXH3_STRIPE];
                    saved.copy_from_slice(&self.buf);
                    last_stripe = Some(saved);
                    self.buf.clear();
                } else {
                    // Buffered > 64 bytes from short-input phase; drain full stripes.
                    let mut offset = 0;
                    while self.buf.len() - offset + rest.len() > XXH3_STRIPE
                        && self.buf.len() - offset >= XXH3_STRIPE
                    {
                        let stripe = &self.buf[offset..offset + XXH3_STRIPE];
                        xxh3_accumulate(&mut self.acc, stripe, &self.secret[self.stripes * 8..]);
                        self.stripes += 1;
                        if self.stripes == XXH3_STRIPES_PER_BLOCK {
                            xxh3_scramble(&mut self.acc, &self.secret[192 - XXH3_STRIPE..]);
                            self.stripes = 0;
                        }
                        let mut saved = [0u8; XXH3_STRIPE];
                        saved.copy_from_slice(stripe);
                        last_stripe = Some(saved);
                        offset += XXH3_STRIPE;
                    }
                    self.buf.drain(..offset);
                    if !self.buf.is_empty() && self.buf.len() + rest.len() > XXH3_STRIPE {
                        let take = XXH3_STRIPE - self.buf.len();
                        self.buf.extend_from_slice(&rest[..take]);
                        rest = &rest[take..];
                        xxh3_accumulate(&mut self.acc, &self.buf, &self.secret[self.stripes * 8..]);
                        self.stripes += 1;
                        if self.stripes == XXH3_STRIPES_PER_BLOCK {
                            xxh3_scramble(&mut self.acc, &self.secret[192 - XXH3_STRIPE..]);
                            self.stripes = 0;
                        }
                        let mut saved = [0u8; XXH3_STRIPE];
                        saved.copy_from_slice(&self.buf);
                        last_stripe = Some(saved);
                        self.buf.clear();
                    }
                }
            } else {
                self.buf.extend_from_slice(rest);
                return;
            }
        }
        // Stream full stripes directly from `rest` without copying into `self.buf`.
        let mut last_ref: Option<&[u8]> = None;
        while rest.len() > XXH3_STRIPE {
            let (stripe, tail) = rest.split_at(XXH3_STRIPE);
            xxh3_accumulate(&mut self.acc, stripe, &self.secret[self.stripes * 8..]);
            self.stripes += 1;
            if self.stripes == XXH3_STRIPES_PER_BLOCK {
                xxh3_scramble(&mut self.acc, &self.secret[192 - XXH3_STRIPE..]);
                self.stripes = 0;
            }
            last_ref = Some(stripe);
            rest = tail;
        }
        if let Some(stripe) = last_ref {
            self.prev.copy_from_slice(stripe);
        } else if let Some(saved) = last_stripe {
            self.prev = saved;
        }
        self.buf.extend_from_slice(rest);
    }

    fn finish(&self, total: u64) -> (u64, u64) {
        if total <= XXH3_MIDSIZE as u64 {
            return xxh3_128_short(&self.buf, self.seed);
        }
        let mut acc = self.acc;
        let mut tail = self.prev.to_vec();
        tail.extend_from_slice(&self.buf);
        let last = &tail[tail.len() - XXH3_STRIPE..];
        xxh3_accumulate(&mut acc, last, &self.secret[192 - XXH3_STRIPE - 7..]);
        let lo = xxh3_merge(&acc, &self.secret[11..], total.wrapping_mul(P64_1));
        let hi = xxh3_merge(
            &acc,
            &self.secret[192 - XXH3_STRIPE - 11..],
            !total.wrapping_mul(P64_2),
        );
        (lo, hi)
    }
}

// ---------------------------------------------------------------------------
// SipHash-2-4 with a 128-bit key and 64-bit output.

fn siphash24(key: &[u8; 16], data: &[u8]) -> u64 {
    let k0 = le64(key, 0);
    let k1 = le64(key, 8);
    let mut v = [
        k0 ^ 0x736f6d6570736575,
        k1 ^ 0x646f72616e646f6d,
        k0 ^ 0x6c7967656e657261,
        k1 ^ 0x7465646279746573,
    ];
    fn round(v: &mut [u64; 4]) {
        v[0] = v[0].wrapping_add(v[1]);
        v[1] = v[1].rotate_left(13) ^ v[0];
        v[0] = v[0].rotate_left(32);
        v[2] = v[2].wrapping_add(v[3]);
        v[3] = v[3].rotate_left(16) ^ v[2];
        v[0] = v[0].wrapping_add(v[3]);
        v[3] = v[3].rotate_left(21) ^ v[0];
        v[2] = v[2].wrapping_add(v[1]);
        v[1] = v[1].rotate_left(17) ^ v[2];
        v[2] = v[2].rotate_left(32);
    }
    let (chunks, rest) = data.as_chunks::<8>();
    for c in chunks {
        let m = u64::from_le_bytes(*c);
        v[3] ^= m;
        round(&mut v);
        round(&mut v);
        v[0] ^= m;
    }
    let mut last = [0u8; 8];
    last[..rest.len()].copy_from_slice(rest);
    last[7] = data.len() as u8;
    let m = u64::from_le_bytes(last);
    v[3] ^= m;
    round(&mut v);
    round(&mut v);
    v[0] ^= m;
    v[2] ^= 0xff;
    for _ in 0..4 {
        round(&mut v);
    }
    v[0] ^ v[1] ^ v[2] ^ v[3]
}

// ---------------------------------------------------------------------------
// Unified streaming state.

enum Engine {
    Md(Md),
    Sha512(Sha512),
    Keccak(Keccak),
    Blake3(Blake3),
    Xxh64(Xxh64),
    Xxh3(Xxh3),
}

struct Hasher {
    alg: Alg,
    total: u64,
    engine: Engine,
}

impl Hasher {
    fn new(alg: Alg, seed: u64) -> Self {
        let engine = match alg {
            Alg::Md5 | Alg::Sha1 | Alg::Sha256 => Engine::Md(Md::new(alg)),
            Alg::Sha512 => Engine::Sha512(Sha512::new()),
            Alg::Sha3_256 | Alg::Sha3_512 => Engine::Keccak(Keccak::new(alg)),
            Alg::Blake3 => Engine::Blake3(Blake3::new(B3_IV, 0)),
            Alg::Xxh64 => Engine::Xxh64(Xxh64::new(seed)),
            Alg::Xxh3_128 => Engine::Xxh3(Xxh3::new(seed)),
        };
        Hasher {
            alg,
            total: 0,
            engine,
        }
    }

    fn update(&mut self, data: &[u8]) -> Data<()> {
        let total = self
            .total
            .checked_add(data.len() as u64)
            .filter(|&t| t <= STREAM_LIMIT)
            .ok_or("hash input exceeds 2^61 - 1 bytes")?;
        match &mut self.engine {
            Engine::Md(h) => h.feed(data),
            Engine::Sha512(h) => h.feed(data),
            Engine::Keccak(h) => h.feed(data),
            Engine::Blake3(h) => h.feed(data),
            Engine::Xxh64(h) => h.feed(data),
            Engine::Xxh3(h) => h.feed(data, total),
        }
        self.total = total;
        Ok(())
    }

    fn finish(self) -> Vec<u8> {
        match self.engine {
            Engine::Md(h) => h.finish(self.total),
            Engine::Sha512(h) => h.finish(self.total),
            Engine::Keccak(h) => h.finish(),
            Engine::Blake3(h) => h.finish(32),
            Engine::Xxh64(h) => h.finish(self.total).to_be_bytes().to_vec(),
            Engine::Xxh3(h) => {
                let (lo, hi) = h.finish(self.total);
                let mut out = hi.to_be_bytes().to_vec();
                out.extend_from_slice(&lo.to_be_bytes());
                out
            }
        }
    }

    // Layout: magic, version, algorithm, total (u64 LE), engine fields.
    fn encode(&self) -> Vec<u8> {
        let mut out = vec![STATE_MAGIC, STATE_VERSION, self.alg as u8];
        out.extend_from_slice(&self.total.to_le_bytes());
        let put_buf = |out: &mut Vec<u8>, buf: &[u8]| {
            out.push(buf.len() as u8);
            out.extend_from_slice(buf);
        };
        match &self.engine {
            Engine::Md(h) => {
                for w in &h.h[..h.words()] {
                    out.extend_from_slice(&w.to_le_bytes());
                }
                put_buf(&mut out, &h.buf);
            }
            Engine::Sha512(h) => {
                for w in h.h {
                    out.extend_from_slice(&w.to_le_bytes());
                }
                put_buf(&mut out, &h.buf);
            }
            Engine::Keccak(h) => {
                for w in h.a {
                    out.extend_from_slice(&w.to_le_bytes());
                }
                put_buf(&mut out, &h.buf);
            }
            Engine::Blake3(h) => {
                for w in h.cv {
                    out.extend_from_slice(&w.to_le_bytes());
                }
                out.extend_from_slice(&h.counter.to_le_bytes());
                out.push(h.compressed as u8);
                put_buf(&mut out, &h.block[..h.block_len]);
                out.push(h.stack.len() as u8);
                for cv in &h.stack {
                    for w in cv {
                        out.extend_from_slice(&w.to_le_bytes());
                    }
                }
            }
            Engine::Xxh64(h) => {
                out.extend_from_slice(&h.seed.to_le_bytes());
                for w in h.v {
                    out.extend_from_slice(&w.to_le_bytes());
                }
                put_buf(&mut out, &h.buf);
            }
            Engine::Xxh3(h) => {
                out.extend_from_slice(&h.seed.to_le_bytes());
                for w in h.acc {
                    out.extend_from_slice(&w.to_le_bytes());
                }
                out.push(h.stripes as u8);
                out.extend_from_slice(&h.prev);
                put_buf(&mut out, &h.buf);
            }
        }
        out
    }

    fn decode(state: &[u8]) -> Data<Self> {
        let mut r = Reader(state);
        if r.take(1)? != [STATE_MAGIC] || r.take(1)? != [STATE_VERSION] {
            return Err(BAD_STATE.into());
        }
        let tag = r.take(1)?[0];
        let alg = *ALGS.iter().find(|a| **a as u8 == tag).ok_or(BAD_STATE)?;
        let total = r.u64()?;
        if total > STREAM_LIMIT {
            return Err(BAD_STATE.into());
        }
        let mut hasher = Hasher::new(alg, 0);
        match &mut hasher.engine {
            Engine::Md(h) => {
                for i in 0..h.words() {
                    h.h[i] = r.u32()?;
                }
                h.buf = r.buf(64)?;
                if h.buf.len() as u64 != total % 64 {
                    return Err(BAD_STATE.into());
                }
            }
            Engine::Sha512(h) => {
                for w in &mut h.h {
                    *w = r.u64()?;
                }
                h.buf = r.buf(128)?;
                if h.buf.len() as u64 != total % 128 {
                    return Err(BAD_STATE.into());
                }
            }
            Engine::Keccak(h) => {
                for w in &mut h.a {
                    *w = r.u64()?;
                }
                h.buf = r.buf(h.rate)?;
                if h.buf.len() as u64 != total % h.rate as u64 {
                    return Err(BAD_STATE.into());
                }
            }
            Engine::Blake3(h) => {
                for w in &mut h.cv {
                    *w = r.u32()?;
                }
                h.counter = r.u64()?;
                h.compressed = usize::from(r.take(1)?[0]);
                let block = r.buf(65)?;
                if h.compressed > 15 || block.len() > 64 || h.counter >= 1 << B3_STACK {
                    return Err(BAD_STATE.into());
                }
                h.block[..block.len()].copy_from_slice(&block);
                h.block_len = block.len();
                let depth = usize::from(r.take(1)?[0]);
                if depth > B3_STACK || depth != h.counter.count_ones() as usize {
                    return Err(BAD_STATE.into());
                }
                let consumed = h
                    .counter
                    .checked_mul(B3_CHUNK as u64)
                    .and_then(|n| n.checked_add(h.chunk_len() as u64));
                if consumed != Some(total) || (h.counter > 0 && h.chunk_len() == 0) {
                    return Err(BAD_STATE.into());
                }
                for _ in 0..depth {
                    let mut cv = [0u32; 8];
                    for w in &mut cv {
                        *w = r.u32()?;
                    }
                    h.stack.push(cv);
                }
            }
            Engine::Xxh64(h) => {
                *h = Xxh64::new(r.u64()?);
                for w in &mut h.v {
                    *w = r.u64()?;
                }
                h.buf = r.buf(32)?;
                if h.buf.len() as u64 != total % 32 {
                    return Err(BAD_STATE.into());
                }
            }
            Engine::Xxh3(h) => {
                *h = Xxh3::new(r.u64()?);
                for w in &mut h.acc {
                    *w = r.u64()?;
                }
                h.stripes = usize::from(r.take(1)?[0]);
                h.prev.copy_from_slice(r.take(64)?);
                h.buf = r.buf(XXH3_MIDSIZE + 1)?;
                let short = total <= XXH3_MIDSIZE as u64;
                let valid = if short {
                    h.buf.len() as u64 == total
                } else {
                    (1..=XXH3_STRIPE).contains(&h.buf.len())
                };
                if h.stripes >= XXH3_STRIPES_PER_BLOCK || !valid {
                    return Err(BAD_STATE.into());
                }
            }
        }
        if !r.0.is_empty() {
            return Err(BAD_STATE.into());
        }
        hasher.total = total;
        Ok(hasher)
    }
}

const BAD_STATE: &str = "invalid hasher state";

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Data<&'a [u8]> {
        if self.0.len() < n {
            return Err(BAD_STATE.into());
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }
    fn u32(&mut self) -> Data<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Data<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    // A length byte (strictly below `limit`) followed by that many bytes.
    fn buf(&mut self, limit: usize) -> Data<Vec<u8>> {
        let len = usize::from(self.take(1)?[0]);
        if len >= limit {
            return Err(BAD_STATE.into());
        }
        Ok(self.take(len)?.to_vec())
    }
}

fn digest(alg: Alg, seed: u64, data: &[u8]) -> Vec<u8> {
    let mut h = Hasher::new(alg, seed);
    // One call is bounded by the byte limit, far below the stream limit.
    h.update(data).expect("bounded input");
    h.finish()
}

// ---------------------------------------------------------------------------
// HMAC (RFC 2104) over the block-oriented hashes.

fn block_size(alg: Alg) -> Data<usize> {
    Ok(match alg {
        Alg::Md5 | Alg::Sha1 | Alg::Sha256 => 64,
        Alg::Sha512 => 128,
        Alg::Sha3_256 => 136,
        Alg::Sha3_512 => 72,
        _ => return Err("HMAC requires md5, sha1, sha256, sha512, sha3-256 or sha3-512".into()),
    })
}

fn hmac(alg: Alg, key: &[u8], msg: &[u8]) -> Data<Vec<u8>> {
    const MAX_HMAC_BLOCK: usize = 136;
    let block = block_size(alg)?;
    assert!(
        block <= MAX_HMAC_BLOCK,
        "HMAC block size {block} exceeds stack buffer {MAX_HMAC_BLOCK}"
    );
    let mut k = [0u8; MAX_HMAC_BLOCK];
    if key.len() > block {
        let hashed = digest(alg, 0, key);
        k[..hashed.len()].copy_from_slice(&hashed);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut pad = [0u8; MAX_HMAC_BLOCK];
    for i in 0..block {
        pad[i] = k[i] ^ 0x36;
    }
    let mut inner = Hasher::new(alg, 0);
    inner.update(&pad[..block])?;
    inner.update(msg)?;
    let inner = inner.finish();
    for i in 0..block {
        pad[i] = k[i] ^ 0x5c;
    }
    let mut outer = Hasher::new(alg, 0);
    outer.update(&pad[..block])?;
    outer.update(&inner)?;
    k.fill(0);
    pad.fill(0);
    Ok(outer.finish())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && std::hint::black_box(a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y))) == 0
}

// ---------------------------------------------------------------------------
// Identifiers: ULID, UUID stamping and name-based UUIDs, nanoid.

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CROCKFORD_DECODE: [u8; 256] = {
    let mut table = [0xffu8; 256];
    let mut i = 0usize;
    while i < 32 {
        let b = CROCKFORD[i];
        table[b as usize] = i as u8;
        if b >= b'A' && b <= b'Z' {
            table[(b + 32) as usize] = i as u8;
        }
        i += 1;
    }
    table
};

fn ulid_encode(value: u128) -> String {
    (0..26)
        .rev()
        .map(|i| CROCKFORD[((value >> (5 * i)) & 31) as usize] as char)
        .collect()
}

fn ulid_decode(s: &str) -> Data<u128> {
    if s.len() != 26 || !s.is_ascii() {
        return Err("expected a 26-character ULID".into());
    }
    let mut value = 0u128;
    for (i, b) in s.bytes().enumerate() {
        let digit = CROCKFORD_DECODE[b as usize];
        if digit == 0xff {
            return Err("ULID contains a character outside Crockford Base32".into());
        }
        if i == 0 && digit > 7 {
            return Err("ULID exceeds 128 bits".into());
        }
        value = (value << 5) | u128::from(digit);
    }
    Ok(value)
}

fn ulid_millis(millis: i64) -> Data<u128> {
    if !(0..1 << 48).contains(&millis) {
        return Err("expected unsigned 48-bit Unix milliseconds".into());
    }
    Ok((millis as u128) << 80)
}

fn ulid_random(v: &V) -> Data<u128> {
    let random = bytes(v)?;
    if random.len() != 10 {
        return Err("expected 10 ULID random bytes".into());
    }
    Ok(random
        .iter()
        .fold(0u128, |acc, &b| (acc << 8) | u128::from(b)))
}

const RANDOM_MASK: u128 = (1 << 80) - 1;

fn nanoid_params(alphabet: &str, size: i64) -> Data<(Vec<char>, usize, usize, usize)> {
    let chars: Vec<char> = alphabet.chars().collect();
    if !(2..=256).contains(&chars.len()) {
        return Err("expected a nanoid alphabet of 2..256 characters".into());
    }
    let mut sorted = chars.clone();
    sorted.sort_unstable();
    if sorted.windows(2).any(|w| w[0] == w[1]) {
        return Err("nanoid alphabet characters must be unique".into());
    }
    let size = usize::try_from(size)
        .ok()
        .filter(|n| (1..=1024).contains(n))
        .ok_or("expected a nanoid length of 1..1024")?;
    // Smallest 2^k - 1 covering every index, as in nanoid's customRandom.
    let mask = (2usize << (31 - ((chars.len() as u32 - 1) | 1).leading_zeros())) - 1;
    // Same IEEE expression as `Math.ceil((1.6 * mask * size) / length)`.
    let step = ((1.6 * mask as f64 * size as f64) / chars.len() as f64).ceil() as usize;
    Ok((chars, size, mask, step))
}

fn uuid_stamp(mut raw: [u8; 16], version: u8) -> [u8; 16] {
    raw[6] = (raw[6] & 0x0f) | (version << 4);
    raw[8] = (raw[8] & 0x3f) | 0x80;
    raw
}

fn fixed<const N: usize>(v: &V, what: &str) -> Data<[u8; N]> {
    let data = bytes(v)?;
    data.as_slice()
        .try_into()
        .map_err(|_| format!("expected {N} {what} bytes"))
}

fn option(value: Option<V>) -> Data<V> {
    match value {
        Some(v) => V::variant("Some", vec![v], Span::default()),
        None => V::variant("None", vec![], Span::default()),
    }
    .map_err(|d| d.message)
}

fn compute(name: &str, a: &[V]) -> Data<V> {
    match name {
        "Digest.hash" => {
            let alg = algorithm(text(&a[0]))?;
            let seed = seed_of(alg, a[1].integer())?;
            array_slice(&digest(alg, seed, &bytes(&a[2])?))
        }
        "Digest.init" => {
            let alg = algorithm(text(&a[0]))?;
            let seed = seed_of(alg, a[1].integer())?;
            array_slice(&Hasher::new(alg, seed).encode())
        }
        "Digest.update" => {
            let mut h = Hasher::decode(&bytes(&a[0])?)?;
            h.update(&bytes(&a[1])?)?;
            array_slice(&h.encode())
        }
        "Digest.finish" => array_slice(&Hasher::decode(&bytes(&a[0])?)?.finish()),
        "Digest.algorithm" => {
            let h = Hasher::decode(&bytes(&a[0])?)?;
            Ok(string(
                match h.alg {
                    Alg::Md5 => "md5",
                    Alg::Sha1 => "sha1",
                    Alg::Sha256 => "sha256",
                    Alg::Sha512 => "sha512",
                    Alg::Sha3_256 => "sha3-256",
                    Alg::Sha3_512 => "sha3-512",
                    Alg::Blake3 => "blake3",
                    Alg::Xxh64 => "xxh64",
                    Alg::Xxh3_128 => "xxh3-128",
                }
                .into(),
            ))
        }
        "Digest.length" => {
            let h = Hasher::decode(&bytes(&a[0])?)?;
            Ok(int(h.total as i64))
        }
        "Digest.hmac" | "Digest.hmac_verify" => {
            let alg = algorithm(text(&a[0]))?;
            let key = bytes(&a[1])?;
            if key.is_empty() {
                return Err("expected a non-empty HMAC key".into());
            }
            let tag = hmac(alg, &key, &bytes(&a[2])?)?;
            if name == "Digest.hmac" {
                return array_slice(&tag);
            }
            let expected = bytes(&a[3])?;
            if expected.len() != tag.len() {
                return Err(format!("expected a {}-byte HMAC tag", tag.len()));
            }
            Ok(V::Lit(L::Bool(constant_time_eq(&tag, &expected))))
        }
        "Digest.siphash24" => {
            let key = fixed::<16>(&a[0], "SipHash key")?;
            Ok(int(siphash24(&key, &bytes(&a[1])?) as i64))
        }
        "Digest.blake3_keyed" => {
            let key = fixed::<32>(&a[0], "BLAKE3 key")?;
            let mut h = Blake3::new(blake3_key(&key), B3_KEYED);
            h.feed(&bytes(&a[1])?);
            array_slice(&h.finish(32))
        }
        "Digest.blake3_derive_key" => {
            let mut context = Blake3::new(B3_IV, B3_DERIVE_CONTEXT);
            context.feed(text(&a[0]).as_bytes());
            let key: [u8; 32] = context.finish(32).try_into().unwrap();
            let mut h = Blake3::new(blake3_key(&key), B3_DERIVE_MATERIAL);
            h.feed(&bytes(&a[1])?);
            array_slice(&h.finish(32))
        }
        "Digest.blake3_xof" => {
            let length = usize::try_from(a[1].integer())
                .ok()
                .filter(|n| (1..=65_536).contains(n))
                .ok_or("expected a BLAKE3 output length of 1..65536")?;
            let mut h = Blake3::new(B3_IV, 0);
            h.feed(&bytes(&a[0])?);
            array_slice(&h.finish(length))
        }
        "Ident.ulid_encode" => {
            let raw = fixed::<16>(&a[0], "ULID")?;
            Ok(string(ulid_encode(u128::from_be_bytes(raw))))
        }
        "Ident.ulid_decode" => array_slice(&ulid_decode(text(&a[0]))?.to_be_bytes()),
        "Ident.ulid_new" => {
            let value = ulid_millis(a[0].integer())? | ulid_random(&a[1])?;
            Ok(string(ulid_encode(value)))
        }
        "Ident.ulid_next" => {
            // Monotonic: a timestamp at or before the previous one reuses the
            // previous timestamp and increments its 80 random bits.
            let previous = ulid_decode(text(&a[0]))?;
            let now = ulid_millis(a[1].integer())?;
            let random = ulid_random(&a[2])?;
            let value = if now > (previous & !RANDOM_MASK) {
                now | random
            } else if previous & RANDOM_MASK == RANDOM_MASK {
                return Err("ULID random component overflowed within one millisecond".into());
            } else {
                previous + 1
            };
            Ok(string(ulid_encode(value)))
        }
        "Ident.uuid_stamp" => {
            let raw = fixed::<16>(&a[0], "UUID")?;
            let version = u8::try_from(a[1].integer())
                .ok()
                .filter(|v| (1..=8).contains(v))
                .ok_or("expected a UUID version of 1..8")?;
            array_slice(&uuid_stamp(raw, version))
        }
        "Ident.uuid_name" => {
            let alg = match a[0].integer() {
                3 => Alg::Md5,
                5 => Alg::Sha1,
                _ => return Err("expected name-based UUID version 3 or 5".into()),
            };
            let namespace = fixed::<16>(&a[1], "UUID namespace")?;
            let mut h = Hasher::new(alg, 0);
            h.update(&namespace)?;
            h.update(&bytes(&a[2])?)?;
            let full = h.finish();
            let raw: [u8; 16] = full[..16].try_into().unwrap();
            array_slice(&uuid_stamp(raw, a[0].integer() as u8))
        }
        "Ident.nanoid_step" => Ok(int(nanoid_params(text(&a[0]), a[1].integer())?.3 as i64)),
        "Ident.nanoid" => {
            let (chars, size, mask, step) = nanoid_params(text(&a[0]), a[1].integer())?;
            let random = bytes(&a[2])?;
            let mut id = String::with_capacity(size);
            let mut produced = 0;
            for block in random.chunks_exact(step) {
                // nanoid reads each block from its last byte to its first.
                for &b in block.iter().rev() {
                    if let Some(&c) = chars.get(usize::from(b) & mask) {
                        id.push(c);
                        produced += 1;
                        if produced == size {
                            return option(Some(string(id)));
                        }
                    }
                }
            }
            option(None)
        }
        _ => unreachable!(),
    }
}

pub(crate) fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    result(compute(name, args), span)
}
