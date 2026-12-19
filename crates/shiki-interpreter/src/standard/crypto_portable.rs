//! `std.crypto` for native and WASI programs (ADR 0182). The algorithms
//! are the audited RustCrypto implementations, and the input checks,
//! limits and messages are those of the interpreter's `crypto.rs`, so every
//! target returns the same bytes and the same errors. Temporary buffers are
//! cleared; guest values remain ordinary arrays.
use super::{Data, array_slice as output, result};
use crate::value::Value as V;
use aes_gcm::{
    Aes256Gcm, KeyInit,
    aead::{AeadInPlace, generic_array::GenericArray},
};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hmac::{Hmac, Mac};
use sha2::{Sha256, Sha512};
use shiki_syntax::{Fallible, Literal as L, Span};
use zeroize::Zeroizing;

const LIMIT: usize = 65_536;
const TAG_LEN: usize = 16;
const PASSWORD_ROUNDS: u32 = 600_000;

fn input_with_extra(v: &V, min: usize, max: usize, extra: usize) -> Data<Zeroizing<Vec<u8>>> {
    let V::Array(xs, _) = v else { unreachable!() };
    if !(min..=max).contains(&xs.len()) {
        return Err("invalid cryptographic input length".into());
    }
    let mut data = Zeroizing::new(Vec::with_capacity(xs.len() + extra));
    match xs {
        crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Int => {
            for &w in &p.data {
                if w > 255 {
                    return Err("byte outside 0..255".into());
                }
                data.push(w as u8);
            }
        }
        _ => {
            for x in xs.iter() {
                data.push(u8::try_from(x.integer()).map_err(|_| "byte outside 0..255")?);
            }
        }
    }
    Ok(data)
}

fn input(v: &V, min: usize, max: usize) -> Data<Zeroizing<Vec<u8>>> {
    input_with_extra(v, min, max, 0)
}

// Fill a caller-owned Zeroizing<[u8; N]> in place so secret bytes are never
// moved across stack frames by value.
fn fill_fixed<const N: usize>(v: &V, dst: &mut [u8; N]) -> Data<()> {
    let V::Array(xs, _) = v else { unreachable!() };
    if xs.len() != N {
        return Err("invalid cryptographic input length".into());
    }
    match xs {
        crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Int => {
            for (slot, &w) in dst.iter_mut().zip(&p.data) {
                if w > 255 {
                    return Err("byte outside 0..255".into());
                }
                *slot = w as u8;
            }
        }
        _ => {
            for (slot, x) in dst.iter_mut().zip(xs.iter()) {
                *slot = u8::try_from(x.integer()).map_err(|_| "byte outside 0..255")?;
            }
        }
    }
    Ok(())
}

/// Whether an Ed25519 public key is a canonical point encoding. The
/// interpreter's aws-lc rejects a y coordinate of p = 2^255 - 19 or more
/// and an x of 0 with the sign bit set (RFC 8032, section 5.1.3), which the
/// RustCrypto decoder accepts.
fn canonical_point(bytes: &[u8; 32]) -> bool {
    let negative = bytes[31] & 0x80 != 0;
    let top = bytes[31] & 0x7f;
    let full = top == 0x7f && bytes[1..31].iter().all(|&b| b == 0xff);
    if full && bytes[0] >= 0xed {
        return false;
    }
    // y = 1 or y = p - 1 gives x = 0, which has no negative form.
    let one = bytes[0] == 1 && top == 0 && bytes[1..31].iter().all(|&b| b == 0);
    let minus_one = full && bytes[0] == 0xec;
    !(negative && (one || minus_one))
}

/// Compare without an early exit, as the interpreter's verifiers do.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn aes_gcm(seal: bool, a: &[V]) -> Data<V> {
    let mut key = Zeroizing::new([0u8; 32]);
    fill_fixed(&a[0], &mut key)?;
    let mut nonce = Zeroizing::new([0u8; 12]);
    fill_fixed(&a[1], &mut nonce)?;
    let aad = input(&a[2], 0, LIMIT)?;
    let cipher = Aes256Gcm::new(GenericArray::from_slice(&*key));
    // The caller supplies a unique nonce per encryption with a given key.
    let nonce = GenericArray::from_slice(&*nonce);
    if seal {
        let mut data = input_with_extra(&a[3], 0, LIMIT - TAG_LEN, TAG_LEN)?;
        cipher
            .encrypt_in_place(nonce, &aad, &mut *data)
            .map_err(|_| "AES-GCM encryption failed")?;
        output(&data)
    } else {
        let mut data = input(&a[3], TAG_LEN, LIMIT)?;
        cipher
            .decrypt_in_place(nonce, &aad, &mut *data)
            .map_err(|_| "AES-GCM authentication failed")?;
        output(&data)
    }
}

fn hmac_sign<M: Mac + KeyInit>(key: &[u8], msg: &[u8]) -> Zeroizing<Vec<u8>> {
    let mut mac = <M as KeyInit>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(msg);
    Zeroizing::new(mac.finalize().into_bytes().to_vec())
}

