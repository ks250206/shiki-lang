// Flags are an object of booleans, as in jco, or a bitmask. A missing label is
// false. Bits without a label are ignored in both directions.
function mask(t, v) {
  if (Number.isInteger(v) && v >= -0x80000000 && v <= 0xffffffff) return (v & known(t)) >>> 0;
  if (v === null || typeof v !== "object" || Array.isArray(v)
      || !Object.keys(v).every(k => t.names.includes(k))) invalid("flags " + t.names.join(", "));
  return t.names.reduce((bits, name, i) => {
    const on = Object.hasOwn(v, name) ? v[name] : undefined;
    if (on !== undefined && typeof on !== "boolean") invalid("a boolean flag " + name);
    return on ? (bits | 1 << i) >>> 0 : bits;
  }, 0);
}

function known(t) {
  return 0xffffffff >>> (32 - t.names.length);
}

function labels(t, v) {
  return Object.fromEntries(t.names.map((name, i) => [name, (v >>> i & 1) === 1]));
}
