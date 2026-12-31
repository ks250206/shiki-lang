// Typed data codecs (ADR 0172): codec.rs over the shape literals of
// schema.rs. A data error becomes Err(message) with the interpreter's
// text and position; a trap in a custom function propagates.
const CODEC_MAX_BYTES = 16 << 20;
const CODEC_MAX_VALUES = 1 << 20;
const CODEC_MAX_IGNORED_DEPTH = 64;
class CodecData {
  constructor(message) { this.message = message; }
}
function dataError(message) { throw new CodecData(message); }
// Named shapes (ADR 0204, ADR 0205): recursive types and the types of
// generic conversions, built on first use from the module's table.
const CODEC_MAX_RECURSION = 128;
const codecShapes = new Map();
let codecDepth = 0;
function codecNamed(name) {
  let shape = codecShapes.get(name);
  if (shape === undefined) {
    shape = codecNamedShape(name);
    if (shape === undefined) throw new Error("no data shape for " + name);
    codecShapes.set(name, shape);
  }
  return shape;
}
// One level of a recursive value: untrusted input cannot exhaust the stack.
function codecNested(shape, run) {
  if (codecDepth >= CODEC_MAX_RECURSION) dataError("recursive values nest deeper than " + CODEC_MAX_RECURSION + " levels");
  codecDepth++;
  try { return run(codecNamed(shape.name)); } finally { codecDepth--; }
}
// UTF-8 byte order, which is code point order.
function codeOrder(a, b) {
  const n = Math.min(a.length, b.length);
  for (let i = 0; i < n; i++) {
    let x = a.charCodeAt(i), y = b.charCodeAt(i);
    if (x === y) continue;
    if (x >= 0xd800 && y >= 0xd800) {
      x = x >= 0xe000 ? x - 0x800 : x + 0x2000;
      y = y >= 0xe000 ? y - 0x800 : y + 0x2000;
    }
    return x - y;
  }
  return a.length - b.length;
}
const utf8Size = s => /^[\0-\x7f]*$/u.test(s) ? s.length : utf8Length(s, 0, s.length);
// Rust's `{:?}` of a string: escapes, and \u{..} for characters that are
// not printable or extend a grapheme.
function rustDebug(text) {
  let out = '"';
  for (const c of text) {
    const n = c.codePointAt(0);
    if (c === '"' || c === "\\") out += "\\" + c;
    else if (c === "\n") out += "\\n";
    else if (c === "\r") out += "\\r";
    else if (c === "\t") out += "\\t";
    else if (c === "\0") out += "\\0";
    else if (c !== " " && /[\p{Cc}\p{Cf}\p{Cs}\p{Co}\p{Cn}\p{Zl}\p{Zp}\p{Zs}\p{Grapheme_Extend}]/u.test(c))
      out += "\\u{" + n.toString(16) + "}";
    else out += c;
  }
  return out + '"';
}
function unknownKey(kind, key) {
  return "unknown " + kind + " " + rustDebug(Array.from(key).slice(0, 64).join(""));
}
// Rust's `{:?}` of an F64, as JSON numbers are written.
function debugFloat(x) {
  if (x === 0) return Object.is(x, -0) ? "-0.0" : "0.0";
  const abs = Math.abs(x);
  if (abs >= 1e16 || abs < 1e-4) {
    const text = shortest(abs);
    let digits, exponent;
    if (text.includes("e")) {
      const [m, e] = text.split("e");
      digits = m.replace(".", "");
      exponent = Number(e);
    } else {
      const [whole, fraction = ""] = text.split(".");
      const all = (whole + fraction).replace(/^0+/u, "");
      exponent = whole === "0" ? -(fraction.length - fraction.replace(/^0+/u, "").length) - 1 : whole.length - 1;
      digits = all;
    }
    digits = digits.replace(/0+$/u, "") || "0";
    return (x < 0 ? "-" : "") + digits[0] + (digits.length > 1 ? "." + digits.slice(1) : "") + "e" + exponent;
  }
  const text = numberText(x);
  return text.includes(".") ? text : text + ".0";
}
// Lookup tables of a shape literal, made once.
function prepared(shape) {
  if (typeof shape === "string" || shape.ready) return shape;
  shape.ready = true;
  // @with ~{k:"record" ~{k:"variants"
  if (shape.k === "record") {
    shape.shapes = new Map(shape.fields);
    shape.names = shape.fields.map(([name]) => name);
    shape.jsonKeys = new Map(shape.json);
    shape.serdeKeys = new Map(shape.serde);
    shape.csvKeys = new Map(shape.csv);
    shape.jsonDefaults = new Map(shape.jsonDefault);
    shape.serdeDefaults = new Map(shape.serdeDefault);
    shape.skipped = new Set(shape.skip);
    shape.skippedNone = new Set(shape.skipIfNone);
    shape.flattened = new Set(shape.flatten);
    const lookup = keys => {
      const table = new Map();
      for (const f of shape.order) {
        if (shape.skipped.has(f) || shape.flattened.has(f)) continue;
        if (keys.has(f)) table.set(keys.get(f), f);
      }
      return table;
    };
    shape.lookups = { json: lookup(shape.jsonKeys), serde: lookup(shape.serdeKeys), csv: lookup(shape.csvKeys) };
    shape.renamed = shape.jsonKeys.size > 0;
    shape.simple = !shape.skip.length && !shape.skipIfNone.length && !shape.flatten.length;
    shape.lexicalOrder = shape.renamed && shape.simple
      ? [...shape.order].sort((a, b) => codeOrder(shape.jsonKeys.get(a) ?? a, shape.jsonKeys.get(b) ?? b)) : [];
  } else if (shape.k === "variants") {
    shape.tagShapes = new Map(shape.tags.map(([tag, , fields]) => [tag, fields]));
    shape.tagKeys = new Map(shape.tags.map(([tag, key]) => [tag, key]));
  }
  return shape;
}
const wireKey = (shape, field, format = "json") =>
  (format === "json" ? shape.jsonKeys : format === "csv" ? shape.csvKeys : shape.serdeKeys).get(field) ?? field;
function allowsUnknown(shape, lenient) {
  return shape.unknown === "allow" || (shape.unknown === "default" && lenient);
}
// Wire::field_for: a direct field by its external key.
function fieldFor(shape, key, format = "json") {
  const name = shape.lookups[format].get(key);
  if (name !== undefined) return name;
  if (shape.skipped.has(key) || shape.flattened.has(key)) return undefined;
  const renamed = (format === "json" ? shape.jsonKeys : format === "csv" ? shape.csvKeys : shape.serdeKeys).has(key);
  return renamed || !shape.shapes.has(key) ? undefined : key;
}
const declaredOrder = shape => shape.order.length === shape.fields.length ? shape.order : shape.names;
function collectFlatKeys(shape, format, out) {
  let map = false;
  for (const field of declaredOrder(shape)) {
    if (shape.skipped.has(field)) continue;
    if (shape.flattened.has(field)) {
      const inner = prepared(shape.shapes.get(field));
      if (inner.k === "record") { if (collectFlatKeys(inner, format, out)) map = true; }
      else if (inner.k === "map") map = true;
    } else out.push(wireKey(shape, field, format));
  }
  return map;
}
function fallbackValue(vm, fallback) {
  if ("lit" in fallback) return fallback.lit;
  if (fallback.empty) return array([], vm.span);
  if (fallback.none) return variant("None", [], vm.span);
  if (fallback.some) return variant("Some", [fallbackValue(vm, fallback.some)], vm.span);
  // @with ~{trait:
  if (fallback.trait !== undefined) return staticCall(vm.ctx, vm.span, fallback.trait, "@default");
  return share(fallback.fn(vm.ctx));
}
// A custom (de)serializer's value is stored inside the decoded data or
// written out; drop its ownership mark (ADR 0171) so that a later update
// through a copy never reaches it.
function customResult(out, result, failure) {
  if (!result) return share(out);
  if (out.tag === "Ok") return share(out.fields[0]);
  return dataError(typeof out.fields[0] === "string" ? out.fields[0] : failure);
}
function quantityValue(shape, si) {
  if (!Number.isFinite(si)) dataError("expected finite quantity value");
  return { unit: shape.unit, value: si };
}

