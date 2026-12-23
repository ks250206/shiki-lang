// ADR 0364, #669. Drive the Core module without a component host, so that
// the guest's own checks are the only ones.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const [CURSOR, STATE, SCRATCH, FLOOR, PAGES, ARENA] = [128, 132, 136, 140, 120, 256];
const [IDLE, RUNNING, IMPORTING, RETURNED] = [0, 1, 2, 3];
const module = new WebAssembly.Module(readFileSync("imports.wasm"));

// Resolver order, without the import that has no caller.
assert.deepEqual(
  WebAssembly.Module.imports(module).map(i => `${i.kind} ${i.module}#${i.name}`),
  ["ops#get", ..."now note join swap pick mix wide accept dive".split(" ").map(n => `$root#${n}`)].map(n => `function ${n}`),
);

const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true });

// An instance whose imports can be replaced by a test.
function start(overrides = {}) {
  const self = {};
  const word = at => new DataView(self.w.memory.buffer).getUint32(at, true);
  const store = (at, value) => new DataView(self.w.memory.buffer).setUint32(at, value, true);
  const store64 = (at, value) => new DataView(self.w.memory.buffer).setBigInt64(at, value, true);
  const read = (p, n) => decoder.decode(new Uint8Array(self.w.memory.buffer, p, n));
  const put = text => {
    const bytes = encoder.encode(text);
    const p = self.w.cabi_realloc(0, 0, 1, bytes.length);
    new Uint8Array(self.w.memory.buffer, p, bytes.length).set(bytes);
    return [p, bytes.length];
  };
  const list = texts => {
    const base = self.w.cabi_realloc(0, 0, 4, texts.length * 8);
    texts.forEach((text, i) => {
      const [p, n] = put(text);
      store(base + 8 * i, p);
      store(base + 8 * i + 4, n);
    });
    return [base, texts.length];
  };
  const texts = (base, n) => Array.from({ length: n }, (_, i) => read(word(base + 8 * i), word(base + 8 * i + 4)));
  const reply = (ret, text) => {
    const [p, n] = put(text);
    store(ret, p);
    store(ret + 4, n);
  };
  const imports = {
    now: () => 42n,
    note: () => {},
    join: (xs, n, sep, len, ret) => reply(ret, texts(xs, n).join(read(sep, len))),
    swap: () => { throw new Error("unexpected swap"); },
    pick: () => { throw new Error("unexpected pick"); },
    mix: (a, b, c, d, e) => Number(a === 1 && b === 0x1f319 && c === -7 && d === 1.5 && e === -1n),
    wide: (area, ret) => reply(ret, texts(area, 9).join("")),
    get: (p, n, ret) => reply(ret, `[${read(p, n)}]`),
    // Both flat forms join a 32-bit discriminant with a 64-bit case. The
    // canonical area has the tag at 0 and the payload at 8.
    accept: (tag, first, second, ret) => {
      self.flat = [tag, first, second];
      store(ret, tag);
      if (tag === 1) store64(ret + 8, first);
      else { store(ret + 8, Number(first)); store(ret + 12, second); }
    },
    dive: () => { throw new Error("unexpected dive"); },
    ...overrides,
  };
  const { get, ...root } = imports;
  // Each import sees state 2 and a floor above everything it was given.
  const watch = f => (...args) => {
    assert.equal(word(STATE), IMPORTING);
    assert.equal(word(FLOOR), word(CURSOR));
    assert.ok(word(PAGES) >= (word(CURSOR) - 1) >>> 16);
    return f(...args);
  };
  const wrap = o => Object.fromEntries(Object.entries(o).map(([k, f]) => [k, watch(f)]));
  self.w = new WebAssembly.Instance(module, { $root: wrap(root), ops: wrap({ get }) }).exports;
  // An indirect result stays intact until post-return.
  const finish = (name, result, lift) => {
    assert.equal(word(STATE), RETURNED);
    const value = lift(result);
    self.w[`cabi_post_${name}`](result);
    idle();
    return value;
  };
  const idle = () => {
    assert.equal(word(STATE), IDLE);
    assert.equal(word(CURSOR), ARENA);
    assert.equal(word(SCRATCH), 0);
    assert.equal(word(FLOOR), 0);
  };
  const text = p => read(word(p), word(p + 4));
  const texts1 = p => texts(word(p), word(p + 4));
  Object.assign(self, {
    word, store, read, put, list, texts, reply, idle, text,
    string: (name, ...xs) => finish(name, self.w[name](...xs.flatMap(put)), text),
    relay: (xs, n) => finish("relay", self.w.relay(...list(xs), n), texts1),
  });
  return self;
}
const traps = f => assert.throws(f, WebAssembly.RuntimeError);

