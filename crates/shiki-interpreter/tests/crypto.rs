use serde_json::json;
use shiki_interpreter::{Policy, check};
use shiki_syntax::{Fallible, load};
use std::io::ErrorKind;

fn run(source: &str, policy: serde_json::Value) -> Fallible<String> {
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into()))?;
    let mut output = vec![];
    let policy: Policy = serde_json::from_value(policy).unwrap();
    check(&program)?.run_with(&mut output, &policy)?;
    Ok(String::from_utf8(output).unwrap())
}

fn verify(body: &str) {
    let src = format!(
        r#"
import std.bytes as b
import std.crypto as c
fn run() -> Result[Bool, String] {{
{body}
  Ok(true)
}}
fn main() {{ assert run() == Ok(true) }}
"#
    );
    assert_eq!(run(&src, json!({})).unwrap(), "");
}

#[test]
fn hmac_and_hkdf_rfc4231_and_rfc5869_case_one() {
    verify(
        r#"
  let key = b.from_hex("0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b")?
  let msg = b.utf8("Hi There")?
  let tag = c.hmac_sha256(key, msg)?
  assert b.hex(tag)? == "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
  assert c.hmac_sha256_verify(key, msg, tag)?
  assert c.hmac_sha256_verify(key, [0], tag) == Ok(false)
  assert c.hmac_sha256_verify(key, msg, [1]).is_err()
  let ikm = b.from_hex("0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b")?
  let salt = b.from_hex("000102030405060708090a0b0c")?
  let info = b.from_hex("f0f1f2f3f4f5f6f7f8f9")?
  let okm = c.hkdf_sha256(ikm, salt, info, 42)?
  assert b.hex(okm)? == "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
  assert c.hkdf_sha256(ikm, [], [], 8160)?.len() == 8160
  assert c.hkdf_sha256(ikm, salt, info, 0).is_err()
  assert c.hkdf_sha256(ikm, salt, info, 8161).is_err()
  assert c.hkdf_sha256([], salt, info, 32).is_err()
"#,
    );
}

#[test]
fn aes256gcm_nist_and_tamper_detection() {
    verify(
        r#"
  let key = b.from_hex("0000000000000000000000000000000000000000000000000000000000000000")?
  let nonce = b.from_hex("000000000000000000000000")?
  let msg = b.from_hex("00000000000000000000000000000000")?
  let ciphertext = c.aes256gcm_seal(key, nonce, [], msg)?
  assert b.hex(ciphertext)? == "cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919"
  assert c.aes256gcm_open(key, nonce, [], ciphertext)? == msg
  assert c.aes256gcm_open(key, nonce, [42], ciphertext) == Err("AES-GCM authentication failed")
  let bad_data = b.from_hex("cfa7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919")?
  let bad_tag = b.from_hex("cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab918")?
  assert c.aes256gcm_open(key, nonce, [], bad_data).is_err()
  assert c.aes256gcm_open(key, nonce, [], bad_tag).is_err()
  assert c.aes256gcm_open(key, nonce, [], []).is_err()
  assert c.aes256gcm_seal(key, [], [], msg).is_err()
  assert c.aes256gcm_seal(nonce, nonce, [], []).is_err()
"#,
    );
}

#[test]
fn ed25519_rfc8032_empty_message() {
    verify(
        r#"
  let seed = b.from_hex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")?
  let pk = c.ed25519_public(seed)?
  assert b.hex(pk)? == "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
  let sig = c.ed25519_sign(seed, [])?
  assert b.hex(sig)? == "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
  assert c.ed25519_verify(pk, [], sig)?
  assert c.ed25519_verify(pk, [1], sig) == Ok(false)
  assert c.ed25519_verify(pk, [], []).is_err()
  assert c.ed25519_public([0]).is_err()
  assert c.ed25519_sign(sig, []).is_err()
"#,
    );
}

#[test]
fn pbkdf2_sha256_600000_fixed_cost() {
    // Cross-checked with Python hashlib.pbkdf2_hmac.
    verify(
        r#"
  let password = b.utf8("example-password")?
  let salt = b.from_hex("000102030405060708090a0b0c0d0e0f")?
  let digest = c.password_hash(password, salt)?
  assert b.hex(digest)? == "f9d86a376cbb2842eb1b3a9408c171a2cb3ffd15f1b909be1ada39f9181d556d"
  assert c.password_verify(password, salt, digest)?
  assert c.password_verify([1], salt, digest) == Ok(false)
  assert c.password_verify(password, salt, []).is_err()
  assert c.password_hash(password, []).is_err()
  assert c.password_hash([], salt).is_err()
  assert c.password_hash((0..<1025).map(fn(i: Int) { 1 }).collect(), salt).is_err()
"#,
    );
}

#[test]
fn bad_inputs_are_bounded_and_never_echoed() {
    verify(
        r#"
  assert c.hmac_sha256([], []).is_err()
  assert c.hmac_sha256([123456789], [1]) == Err("byte outside 0..255")
  assert c.hmac_sha256([1], [-123456789]) == Err("byte outside 0..255")
  let too_long = (0..<65537).map(fn(i: Int) { 0 }).collect()
  assert c.hmac_sha256(too_long, []) == Err("invalid cryptographic input length")
  assert c.hmac_sha256([0], too_long).is_err()
"#,
    );
}