class JsonWriter {
  constructor() { this.text = ""; this.bytes = 0; }
  push(piece) {
    this.text += piece;
    this.bytes += utf8Size(piece);
    if (this.bytes > CODEC_MAX_BYTES) dataError("output exceeds 16 MiB");
  }
  quote(text) {
    if (text.length > CODEC_MAX_BYTES / 3 && utf8Size(text) > CODEC_MAX_BYTES) dataError("output exceeds 16 MiB");
    this.push('"' + text.replace(/["\\\0-\x1f]/gu, c =>
      c === '"' ? '\\"' : c === "\\" ? "\\\\" : c === "\n" ? "\\n" : c === "\r" ? "\\r" : c === "\t" ? "\\t"
        : "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0")) + '"');
  }
}
function scalarJson(value, w) {
  if (typeof value === "bigint") w.push(String(value));
  else if (typeof value === "boolean") w.push(String(value));
  else if (typeof value === "number" && Number.isFinite(value)) w.push(debugFloat(value));
  else dataError("expected finite number or boolean");
}
function writeFields(vm, shapes, values, w, declared) {
  w.push("[");
  shapes.forEach((shape, i) => {
    if (i > 0) w.push(",");
    writeJson(vm, shape, values[i], w, declared);
  });
  w.push("]");
}
function chargeBytes(total, add) {
  total.bytes += add;
  if (total.bytes > CODEC_MAX_BYTES) dataError("output exceeds 16 MiB");
}
function recordEntries(vm, shape, values, declared, seen, entries, total) {
  for (const field of declaredOrder(shape)) {
    if (shape.skipped.has(field)) continue;
    const value = values[field];
    if (shape.skippedNone.has(field) && value.tag === "None") continue;
    if (shape.flattened.has(field)) {
      const inner = prepared(shape.shapes.get(field));
      if (inner.k === "record") recordEntries(vm, inner, value.fields, declared, seen, entries, total);
      else {
        for (const key of [...value.keys()].sort(codeOrder)) {
          if (seen.has(key)) dataError("flattened map key " + rustDebug(key) + " collides with struct field");
          seen.add(key);
          chargeBytes(total, utf8Size(key) + 3 + (entries.length ? 1 : 0));
          const buffer = new JsonWriter();
          writeJson(vm, inner.t, value.get(key), buffer, declared);
          chargeBytes(total, buffer.bytes);
          entries.push([key, buffer]);
        }
      }
      continue;
    }
    const key = wireKey(shape, field);
    if (seen.has(key)) dataError("flattened key " + rustDebug(key) + " collides with struct field");
    seen.add(key);
    chargeBytes(total, utf8Size(key) + 3 + (entries.length ? 1 : 0));
    const buffer = new JsonWriter();
    writeJson(vm, shape.shapes.get(field), value, buffer, declared);
    chargeBytes(total, buffer.bytes);
    entries.push([key, buffer]);
  }
}
function writeEntries(entries, w, declared) {
  if (!declared) entries.sort((a, b) => codeOrder(a[0], b[0]));
  w.push("{");
  entries.forEach(([key, buffer], i) => {
    if (i > 0) w.push(",");
    w.quote(key);
    w.push(":" + buffer.text);
  });
  w.push("}");
}
function writeJson(vm, shape, value, w, declared) {
  if (shape.k === "ref") return codecNested(shape, s => writeJson(vm, s, value, w, declared));
  shape = prepared(shape);
  switch (shape) {
    case "Text": case "Char": return w.quote(value);
    case "Bool": case "Int": case "Float": return scalarJson(value, w);
  }
  switch (shape.k) {
    // @with ~{k:"quantity"
    case "quantity": {
      const si = value.value;
      if (!Number.isFinite(si)) dataError("expected finite quantity value");
      if (shape.fixed) {
        const v = (si - shape.fixed[1]) / shape.fixed[0];
        if (!Number.isFinite(v)) dataError("expected finite quantity value");
        return w.push(debugFloat(v));
      }
      if (declared) {
        w.push('{"value":' + debugFloat(si) + ',"unit":');
        w.quote(shape.symbol);
      } else {
        w.push('{"unit":');
        w.quote(shape.symbol);
        w.push(',"value":' + debugFloat(si));
      }
      return w.push("}");
    }
    // @with ~{k:"custom"
    case "custom": {
      const out = shape.encode(vm.ctx, share(value));
      return writeJson(vm, shape.t, customResult(out, shape.encodeResult, "custom serialize failed"), w, declared);
    }
    case "maybe":
      if (value.fields.length) return writeJson(vm, shape.t, value.fields[0], w, declared);
      return w.push("null");
    case "array":
      w.push("[");
      value.forEach((item, i) => {
        if (i > 0) w.push(",");
        writeJson(vm, shape.t, item, w, declared);
      });
      return w.push("]");
    // @with ~{k:"map"
    case "map":
      w.push("{");
      [...value.keys()].sort(codeOrder).forEach((key, i) => {
        if (i > 0) w.push(",");
        w.quote(key);
        w.push(":");
        writeJson(vm, shape.t, value.get(key), w, declared);
      });
      return w.push("}");
    // @with ~{k:"tuple"
    case "tuple": return writeFields(vm, shape.ts, value.fields, w, declared);
    // @with ~{k:"enumSet"
    case "enumSet": {
      w.push("[");
      let first = true;
      shape.keys.forEach((key, i) => {
        if (!((value.bits >> BigInt(i)) & 1n)) return;
        if (!first) w.push(",");
        first = false;
        w.quote(key);
      });
      return w.push("]");
    }
    // @with ~{k:"enumMap"
    case "enumMap":
      w.push("{");
      shape.keys.forEach((key, i) => {
        if (i > 0) w.push(",");
        w.quote(key);
        w.push(":");
        writeJson(vm, shape.t, value.values[i], w, declared);
      });
      return w.push("}");
    // @with ~{k:"record"
    case "record": {
      const values = value.fields;
      if (shape.simple) {
        const full = declared && shape.order.length === shape.fields.length;
        let fields;
        if (!shape.renamed && !full) fields = shape.names;
        else if (full) fields = shape.order;
        else if (shape.lexicalOrder.length && shape.lexicalOrder.length === shape.fields.length) fields = shape.lexicalOrder;
        else fields = shape.renamed ? [...shape.names].sort((a, b) => codeOrder(wireKey(shape, a), wireKey(shape, b))) : shape.names;
        w.push("{");
        fields.forEach((field, i) => {
          if (i > 0) w.push(",");
          w.quote(wireKey(shape, field));
          w.push(":");
          writeJson(vm, shape.shapes.get(field), values[field], w, declared);
        });
        return w.push("}");
      }
      const entries = [], total = { bytes: w.bytes };
      chargeBytes(total, 2);
      recordEntries(vm, shape, values, declared, new Set(), entries, total);
      return writeEntries(entries, w, declared);
    }
    // @with ~{k:"variants"
    case "variants": {
      const tag = value.tag, values = value.fields, key = shape.tagKeys.get(tag), fields = shape.tagShapes.get(tag);
      const tagging = shape.tagging;
      if (tagging === "external") {
        if (shape.unitAsString && !values.length) return w.quote(key);
        w.push("{");
        w.quote(key);
        w.push(":");
        writeFields(vm, fields, values, w, declared);
        return w.push("}");
      }
      if (tagging === "untagged") {
        if (!values.length) return shape.unitAsString ? w.quote(key) : w.push("null");
        if (values.length === 1) return writeJson(vm, fields[0], values[0], w, declared);
        return writeFields(vm, fields, values, w, declared);
      }
      const tagValue = new JsonWriter();
      tagValue.quote(key);
      if (tagging.internal !== undefined) {
        const tagKey = tagging.internal, total = { bytes: w.bytes };
        chargeBytes(total, utf8Size(tagKey) + tagValue.bytes + 5);
        const seen = new Set([tagKey]), entries = [[tagKey, tagValue]];
        if (values.length) {
          const payload = prepared(fields[0]);
          if (payload.k === "record") recordEntries(vm, payload, values[0].fields, declared, seen, entries, total);
          else {
            for (const k of [...values[0].keys()].sort(codeOrder)) {
              if (seen.has(k)) dataError("map key " + rustDebug(k) + " collides with enum tag " + rustDebug(tagKey));
              seen.add(k);
              chargeBytes(total, utf8Size(k) + 4);
              const buffer = new JsonWriter();
              writeJson(vm, payload.t, values[0].get(k), buffer, declared);
              chargeBytes(total, buffer.bytes);
              entries.push([k, buffer]);
            }
          }
        }
        return writeEntries(entries, w, declared);
      }
      const [tagKey, contentKey] = tagging.adjacent;
      const entries = [[tagKey, tagValue]];
      if (values.length) {
        const content = new JsonWriter();
        if (values.length === 1) writeJson(vm, fields[0], values[0], content, declared);
        else writeFields(vm, fields, values, content, declared);
        entries.push([contentKey, content]);
      }
      return writeEntries(entries, w, declared);
    }
  }
}

