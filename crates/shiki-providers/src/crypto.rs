use super::abi::{Output, text};
use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256, Sha384, Sha512};

fn mac<M: Mac + KeyInit>(key: &[u8], msg: &[u8], tag: Option<&[u8]>) -> Output {
    let mut h = <M as Mac>::new_from_slice(key).ok()?;
    h.update(msg);
    Some(match tag {
        Some(tag) => vec![h.verify_slice(tag).is_ok() as u8],
        None => h.finalize().into_bytes().to_vec(),
    })
}

/// As `canonical_point` of the interpreter's `standard/crypto_portable.rs`.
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

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    match (op, args) {
        ("sha256", [m]) => Some(Sha256::digest(m).to_vec()),
        ("sha384", [m]) => Some(Sha384::digest(m).to_vec()),
        ("sha512", [m]) => Some(Sha512::digest(m).to_vec()),
        ("hmac_sha256", [k, m]) => mac::<Hmac<Sha256>>(k, m, None),
        ("hmac_sha512", [k, m]) => mac::<Hmac<Sha512>>(k, m, None),
        ("hmac_sha256_verify", [k, m, t]) => mac::<Hmac<Sha256>>(k, m, Some(t)),
        ("hmac_sha512_verify", [k, m, t]) => mac::<Hmac<Sha512>>(k, m, Some(t)),
        ("hkdf_sha256", [ikm, salt, info, len]) => {
            let len = text(len)?.parse().ok()?;
            if !(1..=8160).contains(&len) {
                return None;
            }
            let mut out = vec![0; len];
            hkdf::Hkdf::<Sha256>::new(Some(salt), ikm)
                .expand(info, &mut out)
                .ok()?;
            Some(out)
        }
        ("pbkdf2_sha256", [password, salt, rounds]) => {
            let rounds = text(rounds)?.parse().ok()?;
            if !(1..=10_000_000).contains(&rounds) {
                return None;
            }
            let mut out = vec![0; 32];
            pbkdf2::pbkdf2_hmac::<Sha256>(password, salt, rounds, &mut out);
            Some(out)
        }
        ("pbkdf2_sha256_verify", [password, salt, rounds, digest]) => {
            let mut derived = run("pbkdf2_sha256", &[password, salt, rounds])?;
            // Compare in constant time, then clear the derived key.
            let mut difference = u8::from(derived.len() != digest.len());
            for (x, y) in derived.iter().zip(*digest) {
                difference |= x ^ y;
            }
            zeroize::Zeroize::zeroize(&mut derived);
            Some(vec![(std::hint::black_box(difference) == 0) as u8])
        }
        ("aes256gcm_seal" | "aes256gcm_open", [key, nonce, aad, msg]) if nonce.len() == 12 => {
            let cipher = Aes256Gcm::new_from_slice(key).ok()?;
            let nonce = Nonce::from_slice(nonce);
            let payload = Payload { msg, aad };
            if op == "aes256gcm_seal" {
                cipher.encrypt(nonce, payload)
            } else {
                cipher.decrypt(nonce, payload)
            }
            .ok()
        }
        ("ed25519_keypair", [seed]) => {
            let key = SigningKey::from_bytes((*seed).try_into().ok()?);
            Some([*seed, key.verifying_key().as_bytes()].concat())
        }
        ("ed25519_public", [seed]) => Some(
            SigningKey::from_bytes((*seed).try_into().ok()?)
                .verifying_key()
                .to_bytes()
                .to_vec(),
        ),
        ("ed25519_sign", [seed, msg]) => Some(
            SigningKey::from_bytes((*seed).try_into().ok()?)
                .sign(msg)
                .to_bytes()
                .to_vec(),
        ),
        ("ed25519_verify", [pk, msg, sig]) => {
            let signature = Signature::from_slice(sig).ok()?;
            let valid = VerifyingKey::from_bytes((*pk).try_into().ok()?).is_ok_and(|k| {
                // Re-encode the point, since as_bytes retains the original input.
                k.to_edwards().compress().as_bytes() == k.as_bytes()
                    && k.verify_strict(msg, &signature).is_ok()
            });
            Some(vec![valid as u8])
        }
        // The rule of std.crypto on every target (ADR 0182): small-order points
        // are accepted, non-canonical public keys are not.
        ("ed25519_verify_portable", [pk, msg, sig]) => {
            let signature = Signature::from_slice(sig).ok()?;
            let pk: [u8; 32] = (*pk).try_into().ok()?;
            let valid = canonical_point(&pk)
                && VerifyingKey::from_bytes(&pk).is_ok_and(|k| k.verify(msg, &signature).is_ok());
            Some(vec![valid as u8])
        }
        _ => shiki_jose::run(op, args),
    }
}

#[test]
fn reject_noncanonical_public_key() {
    // Little-endian y = 2^255 - 19, with the sign bit clear.
    let mut key = [0xff; 32];
    key[0] = 0xed;
    key[31] = 0x7f;
    let sig = run("ed25519_sign", &[&[7; 32], b"message"]).unwrap();
    assert_eq!(
        run("ed25519_verify", &[&key, b"message", &sig]),
        Some(vec![0])
    );
}

#[test]
fn portable_verification_accepts_small_order_points() {
    let identity = [&[1u8][..], &[0; 31]].concat();
    let negative = [&[1u8][..], &[0; 30], &[128]].concat();
    let sig = [&identity[..], &[0; 32]].concat();
    let check = |op, pk: &[u8]| run(op, &[pk, b"", &sig]);
    assert_eq!(check("ed25519_verify_portable", &identity), Some(vec![1]));
    assert_eq!(check("ed25519_verify_portable", &negative), Some(vec![0]));
    assert_eq!(check("ed25519_verify", &identity), Some(vec![0]));
}

#[test]
fn verify_password_digest() {
    let args: [&[u8]; 3] = [b"password", b"salt", b"2"];
    let mut digest = run("pbkdf2_sha256", &args).unwrap();
    let check = |d: &[u8]| run("pbkdf2_sha256_verify", &[args[0], args[1], args[2], d]);
    assert_eq!(check(&digest), Some(vec![1]));
    assert_eq!(check(&digest[1..]), Some(vec![0]));
    digest[31] ^= 1;
    assert_eq!(check(&digest), Some(vec![0]));
}
