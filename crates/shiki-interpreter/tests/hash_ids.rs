//! Hash algorithms and identifiers checked against published vectors:
//! RFC 1321, FIPS 180-4, FIPS 202, RFC 2202, RFC 4231, the BLAKE3
//! `test_vectors.json`, xxHash's `sanity_test_vectors.h`, the SipHash
//! reference `vectors.h`, RFC 9562, the ULID and nanoid reference tests.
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

/// Runs `body` inside `fn run() -> Result[Unit, String]` with `eq` and
/// `seq` helpers; the test fails with the first mismatch.
fn verify(imports: &str, body: &str) {
    let source = format!(
        r#"
import std.bytes
{imports}

fn eq(what: String, got: String, want: String) -> Result[Unit, String] {{
  if got != want {{ return Err(what + ": got " + got + ", want " + want) }}
  Ok(())
}}

// BLAKE3 test input: byte i is i mod 251.
fn seq(n: Int, m: Int) -> Array[Int] {{
  let mut a: Array[Int] = []
  for i in 0..<n {{ a = a.push(i % m) }}
  a
}}

fn text(s: String) -> Array[Int] {{ bytes.utf8(s).unwrap() }}

fn repeat(b: Int, n: Int) -> Array[Int] {{
  let mut a: Array[Int] = []
  for i in 0..<n {{ a = a.push(b) }}
  a
}}

fn run() -> Result[Unit, String] {{
{body}
  Ok(())
}}

fn main() effects {{ Console }} {{ println(run()) }}
"#
    );
    assert_eq!(run(&source, json!({})).unwrap(), "Ok(())\n");
}

#[test]
fn legacy_md5_and_sha1_match_rfc_1321_and_fips_180() {
    verify(
        "import std.hash",
        r#"
  let md5 = [
    ("", "d41d8cd98f00b204e9800998ecf8427e"),
    ("a", "0cc175b9c0f1b6a831c399e269772661"),
    ("abc", "900150983cd24fb0d6963f7d28e17f72"),
    ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
    ("abcdefghijklmnopqrstuvwxyz", "c3fcd3d76192e4007dfb496cca67e13b"),
    ("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789", "d174ab98d277d9f5a5611c2c9f419d9f"),
    ("12345678901234567890123456789012345678901234567890123456789012345678901234567890", "57edf4a22be3c955ac49da2e2107b67a"),
  ]
  for (input, want) in md5 { eq("md5 " + input, hash.md5(text(input))?, want)? }
  eq("sha1 abc", hash.sha1(text("abc"))?, "a9993e364706816aba3e25717850c26c9cd0d89d")?
  eq("sha1 448", hash.sha1(text("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"))?, "84983e441c3bd26ebaae4aa1f95129e5e54670f1")?
  eq("sha1 empty", hash.sha1([])?, "da39a3ee5e6b4b0d3255bfef95601890afd80709")?
  // One million 'a' (FIPS 180 appendix) fed through the streaming API.
  let chunk = repeat(97, 10000)
  let mut s1 = hash.hasher(hash.Sha1)
  let mut m5 = hash.hasher(hash.Md5)
  for i in 0..<100 {
    s1 = s1.update(chunk)?
    m5 = m5.update(chunk)?
  }
  assert s1.len() == 1000000
  eq("sha1 million", s1.finish_hex()?, "34aa973cd4c4daa4f61eeb2bdbad27316534016f")?
  eq("md5 million", m5.finish_hex()?, "7707d6ae4e027c70eea2a935c2296f21")?
"#,
    );
}

