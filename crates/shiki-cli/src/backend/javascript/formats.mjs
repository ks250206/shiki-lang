// `Toml` and `Yaml` typed conversions (ADR 0178): formats.rs over the shape
// literals of schema.rs. A value passes through a JSON-like tree as in the
// interpreter: null, booleans, bigint integers, number floats, strings,
// arrays and Maps whose keys are visited in code point order (BTreeMap).
// TOML adds dates and times, which decoding rejects.
class TomlDatetime {
  constructor(text) { this.text = text; }
}
// formats.rs keeps its own limits, below the JSON codec's (ADR 0211).
const FORMAT_MAX_BYTES = 4 * 1024 * 1024;
const FORMAT_MAX_VALUES = 262144;
const fmtKeys = map => [...map.keys()].sort(codeOrder);
function fmtCharge(bytes, add) {
  bytes.n += add;
  if (bytes.n > FORMAT_MAX_BYTES) dataError("output exceeds 4 MiB");
}
function fmtCount(state) {
  if (state.remaining === 0) dataError("too many values");
  state.remaining--;
}
function fmtFloat(n, message = "expected finite number or boolean") {
  if (!Number.isFinite(n)) dataError(message);
  return n;
}
const fmtInt = v => typeof v === "bigint" ? v : BigInt(v);

// to_json_value: a Shiki value as a tree, charging the estimated size.
function fmtMapInto(vm, shape, values, bytes, out) {
  for (const field of declaredOrder(shape)) {
    if (shape.skipped.has(field)) continue;
    const value = values[field];
    if (shape.skippedNone.has(field) && value.tag === "None") continue;
    if (shape.flattened.has(field)) {
      const inner = prepared(shape.shapes.get(field));
      if (inner.k === "record") fmtMapInto(vm, inner, value.fields, bytes, out);
      else {
        for (const key of fmtKeys(value)) {
          if (out.has(key)) dataError("flattened map key " + rustDebug(key) + " collides with struct field");
          fmtCharge(bytes, utf8Size(key) + 2);
          out.set(key, fmtTree(vm, inner.t, value.get(key), bytes));
        }
      }
      continue;
    }
    const key = wireKey(shape, field, "serde");
    if (out.has(key)) dataError("flattened key " + rustDebug(key) + " collides with struct field");
    fmtCharge(bytes, utf8Size(key) + 2);
    out.set(key, fmtTree(vm, shape.shapes.get(field), value, bytes));
  }
}
function fmtFields(vm, shapes, values, bytes) {
  return shapes.map((s, i) => fmtTree(vm, s, values[i], bytes));
}
function fmtTree(vm, shape, value, bytes) {
  if (shape.k === "ref") return codecNested(shape, s => fmtTree(vm, s, value, bytes));
  shape = prepared(shape);
  switch (shape) {
    case "Text": fmtCharge(bytes, utf8Size(value)); return value;
    case "Char": fmtCharge(bytes, utf8Size(value)); return value;
    case "Bool": fmtCharge(bytes, value ? 4 : 5); return value;
    case "Int": {
      const n = fmtInt(value);
      fmtCharge(bytes, n < 0n ? 2 : 1);
      return n;
    }
    case "Float": fmtCharge(bytes, 1); return fmtFloat(value);
  }
  switch (shape.k) {
    case "quantity": {
      const si = value.value;
      if (!Number.isFinite(si)) dataError("expected finite quantity value");
      if (shape.fixed) {
        fmtCharge(bytes, 8);
        return fmtFloat((si - shape.fixed[1]) / shape.fixed[0], "expected finite quantity value");
      }
      fmtCharge(bytes, utf8Size(shape.symbol) + 24);
      return new Map([["unit", shape.symbol], ["value", si]]);
    }
    case "custom": {
      const out = shape.encode(vm.ctx, share(value));
      return fmtTree(vm, shape.t, customResult(out, shape.encodeResult, "custom serialize failed"), bytes);
    }
    case "maybe":
      if (value.fields.length) return fmtTree(vm, shape.t, value.fields[0], bytes);
      fmtCharge(bytes, 4);
      return null;
    case "array": {
      const t = prepared(shape.t);
      if (value.length && (t === "Int" || t === "Float" || t === "Bool")) {
        fmtCharge(bytes, Math.max(value.length * (t === "Bool" ? 5 : 2), 2));
        return value.map(v => t === "Int" ? fmtInt(v) : t === "Float" ? fmtFloat(v) : v);
      }
      fmtCharge(bytes, Math.max(value.length + 1, 2));
      return value.map(v => fmtTree(vm, shape.t, v, bytes));
    }
    case "map": {
      fmtCharge(bytes, 2);
      const out = new Map();
      for (const key of fmtKeys(value)) {
        fmtCharge(bytes, utf8Size(key) + 2);
        out.set(key, fmtTree(vm, shape.t, value.get(key), bytes));
      }
      return out;
    }
    case "tuple":
      fmtCharge(bytes, Math.max(shape.ts.length + 1, 2));
      return fmtFields(vm, shape.ts, value.fields, bytes);
    case "record": {
      fmtCharge(bytes, 2);
      const out = new Map();
      fmtMapInto(vm, shape, value.fields, bytes, out);
      return out;
    }
    case "enumSet": {
      const keys = shape.keys.filter((_, i) => (value.bits >> BigInt(i)) & 1n);
      fmtCharge(bytes, Math.max(keys.length + 1, 2));
      for (const key of keys) fmtCharge(bytes, utf8Size(key));
      return keys;
    }
    case "enumMap": {
      fmtCharge(bytes, 2);
      const out = new Map();
      shape.keys.forEach((key, i) => {
        fmtCharge(bytes, utf8Size(key) + 2);
        out.set(key, fmtTree(vm, shape.t, value.values[i], bytes));
      });
      return out;
    }
    case "variants": {
      const tag = value.tag, values = value.fields, key = shape.tagKeys.get(tag), fields = shape.tagShapes.get(tag);
      const tagging = shape.tagging;
      if (tagging === "external") {
        fmtCharge(bytes, utf8Size(key) + 2);
        if (shape.unitAsString && !values.length) return key;
        return new Map([[key, fmtFields(vm, fields, values, bytes)]]);
      }
      if (tagging === "untagged") {
        if (!values.length) {
          if (shape.unitAsString) {
            fmtCharge(bytes, utf8Size(key) + 2);
            return key;
          }
          fmtCharge(bytes, 4);
          return null;
        }
        if (values.length === 1) return fmtTree(vm, fields[0], values[0], bytes);
        return fmtFields(vm, fields, values, bytes);
      }
      if (tagging.internal !== undefined) {
        const tagKey = tagging.internal;
        fmtCharge(bytes, utf8Size(tagKey) + utf8Size(key) + 6);
        const out = new Map([[tagKey, key]]);
        if (values.length) {
          const payload = prepared(fields[0]);
          if (payload.k === "record") fmtMapInto(vm, payload, values[0].fields, bytes, out);
          else {
            for (const k of fmtKeys(values[0])) {
              if (out.has(k)) dataError("map key " + rustDebug(k) + " collides with enum tag " + rustDebug(tagKey));
              fmtCharge(bytes, utf8Size(k) + 2);
              out.set(k, fmtTree(vm, payload.t, values[0].get(k), bytes));
            }
          }
        }
        return out;
      }
      const [tagKey, contentKey] = tagging.adjacent;
      fmtCharge(bytes, utf8Size(tagKey) + utf8Size(key) + 6);
      const out = new Map([[tagKey, key]]);
      if (values.length) {
        fmtCharge(bytes, utf8Size(contentKey) + 2);
        out.set(contentKey, values.length === 1 ? fmtTree(vm, fields[0], values[0], bytes) : fmtFields(vm, fields, values, bytes));
      }
      return out;
    }
  }
  return dataError("expected finite number or boolean");
}