fn hmac_verify<M: Mac + KeyInit>(key: &[u8], msg: &[u8], tag: &[u8]) -> bool {
    let mut mac = <M as KeyInit>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(msg);
    mac.verify_slice(tag).is_ok()
}

fn compute(name: &str, a: &[V]) -> Data<V> {
    match name {
        "Crypto.rs256_sign"
        | "Crypto.es256_sign"
        | "Crypto.rs256_verify"
        | "Crypto.es256_verify" => {
            let inputs = a
                .iter()
                .map(|v| input(v, 0, LIMIT))
                .collect::<Data<Vec<_>>>()?;
            let args = inputs.iter().map(|v| v.as_slice()).collect::<Vec<_>>();
            let bytes =
                shiki_jose::run(&name[7..], &args).ok_or("invalid JOSE key or signature")?;
            if name.ends_with("_verify") {
                Ok(V::Lit(L::Bool(bytes == [1])))
            } else {
                output(&bytes)
            }
        }
        "Crypto.hmac_sha256" | "Crypto.hmac_sha256_verify" => {
            let key = input(&a[0], 1, LIMIT)?;
            let msg = input(&a[1], 0, LIMIT)?;
            if name == "Crypto.hmac_sha256" {
                output(&hmac_sign::<Hmac<Sha256>>(&key, &msg))
            } else {
                let mut tag = Zeroizing::new([0u8; 32]);
                fill_fixed(&a[2], &mut tag)?;
                let valid = hmac_verify::<Hmac<Sha256>>(&key, &msg, &*tag);
                Ok(V::Lit(L::Bool(valid)))
            }
        }
        "Crypto.hmac_sha512" | "Crypto.hmac_sha512_verify" => {
            let key = input(&a[0], 1, LIMIT)?;
            let msg = input(&a[1], 0, LIMIT)?;
            if name == "Crypto.hmac_sha512" {
                output(&hmac_sign::<Hmac<Sha512>>(&key, &msg))
            } else {
                let mut tag = Zeroizing::new([0u8; 64]);
                fill_fixed(&a[2], &mut tag)?;
                let valid = hmac_verify::<Hmac<Sha512>>(&key, &msg, &*tag);
                Ok(V::Lit(L::Bool(valid)))
            }
        }
        "Crypto.hkdf_sha256" => {
            let ikm = input(&a[0], 1, LIMIT)?;
            let salt = input(&a[1], 0, LIMIT)?;
            let info = input(&a[2], 0, LIMIT)?;
            let length = match a[3].integer() {
                n @ 1..=8160 => n as usize,
                _ => return Err("expected HKDF output length in 1..8160".into()),
            };
            let prk = hkdf::Hkdf::<Sha256>::new(Some(&salt), &ikm);
            let mut out = Zeroizing::new(vec![0; length]);
            prk.expand(&info, &mut out).map_err(|_| "HKDF failed")?;
            output(&out)
        }
        "Crypto.aes256gcm_seal" => aes_gcm(true, a),
        "Crypto.aes256gcm_open" => aes_gcm(false, a),
        "Crypto.ed25519_public" | "Crypto.ed25519_sign" => {
            let mut seed = Zeroizing::new([0u8; 32]);
            fill_fixed(&a[0], &mut seed)?;
            let pair = SigningKey::from_bytes(&*seed);
            if name == "Crypto.ed25519_public" {
                output(pair.verifying_key().as_bytes())
            } else {
                let msg = input(&a[1], 0, LIMIT)?;
                output(&pair.sign(&msg).to_bytes())
            }
        }
        "Crypto.ed25519_verify" => {
            let mut public = Zeroizing::new([0u8; 32]);
            fill_fixed(&a[0], &mut public)?;
            let msg = input(&a[1], 0, LIMIT)?;
            let mut sig = Zeroizing::new([0u8; 64]);
            fill_fixed(&a[2], &mut sig)?;
            let valid = canonical_point(&public)
                && VerifyingKey::from_bytes(&*public)
                    .is_ok_and(|key| key.verify(&msg, &Signature::from_bytes(&*sig)).is_ok());
            Ok(V::Lit(L::Bool(valid)))
        }
        "Crypto.password_hash" | "Crypto.password_verify" => {
            let password = input(&a[0], 1, 1024)?;
            let mut salt = Zeroizing::new([0u8; 16]);
            fill_fixed(&a[1], &mut salt)?;
            let mut digest = Zeroizing::new([0u8; 32]);
            if name == "Crypto.password_verify" {
                fill_fixed(&a[2], &mut digest)?;
            }
            let mut out = Zeroizing::new([0u8; 32]);
            pbkdf2::pbkdf2_hmac::<Sha256>(&password, &*salt, PASSWORD_ROUNDS, &mut *out);
            if name == "Crypto.password_hash" {
                output(&*out)
            } else {
                Ok(V::Lit(L::Bool(same(&*out, &*digest))))
            }
        }
        _ => unreachable!(),
    }
}

pub fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    result(compute(name, args), span)
}