// Every kind of reference to a function crosses the import offset: direct
// and nested calls, function items, closures, dyn methods and exports.
{
  const s = start();
  s.idle();
  assert.equal(s.w.clock(), 42n);
  s.idle();
  assert.equal(s.string("values", "k"), "[k][k!][>k]");
  assert.equal(s.string("both", "k"), "[[k]]kk");
  assert.equal(s.string("twice", "夜"), "夜夜");
  assert.equal(s.w.mix(1, 0x1f319, -7, 1.5, -1n), 1);
  assert.equal(s.w.mix(0, 0x1f319, -7, 1.5, -1n), 0);
  s.idle();
}
{
  let seen;
  const s = start({ note: (p, n) => { seen = s.read(p, n); } });
  s.w.note(...s.put("日本語 🌃"));
  assert.equal(seen, "日本語 🌃");
  s.idle();
}
// More than 16 flat parameters pass through one pointer, in and out.
{
  const s = start();
  const [area] = s.list([..."abcdefghi"]);
  const result = s.w.wide(area);
  assert.equal(s.text(result), "abcdefghia");
  s.w.cabi_post_wide(result);
  s.idle();
}

// A nested discriminant widens to the i64 slot that it shares with `large`.
{
  const s = start();
  for (const flat of [[0, 1n, 7], [0, 1n, -1], [0, 0n, 0], [1, -(2n ** 63n), 0], [1, 2n ** 40n + 1n, 0]]) {
    const result = s.w.accept(...flat);
    assert.deepEqual(s.flat, flat);
    assert.equal(s.word(result), flat[0]);
    const payload = new DataView(s.w.memory.buffer).getBigInt64(result + 8, true);
    if (flat[0] === 1) assert.equal(payload, flat[1]);
    else {
      assert.equal(BigInt(s.word(result + 8)), flat[1]);
      if (flat[1] === 1n) assert.equal(s.word(result + 12), flat[2] >>> 0);
    }
    s.w.cabi_post_accept(result);
    s.idle();
  }
}

// M3, M4. The outer input is used again after ten thousand imports, and the
// indirect result is built after them. Memory stays at its first size.
const outer = ["日本語 🌃", "", "x".repeat(300), "tail"];
const joined = outer.join("-");
const expected = [...outer, joined, `[${joined}]`];
{
  let joins = 0;
  const s = start({
    join: (xs, n, sep, len, ret) => {
      joins++;
      s.reply(ret, s.texts(xs, n).join(s.read(sep, len)));
    },
  });
  const count = (wanted, f) => {
    joins = 0;
    f();
    assert.equal(joins, wanted);
  };
  count(1, () => assert.deepEqual(s.relay(outer, 1n), expected));
  const size = s.w.memory.buffer.byteLength;
  count(10_000, () => assert.deepEqual(s.relay(outer, 10_000n), expected));
  assert.equal(s.w.memory.buffer.byteLength, size);
  count(20_000, () => {
    for (let i = 0; i < 10_000; i++) {
      if (i % 1000 === 0) assert.deepEqual(s.relay(outer, 2n), expected);
      else s.w.cabi_post_relay(s.w.relay(...s.list(outer), 2n));
    }
  });
  assert.equal(s.w.memory.buffer.byteLength, size);
}
// Large results grow memory once. The lowered arguments survive the growth.
{
  const big = "夜".repeat(100_000);
  const s = start({
    join: (xs, n, sep, len, ret) => {
      s.reply(ret, big);
      assert.deepEqual(s.texts(xs, n), outer);
      assert.equal(s.read(sep, len), "-");
    },
  });
  const wanted = [...outer, big, `[${big}]`];
  assert.deepEqual(s.relay(outer, 1n), wanted);
  const size = s.w.memory.buffer.byteLength;
  assert.deepEqual(s.relay(outer, 50n), wanted);
  assert.equal(s.w.memory.buffer.byteLength, size);
}
// M6. The highest page counts even if memory was already large enough.
{
  const s = start();
  s.w.memory.grow(9);
  const size = s.w.memory.buffer.byteLength;
  assert.equal(s.word(PAGES), 0);
  s.w.cabi_realloc(0, 0, 1, 65536 - ARENA);
  assert.equal(s.word(PAGES), 0);
  s.w.cabi_realloc(0, 0, 1, 1);
  assert.equal(s.word(PAGES), 1);
  s.w.cabi_realloc(0, 0, 1, 5 * 65536);
  assert.equal(s.word(PAGES), 6);
  assert.equal(s.w.memory.buffer.byteLength, size);
  s.w.clock();
  assert.equal(s.word(PAGES), 6);
}