// from_json_value and from_toml_value share the record logic; `toml`
// selects the TOML rules, where tables and arrays are the only containers.
const fmtIsMap = v => v instanceof Map;
function fmtRecord(vm, shape, map, lenient, state, toml) {
  const values = Object.create(null), buckets = new Map(), owners = new Map();
  let flatMap, catchall;
  for (const field of shape.flatten) {
    const inner = prepared(shape.shapes.get(field));
    if (inner.k === "record") {
      buckets.set(field, new Map());
      const keys = [];
      const hasMap = collectFlatKeys(inner, "serde", keys);
      for (const k of keys) owners.set(k, field);
      if (hasMap) catchall = field;
    } else flatMap = [field, inner.t];
  }
  const entries = [];
  const allow = allowsUnknown(shape, lenient);
  const decode = (s, v) => toml ? tomlValue(vm, s, v, state) : jsonValue(vm, s, v, state);
  for (const key of fmtKeys(map)) {
    const v = map.get(key);
    const field = fieldFor(shape, key, "serde");
    if (field !== undefined) values[field] = prefixed(key, () => decode(shape.shapes.get(field), v));
    else if (owners.has(key)) buckets.get(owners.get(key)).set(key, v);
    else if (flatMap !== undefined) entries.push([key, prefixed(key, () => decode(flatMap[1], v))]);
    else if (catchall !== undefined) buckets.get(catchall).set(key, v);
    else if (!allow) dataError(unknownKey("field", key));
  }
  for (const field of [...buckets.keys()].sort(codeOrder))
    values[field] = fmtRecord(vm, prepared(shape.shapes.get(field)), buckets.get(field), allow, state, toml);
  if (flatMap !== undefined) values[flatMap[0]] = codecMap(entries, vm.span);
  for (const [field, fieldShape] of [...shape.fields].sort((a, b) => codeOrder(a[0], b[0]))) {
    if (field in values) continue;
    const fallback = shape.serdeDefaults.get(field);
    let value;
    if (fallback !== undefined) value = fallbackValue(vm, fallback);
    else if (prepared(fieldShape).k !== "maybe") dataError("missing field " + wireKey(shape, field, "serde"));
    else value = variant("None", [], vm.span);
    fmtCount(state);
    values[field] = value;
  }
  return codecRecord(shape, values, vm.span);
}
function fmtEntriesMap(vm, t, map, state, toml) {
  return codecMap(fmtKeys(map).map(k => [k, prefixed(k, () =>
    toml ? tomlValue(vm, t, map.get(k), state) : jsonValue(vm, t, map.get(k), state))]), vm.span);
}
function fmtEnumMap(vm, shape, map, state, toml) {
  const slots = shape.variants.map(() => undefined);
  for (const k of fmtKeys(map)) {
    const i = shape.keys.indexOf(k);
    if (i < 0) dataError(unknownKey("variant", k));
    slots[i] = prefixed(k, () => toml ? tomlValue(vm, shape.t, map.get(k), state) : jsonValue(vm, shape.t, map.get(k), state));
  }
  slots.forEach((slot, i) => { if (slot === undefined) dataError("missing variant " + shape.keys[i]); });
  return enumMap(shape.name, shape.variants, slots, vm.span);
}
function fmtTagged(vm, shape, map, state, toml) {
  const tagging = shape.tagging;
  const tagKey = tagging.internal ?? tagging.adjacent[0];
  map = new Map(map);
  if (!map.has(tagKey)) dataError("missing tag field " + tagKey);
  const name = map.get(tagKey);
  map.delete(tagKey);
  if (typeof name !== "string") dataError(tagKey + ": expected string");
  const found = shape.tags.find(([, k]) => k === name);
  if (!found) dataError(unknownKey("variant", name));
  const [tag, , fields] = found;
  const decode = (s, v) => toml ? tomlValue(vm, s, v, state) : jsonValue(vm, s, v, state);
  if (tagging.internal !== undefined) {
    if (!fields.length) {
      if (map.size && !allowsUnknown(shape, false)) dataError(unknownKey("field", fmtKeys(map)[0]));
      return variant(tag, [], vm.span);
    }
    const payload = prepared(fields[0]);
    if (payload.k === "record") return variant(tag, [fmtRecord(vm, payload, map, allowsUnknown(shape, false), state, toml)], vm.span);
    return variant(tag, [fmtEntriesMap(vm, payload.t, map, state, toml)], vm.span);
  }
  const contentKey = tagging.adjacent[1];
  const content = map.get(contentKey);
  const hasContent = map.has(contentKey);
  map.delete(contentKey);
  if (map.size && !allowsUnknown(shape, false)) dataError(unknownKey("field", fmtKeys(map)[0]));
  if (!fields.length) {
    if (hasContent) dataError("unexpected content field " + contentKey + " for unit variant");
    return variant(tag, [], vm.span);
  }
  if (!hasContent) dataError("missing content field " + contentKey);
  if (fields.length === 1) return variant(tag, [prefixed(contentKey, () => decode(fields[0], content))], vm.span);
  if (!Array.isArray(content)) dataError(contentKey + ": expected '['");
  if (content.length !== fields.length) dataError(contentKey + ": expected ']'");
  return variant(tag, fields.map((f, i) => prefixed(contentKey, () => decode(f, content[i]))), vm.span);
}
// Data errors of one untagged attempt are discarded; traps propagate.
function fmtAttempt(run) {
  try { return { value: run() }; }
  catch (e) { if (e instanceof CodecData) return undefined; throw e; }
}
function fmtNumberText(n) {
  if (typeof n === "bigint") return String(n);
  return zmijText(n);
}
function jsonValue(vm, shape, value, state) {
  fmtCount(state);
  if (shape.k === "ref") return codecNested(shape, s => jsonValueBody(vm, s, value, state));
  return jsonValueBody(vm, shape, value, state);
}
function jsonValueBody(vm, shape, value, state) {
  shape = prepared(shape);
  switch (shape) {
    case "Text":
      if (typeof value === "string") return value;
      if (value === null || typeof value === "boolean" || typeof value === "bigint" || typeof value === "number")
        dataError("expected a string, found " + (value === null ? "null" : typeof value === "boolean"
          ? "the boolean " + value : "the number " + fmtNumberText(value)) + "; quote the value to keep it as text");
      return dataError("expected a string");
    case "Char":
      if (typeof value !== "string") dataError("expected '\"'");
      if (value === "" || String.fromCodePoint(value.codePointAt(0)).length !== value.length) dataError("expected one character");
      return value;
    case "Bool":
      if (typeof value !== "boolean") dataError("expected true or false");
      return value;
    case "Int":
      if (typeof value === "bigint") {
        if (value < -(2n ** 63n) || value >= 2n ** 63n) dataError("expected signed 64-bit integer");
        return value;
      }
      if (typeof value === "number") dataError("expected signed 64-bit integer");
      return dataError("expected decimal digits");
    case "Float":
      if (typeof value === "bigint") return Number(value);
      if (typeof value === "number") return fmtFloat(value, "expected finite F64");
      return dataError("expected decimal digits");
  }
  switch (shape.k) {
    case "quantity": {
      if (shape.fixed) {
        if (typeof value !== "bigint" && typeof value !== "number") dataError("expected numeric quantity");
        return quantityValue(shape, fmtFloat(Number(value), "expected finite F64") * shape.fixed[0] + shape.fixed[1]);
      }
      if (fmtIsMap(value)) {
        const map = new Map(value);
        if (!map.has("value")) dataError("missing field value");
        if (!map.has("unit")) dataError("missing field unit");
        const raw = map.get("value"), unit = map.get("unit");
        map.delete("value");
        map.delete("unit");
        if (map.size) dataError(unknownKey("field", fmtKeys(map)[0]));
        if (typeof raw !== "bigint" && typeof raw !== "number") dataError("value: expected finite F64");
        const n = fmtFloat(Number(raw), "value: expected finite F64");
        if (typeof unit !== "string") dataError("unit: expected string");
        return quantityValue(shape, unitValue(shape, n, unit));
      }
      if (typeof value === "string") return quantityText(shape, value, ".");
      return dataError('expected quantity object {"value", "unit"} or string');
    }
    case "custom": {
      const wire = jsonValue(vm, shape.t, value, state);
      return customResult(shape.decode(vm.ctx, wire), shape.decodeResult, "custom deserialize failed");
    }
    case "maybe":
      // `null` is the inner None of Option[Option[T]] (ADR 0205).
      if (value === null && prepared(shape.t).k !== "maybe") return variant("None", [], vm.span);
      return variant("Some", [jsonValue(vm, shape.t, value, state)], vm.span);
    case "array": {
      if (!Array.isArray(value)) dataError("expected '['");
      const t = prepared(shape.t);
      if (value.length && (t === "Int" || t === "Float" || t === "Bool")) {
        return array(value.map(x => {
          fmtCount(state);
          if (t === "Bool") {
            if (typeof x !== "boolean") dataError("expected true or false");
            return x;
          }
          if (typeof x === "bigint") {
            if (t === "Float") return Number(x);
            if (x < -(2n ** 63n) || x >= 2n ** 63n) dataError("expected signed 64-bit integer");
            return x;
          }
          if (typeof x !== "number") dataError("expected decimal digits");
          if (t === "Int") dataError("expected signed 64-bit integer");
          return fmtFloat(x, "expected finite F64");
        }), vm.span);
      }
      return array(value.map(x => jsonValue(vm, shape.t, x, state)), vm.span);
    }
    case "map":
      if (!fmtIsMap(value)) dataError("expected '{'");
      return fmtEntriesMap(vm, shape.t, value, state, false);
    case "tuple":
      if (!Array.isArray(value) || value.length !== shape.ts.length) dataError("expected tuple array");
      return variant("@tuple", shape.ts.map((s, i) => jsonValue(vm, s, value[i], state)), vm.span);
    case "record":
      if (!fmtIsMap(value)) dataError("expected '{'");
      return fmtRecord(vm, shape, value, false, state, false);
    case "enumSet": {
      if (!Array.isArray(value)) dataError("expected '['");
      let bits = 0n;
      for (const x of value) {
        fmtCount(state);
        if (typeof x !== "string") dataError("expected '\"'");
        const i = shape.keys.indexOf(x);
        if (i < 0) dataError(unknownKey("variant", x));
        bits |= 1n << BigInt(i);
      }
      return enumSet(shape.name, shape.variants, bits, vm.span);
    }
    case "enumMap":
      if (!fmtIsMap(value)) dataError("expected '{'");
      return fmtEnumMap(vm, shape, value, state, false);
    case "variants": {
      const tagging = shape.tagging;
      if (tagging === "external") {
        if (shape.unitAsString && typeof value === "string") {
          const found = shape.tags.find(([, k, fields]) => !fields.length && k === value);
          if (!found) dataError(unknownKey("variant", value));
          return variant(found[0], [], vm.span);
        }
        if (!fmtIsMap(value) || value.size !== 1) dataError("expected '{'");
        const [[k, v]] = value;
        const found = shape.tags.find(([, key, fields]) => key === k && !(shape.unitAsString && !fields.length));
        if (!found) dataError(unknownKey("variant", k));
        if (!Array.isArray(v)) dataError("expected '['");
        if (v.length !== found[2].length) dataError("expected ']'");
        return variant(found[0], found[2].map((f, i) => jsonValue(vm, f, v[i], state)), vm.span);
      }
      if (tagging === "untagged") {
        for (const tag of shape.order) {
          const fields = shape.tagShapes.get(tag);
          const attempt = fmtAttempt(() => {
            if (!fields.length) {
              if (shape.unitAsString) {
                if (value !== shape.tagKeys.get(tag)) dataError("unit variant mismatch");
                return variant(tag, [], vm.span);
              }
              if (value !== null) dataError("expected null");
              return variant(tag, [], vm.span);
            }
            if (fields.length === 1) return variant(tag, [jsonValue(vm, fields[0], value, state)], vm.span);
            if (!Array.isArray(value) || value.length !== fields.length) dataError("expected array");
            return variant(tag, fields.map((f, i) => jsonValue(vm, f, value[i], state)), vm.span);
          });
          if (attempt) return attempt.value;
        }
        return dataError("no variant of " + shape.short + " matched input");
      }
      if (!fmtIsMap(value)) dataError("expected '{'");
      return fmtTagged(vm, shape, value, state, false);
    }
  }
}