#[test]
fn entropy_requires_effect_and_policy_and_checks_count() {
    let src = r#"
async fn main() effects { Async, Random, Console } {
  println(await Random.bytes(0))
  println(await Random.bytes(-1))
  println(await Random.bytes(65537))
}
"#;
    assert_eq!(
        run(&src.replace(", Random", ""), json!({"random":true}))
            .unwrap_err()
            .code,
        "SHK-E001"
    );
    assert_eq!(
        run(src, json!({})).unwrap(),
        "Err(\"permission denied: Random.bytes\")\n".repeat(3)
    );
    assert_eq!(
        run(src, json!({"random":true})).unwrap(),
        "Ok([])\nErr(\"expected a random byte count of 0..65536\")\nErr(\"expected a random byte count of 0..65536\")\n"
    );
    run(
        r#"
async fn main() effects { Async, Random } {
  let bytes = (await Random.bytes(65536)).unwrap_or([])
  assert bytes.len() == 65536
  for b in bytes { assert b >= 0 && b <= 255 }
}
"#,
        json!({"random":true}),
    )
    .unwrap();
}

#[test]
fn deterministic_simulation_replays_and_rejects_bad_domains() {
    let src = r#"
import std.random as r
fn run() -> Result[Bool, String] {
  assert r.uniform(0, 2)? == [0.8833108082136426, 0.43152799704850997]
  assert r.integers(0, 8, 0, 10)? == [5, 0, 9, 4, 7, 0, 3, 0]
  assert r.integers(0, 2, -5, 5)? == [0, -5]
  assert r.integers(-1, 3, -9223372036854775807, 9223372036854775807)?.len() == 3
  assert r.bernoulli(0, 2, 0.5)? == [false, true]
  assert r.bernoulli(0, 2, 0.0)? == [false, false]
  assert r.bernoulli(0, 2, 1.0)? == [true, true]
  let xs = r.normal(23, 16, 1.0, 2.0)?
  assert xs.len() == 16
  assert xs == r.normal(23, 16, 1.0, 2.0)?
  assert xs != r.normal(24, 16, 1.0, 2.0)?
  assert r.sample_indices(0, 4, 3)? == [3, 1, 0]
  let data = ["a", "b", "c", "d"]
  assert r.sample(0, data, 2)? == ["d", "b"]
  assert r.shuffle(0, data)? == ["d", "b", "a", "c"]
  assert r.sample_indices(1, 0, 0)?.len() == 0
  assert r.sample(0, data, 5).is_err()
  assert r.sample_indices(1, 16777217, 1).is_err()
  assert r.uniform(0, 16777217).is_err()
  assert r.uniform(0, 65537)?.len() == 65537
  assert r.uniform(0, -1).is_err()
  assert r.normal(1, 1, 0.0, 0.0).is_err()
  assert r.normal(1, 0, (-1.0).sqrt(), 1.0).is_err()
  assert r.bernoulli(1, 0, (-1.0).sqrt()).is_err()
  assert r.integers(1, 1, 10, 10).is_err()
  assert r.bernoulli(1, 1, 1.1).is_err()
  Ok(true)
}
fn main() { assert run() == Ok(true) }
"#;
    run(src, json!({})).unwrap();
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    assert!(checked.runtime_features().is_empty());
    assert!(checked.lower().unwrap().contains("standard::random::call"));
}

#[test]
fn standalone_crypto_lowers_with_the_crypto_runtime_feature() {
    // Native and WASM builds run std.crypto since ADR 0182.
    let src = "import std.crypto as c\nfn main() { assert c.hmac_sha256([1], []).is_ok() }";
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let checked = check(&program).unwrap();
    assert_eq!(checked.runtime_features(), ["crypto"]);
    assert!(checked.lower().unwrap().contains("mod crypto"));
}

#[test]
fn guide_example_encrypts_with_fresh_os_entropy_only_when_allowed() {
    let example = include_str!("../../../examples/crypto.shiki");
    assert_eq!(shiki_syntax::format_source(example).unwrap(), example);
    assert_eq!(
        run(example, json!({})).unwrap(),
        "Err(\"permission denied: Random.bytes\")\n"
    );
    assert_eq!(run(example, json!({"random":true})).unwrap(), "Ok(true)\n");
}

#[test]
fn authenticated_ciphertext_always_fits_the_input_limit() {
    verify(
        r#"
  let key = (0..<32).map(fn(i: Int) { i }).collect()
  let nonce = (0..<12).map(fn(i: Int) { i }).collect()
  let msg = (0..<65520).map(fn(i: Int) { 0 }).collect()
  let sealed = c.aes256gcm_seal(key, nonce, [1], msg)?
  assert sealed.len() == 65536
  assert c.aes256gcm_open(key, nonce, [1], sealed)? == msg
  assert c.aes256gcm_seal(key, nonce, [1], sealed).is_err()
"#,
    );
}

#[test]
fn uppercase_user_names_survive_new_contextual_namespaces() {
    let source = r#"
enum Crypto { Message(Int) }
fn main() {
  let Random = [1, 2, 3]
  assert Random.len() == 3
  assert Crypto.Message(7) == Message(7)
}
"#;
    run(source, json!({})).unwrap();
    let program = load(source, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    check(&program).unwrap().lower().unwrap();
}
