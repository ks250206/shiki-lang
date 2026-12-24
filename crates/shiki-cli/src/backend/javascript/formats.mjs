// `Toml` and `Yaml` typed conversions (ADR 0178): formats.rs over the shape
// literals of schema.rs. A value passes through a JSON-like tree as in the
// interpreter: null, booleans, bigint integers, number floats, strings,
// arrays and Maps whose keys are visited in code point order (BTreeMap).
// TOML adds dates and times, which decoding rejects.
// formats.rs keeps its own limits, below the JSON codec's (ADR 0221).
const FORMAT_MAX_BYTES = 4 * 1024 * 1024;
const FORMAT_MAX_VALUES = 262144;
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
      if (Array.isArray(item)) for (const x of item) pending.push(x);
      else if (fmtIsMap(item)) for (const x of item.values()) pending.push(x);
    }
    return tomlTable(vm, shape, doc, state);
  }
  const tree = fmtTree(vm, shape, args[0], { n: 0 });
  const out = yaml ? yamlWrite(tree) : tomlWrite(tomlFromTree(tree));
  if (out.length > FORMAT_MAX_BYTES / 3 && utf8Size(out) > FORMAT_MAX_BYTES) dataError("encoded document exceeds 4 MiB");
  return out;
}