// from_toml_table and from_toml_value.
function tomlTable(vm, shape, table, state) {
  if (shape.k === "ref") return codecNested(shape, s => tomlTable(vm, s, table, state));
  shape = prepared(shape);
  if (shape.k === "maybe") {
    fmtCount(state);
    return variant("Some", [tomlTable(vm, shape.t, table, state)], vm.span);
  }
  if (shape.k === "custom") {
    const wire = tomlTable(vm, shape.t, table, state);
    return customResult(shape.decode(vm.ctx, wire), shape.decodeResult, "custom deserialize failed");
  }
  fmtCount(state);
  switch (shape.k) {
    case "quantity": {
      if (shape.fixed) break;
      const map = new Map(table);
      if (!map.has("value")) dataError("missing field value");
      if (!map.has("unit")) dataError("missing field unit");
      const raw = map.get("value"), unit = map.get("unit");
      map.delete("value");
      map.delete("unit");
      if (map.size) dataError(unknownKey("field", fmtKeys(map)[0]));
      let n;
      if (typeof raw === "number" && Number.isFinite(raw)) n = raw;
      else if (typeof raw === "bigint") n = Number(raw);
      else dataError("value: expected finite F64");
      if (typeof unit !== "string") dataError("unit: expected string");
      return quantityValue(shape, unitValue(shape, n, unit));
    }
    case "map": return fmtEntriesMap(vm, shape.t, table, state, true);
    case "record": return fmtRecord(vm, shape, table, false, state, true);
    case "enumMap": return fmtEnumMap(vm, shape, table, state, true);
    case "variants": {
      const tagging = shape.tagging;
      if (tagging === "external") {
        if (table.size !== 1) break;
        const [[k, v]] = table;
        const found = shape.tags.find(([, key, fields]) => key === k && !(shape.unitAsString && !fields.length));
        if (!found) dataError(unknownKey("variant", k));
        if (!Array.isArray(v)) dataError("expected '['");
        if (v.length !== found[2].length) dataError("expected ']'");
        return variant(found[0], found[2].map((f, i) => tomlValue(vm, f, v[i], state)), vm.span);
      }
      if (tagging === "untagged") {
        for (const tag of shape.order) {
          const fields = shape.tagShapes.get(tag);
          if (fields.length !== 1) continue;
          const attempt = fmtAttempt(() => tomlTable(vm, fields[0], table, state));
          if (attempt) return variant(tag, [attempt.value], vm.span);
        }
        return dataError("no variant of " + shape.short + " matched input");
      }
      return fmtTagged(vm, shape, table, state, true);
    }
  }
  return dataError("expected TOML table");
}
function tomlScalarCheck(x, state) {
  if (typeof x === "number" && !Number.isFinite(x)) dataError("TOML: non-finite number");
  if (x instanceof TomlDatetime) dataError("TOML: quote dates and times");
  fmtCount(state);
  if (fmtIsMap(x)) dataError("expected TOML table");
}
function tomlValue(vm, shape, value, state) {
  if (typeof value === "number" && !Number.isFinite(value)) dataError("TOML: non-finite number");
  if (value instanceof TomlDatetime) dataError("TOML: quote dates and times");
  if (shape.k === "ref") return codecNested(shape, s => tomlValue(vm, s, value, state));
  shape = prepared(shape);
  if (shape.k === "maybe") {
    fmtCount(state);
    return variant("Some", [tomlValue(vm, shape.t, value, state)], vm.span);
  }
  if (shape.k === "custom") {
    const wire = tomlValue(vm, shape.t, value, state);
    return customResult(shape.decode(vm.ctx, wire), shape.decodeResult, "custom deserialize failed");
  }
  if (fmtIsMap(value)) return tomlTable(vm, shape, value, state);
  fmtCount(state);
  switch (shape) {
    case "Text":
      if (typeof value !== "string") dataError("expected '\"'");
      return value;
    case "Char":
      if (typeof value !== "string") dataError("expected '\"'");
      if (value === "" || String.fromCodePoint(value.codePointAt(0)).length !== value.length) dataError("expected one character");
      return value;
    case "Bool":
      if (typeof value !== "boolean") dataError("expected true or false");
      return value;
    case "Int":
      if (typeof value !== "bigint") dataError("expected signed 64-bit integer");
      return value;
    case "Float":
      if (typeof value === "number") return value;
      if (typeof value === "bigint") return Number(value);
      return dataError("expected finite F64");
  }
  switch (shape.k) {
    case "quantity": {
      if (shape.fixed) {
        if (typeof value !== "number" && typeof value !== "bigint") dataError("expected numeric quantity");
        return quantityValue(shape, Number(value) * shape.fixed[0] + shape.fixed[1]);
      }
      if (typeof value === "string") return quantityText(shape, value, ".");
      return dataError('expected quantity table {"value", "unit"} or string');
    }
    case "array": {
      if (!Array.isArray(value)) dataError("expected '['");
      const t = prepared(shape.t);
      if (value.length && (t === "Int" || t === "Float" || t === "Bool")) {
        return array(value.map(x => {
          tomlScalarCheck(x, state);
          if (t === "Int") {
            if (typeof x !== "bigint") dataError("expected signed 64-bit integer");
            return x;
          }
          if (t === "Float") {
            if (typeof x === "number") return x;
            if (typeof x === "bigint") return Number(x);
            return dataError("expected finite F64");
          }
          if (typeof x !== "boolean") dataError("expected true or false");
          return x;
        }), vm.span);
      }
      return array(value.map(x => tomlValue(vm, shape.t, x, state)), vm.span);
    }
    case "tuple":
      if (!Array.isArray(value) || value.length !== shape.ts.length) dataError("expected tuple array");
      return variant("@tuple", shape.ts.map((s, i) => tomlValue(vm, s, value[i], state)), vm.span);
    case "enumSet": {
      if (!Array.isArray(value)) dataError("expected '['");
      let bits = 0n;
      for (const x of value) {
        tomlScalarCheck(x, state);
        if (typeof x !== "string") dataError("expected '\"'");
        const i = shape.keys.indexOf(x);
        if (i < 0) dataError(unknownKey("variant", x));
        bits |= 1n << BigInt(i);
      }
      return enumSet(shape.name, shape.variants, bits, vm.span);
    }
    case "variants": {
      const tagging = shape.tagging;
      if (tagging === "external" && shape.unitAsString) {
        if (typeof value !== "string") dataError("expected '{'");
        const found = shape.tags.find(([, k, fields]) => !fields.length && k === value);
        if (!found) dataError(unknownKey("variant", value));
        return variant(found[0], [], vm.span);
      }
      if (tagging === "untagged") {
        for (const tag of shape.order) {
          const fields = shape.tagShapes.get(tag);
          const attempt = fmtAttempt(() => {
            if (!fields.length) {
              if (shape.unitAsString) {
                if (value !== shape.tagKeys.get(tag)) dataError("unit variant mismatch");
                return variant(tag, [], vm.span);
              }
              return dataError("TOML cannot represent null unit variant");
            }
            if (fields.length === 1) return variant(tag, [tomlValue(vm, fields[0], value, state)], vm.span);
            if (!Array.isArray(value) || value.length !== fields.length) dataError("expected array");
            return variant(tag, fields.map((f, i) => tomlValue(vm, f, value[i], state)), vm.span);
          });
          if (attempt) return attempt.value;
        }
        return dataError("no variant of " + shape.short + " matched input");
      }
      return dataError("expected '{'");
    }
  }
  return dataError("expected '{'");
}

// `Toml.*` and `Yaml.*` (formats.rs `convert`).
function formatCodec(vm, shape, op, args) {
  const yaml = op[0] === "Y";
  if (op.endsWith(".decode")) {
    const text = args[0];
    if (text.length > FORMAT_MAX_BYTES / 3 && utf8Size(text) > FORMAT_MAX_BYTES) dataError("input exceeds 4 MiB");
    const state = { remaining: FORMAT_MAX_VALUES };
    if (yaml) return jsonValue(vm, shape, yamlDocument(text, shape), state);
    const doc = tomlParse(text);
    // Non-finite numbers and dates are rejected before the shape check.
    const pending = [...doc.values()];
    while (pending.length) {
      const item = pending.pop();
      if (typeof item === "number" && !Number.isFinite(item)) dataError("TOML: non-finite number");
      if (item instanceof TomlDatetime) dataError("TOML: quote dates and times");
      if (Array.isArray(item)) pending.push(...item);
      else if (fmtIsMap(item)) pending.push(...item.values());
    }
    return tomlTable(vm, shape, doc, state);
  }
  const tree = fmtTree(vm, shape, args[0], { n: 0 });
  const out = yaml ? yamlWrite(tree) : tomlWrite(tomlFromTree(tree));
  if (out.length > FORMAT_MAX_BYTES / 3 && utf8Size(out) > FORMAT_MAX_BYTES) dataError("encoded document exceeds 4 MiB");
  return out;
}

// json_to_toml: no nulls; integers are i64, other numbers finite floats.
function tomlFromTree(v) {
  if (v === null) dataError("TOML does not support null values; use @serde(skip_if_none)");
  if (Array.isArray(v)) return v.map(tomlFromTree);
  if (fmtIsMap(v)) {
    const out = new Map();
    for (const k of fmtKeys(v)) out.set(k, tomlFromTree(v.get(k)));
    return out;
  }
  if (typeof v === "number" && !Number.isFinite(v)) dataError("TOML: expected signed 64-bit integer or finite float");
  return v;
}

// toml_writer: strings and keys in their "default" encodings.
const tomlBare = s => /^[A-Za-z0-9_-]+$/u.test(s);
function tomlEscaped(s, ml) {
  let out = "", quotes = 0;
  for (const c of s) {
    const b = c.charCodeAt(0);
    if (c === '"') {
      quotes++;
      if (quotes > (ml ? 2 : 0)) { out += '\\"'; quotes = 0; continue; }
      out += c;
      continue;
    }
    quotes = 0;
    if (c.length > 1 || b > 0x7f) out += c;
    else if (b === 8) out += "\\b";
    else if (b === 9) out += "\\t";
    else if (b === 10) out += ml ? "\n" : "\\n";
    else if (b === 12) out += "\\f";
    else if (b === 13) out += "\\r";
    else if (b === 0x5c) out += "\\\\";
    else if (b <= 0x1f || b === 0x7f) out += "\\u" + b.toString(16).toUpperCase().padStart(4, "0");
    else out += c;
  }
  return out;
}
function tomlString(s) {
  if (/^[A-Za-z0-9_\-./ :]*$/u.test(s)) return '"' + s + '"';
  let single = 0, double = 0, run1 = 0, run2 = 0, codes = false, escape = false, newline = false;
  for (let i = 0; i < s.length; i++) {
    const b = s.charCodeAt(i);
    run1 = b === 0x27 ? run1 + 1 : 0;
    run2 = b === 0x22 ? run2 + 1 : 0;
    single = Math.max(single, run1);
    double = Math.max(double, run2);
    if (b === 0x5c) escape = true;
    else if (b === 10) newline = true;
    else if (b !== 9 && (b <= 0x1f || b === 0x7f)) codes = true;
  }
  if (!codes && !escape && !double && !newline) return '"' + tomlEscaped(s, false) + '"';
  if (!codes && !single && !newline) return "'" + s + "'";
  const ml = (delimiter, body) => delimiter + (newline ? "\n" : "") + body + delimiter;
  if (!codes && !escape && double <= 2) return ml('"""', tomlEscaped(s, true));
  if (!codes && single <= 2) return ml("'''", s);
  return newline ? ml('"""', tomlEscaped(s, true)) : '"' + tomlEscaped(s, false) + '"';
}
function tomlKey(k) {
  if (k !== "" && tomlBare(k)) return k;
  let single = false, double = false, codes = false, escape = false;
  for (let i = 0; i < k.length; i++) {
    const b = k.charCodeAt(i);
    if (b === 0x27) single = true;
    else if (b === 0x22) double = true;
    else if (b === 0x5c) escape = true;
    else if (b !== 9 && (b <= 0x1f || b === 0x7f)) codes = true;
  }
  if (!codes && !escape && !double) return '"' + tomlEscaped(k, false) + '"';
  if (!codes && !single) return "'" + k + "'";
  return '"' + tomlEscaped(k, false) + '"';
}
function tomlFloatText(x) {
  if (Number.isNaN(x)) return "nan";
  if (x === 0) return Object.is(x, -0) ? "-0.0" : "0.0";
  return Number.isInteger(x) ? numberText(x) + ".0" : numberText(x);
}
const tomlIsTable = fmtIsMap;
const tomlIsTables = v => Array.isArray(v) && v.length > 0 && v.every(tomlIsTable);
function tomlInline(v) {
  if (typeof v === "string") return tomlString(v);
  if (typeof v === "bigint" || typeof v === "boolean") return String(v);
  if (typeof v === "number") return tomlFloatText(v);
  if (Array.isArray(v)) return "[" + v.map(tomlInline).join(", ") + "]";
  const keys = fmtKeys(v);
  if (!keys.length) return "{}";
  return "{ " + keys.map(k => tomlKey(k) + " = " + tomlInline(v.get(k))).join(", ") + " }";
}
// The document serializer: a table's key-value lines, then its child
// tables and arrays of tables in key order. An empty leaf table keeps its
// header; a parent with only children is implied by them.
function tomlWrite(root) {
  if (!tomlIsTable(root)) {
    const kind = typeof root === "string" ? "str" : typeof root === "boolean" ? "bool"
      : typeof root === "bigint" ? "i64" : typeof root === "number" ? "f64" : "array";
    dataError("unsupported " + kind + " type");
  }
  const sections = [];
  const table = (map, path, header) => {
    const keys = fmtKeys(map);
    const body = [], children = [];
    for (const k of keys) {
      const v = map.get(k);
      if (tomlIsTable(v) || tomlIsTables(v)) children.push(k);
      else body.push(tomlKey(k) + " = " + tomlInline(v) + "\n");
    }
    if (header !== undefined && (body.length || !children.length || header.startsWith("[[")))
      sections.push(header + "\n" + body.join(""));
    else if (header === undefined && body.length) sections.push(body.join(""));
    for (const k of children) {
      const v = map.get(k), key = (path ? path + "." : "") + tomlKey(k);
      if (tomlIsTable(v)) table(v, key, "[" + key + "]");
      else for (const item of v) table(item, key, "[[" + key + "]]");
    }
  };
  table(root, "", undefined);
  return sections.join("\n");
}

