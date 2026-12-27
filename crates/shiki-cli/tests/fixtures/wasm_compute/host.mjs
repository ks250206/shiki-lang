// Imports the WasmGC host from the source tree as a browser does, without the
// bundler (ADR 0290). Arguments: the backend directory, then the programs to
// run. `packets` instead checks what the host does with malformed input.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const [backend, ...programs] = process.argv.slice(2);
const load = path => import(pathToFileURL(`${backend}/${path}`));

function packets({ createComputeHost }) {
  const utf8 = s => new TextEncoder().encode(s);
  const join = (...parts) => Uint8Array.from(parts.flatMap(p => [...p]));
  const u32 = n => new Uint8Array(new Uint32Array([n]).buffer);
  const int = n => new Uint8Array(new BigInt64Array([BigInt(n)]).buffer);
  const field = bytes => join(u32(bytes.length), bytes);
  const packet = (op, args) => join(field(utf8("science")), field(utf8(op)), field(args));
  const send = (capability, bytes, size = bytes.length) => {
    const host = createComputeHost(capability), padded = join(bytes, new Uint8Array(3));
    host.call(0, size | 0);
    for (let i = 0; i < bytes.length; i += 4) host.call(1, new DataView(padded.buffer).getInt32(i, true));
    const n = host.call(2, 0), reply = new Uint8Array(n + 3);
    for (let i = 0; i < n; i += 4) new DataView(reply.buffer).setInt32(i, host.call(3, i), true);
    return [...reply.subarray(0, n)];
  };
  const malformed = (what, ...call) => assert.throws(() => send(...call), /malformed packet|encoded data was not valid/, what);

  const zlib = packet("Compress.zlib_compress", join(int(3), [1, 2, 3]));
  assert.deepEqual(send("compress", zlib).slice(0, 2), [0, 0]);
  for (let n = 0; n < zlib.length; n++) malformed(`${n} bytes`, "compress", zlib.subarray(0, n));
  malformed("a byte after the arguments", "compress", join(zlib, [0]));
  malformed("an unread argument", "compress", packet("Compress.zlib_compress", join(int(3), [1, 2, 3, 4])));
  malformed("a long argument", "compress", packet("Compress.zlib_compress", join(int(4), [1, 2, 3])));
  for (const at of [0, 11, 11 + 4 + 22]) {
    for (const n of [0xffffffff, 0x80000000, 0x7fffffff]) {
      malformed(`length ${n} at ${at}`, "compress", join(zlib.subarray(0, at), u32(n), zlib.subarray(at + 4)));
    }
  }
  for (const n of [2n ** 62n, 2n ** 40n, -(2n ** 40n), -(2n ** 63n), -2]) {
    malformed(`${n} bytes or words`, "compress", packet("Compress.zlib_compress", join(int(n), [1, 2, 3])));
  }
  // Two invalid bytes, and the first half of a scalar.
  for (const bad of [[0xff, 0xfe], [0xc3]]) {
    malformed("invalid text", "exact", packet("BigInt.parse", join(int(bad.length), bad)));
  }
  assert.deepEqual(send("exact", packet("BigInt.parse", join(int(1), utf8("7")))), [0, 0, ...int(1), 55]);

  // A valid science operation still needs both the wire domain and capability.
  const weights = packet("Safetensors.load", join(int(0), int(1), utf8("x")));
  assert.deepEqual(send("science", weights).slice(0, 2), [0, 1]); // truncated prefix
  assert.throws(() => send("encoding", weights), /has no operation Safetensors\.load/);
  malformed("wrong domain", "science", join(field(utf8("other")), weights.subarray(11)));
  malformed("missing matrix", "science", packet("Linear.svd", join(int(2), int(2))));

  // Lists: more items than bytes, before an array of that length exists.
  const list = (n, items) => packet("SciFormat.pack_int", join(int(n), items, int(2), utf8("i8")));
  assert.deepEqual(send("science", list(2, join(int(3), int(4)))).slice(0, 2), [0, 0]);
  for (const n of [2n ** 32n - 1n, 2n ** 53n, 5, -1, 0, 1]) malformed(`${n} items`, "science", list(n, join(int(3), int(4))));

  for (const size of [0xffffffff, 0x80000000, (1 << 29) + 1]) {
    assert.throws(() => createComputeHost("exact").call(0, size | 0), /malformed packet/);
  }
  assert.throws(() => send("compress", zlib, zlib.length + 4), /malformed packet/);
  assert.throws(() => send("compress", zlib, zlib.length - 4), /malformed packet/);
  for (const op of [1, 2, 3]) assert.throws(() => createComputeHost("exact").call(op, 0), /malformed packet/);
  const host = createComputeHost("exact");
  host.call(0, 0);
  assert.throws(() => host.call(2, 0), /malformed packet/);
}

// The decoder allocates no output above the limit, whatever a frame says.
function ceiling({ zstdCompress, zstdDecompress }) {
  const native = globalThis.Uint8Array;
  let largest = 0;
  const decode = (frame, limit) => {
    largest = 0;
    globalThis.Uint8Array = new Proxy(native, {
      construct(target, args) {
        if (typeof args[0] === "number") largest = Math.max(largest, args[0]);
        return Reflect.construct(target, args);
      },
    });
    try { return zstdDecompress(frame, limit); } finally { globalThis.Uint8Array = native; }
  };
  // A window of 128 MiB and a run of 128 KiB in each block of four bytes.
  const run = (byte, last, size = 1 << 17) => [size << 3 & 255 | 2 | last, size >> 5 & 255, size >> 13, byte];
  const frame = (blocks, tail) => native.from([0x28, 0xb5, 0x2f, 0xfd, 0, 17 << 3, ...Array.from({ length: blocks }, () => run(7, 0)).flat(), ...tail]);
  for (const limit of [1, 1000, 1 << 20]) {
    assert.throws(() => decode(frame(1023, run(7, 1)), limit), /decompressed data exceeds limit/);
    assert.ok(largest <= Math.max(limit, 1024), `${largest} bytes for a limit of ${limit}`);
    // Data that is also invalid after the limit keeps that error.
    assert.throws(() => decode(frame(100, [7, 0, 0]), limit), /invalid compressed data/);
    assert.ok(largest <= Math.max(limit, 1024));
  }
  assert.deepEqual(decode(frame(1, run(9, 1, 5)), (1 << 17) + 5).slice(-6), native.from([7, 9, 9, 9, 9, 9]));

  // Literals and matches: exact limits work, and one byte less is an error.
  const text = native.from({ length: 300000 }, (_, i) => i % 7 === 0 ? i >> 8 : i % 251);
  const packed = zstdCompress(text);
  assert.deepEqual(decode(packed, text.length), text);
  assert.throws(() => decode(packed, text.length - 1), /decompressed data exceeds limit/);
  assert.ok(largest < text.length);
  assert.throws(() => decode(packed, 10), /decompressed data exceeds limit/);
}

if (programs[0] === "packets") {
  packets(await load("wasmgc/compute.mjs"));
  ceiling(await load("wasmgc/zstd.mjs"));
} else {
  const { run } = await load("wasmgc/host.mjs");
  for (const program of programs) {
    const result = await run(readFileSync(program), { stdout: text => process.stdout.write(text) });
    assert.ok(result.ok, JSON.stringify(result.trap));
    if (/[/\\](linear|safetensors|pde)\.wasm$/.test(program)) {
      assert.equal(result.capabilities.science, true);
      await assert.rejects(run(readFileSync(program), { permissions: { science: false } }),
        e => e.code === "SHK-B002" && e.message.includes("shiki:science"));
    }
  }
}
