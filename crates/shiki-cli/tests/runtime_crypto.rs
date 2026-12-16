//! The generated program runtime implements std.crypto with RustCrypto
//! (ADR 0182) and the interpreter with aws-lc. These crates are
//! dev-dependencies here so that the workspace lockfile, which
//! scripts/audit.py scans, pins every crate of crates/shiki-cli/runtime
//! (ADR 0030). This test checks that both implementations agree.
#![cfg(not(target_family = "wasm"))]

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aws_lc_rs::{aead, hkdf, hmac, pbkdf2, signature, signature::KeyPair};
use ed25519_dalek::Signer;
use std::num::NonZeroU32;

fn bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

#[test]
fn aes_256_gcm_matches_aws_lc() {
    for (i, len) in [0, 1, 15, 16, 17, 255, 1000, 65536].into_iter().enumerate() {
        let key = bytes(i as u64, 32);
        let nonce = bytes(100 + i as u64, 12);
        let aad = bytes(200 + i as u64, i * 7);
        let plain = bytes(300 + i as u64, len);

        let mut ours = plain.clone();
        let cipher = aes_gcm::Aes256Gcm::new_from_slice(&key).unwrap();
        cipher
            .encrypt_in_place(aes_gcm::Nonce::from_slice(&nonce), &aad, &mut ours)
            .unwrap();

        let mut theirs = plain.clone();
        let sealing =
            aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, &key).unwrap());
        sealing
            .seal_in_place_append_tag(
                aead::Nonce::try_assume_unique_for_key(&nonce).unwrap(),
                aead::Aad::from(aad.as_slice()),
                &mut theirs,
            )
            .unwrap();
        assert_eq!(ours, theirs, "length {len}");

        cipher
            .decrypt_in_place(aes_gcm::Nonce::from_slice(&nonce), &aad, &mut ours)
            .unwrap();
        assert_eq!(ours, plain);
    }
}

#[test]
fn hmac_hkdf_and_pbkdf2_match_aws_lc() {
    use hmac_crate::Mac;
    for i in 0..8u64 {
        let key = bytes(i, (i as usize) * 19 + 1);
        let msg = bytes(50 + i, (i as usize) * 97);

        let mut mac = <hmac_crate::Hmac<sha2::Sha256> as Mac>::new_from_slice(&key).unwrap();
        mac.update(&msg);
        let theirs = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &key), &msg);
        assert_eq!(mac.finalize().into_bytes().as_slice(), theirs.as_ref());

        let mut mac = <hmac_crate::Hmac<sha2::Sha512> as Mac>::new_from_slice(&key).unwrap();
        mac.update(&msg);
        let theirs = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA512, &key), &msg);
        assert_eq!(mac.finalize().into_bytes().as_slice(), theirs.as_ref());
    }

    struct Len(usize);
    impl hkdf::KeyType for Len {
        fn len(&self) -> usize {
            self.0
        }
    }
    for len in [1, 32, 42, 8160] {
        let (ikm, salt, info) = (bytes(1, 22), bytes(2, 13), bytes(3, 10));
        let mut ours = vec![0; len];
        hkdf_crate::Hkdf::<sha2::Sha256>::new(Some(&salt), &ikm)
            .expand(&info, &mut ours)
            .unwrap();
        let mut theirs = vec![0; len];
        hkdf::Salt::new(hkdf::HKDF_SHA256, &salt)
            .extract(&ikm)
            .expand(&[&info], Len(len))
            .unwrap()
            .fill(&mut theirs)
            .unwrap();
        assert_eq!(ours, theirs, "HKDF length {len}");
    }

    let (password, salt) = (b"correct horse".as_slice(), bytes(4, 16));
    let mut ours = [0; 32];
    pbkdf2_crate::pbkdf2_hmac::<sha2::Sha256>(password, &salt, 1000, &mut ours);
    let mut theirs = [0; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(1000).unwrap(),
        &salt,
        password,
        &mut theirs,
    );
    assert_eq!(ours, theirs);
}

#[test]
fn ed25519_matches_aws_lc() {
    for i in 0..8u64 {
        let seed: [u8; 32] = bytes(i, 32).try_into().unwrap();
        let msg = bytes(70 + i, (i as usize) * 33);
        let ours = ed25519_dalek::SigningKey::from_bytes(&seed);
        let theirs = signature::Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
        assert_eq!(
            ours.verifying_key().as_bytes(),
            theirs.public_key().as_ref()
        );
        assert_eq!(
            ours.sign(&msg).to_bytes().as_slice(),
            theirs.sign(&msg).as_ref()
        );
    }
}
