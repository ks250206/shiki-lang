
// Zero-copy views (ADR 0252), as views.rs. A StrView is the JavaScript
// string of its text: engines share the storage of a cut string with the
// string it was cut from. A Slice keeps its array and its bounds, so making
// one, narrowing it or splitting it copies no item.
class ShikiSlice {
  constructor(base, lo, hi) {
    this.base = base;
    this.lo = lo;
    this.hi = hi;
    this[depth] = base[depth] ?? 1;
  }
  get length() { return this.hi - this.lo; }
  item(i) { return this.base[this.lo + i]; }
  *[Symbol.iterator]() { for (let i = this.lo; i < this.hi; i++) yield this.base[i]; }
}
// `lo..<hi` as numbers when 0 <= lo <= hi <= len, else null.
function viewRange(lo, hi, len) {
  return lo < 0n || lo > hi || hi > BigInt(len) ? null : [Number(lo), Number(hi)];
}
function badView(lo, hi, len, span) {
  fail(span, "SHK-R007", "view " + lo + "..<" + hi + " out of bounds for length " + len);
}
function sliceEqual(a, b) {
  if (!(b instanceof ShikiSlice) || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (!equal(a.item(i), b.item(i))) return false;
  return true;
}
// `v[i]` on a Slice or a StrView.
function viewAt(v, index, span) {
  const items = typeof v === "string" ? scalars(v) ?? v : v;
  const i = slot(items, index);
  if (i < 0) fail(span, "SHK-R007", "index " + index + " out of bounds for length " + items.length);
  return typeof v === "string" ? items[i] : v.item(i);
}
// `as_view`, `view` and `slice` of a String or a StrView; every other
// StrView method is the String method of the same name.
function textView(v, op, args, span) {
  if (op === "as_view") return v;
  const [lo, hi] = args, items = scalars(v), len = (items ?? v).length;
  const range = viewRange(lo, hi, len);
  if (!range) return op === "slice" ? variant("None", [], span) : badView(lo, hi, len, span);
  const part = items ? items.slice(range[0], range[1]).join("") : v.slice(range[0], range[1]);
  return op === "slice" ? variant("Some", [part], span) : part;
}
// The methods of a Slice, and `as_slice` and `view` of an Array.
function sliceMethod(ctx, v, op, args, span) {
  const [a, b] = args;
  const some = x => variant("Some", [x], span);
  const none = () => variant("None", [], span);
  if (Array.isArray(v) || v instanceof Float64Array) {
    if (op === "as_slice" || op === "as_view") return new ShikiSlice(v, 0, v.length);
    const range = viewRange(a, b, v.length);
    return range ? new ShikiSlice(v, range[0], range[1]) : badView(a, b, v.length, span);
  }
  const n = v.length;
  switch (op) {
    case "len": return BigInt(n);
    case "is_empty": return n === 0;
    case "get": return a < 0n || a >= BigInt(n) ? none() : some(v.item(Number(a)));
    case "first": return n ? some(v.item(0)) : none();
    case "last": return n ? some(v.item(n - 1)) : none();
    case "as_slice": return v;
    case "view": case "slice": {
      const range = viewRange(a, b, n);
      if (!range) return op === "slice" ? none() : badView(a, b, n, span);
      const part = new ShikiSlice(v.base, v.lo + range[0], v.lo + range[1]);
      return op === "slice" ? some(part) : part;
    }
    case "split_at": {
      if (a < 0n || a > BigInt(n)) fail(span, "SHK-R007", "index " + a + " out of bounds for length " + n);
      const at = v.lo + Number(a);
      return variant("@tuple", [new ShikiSlice(v.base, v.lo, at), new ShikiSlice(v.base, at, v.hi)], span);
    }
    case "contains": for (const x of v) if (equal(x, a)) return true; return false;
    case "index_of": {
      let i = 0;
      for (const x of v) {
        if (equal(x, a)) return some(BigInt(i));
        i++;
      }
      return none();
    }
    case "starts_with": case "ends_with": {
      if (a.length > n) return false;
      const at = op === "starts_with" ? 0 : n - a.length;
      for (let i = 0; i < a.length; i++) if (!equal(v.item(at + i), a.item(i))) return false;
      return true;
    }
    case "iter": return {
      [depth]: v[depth], limit: BigInt(n),
      *iterate() { yield* v; },
      *backward() { for (let i = v.hi; i > v.lo;) yield v.base[--i]; }
    };
    case "to_array": return array(v.base.slice(v.lo, v.hi), span);
    case "to_string": return display(v);
  }
  fail(span, "SHK-B001", "unsupported on the js target: method '" + op + "'");
}
