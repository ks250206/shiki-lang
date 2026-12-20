// ADR 0102. Only mock transactions exist in JS. The callback's wire values
// are PostgreSQL text cells, decoded with the query's checked row shape.
function dbParameter(value, span) {
  if (value?.tag === "None") return value;
  if (value?.tag === "Some") value = value.fields[0];
  let text;
  if (Array.isArray(value)) {
    if (value.some(x => x < 0n || x > 255n)) dataError("byte outside 0..255");
    text = "\\x" + value.map(x => x.toString(16).padStart(2, "0")).join("");
  } else if (typeof value === "boolean") text = value ? "t" : "f";
  else if (typeof value === "number") {
    if (!Number.isFinite(value)) dataError("invalid SQL parameter, expected a finite value");
    text = debugFloat(value);
  } else if (value?.fields?.millis !== undefined) {
    const date = new Date(Number(value.fields.millis));
    if (!Number.isFinite(date.getTime())) dataError("invalid timestamp");
    text = date.toISOString();
  } else text = String(value);
  return variant("Some", [text], span);
}

// The instants `parse_time` in host/db.rs accepts: ISO 8601 with `T` or a
// space, an offset such as `Z`, `+09`, `+0900` or `+09:00` (PostgreSQL
// `timestamptz`), or none (`timestamp`), taken as UTC. Sub-millisecond
// digits are floored. Date.parse would read `+09` as part of a local time.
const DB_TIME = new RegExp(
  "^([+-]\\d{6}|\\d{4})(-?)(\\d{2})\\2(\\d{2})" +
  "(?:[Tt ](\\d{2})(?:(:?)(\\d{2})(?:\\6(\\d{2})(?:[.,](\\d{1,9}))?)?)?" +
  "(?:([zZ])|([+-])(\\d{2})(?:(:?)(\\d{2})(?:\\13(\\d{2})(?:[.,](\\d{1,9}))?)?)?)?)?" +
  "(?:\\[[^\\[\\]]*\\])*$");

function dbTime(s) {
  const m = s.length <= 64 ? DB_TIME.exec(s) : null;
  if (!m || m[1] === "-000000") return undefined;
  const n = (i, d = 0) => (m[i] === undefined ? d : Number(m[i]));
  const millis = i => (m[i] === undefined ? 0 : Number(m[i].padEnd(3, "0").slice(0, 3)));
  const [year, month, day, hour, minute] = [n(1), n(3), n(4), n(5), n(7)];
  const second = n(8), [oh, om, os] = [n(12), n(14), n(15)];
  if (month < 1 || month > 12 || day < 1 || hour > 23 || minute > 59 || second > 60) return undefined;
  if (oh > 25 || om > 59 || os > 59) return undefined;
  const date = new Date(0);
  date.setUTCFullYear(year, month - 1, day);
  if (date.getUTCMonth() !== month - 1 || date.getUTCDate() !== day) return undefined;
  // A leap second is the last representable one, as in jiff.
  date.setUTCHours(hour, minute, Math.min(second, 59), millis(9));
  const offset = (oh * 3600 + om * 60 + os) * 1000 + millis(16);
  const ms = date.getTime() - (m[11] === "-" ? -offset : offset);
  // jiff::Timestamp::MIN and MAX, floored to milliseconds.
  return ms >= -377705023201000 && ms <= 253402207200999 ? ms : undefined;
}

