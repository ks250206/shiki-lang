// Generated Shiki library. Fetch url with your own policy and pass its bytes.
const scalars = {
  bool: { kind: "bool", size: 1, align: 1, data: "Uint8" },
  char: { kind: "char", size: 4, align: 4, data: "Uint32" },
  f32: { kind: "f32", size: 4, align: 4, data: "Float32", array: Float32Array },
  f64: { kind: "f64", size: 8, align: 8, data: "Float64", array: Float64Array },
  string: { kind: "string", size: 8, align: 4 },
};
for (const size of [1, 2, 4, 8]) {
  for (const signed of [false, true]) {
    const kind = (signed ? "s" : "u") + size * 8;
    const data = (size === 8 ? "Big" : "") + (signed ? "Int" : "Uint") + size * 8;
    scalars[kind] = { kind, size, align: size, data, array: globalThis[data + "Array"] };
  }
}
const type = id => typeof id === "string" ? scalars[id] : schema.types[id];
const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

function invalid(kind) {
  throw new TypeError("expected " + kind);
}

function object(value, keys) {
  if (value === null || typeof value !== "object" || Array.isArray(value)
      || Object.keys(value).length !== keys.length || !keys.every(k => Object.hasOwn(value, k))) {
    invalid("fields " + keys.join(", "));
  }
}

function extent(n, stride) {
  const bytes = n * stride;
  if (!Number.isSafeInteger(bytes) || bytes < 0 || bytes > 0x7fffffff) {
    throw new RangeError("list too large for wasm32");
  }
  return bytes;
}

// Read user properties once and copy all views before entering the guest.
// No getter can swap a value or invalidate allocations during lowering.
function snapshot(t, v) {
  switch (t.kind) {
    case "bool": if (typeof v === "boolean") return Number(v); break;
    case "s8": case "s16": case "s32": case "u8": case "u16": case "u32":
      if (Number.isInteger(v) && new t.array([v])[0] === v) return v;
      break;
    case "u64": if (typeof v === "bigint" && BigInt.asUintN(64, v) === v) return v; break;
    case "s64": if (typeof v === "bigint" && BigInt.asIntN(64, v) === v) return v; break;
    case "f32": case "f64": if (typeof v === "number") return v; break;
    case "string": if (typeof v === "string" && v.isWellFormed()) return encoder.encode(v); break;
    case "char":
      if (typeof v === "string" && v.isWellFormed() && v.length > 0
          && String.fromCodePoint(v.codePointAt(0)) === v) return v.codePointAt(0);
      break;
    case "record":
      object(v, t.names);
      return t.fields.map(([, id], i) => snapshot(type(id), v[t.names[i]]));
    case "tuple":
      if (!Array.isArray(v) || v.length !== t.fields.length) break;
      return t.fields.map(([, id], i) => snapshot(type(id), v[i]));
    case "list": {
      const element = type(t.element);
      if (element.array) {
        if (!ArrayBuffer.isView(v) || !(v instanceof element.array)) break;
        return new element.array(v);
      }
      if (!Array.isArray(v)) break;
      const length = v.length;
      extent(length, element.size);
      return Array.from({ length }, (_, i) => snapshot(element, v[i]));
    }
    default: {
      if (t.kind === "option" && v === null) return [0];
      const tag = v?.tag;
      const index = t.cases.findIndex(([label]) => label === tag);
      if (index < 0 || (t.kind === "option" && index === 0)) break;
      const payload = t.cases[index][1];
      object(v, payload === null ? ["tag"] : ["tag", "value"]);
      return payload === null ? [index] : [index, snapshot(type(payload), v.value)];
    }
  }
  invalid(t.kind);
}

// The canonical ABI joins dissimilar variant payload slots by reinterpreting
// float bits, then widening integer slots as necessary.
const bits = new DataView(new ArrayBuffer(8));
function put(flat, value, source) {
  const target = flat.slots[flat.args.length];
  if (source === "f32" && target !== "f32") {
    bits.setFloat32(0, value);
    value = bits.getUint32(0);
  } else if (source === "f64" && target !== "f64") {
    bits.setFloat64(0, value);
    value = bits.getBigInt64(0);
  }
  flat.args.push(target === "i64" ? BigInt(value) : value);
}

function allocate(wasm, align, bytes) {
  return wasm.cabi_realloc(0, 0, align, bytes) >>> 0;
}