#[test]
fn sha2_and_sha3_match_fips_180_and_fips_202() {
    verify(
        "import std.hash",
        r#"
  eq("sha3-256 empty", hash.sha3_256([])?, "a7ffc6f8bf1ed76651c14756a061d662f580ff4de43b49fa82d80a4b80f8434a")?
  eq("sha3-256 abc", hash.sha3_256(text("abc"))?, "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532")?
  eq("sha3-512 empty", hash.sha3_512([])?, "a69f73cca23a9ac5c8b567dc185a756e97c982164fe25859e0d1dcc1475c80a615b2123af1f5f94c11e3e9402c3ac558f500199d95b6d3e301758586281dcd26")?
  eq("sha3-512 abc", hash.sha3_512(text("abc"))?, "b751850b1a57168a5693cd924b6b096e08f621827444f70d884f5d0240d2712e10e116e9192af3c91a7ec57647e3934057340b4cf408d5a56592f8274eec53f0")?
  // FIPS 202 example: 1600 bits of 0xA3, longer than either rate.
  let a3 = repeat(163, 200)
  eq("sha3-256 a3", hash.sha3_256(a3)?, "79f38adec5c20307a98ef76e8324afbfd46cfd81b22e3973c65fa1bd9de31787")?
  eq("sha3-512 a3", hash.sha3_512(a3)?, "e76dfad22084a8b1467fcf2ffa58361bec7628edf5f3fdc0e4805dc48caeeca81b7c13c30adf52a3659584739a2df46be589c51ca1a4a8416df6545a1ce8ba00")?
  // SHA3-256 of one million 'a', streamed in uneven chunks.
  let mut h = hash.hasher(hash.Sha3_256)
  for i in 0..<1000 { h = h.update(repeat(97, 1000))? }
  eq("sha3-256 million", h.finish_hex()?, "5c8875ae474a3634ba4fd55ec85bffd661f32aca75c6d699d0cdcb6c115891c1")?
  // The unified API agrees with the existing SHA-2 builtins.
  for n in [0, 55, 56, 64, 111, 112, 128, 1000] {
    let d = seq(n, 251)
    assert hash.digest(hash.Sha256, d)? == hash.sha256_bytes(d)?
    assert hash.digest(hash.Sha512, d)? == hash.sha512_bytes(d)?
  }
"#,
    );
}

#[test]
fn blake3_matches_the_official_test_vectors() {
    verify(
        "import std.hash",
        r#"
  let key = text("whats the Elvish word for friend")
  let context = "BLAKE3 2019-12-27 16:29:52 test vectors context"
  let cases = [
    (0, "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262", "92b2b75604ed3c761f9d6f62392c8a9227ad0ea3f09573e783f1498a4ed60d26", "2cc39783c223154fea8dfb7c1b1660f2ac2dcbd1c1de8277b0b0dd39b7e50d7d"),
    (1, "2d3adedff11b61f14c886e35afa036736dcd87a74d27b5c1510225d0f592e213", "6d7878dfff2f485635d39013278ae14f1454b8c0a3a2d34bc1ab38228a80c95b", "b3e2e340a117a499c6cf2398a19ee0d29cca2bb7404c73063382693bf66cb06c"),
    (1023, "10108970eeda3eb932baac1428c7a2163b0e924c9a9e25b35bba72b28f70bd11", "c951ecdf03288d0fcc96ee3413563d8a6d3589547f2c2fb36d9786470f1b9d6e", "74a16c1c3d44368a86e1ca6df64be6a2f64cce8f09220787450722d85725dea5"),
    (1024, "42214739f095a406f3fc83deb889744ac00df831c10daa55189b5d121c855af7", "75c46f6f3d9eb4f55ecaaee480db732e6c2105546f1e675003687c31719c7ba4", "7356cd7720d5b66b6d0697eb3177d9f8d73a4a5c5e968896eb6a689684302706"),
    (1025, "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444", "357dc55de0c7e382c900fd6e320acc04146be01db6a8ce7210b7189bd664ea69", "effaa245f065fbf82ac186839a249707c3bddf6d3fdda22d1b95a3c970379bcb"),
    (2048, "e776b6028c7cd22a4d0ba182a8bf62205d2ef576467e838ed6f2529b85fba24a", "879cf1fa2ea0e79126cb1063617a05b6ad9d0b696d0d757cf053439f60a99dd1", "7b2945cb4fef70885cc5d78a87bf6f6207dd901ff239201351ffac04e1088a23"),
    (2049, "5f4d72f40d7a5f82b15ca2b2e44b1de3c2ef86c426c95c1af0b6879522563030", "9f29700902f7c86e514ddc4df1e3049f258b2472b6dd5267f61bf13983b78dd5", "2ea477c5515cc3dd606512ee72bb3e0e758cfae7232826f35fb98ca1bcbdf273"),
    (3073, "7124b49501012f81cc7f11ca069ec9226cecb8a2c850cfe644e327d22d3e1cd3", "68dede9bef00ba89e43f31a6825f4cf433389fedae75c04ee9f0cf16a427c95a", "72613c9ec9ff7e40f8f5c173784c532ad852e827dba2bf85b2ab4b76f7079081"),
    (8193, "bab6c09cb8ce8cf459261398d2e7aef35700bf488116ceb94a36d0f5f1b7bc3b", "954a2a75420c8d6547e3ba5b98d963e6fa6491addc8c023189cc519821b4a1f5", "af1e0346e389b17c23200270a64aa4e1ead98c61695d917de7d5b00491c9b0f1"),
    (102400, "bc3e3d41a1146b069abffad3c0d44860cf664390afce4d9661f7902e7943e085", "1c35d1a5811083fd7119f5d5d1ba027b4d01c0c6c49fb6ff2cf75393ea5db4a7", "4652cff7a3f385a6103b5c260fc1593e13c778dbe608efb092fe7ee69df6e9c6"),
  ]
  for (n, plain, keyed, derived) in cases {
    let d = seq(n, 251)
    let what = "blake3 " + n.to_string()
    eq(what, hash.blake3(d)?, plain)?
    eq(what + " keyed", bytes.hex(hash.blake3_keyed(key, d)?)?, keyed)?
    eq(what + " derive", bytes.hex(hash.blake3_derive_key(context, d)?)?, derived)?
    // Multi-chunk trees built incrementally in 333-byte pieces.
    let mut h = hash.hasher(hash.Blake3)
    let mut i = 0
    while i < n {
      let end = (i + 333).min(n)
      h = h.update(d.slice(i, end).unwrap())?
      i = end
    }
    eq(what + " stream", h.finish_hex()?, plain)?
  }
  eq("blake3 xof 1025", bytes.hex(hash.blake3_xof(seq(1025, 251), 131)?)?, "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444f4c4a22b4b399155358a994e52bf255de60035742ec71bd08ac275a1b51cc6bfe332b0ef84b409108cda080e6269ed4b3e2c3f7d722aa4cdc98d16deb554e5627be8f955c98e1d5f9565a9194cad0c4285f93700062d9595adb992ae68ff12800ab67a")?
  assert hash.blake3_keyed([1, 2], []).is_err()
  assert hash.blake3_xof([], 0).is_err()
  assert hash.blake3_xof([], 65537).is_err()
"#,
    );
}

