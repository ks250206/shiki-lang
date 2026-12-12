// Generated Shiki library. Fetch url with your own policy and pass its bytes.
const lists = {
  "list<s64>": BigInt64Array,
  "list<f64>": Float64Array,
  "list<f32>": Float32Array,
};
const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

function check(type, value) {
  switch (type) {
    case "bool": if (typeof value === "boolean") return; break;
    case "s64": if (typeof value === "bigint" && BigInt.asIntN(64, value) === value) return; break;
    case "f32": case "f64": if (typeof value === "number") return; break;
    case "string": if (typeof value === "string" && value.isWellFormed()) return; break;
    default: if (ArrayBuffer.isView(value) && value instanceof lists[type]) return;
  }
  throw new TypeError("expected " + type);
}

function lower(wasm, type, value) {
  if (type !== "string" && !lists[type]) return [value];
  // Snapshot an ordinary typed array before deriving its canonical extent,
  // including for subclasses and views over resizable buffers.
  const data = type === "string" ? encoder.encode(value) : new lists[type](value);
  if (data.byteLength > 0x7fffffff) throw new RangeError("list too large for wasm32");
  const ptr = wasm.cabi_realloc(0, 0, data.BYTES_PER_ELEMENT, data.byteLength);
  new Uint8Array(wasm.memory.buffer, ptr, data.byteLength)
    .set(new Uint8Array(data.buffer, data.byteOffset, data.byteLength));
  return [ptr, data.length];
}

function lift(wasm, name, type, value) {
  if (type === "bool") return Boolean(value);
  if (type !== "string" && !lists[type]) return value;
  const buffer = wasm.memory.buffer;
  const [ptr, len] = new Uint32Array(buffer, value, 2);
  try {
    return type === "string" ? decoder.decode(new Uint8Array(buffer, ptr, len))
      : new lists[type](buffer, ptr, len).slice();
  } finally {
    wasm["cabi_post_" + name](value);
  }
}

export function instantiate(bytes) {
  const module = new WebAssembly.Module(bytes);
  const fresh = () => new WebAssembly.Instance(module, {}).exports;
  let wasm = fresh();
  const library = Object.create(null);
  for (const [key, [name, params, result]] of Object.entries(api)) {
    library[key] = (...args) => {
      if (args.length !== params.length) throw new TypeError("wrong argument count");
      params.forEach((type, i) => check(type, args[i]));
      try {
        const flat = params.flatMap((type, i) => lower(wasm, type, args[i]));
        return lift(wasm, name, result, wasm[name](...flat));
      } catch (err) {
        // A trap can leave the Wasm stack and return area in use.
        wasm = fresh();
        throw err;
      }
    };
  }
  return Object.freeze(library);
}
