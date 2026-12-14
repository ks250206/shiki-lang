// Bounded byte arrays for std.bytes, std.http and file operations.
const byteLimit = 524288;
function checkedBytes(input) {
  if (input.length > byteLimit) throw new Error("byte limit exceeded");
  return Uint8Array.from(input, x => {
    if (x < 0n || x > 255n) throw new Error("byte outside 0..255");
    return Number(x);
  });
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
  const ok = x => variant("Ok", [x], span);
  const err = s => variant("Err", [s], span);
  try {
    if (typeof value === "string") {
      const limit = op === "Bytes.from_hex" ? byteLimit * 2 :
        op === "Bytes.from_base64" ? Math.ceil(byteLimit / 3) * 4 : byteLimit;
      if (value.length > limit || new TextEncoder().encode(value).length > limit)
        return err("byte limit exceeded");
      if (op === "Bytes.utf8") return ok(byteArray(new TextEncoder().encode(value), span));
      if (op === "Bytes.from_hex") {
        if (value.length % 2 || /[^0-9a-f]/iu.test(value)) return err("invalid hex");
        return ok(array(Array.from({length: value.length / 2}, (_, i) =>
          BigInt("0x" + value.slice(2 * i, 2 * i + 2))), span));
      }
      let raw;
      try { raw = atob(value); } catch { return err("invalid base64"); }
      if (btoa(raw) !== value) return err("invalid base64");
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
    if (op === "Bytes.hex") return ok(Array.from(bytes, b => b.toString(16).padStart(2, "0")).join(""));
    let raw = "";
    for (let i = 0; i < bytes.length; i += 8192)
      raw += String.fromCharCode(...bytes.subarray(i, i + 8192));
    // TextDecoder treats the Latin-1 label as Windows-1252.
    return ok(op === "Bytes.from_latin1" ? raw : btoa(raw));
  } catch (e) { return err(e.message); }
}
// IEEE 754 encodings for std.bytes, std.msgpack and std.protobuf. The
// checks and messages match the Rust runtime: only finite values cross.
function floatBytes(op, value, span) {
  const ok = x => variant("Ok", [x], span);
  const err = s => variant("Err", [s], span);
  const wide = op.startsWith("Bytes.f64");
  const size = wide ? 8 : 4;
  const little = op.endsWith("_le");
  try {
    if (op.includes("_to_")) {
      if (typeof value !== "number") return err("expected F64");
      const view = new DataView(new ArrayBuffer(size));
      // NaN is written as the canonical quiet NaN, as on the other targets.
      if (Number.isNaN(value)) view.setUint32(little ? size - 4 : 0, wide ? 0x7ff80000 : 0x7fc00000, little);
      else if (wide) view.setFloat64(0, value, little);
      else {
        if (Number.isFinite(value) && !Number.isFinite(Math.fround(value))) return err("float overflows F32");
        view.setFloat32(0, value, little);
      }
      return ok(byteArray(new Uint8Array(view.buffer), span));
    }
    const bytes = checkedBytes(value);
    if (bytes.length !== size) return err(wide ? "expected 8 bytes for F64" : "expected 4 bytes for F32");
    const view = new DataView(bytes.buffer, bytes.byteOffset, size);
    const x = wide ? view.getFloat64(0, little) : view.getFloat32(0, little);
    // Every NaN reads as the canonical quiet NaN, as on the other targets.
    return ok(Number.isNaN(x) ? NaN : x);
  } catch (e) { return err(e.message); }
}
