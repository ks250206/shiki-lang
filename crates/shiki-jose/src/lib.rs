//! Fixed JOSE byte operations shared by the interpreter and prebuilt providers.
use p256::ecdsa::{
    Signature, SigningKey, VerifyingKey,
    signature::{Signer, Verifier},
};
use rsa::{BoxedUint, PublicKey, traits::PublicKeyParts};
#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
use rsa::{PrivateKey, pkcs8::DecodePrivateKey};
use sha2::Sha256;

fn integer(bytes: &[u8]) -> Option<BoxedUint> {
    if *bytes.first()? == 0 {
        return None;
    }
    BoxedUint::from_be_slice(bytes, (bytes.len() * 8) as u32).ok()
}

/// Verification returns one byte (0 or 1). Invalid inputs fail closed.
pub fn run(op: &str, args: &[&[u8]]) -> Option<Vec<u8>> {
    match (op, args) {
        ("rs256_verify", [n, e, msg, sig])
            if (256..=512).contains(&n.len()) && e.len() <= 8 && sig.len() == n.len() =>
        {
            let key = PublicKey::new(integer(n)?, integer(e)?).ok()?;
            if key.n().bit_width() < 2048 || sig >= n {
                return None;
            }
            Some(vec![key.pkcs1v15_verify::<Sha256>(msg, sig).is_ok() as u8])
        }
        #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
        ("rs256_sign", [der, msg]) if der.len() <= 4096 => {
            let key = PrivateKey::from_pkcs8_der(der).ok()?;
            if !(2048..=4096).contains(&key.n().bit_width()) {
                return None;
            }
            key.pkcs1v15_sign::<Sha256>(msg).ok()
        }
        ("es256_verify", [pk, msg, sig]) if pk.len() == 65 && pk[0] == 4 && sig.len() == 64 => {
            let key = VerifyingKey::from_sec1_bytes(pk).ok()?;
            let signature = Signature::from_slice(sig).ok()?;
            Some(vec![key.verify(msg, &signature).is_ok() as u8])
        }
        ("es256_sign", [scalar, msg]) if scalar.len() == 32 => {
            let key = SigningKey::from_slice(scalar).ok()?;
            let sig: Signature = key.try_sign(msg).ok()?;
            Some(sig.to_bytes().to_vec())
        }
        _ => None,
    }
}