#[test]
fn xxhash_matches_the_reference_sanity_vectors() {
    let body = r#"
  // XSUM_fillTestBuffer: byte i is the top byte of PRIME32 * PRIME64^i.
  let buffer = bytes.from_hex(BUFFER)?
  let seeds = [0, 2654435761, -7046029288634856819]
  let x64 = [
    (0, 0, "ef46db3751d8e999"), (0, 1, "ac75fda2929b17ef"),
    (1, 0, "e934a84adb052768"), (1, 1, "5014607643a9b4c3"),
    (6, 0, "c72565b7154268a8"), (12, 1, "8252819f4e506951"),
    (24, 0, "f75a6dea42dc5bf4"), (48, 1, "6ffe2f43a24c2302"),
    (80, 0, "99bd5d25eb211099"), (222, 1, "20cb8ab7ae10c14a"),
    (403, 0, "d99858fee82283df"), (1200, 1, "155b5de4ee0a0d69"),
  ]
  for (n, s, want) in x64 {
    let d = buffer.slice(0, n).unwrap()
    let what = "xxh64 " + n.to_string()
    eq(what, bytes.hex(Digest.hash("xxh64", seeds[s], d)?)?, want)?
    let streamed = hash.hasher_seeded(hash.Xxh64, seeds[s])?.update(d.slice(0, n / 3).unwrap())?.update(d.slice(n / 3, n).unwrap())?
    eq(what + " stream", streamed.finish_hex()?, want)?
  }
  let x128 = [
    (0, 0, "99aa06d3014798d86001c324468d497f"), (0, 2, "00feaa732a3ce25ea986dfc5d7605bfe"),
    (1, 1, "89b99554ba22467cb53d5557e7f76f8d"), (6, 2, "014bd95a51ca5ddbc5b54d56038e4e40"),
    (12, 0, "6e3efd8fc7802b18061a192713f69ad9"), (24, 1, "3162026714a6a243d7304c54ebad40a9"),
    (48, 2, "bc689f4c0152fb443a94d91333ed395a"), (80, 0, "fdf2cefde9eaac8a454ae6bf7a8a532d"),
    (195, 1, "c45384c3283266176447716ebbd2da99"), (222, 2, "4740af1ae0618b49c5871b3be4506a30"),
    (403, 0, "1b6de21e332dd73dcdeb804d65c6dea4"), (512, 1, "06eeb0d56508040f545f610e9f5a78ec"),
    (1024, 2, "17600efe2b493a18ef368a8a2ebabaef"), (1025, 0, "fd3ee4fe7f2954c6d870c0fa13211c6a"),
    (1200, 2, "44f13bee051afb52c782c87f8c12981e"),
  ]
  for (n, s, want) in x128 {
    let d = buffer.slice(0, n).unwrap()
    let what = "xxh3-128 " + n.to_string()
    eq(what, hash.xxh3_128(d, seeds[s])?, want)?
    let mut h = hash.hasher_seeded(hash.Xxh3_128, seeds[s])?
    for piece in d.chunks(97) { h = h.update(piece)? }
    eq(what + " stream", h.finish_hex()?, want)?
  }
  // XXH64 as the bits of an Int: 0xEF46DB3751D8E999.
  assert hash.xxh64([], 0)? == -1205034819632174695
  assert hash.hasher_seeded(hash.Sha256, 1).is_err()
"#
    .replace("BUFFER", &format!("{:?}", BUFFER_HEX));
    verify("import std.hash", &body);
}

