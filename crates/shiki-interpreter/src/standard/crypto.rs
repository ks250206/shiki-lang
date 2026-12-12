//! Fixed algorithms and bounded byte inputs for the native interpreter.
//! Clear temporary buffers here. Guest values remain ordinary arrays.
use super::{Data, array_slice as output, result};
use crate::value::Value as V;
use aws_lc_rs::{
    aead, hkdf, hmac, pbkdf2,
    signature::{self, KeyPair},
};
use shiki_syntax::{Fallible, Literal as L, Span};
use std::num::NonZeroU32;
use zeroize::Zeroizing;

const LIMIT: usize = 65_536;
const TAG_LEN: usize = 16;

fn input_with_extra(v: &V, min: usize, max: usize, extra: usize) -> Data<Zeroizing<Vec<u8>>> {
    let V::Array(xs, _) = v else { unreachable!() };
    if !(min..=max).contains(&xs.len()) {
        return Err("invalid cryptographic input length".into());
    }
    let mut data = Zeroizing::new(Vec::with_capacity(xs.len() + extra));
    match xs {
        crate::array::Buffer::Packed(p) => {
            for &w in &p.data {
                if w > 255 {
                    return Err("byte outside 0..255".into());
                }
                data.push(w as u8);
            }
        }
        crate::array::Buffer::Values(vs) => {
            for x in vs.iter() {
                data.push(u8::try_from(x.integer()).map_err(|_| "byte outside 0..255")?);
            }
        }
    }
    Ok(data)
}

fn input(v: &V, min: usize, max: usize) -> Data<Zeroizing<Vec<u8>>> {
    input_with_extra(v, min, max, 0)
}

fn input_fixed<const N: usize>(v: &V) -> Data<Zeroizing<[u8; N]>> {
    let V::Array(xs, _) = v else { unreachable!() };
    if xs.len() != N {
        return Err("invalid cryptographic input length".into());
    }
    let mut data = Zeroizing::new([0u8; N]);
    match xs {
        crate::array::Buffer::Packed(p) => {
            for (dst, &w) in data.iter_mut().zip(&p.data) {
                if w > 255 {
                    return Err("byte outside 0..255".into());
                }
                *dst = w as u8;
            }
        }
        crate::array::Buffer::Values(vs) => {
            for (dst, x) in data.iter_mut().zip(vs.iter()) {
                *dst = u8::try_from(x.integer()).map_err(|_| "byte outside 0..255")?;
            }
        }
    }
    Ok(data)
}

struct OutputLen(usize);

impl hkdf::KeyType for OutputLen {
    fn len(&self) -> usize {
        self.0
    }
}

fn aes_gcm(seal: bool, a: &[V]) -> Data<V> {
    let key = input_fixed::<32>(&a[0])?;
    let nonce = input_fixed::<12>(&a[1])?;
    let aad = input(&a[2], 0, LIMIT)?;
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_256_GCM, &*key).map_err(|_| "invalid AES key")?,
    );
    // The caller supplies a unique nonce per encryption with a given key.
    let nonce = aead::Nonce::try_assume_unique_for_key(&*nonce).map_err(|_| "invalid nonce")?;
    let aad = aead::Aad::from(aad.as_slice());
    if seal {
        let mut data = input_with_extra(&a[3], 0, LIMIT - TAG_LEN, TAG_LEN)?;
        key.seal_in_place_append_tag(nonce, aad, &mut *data)
            .map_err(|_| "AES-GCM encryption failed")?;
        output(&data)
    } else {
        let mut data = input(&a[3], TAG_LEN, LIMIT)?;
        let plaintext = key
            .open_in_place(nonce, aad, &mut data)
            .map_err(|_| "AES-GCM authentication failed")?;
        output(plaintext)
    }
}

fn compute(name: &str, a: &[V]) -> Data<V> {
    match name {
        "Crypto.hmac_sha256" | "Crypto.hmac_sha256_verify" => {
            let key = input(&a[0], 1, LIMIT)?;
            let msg = input(&a[1], 0, LIMIT)?;
            let key = hmac::Key::new(hmac::HMAC_SHA256, &key);
            if name == "Crypto.hmac_sha256" {
                output(hmac::sign(&key, &msg).as_ref())
            } else {
                let tag = input_fixed::<32>(&a[2])?;
                Ok(V::Lit(L::Bool(hmac::verify(&key, &msg, &*tag).is_ok())))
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
            let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, &salt).extract(&ikm);
            let mut out = Zeroizing::new(vec![0; length]);
            prk.expand(&[&info], OutputLen(length))
                .and_then(|okm| okm.fill(&mut out))
                .map_err(|_| "HKDF failed")?;
            output(&out)
        }
        "Crypto.aes256gcm_seal" => aes_gcm(true, a),
        "Crypto.aes256gcm_open" => aes_gcm(false, a),
        "Crypto.ed25519_public" | "Crypto.ed25519_sign" => {
            let seed = input_fixed::<32>(&a[0])?;
            let pair = signature::Ed25519KeyPair::from_seed_unchecked(&*seed)
                .map_err(|_| "invalid Ed25519 seed")?;
            if name == "Crypto.ed25519_public" {
                output(pair.public_key().as_ref())
            } else {
                let msg = input(&a[1], 0, LIMIT)?;
                output(
                    pair.try_sign(&msg)
                        .map_err(|_| "Ed25519 signing failed")?
                        .as_ref(),
                )
            }
        }
        "Crypto.ed25519_verify" => {
            let public = input_fixed::<32>(&a[0])?;
            let msg = input(&a[1], 0, LIMIT)?;
            let sig = input_fixed::<64>(&a[2])?;
            let key = signature::UnparsedPublicKey::new(&signature::ED25519, public.as_slice());
            Ok(V::Lit(L::Bool(key.verify(&msg, &*sig).is_ok())))
        }
        "Crypto.password_hash" | "Crypto.password_verify" => {
            let password = input(&a[0], 1, 1024)?;
            let salt = input_fixed::<16>(&a[1])?;
            let rounds = NonZeroU32::new(600_000).unwrap();
            let alg = pbkdf2::PBKDF2_HMAC_SHA256;
            if name == "Crypto.password_hash" {
                let mut out = Zeroizing::new([0; 32]);
                pbkdf2::derive(alg, rounds, &*salt, &password, &mut *out);
                output(&*out)
            } else {
                let digest = input_fixed::<32>(&a[2])?;
                let valid = pbkdf2::verify(alg, rounds, &*salt, &password, &*digest).is_ok();
                Ok(V::Lit(L::Bool(valid)))
            }
        }
        _ => unreachable!(),
    }
}

pub(crate) fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    result(compute(name, args), span)
}
