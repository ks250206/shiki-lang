// std.crypto on node:crypto (ADR 0187). The algorithms are Node's OpenSSL
// implementations; the input checks, limits and messages follow the
// interpreter's crypto.rs. Node generates a fresh nonce for ES256 signing.
// The calls are synchronous like the interpreter's, so hosts
// without node:crypto (browsers) stop with SHK-B001 at the first call.
const cryptoLimit = 65536;
const cryptoTagLength = 16;
const cryptoRounds = 600000;
let cryptoNode;
class CryptoFailure extends Error {}

function cryptoHost(span) {
  cryptoNode ??= globalThis.process?.getBuiltinModule?.("node:crypto") ?? null;
  if (!cryptoNode) fail(span, "SHK-B001", "std.crypto requires node:crypto");
  return cryptoNode;
}

// A byte array whose length is in min..=max, checked like crypto.rs: the
// length first, then each byte.
function cryptoInput(value, min, max) {
  if (value.length < min || value.length > max) throw new CryptoFailure("invalid cryptographic input length");
  const out = new Uint8Array(value.length);
  let i = 0;
  for (const x of value) {
    if (x < 0n || x > 255n) throw new CryptoFailure("byte outside 0..255");
    out[i++] = Number(x);
  }
  return out;
}

function cryptoFixed(value, length) {
  return cryptoInput(value, length, length);
}

// Compare without an early exit, as the interpreter's verifiers do.
function cryptoSame(node, a, b) {
  return a.length === b.length && node.timingSafeEqual(a, b);
}

function cryptoHmac(node, hash, key, message) {
  return new Uint8Array(node.createHmac(hash, key).update(message).digest());
}

// RFC 5869 from HMAC-SHA-256. Node's hkdfSync rejects an info longer than
// 1024 bytes, which the interpreter accepts up to 64 KiB.
function cryptoHkdf(node, ikm, salt, info, length) {
  const prk = cryptoHmac(node, "sha256", salt.length ? salt : new Uint8Array(32), ikm);
  const out = new Uint8Array(length);
  let block = new Uint8Array(0);
  for (let offset = 0, i = 1; offset < length; i++) {
    const mac = node.createHmac("sha256", prk);
    mac.update(block);
    mac.update(info);
    mac.update(Uint8Array.of(i));
    block = new Uint8Array(mac.digest());
    out.set(block.subarray(0, Math.min(32, length - offset)), offset);
    offset += 32;
  }
  prk.fill(0);
  block.fill(0);
  return out;
}

function cryptoAesGcm(node, seal, args) {
  const key = cryptoFixed(args[0], 32);
  const nonce = cryptoFixed(args[1], 12);
  const aad = cryptoInput(args[2], 0, cryptoLimit);
  try {
    if (seal) {
      const data = cryptoInput(args[3], 0, cryptoLimit - cryptoTagLength);
      const cipher = node.createCipheriv("aes-256-gcm", key, nonce, { authTagLength: cryptoTagLength });
      cipher.setAAD(aad);
      const out = Buffer.concat([cipher.update(data), cipher.final(), cipher.getAuthTag()]);
      return out;
    }
    const data = cryptoInput(args[3], cryptoTagLength, cryptoLimit);
    const decipher = node.createDecipheriv("aes-256-gcm", key, nonce, { authTagLength: cryptoTagLength });
    decipher.setAAD(aad);
    decipher.setAuthTag(data.subarray(data.length - cryptoTagLength));
    try {
      return Buffer.concat([decipher.update(data.subarray(0, data.length - cryptoTagLength)), decipher.final()]);
    } catch {
      throw new CryptoFailure("AES-GCM authentication failed");
    }
  } finally {
    key.fill(0);
  }
}

// The PKCS #8 wrapper of a raw Ed25519 seed (RFC 8410).
const ed25519Private = Uint8Array.of(0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20);

function ed25519Key(node, prefix, raw, make) {
  const der = new Uint8Array(prefix.length + raw.length);
  der.set(prefix);
  der.set(raw, prefix.length);
  try {
    return make({ key: Buffer.from(der.buffer), format: "der", type: prefix === ed25519Private ? "pkcs8" : "spki" });
  } finally {
    der.fill(0);
  }
}

// Whether an Ed25519 public key is a canonical point encoding. The
// interpreter rejects a y coordinate of p = 2^255 - 19 or more and an x of 0
// with the sign bit set (RFC 8032, section 5.1.3), as crypto_portable.rs
// does for the AOT targets.
function ed25519Canonical(bytes) {
  const negative = (bytes[31] & 0x80) !== 0;
  const top = bytes[31] & 0x7f;
  const middle = bytes.subarray(1, 31);
  const full = top === 0x7f && middle.every(b => b === 0xff);
  if (full && bytes[0] >= 0xed) return false;
  const one = bytes[0] === 1 && top === 0 && middle.every(b => b === 0);
  const minusOne = full && bytes[0] === 0xec;
  return !(negative && (one || minusOne));
}