const BUFFER_HEX: &str = concat!(
    "0052929bb732a3242d00af950eecb893e3dfef93aad6cd2a538b5c3f545a6fd559c0fffc8f85b9331dab74f7b6059327b070",
    "84b3677c9f76480072ed7b9817e8dd485e0c0ccbd0653fadb28f11b06ce88db0f186086159566c8e4e781363bdab9d327309",
    "ea712fd97a9d55f0ca8ad0e95e1a36b36b0fca51ef8ba2c462ed0096f33449eb0fd13b92a1a963dbaaed3dcff10942cdf9b3",
    "21a2ebf2c8f4e42f48d14b10f4c2efecf84ab53874c3a4a6620ebffd633741e386981aeb4cba56036687ed004559c18544b6",
    "c368f941a9eaf987e09f12d0d51454485d444051e338069a4c3c0def6489f8a361eee3c51c9368c8e597d70998ff97a84cea",
    "a479abcd2cc89f1bf2f1cee282503882ad8e9bb8b488818eb636d9a96548743cc9dbfcbbd82a229eb424e2b267abaa13e22a",
    "4dfc711c076291bdf8e2975d0c84fd6745671b099a4b20a2773095da28b1863f9ef2e1db10df90f86d912f0678b3485bdff6",
    "dbd87ca7aea589404c027320f09fdd637995b103c47e6f2fe022f6d488e9666e9d3519bd411b4f1acfd578b00049f01f8f8d",
    "f614bcb5946dc45376a7a75391cf8db6166c397e362f06f2231e8e0fc886f476618ef66436fc8c27a1fa12cbfece583f8167",
    "886c7dc081e7f8c08e540ec9d9519d219035690a0baca171444b9f45fe9d981f1e1b776c5df1fb7e2c64fe6b571968cddde4",
    "d009361a609962d707e64d0986f78e9b2f42d983cba5caad2262757f5b40ef1aafec48756b22b5c405004d2a097d8b8d6ebb",
    "5cd4a6b2a10d24acaf16f37f6ebafd0d0791d263f1bb83de41481b7431e2f33f19a750f24e5bae206093d50c7ea5527798ec",
    "d52c0d52e75cae0484effbaecdb45cbac8ce982bd0a3a2e6256eb9cc066ab27f56578b4caa09214f4ac3904ba9d00736cf54",
    "119e27e39f503f58c294d47188a7814ed78f1e5d21ddc2016d5a1fd194b659885e377d176e8e1655107ccf70eae75029a542",
    "e03028a01e3dd559b168737022d33d2a634613aedb1e350598a1dd56f0e3dc62b1cc259122db36fc998c813776d677f3acf4",
    "4c16a684ffda1082fc1f4f73e87cf5a96829b37fa47b1f2ca010aba85d82adf74eb7130c4d4ef53fa3938892ef424cfc95bf",
    "d276c2928f86903b7b845f7b57c9b95af823b3263d411ede092bbddc53138b199ba2f7f58c317390c5a1d3b943706c768efe",
    "8fd306f59d84d075dafdc074f24bb42a776fd4be4a472606f04d2c901cde7e083828801606663bfc74e59c926f26ad0e2505",
    "451f421ffeba7ef6133be520acebb0b22a31301a6cc0a6a2a5f241299e4819e225c4713a79ddbe1fcf634355761336bf3a3a",
    "70026000a7114e675d36640ff0df89c016c657d4701296c94f9bbaacc7572385e1a056f9511a2b18cfd6a773ee01defd63ea",
    "25c7ea5473c72a71b3f6a52b7a9819254d77951405cf9d42f6544e4c77ec3648cc47ac94810d108850f7a2d8c1ca827bd7c4",
    "2d092627fbe6065ee7c61ad70aa64029c0e4211a91b19f4d007edaaae26da8f51308daec116b3396c89a7750e3426221cb80",
    "39e5f2f22820431816cf20c5c1650b93711c520b41981eba8507ce90fbdc9b9603c8cfbf4c0d8faa40a096cd43a7b3a48ab2",
    "9a0a5e812d87b6990b0500e2732bbe8992d1dfe590a30f47d6966ae6558db19630ff3825f357f7bdcae02ec36a4df3ea5f14",
);

