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
    if (op === "Bytes.hex") return ok(Array.from(bytes, b => b.toString(16).padStart(2, "0")).join(""));
    let raw = "";
    for (let i = 0; i < bytes.length; i += 8192)
      raw += String.fromCharCode(...bytes.subarray(i, i + 8192));
    return ok(btoa(raw));
  } catch (e) { return err(e.message); }
}