// M7. During an import the host resizes only its own blocks.
{
  let calls = 0;
  const s = start({
    get: (p, n, ret) => {
      calls++;
      const { cabi_realloc } = s.w;
      const floor = s.word(FLOOR);
      assert.ok(p >= ARENA && p + n <= ret && ret + 8 <= floor);
      for (const [old, len] of [[p, n], [ret, 8], [ARENA, 1], [floor - 1, 1], [floor - 1, 2], [8, 4], [CURSOR, 4], [floor, 1], [-1, 1], [floor, -1]])
        traps(() => cabi_realloc(old, len, 1, 64));
      // A refused request changes nothing.
      assert.deepEqual([s.word(CURSOR), s.word(STATE)], [floor, IMPORTING]);
      assert.ok(s.read(p, n).includes("key"));
      const a = cabi_realloc(0, 0, 1, 3);
      assert.equal(a, floor);
      new Uint8Array(s.w.memory.buffer, a, 3).set([97, 98, 99]);
      assert.equal(cabi_realloc(a, 3, 1, 5), a);
      cabi_realloc(0, 0, 8, 8);
      const b = cabi_realloc(a, 5, 1, 9);
      assert.notEqual(b, a);
      assert.equal(s.read(b, 3), "abc");
      traps(() => cabi_realloc(b, 10, 1, 12));
      s.store(ret, b);
      s.store(ret + 4, 3);
    },
  });
  assert.equal(s.string("values", "key"), "abcabcabc");
  assert.equal(calls, 3);
}

// A refused resize of the last block keeps it allocated, whether the new size
// overflows or the alignment is invalid. imports.py covers a refused growth.
{
  let calls = 0;
  const s = start({
    now: () => {
      calls++;
      const { cabi_realloc } = s.w;
      for (const [align, size] of [[1, -1], [8, -1], [3, 16], [0, 16]]) {
        const a = cabi_realloc(0, 0, 1, 8);
        new Uint8Array(s.w.memory.buffer, a, 8).fill(0xa5);
        const [cursor, pages] = [s.word(CURSOR), s.word(PAGES)];
        traps(() => cabi_realloc(a, 8, align, size));
        assert.deepEqual([s.word(CURSOR), s.word(PAGES), s.word(STATE)], [cursor, pages, IMPORTING]);
        const b = cabi_realloc(0, 0, 1, 8);
        assert.ok(b >= a + 8, `${b} overlaps ${a}`);
        new Uint8Array(s.w.memory.buffer, b, 8).fill(0);
        assert.ok(new Uint8Array(s.w.memory.buffer, a, 8).every(x => x === 0xa5));
      }
      // Shrinking and freeing the last block still move the cursor back.
      const a = cabi_realloc(0, 0, 1, 8);
      assert.equal(cabi_realloc(a, 8, 1, 3), a);
      assert.equal(s.word(CURSOR), a + 3);
      cabi_realloc(a, 3, 1, 0);
      assert.equal(s.word(CURSOR), a);
      return 1n;
    },
  });
  assert.equal(s.w.clock(), 1n);
  assert.equal(calls, 1);
  s.idle();
}

