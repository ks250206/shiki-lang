// Bounded byte arrays for std.bytes, std.http and file operations.
const byteLimit = 16 << 20;
function checkedBytes(input) {
  if (input.length > byteLimit) throw new Error("byte limit exceeded");
  // `Uint8Array.from` with a callback cost several times the hash of the
  // result (issue #1073).
  const out = new Uint8Array(input.length);
  let at = 0;
  for (const item of input) {
    const x = Number(item);
    if (x < 0 || x > 255) throw new Error("byte outside 0..255");
    out[at++] = x;
  }
  return out;
}
function byteArray(bytes, span) {
  if (bytes.length > byteLimit) throw new Error("byte limit exceeded");
  return array(Array.from(bytes, BigInt), span);
}
function utf8(bytes) {
  try { return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes); }
  catch { throw new Error("invalid UTF-8"); }
}
function byteMethod(op, value, span) {
  if (op === "Bytes.hex" || op === "Bytes.from_hex") return coreHex(value, span);
  const ok = x => variant("Ok", [x], span);
  const err = s => variant("Err", [s], span);
  try {
    if (typeof value === "string") {
      const limit =
        op === "Bytes.from_base64" || op === "Bytes.from_base64url" ? Math.ceil(byteLimit / 3) * 4 : byteLimit;
      if (value.length > limit || new TextEncoder().encode(value).length > limit)
        return err("byte limit exceeded");
      if (op === "Bytes.utf8") return ok(byteArray(new TextEncoder().encode(value), span));
      if (op === "Bytes.to_latin1") {
        const out = [];
        for (const ch of value) {
          const code = ch.codePointAt(0);
          if (code > 0xff) return err("character outside Latin-1");
          out.push(code);
        }
        return ok(byteArray(out, span));
      }
      if (op === "Bytes.to_windows1252" || op === "Bytes.to_shift_jis") {
        const out = encodeLegacy(op === "Bytes.to_windows1252", value);
        return out ? ok(byteArray(out, span)) :
          err(op === "Bytes.to_windows1252" ? "character outside Windows-1252" : "character outside Shift_JIS");
      }
      // The URL-safe alphabet without padding, rejecting nonzero trailing
      // bits like the standard one (base64 crate, URL_SAFE_NO_PAD).
      const url = op === "Bytes.from_base64url";
      if (url && (/[^A-Za-z0-9_-]/u.test(value) || value.length % 4 === 1)) return err("invalid base64url");
      const padded = url ? value.replace(/-/gu, "+").replace(/_/gu, "/") + "=".repeat((4 - value.length % 4) % 4) : value;
      let raw;
      try { raw = atob(padded); } catch { return err(url ? "invalid base64url" : "invalid base64"); }
      if (btoa(raw) !== padded) return err(url ? "invalid base64url" : "invalid base64");
      return ok(byteArray(Uint8Array.from(raw, c => c.charCodeAt(0)), span));
    }
    const bytes = checkedBytes(value);
    if (op === "Bytes.from_utf8") return ok(utf8(bytes));
    if (op === "Bytes.from_windows1252" || op === "Bytes.from_shift_jis") {
      const encoding = op === "Bytes.from_windows1252" ? "Windows-1252" : "Shift_JIS";
      try {
        const decoder = new TextDecoder(encoding, { fatal: true });
        if (encoding === "Windows-1252") return ok(decoder.decode(bytes));
        // Some ICU versions permute the ASCII controls 1A, 1C and 7F,
        // and reject standalone 80. Preserve them at character boundaries.
        let start = 0, result = "";
        for (let i = 0; i < bytes.length; i++) {
          const b = bytes[i];
          if ((b >= 0x81 && b <= 0x9f) || (b >= 0xe0 && b <= 0xfc)) i++;
          else if (b === 0x1a || b === 0x1c || b === 0x7f || b === 0x80) {
            if (i > start) result += decoder.decode(bytes.subarray(start, i));
            result += String.fromCharCode(b);
            start = i + 1;
          }
        }
        return ok(result + decoder.decode(bytes.subarray(start)));
      } catch { return err("invalid " + encoding); }
    }
    let raw = "";
    for (let i = 0; i < bytes.length; i += 8192)
      raw += String.fromCharCode(...bytes.subarray(i, i + 8192));
    // TextDecoder treats the Latin-1 label as Windows-1252.
    if (op === "Bytes.from_latin1") return ok(raw);
    if (op === "Bytes.base64url") return ok(btoa(raw).replace(/\+/gu, "-").replace(/\//gu, "_").replace(/=+$/u, ""));
    return ok(btoa(raw));
  } catch (e) { return err(e.message); }
}
// The host operations of std.text (ADR 0385).
function normalizeText(op, [s, form], span) {
  const err = message => variant("Err", [message], span);
  if (!NORMAL_FORMS.includes(form)) return err("unknown normalization form");
  if (op === "Bytes.is_normalized") return variant("Ok", [isNormalized(s, form)], span);
  const text = normalized(s, form);
  return text === null ? err("normalization input or output exceeds 1 MiB") : variant("Ok", [text], span);
}
// The WHATWG encoders of encoding_rs, built by inverting the platform's
// decoders: each code point takes its first byte sequence, and Shift_JIS
// skips the NEC-selected IBM duplicates (pointers 8272..8835).
let legacyTables;
function encodeLegacy(windows, text) {
  if (!legacyTables) {
    const single = new TextDecoder("Windows-1252"), table1252 = new Map();
    for (let b = 0x80; b <= 0xff; b++) {
      const ch = single.decode(Uint8Array.of(b));
      if (!table1252.has(ch)) table1252.set(ch, [b]);
    }
    const sjis = new Map(), decoder = new TextDecoder("Shift_JIS", { fatal: true });
    for (let pointer = 0; pointer < 60 * 188; pointer++) {
      if (pointer >= 8272 && pointer <= 8835) continue;
      const lead = Math.floor(pointer / 188), trail = pointer % 188;
      const bytes = [lead + (lead < 0x1f ? 0x81 : 0xc1), trail + (trail < 0x3f ? 0x40 : 0x41)];
      let ch;
      try { ch = decoder.decode(Uint8Array.from(bytes)); } catch { continue; }
      const code = ch.codePointAt(0);
      if (ch.length !== 1 || (code >= 0xe000 && code <= 0xf8ff)) continue;
      if (!sjis.has(ch)) sjis.set(ch, bytes);
    }
    legacyTables = { table1252, sjis };
  }
  const out = [];
  for (let ch of text) {
    let code = ch.codePointAt(0);
    if (code < 0x80) { out.push(code); continue; }
    if (windows) {
      const bytes = legacyTables.table1252.get(ch);
      if (!bytes) return undefined;
      out.push(...bytes);
      continue;
    }
    if (code === 0x80) { out.push(0x80); continue; }
    if (code === 0xa5) { out.push(0x5c); continue; }
    if (code === 0x203e) { out.push(0x7e); continue; }
    if (code >= 0xff61 && code <= 0xff9f) { out.push(code - 0xff61 + 0xa1); continue; }
    if (code === 0x2212) ch = "\uff0d";
    const bytes = legacyTables.sjis.get(ch);
    if (!bytes) return undefined;
    out.push(...bytes);
  }
  return out;
}
// IEEE 754 encodings for std.bytes, std.msgpack and std.protobuf. The
// checks and messages match the Rust runtime, including finite overflow.
function floatBytes(op, value, span) {
  const ok = x => variant("Ok", [x], span);
  const err = s => variant("Err", [s], span);
  const wide = op.startsWith("Bytes.f64");
  const size = wide ? 8 : 4;
  const little = op.endsWith("_le");
  try {
    if (op.includes("_to_")) {
      if (typeof value !== "number") return err("expected F64");
      // Reuse the bit-cast scratch space. Only copied integers escape.
      const view = totalBits;
      // NaN is written as the canonical quiet NaN, as on the other targets.
      if (Number.isNaN(value)) {
        if (wide) view.setBigUint64(0, 0x7ff8000000000000n, little);
        else view.setUint32(0, 0x7fc00000, little);
      } else if (wide) view.setFloat64(0, value, little);
      else {
        if (Number.isFinite(value) && !Number.isFinite(Math.fround(value))) return err("float overflows F32");
        view.setFloat32(0, value, little);
      }
      const result = new Array(size);
      for (let i = 0; i < size; i++) result[i] = BigInt(view.getUint8(i));
      return ok(array(result, span));
    }
    const bytes = checkedBytes(value);
    if (bytes.length !== size) return err(wide ? "expected 8 bytes for F64" : "expected 4 bytes for F32");
    const view = new DataView(bytes.buffer, bytes.byteOffset, size);
    const x = wide ? view.getFloat64(0, little) : view.getFloat32(0, little);
    // Every NaN reads as the canonical quiet NaN, as on the other targets.
    return ok(Number.isNaN(x) ? NaN : x);
  } catch (e) { return err(e.message); }
}

export { byteMethod, checkedBytes };
import { array, variant } from "../wasmgc/values.mjs";