#[test]
fn siphash24_matches_the_reference_vectors() {
    // vectors_sip64[i]: key 00..0f, message 00..(i-1), output little-endian.
    verify(
        "import std.hash",
        r#"
  let key = seq(16, 256)
  let cases = [(0, "310e0edd47db6f72"), (1, "fd67dc93c539f874"), (7, "37d1018bf50002ab"), (8, "6224939a79f5f593"), (15, "e545be4961ca29a1"), (16, "db9bc2577fcc2a3f"), (63, "724506eb4c328a95")]
  for (n, want) in cases {
    let v = hash.siphash24(key, seq(n, 256))?
    let mut le: Array[Int] = []
    for i in 0..<8 { le = le.push((v >> (8 * i)) & 255) }
    eq("siphash " + n.to_string(), bytes.hex(le)?, want)?
  }
  assert hash.siphash24(seq(15, 256), []).is_err()
"#,
    );
}

#[test]
fn hmac_matches_rfc_4231_and_rfc_2202() {
    verify(
        "import std.hash\nimport std.crypto",
        r#"
  let cases = [
    (repeat(11, 20), text("Hi There"), "87aa7cdea5ef619d4ff0b4241a1d6cb02379f4e2ce4ec2787ad0b30545e17cdedaa833b7d6b8a702038b274eaea3f4e4be9d914eeb61f1702e696c203a126854"),
    (text("Jefe"), text("what do ya want for nothing?"), "164b7a7bfcf819e2e395fbe73b56e0a387bd64222e831fd610270cd7ea2505549758bf75c05a994a6d034f65f8f0e6fdcaeab1a34d4a6b4b636e070a38bce737"),
    (repeat(170, 20), repeat(221, 50), "fa73b0089d56a284efb0f0756c890be9b1b5dbdd8ee81a3655f83e33b2279d39bf3e848279a722c806b485a47e67c807b946a337bee8942674278859e13292fb"),
    (seq(26, 256).slice(1, 26).unwrap(), repeat(205, 50), "b0ba465637458c6990e5a8c5f61d4af7e576d97ff94b872de76f8050361ee3dba91ca5c11aa25eb4d679275cc5788063a5f19741120c4f2de2adebeb10a298dd"),
    (repeat(170, 131), text("Test Using Larger Than Block-Size Key - Hash Key First"), "80b24263c7c1a3ebb71493c1dd7be8b49b46d1f41b4aeec1121b013783f8f3526b56d037e05f2598bd0fd2215d6a1e5295e64f73f63f0aec8b915a985d786598"),
    (repeat(170, 131), text("This is a test using a larger than block-size key and a larger than block-size data. The key needs to be hashed before being used by the HMAC algorithm."), "e37b6a775dc87dbaa4dfa9f96e5e3ffddebd71f8867289865df5a32d20cdc944b6022cac3c4982b10d5eeb55c3e4de15134676fb6de0446065c97440fa8c6a58"),
  ]
  for (key, message, want) in cases {
    eq("hmac-sha512", bytes.hex(hash.hmac_sha512(key, message)?)?, want)?
    eq("crypto.hmac_sha512", bytes.hex(crypto.hmac_sha512(key, message)?)?, want)?
    let tag = bytes.from_hex(want)?
    assert hash.hmac_verify(hash.Sha512, key, message, tag)?
    assert crypto.hmac_sha512_verify(key, message, tag)?
  }
  let flipped = bytes.from_hex("97aa7cdea5ef619d4ff0b4241a1d6cb02379f4e2ce4ec2787ad0b30545e17cdedaa833b7d6b8a702038b274eaea3f4e4be9d914eeb61f1702e696c203a126854")?
  assert !hash.hmac_verify(hash.Sha512, repeat(11, 20), text("Hi There"), flipped)?
  assert !crypto.hmac_sha512_verify(repeat(11, 20), text("Hi There"), flipped)?
  assert hash.hmac_verify(hash.Sha512, repeat(11, 20), text("Hi There"), [1, 2]).is_err()
  // RFC 2202 test case 1 and RFC 4231 test case 1 for the other hashes.
  eq("hmac-md5", bytes.hex(hash.hmac(hash.Md5, repeat(11, 16), text("Hi There"))?)?, "9294727a3638bb1c13f48ef8158bfc9d")?
  eq("hmac-sha1", bytes.hex(hash.hmac(hash.Sha1, repeat(11, 20), text("Hi There"))?)?, "b617318655057264e28bc0b6fb378c8ef146be00")?
  eq("hmac-sha256", bytes.hex(hash.hmac(hash.Sha256, repeat(11, 20), text("Hi There"))?)?, "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7")?
  assert hash.hmac(hash.Sha256, text("Jefe"), text("what do ya want for nothing?"))? == crypto.hmac_sha256(text("Jefe"), text("what do ya want for nothing?"))?
  assert hash.hmac(hash.Blake3, [1], []).is_err()
  assert hash.hmac(hash.Sha256, [], []).is_err()
"#,
    );
}