// A null address denotes a flattened parameter. Lists, indirect parameters
// and their children always use canonical in-memory layouts.
function lower(wasm, flat, t, v, address) {
  const inline = address === null;
  const at = offset => inline ? null : address + offset;
  switch (t.kind) {
    case "string": case "list": {
      const element = t.kind === "string" ? null : type(t.element);
      const size = extent(v.length, element?.size ?? 1);
      const pointer = allocate(wasm, element?.align ?? 1, size);
      if (element === null || element.array) {
        new Uint8Array(wasm.memory.buffer, pointer, size)
          .set(new Uint8Array(v.buffer, v.byteOffset, size));
      } else {
        v.forEach((item, i) => lower(wasm, flat, element, item, pointer + i * element.size));
      }
      if (inline) {
        put(flat, pointer);
        put(flat, v.length);
      } else {
        // Any nested allocation can grow memory and detach an earlier view.
        const memory = new DataView(wasm.memory.buffer);
        memory.setUint32(address, pointer, true);
        memory.setUint32(address + 4, v.length, true);
      }
      return;
    }
    case "tuple": case "record":
      t.fields.forEach(([offset, id], i) => lower(wasm, flat, type(id), v[i], at(offset)));
      return;
    case "variant": case "option": case "result": {
      const [tag, payload] = v;
      const end = flat.args.length + t.width;
      if (inline) put(flat, tag);
      else new DataView(wasm.memory.buffer)["setUint" + (8 * t.tagBytes)](address, tag, true);
      const id = t.cases[tag][1];
      if (id !== null) lower(wasm, flat, type(id), payload, at(t.payload));
      if (inline) while (flat.args.length < end) put(flat, 0);
      return;
    }
    default:
      if (inline) put(flat, v, t.kind);
      else new DataView(wasm.memory.buffer)["set" + t.data](address, v, true);
  }
}

function lift(memory, t, address, direct) {
  const at = offset => address === null ? null : address + offset;
  switch (t.kind) {
    case "string": case "list": {
      const pointer = memory.getUint32(address, true);
      const length = memory.getUint32(address + 4, true);
      if (t.kind === "string") return decoder.decode(new Uint8Array(memory.buffer, pointer, length));
      const element = type(t.element);
      if (element.array) return new element.array(memory.buffer, pointer, length).slice();
      return Array.from({ length }, (_, i) => lift(memory, element, pointer + i * element.size));
    }
    case "record": case "tuple": {
      const fields = t.fields.map(([offset, id]) => lift(memory, type(id), at(offset), direct));
      if (t.kind === "tuple") return fields;
      return Object.fromEntries(t.names.map((name, i) => [name, fields[i]]));
    }
    case "variant": case "option": case "result": {
      const index = address === null ? direct : memory["getUint" + (8 * t.tagBytes)](address, true);
      if (t.kind === "option" && index === 0) return null;
      const [tag, id] = t.cases[index];
      return id === null ? { tag } : { tag, value: lift(memory, type(id), at(t.payload)) };
    }
    default: {
      const v = address === null ? direct : memory["get" + t.data](address, true);
      if (t.kind === "u64") return BigInt.asUintN(64, v);
      if (t.kind === "u32") return v >>> 0;
      if (t.kind === "bool") return Boolean(v);
      if (t.kind === "char") return String.fromCodePoint(v);
      return v;
    }
  }
}

function invoke(wasm, f, args) {
  const flat = { args: [], slots: f.slots };
  const area = f.area && allocate(wasm, f.area.align, f.area.size);
  f.fields.forEach(([offset, id], i) => {
    lower(wasm, flat, type(id), args[i], area === null ? null : area + offset);
  });
  const raw = f.area ? wasm[f.name](area) : wasm[f.name](...flat.args);
  if (f.result === null) return;
  try {
    return lift(new DataView(wasm.memory.buffer), type(f.result), f.retptr ? raw >>> 0 : null, raw);
  } finally {
    wasm["cabi_post_" + f.name]?.(raw);
  }
}

export function instantiate(bytes) {
  const module = new WebAssembly.Module(bytes);
  const fresh = () => new WebAssembly.Instance(module, {}).exports;
  let wasm = fresh();
  const library = Object.create(null);
  for (const f of schema.functions) {
    library[f.key] = (...args) => {
      if (args.length !== f.fields.length) throw new TypeError("wrong argument count");
      const values = f.fields.map(([, id], i) => snapshot(type(id), args[i]));
      try {
        return invoke(wasm, f, values);
      } catch (err) {
        // A trap can leave the Wasm stack and return area in use.
        wasm = fresh();
        throw err;
      }
    };
  }
  return Object.freeze(library);
}
