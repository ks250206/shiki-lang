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
    const ms = Date.parse(/[zZ]|[+-]\d\d:\d\d$/.test(s) ? s : s + "Z");
    if (!Number.isFinite(ms)) invalid("invalid timestamp");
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
