// The `shiki:formats` host alone: its transport, its operations and the
// largest documents. The argument is `src/backend/wasmgc/formats.mjs`.
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
const { createFormatsHost } = await import(pathToFileURL(process.argv[2]).href);

const utf8 = text => new TextEncoder().encode(text);
const bytes = field => typeof field === "string" ? utf8(field) : field;
function packet(...fields) {
  const parts = fields.map(bytes);
  const out = new Uint8Array(parts.reduce((n, part) => n + 4 + part.length, 0));
  let at = 0;
  for (const part of parts) {
    new DataView(out.buffer).setUint32(at, part.length, true);
    out.set(part, at + 4);
    at += 4 + part.length;
  }
  return out;
}
const word = (data, at) => (data[at] ?? 0) | (data[at + 1] ?? 0) << 8 | (data[at + 2] ?? 0) << 16 | (data[at + 3] ?? 0) << 24;
function write(host, data) {
  assert.equal(host.call(0, data.length), 0);
  for (let at = 0; at < data.length; at += 4) assert.equal(host.call(1, word(data, at)), 0);
}
function read(host, length) {
  const out = new Uint8Array(length + 3);
  for (let at = 0; at < length; at += 4) new DataView(out.buffer).setInt32(at, host.call(3, at), true), out.fill(0, length);
  return out.subarray(0, length);
}
function send(host, data) {
  write(host, data);
  return read(host, host.call(2, 0));
}
const host = createFormatsHost();
const ask = (...fields) => {
  const reply = send(host, packet("formats", ...fields));
  return reply.length === 1 ? [reply[0]] : [reply[0], reply[1], new TextDecoder().decode(reply.subarray(2))];
};
const malformed = { name: "RangeError", message: "shiki:formats received a malformed packet" };
// The host stays usable after an error.
const rejects = body => {
  assert.throws(body, malformed);
  assert.deepEqual(ask("decode_toml", "a = 1"), [0, 0, '{"a":1}']);
};

// The four operations.
assert.deepEqual(ask("encode_toml", '{"a":1}'), [0, 0, "a = 1\n"]);
assert.deepEqual(ask("encode_yaml", '{"a":["é"]}'), [0, 0, "a:\n- é\n"]);
assert.deepEqual(ask("decode_toml", "a = [1, 2.0]"), [0, 0, '{"a":[1,2.0]}']);
assert.deepEqual(ask("decode_yaml", "a: x\n", ""), [0, 0, '{"a":"x"}']);
assert.equal(ask("decode_toml", "a =")[1], 1);

// Every other name or number of arguments is an unknown operation.
for (const op of ["", "decode", "decode_", "decode_toml_extra", "decode_toml_", "encode_YAML", "ENCODE_TOML", "Decode_yaml", " decode_toml", "decode_json", "constructor", "__proto__", "toString"]) {
  for (const args of [["a = 1"], ["a = 1", ""]]) assert.deepEqual(ask(op, ...args), [1], op);
}
assert.deepEqual(ask("decode_toml"), [1]);
assert.deepEqual(ask("decode_toml", "a = 1", ""), [1]);
assert.deepEqual(ask("encode_yaml", "{}", ""), [1]);
assert.deepEqual(ask("decode_yaml", "a: 1"), [1]);

// Packets that are not a list of whole fields.
const whole = packet("formats", "decode_toml", "a = 1");
for (let end = 0; end < whole.length; end++) {
  // A cut between two fields leaves a packet with fewer arguments.
  if (end === packet("formats", "decode_toml").length) assert.deepEqual(send(host, whole.subarray(0, end)), Uint8Array.of(1));
  else rejects(() => send(host, whole.subarray(0, end)));
}
rejects(() => send(host, packet("columns", "decode_toml", "a = 1")));
rejects(() => send(host, packet("formats", "decode_yaml", "a", "", "")));
rejects(() => send(host, packet("formats", "decode_toml", Uint8Array.of(0xff))));
rejects(() => send(host, Uint8Array.of(...packet("formats", "decode_toml", "a = 1"), 0)));
const long = packet("formats", "decode_toml", "a = 1");
new DataView(long.buffer).setUint32(0, 0xffffffff, true);
rejects(() => send(host, long));

// Calls that are unknown or out of turn.
for (const op of [4, 5, 7, -1, 0.5, NaN, undefined]) {
  rejects(() => host.call(op, 0));
  rejects(() => { host.call(0, 4); host.call(op, 0); });
  rejects(() => { write(host, whole); host.call(2, 0); host.call(op, 0); });
}
for (const size of [-1, 2 ** 26 + 1, 1.5, NaN]) rejects(() => host.call(0, size));
rejects(() => host.call(1, 0));
rejects(() => host.call(2, 0));
rejects(() => host.call(3, 0));
rejects(() => { host.call(0, 8); host.call(0, 8); });
rejects(() => { host.call(0, 8); host.call(3, 0); });
rejects(() => { host.call(0, 8); host.call(1, 0); host.call(2, 0); });
rejects(() => { write(host, whole); host.call(1, 0); });
rejects(() => { write(host, whole); host.call(2, 0); host.call(2, 0); });
rejects(() => { write(host, whole); host.call(2, 0); host.call(1, 0); });
rejects(() => { write(host, whole); host.call(2, 0); host.call(0, 4); });
for (const at of [-4, 1, 4, 1024]) rejects(() => { write(host, whole); host.call(2, 0); host.call(3, at); });
rejects(() => { write(host, whole); host.call(2, 0); host.call(3, 0); host.call(3, 0); });
rejects(() => { write(host, whole); read(host, host.call(2, 0)); host.call(3, 0); });

// More lines and items than one JavaScript call takes as arguments.
const lines = "0123456\n".repeat(200000);
const [, failed, block] = ask("encode_yaml", JSON.stringify({ text: lines }));
assert.equal(failed, 0);
assert.ok(block.startsWith("text: |\n  0123456\n"));
assert.equal(block.length, 8 + 10 * 200000);
assert.deepEqual(JSON.parse(ask("decode_yaml", block, "")[2]), { text: lines });
assert.equal(ask("encode_yaml", JSON.stringify({ text: "a b ".repeat(200000) }))[1], 0);
const wide = "1,".repeat(200000);
assert.equal(ask("decode_toml", "a = [" + wide + "]")[1], 0);
const key = ask("decode_yaml", "? [" + wide + "]\n: 1\n", "");
assert.ok(key[0] === 0 && (key[1] === 0 || key[2].startsWith("YAML: ")), key[2]?.slice(0, 80));

// The limits are errors of the codec.
const limit = 4 << 20;
const text = (op, size) => op === "decode_toml" ? ['a = "' + "x".repeat(size - 6) + '"'] : ["a: " + "x".repeat(size - 3), ""];
for (const op of ["decode_toml", "decode_yaml"]) {
  assert.equal(ask(op, ...text(op, limit))[1], 0, op);
  assert.deepEqual(ask(op, ...text(op, limit + 1)), [0, 1, "input exceeds 4 MiB"]);
}
for (const op of ["encode_toml", "encode_yaml"]) {
  assert.deepEqual(ask(op, '{"a":"' + "x".repeat(limit) + '"}'), [0, 1, "output exceeds 4 MiB"]);
  assert.deepEqual(ask(op, '{"a":"' + "x".repeat(16 << 20) + '"}'), [0, 1, "output exceeds 4 MiB"]);
}
