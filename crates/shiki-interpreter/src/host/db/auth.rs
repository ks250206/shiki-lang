//! PostgreSQL password authentication (ADR 0102): MD5 (RFC 1321) and
//! SCRAM-SHA-256 (RFC 5802, RFC 7677) built on the existing `sha2` crate.
//! The client never sends the password itself unless the policy enables
//! cleartext authentication on TLS or loopback.
use base64::prelude::*;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, String>;

/// RFC 1321. Only the legacy `md5` PostgreSQL method uses it.
pub(crate) fn md5(input: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: [u32; 64] =
        std::array::from_fn(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32);
    let mut state: [u32; 4] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];
    // The input is `password || user` in the md5 method: wipe every copy.
    let mut message = Zeroizing::new(Vec::with_capacity(input.len() + 72));
    message.extend_from_slice(input);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((input.len() as u64).wrapping_mul(8)).to_le_bytes());
    for block in message.as_chunks::<64>().0 {
        let m: Zeroizing<[u32; 16]> = Zeroizing::new(std::array::from_fn(|i| {
            u32::from_le_bytes(block[i * 4..i * 4 + 4].try_into().unwrap())
        }));
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let rotated = a
                .wrapping_add(f)
                .wrapping_add(k[i])
                .wrapping_add(m[g])
                .rotate_left(S[i]);
            (a, d, c) = (d, c, b);
            b = b.wrapping_add(rotated);
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d]) {
            *s = s.wrapping_add(v);
        }
    }
    let mut out = [0; 16];
    for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// `"md5" || md5_hex(md5_hex(password || user) || salt)`, NUL excluded.
pub(crate) fn md5_password(user: &str, password: &str, salt: [u8; 4]) -> Zeroizing<String> {
    let mut inner = Zeroizing::new(Vec::with_capacity(password.len() + user.len()));
    inner.extend_from_slice(password.as_bytes());
    inner.extend_from_slice(user.as_bytes());
    let mut outer = Zeroizing::new(hex::encode(md5(&inner)).into_bytes());
    outer.extend_from_slice(&salt);
    Zeroizing::new(format!("md5{}", hex::encode(md5(&outer))))
}

