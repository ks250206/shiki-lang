use super::abi::{Output, text};
use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256, Sha384, Sha512};

// The std.crypto contract (ADR 0182) bounds every input to 64 KiB and
// requires a nonempty HMAC key. Keep the provider boundary identical so the
// interpreter, wasm-gc and the WASI reactor reject the same inputs.
const INPUT_LIMIT: usize = 65_536;
const TAG_LEN: usize = 16;

fn bytes_ok(data: &[u8], min: usize, max: usize) -> bool {
    (min..=max).contains(&data.len())
}

fn mac<M: Mac + KeyInit>(key: &[u8], msg: &[u8], tag: Option<(&[u8], usize)>) -> Output {
    if !bytes_ok(key, 1, INPUT_LIMIT) || !bytes_ok(msg, 0, INPUT_LIMIT) {
        return None;
    }
    let mut h = <M as Mac>::new_from_slice(key).ok()?;
    h.update(msg);
    Some(match tag {
        Some((tag, len)) => {
            if tag.len() != len {
                return None;
            }
            vec![h.verify_slice(tag).is_ok() as u8]
        }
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
        ("hmac_sha256_verify", [k, m, t]) => mac::<Hmac<Sha256>>(k, m, Some((t, 32))),
        ("hmac_sha512_verify", [k, m, t]) => mac::<Hmac<Sha512>>(k, m, Some((t, 64))),
        ("hkdf_sha256", [ikm, salt, info, len]) => {
            if !bytes_ok(ikm, 1, INPUT_LIMIT)
                || salt.len() > INPUT_LIMIT
                || info.len() > INPUT_LIMIT
            {
                return None;
            }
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
            let max = if op == "aes256gcm_seal" {
                INPUT_LIMIT - TAG_LEN
            } else {
                INPUT_LIMIT
            };
            let min = if op == "aes256gcm_seal" { 0 } else { TAG_LEN };
            if key.len() != 32 || aad.len() > INPUT_LIMIT || !bytes_ok(msg, min, max) {
                return None;
            }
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
        ("ed25519_sign", [seed, msg]) => {
            if !bytes_ok(seed, 32, 32) || !bytes_ok(msg, 0, INPUT_LIMIT) {
                return None;
            }
            Some(
                SigningKey::from_bytes((*seed).try_into().ok()?)
                    .sign(msg)
                    .to_bytes()
                    .to_vec(),
            )
        }
        ("ed25519_verify", [pk, msg, sig]) => {
            if !bytes_ok(pk, 32, 32) || !bytes_ok(msg, 0, INPUT_LIMIT) || sig.len() != 64 {
                return None;
            }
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
            if !bytes_ok(msg, 0, INPUT_LIMIT) {
                return None;
            }
            let signature = Signature::from_slice(sig).ok()?;
            let pk: [u8; 32] = (*pk).try_into().ok()?;
            let valid = canonical_point(&pk)
                && VerifyingKey::from_bytes(&pk).is_ok_and(|k| k.verify(msg, &signature).is_ok());
            Some(vec![valid as u8])
        }
        ("rs256_sign" | "rs256_verify" | "es256_sign" | "es256_verify", args) => {
            // Match `standard/crypto.rs`'s 0..=64 KiB bound on every JOSE
            // argument before delegating to `shiki_jose`.
            if args.iter().any(|arg| arg.len() > INPUT_LIMIT) {
                return None;
            }
            shiki_jose::run(op, args)
        }
        _ => None,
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
fn input_bounds_match_standard_crypto() {
    let max = vec![0u8; INPUT_LIMIT];
    let over = vec![0u8; INPUT_LIMIT + 1];
    let max_key = vec![1u8; INPUT_LIMIT];

    assert_eq!(
        run("hmac_sha256", &[b"\x01", &max]).map(|v| v.len()),
        Some(32)
    );
    assert!(run("hmac_sha256", &[b"", b""]).is_none());
    assert_eq!(
        run("hmac_sha256", &[&max_key, b""]).map(|v| v.len()),
        Some(32)
    );
    assert!(run("hmac_sha256", &[b"\x01", &over]).is_none());
    assert!(run("hmac_sha512", &[&max_key, &over]).is_none());
    assert!(run("hmac_sha256_verify", &[b"\x01", b"", &max]).is_none());

    assert_eq!(
        run("hkdf_sha256", &[&max, b"", b"", b"8160"]).map(|v| v.len()),
        Some(8160)
    );
    assert!(run("hkdf_sha256", &[&over, b"", b"", b"8160"]).is_none());
    assert!(run("hkdf_sha256", &[b"\x01", &over, b"", b"1"]).is_none());
    assert!(run("hkdf_sha256", &[b"\x01", b"", &over, b"1"]).is_none());

    let key = [0u8; 32];
    let nonce = [0u8; 12];
    let max_plain = vec![0u8; INPUT_LIMIT - 16];
    let over_plain = vec![0u8; INPUT_LIMIT - 15];
    let sealed = run("aes256gcm_seal", &[&key, &nonce, b"", &max_plain]).unwrap();
    assert_eq!(sealed.len(), INPUT_LIMIT);
    assert!(run("aes256gcm_seal", &[&key, &nonce, b"", &over_plain]).is_none());
    assert_eq!(
        run("aes256gcm_open", &[&key, &nonce, b"", &sealed]).map(|v| v.len()),
        Some(INPUT_LIMIT - 16)
    );
    let over_cipher = vec![0u8; INPUT_LIMIT + 1];
    assert!(run("aes256gcm_open", &[&key, &nonce, b"", &over_cipher]).is_none());

    let seed = [7u8; 32];
    let pk = run("ed25519_public", &[&seed]).unwrap();
    let sig = run("ed25519_sign", &[&seed, &max]).unwrap();
    assert_eq!(sig.len(), 64);
    assert_eq!(run("ed25519_verify", &[&pk, &max, &sig]), Some(vec![1]));
    assert!(run("ed25519_sign", &[&seed, &over]).is_none());
    assert!(run("ed25519_verify", &[&pk, &over, &sig]).is_none());

    let mut scalar = vec![0u8; 32];
    scalar[31] = 1;
    assert_eq!(
        run("es256_sign", &[&scalar, &max]).map(|v| v.len()),
        Some(64)
    );
    assert!(run("es256_sign", &[&scalar, &over]).is_none());
    assert!(run("es256_sign", &[&[0u8; 31], &max]).is_none());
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
