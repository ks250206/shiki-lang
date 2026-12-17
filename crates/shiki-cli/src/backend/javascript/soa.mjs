// Struct of arrays (ADR 0109), as soa.rs: one array per field of the row
// struct, every one of length len. Values are never changed: an operation
// returns a new Soa that shares each column it does not write, and a write
// copies only its own column. An empty Soa learns its row from the first push.
function soaMap(src) {
  return src ? Object.assign(Object.create(null), src) : Object.create(null);
}
function soaValue(row, len, fields, span) {
  return aggregate({ soa: true, row, len, fields }, Object.values(fields), span);
}
function soaConstruct(op, arg, span) {
  switch (op) {
    case "Soa.with_capacity":
      if (arg < 0n) fail(span, "SHK-R007", "invalid capacity " + arg);
      return soaValue("", 0, soaMap(), span);
    case "Soa.from_array": return soaFromRows(arg, span);
    case "Soa.from_columns": {
      let first;
      for (const key of Object.keys(arg.fields).sort(compare)) {
        const n = arg.fields[key].length;
        if (first === undefined) first = [key, n];
        else if (first[1] !== n)
          fail(span, "SHK-R007", "column '" + key + "' has length " + n + ", but column '" + first[0] + "' has length " + first[1]);
      }
      return soaValue(arg.name, first ? first[1] : 0, soaMap(arg.fields), span);
    }
    default: return soaValue("", 0, soaMap(), span);
  }
}
function soaFromRows(rows, span) {
  if (!rows.length) return soaValue("", 0, soaMap(), span);
  const fields = soaMap();
  for (const key of Object.keys(rows[0].fields)) fields[key] = array(rows.map(r => r.fields[key]), span);
  return soaValue(rows[0].name, rows.length, fields, span);
}
function soaColumn(v, key) { return Object.hasOwn(v.fields, key) ? v.fields[key] : array([]); }
function soaRow(v, i, span) {
  const fields = soaMap();
  for (const key of Object.keys(v.fields)) fields[key] = v.fields[key][i];
  return record(v.row, fields, span);
}
function soaRows(v, span) { return Array.from({ length: v.len }, (_, i) => soaRow(v, i, span)); }
function soaBounds(v, index, span) {
  if (index < 0n || index >= BigInt(v.len))
    fail(span, "SHK-R007", "index " + index + " out of bounds for length " + v.len);
  return Number(index);
}
function soaPush(v, row, span) {
  const fields = soaMap();
  const keys = v.len || v.row ? Object.keys(v.fields) : Object.keys(row.fields);
  for (const key of keys) fields[key] = array([...(Object.hasOwn(v.fields, key) ? v.fields[key] : []), row.fields[key]], span);
  return soaValue(v.len || v.row ? v.row : row.name, v.len + 1, fields, span);
}
function soaPop(v, span) {
  const fields = soaMap();
  for (const key of Object.keys(v.fields)) fields[key] = array(v.fields[key].slice(0, -1), span);
  return [soaRow(v, v.len - 1, span), soaValue(v.row, v.len - 1, fields, span)];
}
function soaSetRow(v, index, row, span) {
  const i = soaBounds(v, index, span);
  const fields = soaMap();
  for (const key of Object.keys(v.fields)) {
    const copy = v.fields[key].slice();
    copy[i] = row.fields[key];
    fields[key] = array(copy, span);
  }
  return soaValue(v.row, v.len, fields, span);
}
function soaSetColumn(v, key, column, span) {
  if (column.length !== v.len)
    fail(span, "SHK-R007", "column '" + key + "' has length " + column.length + ", but the struct of arrays has " + v.len + " rows");
  // An empty Soa that has not seen a row has no columns to replace.
  if (!Object.hasOwn(v.fields, key)) return v;
  const fields = soaMap(v.fields);
  fields[key] = column;
  return soaValue(v.row, v.len, fields, span);
}
// A path is a list of field names and [index, site] pairs (assignPlace).
function soaAssign(v, path, item, span) {
  const [step, ...rest] = path;
  if (typeof step === "string") {
    if (!rest.length) return soaSetColumn(v, step, item, span);
    const fields = soaMap(v.fields);
    fields[step] = assignPlace(soaColumn(v, step), rest, item, span);
    return soaValue(v.row, v.len, fields, span);
  }
  if (!rest.length) return soaSetRow(v, step[0], item, step[1]);
  // `xs[i].f ...` writes `xs.f[i] ...`: only that column is copied.
  soaBounds(v, step[0], step[1]);
  const [key, ...inner] = rest;
  const column = assignPlace(soaColumn(v, key), [step, ...inner], item, span);
  const fields = soaMap(v.fields);
  fields[key] = column;
  return soaValue(v.row, v.len, fields, span);
}
function soaMethod(v, op, a, span, some, none) {
  switch (op) {
    case "len": return BigInt(v.len);
    case "is_empty": return v.len === 0;
    case "get": return a < 0n || a >= BigInt(v.len) ? none() : some(soaRow(v, Number(a), span));
    case "push": return soaPush(v, a, span);
    case "pop": return v.len ? some(variant("@tuple", soaPop(v, span), span)) : none();
    case "to_array": return array(soaRows(v, span), span);
  }
}
function soaEqual(a, b) {
  return b.soa === true && a.len === b.len &&
    (a.len === 0 || Object.keys(a.fields).every(k => equal(a.fields[k], b.fields[k])));
}
