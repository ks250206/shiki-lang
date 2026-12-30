// Runs an operation of the WasmGC host modules (../wasmgc/*.mjs) on the values
// of this target. Those modules take and return plain arrays, byte arrays and
// numbers, so the result type of COMPUTE_TABLE gives each part of the reply its
// runtime form (ADR 0357).
function sharedInput(value) {
  if (Array.isArray(value)) {
    const lanes = laneStorage.get(value);
    if (lanes) return Array.from(lanes.lanes.subarray(0, value.length));
    return typeof value[0] === "object" ? value.map(sharedInput) : value;
  }
  return value?.tag === "@tuple" ? { tag: "@tuple", fields: value.fields.map(sharedInput) } : value;
}
function sharedItems(types) {
  const out = [];
  let depth = 0, from = 0;
  for (let i = 0; i < types.length; i++) {
    if (types[i] === "[" || types[i] === "(") depth++;
    if (types[i] === "]" || types[i] === ")") depth--;
    if (depth === 0) { out.push(types.slice(from, i + 1)); from = i + 1; }
  }
  return out;
}
/** A function that gives a value of the type its runtime form. */
function sharedOutput(type, span) {
  switch (type[0]) {
    case "i": return BigInt;
    case "y": return x => array(Array.from(x, BigInt), span);
    case "[": {
      const item = sharedOutput(type.slice(1, -1), span);
      return x => array(Array.from(x, v => item(v)), span);
    }
    case "(": {
      const items = sharedItems(type.slice(1, -1)).map(t => sharedOutput(t, span));
      return x => variant("@tuple", items.map((item, i) => item(x.fields[i])), span);
    }
    default: return x => x;
  }
}
function sharedOp(run, name, type, args, span) {
  const reply = run(name, args.map(sharedInput));
  return variant(reply.tag, [reply.tag === "Ok" ? sharedOutput(type, span)(reply.fields[0]) : reply.fields[0]], span);
}