pub(crate) fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut block = Zeroizing::new([0u8; 64]);
    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let pad = |byte: u8| Zeroizing::new(block.map(|b| b ^ byte));
    let mut inner = Sha256::new();
    inner.update(*pad(0x36));
    for part in parts {
        inner.update(part);
    }
    let mut outer = Sha256::new();
    outer.update(*pad(0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

/// PBKDF2-HMAC-SHA-256 with a single 32-byte output block (RFC 8018).
pub(crate) fn pbkdf2(password: &[u8], salt: &[u8], iterations: u32) -> Zeroizing<[u8; 32]> {
    let mut u = Zeroizing::new(hmac(password, &[salt, &1u32.to_be_bytes()]));
    let mut out = Zeroizing::new(*u);
    for _ in 1..iterations {
        *u = hmac(password, &[&*u]);
        for (o, b) in out.iter_mut().zip(*u) {
            *o ^= b;
        }
    }
    out
}

/// One client side of a SCRAM-SHA-256 exchange without channel binding.
pub(crate) struct Scram {
    nonce: String,
    first_bare: String,
    password: Zeroizing<String>,
    server_signature: Option<[u8; 32]>,
}

/// RFC 7677 §4: fewer than 4096 iterations is a downgrade.
const MIN_ITERATIONS: u32 = 4096;
/// SCRAM iteration counts above this bound only slow the client down.
const MAX_ITERATIONS: u32 = 1_000_000;

impl Scram {
    pub(crate) fn new(password: &str, nonce: &[u8; 18]) -> Self {
        let nonce = BASE64_STANDARD.encode(nonce);
        // PostgreSQL ignores the SCRAM user name; the startup packet names the role.
        Self {
            first_bare: format!("n=,r={nonce}"),
            nonce,
            password: Zeroizing::new(password.to_owned()),
            server_signature: None,
        }
    }

    /// `client-first-message`: no channel binding (`n,,`).
    pub(crate) fn client_first(&self) -> String {
        format!("n,,{}", self.first_bare)
    }

    /// Answer `server-first-message` with `client-final-message`.
    /// Runs PBKDF2: call it off the async worker threads.
    pub(crate) fn client_final(&mut self, server_first: &str) -> Result<String> {
        if self.server_signature.is_some() {
            return Err("SCRAM exchange out of order".into());
        }
        let mut nonce = None;
        let mut salt = None;
        let mut iterations = None;
        for attribute in server_first.split(',') {
            match attribute.split_once('=') {
                Some(("r", v)) => nonce = Some(v),
                Some(("s", v)) => salt = Some(BASE64_STANDARD.decode(v).map_err(|_| "bad salt")?),
                Some(("i", v)) => iterations = v.parse::<u32>().ok(),
                Some(("m", _)) => return Err("unsupported SCRAM extension".into()),
                _ => {}
            }
        }
        let (Some(nonce), Some(salt), Some(iterations)) = (nonce, salt, iterations) else {
            return Err("malformed SCRAM server-first-message".into());
        };
        // The server extends the client nonce; it may not replace it.
        if !nonce.starts_with(&self.nonce) || nonce.len() == self.nonce.len() {
            return Err("SCRAM nonce mismatch".into());
        }
        if !(MIN_ITERATIONS..=MAX_ITERATIONS).contains(&iterations) || salt.is_empty() {
            return Err("unacceptable SCRAM parameters".into());
        }
        let salted = pbkdf2(self.password.as_bytes(), &salt, iterations);
        let client_key = Zeroizing::new(hmac(&*salted, &[b"Client Key"]));
        let stored_key: Zeroizing<[u8; 32]> = Zeroizing::new(Sha256::digest(*client_key).into());
        let without_proof = format!("c=biws,r={nonce}");
        let message = format!("{},{server_first},{without_proof}", self.first_bare);
        let signature = Zeroizing::new(hmac(&*stored_key, &[message.as_bytes()]));
        let proof: Zeroizing<Vec<u8>> = Zeroizing::new(
            client_key
                .iter()
                .zip(*signature)
                .map(|(a, b)| a ^ b)
                .collect(),
        );
        let server_key = Zeroizing::new(hmac(&*salted, &[b"Server Key"]));
        self.server_signature = Some(hmac(&*server_key, &[message.as_bytes()]));
        Ok(format!(
            "{without_proof},p={}",
            BASE64_STANDARD.encode(&*proof)
        ))
    }

    /// Verify `server-final-message`, proving that the server knew the
    /// salted password too. Without this check a fake server could accept
    /// any proof.
    pub(crate) fn verify(&self, server_final: &str) -> Result<()> {
        let expected = self.server_signature.ok_or("SCRAM exchange out of order")?;
        if let Some(error) = server_final.strip_prefix("e=") {
            return Err(format!("SCRAM server error {error}"));
        }
        let signature = server_final
            .strip_prefix("v=")
            .and_then(|v| BASE64_STANDARD.decode(v.split(',').next()?).ok())
            .ok_or("malformed SCRAM server-final-message")?;
        // Constant-time comparison of the 32-byte signature.
        if signature.len() != 32
            || signature
                .iter()
                .zip(expected)
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                != 0
        {
            return Err("SCRAM server signature mismatch".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_rfc_1321_vectors() {
        for (input, digest) in [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("a", "0cc175b9c0f1b6a831c399e269772661"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
            (
                "12345678901234567890123456789012345678901234567890123456789012345678901234567890",
                "57edf4a22be3c955ac49da2e2107b67a",
            ),
        ] {
            assert_eq!(hex::encode(md5(input.as_bytes())), digest, "{input}");
        }
        // PostgreSQL's documented construction for role "u", password "p".
        let inner = hex::encode(md5(b"pu"));
        let mut outer = inner.into_bytes();
        outer.extend_from_slice(&[1, 2, 3, 4]);
        assert_eq!(
            *md5_password("u", "p", [1, 2, 3, 4]),
            format!("md5{}", hex::encode(md5(&outer)))
        );
    }

    #[test]
    fn hmac_and_pbkdf2_match_published_vectors() {
        // RFC 4231 test case 2.
        assert_eq!(
            hex::encode(hmac(b"Jefe", &[b"what do ya want ", b"for nothing?"])),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // RFC 7914 §11 PBKDF2-HMAC-SHA-256 (first 32 bytes, c = 1).
        assert_eq!(
            hex::encode(*pbkdf2(b"passwd", b"salt", 1)),
            "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc"
        );
    }

    #[test]
    fn scram_matches_rfc_7677_example() {
        // RFC 7677 §3 with user "user", password "pencil". PostgreSQL sends
        // an empty n=, so rebuild the client-first-message the RFC used.
        let mut scram = Scram::new("pencil", &[0; 18]);
        scram.nonce = "rOprNGfwEbeRWgbNEkqO".into();
        scram.first_bare = "n=user,r=rOprNGfwEbeRWgbNEkqO".into();
        let server_first = "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";
        assert_eq!(
            scram.client_final(server_first).unwrap(),
            "c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ="
        );
        scram
            .verify("v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=")
            .unwrap();
        assert!(
            scram
                .verify("v=AAAATRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=")
                .is_err()
        );
        assert_eq!(
            scram.client_final(server_first),
            Err("SCRAM exchange out of order".into()),
            "a repeated server-first-message"
        );
        let mut other = Scram::new("pencil", &[1; 18]);
        assert!(other.client_final(server_first).is_err(), "nonce prefix");
    }

    #[test]
    fn scram_rejects_downgraded_iteration_counts() {
        let first = |i: u32| {
            let mut scram = Scram::new("pencil", &[0; 18]);
            let nonce = scram.nonce.clone();
            scram.client_final(&format!("r={nonce}srv,s=c2FsdA==,i={i}"))
        };
        for weak in [0, 1, 4095] {
            assert_eq!(first(weak), Err("unacceptable SCRAM parameters".into()));
        }
        assert_eq!(
            first(MAX_ITERATIONS + 1),
            Err("unacceptable SCRAM parameters".into())
        );
        assert!(first(4096).is_ok());
    }
}