function dbCell(shape, cell, key, span) {
  const invalid = (why = "invalid SQL column type or value") => dataError("decode: column " + key + ": " + why);
  if (shape.k === "maybe")
    return cell.tag === "None" ? cell : variant("Some", [dbCell(shape.t, cell, key, span)], span);
  if (cell.tag === "None") invalid("unexpected NULL");
  const s = cell.fields[0];
  if (shape === "Text") return s;
  if (shape === "Char") {
    if ([...s].length !== 1) invalid("expected one character");
    return s;
  }
  if (shape === "Int" && /^[+-]?\d+$/.test(s)) {
    const n = BigInt(s);
    if (BigInt.asIntN(64, n) === n) return n;
  }
  if (shape === "Float" && /^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/.test(s) && Number.isFinite(Number(s))) return Number(s);
  if (shape === "Bool") {
    if (s === "true" || s === "t") return true;
    if (s === "false" || s === "f") return false;
  }
  if (shape.k === "array") {
    if (!s.startsWith("\\x")) invalid("expected bytea hex format");
    if (!/^(?:[a-fA-F0-9]{2})*$/.test(s.slice(2))) invalid("invalid bytea hex");
    return array((s.slice(2).match(/../g) ?? []).map(x => BigInt("0x" + x)), span);
  }
  if (shape.k === "record") {
    const ms = dbTime(s);
    if (ms === undefined) invalid("invalid timestamp");
    return record(shape.name, { millis: BigInt(ms) }, span);
  }
  invalid();
}

function dbRows(shape, columns, rows, span) {
  if (rows.length > 1000) dataError("limit: more than 1000 rows");
  const fields = new Map(shape.fields), indices = new Map();
  for (const [i, key] of columns.entries()) {
    if (!fields.has(key)) dataError("decode: unknown column " + key);
    if (indices.has(key)) dataError("decode: duplicate column " + key);
    indices.set(key, i);
  }
  if (indices.size !== fields.size) dataError("decode: missing column");
  let used = 0;
  return array(rows.map(row => {
    if (row.length !== columns.length) dataError("decode: row width mismatch");
    const values = Object.create(null);
    for (const [key, type] of fields) {
      const cell = row[indices.get(key)];
      used += utf8Size(key) + (cell.tag === "None" ? 8 : utf8Size(cell.fields[0]));
      if (used > 65536) dataError("limit: result exceeds 65536 bytes");
      values[key] = dbCell(type, cell, key, span);
    }
    return record(shape.name, values, span);
  }), span);
}

async function dbTask(op, shape, span, ctx, target, statement = "", params) {
  check(ctx, span);
  const err = s => variant("Err", [s], span), ok = v => variant("Ok", [v], span);
  const tx = typeof target === "string" ? undefined : target;
  if (tx?.error) return err(tx.error);
  if (!ctx.operations?.has("Db"))
    return err(tx ? "transaction: mock transaction outside Db.handle" : "permission denied: " + op);
  const finish = op === "Db.commit" || op === "Db.rollback";
  const close = () => {
    if (tx) tx.error = finish ? "transaction: already finished" : "transaction: aborted by an earlier error";
  };
  let called = false;
  try {
    const values = params === undefined ? [] : params?.tag === "@tuple" ? params.fields : [params];
    if (values.length > 256) dataError("limit: too many SQL parameters");
    const cells = values.map(v => dbParameter(v, span));
    let used = 0;
    for (let v of values) {
      if (v?.tag === "Some") v = v.fields[0];
      used += typeof v === "string" ? utf8Size(v) : Array.isArray(v) ? v.length : 8;
      if (used > 65536) dataError("limit: SQL parameters exceed 64 KiB");
    }
    called = true;
    const result = perform(ctx, "Db", span, [op.slice(3).replace(/_in$/, ""), tx?.database ?? target, statement, array(cells, span)]);
    if (result.tag === "Err") { close(); return result; }
    const [count, columns, rows] = result.fields[0].fields;
    if (finish) { close(); return ok(undefined); }
    if (op === "Db.begin") return ok({ database: target });
    if (op.startsWith("Db.query")) return ok(dbRows(shape.t, columns, rows, span));
    if (count < 0n) dataError("decode: negative affected row count");
    return ok(count);
  } catch (e) {
    if (!(e instanceof CodecData)) throw e;
    if (called) close();
    return err(e.message);
  }
}