class JsonReader {
  constructor(text, at, end, remaining, requireAll, lenient) {
    Object.assign(this, { text, at, end, remaining, requireAll, lenient });
  }
  count() {
    if (this.remaining === 0) dataError("too many values");
    this.remaining--;
  }
  peek() { return this.at < this.end ? this.text[this.at] : undefined; }
  eat(token) {
    if (this.at + token.length <= this.end && this.text.startsWith(token, this.at)) {
      this.at += token.length;
      return true;
    }
    return false;
  }
  next() {
    if (this.at >= this.end) dataError("unexpected end of input");
    const c = String.fromCodePoint(this.text.codePointAt(this.at));
    this.at += c.length;
    return c;
  }
  space() {
    while (this.at < this.end) {
      const c = this.text.charCodeAt(this.at);
      if (c !== 32 && c !== 10 && c !== 13 && c !== 9) break;
      this.at++;
    }
  }
  expect(token) {
    this.space();
    if (!this.eat(token)) dataError("expected '" + token + "'");
  }
  hex() {
    let n = 0;
    for (let k = 0; k < 4; k++) {
      const c = this.next();
      if (!/^[0-9a-fA-F]$/u.test(c)) dataError("invalid unicode escape");
      n = n * 16 + parseInt(c, 16);
    }
    return n;
  }
  quoted() {
    this.expect('"');
    const { text, end } = this;
    for (let i = this.at; i < end; i++) {
      const b = text.charCodeAt(i);
      if (b === 34) {
        const slice = text.slice(this.at, i);
        this.at = i + 1;
        return slice;
      }
      if (b === 92) {
        let s = text.slice(this.at, i);
        this.at = i;
        for (;;) {
          let j = this.at;
          while (j < end) {
            const c = text.charCodeAt(j);
            if (c === 34 || c === 92 || c < 0x20) break;
            j++;
          }
          if (j > this.at) { s += text.slice(this.at, j); this.at = j; }
          const c = this.next();
          if (c === '"') return s;
          if (c === "\\") {
            const e = this.next();
            switch (e) {
              case '"': case "\\": case "/": s += e; break;
              case "b": s += "\b"; break;
              case "f": s += "\f"; break;
              case "n": s += "\n"; break;
              case "r": s += "\r"; break;
              case "t": s += "\t"; break;
              case "u": {
                let n = this.hex();
                if (n >= 0xd800 && n <= 0xdbff) {
                  if (!this.eat("\\") || !this.eat("u")) dataError("missing low surrogate");
                  const low = this.hex();
                  if (low < 0xdc00 || low > 0xdfff) dataError("invalid low surrogate");
                  n = 0x10000 + (n - 0xd800) * 1024 + (low - 0xdc00);
                }
                if (n >= 0xdc00 && n <= 0xdfff) dataError("invalid unicode scalar");
                s += String.fromCodePoint(n);
                break;
              }
              default: dataError("invalid string escape");
            }
          } else if (c.charCodeAt(0) < 0x20) dataError("unescaped control character");
          else s += c;
        }
      }
      if (b < 0x20) {
        this.at = i + 1;
        dataError("unescaped control character");
      }
    }
    this.at = end;
    dataError("unexpected end of input");
  }
  digits() {
    let i = this.at;
    while (i < this.end) {
      const c = this.text.charCodeAt(i);
      if (c < 48 || c > 57) break;
      i++;
    }
    if (i === this.at) dataError("expected decimal digits");
    this.at = i;
  }
  number() {
    const start = this.at;
    this.eat("-");
    if (!this.eat("0")) this.digits();
    if (this.eat(".")) this.digits();
    if (this.eat("e") || this.eat("E")) {
      if (!this.eat("-")) this.eat("+");
      this.digits();
    }
    return this.text.slice(start, this.at);
  }
  // Validate and discard one value under an unknown key.
  skip() {
    const closers = [];
    for (;;) {
      this.count();
      this.space();
      const c = this.peek();
      let open;
      if (c === "{") open = "}";
      else if (c === "[") open = "]";
      else if (c === '"') this.quoted();
      else if (c === "-" || (c >= "0" && c <= "9")) this.number();
      else if (!["true", "false", "null"].some(word => this.eat(word))) dataError("expected JSON value");
      if (open !== undefined) {
        if (closers.length === CODEC_MAX_IGNORED_DEPTH) dataError("ignored value nests too deeply");
        this.at++;
        this.space();
        if (!this.eat(open)) {
          closers.push(open);
          if (open === "}") {
            this.quoted();
            this.expect(":");
          }
          continue;
        }
      }
      for (;;) {
        if (!closers.length) return;
        const closer = closers.at(-1);
        this.space();
        if (this.eat(closer)) {
          closers.pop();
          continue;
        }
        this.expect(",");
        if (closer === "}") {
          this.quoted();
          this.expect(":");
        }
        break;
      }
    }
  }
  // @with ~{k:"record" ~{k:"variants"
  scanObject() {
    this.expect("{");
    this.space();
    const entries = [], seen = new Set();
    if (!this.eat("}")) {
      for (;;) {
        const key = this.quoted();
        if (seen.has(key)) dataError("duplicate field " + key);
        seen.add(key);
        this.expect(":");
        this.space();
        const start = this.at;
        prefixed(key, () => this.skip());
        entries.push([key, [start, this.at]]);
        this.space();
        if (this.eat("}")) break;
        this.expect(",");
      }
    }
    return entries;
  }
  sub([start, end]) {
    return new JsonReader(this.text, start, end, this.remaining, this.requireAll, this.lenient);
  }
  decodeSlice(vm, slice, shape) {
    const sub = this.sub(slice);
    let value;
    try { value = sub.json(vm, shape); }
    finally { this.remaining = sub.remaining; }
    sub.space();
    if (sub.at < sub.end) dataError("trailing data");
    return value;
  }
  // @with ~{k:"tuple" ~{k:"variants"
  fields(vm, shapes) {
    this.expect("[");
    const values = [];
    shapes.forEach((shape, i) => {
      if (i > 0) this.expect(",");
      values.push(this.json(vm, shape));
    });
    this.expect("]");
    return values;
  }
  document(vm, shape) {
    const position = () => utf8Length(this.text, 0, this.at);
    try {
      const value = this.json(vm, shape);
      this.space();
      if (this.at === this.end) return value;
      dataError("trailing data");
    } catch (e) {
      if (e instanceof CodecData) e.message = "JSON byte " + position() + ": " + e.message;
      throw e;
    }
  }
  // @with ~{k:"record"
  missing(vm, shape, values) {
    for (const [field, fieldShape] of shape.fields) {
      if (field in values) continue;
      const fallback = shape.jsonDefaults.get(field);
      let value;
      if (fallback !== undefined && (!this.requireAll || shape.skipped.has(field))) value = fallbackValue(vm, fallback);
      else if (this.requireAll || prepared(fieldShape).k !== "maybe") dataError("missing field " + wireKey(shape, field));
      else value = variant("None", [], vm.span);
      this.count();
      values[field] = value;
    }
  }
  // @with ~{k:"record"
  recordEntries(vm, shape, entries, lenient) {
    const values = Object.create(null), buckets = new Map(), owners = new Map();
    let flatMap, catchall;
    for (const field of shape.flatten) {
      const inner = prepared(shape.shapes.get(field));
      if (inner.k === "record") {
        buckets.set(field, []);
        const keys = [];
        const map = collectFlatKeys(inner, "json", keys);
        for (const k of keys) owners.set(k, field);
        if (map) catchall = field;
      } else flatMap = [field, inner.t];
    }
    const mapEntries = [];
    const allow = allowsUnknown(shape, lenient);
    for (const [key, slice] of entries) {
      const field = fieldFor(shape, key);
      if (field !== undefined) {
        if (field in values) dataError("duplicate field " + key);
        values[field] = prefixed(key, () => this.decodeSlice(vm, slice, shape.shapes.get(field)));
      } else if (owners.has(key)) buckets.get(owners.get(key)).push([key, slice]);
      else if (flatMap !== undefined) mapEntries.push([key, prefixed(key, () => this.decodeSlice(vm, slice, flatMap[1]))]);
      else if (catchall !== undefined) buckets.get(catchall).push([key, slice]);
      else if (!allow) dataError(unknownKey("field", key));
    }
    for (const field of [...buckets.keys()].sort(codeOrder))
      values[field] = this.recordEntries(vm, prepared(shape.shapes.get(field)), buckets.get(field), allow);
    if (flatMap !== undefined) values[flatMap[0]] = codecMap(mapEntries, vm.span);
    this.missing(vm, shape, values);
    return codecRecord(shape, values, vm.span);
  }
  json(vm, shape) {
    this.count();
    this.space();
    if (shape.k === "ref") return codecNested(shape, s => this.jsonBody(vm, s));
    return this.jsonBody(vm, shape);
  }
  jsonBody(vm, shape) {
    shape = prepared(shape);
    switch (shape) {
      case "Text": return this.quoted();
      case "Char": {
        const text = this.quoted();
        if (text === "" || String.fromCodePoint(text.codePointAt(0)).length !== text.length) dataError("expected one character");
        return text;
      }
      case "Bool":
        if (this.eat("true")) return true;
        if (this.eat("false")) return false;
        return dataError("expected true or false");
      case "Int": {
        const token = this.number();
        if (!/^-?[0-9]+$/u.test(token)) dataError("expected signed 64-bit integer");
        const n = BigInt(token);
        if (n < -(2n ** 63n) || n >= 2n ** 63n) dataError("expected signed 64-bit integer");
        return n;
      }
      case "Float": {
        const n = Number(this.number());
        if (!Number.isFinite(n)) dataError("expected finite F64");
        return n;
      }
    }
    switch (shape.k) {
      // @with ~{k:"quantity"
      case "quantity": return this.quantity(shape);
      // @with ~{k:"custom"
      case "custom": {
        const wire = this.json(vm, shape.t);
        return customResult(shape.decode(vm.ctx, wire), shape.decodeResult, "custom deserialize failed");
      }
      case "maybe":
        // `null` is the inner None of Option[Option[T]] (ADR 0205).
        if (prepared(shape.t).k !== "maybe" && this.eat("null")) return variant("None", [], vm.span);
        return variant("Some", [this.json(vm, shape.t)], vm.span);
      case "array": {
        this.expect("[");
        this.space();
        const values = [];
        if (!this.eat("]")) {
          for (;;) {
            values.push(this.json(vm, shape.t));
            this.space();
            if (this.eat("]")) break;
            this.expect(",");
          }
        }
        return array(values, vm.span);
      }
      // @with ~{k:"map"
      case "map": {
        this.expect("{");
        this.space();
        const entries = [], seen = new Set();
        if (!this.eat("}")) {
          for (;;) {
            const key = this.quoted();
            if (seen.has(key)) dataError("duplicate field " + key);
            seen.add(key);
            this.expect(":");
            entries.push([key, prefixed(key, () => this.json(vm, shape.t))]);
            this.space();
            if (this.eat("}")) break;
            this.expect(",");
          }
        }
        return codecMap(entries, vm.span);
      }
      // @with ~{k:"tuple"
      case "tuple": return variant("@tuple", this.fields(vm, shape.ts), vm.span);
      // @with ~{k:"record"
      case "record": {
        if (shape.flatten.length) return this.recordEntries(vm, shape, this.scanObject(), this.lenient);
        this.expect("{");
        this.space();
        const values = Object.create(null), ignored = new Set();
        const allow = allowsUnknown(shape, this.lenient);
        if (!this.eat("}")) {
          for (;;) {
            const key = this.quoted();
            const field = fieldFor(shape, key);
            if (field !== undefined) {
              if (field in values) dataError("duplicate field " + key);
              this.expect(":");
              values[field] = prefixed(key, () => this.json(vm, shape.shapes.get(field)));
            } else if (allow) {
              if (ignored.has(key)) dataError("duplicate field " + key);
              ignored.add(key);
              this.expect(":");
              prefixed(key, () => this.skip());
            } else dataError(unknownKey("field", key));
            this.space();
            if (this.eat("}")) break;
            this.expect(",");
          }
        }
        this.missing(vm, shape, values);
        return codecRecord(shape, values, vm.span);
      }
      // @with ~{k:"enumSet"
      case "enumSet": {
        this.expect("[");
        this.space();
        let bits = 0n;
        if (!this.eat("]")) {
          for (;;) {
            this.count();
            const key = this.quoted();
            const i = shape.keys.indexOf(key);
            if (i < 0) dataError(unknownKey("variant", key));
            bits |= 1n << BigInt(i);
            this.space();
            if (this.eat("]")) break;
            this.expect(",");
          }
        }
        return enumSet(shape.name, shape.variants, bits, vm.span);
      }
      // @with ~{k:"enumMap"
      case "enumMap": {
        this.expect("{");
        this.space();
        const slots = shape.variants.map(() => undefined), ignored = new Set();
        if (!this.eat("}")) {
          for (;;) {
            const key = this.quoted();
            const i = shape.keys.indexOf(key);
            if (i >= 0) {
              if (slots[i] !== undefined) dataError("duplicate variant " + key);
              this.expect(":");
              slots[i] = prefixed(key, () => this.json(vm, shape.t));
            } else if (this.lenient) {
              if (ignored.has(key)) dataError("duplicate key " + key);
              ignored.add(key);
              this.expect(":");
              prefixed(key, () => this.skip());
            } else dataError(unknownKey("variant", key));
            this.space();
            if (this.eat("}")) break;
            this.expect(",");
          }
        }
        slots.forEach((slot, i) => { if (slot === undefined) dataError("missing variant " + shape.keys[i]); });
        return enumMap(shape.name, shape.variants, slots, vm.span);
      }
      // @with ~{k:"variants"
      case "variants": return this.variants(vm, shape);
    }
  }
  // @with ~{k:"quantity"
  quantity(shape) {
    const finite = token => {
      const n = Number(token);
      if (!Number.isFinite(n)) dataError("expected finite F64");
      return n;
    };
    if (shape.fixed) return quantityValue(shape, finite(this.number()) * shape.fixed[0] + shape.fixed[1]);
    const c = this.peek();
    if (c === "{") {
      this.expect("{");
      this.space();
      let value, unit;
      if (!this.eat("}")) {
        for (;;) {
          const key = this.quoted();
          this.expect(":");
          this.space();
          if (key === "value") {
            if (value !== undefined) dataError("duplicate field value");
            value = finite(this.number());
          } else if (key === "unit") {
            if (unit !== undefined) dataError("duplicate field unit");
            unit = this.quoted();
          } else dataError(unknownKey("field", key));
          this.space();
          if (this.eat("}")) break;
          this.expect(",");
        }
      }
      if (value === undefined) dataError("missing field value");
      if (unit === undefined) dataError("missing field unit");
      return quantityValue(shape, unitValue(shape, value, unit));
    }
    if (c === '"') return quantityText(shape, this.quoted(), ".");
    return dataError('expected quantity object {"value", "unit"} or string');
  }
  // @with ~{k:"variants"
  variants(vm, shape) {
    const tagging = shape.tagging, unit = (tag, fields) => fields.length ? undefined : variant(tag, [], vm.span);
    if (tagging === "external") {
      if (shape.unitAsString && this.peek() === '"') {
        const key = this.quoted();
        const found = shape.tags.find(([, k, fields]) => !fields.length && k === key);
        if (!found) dataError(unknownKey("variant", key));
        return variant(found[0], [], vm.span);
      }
      this.expect("{");
      const key = this.quoted();
      const found = shape.tags.find(([, k, fields]) => k === key && !(shape.unitAsString && !fields.length));
      if (!found) dataError(unknownKey("variant", key));
      this.expect(":");
      const values = this.fields(vm, found[2]);
      this.expect("}");
      return variant(found[0], values, vm.span);
    }
    if (tagging === "untagged") {
      const saved = this.at;
      for (const tag of shape.order) {
        this.at = saved;
        this.space();
        const fields = shape.tagShapes.get(tag);
        try {
          if (!fields.length) {
            if (shape.unitAsString) {
              if (this.peek() !== '"') dataError("expected unit variant string");
              let text;
              try { text = this.quoted(); } catch (e) { if (e instanceof CodecData) dataError("unit variant mismatch"); throw e; }
              if (text !== shape.tagKeys.get(tag)) dataError("unit variant mismatch");
              return variant(tag, [], vm.span);
            }
            if (this.eat("null")) return variant(tag, [], vm.span);
            dataError("expected null");
          }
          if (fields.length === 1) return variant(tag, [this.json(vm, fields[0])], vm.span);
          return variant(tag, this.fields(vm, fields), vm.span);
        } catch (e) {
          if (!(e instanceof CodecData)) throw e;
        }
      }
      this.at = saved;
      return dataError("no variant of " + shape.short + " matched input");
    }
    const entries = this.scanObject();
    const tagKey = tagging.internal ?? tagging.adjacent[0];
    const position = entries.findIndex(([k]) => k === tagKey);
    if (position < 0) dataError("missing tag field " + tagKey);
    const [, tagSlice] = entries.splice(position, 1)[0];
    const name = this.decodeSlice(vm, tagSlice, "Text");
    const found = shape.tags.find(([, k]) => k === name);
    if (!found) dataError(unknownKey("variant", name));
    const [tag, , fields] = found;
    if (tagging.internal !== undefined) {
      if (!fields.length) {
        if (entries.length && !allowsUnknown(shape, this.lenient)) dataError(unknownKey("field", entries[0][0]));
        return unit(tag, fields);
      }
      const payload = prepared(fields[0]);
      if (payload.k === "record") {
        const lenient = shape.unknown === "allow" || (shape.unknown === "default" && this.lenient);
        return variant(tag, [this.recordEntries(vm, payload, entries, lenient)], vm.span);
      }
      const map = entries.map(([k, slice]) => [k, prefixed(k, () => this.decodeSlice(vm, slice, payload.t))]);
      return variant(tag, [codecMap(map, vm.span)], vm.span);
    }
    const contentKey = tagging.adjacent[1];
    const at = entries.findIndex(([k]) => k === contentKey);
    const content = at < 0 ? undefined : entries.splice(at, 1)[0][1];
    if (entries.length && !allowsUnknown(shape, this.lenient)) dataError(unknownKey("field", entries[0][0]));
    if (!fields.length) {
      if (content !== undefined) dataError("unexpected content field " + contentKey + " for unit variant");
      return unit(tag, fields);
    }
    if (content === undefined) dataError("missing content field " + contentKey);
    if (fields.length === 1) return variant(tag, [prefixed(contentKey, () => this.decodeSlice(vm, content, fields[0]))], vm.span);
    const sub = this.sub(content);
    let values;
    try { values = prefixed(contentKey, () => sub.fields(vm, fields)); }
    finally { this.remaining = sub.remaining; }
    sub.space();
    if (sub.at < sub.end) dataError("trailing data");
    return variant(tag, values, vm.span);
  }
}
// Prefix a data error with the key it was read under.
function prefixed(key, read) {
  try { return read(); }
  catch (e) {
    if (e instanceof CodecData) e.message = key + ": " + e.message;
    throw e;
  }
}
function codecMap(entries, span) {
  return aggregate(new Map(entries), entries.map(([, v]) => v), span);
}
// Own properties, also for a field named `__proto__`, as the computed keys
// of a record literal make them.
function codecRecord(shape, values, span) {
  const fields = {};
  for (const name of shape.names)
    Object.defineProperty(fields, name, { value: values[name], writable: true, enumerable: true, configurable: true });
  return record(shape.name, fields, span);
}
function codecInput(text) {
  if (text.length > CODEC_MAX_BYTES / 3 && utf8Size(text) > CODEC_MAX_BYTES) dataError("input exceeds 16 MiB");
  return text;
}
// codec.rs pretty_json: two spaces per level, `": "` after each key (ADR 0205).
// The 16 MiB budget is checked while indenting: the added bytes are ASCII, so
// the UTF-8 size is the compact text's plus what was added.
function prettyJson(compact) {
  let out = "", depth = 0, size = utf8Size(compact);
  const newline = () => {
    size += 1 + 2 * depth;
    if (size > CODEC_MAX_BYTES) dataError("output exceeds 16 MiB");
    out += "\n" + "  ".repeat(depth);
  };
  for (let i = 0; i < compact.length; i++) {
    const c = compact[i];
    if (c === '"') {
      const start = i++;
      while (compact[i] !== '"') i += compact[i] === "\\" ? 2 : 1;
      out += compact.slice(start, i + 1);
    } else if (c === "{" || c === "[") {
      const close = c === "{" ? "}" : "]";
      if (compact[i + 1] === close) { out += c + close; i++; }
      else { out += c; depth++; newline(); }
    } else if (c === "}" || c === "]") { depth--; newline(); out += c; }
    else if (c === ",") { out += ","; newline(); }
    else if (c === ":") { size += 1; out += ": "; }
    else {
      const start = i;
      while (i + 1 < compact.length && !",]}:".includes(compact[i + 1])) i++;
      out += compact.slice(start, i + 1);
    }
  }
  if (size > CODEC_MAX_BYTES) dataError("output exceeds 16 MiB");
  return out;
}
// `Json.encode(value)` and the other typed codecs: Ok(value) or Err(message).
function dataCodec(ctx, shape, op, args, span) {
  const vm = { ctx, span };
  try {
    let value;
    switch (op) {
      // @with ~"Json.encode
      case "Json.encode": case "Json.encode_declared": case "Json.encode_pretty": {
        const w = new JsonWriter();
        writeJson(vm, shape, args[0], w, op === "Json.encode_declared");
        value = w.text;
        if (op === "Json.encode_pretty") {
          value = prettyJson(value);
        }
        break;
      }
      // @with ~"Json.decode
      case "Json.decode": case "Json.decode_lenient": {
        const text = codecInput(args[0]);
        value = new JsonReader(text, 0, text.length, CODEC_MAX_VALUES, false, op === "Json.decode_lenient").document(vm, shape);
        break;
      }
    }
    // @with ~"Csv.
    if (op[0] === "C") value = csvCodec(vm, shape, op, args);
    // @with ~"Toml. ~"Yaml.
    if (op[0] === "T" || op[0] === "Y") value = formatCodec(vm, shape, op, args);
    return variant("Ok", [value], span);
  } catch (e) {
    if (e instanceof CodecData) return variant("Err", [e.message], span);
    throw e;
  }
}
// Unit strings (parse_unit_str in core_types.rs) for decoded quantities.
const UNIT_DIMENSIONS = [
  ["One", [0, 0, 0, 0, 0, 0, 0]], ["Kilogram", [1, 0, 0, 0, 0, 0, 0]], ["Meter", [0, 1, 0, 0, 0, 0, 0]],
  ["Second", [0, 0, 1, 0, 0, 0, 0]], ["Ampere", [0, 0, 0, 1, 0, 0, 0]], ["Kelvin", [0, 0, 0, 0, 1, 0, 0]],
  ["Mole", [0, 0, 0, 0, 0, 1, 0]], ["Candela", [0, 0, 0, 0, 0, 0, 1]], ["Hertz", [0, 0, -1, 0, 0, 0, 0]],
  ["Newton", [1, 1, -2, 0, 0, 0, 0]], ["Joule", [1, 2, -2, 0, 0, 0, 0]], ["Watt", [1, 2, -3, 0, 0, 0, 0]],
  ["Volt", [1, 2, -3, -1, 0, 0, 0]], ["Ohm", [1, 2, -3, -2, 0, 0, 0]], ["Hz", [0, 0, -1, 0, 0, 0, 0]],
  ["Farad", [-1, -2, 4, 2, 0, 0, 0]], ["Siemens", [-1, -2, 3, 2, 0, 0, 0]], ["SiemensPerMeter", [-1, -3, 3, 2, 0, 0, 0]],
  ["Henry", [1, 2, -2, -2, 0, 0, 0]], ["Coulomb", [0, 0, 1, 1, 0, 0, 0]], ["Pascal", [1, -1, -2, 0, 0, 0, 0]],
  ["SquareMeter", [0, 2, 0, 0, 0, 0, 0]], ["CubicMeter", [0, 3, 0, 0, 0, 0, 0]], ["MeterPerSecond", [0, 1, -1, 0, 0, 0, 0]],
];
function namedDimension(name) {
  const base = name === "DeltaKelvin" ? "Kelvin" : name;
  return { exponents: [...UNIT_DIMENSIONS.find(([n]) => n === base)[1]], absolute: name === "Kelvin" };
}
const sameDimension = (a, b) => a.absolute === b.absolute && a.exponents.every((e, i) => e === b.exponents[i]);
function dimensionText(d) {
  const named = UNIT_DIMENSIONS.find(([, e]) => e.every((x, i) => x === d.exponents[i]));
  if (named) return named[0] === "Kelvin" && !d.absolute ? "DeltaKelvin" : named[0];
  return ["kg", "m", "s", "A", "K", "mol", "cd"].flatMap((n, i) => d.exponents[i] ? [n + "^" + d.exponents[i]] : []).join(" ");
}
const UNIT_EXACT = {
  "1": ["One", 1, 0], One: ["One", 1, 0], kg: ["Kilogram", 1, 0], Kilogram: ["Kilogram", 1, 0],
  g: ["Kilogram", 1e-3, 0], Gram: ["Kilogram", 1e-3, 0], m: ["Meter", 1, 0], Meter: ["Meter", 1, 0],
  s: ["Second", 1, 0], Second: ["Second", 1, 0], min: ["Second", 60, 0], Minute: ["Second", 60, 0],
  h: ["Second", 3600, 0], Hour: ["Second", 3600, 0], d: ["Second", 86400, 0], Day: ["Second", 86400, 0],
  A: ["Ampere", 1, 0], Ampere: ["Ampere", 1, 0], K: ["Kelvin", 1, 0], Kelvin: ["Kelvin", 1, 0],
  "°C": ["Kelvin", 1, 273.15], degC: ["Kelvin", 1, 273.15], Celsius: ["Kelvin", 1, 273.15],
  "°F": ["Kelvin", 5 / 9, 273.15 - 32 * (5 / 9)], degF: ["Kelvin", 5 / 9, 273.15 - 32 * (5 / 9)],
  Fahrenheit: ["Kelvin", 5 / 9, 273.15 - 32 * (5 / 9)],
  "ΔK": ["DeltaKelvin", 1, 0], dK: ["DeltaKelvin", 1, 0], DeltaKelvin: ["DeltaKelvin", 1, 0],
  "Δ°C": ["DeltaKelvin", 1, 0], DeltaCelsius: ["DeltaKelvin", 1, 0],
  "Δ°F": ["DeltaKelvin", 5 / 9, 0], DeltaFahrenheit: ["DeltaKelvin", 5 / 9, 0],
  mol: ["Mole", 1, 0], Mole: ["Mole", 1, 0], cd: ["Candela", 1, 0], Candela: ["Candela", 1, 0],
  Hz: ["Hertz", 1, 0], Hertz: ["Hertz", 1, 0], N: ["Newton", 1, 0], Newton: ["Newton", 1, 0],
  J: ["Joule", 1, 0], Joule: ["Joule", 1, 0], W: ["Watt", 1, 0], Watt: ["Watt", 1, 0],
  V: ["Volt", 1, 0], Volt: ["Volt", 1, 0], "Ω": ["Ohm", 1, 0], Ohm: ["Ohm", 1, 0], ohm: ["Ohm", 1, 0],
  F: ["Farad", 1, 0], Farad: ["Farad", 1, 0], S: ["Siemens", 1, 0], Siemens: ["Siemens", 1, 0],
  SiemensPerMeter: ["SiemensPerMeter", 1, 0], H: ["Henry", 1, 0], Henry: ["Henry", 1, 0],
  C: ["Coulomb", 1, 0], Coulomb: ["Coulomb", 1, 0], Pa: ["Pascal", 1, 0], Pascal: ["Pascal", 1, 0],
  SquareMeter: ["SquareMeter", 1, 0], CubicMeter: ["CubicMeter", 1, 0], MeterPerSecond: ["MeterPerSecond", 1, 0],
  L: ["CubicMeter", 1e-3, 0], l: ["CubicMeter", 1e-3, 0], Liter: ["CubicMeter", 1e-3, 0], Litre: ["CubicMeter", 1e-3, 0],
  eV: ["Joule", 1.602176634e-19, 0], ElectronVolt: ["Joule", 1.602176634e-19, 0],
  "Å": ["Meter", 1e-10, 0], Angstrom: ["Meter", 1e-10, 0], atm: ["Pascal", 101325, 0], Atmosphere: ["Pascal", 101325, 0],
  bar: ["Pascal", 1e5, 0], Bar: ["Pascal", 1e5, 0], Wh: ["Joule", 3600, 0], Ah: ["Coulomb", 3600, 0],
};
const UNIT_BASES = {
  g: ["Kilogram", 1e-3], m: ["Meter", 1], s: ["Second", 1], A: ["Ampere", 1], K: ["Kelvin", 1], mol: ["Mole", 1],
  cd: ["Candela", 1], Hz: ["Hertz", 1], N: ["Newton", 1], J: ["Joule", 1], W: ["Watt", 1], V: ["Volt", 1],
  "Ω": ["Ohm", 1], Ohm: ["Ohm", 1], ohm: ["Ohm", 1], F: ["Farad", 1], S: ["Siemens", 1], H: ["Henry", 1],
  C: ["Coulomb", 1], Pa: ["Pascal", 1], L: ["CubicMeter", 1e-3], l: ["CubicMeter", 1e-3],
  eV: ["Joule", 1.602176634e-19], bar: ["Pascal", 1e5], Wh: ["Joule", 3600], Ah: ["Coulomb", 3600],
};
const SYMBOL_PREFIXES = {
  q: 1e-30, r: 1e-27, y: 1e-24, z: 1e-21, a: 1e-18, f: 1e-15, p: 1e-12, n: 1e-9, u: 1e-6, "µ": 1e-6, "μ": 1e-6,
  m: 1e-3, c: 1e-2, d: 1e-1, h: 1e2, k: 1e3, M: 1e6, G: 1e9, T: 1e12, P: 1e15, E: 1e18, Z: 1e21, Y: 1e24, R: 1e27, Q: 1e30,
};
const NAMED_PREFIXES = {
  quecto: 1e-30, ronto: 1e-27, yocto: 1e-24, zepto: 1e-21, atto: 1e-18, femto: 1e-15, pico: 1e-12, nano: 1e-9,
  micro: 1e-6, milli: 1e-3, centi: 1e-2, deci: 1e-1, deca: 1e1, hecto: 1e2, kilo: 1e3, mega: 1e6, giga: 1e9,
  tera: 1e12, peta: 1e15, exa: 1e18, zetta: 1e21, yotta: 1e24, ronna: 1e27, quetta: 1e30,
};
// Rust's char::is_whitespace.
const RUST_SPACE = "\\t\\n\\v\\f\\r \\u0085\\u00a0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000";
const rustTrim = text => text.replace(new RegExp("^[" + RUST_SPACE + "]+|[" + RUST_SPACE + "]+$", "gu"), "");
const SUPERSCRIPTS = "⁰¹²³⁴⁵⁶⁷⁸⁹";
class UnitParser {
  constructor(rest) { this.rest = rest; this.depth = 0; }
  skip() { this.rest = this.rest.replace(new RegExp("^[" + RUST_SPACE + "]+", "u"), ""); }
  eat(c) {
    if (!this.rest.startsWith(c)) return false;
    this.rest = this.rest.slice(c.length);
    return true;
  }
  static linear(u) { if (u.offset !== 0) throw "use Kelvin or a temperature difference in a compound unit"; }
  static scale(s) { if (!Number.isFinite(s) || s <= 0) throw "unit scale outside F64 range"; }
  superscript() {
    let s = this.rest, negative = false, digits = "";
    if (s.startsWith("⁻")) { s = s.slice(1); negative = true; }
    for (const c of s) {
      const d = SUPERSCRIPTS.indexOf(c);
      if (d < 0) break;
      digits += d;
    }
    if (!digits) return undefined;
    s = s.slice(digits.length);
    const n = Number(digits);
    if (n > 2147483647) return undefined;
    const signed = negative ? -n : n;
    if (signed < -32768 || signed > 32767) return undefined;
    this.rest = s;
    return signed;
  }
  atom() {
    this.skip();
    let end = 0;
    for (const c of this.rest) {
      if (new RegExp("[" + RUST_SPACE + "]", "u").test(c) || "*·/^()[]⁻⁰¹²³⁴⁵⁶⁷⁸⁹".includes(c)) break;
      end += c.length;
    }
    if (end === 0) throw "expected unit name or symbol";
    const token = this.rest.slice(0, end);
    this.rest = this.rest.slice(end);
    if (this.eat("[")) {
      const lower = token.replace(/[A-Z]/gu, c => c.toLowerCase());
      if (!Object.hasOwn(NAMED_PREFIXES, lower)) throw "unknown SI prefix '" + token + "'";
      const factor = NAMED_PREFIXES[lower];
      if (++this.depth > 16) throw "unit expression nests too deeply";
      const inner = this.expr();
      this.depth--;
      this.skip();
      if (!this.eat("]")) throw "expected ']' in unit expression";
      UnitParser.linear(inner);
      inner.scale *= factor;
      UnitParser.scale(inner.scale);
      return inner;
    }
    if (Object.hasOwn(UNIT_EXACT, token)) {
      const [name, scale, offset] = UNIT_EXACT[token];
      return { dim: namedDimension(name), scale, offset };
    }
    let factor, base;
    if (token.startsWith("da")) [factor, base] = [1e1, token.slice(2)];
    else {
      const first = String.fromCodePoint(token.codePointAt(0));
      if (token.length > first.length && Object.hasOwn(SYMBOL_PREFIXES, first)) [factor, base] = [SYMBOL_PREFIXES[first], token.slice(first.length)];
    }
    if (base !== undefined && Object.hasOwn(UNIT_BASES, base)) {
      const [name, baseScale] = UNIT_BASES[base];
      const scale = factor * baseScale;
      UnitParser.scale(scale);
      return { dim: namedDimension(name), scale, offset: 0 };
    }
    throw "unknown SI unit '" + token + "'";
  }
  factor() {
    this.skip();
    let u;
    if (this.eat("(")) {
      if (++this.depth > 16) throw "unit expression nests too deeply";
      u = this.expr();
      this.depth--;
      this.skip();
      if (!this.eat(")")) throw "expected ')' in unit expression";
    } else u = this.atom();
    let exp;
    if (this.eat("^")) {
      const sign = this.eat("-") ? -1 : 1;
      const digits = /^[0-9]*/u.exec(this.rest)[0];
      if (!digits) throw "expected integer exponent in unit";
      const n = Number(digits) * sign;
      if (Number(digits) > 2147483647 || n < -32768 || n > 32767) throw "expected a signed 16-bit exponent";
      this.rest = this.rest.slice(digits.length);
      exp = n;
    } else exp = this.superscript();
    if (exp !== undefined) {
      UnitParser.linear(u);
      const exponents = u.dim.exponents.map(e => e * exp);
      if (exponents.some(e => e < -32768 || e > 32767)) throw "dimension exponent overflow";
      u.dim = { exponents, absolute: u.dim.absolute && exp === 1 };
      u.scale = u.scale ** exp;
      UnitParser.scale(u.scale);
    }
    return u;
  }
  expr() {
    let left = this.factor();
    for (;;) {
      this.skip();
      let op;
      if (this.eat("*") || this.eat("·")) op = 1;
      else if (this.eat("/")) op = -1;
      else break;
      const right = this.factor();
      UnitParser.linear(left);
      UnitParser.linear(right);
      const exponents = left.dim.exponents.map((e, i) => e + op * right.dim.exponents[i]);
      if (exponents.some(e => e < -32768 || e > 32767)) throw "dimension exponent overflow";
      left.dim = { exponents, absolute: false };
      left.scale = op > 0 ? left.scale * right.scale : left.scale / right.scale;
      UnitParser.scale(left.scale);
    }
    return left;
  }
}
function parseUnit(input) {
  const trimmed = rustTrim(input);
  if (!trimmed) dataError("unit string must be nonempty");
  const parser = new UnitParser(trimmed);
  try {
    const unit = parser.expr();
    parser.skip();
    if (parser.rest) throw "unexpected trailing unit text " + rustDebug(parser.rest);
    return unit;
  } catch (e) {
    if (typeof e === "string") dataError(e);
    throw e;
  }
}
function unitValue(shape, raw, text) {
  const parsed = parseUnit(text);
  const expected = { exponents: shape.dim.slice(0, 7), absolute: shape.dim[7] === 1 };
  if (!sameDimension(parsed.dim, expected))
    dataError("unit dimension mismatch: expected " + dimensionText(expected) + ", got " + dimensionText(parsed.dim));
  return raw * parsed.scale + parsed.offset;
}
const RUST_FLOAT = /^[+-]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$/u;
function quantityText(shape, text, decimal) {
  const trimmed = rustTrim(text);
  const split = trimmed.search(new RegExp("[" + RUST_SPACE + "]", "u"));
  if (split < 0) dataError("expected quantity as '<number> <unit>'");
  let number = rustTrim(trimmed.slice(0, split));
  const unit = rustTrim(trimmed.slice(split));
  if (!number || !unit) dataError("expected quantity as '<number> <unit>'");
  if (decimal === ",") {
    if (number.includes(".")) dataError("expected decimal comma");
    number = number.replaceAll(",", ".");
  }
  const raw = RUST_FLOAT.test(number) ? Number(number) : NaN;
  if (!Number.isFinite(raw)) dataError("expected finite F64");
  return quantityValue(shape, unitValue(shape, raw, unit));
}
// CSV (codec.rs): RFC 4180 records, typed tables and std.csv options.
const CSV_RECORD_CELLS = 65536;
const csvEscape = c => c.replace(/[\\\]^-]/gu, "\\$&");
function csvScalar(shape, text, decimal = ".") {
  switch (shape) {
    case "Text": return text;
    case "Char":
      if (text === "" || String.fromCodePoint(text.codePointAt(0)).length !== text.length) dataError("expected one character");
      return text;
    case "Int": {
      if (!/^[+-]?[0-9]+$/u.test(text)) dataError("expected signed 64-bit integer");
      const n = BigInt(text);
      if (n < -(2n ** 63n) || n >= 2n ** 63n) dataError("expected signed 64-bit integer");
      return n;
    }
    case "Float": {
      if (decimal === ",") {
        if (text.includes(".")) dataError("expected decimal comma");
        text = text.replaceAll(",", ".");
      }
      const n = RUST_FLOAT.test(text) ? Number(text) : NaN;
      if (!Number.isFinite(n)) dataError("expected finite F64");
      return n;
    }
    case "Bool":
      if (text === "true") return true;
      if (text === "false") return false;
      return dataError("expected true or false");
  }
  throw new Error("unreachable CSV scalar");
}
function csvColumns(fields, prefix, out) {
  const shape = prepared(fields);
  for (const field of declaredOrder(shape)) {
    if (shape.skipped.has(field)) continue;
    const inner = shape.shapes.get(field);
    if (shape.flattened.has(field)) {
      csvColumns(inner, [...prefix, field], out);
      continue;
    }
    out.push({
      path: [...prefix, field],
      label: wireKey(shape, field, "csv"),
      shape: prepared(inner),
      fallback: shape.serdeDefaults.get(field),
      skipIfNone: shape.skippedNone.has(field),
    });
  }
  return out;
}
function pathOrder(a, b) {
  const n = Math.min(a.length, b.length);
  for (let i = 0; i < n; i++) {
    const c = codeOrder(a[i], b[i]);
    if (c !== 0) return c;
  }
  return a.length - b.length;
}
class CsvReader {
  constructor(text) {
    this.text = text;
    this.at = 0;
    this.remaining = CODEC_MAX_VALUES;
    this.blank = -1;
    this.blankEnd = -1;
  }
  eat(c) {
    if (!this.text.startsWith(c, this.at)) return false;
    this.at += c.length;
    return true;
  }
  count() {
    if (this.remaining === 0) dataError("too many values");
    this.remaining--;
  }
  // Blank lines at the end of the input are not records (ADR 0134).
  more() {
    const text = this.text, c = text.charCodeAt(this.at);
    if (c === 13 || c === 10) {
      if (!(this.at >= this.blank && this.at <= this.blankEnd)) {
        let end = this.at;
        while (end < text.length && (text.charCodeAt(end) === 13 || text.charCodeAt(end) === 10)) end++;
        [this.blank, this.blankEnd] = [this.at, end];
      }
      if (this.blankEnd === text.length) this.at = text.length;
    }
    return this.at < text.length;
  }
  plain(delimiter, quote) {
    const key = delimiter + quote;
    if (this.pattern?.key !== key)
      this.pattern = { key, re: new RegExp("[^" + csvEscape(delimiter) + "\\r\\n" + csvEscape(quote) + "]*", "uy") };
    const re = this.pattern.re;
    re.lastIndex = this.at;
    const value = re.exec(this.text)[0];
    this.at += value.length;
    return value;
  }
  record(delimiter, quote, width, maxCells, row) {
    row.length = 0;
    const text = this.text;
    for (;;) {
      if (row.length === maxCells) dataError("too many columns");
      this.count();
      const quoted = this.eat(quote);
      let value;
      if (quoted) {
        value = "";
        for (;;) {
          const end = text.indexOf(quote, this.at);
          if (end < 0) {
            this.at = text.length;
            dataError("unexpected end of input");
          }
          value += text.slice(this.at, end);
          if (text.startsWith(quote, end + 1)) {
            value += quote;
            this.at = end + 2;
          } else {
            this.at = end + 1;
            break;
          }
        }
      } else value = this.plain(delimiter, quote);
      row.push([value, quoted]);
      if (this.eat(delimiter)) continue;
      if (this.eat("\r")) {
        if (!this.eat("\n")) dataError("expected LF after CR");
      } else if (!this.eat("\n") && this.at < text.length) dataError("unexpected quote or data after closing quote");
      break;
    }
    if (width !== undefined && row.length !== width) dataError("expected " + width + " columns, found " + row.length);
  }
  header(delimiter, width) {
    this.eat("﻿");
    if (this.at >= this.text.length) dataError("missing CSV header");
    const cells = [];
    try { this.record(delimiter, '"', width, width ?? 64, cells); }
    catch (e) { throw csvPrefixed(e, "CSV header: "); }
    const seen = new Set();
    for (const [name] of cells) {
      if (name === "" || seen.has(name)) dataError("CSV headers must be nonempty and unique");
      seen.add(name);
    }
    return cells.map(([name]) => name);
  }
  // Raw columns for std.data, spelled as written. The input bounds the
  // table (ADR 0246): every cell but the last one of the input is followed
  // by a delimiter or a line end.
  columns(delimiter, span) {
    this.remaining = this.text.length - this.at + 1;
    const names = this.header(delimiter, undefined);
    const width = names.length, columns = names.map(() => []), cells = [];
    while (this.more()) {
      const n = columns[0].length;
      try { this.record(delimiter, '"', width, width, cells); }
      catch (e) { throw csvPrefixed(e, "CSV record " + (n + 2) + ": "); }
      cells.forEach(([value, quoted], i) => columns[i].push(csvOption(value, quoted, span)));
    }
    return array(names.map((label, i) => variant("@tuple", [label, array(columns[i], span)], span)), span);
  }
  table(vm, shape, options, allowAbsent) {
    const { delimiter, quote } = options;
    this.eat("﻿");
    const cells = [];
    let index = 1, header;
    if (options.header) {
      if (this.at >= this.text.length) dataError("missing CSV header");
      try { this.record(delimiter, quote, undefined, CSV_RECORD_CELLS, cells); }
      catch (e) { throw csvPrefixed(e, "CSV header: "); }
      index++;
      header = cells.map(([name]) => name);
    }
    const plan = new CsvPlan(shape, header, options.ignoreUnknown, allowAbsent);
    const rows = [];
    while (this.more()) {
      try { this.record(delimiter, quote, undefined, CSV_RECORD_CELLS, cells); }
      catch (e) { throw csvPrefixed(e, "CSV record " + index + ": "); }
      rows.push(plan.build(vm, cells, options.decimal, label =>
        "CSV record " + index + (label === undefined ? ": " : ", " + label + ": ")));
      index++;
    }
    return array(rows, vm.span);
  }
  // Every record as cells, the header included.
  records(options, span) {
    this.eat("﻿");
    const out = [], cells = [];
    while (this.more()) {
      try { this.record(options.delimiter, options.quote, undefined, CSV_RECORD_CELLS, cells); }
      catch (e) { throw csvPrefixed(e, "CSV record " + (out.length + 1) + ": "); }
      out.push(array(cells.map(([value, quoted]) => csvOption(value, quoted, span)), span));
    }
    return array(out, span);
  }
}
// Csv.record_at (ADR 0241): the record of `text` that starts at the Unicode
// scalar position `at`, and the position after it, as codec.rs `record_at`.
// The cursor keeps the UTF-16 offset of the position the last call returned,
// so reading a text record by record is linear.
let csvTextCursor = { text: undefined, scalar: 0, unit: 0 };
function csvRecordAt(text, at, options, span) {
  at = Number(at);
  if (!(at >= 0)) dataError("CSV position out of range");
  let { scalar, unit } = csvTextCursor;
  if (csvTextCursor.text !== text || scalar > at) [scalar, unit] = [0, 0];
  for (; scalar < at && unit < text.length; scalar++) {
    const c = text.charCodeAt(unit);
    unit += c >= 0xd800 && c < 0xdc00 && unit + 1 < text.length ? 2 : 1;
  }
  if (scalar < at) dataError("CSV position out of range");
  const reader = new CsvReader(text);
  reader.at = unit;
  reader.remaining = Infinity;
  if (unit === 0) reader.eat("\ufeff");
  if (!reader.more()) return variant("None", [], span);
  const cells = [];
  reader.record(options.delimiter, options.quote, undefined, CSV_RECORD_CELLS, cells);
  let next = at;
  for (let i = unit; i < reader.at; i++) {
    const c = text.charCodeAt(i);
    if (c < 0xdc00 || c > 0xdfff) next++;
  }
  csvTextCursor = { text, scalar: next, unit: reader.at };
  const record = array(cells.map(([value, quoted]) => csvOption(value, quoted, span)), span);
  return variant("Some", [variant("@tuple", [record, BigInt(next)], span)], span);
}
function csvPrefixed(e, prefix) {
  if (e instanceof CodecData) e.message = prefix + e.message;
  return e;
}
// An unquoted empty cell is absent; every other cell is present.
const csvOption = (value, quoted, span) =>
  value === "" && !quoted ? variant("None", [], span) : variant("Some", [value], span);