// Ed25519 verification as aws-lc and ed25519-dalek do it (RFC 8032 without
// the cofactor): s below the group order, a public key that decodes to a
// curve point, and the encoding of [s]B - [k]A equal to R byte for byte.
// OpenSSL's checks for small-order points vary between Node.js releases, so
// the verification does not go through node:crypto.
const edP = (1n << 255n) - 19n;
const edL = (1n << 252n) + 27742317777372353535851937790883648493n;
const edMod = a => ((a % edP) + edP) % edP;
function edPow(b, e) {
  let r = 1n;
  b = edMod(b);
  for (; e > 0n; e >>= 1n, b = b * b % edP) if (e & 1n) r = r * b % edP;
  return r;
}
const edInv = a => edPow(a, edP - 2n);
const edD = edMod(-121665n * edInv(121666n));
const edI = edPow(2n, (edP - 1n) / 4n);
function edRecoverX(y, sign) {
  if (y >= edP) return null;
  const x2 = edMod((y * y - 1n) * edInv(edD * y * y + 1n));
  if (x2 === 0n) return sign ? null : 0n;
  let x = edPow(x2, (edP + 3n) / 8n);
  if (edMod(x * x - x2) !== 0n) x = x * edI % edP;
  if (edMod(x * x - x2) !== 0n) return null;
  if (Number(x & 1n) !== sign) x = edP - x;
  return x;
}
function edAdd([x1, y1, z1, t1], [x2, y2, z2, t2]) {
  const a = edMod((y1 - x1) * (y2 - x2));
  const b = edMod((y1 + x1) * (y2 + x2));
  const c = edMod(2n * t1 * t2 % edP * edD);
  const d = edMod(2n * z1 * z2);
  const e = b - a, f = d - c, g = d + c, h = b + a;
  return [edMod(e * f), edMod(g * h), edMod(f * g), edMod(e * h)];
}
function edMul(k, point) {
  let r = [0n, 1n, 1n, 0n];
  for (let q = point; k > 0n; k >>= 1n, q = edAdd(q, q)) if (k & 1n) r = edAdd(r, q);
  return r;
}
function edLittle(bytes) {
  let n = 0n;
  for (let i = bytes.length - 1; i >= 0; i--) n = (n << 8n) | BigInt(bytes[i]);
  return n;
}
function edCompress([x, y, z]) {
  const zi = edInv(z);
  let n = edMod(y * zi) | ((edMod(x * zi) & 1n) << 255n);
  const out = new Uint8Array(32);
  for (let i = 0; i < 32; i++, n >>= 8n) out[i] = Number(n & 0xffn);
  return out;
}
const edBase = (() => {
  const y = 4n * edInv(5n) % edP;
  const x = edRecoverX(y, 0);
  return [x, y, 1n, x * y % edP];
})();
function ed25519Verify(node, publicKey, message, signature) {
  const s = edLittle(signature.subarray(32));
  if (s >= edL) return false;
  const encoded = edLittle(publicKey);
  const y = encoded & ((1n << 255n) - 1n);
  const x = edRecoverX(y, Number(encoded >> 255n));
  if (x === null) return false;
  const negated = [edMod(-x), y, 1n, edMod(-x * y)];
  const digest = node.createHash("sha512").update(signature.subarray(0, 32)).update(publicKey).update(message).digest();
  const k = edLittle(digest) % edL;
  const r = edCompress(edAdd(edMul(s, edBase), edMul(k, negated)));
  return r.every((b, i) => b === signature[i]);
}

// JOSE uses unsigned big-endian RSA components and fixed-width P-256
// coordinates and signatures. Keep key import failures distinct from a
// well-formed signature that does not verify.
function cryptoJose(node, name, args) {
  const input = args.map(a => cryptoInput(a, 0, cryptoLimit));
  const invalid = () => { throw new CryptoFailure("invalid JOSE key or signature"); };
  const encoded = bytes => Buffer.from(bytes).toString("base64url");
  const signing = name.endsWith("_sign");
  try {
    if (name === "Crypto.rs256_sign") {
      const [der, msg] = input;
      if (der.length > 4096) invalid();
      const key = node.createPrivateKey({key: der, format: "der", type: "pkcs8"});
      if (key.asymmetricKeyType !== "rsa") invalid();
      const bits = key.asymmetricKeyDetails.modulusLength;
      if (bits < 2048 || bits > 4096) invalid();
      return node.sign("sha256", msg, key);
    }
    if (name === "Crypto.rs256_verify") {
      const [n, e, msg, sig] = input;
      if (n.length < 256 || n.length > 512 || !n[0] || !(n.at(-1) & 1) ||
          !e[0] || e.length > 8 || sig.length !== n.length || Buffer.compare(sig, n) >= 0) invalid();
      const exponent = e.reduce((v, b) => v * 256n + BigInt(b), 0n);
      if (exponent < 3n || !(exponent & 1n) || exponent >= 1n << 33n) invalid();
      const key = node.createPublicKey({format: "jwk", key: {kty: "RSA", n: encoded(n), e: encoded(e)}});
      if (key.asymmetricKeyDetails.modulusLength < 2048) invalid();
      return node.verify("sha256", msg, key, sig);
    }
    const [raw, msg, sig] = input;
    let point = raw;
    if (signing) {
      if (raw.length !== 32) invalid();
      const ec = node.createECDH("prime256v1");
      ec.setPrivateKey(raw);
      point = ec.getPublicKey();
    }
    if (point.length !== 65 || point[0] !== 4) invalid();
    const jwk = {kty: "EC", crv: "P-256", x: encoded(point.subarray(1, 33)), y: encoded(point.subarray(33))};
    const dsaEncoding = "ieee-p1363";
    if (signing) {
      const key = node.createPrivateKey({format: "jwk", key: {...jwk, d: encoded(raw)}});
      return node.sign("sha256", msg, {key, dsaEncoding});
    }
    if (sig.length !== 64) invalid();
    const order = Buffer.from("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551", "hex");
    for (const part of [sig.subarray(0, 32), sig.subarray(32)])
      if (!part.some(Boolean) || Buffer.compare(part, order) >= 0) invalid();
    const key = node.createPublicKey({format: "jwk", key: jwk});
    return node.verify("sha256", msg, {key, dsaEncoding}, sig);
  } catch {
    invalid();
  } finally {
    if (signing) input[0].fill(0);
  }
}