// serde_json's Display of a float (zmij): fixed notation for decimal
// exponents -5..=15, else one digit, a fraction and a signed exponent.
function fmtDigits(abs) {
  const text = shortest(abs);
  if (text.includes("e")) {
    const [m, e] = text.split("e");
    return [m.replace(".", ""), Number(e)];
  }
  const [whole, fraction = ""] = text.split(".");
  if (whole !== "0") return [(whole + fraction).replace(/0+$/u, "") || "0", whole.length - 1];
  const lead = fraction.length - fraction.replace(/^0+/u, "").length;
  return [fraction.slice(lead).replace(/0+$/u, ""), -lead - 1];
}
function zmijText(x) {
  if (x === 0) return Object.is(x, -0) ? "-0.0" : "0.0";
  const sign = x < 0 ? "-" : "";
  const [digits, exp] = fmtDigits(Math.abs(x));
  if (exp >= -5 && exp <= 15) {
    if (digits.length - 1 <= exp) return sign + digits.padEnd(exp + 1, "0") + ".0";
    if (exp >= 0) return sign + digits.slice(0, exp + 1) + "." + digits.slice(exp + 1);
    return sign + "0." + "0".repeat(-exp - 1) + digits;
  }
  return sign + digits[0] + (digits.length > 1 ? "." + digits.slice(1) : "") + "e" + (exp < 0 ? "-" : "+") + Math.abs(exp);
}

// ---- TOML reading: toml_parser's lexer and event parser (syntax errors),
// then toml's document builder (decoding and table errors), then the
// conversion of numbers in key order. The first reported error wins.
class TomlFail {
  constructor(message) { this.message = message; }
}
function tomlFail(description, expected) {
  throw new TomlFail(expected === undefined ? description
    : description + ", expected " + (expected.length ? expected.join(", ") : "nothing"));
}
const [T_DOT, T_EQ, T_COMMA, T_LSQ, T_RSQ, T_LCU, T_RCU, T_WS, T_COMMENT, T_NL, T_LIT, T_BASIC, T_MLLIT, T_MLBASIC, T_ATOM, T_EOF] =
  [...Array(16).keys()];
const tomlStringKind = k => k >= T_LIT && k <= T_MLBASIC;
function tomlLex(s) {
  const out = [], n = s.length;
  let i = s.startsWith("﻿") ? 1 : 0;
  const single = { ".": T_DOT, "=": T_EQ, ",": T_COMMA, "[": T_LSQ, "]": T_RSQ, "{": T_LCU, "}": T_RCU, "\n": T_NL };
  while (i < n) {
    const a = i, c = s[i];
    let k;
    if (single[c] !== undefined) { k = single[c]; i++; }
    else if (c === " " || c === "\t") { k = T_WS; while (i < n && (s[i] === " " || s[i] === "\t")) i++; }
    else if (c === "#") { k = T_COMMENT; while (i < n && s[i] !== "\r" && s[i] !== "\n") i++; }
    else if (c === "\r") { k = T_NL; i += s[i + 1] === "\n" ? 2 : 1; }
    else if (c === "'" && s.startsWith("'''", i)) {
      k = T_MLLIT;
      const j = s.indexOf("'''", i + 3);
      i = j < 0 ? n : j + 3;
      if (s[i] === "'") { i++; if (s[i] === "'") i++; }
    } else if (c === "'") {
      k = T_LIT;
      i++;
      while (i < n && s[i] !== "'" && s[i] !== "\n") i++;
      if (s[i] === "'") i++;
    } else if (c === '"' && s.startsWith('"""', i)) {
      k = T_MLBASIC;
      i += 3;
      for (;;) {
        let j = i;
        while (j < n && s[j] !== "\\" && !s.startsWith('"""', j)) j++;
        if (j >= n) { i = n; break; }
        if (s[j] === '"') { i = j + 3; break; }
        i = j + 1;
        if (s[i] === "\\" || s[i] === '"') i++;
      }
      if (s[i] === '"') { i++; if (s[i] === '"') i++; }
    } else if (c === '"') {
      k = T_BASIC;
      i++;
      for (;;) {
        let j = i;
        while (j < n && s[j] !== '"' && s[j] !== "\\" && s[j] !== "\n") j++;
        if (j >= n) { i = n; break; }
        if (s[j] === '"') { i = j + 1; break; }
        if (s[j] === "\n") { i = j; break; }
        i = j + 1;
        if (s[i] === "\\" || s[i] === '"') i++;
      }
    } else {
      k = T_ATOM;
      while (i < n && !".=,[]{} \t#\r\n".includes(s[i])) i++;
    }
    out.push({ k, a, b: i });
  }
  out.push({ k: T_EOF, a: i, b: i });
  return out;
}
const [E_STD_OPEN, E_STD_CLOSE, E_AOT_OPEN, E_AOT_CLOSE, E_TAB_OPEN, E_TAB_CLOSE, E_ARR_OPEN, E_ARR_CLOSE,
  E_KEY, E_KEY_SEP, E_KEY_VAL_SEP, E_SCALAR, E_VALUE_SEP, E_WS, E_COMMENT, E_NL, E_ERROR] = [...Array(17).keys()];