#[test]
fn unified_api_and_streaming_state_are_checked() {
    verify(
        "import std.hash",
        r#"
  let all = [hash.Md5, hash.Sha1, hash.Sha256, hash.Sha512, hash.Sha3_256, hash.Sha3_512, hash.Blake3, hash.Xxh64, hash.Xxh3_128]
  let d = seq(3000, 251)
  for alg in all {
    assert hash.algorithm(hash.name(alg))? == alg
    let one = hash.digest(alg, d)?
    assert one.len() == hash.output_len(alg)
    let prefix = hash.hasher(alg).update(d.slice(0, 1000).unwrap())?
    // The receiver is unchanged, so one prefix serves two continuations.
    let a = prefix.update(d.slice(1000, 3000).unwrap())?
    let b = prefix.update(d.slice(1000, 2000).unwrap())?.update(d.slice(2000, 3000).unwrap())?
    assert a.finish()? == one && b.finish()? == one
    assert prefix.len() == 1000 && a.algorithm() == alg
    assert hash.digest_hex(alg, d)? == bytes.hex(one)?
  }
  assert hash.algorithm("sha-1").is_err()
  assert hash.digest_text(hash.Sha3_256, "abc")? == hash.sha3_256(text("abc"))?
  // A damaged state is rejected instead of being trusted.
  let state = Digest.init("sha256", 0)?
  assert Digest.update(state.slice(0, 5).unwrap(), [1]).is_err()
  assert Digest.finish(state.concat([0])).is_err()
  assert Digest.finish([0, 1, 3, 0, 0, 0, 0, 0, 0, 0, 0]).is_err()
  assert Digest.finish([]).is_err()
  assert Digest.hash("sha256", 7, []).is_err()
  assert Digest.hash("whirlpool", 0, []).is_err()
  assert hash.digest(hash.Sha256, [256]).is_err()
"#,
    );
}

#[test]
fn uuid_versions_match_rfc_9562() {
    verify(
        "import std.uuid",
        r#"
  let dns = uuid.namespace_dns()
  // RFC 9562 appendix A.2 and A.4.
  let v3 = uuid.v3_text(dns, "www.example.com")?
  let v5 = uuid.v5_text(dns, "www.example.com")?
  eq("v3", uuid.format(v3), "5df41881-3aed-3515-88a7-2f4a814cf09e")?
  eq("v5", uuid.format(v5), "2ed6657d-e927-568b-95e1-2665a8aea6a2")?
  assert v3.version() == 3 && v5.version() == 5
  eq("v3 python.org", uuid.v3_text(dns, "python.org")?.to_string(), "6fa459ea-ee8a-3ca4-894e-db77e160355e")?
  eq("v5 python.org", uuid.v5_text(dns, "python.org")?.to_string(), "886313e1-3b8a-5372-9b90-0c9aee199e5d")?
  eq("v5 url", uuid.v5_text(uuid.namespace_url(), "https://example.com/")?.to_string(), "dd2c1780-811a-5296-81c5-178a0ef488bc")?
  eq("v3 oid", uuid.v3_text(uuid.namespace_oid(), "1.3.6.1")?.to_string(), "dd1a1cef-13d5-368a-ad82-eca71acd4cd1")?
  eq("v5 x500", uuid.v5_text(uuid.namespace_x500(), "cn=x")?.to_string(), "a951fb6d-5aab-5a72-8e2e-9aa8df8d1f8f")?
  // Version 4: only the version nibble and the variant bits are fixed.
  let ones = uuid.v4_from([255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255])?
  let zeros = uuid.v4_from([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])?
  eq("v4 ones", ones.to_string(), "ffffffff-ffff-4fff-bfff-ffffffffffff")?
  eq("v4 zeros", zeros.to_string(), "00000000-0000-4000-8000-000000000000")?
  assert ones.version() == 4
  assert uuid.v4_from([1, 2, 3]).is_err()
  eq("nil", uuid.nil().to_string(), "00000000-0000-0000-0000-000000000000")?
  eq("max", uuid.max().to_string(), "ffffffff-ffff-ffff-ffff-ffffffffffff")?
  assert uuid.nil().version() == 0 && uuid.max().version() == 15
  assert uuid.parse("6BA7B810-9DAD-11D1-80B4-00C04FD430C8")? == dns
  assert dns.version() == 1
  assert uuid.v7(1645557742000, [12, 195, 24, 196, 220, 12, 12, 7, 57, 143])?.version() == 7
"#,
    );
}

