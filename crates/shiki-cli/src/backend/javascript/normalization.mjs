// Unicode normalization of std.text (ADR 0385). The tables are those of the
// engine, whose Unicode version can differ from the other targets. One scalar
// grows to at most 18, so the text is normalized in chunks: a result stops at
// the limit, and a check never builds a text that the engine cannot hold.
const NORMAL_FORMS = ["NFC", "NFD", "NFKC", "NFKD"];
const NORMAL_LIMIT = 1048576;
const NORMAL_CHUNK = 8192;
const ASCII_TEXT = /^[\0-\x7f]*$/;
const MARK = /^\p{M}/u;
// The first scalar at or after `at` that begins with no mark, or a later
// place after `most` units of marks. Marks move and compose across any
// distance, so no chunk may begin with one.
function normalStart(s, at, most = Infinity) {
  at = normalCut(s, at);
  const last = at + most;
  while (at < s.length && at < last) {
    const c = String.fromCodePoint(s.codePointAt(at));
    if (!MARK.test(c) && !MARK.test(c.normalize("NFKD"))) break;
    at += c.length;
  }
  return Math.min(at, s.length);
}
function scalarEnd(s, at) { return at < s.length ? at + (s.codePointAt(at) > 0xffff ? 2 : 1) : at; }
// `at`, or the end of the surrogate pair around it.
function normalCut(s, at) { return at < s.length && (s.charCodeAt(at) & 0xfc00) === 0xdc00 ? at + 1 : at; }
function isNormalized(s, form) {
  const same = x => ASCII_TEXT.test(x) || x.normalize(form) === x;
  for (let start = 0; start < s.length;) {
    // Every part of a normalized text is normalized, so short parts find the
    // scalars that would grow. Without them, a long run of marks that has to
    // stay in one chunk does not grow either.
    let end = normalCut(s, start + NORMAL_CHUNK);
    if (!same(s.slice(start, end))) return false;
    for (;;) {
      const next = normalStart(s, end, NORMAL_CHUNK);
      if (next === end) break;
      if (!same(s.slice(end, next))) return false;
      end = next;
    }
    // With the first scalar of the next chunk, which could compose backwards.
    if (!same(s.slice(start, scalarEnd(s, end)))) return false;
    start = end;
  }
  return true;
}
// The result, or null when the text or the result exceeds the limit.
function normalized(s, form) {
  const size = x => ASCII_TEXT.test(x) ? x.length : new TextEncoder().encode(x).length;
  if (s.length > NORMAL_LIMIT || size(s) > NORMAL_LIMIT) return null;
  if (ASCII_TEXT.test(s)) return s;
  const parts = [];
  let total = 0;
  for (let start = 0; start < s.length;) {
    let end = start + NORMAL_CHUNK, text;
    for (;;) {
      end = normalStart(s, end);
      text = s.slice(start, end).normalize(form);
      if (end === s.length) break;
      // A few letters that are not marks compose backwards, such as the vowels
      // of Hangul and U+16D67. Ask the engine, whose version decides.
      const next = scalarEnd(s, end);
      if (s.slice(start, next).normalize(form) === text + s.slice(end, next).normalize(form)) break;
      end = next;
    }
    total += size(text);
    if (total > NORMAL_LIMIT) return null;
    parts.push(text);
    start = end;
  }
  return parts.join("");
}
// The fields of a provider packet, each with a little-endian u32 length, or
// null for a packet that shiki-providers refuses too.
function packetFields(input) {
  const view = new DataView(input.buffer, input.byteOffset, input.length);
  const fields = [];
  for (let at = 0; at < input.length;) {
    if (fields.length === 9 || input.length - at < 4) return null;
    const start = at + 4;
    at = start + view.getUint32(at, true);
    if (at > input.length) return null;
    fields.push(input.subarray(start, at));
  }
  return fields;
}
// The provider call of std.wire. The reply begins with a status byte.
// The JS and WasmGC hosts accept only the unicode domain here.
function exchangePacket(input) {
  const refused = Uint8Array.of(1), fields = packetFields(input);
  if (!fields?.length) return refused;
  const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
  let texts;
  try { texts = fields.map(field => decoder.decode(field)); } catch { texts = null; }
  const domain = texts ? texts[0] : new TextDecoder().decode(fields[0]);
  if (domain !== "unicode") throw new Error("unsupported provider " + domain);
  if (texts?.length !== 4) return refused;
  const [, op, form, s] = texts;
  if (!NORMAL_FORMS.includes(form)) return refused;
  if (op === "is_normalized") return Uint8Array.of(0, isNormalized(s, form) ? 1 : 0);
  const text = op === "normalize" ? normalized(s, form) : null;
  if (text === null) return refused;
  const data = new TextEncoder().encode(text), reply = new Uint8Array(data.length + 1);
  reply.set(data, 1);
  return reply;
}
// Whether the first field of a packet, the domain, is `science`.
const isScience = input => input[0] === 7 && new TextDecoder().decode(input.subarray(4, 11)) === "science";

export { exchangePacket };