const TOML_LIMIT = 80;
// Pass one: the token parser with toml_parser's recursion guard and
// whitespace validation; it emits the events the builder reads.
function tomlEvents(src) {
  const t = tomlLex(src), events = [];
  let p = 0, depth = 0, keyDepth = 0;
  const next = () => p < t.length ? t[p++] : undefined;
  const first = () => t[p];
  const encodingOf = k => tomlStringKind(k) ? k : null;
  const ev = (k, a, b, enc = null) => {
    if (k === E_KEY) {
      if (keyDepth++ > TOML_LIMIT) tomlFail("cannot recurse further; max recursion depth met");
    } else if (k === E_KEY_VAL_SEP || k === E_STD_CLOSE || k === E_AOT_CLOSE) keyDepth = 0;
    if (k === E_TAB_OPEN || k === E_ARR_OPEN) {
      if (++depth > TOML_LIMIT) tomlFail("cannot recurse further; max recursion depth met");
    } else if (k === E_TAB_CLOSE || k === E_ARR_CLOSE) depth--;
    events.push({ k, a, b, enc });
  };
  const newline = tok => {
    if (src.slice(tok.a, tok.b) === "\r") tomlFail("carriage return must be followed by newline", ["newline"]);
    ev(E_NL, tok.a, tok.b);
  };
  const comment = tok => {
    for (let i = tok.a; i < tok.b; i++) {
      const c = src.charCodeAt(i);
      if (!(c === 9 || (c >= 0x20 && c <= 0x7e) || c >= 0x80)) tomlFail("invalid comment character", ["printable characters"]);
    }
    ev(E_COMMENT, tok.a, tok.b);
    const tok2 = next();
    if (!tok2 || tok2.k === T_EOF) return;
    if (tok2.k === T_NL) return newline(tok2);
    tomlFail("unexpected content between comment and newline", ["newline"]);
  };
  const optWs = () => { if (first() && first().k === T_WS) { const w = next(); ev(E_WS, w.a, w.b); } };
  const ignoreToNewline = () => {
    let tok;
    while ((tok = next())) {
      if (tok.k === T_COMMENT) return comment(tok);
      if (tok.k === T_NL) return newline(tok);
      if (tok.k === T_EOF) return;
      ev(tok.k === T_WS ? E_WS : E_ERROR, tok.a, tok.b);
    }
  };
  const wsCommentNewline = () => {
    let tok;
    while ((tok = next())) {
      if (tok.k === T_COMMENT) return comment(tok);
      if (tok.k === T_WS) { ev(E_WS, tok.a, tok.b); continue; }
      if (tok.k === T_NL) return newline(tok);
      if (tok.k === T_EOF) return;
      tomlFail("unexpected key or value", ["newline", "`#`"]);
    }
  };
  const stops = new Set([T_EQ, T_COMMA, T_LSQ, T_RSQ, T_LCU, T_RCU, T_COMMENT, T_NL, T_EOF]);
  const optDotKeys = () => {
    optWs();
    let success = true;
    dot: while (first() && first().k === T_DOT) {
      const dot = next();
      ev(E_KEY_SEP, dot.a, dot.b);
      let tok;
      while ((tok = next())) {
        if (stops.has(tok.k)) {
          ev(E_KEY, tok.a, tok.a);
          p--;
          success = false;
          break dot;
        }
        if (tok.k === T_WS) { ev(E_WS, tok.a, tok.b); continue; }
        if (tok.k === T_DOT) { ev(E_KEY, tok.a, tok.a); ev(E_KEY_SEP, tok.a, tok.b); continue; }
        ev(E_KEY, tok.a, tok.b, encodingOf(tok.k));
        optWs();
        continue dot;
      }
      ev(E_KEY, dot.b, dot.b);
    }
    return success;
  };
  const key = description => {
    let tok;
    while ((tok = next())) {
      if (stops.has(tok.k)) { ev(E_KEY, tok.a, tok.a); p--; return false; }
      if (tok.k === T_WS) { ev(E_WS, tok.a, tok.b); continue; }
      if (tok.k === T_DOT) { ev(E_KEY, tok.a, tok.a); ev(E_KEY_SEP, tok.a, tok.b); continue; }
      ev(E_KEY, tok.a, tok.b, encodingOf(tok.k));
      return optDotKeys();
    }
    return tomlFail(description, ["key"]);
  };
  const scalarStops = new Set([T_COMMENT, T_COMMA, T_NL, T_EOF, T_EQ, T_LCU, T_RCU, T_LSQ, T_RSQ, T_LIT, T_BASIC, T_MLLIT, T_MLBASIC]);
  const scalar = tok => {
    if (tomlStringKind(tok.k)) return ev(E_SCALAR, tok.a, tok.b, tok.k);
    let end = tok.b, nx;
    while ((nx = first())) {
      if (scalarStops.has(nx.k)) break;
      if (nx.k === T_WS) {
        if (t[p + 1] && t[p + 1].k === T_ATOM) { end = t[p + 1].b; p += 2; continue; }
        break;
      }
      end = nx.b;
      p++;
    }
    return ev(E_SCALAR, tok.a, end);
  };
  const array = open => {
    ev(E_ARR_OPEN, open.a, open.b);
    let needsValue = true, tok;
    const comma = () => { if (!needsValue) tomlFail("missing comma between array elements", ["`,`"]); };
    while ((tok = next())) {
      if (tok.k === T_EOF) break;
      switch (tok.k) {
        case T_COMMENT: comment(tok); break;
        case T_WS: ev(E_WS, tok.a, tok.b); break;
        case T_NL: newline(tok); break;
        case T_COMMA:
          if (needsValue) tomlFail("extra comma in array", ["value"]);
          ev(E_VALUE_SEP, tok.a, tok.b);
          needsValue = true;
          break;
        case T_EQ: tomlFail("unexpected `=` in array", ["value", "`]`"]); break;
        case T_LCU: comma(); table(tok); needsValue = false; break;
        case T_RCU: comma(); tomlFail("missing inline table opening", ["`{`"]); break;
        case T_LSQ: comma(); array(tok); needsValue = false; break;
        case T_RSQ: ev(E_ARR_CLOSE, tok.a, tok.b); return;
        default: comma(); scalar(tok); needsValue = false;
      }
    }
    tomlFail("unclosed array", ["`]`"]);
  };
  const table = open => {
    ev(E_TAB_OPEN, open.a, open.b);
    const KEY = 0, EQUALS = 1, VALUE = 2, COMMA = 3;
    const expected = [["key"], ["`=`"], ["value"], ["`,`"]];
    let state = KEY, tok;
    while ((tok = next())) {
      if (tok.k === T_EOF) break;
      switch (tok.k) {
        case T_COMMENT: comment(tok); break;
        case T_WS: ev(E_WS, tok.a, tok.b); break;
        case T_NL: newline(tok); break;
        case T_COMMA:
          if (state !== COMMA) tomlFail("extra comma in inline table", expected[state]);
          ev(E_VALUE_SEP, tok.a, tok.b);
          state = KEY;
          break;
        case T_EQ:
          if (state === VALUE || state === COMMA) tomlFail("extra assignment between key-value pairs", expected[state]);
          if (state === KEY) ev(E_KEY, tok.a, tok.a);
          ev(E_KEY_VAL_SEP, tok.a, tok.b);
          state = VALUE;
          break;
        case T_LCU: case T_LSQ:
          if (state === KEY || state === COMMA) tomlFail("missing key for inline table element", expected[state]);
          if (state === EQUALS) tomlFail("missing assignment between key-value pairs", expected[state]);
          if (tok.k === T_LCU) table(tok); else array(tok);
          state = COMMA;
          break;
        case T_RCU:
          if (state === EQUALS) ev(E_KEY_VAL_SEP, tok.a, tok.a);
          if (state === EQUALS || state === VALUE) ev(E_SCALAR, tok.a, tok.a, T_LIT);
          ev(E_TAB_CLOSE, tok.a, tok.b);
          return;
        case T_RSQ:
          if (state !== VALUE) tomlFail("invalid inline table element", expected[state]);
          tomlFail("missing array opening", ["`[`"]);
          break;
        default:
          if (state === EQUALS) tomlFail("missing assignment between key-value pairs", expected[state]);
          if (state === COMMA) tomlFail("missing comma between key-value pairs", expected[state]);
          if (state === VALUE) { scalar(tok); state = COMMA; break; }
          if (tok.k === T_DOT) { ev(E_KEY, tok.a, tok.a); p--; }
          else ev(E_KEY, tok.a, tok.b, encodingOf(tok.k));
          optDotKeys();
          state = EQUALS;
      }
    }
    tomlFail("unclosed inline table", ["`}`"]);
  };
  const value = () => {
    let tok;
    for (;;) {
      tok = next();
      if (!tok) tomlFail("missing value", ["value"]);
      if (tok.k !== T_EQ) break;
      tomlFail("extra `=`", []);
    }
    switch (tok.k) {
      case T_COMMENT: case T_COMMA: case T_NL: case T_EOF: case T_WS:
        ev(E_SCALAR, tok.a, tok.a);
        p--;
        return;
      case T_LCU: return table(tok);
      case T_RCU: return tomlFail("missing inline table opening", ["`{`"]);
      case T_LSQ: return array(tok);
      case T_RSQ: return tomlFail("missing array opening", ["`[`"]);
      default: return scalar(tok);
    }
  };
  const keyValSep = eq => {
    ev(E_KEY_VAL_SEP, eq.a, eq.b);
    optWs();
    value();
    wsCommentNewline();
  };
  const expressionKey = (tok, enc, dotted) => {
    if (dotted) { ev(E_KEY, tok.a, tok.a); p--; }
    else ev(E_KEY, tok.a, tok.b, enc);
    optDotKeys();
    optWs();
    if (first() && first().k === T_EQ) return keyValSep(next());
    if (first()) tomlFail(dotted ? "missing value for key" : "key with no value", ["`=`"]);
    return ignoreToNewline();
  };
  const header = open => {
    let isArray = false;
    if (first() && first().k === T_LSQ) {
      const second = next();
      isArray = true;
      ev(E_AOT_OPEN, open.a, second.b);
    } else ev(E_STD_OPEN, open.a, open.b);
    optWs();
    const validKey = key("invalid table");
    optWs();
    let success = false;
    if (first() && first().k === T_RSQ) {
      const close = next();
      if (isArray) {
        if (!(first() && first().k === T_RSQ)) tomlFail("unclosed array table", ["`]`"]);
        const second = next();
        ev(E_AOT_CLOSE, close.a, second.b);
      } else ev(E_STD_CLOSE, close.a, close.b);
      success = true;
    } else if (validKey) tomlFail(isArray ? "unclosed array table" : "unclosed table", [isArray ? "`]]`" : "`]`"]);
    if (success) wsCommentNewline(); else ignoreToNewline();
  };
  let tok;
  while ((tok = next())) {
    switch (tok.k) {
      case T_LSQ: header(tok); break;
      case T_RSQ: tomlFail("missing table open", ["`[`"]); break;
      case T_EQ: ev(E_KEY, tok.a, tok.a); keyValSep(tok); break;
      case T_DOT: expressionKey(tok, null, true); break;
      case T_COMMA: case T_RCU: case T_LCU: tomlFail("invalid key-value pair", ["key"]); break;
      case T_WS: ev(E_WS, tok.a, tok.b); break;
      case T_NL: newline(tok); break;
      case T_COMMENT: comment(tok); break;
      case T_EOF: return events;
      default: expressionKey(tok, encodingOf(tok.k), false);
    }
  }
  return events;
}