#[test]
fn ulid_matches_the_reference_and_stays_monotonic() {
    verify(
        "import std.ulid",
        r#"
  let zero = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
  let t = ulid.from_parts(1469918176385, zero)?
  eq("encodeTime", ulid.format(t), "01ARYZ6S410000000000000000")?
  assert t.timestamp_millis() == 1469918176385
  // The reference monotonicFactory test with a PRNG fixed at 0.96 ("Y").
  let y = [247, 189, 239, 123, 222, 247, 189, 239, 123, 222]
  let (a, g1) = ulid.monotonic().next(1469918176385, y)?
  let (b, g2) = g1.next(1469918176385, zero)?
  let (c, g3) = g2.next(100000000, zero)?
  let (d, g4) = g3.next(10000, zero)?
  let (e, g5) = g4.next(1469918176386, y)?
  eq("first", a.to_string(), "01ARYZ6S41YYYYYYYYYYYYYYYY")?
  eq("same ms", b.to_string(), "01ARYZ6S41YYYYYYYYYYYYYYYZ")?
  eq("clock back", c.to_string(), "01ARYZ6S41YYYYYYYYYYYYYYZ0")?
  eq("clock back again", d.to_string(), "01ARYZ6S41YYYYYYYYYYYYYYZ1")?
  eq("next ms", e.to_string(), "01ARYZ6S42YYYYYYYYYYYYYYYY")?
  assert a.to_string() < b.to_string() && b.to_string() < c.to_string() && d.to_string() < e.to_string()
  assert g5.last() == Some(e) && ulid.random_bytes(a) == y
  // 2^80 - 1 random bits: the next ULID in the same millisecond overflows.
  let full = [255, 255, 255, 255, 255, 255, 255, 255, 255, 255]
  let (top, g6) = ulid.monotonic().next(5, full)?
  eq("top", top.to_string(), "0000000005ZZZZZZZZZZZZZZZZ")?
  assert g6.next(5, zero).is_err()
  assert g6.next(4, zero).is_err()
  assert g6.next(6, zero)?.0.to_string() == "000000000600000000000000000".substring(0, 26).unwrap()
  // Parsing: case-insensitive, strict alphabet, 128-bit bound.
  assert ulid.parse("01aryz6s41yyyyyyyyyyyyyyyy")? == a
  assert ulid.parse("7ZZZZZZZZZZZZZZZZZZZZZZZZZ")?.timestamp_millis() == 281474976710655
  for bad in ["80000000000000000000000000", "01ARYZ6S41YYYYYYYYYYYYYYYI", "01ARYZ6S41YYYYYYYYYYYYYYYL", "01ARYZ6S41YYYYYYYYYYYYYYYO", "01ARYZ6S41YYYYYYYYYYYYYYYU", "01ARYZ6S41YYYYYYYYYYYYYYY", "01ARYZ6S41YYYYYYYYYYYYYYYYY", "01ARYZ6S41YYYYYYYYYYYYYYY式"] {
    assert ulid.parse(bad).is_err()
  }
  assert ulid.from_bytes(ulid.bytes(a)?)? == a
  assert ulid.from_parts(-1, zero).is_err()
  assert ulid.from_parts(281474976710656, zero).is_err()
  assert ulid.from_parts(0, [1]).is_err()
"#,
    );
}