// M4, M5. Only the export that returned, with the address it returned, ends
// the lifetime of a result.
{
  const s = start();
  const result = s.w.twice(...s.put("ab"));
  const cursor = s.word(CURSOR);
  for (const f of [
    () => s.w.cabi_post_relay(0), () => s.w.cabi_post_relay(result), () => s.w.cabi_post_values(result),
    () => s.w.cabi_post_twice(0), () => s.w.cabi_post_twice(result + 4), () => s.w.cabi_post_twice(-1),
  ]) {
    traps(f);
    assert.deepEqual([s.word(STATE), s.word(CURSOR)], [RETURNED, cursor]);
    assert.equal(s.text(result), "abab");
  }
  s.w.cabi_post_twice(result);
  s.idle();
  const other = s.w.relay(...s.list(outer), 1n);
  traps(() => s.w.cabi_post_twice(other));
  s.w.cabi_post_relay(other);
  traps(() => s.w.cabi_post_relay(other));
  s.idle();
}

// M8. The exported allocator is closed after a result until post-return.
{
  const s = start();
  const result = s.w.twice(...s.put("ab"));
  assert.equal(s.word(STATE), RETURNED);
  traps(() => s.w.cabi_realloc(0, 0, 1, 1));
  traps(() => s.w.cabi_realloc(result, 8, 4, 16));
  traps(() => s.w.clock());
  assert.equal(s.text(result), "abab");
  s.w.cabi_post_twice(result);
  traps(() => s.w.cabi_post_twice(result));
  s.idle();
  for (const args of [[0, 0, 0, 1], [0, 0, 3, 1], [0, 0, 1, -1], [32, 4, 1, 8], [ARENA - 1, 1, 1, 2]]) {
    traps(() => s.w.cabi_realloc(...args));
  }
  assert.equal(s.w.clock(), 42n);
}

// M5. No export, post-return included, can be entered from an import. The
// refusal happens before the body runs, so a caught one does no harm.
{
  let depth = 0;
  const s = start({
    now: () => {
      assert.equal(++depth, 1);
      for (const f of [() => s.w.clock(), () => s.w.fail(1n), () => s.w.twice(ARENA, 0), () => s.w.cabi_post_twice(ARENA)]) traps(f);
      return 7n;
    },
  });
  assert.equal(s.w.clock(), 7n);
  s.idle();
}
// An uncaught trap or exception in an import ends the outer call. The Core
// guest runs no code while it unwinds, so it stays in state 2. Its exports and
// post-return are closed. cabi_realloc is not, because the guest cannot tell
// this state from an import that still runs. Only the component host closes
// the whole instance, which imports.py checks.
const closed = s => {
  assert.equal(s.word(STATE), IMPORTING);
  for (const f of [() => s.w.clock(), () => s.w.twice(ARENA, 0), () => s.w.cabi_post_twice(ARENA)]) traps(f);
  assert.equal(s.w.cabi_realloc(0, 0, 1, 1), s.word(FLOOR));
  assert.equal(s.word(STATE), IMPORTING);
};
{
  const s = start({ now: () => s.w.clock() });
  traps(() => s.w.clock());
  closed(s);
}
{
  const s = start({ now: () => { throw new TypeError("host"); } });
  assert.throws(() => s.w.clock(), TypeError);
  closed(s);
}
// After a trap in guest code the Core guest closes every entry by itself.
{
  const s = start();
  assert.equal(s.w.fail(1n), 42n);
  traps(() => s.w.fail(0n));
  assert.equal(s.word(STATE), RUNNING);
  traps(() => s.w.fail(1n));
  traps(() => s.w.cabi_realloc(0, 0, 1, 1));
}

// Import results get the same validation as export parameters.
for (const [p, n] of [[ARENA - 1, 1], [64, 4], [65536 * 4, 1], [ARENA, -1]]) {
  const s = start({ get: (_p, _n, ret) => { s.store(ret, p); s.store(ret + 4, n); } });
  traps(() => s.string("both", "k"));
}
{
  const s = start({
    get: (_p, _n, ret) => {
      s.reply(ret, "a");
      new Uint8Array(s.w.memory.buffer)[s.word(ret)] = 0xff;
    },
  });
  traps(() => s.string("both", "k"));
}
// Every nonzero value of a flat result is true (#675).
for (const n of [2, 256, -1]) assert.equal(start({ mix: () => n }).w.mix(1, 65, 0, 0, 0n), 1);