// Pass two: decoding of keys and scalars (toml_parser's decoder).
const TOML_ESCAPES = ["`b`", "`e`", "`f`", "`n`", "`r`", "`\\`", '`"`', "`x`", "`u`", "`U`"];
const TOML_KEY_CHARS = ["letters", "numbers", "`-`", "`_`"];
const tomlLiteralChar = c => c === 9 || (c >= 0x20 && c <= 0x26) || (c >= 0x28 && c <= 0x7e) || c >= 0x80;
const tomlBasicChar = c => c === 0x20 || c === 9 || c === 0x21 || (c >= 0x23 && c <= 0x5b) || (c >= 0x5d && c <= 0x7e) || c >= 0x80;
const tomlStartNewline = s => s.startsWith("\n") ? s.slice(1) : s.startsWith("\r\n") ? s.slice(2) : s;
function tomlEscape(s, i) {
  const id = s[i];
  const simple = { b: "\b", e: "\x1b", f: "\f", n: "\n", r: "\r", t: "\t", "\\": "\\", '"': '"' };
  if (id !== undefined && simple[id] !== undefined) return [simple[id], i + 1];
  const width = id === "x" ? 2 : id === "u" ? 4 : id === "U" ? 8 : 0;
  if (!width) tomlFail("missing escaped value", TOML_ESCAPES);
  let j = i + 1;
  while (j < s.length && j < i + 1 + width && /[0-9A-Fa-f]/u.test(s[j])) j++;
  if (j - i - 1 !== width) tomlFail("too few unicode value digits", ["unicode hexadecimal value"]);
  const code = parseInt(s.slice(i + 1, j), 16);
  if (code > 0x10ffff || (code >= 0xd800 && code <= 0xdfff)) tomlFail("invalid value", ["unicode hexadecimal value"]);
  return [String.fromCodePoint(code), j];
}
function tomlLiteral(raw) {
  const bad = () => tomlFail("invalid literal string", ["`'`"]);
  let s = raw;
  if (s.startsWith("'")) s = s.slice(1); else bad();
  if (s.endsWith("'")) s = s.slice(0, -1); else bad();
  for (let i = 0; i < s.length; i++)
    if (!tomlLiteralChar(s.charCodeAt(i))) tomlFail("invalid literal string", ["non-single-quote visible characters"]);
  return s;
}
function tomlMlLiteral(raw) {
  const bad = () => tomlFail("invalid multi-line literal string", ["`'`"]);
  let s = raw;
  if (s.startsWith("'''")) s = s.slice(3); else bad();
  s = tomlStartNewline(s);
  if (s.endsWith("'''")) s = s.slice(0, -3); else bad();
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    if (c === 0x27 || c === 10) continue;
    if (c === 13) {
      if (s[i + 1] !== "\n") tomlFail("carriage return must be followed by newline", ["newline"]);
    } else if (!tomlLiteralChar(c)) tomlFail("invalid multi-line literal string", ["non-single-quote characters"]);
  }
  return s;
}
function tomlBasic(raw) {
  const bad = () => tomlFail("invalid basic string", ['`"`']);
  let s = raw;
  if (s.startsWith('"')) s = s.slice(1); else bad();
  if (s.endsWith('"')) s = s.slice(0, -1); else bad();
  let out = "", i = 0;
  while (i < s.length) {
    const c = s.charCodeAt(i);
    if (tomlBasicChar(c)) { out += s[i++]; continue; }
    if (c === 0x5c) {
      const [ch, j] = tomlEscape(s, i + 1);
      out += ch;
      i = j;
      continue;
    }
    tomlFail("invalid basic string", ["non-double-quote visible characters", "`\\`"]);
  }
  return out;
}
function tomlMlBasic(raw) {
  const bad = () => tomlFail("invalid multi-line basic string", ['`"`']);
  let s = raw;
  if (s.startsWith('"""')) s = s.slice(3); else bad();
  s = tomlStartNewline(s);
  if (s.endsWith('"""')) s = s.slice(0, -3); else bad();
  const cr = () => tomlFail("carriage return must be followed by newline", ["newline"]);
  let out = "", i = 0;
  while (i < s.length) {
    const c = s.charCodeAt(i);
    if (tomlBasicChar(c) || c === 0x22 || c === 10) { out += s[i++]; continue; }
    if (c === 0x5c) {
      const d = s[i + 1];
      if (d === " " || d === "\t" || d === "\r" || d === "\n") {
        // A line-ending backslash trims the following whitespace.
        i++;
        while (s[i] === " " || s[i] === "\t") i++;
        if (s[i] === "\n") i++;
        else if (s[i] === "\r") { i++; if (s[i] === "\n") i++; else cr(); }
        else tomlFail("invalid multi-line basic string", ["newline"]);
        for (;;) {
          const start = i;
          while (s[i] === " " || s[i] === "\t" || s[i] === "\n") i++;
          if (s[i] === "\r") { if (s[i + 1] === "\n") i += 2; else cr(); }
          if (i === start) break;
        }
        continue;
      }
      const [ch, j] = tomlEscape(s, i + 1);
      out += ch;
      i = j;
      continue;
    }
    if (c === 13) {
      if (s[i + 1] !== "\n") cr();
      out += "\r\n";
      i += 2;
      continue;
    }
    tomlFail("invalid multi-line basic string", ["`\\`", "characters"]);
  }
  return out;
}
function tomlKeyText(raw, enc) {
  switch (enc) {
    case T_LIT: return tomlLiteral(raw);
    case T_BASIC: return tomlBasic(raw);
    case T_MLLIT: return tomlFail("keys cannot be multi-line literal strings", ["basic string", "literal string"]);
    case T_MLBASIC: return tomlFail("keys cannot be multi-line basic strings", ["basic string", "literal string"]);
  }
  if (raw === "") tomlFail("unquoted keys cannot be empty", TOML_KEY_CHARS);
  if (!/^[A-Za-z0-9_-]*$/u.test(raw)) tomlFail("invalid unquoted key", TOML_KEY_CHARS);
  return raw;
}
// A decoded number, converted once the document is complete.
class TomlNum {
  constructor(text, radix) { this.text = text; this.radix = radix; }
}
function tomlInvalid(raw) {
  for (const quote of ["'''", '"""', "'", '"'])
    if (raw.endsWith(quote)) tomlFail("missing opening quote", ["`" + quote + "`"]);
  return tomlFail("string values must be quoted", ["literal string"]);
}
function tomlDecUint(v, zeroPrefix, description) {
  let i = 0, digits = 0;
  while (i < v.length && (v[i] === "_" || (v[i] >= "0" && v[i] <= "9"))) { if (v[i] !== "_") digits++; i++; }
  if (!digits) tomlFail(description, ["digits"]);
  if (digits > 1 && v[0] === "0" && !zeroPrefix) tomlFail("unexpected leading zero", []);
  return v.slice(i);
}
function tomlEnsureFloat(v) {
  v = tomlDecUint(v, false, "invalid mantissa");
  if (v[0] === ".") v = tomlDecUint(v.slice(1), true, "invalid fraction");
  if (v[0] === "e" || v[0] === "E") {
    v = v.slice(1);
    if (v[0] === "+" || v[0] === "-") v = v.slice(1);
    v = tomlDecUint(v, true, "invalid exponent");
  }
  if (v !== "") tomlFail("invalid float", []);
}
function tomlDigits(stream, radix) {
  const digit = radix ? /[0-9A-Fa-f]/u : /[0-9]/u;
  let out = "", i = 0;
  while (i < stream.length) {
    const j = stream.indexOf("_", i), end = j < 0 ? stream.length : j;
    if (j >= 0) {
      const before = end > i ? !digit.test(stream[end - 1]) : i === 0;
      const after = j + 1 < stream.length ? !digit.test(stream[j + 1]) : true;
      if (before || after) tomlFail("`_` may only go between digits", []);
    }
    out += stream.slice(i, end);
    i = j < 0 ? stream.length : j + 1;
  }
  return new TomlNum(out, radix);
}
const TOML_RADIX = { x: [16, "hexadecimal"], o: [8, "octal"], b: [2, "binary"] };
function tomlZero(value, raw, signed) {
  if (value.length === 1) return tomlDigits(raw, 10);
  const r = value[1], lower = r.toLowerCase();
  if (TOML_RADIX[lower] || lower === "d") {
    if (value.includes(" ")) return tomlInvalid(raw);
    if (signed) tomlFail("integers with a radix cannot be signed", []);
    if (lower === "d") tomlFail("redundant integer number prefix", []);
    if (r !== lower) tomlFail("radix must be lowercase", ["`0" + lower + "`"]);
    const [radix, name] = TOML_RADIX[lower], stream = value.slice(2);
    if (stream[0] === "+" || stream[0] === "-") tomlFail("unexpected sign", []);
    for (const c of stream)
      if (c !== "_" && !(parseInt(c, radix) < radix && /[0-9A-Za-z]/u.test(c))) tomlFail("invalid " + name + " number");
    return tomlDigits(stream, radix);
  }
  return tomlDateNumber(value, raw);
}
function tomlDateNumber(value, raw) {
  let end = 0;
  while (end < value.length && value[end] >= "0" && value[end] <= "9") end++;
  const noLeadingZero = () => { if (value[0] === "0") tomlFail("unexpected leading zero", []); };
  if (end === value.length) { noLeadingZero(); return tomlDigits(raw, 10); }
  const rest = value.slice(end);
  if (rest[0] === "-" || rest[0] === ":") return tomlDatetime(raw);
  if (rest.includes(" ")) return tomlInvalid(raw);
  if (/[.eE]/u.test(rest)) { tomlEnsureFloat(value); return tomlDigits(raw, 0); }
  if (rest[0] === "_") { noLeadingZero(); return tomlDigits(raw, 10); }
  return tomlInvalid(raw);
}
function tomlSymbol(raw, symbol, value, invalid) {
  if (raw !== symbol) {
    if (raw.includes(" ")) return tomlInvalid(raw);
    tomlFail(invalid, ["`" + symbol + "`"]);
  }
  return value;
}
function tomlUnquoted(raw) {
  if (raw === "") return tomlInvalid(raw);
  const c = raw[0];
  if (!(c >= "0" && c <= "9") && raw.includes(" ")) return tomlInvalid(raw);
  if (c === "+" || c === "-") {
    const value = raw.slice(1);
    if (value === "") return tomlInvalid(raw);
    const f = value[0];
    if (f === "+" || f === "-") tomlFail("redundant numeric sign", []);
    if (f === "_" || (f >= "1" && f <= "9")) return tomlDateNumber(value, raw);
    if (f === "0") return tomlZero(value, raw, true);
    if (f === ".") { tomlEnsureFloat(raw); return tomlDigits(raw, 0); }
    if (f === "i" || f === "I" || f === "n" || f === "N") {
      const symbol = f === "i" || f === "I" ? "inf" : "nan";
      if (value !== symbol) tomlFail("invalid float", ["`" + symbol + "`"]);
      return new TomlNum(raw, 0);
    }
    return tomlInvalid(raw);
  }
  if (c === "_" || (c >= "1" && c <= "9")) return tomlDateNumber(raw, raw);
  if (c === "0") return tomlZero(raw, raw, false);
  if (c === ".") { tomlEnsureFloat(raw); return tomlDigits(raw, 0); }
  if (c === "t" || c === "T") return tomlSymbol(raw, "true", true, "invalid boolean");
  if (c === "f" || c === "F") return tomlSymbol(raw, "false", false, "invalid boolean");
  if (c === "i" || c === "I") return tomlSymbol(raw, "inf", new TomlNum("inf", 0), "invalid float");
  if (c === "n" || c === "N") return tomlSymbol(raw, "nan", new TomlNum("nan", 0), "invalid float");
  return tomlInvalid(raw);
}
// toml_datetime's grammar check; a valid value only has to be rejected.
function tomlDatetime(raw) {
  const fail = (what, expected) => {
    throw new TomlFail((what ? "invalid " + what : "invalid datetime") + (expected ? ", expected " + expected : ""));
  };
  const lex = [];
  for (let i = 0; i < raw.length;) {
    const c = raw[i];
    if (c >= "0" && c <= "9") {
      let j = i;
      while (j < raw.length && raw[j] >= "0" && raw[j] <= "9") j++;
      lex.push(["D", raw.slice(i, j)]);
      i = j;
    } else if ("-:Tt Zz+.".includes(c)) {
      lex.push([c === "t" ? "T" : c === "z" ? "Z" : c, c]);
      i++;
    } else { lex.push(["?", raw.slice(i)]); break; }
  }
  let k = 0;
  const take = () => lex[k++];
  const need = (kind, what, expected) => {
    const tok = take();
    if (!tok || tok[0] !== kind) fail(what, expected);
    return tok[1];
  };
  const digits = need("D", undefined, "year or hour");
  const sep = take();
  if (!sep) fail(undefined, "`-` (YYYY-MM) or `:` (HH:MM)");
  let date = false;
  if (sep[0] === "-") {
    const month = need("D", "date", "month");
    need("-", "date", "`-` (MM-DD)");
    const day = need("D", "date", "day");
    if (digits.length !== 4) fail("date", "a four-digit year (YYYY)");
    if (month.length !== 2) fail("date", "a two-digit month (MM)");
    if (day.length !== 2) fail("date", "a two-digit day (DD)");
    const y = Number(digits), m = Number(month), d = Number(day);
    if (m < 1 || m > 12) fail("date", "month between 01 and 12");
    const leap = y % 4 === 0 && (y % 100 !== 0 || y % 400 === 0);
    const max = m === 2 ? (leap ? 29 : 28) : [4, 6, 9, 11].includes(m) ? 30 : 31;
    if (d < 1 || d > max) fail("date", "day between 01 and " + max);
    date = true;
  } else if (sep[0] === ":") k = 0;
  else fail(undefined, "`-` (YYYY-MM) or `:` (HH:MM)");
  let time = !date;
  if (date) {
    const t = take();
    if (t && (t[0] === "T" || t[0] === " ")) time = true;
    else if (t) fail("date-time", "`T` between date and time");
  }
  if (time) {
    const hour = need("D", "time", "hour");
    need(":", "time", "`:` (HH:MM)");
    const minute = need("D", "time", "minute");
    let second;
    if (lex[k] && lex[k][0] === ":") { k++; second = need("D", "time", "second"); }
    if (second !== undefined && lex[k] && lex[k][0] === ".") { k++; need("D", "time", "nanosecond"); }
    if (hour.length !== 2) fail("time", "a two-digit hour (HH)");
    if (minute.length !== 2) fail("time", "a two-digit minute (MM)");
    if (second !== undefined && second.length !== 2) fail("time", "a two-digit second (SS)");
    if (Number(hour) > 23) fail("time", "hour between 00 and 23");
    if (Number(minute) > 59) fail("time", "minute between 00 and 59");
    if (Number(second ?? 0) > 60) fail("time", "second between 00 and 60");
  }
  if (date && time) {
    const t = take();
    if (t && (t[0] === "+" || t[0] === "-")) {
      const hours = need("D", "offset", "hour");
      need(":", "offset", "`:` (HH:MM)");
      const minutes = need("D", "offset", "minute");
      if (hours.length !== 2) fail("offset", "a two-digit hour (HH)");
      if (minutes.length !== 2) fail("offset", "a two-digit minute (MM)");
      if (Number(hours) > 23) fail("offset", "hours between 00 and 23");
      if (Number(minutes) > 59) fail("offset", "minutes between 00 and 59");
    } else if (t && t[0] !== "Z") fail("offset", "`Z`, +OFFSET, -OFFSET");
  }
  if (k < lex.length) fail();
  return new TomlDatetime(raw);
}
function tomlScalarValue(raw, enc) {
  switch (enc) {
    case T_LIT: return tomlLiteral(raw);
    case T_BASIC: return tomlBasic(raw);
    case T_MLLIT: return tomlMlLiteral(raw);
    case T_MLBASIC: return tomlMlBasic(raw);
  }
  return tomlUnquoted(raw);
}