#[test]
fn nanoid_matches_the_reference_and_rejects_bias() {
    verify(
        "import std.nanoid",
        r#"
  // nanoid's customRandom test: the fake source repeats this sequence.
  let sequence = [2, 255, 3, 7, 7, 7, 7, 7, 0, 1]
  assert nanoid.step("abcde", 4)? == 9
  let round4 = sequence.slice(0, 9).unwrap()
  assert nanoid.from_random("abcde", 4, round4)? == None
  assert nanoid.from_random("abcde", 4, round4.concat(round4))? == Some("adca")
  assert nanoid.step("abcde", 18)? == 41
  let round18 = sequence.concat(sequence).concat(sequence).concat(sequence).concat([2])
  assert nanoid.from_random("abcde", 18, round18.concat(round18))? == Some("cbadcbadcbadcbadcc")
  // Bytes masked past the alphabet are skipped, never folded back in.
  // "abc": mask 3, two bytes per round, read last byte first.
  assert nanoid.step("abc", 1)? == 2
  assert nanoid.from_random("abc", 1, [3, 3])? == None
  assert nanoid.from_random("abc", 1, [7, 255])? == None
  assert nanoid.from_random("abc", 1, [6, 7])? == Some("c")
  assert nanoid.from_random("abc", 1, [6])? == None
  // Every byte is accepted when the alphabet has 2^k characters.
  let url = nanoid.url_alphabet()
  assert url.len() == 64 && nanoid.step(url, 21)? == 34
  assert nanoid.from_random(url, 21, seq(34, 256))?.unwrap_or("").len() == 21
  for (alphabet, size) in [("a", 5), ("aa", 5), ("ab", 0), ("ab", 1025)] {
    assert nanoid.from_random(alphabet, size, [0]).is_err()
  }
  let mut big = ""
  for i in 0..<257 { big = big + Char.from_int(256 + i).unwrap().to_string() }
  assert nanoid.step(big, 1).is_err()
  assert nanoid.step(big.substring(0, 256).unwrap(), 1)? == 2
"#,
    );
}

#[test]
fn effectful_ids_use_the_random_and_clock_effects() {
    let src = r#"
import std.uuid
import std.ulid
import std.nanoid

fn now() -> Result[Int, String] { Ok(1469918176385) }
fn nano() -> Result[Int, String] { Ok(0) }
fn sleep(ms: Int) -> Result[Unit, String] { Ok(()) }
fn uuid4() -> Result[String, String] { Err("unused") }
fn zeros(n: Int) -> Result[Array[Int], String] {
  let mut a: Array[Int] = []
  for i in 0..<n { a = a.push(0) }
  Ok(a)
}

async fn ids() -> Result[String, String] effects { Async, Clock, Random } {
  let id = (await ulid.new())?
  let (a, g) = (await ulid.next_monotonic(ulid.monotonic()))?
  let (b, _) = (await ulid.next_monotonic(g))?
  let n = (await nanoid.new())?
  Ok(id.to_string() + " " + a.to_string() + " " + b.to_string() + " " + n)
}

async fn main() effects { Async, Clock, Random, Console } {
  println(await Clock.handle(Random.handle(ids(), uuid4, zeros), now, nano, sleep))
  let real = (await nanoid.generate("01", 64))
  println(real.map(fn(s: String) { s.len() }))
  println((await ulid.new()).is_ok())
}
"#;
    assert_eq!(
        run(src, json!({"random": true})).unwrap(),
        "Ok(\"01ARYZ6S410000000000000000 01ARYZ6S410000000000000000 01ARYZ6S410000000000000001 uuuuuuuuuuuuuuuuuuuuu\")\nOk(64)\ntrue\n"
    );
    assert_eq!(
        run(src, json!({})).unwrap(),
        "Ok(\"01ARYZ6S410000000000000000 01ARYZ6S410000000000000000 01ARYZ6S410000000000000001 uuuuuuuuuuuuuuuuuuuuu\")\nErr(\"permission denied: Random.bytes\")\nfalse\n"
    );
}

#[test]
fn crafted_blake3_state_cannot_overflow_total_bytes() {
    // counter = (1<<54)-1, compressed = 15, block_len = 64 -> counter*1024 + 1024 = 2^64.
    verify(
        "",
        r#"
  let mut state: Array[Int] = [0x53, 1, 7]
  // total = 0 (8 bytes LE)
  for _ in 0..<8 { state = state.push(0) }
  // cv (32 bytes)
  for _ in 0..<32 { state = state.push(0) }
  // counter = (1<<54) - 1 = 0x003fffffffffffff (LE)
  for _ in 0..<6 { state = state.push(255) }
  state = state.push(63)
  state = state.push(0)
  // compressed = 15, block_len = 64, 64 zero bytes, depth = 54, 54*32 zero bytes
  state = state.push(15)
  state = state.push(64)
  for _ in 0..<64 { state = state.push(0) }
  state = state.push(54)
  for _ in 0..<(54 * 32) { state = state.push(0) }
  assert Digest.finish(state) == Err("invalid hasher state")
"#,
    );
}