function csvCell(vm, shape, text, quoted, decimal) {
  if (typeof shape === "string") return csvScalar(shape, text, decimal);
  switch (shape.k) {
    case "maybe":
      if (text === "" && !quoted) return variant("None", [], vm.span);
      return variant("Some", [csvCell(vm, prepared(shape.t), text, quoted, decimal)], vm.span);
    case "custom": {
      const wire = csvCell(vm, prepared(shape.t), text, quoted, decimal);
      return customResult(shape.decode(vm.ctx, wire), shape.decodeResult, "custom deserialize failed");
    }
    case "quantity":
      if (shape.fixed) return quantityValue(shape, csvScalar("Float", text, decimal) * shape.fixed[0] + shape.fixed[1]);
      return quantityText(shape, text, decimal);
    case "variants": {
      const found = shape.tags.find(([, key, fields]) => !fields.length && key === text);
      if (!found) dataError(unknownKey("variant", text));
      return variant(found[0], [], vm.span);
    }
  }
  throw new Error("unreachable CSV cell");
}
// Each cell position of a record mapped to a flattened column.
class CsvPlan {
  constructor(shape, header, ignoreUnknown, allowAbsent) {
    this.row = prepared(shape.t);
    this.columns = csvColumns(this.row, [], []);
    const ignore = allowsUnknown(this.row, ignoreUnknown);
    this.absent = [];
    if (header === undefined) {
      this.slots = this.columns.map((_, i) => i);
      this.exact = !ignore;
      return;
    }
    if (!header.length) dataError("missing CSV header");
    const labels = new Map(this.columns.map((c, i) => [c.label, i]));
    const seen = new Set(), used = new Set();
    this.slots = [];
    for (const label of header) {
      if (label === "" || seen.has(label)) dataError("CSV headers must be nonempty and unique");
      seen.add(label);
      const i = labels.get(label);
      if (i !== undefined) {
        used.add(i);
        this.slots.push(i);
      } else if (ignore) this.slots.push(undefined);
      else dataError(unknownKey("CSV header", label));
    }
    this.columns.forEach((column, i) => {
      if (used.has(i)) return;
      if (column.fallback !== undefined || ((allowAbsent || column.skipIfNone) && column.shape.k === "maybe")) this.absent.push(i);
      else dataError("missing CSV column " + rustDebug(column.label));
    });
    this.exact = true;
  }
  build(vm, cells, decimal, prefix) {
    const width = this.slots.length;
    if (cells.length < width || (this.exact && cells.length !== width))
      dataError(prefix() + "expected " + width + " columns, found " + cells.length);
    const values = new Array(this.columns.length);
    const labelled = (column, read) => {
      try { return read(); }
      catch (e) { throw csvPrefixed(e, prefix(column.label)); }
    };
    for (let i = 0; i < width; i++) {
      const slot = this.slots[i];
      if (slot === undefined) continue;
      const column = this.columns[slot], [text, quoted] = cells[i];
      values[slot] = labelled(column, () => csvCell(vm, column.shape, text, quoted, decimal));
    }
    for (const i of this.absent) {
      const column = this.columns[i];
      values[i] = column.fallback !== undefined
        ? labelled(column, () => fallbackValue(vm, column.fallback))
        : variant("None", [], vm.span);
    }
    const leaves = new Map(this.columns.map((column, i) => [column.path.join("\0"), values[i]]));
    try { return csvRecord(vm, this.row, [], leaves); }
    catch (e) { throw csvPrefixed(e, prefix()); }
  }
}
function csvRecord(vm, shape, path, leaves) {
  const values = Object.create(null);
  for (const field of declaredOrder(shape)) {
    if (shape.skipped.has(field)) {
      values[field] = fallbackValue(vm, shape.serdeDefaults.get(field));
      continue;
    }
    const inner = [...path, field];
    values[field] = shape.flattened.has(field)
      ? csvRecord(vm, prepared(shape.shapes.get(field)), inner, leaves)
      : leaves.get(inner.join("\0"));
  }
  return codecRecord(shape, values, vm.span);
}
class CsvWriter {
  constructor(delimiter, quote) {
    this.text = "";
    this.bytes = 0;
    this.delimiter = delimiter;
    this.quote = quote;
    this.special = new RegExp("[" + csvEscape(delimiter) + csvEscape(quote) + "\\r\\n]", "u");
  }
  push(piece) {
    this.text += piece;
    this.bytes += utf8Size(piece);
    if (this.bytes > CODEC_MAX_BYTES) dataError("output exceeds 16 MiB");
  }
  cell(s) {
    if (s.length > CODEC_MAX_BYTES / 3 && utf8Size(s) > CODEC_MAX_BYTES) dataError("output exceeds 16 MiB");
    if (s === "" || s.startsWith("﻿") || this.special.test(s)) {
      const q = this.quote;
      this.push(q + s.split(q).join(q + q) + q);
    } else this.push(s);
  }
}
function csvNumber(value) {
  if (typeof value === "bigint" || typeof value === "boolean") return String(value);
  if (typeof value === "number" && Number.isFinite(value)) return debugFloat(value);
  return dataError("expected finite number or boolean");
}
function writeCsvValue(vm, shape, value, w, decimal, direct) {
  const number = n => {
    const text = csvNumber(n);
    if (direct) w.push(text);
    else w.cell(decimal === "," ? text.replaceAll(".", ",") : text);
  };
  if (typeof shape === "string") {
    if (typeof value === "string") return w.cell(value);
    return number(value);
  }
  switch (shape.k) {
    case "maybe":
      if (value.fields.length) writeCsvValue(vm, prepared(shape.t), value.fields[0], w, decimal, direct);
      return;
    case "custom": {
      const out = shape.encode(vm.ctx, share(value));
      return writeCsvValue(vm, prepared(shape.t), customResult(out, shape.encodeResult, "custom serialize failed"), w, decimal, direct);
    }
    case "quantity": {
      const si = value.value;
      if (!Number.isFinite(si)) dataError("expected finite quantity value");
      if (shape.fixed) {
        const v = (si - shape.fixed[1]) / shape.fixed[0];
        if (!Number.isFinite(v)) dataError("expected finite quantity value");
        return number(v);
      }
      const text = debugFloat(si);
      return w.cell((decimal === "," ? text.replaceAll(".", ",") : text) + " " + shape.symbol);
    }
    case "variants": return w.cell(shape.tagKeys.get(value.tag));
  }
  throw new Error("unreachable CSV value");
}
function writeCsv(vm, rows, w, columns, decimal, header) {
  const { delimiter, quote } = w;
  if (header) {
    columns.forEach((column, i) => {
      if (i > 0) w.push(delimiter);
      w.cell(column.label);
    });
    w.push("\r\n");
  }
  // Numbers and booleans never contain the default quote, a CR or LF.
  const direct = decimal === "." && quote === '"' && !/^[0-9A-Za-z.+-]$/u.test(delimiter);
  for (const row of rows) {
    columns.forEach((column, i) => {
      if (i > 0) w.push(delimiter);
      let value = row;
      for (const segment of column.path) value = value.fields[segment];
      writeCsvValue(vm, column.shape, value, w, decimal, direct);
    });
    w.push("\r\n");
  }
  return w.text;
}
// std.csv.Options, read from its record.
function csvOptions(value) {
  const { delimiter, quote, decimal, header, bom, ignore_unknown: ignoreUnknown } = value.fields;
  if ((decimal !== "." && decimal !== ",") || delimiter === decimal) dataError("invalid CSV delimiter or decimal separator");
  if (quote === decimal) dataError("CSV quote must differ from the decimal separator");
  csvDialect(delimiter, quote);
  return { delimiter, quote, decimal, header, bom, ignoreUnknown };
}
function csvDialect(delimiter, quote) {
  if (["\r", "\n", "\0", "﻿"].includes(delimiter)) dataError("invalid CSV delimiter");
  if (!/^[!-/:-@[-`{-~]$/u.test(quote)) dataError("CSV quote must be ASCII punctuation");
  if (quote === delimiter) dataError("CSV quote must differ from the delimiter");
}
function csvCodec(vm, shape, op, args) {
  shape = prepared(shape);
  switch (op) {
    case "Csv.decode_options": {
      const options = csvOptions(args[1]);
      return new CsvReader(codecInput(args[0])).table(vm, shape, options, true);
    }
    case "Csv.decode_record": {
      const options = csvOptions(args[2]);
      const header = options.header ? [...args[0]] : undefined;
      const plan = new CsvPlan(shape, header, options.ignoreUnknown, true);
      const cells = [...args[1]].map(cell => cell.fields.length ? [cell.fields[0], true] : ["", false]);
      return plan.build(vm, cells, options.decimal, label => label === undefined ? "CSV record: " : "CSV column " + label + ": ");
    }
    case "Csv.records": {
      const options = csvOptions(args[1]);
      return new CsvReader(codecInput(args[0])).records(options, vm.span);
    }
    case "Csv.record_at": return csvRecordAt(args[0], args[1], csvOptions(args[2]), vm.span);
    case "Csv.encode_options": {
      const options = csvOptions(args[1]);
      const w = new CsvWriter(options.delimiter, options.quote);
      if (options.bom) w.push("﻿");
      return writeCsv(vm, args[0], w, csvColumns(shape.t, [], []), options.decimal, options.header);
    }
  }
  const delimiter = args[1] ?? ",", decimal = args[2] ?? ".";
  if (['"', "\r", "\n", "\0", "﻿"].includes(delimiter)) dataError("invalid CSV delimiter");
  if (decimal !== "." && decimal !== ",") dataError("expected '.' or ',' decimal mark");
  switch (op) {
    case "Csv.columns": return new CsvReader(codecInput(args[0])).columns(delimiter, vm.span);
    case "Csv.decode":
    case "Csv.decode_with": {
      const options = { delimiter, quote: '"', decimal, header: true, ignoreUnknown: false };
      return new CsvReader(codecInput(args[0])).table(vm, shape, options, false);
    }
    default: {
      const columns = csvColumns(shape.t, [], []);
      if (op === "Csv.encode_sorted") columns.sort((a, b) => pathOrder(a.path, b.path) || codeOrder(a.label, b.label));
      return writeCsv(vm, args[0], new CsvWriter(delimiter, '"'), columns, decimal, true);
    }
  }
}