function cryptoCompute(node, name, args) {
  switch (name) {
    case "Crypto.rs256_sign": case "Crypto.rs256_verify":
    case "Crypto.es256_sign": case "Crypto.es256_verify":
      return cryptoJose(node, name, args);
    case "Crypto.hmac_sha256":
    case "Crypto.hmac_sha256_verify":
    case "Crypto.hmac_sha512":
    case "Crypto.hmac_sha512_verify": {
      const wide = name.startsWith("Crypto.hmac_sha512");
      const key = cryptoInput(args[0], 1, cryptoLimit);
      const message = cryptoInput(args[1], 0, cryptoLimit);
      const hash = wide ? "sha512" : "sha256";
      if (!name.endsWith("_verify")) return cryptoHmac(node, hash, key, message);
      const tag = cryptoFixed(args[2], wide ? 64 : 32);
      return cryptoSame(node, cryptoHmac(node, hash, key, message), tag);
    }
    case "Crypto.hkdf_sha256": {
      const ikm = cryptoInput(args[0], 1, cryptoLimit);
      const salt = cryptoInput(args[1], 0, cryptoLimit);
      const info = cryptoInput(args[2], 0, cryptoLimit);
      const length = args[3];
      if (length < 1n || length > 8160n) throw new CryptoFailure("expected HKDF output length in 1..8160");
      return cryptoHkdf(node, ikm, salt, info, Number(length));
    }
    case "Crypto.aes256gcm_seal":
      return cryptoAesGcm(node, true, args);
    case "Crypto.aes256gcm_open":
      return cryptoAesGcm(node, false, args);
    case "Crypto.ed25519_public":
    case "Crypto.ed25519_sign": {
      const seed = cryptoFixed(args[0], 32);
      try {
        const key = ed25519Key(node, ed25519Private, seed, k => node.createPrivateKey(k));
        if (name === "Crypto.ed25519_public") {
          const spki = new Uint8Array(node.createPublicKey(key).export({ format: "der", type: "spki" }));
          return spki.subarray(spki.length - 32);
        }
        const message = cryptoInput(args[1], 0, cryptoLimit);
        return new Uint8Array(node.sign(null, message, key));
      } finally {
        seed.fill(0);
      }
    }
    case "Crypto.ed25519_verify": {
      const publicKey = cryptoFixed(args[0], 32);
      const message = cryptoInput(args[1], 0, cryptoLimit);
      const signature = cryptoFixed(args[2], 64);
      if (!ed25519Canonical(publicKey)) return false;
      return ed25519Verify(node, publicKey, message, signature);
    }
    case "Crypto.password_hash":
    case "Crypto.password_verify": {
      const password = cryptoInput(args[0], 1, 1024);
      const salt = cryptoFixed(args[1], 16);
      const digest = name === "Crypto.password_verify" ? cryptoFixed(args[2], 32) : null;
      const out = new Uint8Array(node.pbkdf2Sync(password, salt, cryptoRounds, 32, "sha256"));
      password.fill(0);
      if (!digest) return out;
      const valid = cryptoSame(node, out, digest);
      out.fill(0);
      return valid;
    }
  }
  throw new TypeError("unknown crypto operation " + name);
}

function cryptoOp(name, args, span) {
  const node = cryptoHost(span);
  let result;
  try {
    result = cryptoCompute(node, name, args);
  } catch (e) {
    if (e instanceof CryptoFailure) return variant("Err", [e.message], span);
    throw e;
  }
  if (typeof result === "boolean") return variant("Ok", [result], span);
  const value = array(Array.from(result, BigInt), span);
  result.fill(0);
  return variant("Ok", [value], span);
}