// toml's document builder over the events.
class TomlTab {
  constructor() { this.m = new Map(); this.implicit = false; this.dotted = false; this.inline = false; }
}
class TomlArr {
  constructor(tables) { this.xs = []; this.tables = tables; }
}
function tomlTypeName(v) {
  if (typeof v === "string") return "string";
  if (typeof v === "boolean") return "boolean";
  if (v instanceof TomlNum) return v.radix ? "integer" : "float";
  if (v instanceof TomlDatetime) return "datetime";
  return v instanceof TomlArr ? "array" : "table";
}
function tomlBuild(src, events) {
  let q = 0;
  const next = () => q < events.length ? events[q++] : undefined;
  const raw = e => src.slice(e.a, e.b);
  const moreKey = () => {
    const a = events[q], b = events[q + 1];
    return !!a && (a.k === E_KEY_SEP || (a.k === E_WS && !!b && b.k === E_KEY_SEP));
  };
  const onKey = first => {
    const path = [];
    let key, current = first;
    const close = () => {
      if (!current) return;
      const text = tomlKeyText(raw(current), current.enc);
      current = undefined;
      if (key !== undefined) path.push(key);
      key = text;
    };
    if (moreKey()) {
      let e;
      while ((e = next())) {
        if (e.k === E_KEY) { current = e; if (!moreKey()) break; }
        else if (e.k === E_KEY_SEP) close();
      }
    }
    close();
    if (path.length >= TOML_LIMIT) tomlFail("recursion limit");
    return [path, key];
  };
  const descend = (table, path, dotted, inline) => {
    for (const key of path) {
      if (!table.m.has(key)) {
        const fresh = new TomlTab();
        fresh.implicit = true;
        fresh.dotted = dotted;
        fresh.inline = inline;
        table.m.set(key, fresh);
        table = fresh;
        continue;
      }
      const v = table.m.get(key);
      if (!inline && v instanceof TomlArr) {
        if (!v.tables) tomlFail("cannot extend value of type array with a dotted key");
        const last = v.xs[v.xs.length - 1];
        if (!(last instanceof TomlTab)) tomlFail("cannot extend value of type " + tomlTypeName(last) + " with a dotted key");
        table = last;
      } else if (v instanceof TomlTab) {
        if (!inline && v.inline) tomlFail("cannot extend value of type inline table with a dotted key");
        if (!inline && dotted && v.implicit) v.dotted = true;
        if (dotted && !v.implicit) tomlFail("duplicate key");
        table = v;
      } else tomlFail("cannot extend value of type " + tomlTypeName(v) + " with a dotted key");
    }
    return table;
  };
  const container = (open, inline) => {
    const out = inline ? new TomlTab() : new TomlArr(false);
    if (inline) out.inline = true;
    let current, pending, e;
    const finish = () => {
      const kv = pending, v = current;
      pending = current = undefined;
      if (!inline) { if (v !== undefined) out.xs.push(v); return; }
      if (!kv || v === undefined) return;
      const [path, key] = kv;
      const table = descend(out, path, true, true);
      if (table.dotted === (path.length === 0) || table.m.has(key)) tomlFail("duplicate key");
      table.m.set(key, v);
    };
    while ((e = next())) {
      switch (e.k) {
        case E_TAB_OPEN: current = container(e, true); break;
        case E_ARR_OPEN: current = container(e, false); break;
        case E_SCALAR: current = tomlScalarValue(raw(e), e.enc); break;
        case E_VALUE_SEP: finish(); break;
        case E_WS: case E_COMMENT: case E_NL: case E_ERROR: case E_KEY_VAL_SEP: break;
        case E_KEY:
          if (!inline) return out;
          { const [path, key] = onKey(e); if (key !== undefined) pending = [path, key]; }
          break;
        case E_TAB_CLOSE:
          if (!inline) return out;
          finish();
          return out;
        case E_ARR_CLOSE:
          if (inline) return out;
          finish();
          return out;
        default: return out;
      }
    }
    return out;
  };
  const value = () => {
    const e = next();
    if (e && e.k === E_TAB_OPEN) return container(e, true);
    if (e && e.k === E_ARR_OPEN) return container(e, false);
    if (e && e.k === E_SCALAR) return tomlScalarValue(raw(e), e.enc);
    return new TomlNum("0", 10);
  };
  let root = new TomlTab(), current = new TomlTab(), header;
  const finishTable = () => {
    const prev = current;
    current = new TomlTab();
    if (!header) { root = prev; return; }
    const h = header;
    header = undefined;
    if (h.key === undefined) return;
    const parent = descend(root, h.path, false, false);
    if (h.isArray) {
      if (!parent.m.has(h.key)) parent.m.set(h.key, new TomlArr(true));
      const entry = parent.m.get(h.key);
      if (!(entry instanceof TomlArr && entry.tables)) tomlFail("duplicate key");
      entry.xs.push(prev);
    } else parent.m.set(h.key, prev);
  };
  const startTable = h => {
    if (!h.isArray) {
      const parent = descend(root, h.path, false, false);
      if (h.key !== undefined && parent.m.has(h.key)) {
        const old = parent.m.get(h.key);
        parent.m.delete(h.key);
        if (!(old instanceof TomlTab && old.implicit && !old.dotted)) tomlFail("duplicate key");
        current = old;
      }
    }
    current.implicit = false;
    current.dotted = false;
    header = h;
  };
  let e;
  outer: while ((e = next())) {
    switch (e.k) {
      case E_STD_OPEN: case E_AOT_OPEN: {
        finishTable();
        const h = { path: [], key: undefined, isArray: e.k === E_AOT_OPEN };
        let x;
        while ((x = next())) {
          if (x.k === E_STD_CLOSE || x.k === E_AOT_CLOSE) break;
          if (x.k === E_KEY) [h.path, h.key] = onKey(x);
        }
        startTable(h);
        break;
      }
      case E_KEY: {
        const [path, key] = onKey(e);
        if (key === undefined) break outer;
        let sep = next();
        if (sep && sep.k === E_WS) sep = next();
        if (!sep || sep.k !== E_KEY_VAL_SEP) break outer;
        if (events[q] && events[q].k === E_WS) q++;
        const v = value();
        const dotted = path.length > 0;
        const parent = descend(current, path, dotted, false);
        if ((dotted && !parent.implicit) || parent.m.has(key)) tomlFail("duplicate key");
        parent.m.set(key, v);
        break;
      }
    }
  }
  finishTable();
  return root;
}
// Deserialization into toml::Table: numbers in key order, as i64.
function tomlNumber(n) {
  if (!n.radix) {
    const text = n.text, x = text.includes("inf") ? (text[0] === "-" ? -Infinity : Infinity)
      : text.includes("nan") ? NaN : Number(text);
    if (!Number.isFinite(x) && !Number.isNaN(x) && !text.includes("inf")) throw new TomlFail("floating-point number overflowed");
    return x;
  }
  let text = n.text, negative = false;
  if (text[0] === "+" || text[0] === "-") { negative = text[0] === "-"; text = text.slice(1); }
  if (text === "") throw new TomlFail("integer number overflowed");
  let v = 0n;
  const radix = BigInt(n.radix);
  for (const c of text) v = v * radix + BigInt(parseInt(c, n.radix));
  if (negative) v = -v;
  if (v >= -(2n ** 63n) && v < 2n ** 63n) return v;
  if (v >= 0n && v < 2n ** 64n) throw new TomlFail("u64 value was too large");
  const kind = v >= -(2n ** 127n) && v < 2n ** 127n ? "i128" : !negative && v < 2n ** 128n ? "u128" : "";
  if (!kind) throw new TomlFail("integer number overflowed");
  throw new TomlFail("invalid type: integer `" + v + "` as " + kind + ", expected any valid TOML value");
}
function tomlPlain(v) {
  if (v instanceof TomlTab) {
    const out = new Map();
    for (const k of fmtKeys(v.m)) out.set(k, tomlPlain(v.m.get(k)));
    return out;
  }
  if (v instanceof TomlArr) return v.xs.map(tomlPlain);
  return v instanceof TomlNum ? tomlNumber(v) : v;
}
function tomlParse(text) {
  try {
    return tomlPlain(tomlBuild(text, tomlEvents(text)));
  } catch (e) {
    if (e instanceof TomlFail) dataError("TOML: " + e.message);
    throw e;
  }
}

// ---- YAML writing: serde_saphyr's serializer with its default options
// (two-space indentation, compact sequences, `[]` and `{}` for empty
// collections, block scalars for multi-line text, folding past 80).
const YAML_WRAP = 80;
function yamlFloat(x) {
  if (Number.isNaN(x)) return ".nan";
  if (!Number.isFinite(x)) return x > 0 ? ".inf" : "-.inf";
  const text = zmijText(x), e = text.indexOf("e");
  return e < 0 || text.slice(0, e).includes(".") ? text : text.slice(0, e) + ".0" + text.slice(e);
}
const yamlDigitRun = (s, radix, strict) => {
  const digit = c => c !== undefined && /^[0-9a-zA-Z]$/u.test(c) && parseInt(c, 36) < radix;
  return s.length > 0 && [...s].every((c, i) => digit(c) || (c === "_" && (!strict || (i > 0 && digit(s[i - 1]) && digit(s[i + 1])))));
};
const yamlUnsigned = s => s[0] === "+" || s[0] === "-" ? s.slice(1) : s;
function yamlRadix(s) {
  const m = /^0([bBoOxX])/u.exec(s);
  return m ? [{ b: 2, o: 8, x: 16 }[m[1].toLowerCase()], s.slice(2)] : undefined;
}
function yamlSexagesimal(s) {
  const unsigned = yamlUnsigned(s);
  const dot = unsigned.indexOf(".");
  const integer = dot < 0 ? unsigned : unsigned.slice(0, dot), fraction = dot < 0 ? undefined : unsigned.slice(dot + 1);
  const colon = integer.indexOf(":");
  if (colon < 0) return false;
  const first = integer.slice(0, colon), rest = integer.slice(colon + 1);
  if (!first || !/[0-9]/u.test(first[0]) || (fraction === undefined && first[0] === "0") || !/^[0-9_]*$/u.test(first)) return false;
  if (!rest.split(":").every(part => /^[0-9]$|^[0-5][0-9]$/u.test(part))) return false;
  return fraction === undefined || /^[0-9_]*$/u.test(fraction);
}
function yamlNumeric(s, y12) {
  if (!/^[0-9+\-._]/u.test(s)) return false;
  let unsigned = yamlUnsigned(s);
  if (/^\.(inf|nan)$/iu.test(unsigned)) return true;
  let radix = yamlRadix(unsigned);
  if (!y12 && (yamlSexagesimal(s) || (radix && yamlDigitRun(radix[1], radix[0], false)))) return true;
  const t = !y12 && s.includes("_") ? s.replaceAll("_", "") : s;
  unsigned = yamlUnsigned(t);
  radix = yamlRadix(unsigned);
  if (radix) {
    const digits = !y12 && (t.startsWith("0b") || t.startsWith("0o")) ? yamlUnsigned(radix[1]) : radix[1];
    return yamlDigitRun(digits, radix[0], true);
  }
  let mantissa = unsigned;
  const e = unsigned.search(/[eE]/u);
  if (e >= 0) {
    if (!yamlDigitRun(yamlUnsigned(unsigned.slice(e + 1)), 10, true)) return false;
    mantissa = unsigned.slice(0, e);
  }
  const dot = mantissa.indexOf(".");
  if (dot < 0) return yamlDigitRun(mantissa, 10, true);
  const whole = mantissa.slice(0, dot), fraction = mantissa.slice(dot + 1);
  if (whole && !yamlDigitRun(whole, 10, true)) return false;
  if (!y12) return /^[0-9.]*$/u.test(fraction);
  return fraction === "" ? whole !== "" : yamlDigitRun(fraction, 10, true);
}
function yamlTimestamp(s) {
  return /^[0-9]{4}-[0-9]{1,2}-[0-9]{1,2}$/u.test(s)
    || /^[0-9]{4}-[0-9]{1,2}-[0-9]{1,2}(?:[Tt]|[ \t]+)[0-9]{1,2}:[0-9]{1,2}:[0-9]{1,2}(?:[.,][0-9]*)?[ \t]*(?:Z|[+-][0-9]{1,2}(?::[0-9]{2})?)?$/u.test(s);
}
const yamlBool11 = s => /^(y|yes|on|n|no|off|true|false)$/iu.test(s.replace(/^[ \t\r\n]+|[ \t\r\n]+$/gu, ""));
function yamlAmbiguous(s, y12) {
  return s === "" || s === "~" || /^(null|true|false|nan|inf|\+inf|-inf)$/iu.test(s) || yamlNumeric(s, y12)
    || (!y12 && (yamlBool11(s) || yamlTimestamp(s) || s === "<<" || s === "="));
}
const yamlControl = c => {
  const n = c.codePointAt(0);
  return n <= 0x1f || (n >= 0x7f && n <= 0x9f) || n === 0xfeff || n === 0x2028 || n === 0x2029 || n === 0xfffe || n === 0xffff;
};
const yamlCommentStart = s => /\s#/u.test(s);
function yamlPlainValue(s, flow) {
  if (yamlAmbiguous(s, false) || /^(---|\.\.\.)(?:$|[\t\n\v\f\r ])/u.test(s)) return false;
  if (/^[\t\n\f\r ]|[\t\n\f\r ]$/u.test(s)) return false;
  if (/^[-?](?:[\t\n\f\r ]|$)/u.test(s) || /^[,:[\]{}#&*!|>'"%@`]/u.test(s)) return false;
  if (s.includes(": ") || s.trim().endsWith(":")) return false;
  for (const c of s) if (yamlControl(c) || (flow && ",[]{}".includes(c))) return false;
  return !yamlCommentStart(s);
}
function yamlPlainKey(s) {
  if (s === "<<" || yamlAmbiguous(s, true) || /^(---|\.\.\.)(?:$|[\t\n\v\f\r ])/u.test(s) || /^[\t\n\f\r ]|[\t\n\f\r ]$/u.test(s)) return false;
  if (/^[-?](?:[\t\n\f\r ]|$)/u.test(s) || /^[,:[\]{}#&*!|>'"%@`]/u.test(s)) return false;
  for (const c of s) if (yamlControl(c) || c === ":") return false;
  return !yamlCommentStart(s) && yamlPlainValue(s, true);
}
function yamlQuoted(s) {
  let out = '"';
  const named = { "\\": "\\\\", '"': '\\"', "\0": "\\0", "\x07": "\\a", "\b": "\\b", "\t": "\\t", "\n": "\\n", "\v": "\\v",
    "\f": "\\f", "\r": "\\r", "\x1b": "\\e", "﻿": "\\uFEFF", "\x85": "\\N", " ": "\\L", " ": "\\P" };
  for (const c of s) {
    if (named[c] !== undefined) out += named[c];
    else if (yamlControl(c)) {
      const n = c.codePointAt(0);
      out += n <= 0xff ? "\\x" + n.toString(16).toUpperCase().padStart(2, "0") : "\\u" + n.toString(16).toUpperCase().padStart(4, "0");
    } else out += c;
  }
  return out + '"';
}
function yamlBlockSafe(s) {
  for (const c of s) {
    if (c === "\n" || c === "\t") continue;
    const n = c.codePointAt(0);
    if (!((n >= 0x20 && n <= 0x7e) || (n >= 0xa0 && n <= 0xd7ff) || (n >= 0xe000 && n <= 0xfffd) || n >= 0x10000)) return false;
  }
  return true;
}
// The text of a scalar, or [header, body lines] of a block scalar whose
// body is written at `column`.
function yamlString(s, column) {
  let style;
  if (s.includes("\n")) { if (yamlBlockSafe(s) && s !== "") style = "|"; }
  else if (utf8Size(s) > YAML_WRAP) {
    const probe = s.replace(/ +$/u, "");
    if (probe && yamlPlainValue(probe, false) && [...s].length > YAML_WRAP) style = ">";
  }
  if (style && yamlBlockSafe(s)) {
    const content = s.replace(/\n+$/u, ""), trailing = s.length - content.length;
    const firstLine = content.split("\n").find(line => line !== "") ?? "";
    let header = style + (firstLine.startsWith(" ") ? "2" : "");
    header += trailing === 0 ? "-" : trailing === 1 && (content !== "" || style === ">") ? "" : "+";
    const pad = " ".repeat(column), body = [];
    if (style === "|") {
      if (content === "") for (let i = 0; i < trailing; i++) body.push("");
      else {
        for (const line of content.split("\n")) body.push(line === "" ? "" : pad + line);
        for (let i = 1; i < trailing; i++) body.push("");
      }
    } else {
      for (const line of s.split("\n")) {
        if (line === "" || line.startsWith(" ")) { body.push(line === "" ? "" : pad + line); continue; }
        const chars = [...line];
        let start = 0, col = 0, last, inRun = false, runStart = 0, runLen = 0;
        for (let i = 0; i < chars.length; i++) {
          const ch = chars[i];
          if (inRun && ch !== " ") {
            if (ch !== "\t") last = [runStart, i, runLen];
            inRun = false;
            runLen = 0;
          }
          if (ch === " ") {
            if (inRun) runLen++;
            else { inRun = true; runStart = i; runLen = 1; }
          }
          col++;
          if (col > YAML_WRAP) {
            if (!last) break;
            body.push(pad + chars.slice(start, last[0]).join("") + " ".repeat(last[2] - 1));
            start = last[1];
            col = 0;
            last = undefined;
          }
        }
        body.push(pad + chars.slice(start).join(""));
      }
    }
    return [header, body];
  }
  if (s.length === 1 && ".#-".includes(s)) return "'" + s + "'";
  return yamlPlainValue(s, false) ? s : yamlQuoted(s);
}
function yamlScalar(v) {
  if (v === null) return "null";
  if (typeof v === "boolean" || typeof v === "bigint") return String(v);
  return yamlFloat(v);
}
const yamlKey = k => yamlPlainKey(k) ? k : yamlQuoted(k);
const yamlEmpty = v => (Array.isArray(v) && !v.length) || (fmtIsMap(v) && !v.size);
// Writes `v` after `prefix` (the text already on its line), with nested
// lines at `column`; `bodyColumn` is where a block scalar's lines go.
function yamlNode(v, prefix, column, bodyColumn, lines) {
  if (Array.isArray(v) && v.length) {
    let first = true;
    for (const item of v) {
      const lead = (first && prefix !== null ? prefix : " ".repeat(column)) + "- ";
      first = false;
      yamlNode(item, lead, column + 2, column + 2, lines);
    }
    return;
  }
  if (fmtIsMap(v) && v.size) {
    let first = true;
    for (const k of fmtKeys(v)) {
      const lead = (first && prefix !== null ? prefix : " ".repeat(column)) + yamlKey(k) + ":";
      first = false;
      const item = v.get(k);
      if (Array.isArray(item) && item.length) { lines.push(lead); yamlNode(item, null, column, column + 2, lines); }
      else if (fmtIsMap(item) && item.size) { lines.push(lead); yamlNode(item, null, column + 2, column + 4, lines); }
      else yamlNode(item, lead + " ", column + 2, column + 2, lines);
    }
    return;
  }
  const head = prefix === null ? " ".repeat(column) : prefix;
  if (yamlEmpty(v)) { lines.push(head + (Array.isArray(v) ? "[]" : "{}")); return; }
  if (typeof v !== "string") { lines.push(head + yamlScalar(v)); return; }
  const text = yamlString(v, bodyColumn);
  if (typeof text === "string") lines.push(head + text);
  else { lines.push(head + text[0]); lines.push(...text[1]); }
}
function yamlWrite(tree) {
  const lines = [];
  yamlNode(tree, "", 0, 2, lines);
  return lines.join("\n") + "\n";
}
