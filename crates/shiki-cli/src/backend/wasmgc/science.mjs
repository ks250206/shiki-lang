// TIFF, NetCDF classic, Parquet and typed samples for `shiki:science`
// (ADR 0100): the readers, writers, limits and messages of
// crates/shiki-interpreter/src/standard/{sciformat,tiff,netcdf,parquet}.rs.
const SCI_BYTES = 16 << 20, SCI_ELEMENTS = 1048576, SCI_DECODED = 8388608;
class SciError extends Error {}
function sciFail(message) { throw new SciError(message); }
function sciTuple(...fields) { return variant("@tuple", fields); }
function sciUtf8(bytes, message) {
  try { return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes); } catch { return sciFail(message); }
}
function sciLossy(bytes) { return new TextDecoder("utf-8", { ignoreBOM: true }).decode(bytes); }
function sciEncode(text) { return new TextEncoder().encode(text); }
function sciTrim(text) { return text.replace(/\0+$/u, ""); }
// Bytes, or the words of an Array[Int]. `wasm-gc` sends words only when one
// of them is no byte. The JavaScript target always holds words.
function sciBytes(value) {
  try { return compReadBytes(value); } catch (e) { throw e instanceof CompressError ? new SciError(e.message) : e; }
}
function sciOutput(bytes) { return bytes.length > SCI_BYTES ? sciFail("byte limit exceeded") : bytes; }
function sciItems(xs) { return xs.length > SCI_ELEMENTS ? sciFail("element limit exceeded") : xs; }
function sciBudget(limit) {
  return { left: limit, charge(n, what) { if ((this.left -= n) < 0) sciFail("decoded size limit exceeded by " + what); } };
}
// Rust's `{}` of an f64.
function sciFloat(x) {
  if (Number.isNaN(x)) return "NaN";
  if (!Number.isFinite(x)) return x > 0 ? "inf" : "-inf";
  const sign = x < 0 || Object.is(x, -0) ? "-" : "", [m, e] = Math.abs(x).toExponential().split("e");
  const d = m.replace(".", ""), k = Number(e);
  if (k < 0) return sign + "0." + "0".repeat(-k - 1) + d;
  return sign + (d.length <= k + 1 ? d + "0".repeat(k + 1 - d.length) : d.slice(0, k + 1) + "." + d.slice(k + 1));
}
// The characters above ASCII that Rust's `{:?}` of a string escapes, as the
// lengths of alternating ranges: base 32, low digit first. Node has another
// version of Unicode. The test `debug_escapes` compares and writes the text.
const SCI_ESCAPED = "#D$/$U5S&+%)'*$$$7$C**I($I$$[$Q$$$$%$%$,>')4-.$$Q$83$H&+$)%%$'C$%$$A@]%.$1N$,*&;'$,$&$*2$<($$.(C$3M$]$Z$$$$'+'$&*-%@$%$+%%%9$*$$&'&$$%)%%%$$0%$&';($$)'%%9$*$%$%$%'&;'$$*-%&$$/$$,$&$9$*$%$(&'+$$%&$2%'/*$+%$+%%%9$*$%$(&$%$)%%%2%$&'5.$$)&&$'&%$$$%&%&&&/($$%&&$&&$88)&$+$&$:$3&$&'6&$%%%'-*-$.$&$:$-$(&%%$$%:&$%'-$&1.$&$L$%$$%(&$&$%'&$-'=%%$5&;$,$$%*,%)**-%&/S$$%.++0H$%$$$($;$$$-$%,$%($$,-%'C$;%>$$$$$1$G$5$($%(T$+$)$0H$P$'$)$%%%<%'&3'0$%%)$2$K$$$($%R'%K*$'%*$$$'%L$$'%D$$'%*$$$'%2$]$$'%F%(@&=)Y%%)%C7$?&]%*506&%,510$&2W$%$*+$%.,&-)-).(-)]%*(%E$$$(I%-B''%&'%$)*$&M$%(.O$'=).&]$%%&[$$$,$$%+)0-)-)1Y%S$-'&+$@,/%C$'%)[$$$%&$$0S$+%(2&b$(N$%..$0$*'$)$&%$(C)C%Y+%)%I$%)%+$$$$$$$B%X$$2$1%)$6%&$,4;+R$4%%T%_$O''^79.8W[$%].&%(P$$$($%[$*%2:,*$*$*$*$*$*$*$*D$b%%'?=$]%/Y)=3$L$)3$Y%'H&(N$$V$$M$$Y%,S$$PV?&Z$,`-7R$'$-C$%S%%)+b)'$14$&$'$<%('-)[$+G%-/;0$I$+<.$/A)S$$%'%%%$0$.'*$<$L$)%%%.&$+$$%-%C$$V$$$&%%(%$$$;4%+.)%)%),*$*$b$%X&$%$'&-)Ga-/:'T$GK+Q.%M&I$*/(($$;$($$$%$%$M7C$33-9F$$6$''($J''c'$A&)%)%)%&&*$*0%%/$=$6$%$2%1E$_&(&'P$&[%$0&$R$P$F'@&T$3>'G$,A(I$-A$H$'1M$b'%-)G$'G$'K$+W$./$2$*$%$.$2$*$%&W$/Z,,9-+;)$M$$1C%)%$$O$$%&$%:$K%+,S$6$%(D$&>(>I$[$'7%R$2'$&$@-,*,*C%C$H$)/,Y$&@%>(=*'/*S%L%Z$V$0V$*M$/-)I$+;+%S)B$M$&$%%3)$%(B4K$+9.,95''I$?7:,$$Y$2*'A$%%$/T$'%%%$'1<*-,G$($,5+F$$&.W$,$$+'%$3$7.5$?&%')$%c$*$$$'$2$.)R$$&0-+%$+%%%9$*$%$(&$$$$'%%%%&$/*?-$$%$$I$$$$%2$$%&$$&$%J$[$+%&$$8$$$&AS$$%)$$%$$%$%'+-I(R$$%)'%$%>G$V$+%$$%'.-)06N$$$$%+%)-)7?>&$$%'$,:](R$,$%$G&V%/+%$%+$%$;$($%)'$&,-I%+%M$+'$'>$-K$)%'+,$)%&Q$0$%,0L%*.Y%$&$$$[%E$1-),$I$1$$)-@&C$<$*$%$N%*$%$I$8$,-))$%$H$'%$$$$*-)O$'-*$Q*6%',2$G$+%&:Y%$2U$0_?I&G-/Z,LK%F&0SD$4)<_`&(J5]X)A/&&-IY$]4*B$-'T%$-)A*$-S$*2--$*$8(6S0^$I)_%(<%<O$N%([$.0C%'1(,_I*G$E$c%V&0U?1V$aS*'$*$%$L,,$@&%$1(*O/GK%N&(0&,*-%$%$C_&a*&W0):$&+D$U%W&`$Y*-J$%`$(&9%*A'W'&$0+%%$C$C%7/7/Z%,<J'X%$J%$%%$%%%'$/$$$*$D%$'%+$*$?$'$($$&*$X-$G,%U4Z$'U$+$1$*W&@FBE'1*Y$V$S$b$U'P$-*%-'%C-A5O$'-($S1?'-Y)A%.'$C)B$&$%$*%(,%C**$'$%$2$H)%,S$G%*$'-'%T;G%O%a$E)'$>$%$$%$$-$'$$$$)$'$$$$$$&$%$$%$$$$$$$$$$%$$%'$*$'$'$$$-$4(&$($4W$%Q+O$'G&/2%2$2$H$-R(Z$@0O$',*%1)^'^A%4&0&`)'/'?'[$+-)K$+A%/'%1,J$[-+1%0&J%$$&5$0&/(V'$J&HC$CZL$C$cK'$QW(%TL*2Q6EP%b3ER$N^'(ML+I`I$CE.";
let sciEscapes;
function sciEscaped(code) {
  if (!sciEscapes) {
    sciEscapes = [];
    let at = 128, n = 0, scale = 1;
    for (let i = 0; i < SCI_ESCAPED.length; i++) {
      const c = SCI_ESCAPED.charCodeAt(i), d = c - (c > 92 ? 36 : 35);
      n += (d & 31) * scale;
      scale *= 32;
      if (d < 32) { sciEscapes.push(at += n); n = 0; scale = 1; }
    }
  }
  let lo = 0, hi = sciEscapes.length;
  while (lo < hi) {
    const mid = lo + hi >> 1;
    if (sciEscapes[mid] <= code) lo = mid + 1; else hi = mid;
  }
  return lo % 2 === 1;
}
function sciQuote(s) {
  const plain = { "\n": "\\n", "\r": "\\r", "\t": "\\t", "\0": "\\0", "\\": "\\\\", '"': '\\"' };
  return '"' + s.replace(/["\\\0-\x1f\x7f]|[^\0-\x7f]/gu, c => {
    const code = c.codePointAt(0);
    return plain[c] ?? (code < 128 || sciEscaped(code) ? "\\u{" + code.toString(16) + "}" : c);
  }) + '"';
}
class SciOut {
  constructor(big) { this.bytes = new Uint8Array(1024); this.length = 0; this.big = big; }
  room(n) {
    if (this.length + n <= this.bytes.length) return;
    const grown = new Uint8Array(Math.max(2 * this.bytes.length, this.length + n));
    grown.set(this.bytes);
    this.bytes = grown;
  }
  byte(b) { this.room(1); this.bytes[this.length++] = b; }
  raw(xs) { this.room(xs.length); this.bytes.set(xs, this.length); this.length += xs.length; }
  // An unsigned word of n bytes, at most six of them significant.
  put(w, n) {
    this.room(n);
    this.set(this.length, w, n);
    this.length += n;
  }
  set(at, w, n) {
    for (let i = 0; i < n; i++) {
      this.bytes[at + (this.big ? n - 1 - i : i)] = w % 256;
      w = Math.floor(w / 256);
    }
  }
  pad(n) { while (this.length % n) this.byte(0); }
  done() { return this.bytes.subarray(0, this.length); }
}
class SciCursor {
  constructor(data, big) {
    this.data = data; this.at = 0; this.big = big;
    this.view = new DataView(data.buffer, data.byteOffset, data.length);
  }
  take(n) {
    if (n > this.data.length - this.at) sciFail("truncated data");
    this.at += n;
    return this.data.subarray(this.at - n, this.at);
  }
  uint(n) {
    this.take(n);
    const at = this.at - n, little = !this.big;
    return n === 1 ? this.data[at] : n === 2 ? this.view.getUint16(at, little) : n === 4 ? this.view.getUint32(at, little)
      : Number(this.view.getBigUint64(at, little));
  }
}
function sciSlice(data, at, n, message) { return at + n > data.length ? sciFail(message) : data.subarray(at, at + n); }

// ---- compression --------------------------------------------------------------
function sciInflate(data, gzip, limit) {
  limit = Math.min(limit, SCI_DECODED);
  try { return gzip ? compGunzipMember(data, 0, limit).data : compUnzlib(data, limit); } catch (e) {
    if (e instanceof CompressError) sciFail(e.message);
    throw e;
  }
}

// ---- typed samples --------------------------------------------------------------
const sciDtypes = {
  bool: ["bool", 1], b1: ["bool", 1], float16: ["float", 2], f2: ["float", 2], float32: ["float", 4], f4: ["float", 4],
  float64: ["float", 8], f8: ["float", 8], int8: ["int", 1], i1: ["int", 1], int16: ["int", 2], i2: ["int", 2],
  int32: ["int", 4], i4: ["int", 4], int64: ["int", 8], i8: ["int", 8], uint8: ["uint", 1], u1: ["uint", 1],
  uint16: ["uint", 2], u2: ["uint", 2], uint32: ["uint", 4], u4: ["uint", 4], uint64: ["uint", 8], u8: ["uint", 8],
};
function sciDtype(text) {
  const found = sciDtypes[/^[<>|=]/u.test(text) ? text.slice(1) : text];
  if (!found || !Object.hasOwn(sciDtypes, /^[<>|=]/u.test(text) ? text.slice(1) : text)) sciFail("unsupported dtype: " + text);
  return { kind: found[0], size: found[1], big: text[0] === ">" };
}
function sciHalf(h) {
  const sign = h & 0x8000 ? -1 : 1, exp = h >> 10 & 31, frac = h & 0x3ff;
  return sign * (exp === 0 ? frac * 2 ** -24 : exp < 31 ? (1 + frac / 1024) * 2 ** (exp - 15) : frac ? NaN : Infinity);
}
const sciWord = new DataView(new ArrayBuffer(8));
function sciToHalf(x) {
  sciWord.setFloat32(0, x);
  const bits = sciWord.getUint32(0), f = Math.fround(x), sign = bits >>> 16 & 0x8000;
  if (Number.isNaN(f)) return sign | 0x7e00;
  const a = Math.abs(f);
  if (a >= 65520) return sign | 0x7c00;
  if (a < 2 ** -25) return sign;
  const e = (bits >>> 23 & 255) - 127;
  if (e < -14) {
    const m = a * 2 ** 24, low = Math.floor(m), rest = m - low;
    return sign | (rest > 0.5 || (rest === 0.5 && low % 2 === 1) ? low + 1 : low);
  }
  const mant = bits & 0x7fffff, rest = mant & 0x1fff;
  let h = (e + 15) << 10 | mant >> 13;
  if (rest > 0x1000 || (rest === 0x1000 && h & 1)) h++;
  return sign | h;
}
function sciCount(dtype, data) {
  if (data.length % dtype.size) sciFail("byte length is not a multiple of the element size");
  const n = data.length / dtype.size;
  return n > SCI_ELEMENTS ? sciFail("element limit exceeded") : n;
}
function sciUnpackFloats(dtype, data) {
  const n = sciCount(dtype, data), { kind, size, big } = dtype, little = !big;
  const view = new DataView(data.buffer, data.byteOffset, data.length), out = new Array(n);
  const read = kind === "float" ? (size === 2 ? at => sciHalf(view.getUint16(at, little)) : size === 4 ? at => view.getFloat32(at, little) : at => view.getFloat64(at, little))
    : kind === "int" ? (size === 1 ? at => view.getInt8(at) : size === 2 ? at => view.getInt16(at, little) : size === 4 ? at => view.getInt32(at, little) : at => Number(view.getBigInt64(at, little)))
    : size === 1 ? at => view.getUint8(at) : size === 2 ? at => view.getUint16(at, little) : size === 4 ? at => view.getUint32(at, little) : at => Number(view.getBigUint64(at, little));
  for (let i = 0; i < n; i++) out[i] = read(i * size);
  return out;
}
function sciUnpackInts(dtype, data) {
  const n = sciCount(dtype, data), { kind, size, big } = dtype, little = !big;
  if (kind === "float") sciFail("expected an integer dtype");
  if (size < 8) return sciUnpackFloats(dtype, data).map(BigInt);
  const view = new DataView(data.buffer, data.byteOffset, data.length);
  return Array.from({ length: n }, (_, i) => {
    const w = view.getBigInt64(8 * i, little);
    return kind === "uint" && w < 0n ? sciFail("uint64 value exceeds Int") : w;
  });
}
function sciPutInt(view, at, dtype, v) {
  const bits = BigInt(8 * dtype.size), unsigned = dtype.kind !== "int";
  const lo = unsigned ? 0n : -(1n << (bits - 1n));
  const hi = dtype.kind === "bool" ? 1n : unsigned ? (1n << bits) - 1n : (1n << (bits - 1n)) - 1n;
  if (v < lo || v > hi) sciFail("sample " + v + " out of range for the dtype");
  const little = !dtype.big;
  if (dtype.size === 8) view.setBigInt64(at, v, little);
  else if (dtype.size === 4) view.setInt32(at, Number(v), little);
  else if (dtype.size === 2) view.setInt16(at, Number(v), little);
  else view.setInt8(at, Number(v));
}
function sciPackFloats(dtype, values) {
  const out = new Uint8Array(values.length * dtype.size), view = new DataView(out.buffer), little = !dtype.big;
  values.forEach((x, i) => {
    const at = i * dtype.size;
    if (dtype.kind !== "float") {
      if (!Number.isInteger(x)) sciFail("expected integral samples for an integer dtype");
      // Rust's `x as i128` saturates, and the message shows the result.
      const v = BigInt(x), top = 1n << 127n;
      sciPutInt(view, at, dtype, v >= top ? top - 1n : v < -top ? -top : v);
    } else if (dtype.size === 2) view.setUint16(at, sciToHalf(x), little);
    else if (dtype.size === 4) view.setFloat32(at, x, little);
    else view.setFloat64(at, x, little);
  });
  return sciOutput(out);
}
function sciPackInts(dtype, values) {
  if (dtype.kind === "float") return sciPackFloats(dtype, values.map(Number));
  const out = new Uint8Array(values.length * dtype.size), view = new DataView(out.buffer);
  values.forEach((v, i) => sciPutInt(view, i * dtype.size, dtype, v));
  return sciOutput(out);
}

// ---- NetCDF classic --------------------------------------------------------------
const cdfTypes = [null, "byte", "char", "short", "int", "float", "double"], cdfSizes = [0, 1, 1, 2, 4, 4, 8];
function cdfPad(n) { return Math.ceil(n / 4) * 4; }
function cdfCount(c) { const n = c.uint(4); return n > 8192 ? sciFail("NetCDF list too long") : n; }
function cdfName(c) {
  const n = c.uint(4);
  if (n === 0 || n > 256) sciFail("invalid NetCDF name");
  const name = sciUtf8(c.take(n), "NetCDF name is not UTF-8");
  c.take(cdfPad(n) - n);
  return name;
}
function cdfType(t) { return t >= 1 && t <= 6 ? cdfTypes[t] : sciFail("unsupported NetCDF data type"); }
function cdfValues(raw, t) {
  if (t === 2) return [[], sciTrim(sciUtf8(raw, "NetCDF text is not UTF-8"))];
  const view = new DataView(raw.buffer, raw.byteOffset, raw.length), size = cdfSizes[t], out = new Array(raw.length / size);
  for (let i = 0; i < out.length; i++) {
    const at = i * size;
    out[i] = t === 1 ? view.getInt8(at) : t === 3 ? view.getInt16(at) : t === 4 ? view.getInt32(at) : t === 5 ? view.getFloat32(at) : view.getFloat64(at);
  }
  return [out, ""];
}
function cdfAttrs(c) {
  const tag = c.uint(4), n = cdfCount(c);
  if (tag === 0 && n === 0) return [];
  if (tag !== 0x0c) sciFail("invalid NetCDF attribute list");
  const out = [];
  for (let i = 0; i < n; i++) {
    const name = cdfName(c), t = c.uint(4), type = cdfType(t), used = c.uint(4) * cdfSizes[t];
    if (used > SCI_BYTES) sciFail("NetCDF values too large");
    const [values, label] = cdfValues(c.take(used), t);
    c.take(cdfPad(used) - used);
    out.push(sciTuple(name, type, values, label));
  }
  return out;
}
function cdfDecode(data) {
  const magic = sciLossy(data.subarray(0, 3)), version = data[3];
  if (data[0] === 0x89 && sciLossy(data.subarray(1, 4)) === "HDF") sciFail("NetCDF-4 (HDF5) files are unsupported");
  if (magic === "CDF" && version === 5) sciFail("NetCDF CDF-5 files are unsupported");
  if (magic !== "CDF" || (version !== 1 && version !== 2)) sciFail("not a NetCDF classic file");
  const c = new SciCursor(data, true);
  c.at = 4;
  let records = c.uint(4);
  const streaming = records === 0xffffffff;
  if (streaming) records = 0;
  let tag = c.uint(4), n = cdfCount(c);
  if (!(tag === 0 && n === 0) && tag !== 0x0a) sciFail("invalid NetCDF dimension list");
  const dims = [];
  let unlimited = -1;
  for (let i = 0; i < n; i++) {
    const name = cdfName(c), length = c.uint(4);
    if (length === 0) {
      if (unlimited >= 0) sciFail("NetCDF has more than one unlimited dimension");
      unlimited = i;
    }
    dims.push([name, length]);
  }
  const globals = cdfAttrs(c);
  tag = c.uint(4);
  n = cdfCount(c);
  if (!(tag === 0 && n === 0) && tag !== 0x0b) sciFail("invalid NetCDF variable list");
  const vars = [];
  for (let i = 0; i < n; i++) {
    const name = cdfName(c), rank = c.uint(4), ids = [];
    if (rank > 32) sciFail("NetCDF variable rank too large");
    for (let k = 0; k < rank; k++) {
      const id = c.uint(4);
      if (id >= dims.length) sciFail("NetCDF variable refers to an unknown dimension");
      ids.push(id);
    }
    if (ids.slice(1).some(d => d === unlimited)) sciFail("NetCDF unlimited dimension must be the first");
    const attrs = cdfAttrs(c), t = c.uint(4);
    cdfType(t);
    c.uint(4);
    const begin = c.uint(version === 1 ? 4 : 8), record = ids.length > 0 && ids[0] === unlimited;
    let slab = cdfSizes[t];
    for (const d of ids.slice(record ? 1 : 0)) {
      slab *= dims[d][1];
      if (slab > SCI_BYTES * 16) sciFail("NetCDF variable too large");
    }
    vars.push({ name, ids, attrs, t, begin, record, slab });
  }
  const live = vars.filter(v => v.record);
  const size = live.length === 1 ? live[0].slab : live.reduce((sum, v) => sum + cdfPad(v.slab), 0);
  if (streaming) {
    const first = live.length ? Math.min(...live.map(v => v.begin)) : data.length;
    records = size ? Math.floor(Math.max(0, data.length - first) / size) : 0;
  }
  let budget = SCI_ELEMENTS;
  const decoded = sciBudget(SCI_DECODED);
  const outVars = vars.map(v => {
    const count = v.record ? records : 1, parts = [];
    let total = 0;
    for (let r = 0; r < count; r++) {
      const s = sciSlice(data, v.begin + r * size, v.slab, "NetCDF variable " + v.name + " data out of bounds");
      decoded.charge(v.slab, "NetCDF data");
      if (v.slab === 0) break;
      parts.push(s);
      total += s.length;
    }
    const raw = new Uint8Array(total);
    let at = 0;
    for (const s of parts) { raw.set(s, at); at += s.length; }
    if ((budget -= total / cdfSizes[v.t]) < 0) sciFail("NetCDF exceeds element limit");
    const [values, label] = cdfValues(raw, v.t), shape = v.ids.map(d => BigInt(dims[d][1]));
    if (v.record) shape[0] = BigInt(records);
    return sciTuple(v.name, v.ids.map(BigInt), shape, v.attrs, cdfTypes[v.t], values, label);
  });
  const outDims = dims.map(([name, length], i) => sciTuple(name, BigInt(i === unlimited ? records : length), i === unlimited));
  return sciTuple(BigInt(version), outDims, globals, outVars);
}
function cdfCheck(name) {
  if (name === "" || sciEncode(name).length > 256 || name.includes("/") || name.includes("\0")) sciFail("invalid NetCDF name: " + sciQuote(name));
}
function cdfWord(out, v) { if (v > 0xffffffff) sciFail("NetCDF size exceeds 32 bits"); out.put(v, 4); }
function cdfPutName(out, name) {
  cdfCheck(name);
  const raw = sciEncode(name);
  cdfWord(out, raw.length);
  out.raw(raw);
  out.pad(4);
}
function cdfCode(name) {
  const t = cdfTypes.indexOf(name);
  return t > 0 ? t : sciFail("unsupported NetCDF data type " + name);
}
function cdfEncodeValues(t, numbers, label) {
  if (t === 2) return sciEncode(label);
  const size = cdfSizes[t], out = new Uint8Array(numbers.length * size), view = new DataView(out.buffer);
  const whole = (x, lo, hi) => Number.isInteger(x) && x >= lo && x <= hi ? x : sciFail("value " + sciFloat(x) + " out of range for the NetCDF type");
  numbers.forEach((x, i) => {
    const at = i * size;
    if (t === 1) view.setInt8(at, whole(x, -128, 127));
    else if (t === 3) view.setInt16(at, whole(x, -32768, 32767));
    else if (t === 4) view.setInt32(at, whole(x, -2147483648, 2147483647));
    else if (t === 5) view.setFloat32(at, x);
    else view.setFloat64(at, x);
  });
  return out;
}
function cdfPutAttrs(out, attrs) {
  if (attrs.length === 0) { out.put(0, 8); return; }
  if (attrs.length > 8192) sciFail("too many NetCDF attributes");
  cdfWord(out, 0x0c);
  cdfWord(out, attrs.length);
  for (const { fields: [name, type, numbers, label] } of attrs) {
    cdfPutName(out, name);
    const t = cdfCode(type), raw = cdfEncodeValues(t, sciItems(numbers), label);
    cdfWord(out, t);
    cdfWord(out, raw.length / cdfSizes[t]);
    out.raw(raw);
    out.pad(4);
  }
}
function cdfEncode(version, dimValues, globals, varValues) {
  if (version !== 1n && version !== 2n) sciFail("NetCDF version must be 1 (classic) or 2 (64-bit offset)");
  const dims = dimValues.map(({ fields: [name, length, record] }) =>
    [name, length < 0n ? sciFail("invalid NetCDF dimension length") : Number(length), record]);
  if (dims.length > 8192) sciFail("too many NetCDF dimensions");
  if (new Set(dims.map(d => d[0])).size !== dims.length) sciFail("duplicate NetCDF dimension name");
  const unlimited = dims.findIndex(d => d[2]);
  if (dims.filter(d => d[2]).length > 1) sciFail("NetCDF allows one unlimited dimension");
  if (dims.some(d => !d[2] && d[1] === 0)) sciFail("fixed NetCDF dimensions must be positive");
  const vars = [];
  let records = null;
  for (const { fields: [name, idValues, attrs, type, numbers, label] } of varValues) {
    cdfCheck(name);
    const ids = sciItems(idValues).map(i => i < 0n || i >= BigInt(dims.length) ? sciFail("NetCDF variable refers to an unknown dimension") : Number(i));
    if (ids.length > 32 || (unlimited >= 0 && ids.slice(1).includes(unlimited))) sciFail("NetCDF unlimited dimension must be the first");
    const t = cdfCode(type), raw = cdfEncodeValues(t, sciItems(numbers), label);
    const record = ids.length > 0 && ids[0] === unlimited;
    let slab = cdfSizes[t];
    for (const d of ids.slice(record ? 1 : 0)) {
      slab *= dims[d][1];
      if (slab > SCI_BYTES) sciFail("NetCDF variable too large");
    }
    if (record) {
      if (slab === 0 || raw.length % slab) sciFail("NetCDF record variable " + name + " has a partial record");
      records ??= raw.length / slab;
      if (records !== raw.length / slab) sciFail("NetCDF record variables disagree on the record count");
    } else if (raw.length !== slab) sciFail("NetCDF variable " + name + " does not match its dimensions");
    vars.push({ name, ids, attrs, t, raw, record, slab });
  }
  records ??= 0;
  if (new Set(vars.map(v => v.name)).size !== vars.length) sciFail("duplicate NetCDF variable name");
  const out = new SciOut(true);
  out.raw(sciEncode("CDF"));
  out.byte(Number(version));
  cdfWord(out, records);
  if (dims.length === 0) out.put(0, 8);
  else {
    cdfWord(out, 0x0a);
    cdfWord(out, dims.length);
    for (const [name, length, record] of dims) { cdfPutName(out, name); cdfWord(out, record ? 0 : length); }
  }
  cdfPutAttrs(out, globals);
  if (vars.length === 0) out.put(0, 8);
  else {
    cdfWord(out, 0x0b);
    cdfWord(out, vars.length);
    for (const v of vars) {
      cdfPutName(out, v.name);
      cdfWord(out, v.ids.length);
      for (const d of v.ids) cdfWord(out, d);
      cdfPutAttrs(out, v.attrs);
      cdfWord(out, v.t);
      cdfWord(out, Math.min(cdfPad(v.slab), 0xffffffff));
      v.slot = out.length;
      out.put(0, version === 1n ? 4 : 8);
    }
  }
  for (const v of vars) {
    if (v.record) continue;
    v.offset = out.length;
    out.raw(v.raw);
    out.pad(4);
  }
  const live = vars.filter(v => v.record), single = live.length === 1;
  let at = out.length;
  for (const v of live) { v.offset = at; at += single ? v.slab : cdfPad(v.slab); }
  for (let r = 0; r < records; r++) {
    for (const v of live) {
      out.raw(v.raw.subarray(r * v.slab, (r + 1) * v.slab));
      if (!single) out.pad(4);
    }
    if (out.length > SCI_BYTES) sciFail("NetCDF file exceeds byte limit");
  }
  for (const v of vars) {
    if (version === 1n && v.offset > 0xffffffff) sciFail("NetCDF classic offset exceeds 32 bits");
    out.set(v.slot, v.offset, version === 1n ? 4 : 8);
  }
  return out.length > SCI_BYTES ? sciFail("NetCDF file exceeds byte limit") : out.done();
}

// ---- TIFF --------------------------------------------------------------------------
const tifSizes = [0, 1, 1, 2, 4, 8, 1, 1, 2, 4, 8, 4, 8, 4];
function tifEntry(c, kind, count, decoded) {
  const size = tifSizes[kind];
  if (!size) { c.take(4); return null; }
  const total = count * size, opaque = kind === 2 || kind === 7;
  if (count > SCI_BYTES || total > SCI_BYTES) sciFail("TIFF tag value too large");
  decoded.charge(total + (opaque ? 0 : count) * 8, "TIFF tags");
  const raw = total <= 4 ? c.take(4).subarray(0, total) : sciSlice(c.data, c.uint(4), total, "TIFF tag value out of bounds");
  const view = new DataView(raw.buffer, raw.byteOffset, raw.length), little = !c.big, numbers = [];
  for (let i = 0; !opaque && i < count; i++) {
    const at = i * size;
    numbers.push(kind === 1 ? view.getUint8(at) : kind === 6 ? view.getInt8(at) : kind === 3 ? view.getUint16(at, little)
      : kind === 8 ? view.getInt16(at, little) : kind === 4 || kind === 13 ? view.getUint32(at, little) : kind === 9 ? view.getInt32(at, little)
      : kind === 11 ? view.getFloat32(at, little) : kind === 12 ? view.getFloat64(at, little)
      : kind === 5 ? view.getUint32(at, little) / view.getUint32(at + 4, little) : view.getInt32(at, little) / view.getInt32(at + 4, little));
  }
  return { kind, numbers, raw };
}
function tifUint(tags, tag) {
  const v = tags.get(tag)?.numbers[0];
  return v !== undefined && v >= 0 && (Number.isInteger(v)) ? v : undefined;
}
function tifList(tags, tag) {
  const e = tags.get(tag);
  if (!e) sciFail("missing TIFF tag " + tag);
  return e.numbers.map(v => v >= 0 && Number.isInteger(v) && v <= SCI_BYTES * 16 ? v : sciFail("invalid TIFF tag " + tag));
}
function tifUnpackBits(raw, expected) {
  const out = new Uint8Array(expected);
  let n = 0;
  for (let i = 0; i < raw.length && n < expected;) {
    const b = raw[i++] << 24 >> 24;
    if (b >= 0) {
      const s = sciSlice(raw, i, b + 1, "truncated PackBits run");
      out.set(s.subarray(0, expected - n), n);
      n += b + 1;
      i += b + 1;
    } else if (b !== -128) {
      if (i >= raw.length) sciFail("truncated PackBits run");
      out.fill(raw[i++], n, n + 1 - b);
      n += 1 - b;
    }
  }
  return out.subarray(0, Math.min(n, expected));
}
function tifLzw(raw, expected) {
  const prefix = new Uint16Array(4096), last = new Uint8Array(4096), lengths = new Uint16Array(4096), limit = Math.max(expected, 1) * 2;
  for (let b = 0; b < 256; b++) { last[b] = b; lengths[b] = 1; }
  const out = new SciOut(false);
  let size = 258, bit = 0, width = 9, prev = -1;
  const emit = code => {
    const n = lengths[code], start = out.length;
    out.room(n);
    out.length += n;
    for (let k = n - 1, c = code; k >= 0; k--) { out.bytes[start + k] = last[c]; c = prefix[c]; }
    return n ? out.bytes[start] : undefined;
  };
  while (bit + width <= raw.length * 8) {
    let code = 0;
    for (let k = 0; k < width; k++, bit++) code = code << 1 | raw[bit >> 3] >> (7 - bit % 8) & 1;
    if (code === 257) break;
    if (code === 256) { size = 258; width = 9; prev = -1; continue; }
    if (prev < 0) {
      if (code > 255) sciFail("invalid LZW code");
      out.byte(code);
      prev = code;
      continue;
    }
    let first;
    if (code < size) first = emit(code);
    else if (code === size) { first = emit(prev); out.byte(first); } else sciFail("invalid LZW code");
    if (size < 4096) { prefix[size] = prev; last[size] = first; lengths[size] = lengths[prev] + 1; size++; }
    prev = code;
    if (out.length > limit || out.length > SCI_DECODED) sciFail("LZW data exceeds decoded size limit");
    width = size + 1 >= 2048 ? 12 : size + 1 >= 1024 ? 11 : size + 1 >= 512 ? 10 : 9;
  }
  return out.done();
}
function tifPage(data, tags, budget, decoded, big) {
  const width = tifUint(tags, 256) ?? sciFail("missing TIFF ImageWidth"), height = tifUint(tags, 257) ?? sciFail("missing TIFF ImageLength");
  if (width === 0 || height === 0 || width > 65536 || height > 65536) sciFail("invalid TIFF image dimensions");
  const samples = tifUint(tags, 277) ?? 1;
  if (samples < 1 || samples > 16) sciFail("unsupported TIFF SamplesPerPixel");
  let depths = [1];
  try { depths = tifList(tags, 258); } catch (e) { if (!(e instanceof SciError)) throw e; }
  const bits = depths[0] ?? sciFail("invalid TIFF BitsPerSample");
  if ((depths.length !== samples && depths.length !== 1) || depths.some(b => b !== bits)) sciFail("TIFF samples with mixed bit depths are unsupported");
  const kind = [undefined, "uint", "int", "float"][tifUint(tags, 339) ?? 1] ?? sciFail("unsupported TIFF SampleFormat");
  if (!(kind === "float" ? [16, 32, 64] : [8, 16, 32, 64]).includes(bits)) sciFail("unsupported TIFF bit depth " + bits);
  const compression = tifUint(tags, 259) ?? 1, photometric = tifUint(tags, 262) ?? 1, planar = tifUint(tags, 284) ?? 1;
  if (planar !== 1 && planar !== 2) sciFail("unsupported TIFF PlanarConfiguration");
  const predictor = tifUint(tags, 317) ?? 1;
  if (predictor !== 1 && (predictor !== 2 || kind === "float")) sciFail("unsupported TIFF Predictor");
  const count = width * height * samples;
  if (count > budget.left) sciFail("TIFF exceeds element limit");
  budget.left -= count;
  const bps = bits / 8, tiled = tags.has(322);
  let segW, segH, offsets, counts;
  if (tiled) {
    segW = tifUint(tags, 322) ?? sciFail("invalid TIFF TileWidth");
    segH = tifUint(tags, 323) ?? sciFail("missing TIFF TileLength");
    if (segW === 0 || segH === 0 || segW > 65536 || segH > 65536) sciFail("invalid TIFF tile size");
    [offsets, counts] = [tifList(tags, 324), tifList(tags, 325)];
  } else {
    segW = width;
    segH = Math.min(tifUint(tags, 278) ?? height, height);
    if (segH === 0) sciFail("invalid TIFF RowsPerStrip");
    [offsets, counts] = [tifList(tags, 273), tifList(tags, 279)];
  }
  const across = Math.ceil(width / segW), down = Math.ceil(height / segH), perSeg = planar === 2 ? 1 : samples;
  if (offsets.length !== across * down * (planar === 2 ? samples : 1) || counts.length !== offsets.length) sciFail("TIFF strip or tile count mismatch");
  if (count * bps > SCI_DECODED) sciFail("TIFF exceeds decoded size limit");
  const out = new Uint8Array(count * bps);
  offsets.forEach((off, i) => {
    const plane = Math.floor(i / (across * down)), k = i % (across * down);
    const sx = (k % across) * segW, sy = Math.floor(k / across) * segH, rows = tiled ? segH : Math.min(segH, height - sy);
    const expected = segW * perSeg * bps * rows;
    if (expected > SCI_DECODED) sciFail("TIFF strip exceeds decoded size limit");
    const raw = sciSlice(data, off, counts[i], "TIFF strip out of bounds");
    decoded.charge(expected, "TIFF strips");
    let seg = compression === 1 ? raw : compression === 8 || compression === 32946 ? sciInflate(raw, false, expected)
      : compression === 32773 ? tifUnpackBits(raw, expected) : compression === 5 ? tifLzw(raw, expected)
      : sciFail("unsupported TIFF compression " + compression);
    if (seg.length < expected) sciFail("truncated TIFF strip");
    seg = seg.slice(0, expected);
    if (predictor === 2) tifPredictor(seg, bps, big, segW * perSeg, perSeg);
    for (let y = 0; y < rows && sy + y < height; y++) {
      for (let x = 0; x < segW && sx + x < width; x++) {
        for (let s = 0; s < perSeg; s++) {
          const at = ((y * segW + x) * perSeg + s) * bps, to = (((sy + y) * width + sx + x) * samples + plane + s) * bps;
          for (let b = 0; b < bps; b++) out[to + b] = seg[at + (big ? bps - 1 - b : b)];
        }
      }
    }
  });
  return { width, height, samples, bits, kind, photometric, compression, planar, tags, data: out };
}
// Horizontal differencing: a carry chain over the bytes of each word.
function tifPredictor(seg, size, big, rowLength, stride) {
  const row = rowLength * size;
  for (let start = 0; start + row <= seg.length; start += row) {
    for (let i = stride; i < rowLength; i++) {
      const cur = start + i * size, prev = cur - stride * size;
      for (let b = 0, carry = 0; b < size; b++) {
        const k = big ? size - 1 - b : b, sum = seg[prev + k] + seg[cur + k] + carry;
        seg[cur + k] = sum;
        carry = sum >> 8;
      }
    }
  }
}
function tifDecode(data, maxPages, packed) {
  if (maxPages < 1n || maxPages > 4096n) sciFail("page limit must be in 1..=4096");
  const head = data.length < 4 ? "" : String.fromCharCode(...data.subarray(0, 4));
  if (head === "II+\0" || head === "MM\0+") sciFail("BigTIFF is unsupported");
  if (head !== "II*\0" && head !== "MM\0*") sciFail("not a TIFF file");
  const big = head[0] === "M", c = new SciCursor(data, big), seen = new Set(), pages = [];
  c.at = 4;
  let next = c.uint(4);
  const budget = { left: SCI_ELEMENTS }, decoded = sciBudget(SCI_DECODED);
  while (next !== 0 && pages.length < Number(maxPages)) {
    if (seen.has(next) || next < 8) sciFail("TIFF IFD chain loops");
    seen.add(next);
    c.at = Math.min(next, data.length);
    const n = c.uint(2), tags = new Map();
    if (n === 0 || n > 1024) sciFail("invalid TIFF IFD entry count");
    for (let i = 0; i < n; i++) {
      const tag = c.uint(2), kind = c.uint(2), e = tifEntry(c, kind, c.uint(4), decoded);
      if (!e) continue;
      if ((tag === 282 || tag === 283) && (kind !== 5 || e.numbers.length !== 1 || !Number.isFinite(e.numbers[0]))) sciFail("invalid TIFF resolution");
      tags.set(tag, e);
    }
    next = c.uint(4);
    pages.push(tifPage(data, tags, budget, decoded, big));
  }
  if (pages.length === 0) sciFail("TIFF has no images");
  return pages.map(p => {
    const tags = [...p.tags].sort((a, b) => a[0] - b[0]).map(([tag, e]) => sciTuple(BigInt(tag), BigInt(e.kind),
      e.kind === 7 ? Array.from(e.raw) : e.numbers, e.kind === 2 ? sciTrim(sciLossy(e.raw)) : ""));
    return sciTuple(BigInt(p.width), BigInt(p.height), BigInt(p.samples), BigInt(p.bits), p.kind, BigInt(p.photometric), BigInt(p.compression),
      BigInt(p.planar), tags, packed ? p.data : sciUnpackFloats({ kind: p.kind, size: p.bits / 8, big: false }, p.data));
  });
}
function tifPackBits(data, row) {
  const out = new SciOut(false);
  for (let from = 0; from < data.length; from += row) {
    const line = data.subarray(from, from + row), n = line.length;
    for (let i = 0; i < n;) {
      let run = 1;
      while (i + run < n && run < 128 && line[i + run] === line[i]) run++;
      if (run >= 2) { out.byte(1 - run & 255); out.byte(line[i]); i += run; continue; }
      const start = i;
      while (i < n && i - start < 128 && !(i + 1 < n && line[i + 1] === line[i])) i++;
      if (i === start) i++;
      out.byte(i - start - 1);
      out.raw(line.subarray(start, i));
    }
  }
  return out.done();
}
// Rust's f64::round: ties away from zero.
function tifRound(x) { const low = Math.floor(x); return x - low >= 0.5 ? low + 1 : low; }
function tifResolution(dpi) {
  if (!(dpi >= 0.000001 && dpi <= 0xffffffff)) sciFail("invalid TIFF resolution");
  let den = 1;
  while (den < 1000000 && dpi * (den * 10) <= 0xffffffff && !Number.isInteger(dpi * den)) den *= 10;
  const num = Math.min(tifRound(dpi * den), 0xffffffff);
  let [a, b] = [num, den];
  while (b) [a, b] = [b, a % b];
  return [5, [num / a, den / a]];
}
function tifEncode(pages, compression, big, packed) {
  if (pages.length === 0 || pages.length > 4096) sciFail("expected 1..4096 TIFF pages");
  const code = { none: 1, deflate: 8, packbits: 32773 }[compression] ?? sciFail("TIFF compression must be none, deflate or packbits");
  const out = new SciOut(big);
  out.raw(big ? [77, 77, 0, 42] : [73, 73, 42, 0]);
  out.put(0, 4);
  let link = 4, total = 0;
  const dim = (v, what) => v >= 1n && v <= 65536n ? Number(v) : sciFail("invalid TIFF " + what);
  for (const { fields: f } of pages) {
    const width = dim(f[0], "width"), height = dim(f[1], "height"), samples = dim(f[2], "samples per pixel");
    if (samples > 16) sciFail("invalid TIFF samples per pixel");
    const kind = f[4];
    if (!["uint", "int", "float"].includes(kind)) sciFail("TIFF sample format must be uint, int or float");
    if (!(kind === "float" ? [16n, 32n, 64n] : [8n, 16n, 32n]).includes(f[3])) sciFail("unsupported TIFF bit depth " + f[3] + " for " + kind);
    const bits = Number(f[3]), description = sciEncode(f[5]);
    if (description.includes(0) || description.length > 65536) sciFail("invalid TIFF description");
    const expected = width * height * samples;
    total += expected;
    if (total > SCI_ELEMENTS) sciFail("TIFF exceeds element limit");
    const size = bits / 8;
    let raw;
    if (packed) {
      raw = sciBytes(f[6]);
      if (raw.length !== expected * size) sciFail("TIFF data length does not match width × height × samples");
      if (big && size > 1) {
        raw = raw.slice();
        for (let at = 0; at < raw.length; at += size) raw.subarray(at, at + size).reverse();
      }
    } else {
      if (sciItems(f[6]).length !== expected) sciFail("TIFF data length does not match width × height × samples");
      raw = sciPackFloats({ kind, size, big }, f[6]);
    }
    const row = width * samples * size;
    let rows = height, x = 0, y = 0;
    if (f.length > 7) [rows, x, y] = [Math.min(dim(f[7], "RowsPerStrip"), height), f[8], f[9]];
    const plain = x === 0 && y === 0;
    const rx = plain ? [5, [1, 1]] : tifResolution(x), ry = plain ? [5, [1, 1]] : tifResolution(y);
    const offsets = [], counts = [];
    for (let at = 0; at < raw.length; at += row * rows) {
      const chunk = raw.subarray(at, at + row * rows), strip = code === 1 ? chunk : code === 8 ? compZlib(chunk) : tifPackBits(chunk, row);
      out.pad(2);
      if (out.length + strip.length > SCI_BYTES) sciFail("TIFF exceeds byte limit");
      offsets.push(out.length);
      counts.push(strip.length);
      out.raw(strip);
    }
    const rgb = samples >= 3, extra = samples - (rgb ? 3 : 1), each = v => new Array(samples).fill(v);
    // [tag, [kind, words]]: 2 ASCII, 3 SHORT, 4 LONG, 5 RATIONAL.
    const entries = [[256, [4, [width]]], [257, [4, [height]]], [258, [3, each(bits)]], [259, [3, [code]]], [262, [3, [rgb ? 2 : 1]]]];
    if (description.length) entries.push([270, [2, [...description, 0]]]);
    entries.push([273, [4, offsets]], [277, [3, [samples]]], [278, [4, [rows]]], [279, [4, counts]], [282, rx], [283, ry], [284, [3, [1]]], [296, [3, [plain ? 1 : 2]]]);
    if (extra > 0) entries.push([338, [3, Array.from({ length: extra }, (_, i) => i ? 0 : 2)]]);
    entries.push([339, [3, each(kind === "int" ? 2 : kind === "float" ? 3 : 1)]]);
    const unit = [0, 0, 1, 2, 4, 4], places = entries.map(([, [type, words]]) => {
      if (words.length * unit[type] <= 4) return -1;
      out.pad(2);
      const at = out.length;
      for (const w of words) out.put(w, unit[type]);
      return at;
    });
    out.pad(2);
    out.set(link, out.length, 4);
    out.put(entries.length, 2);
    entries.forEach(([tag, [type, words]], i) => {
      out.put(tag, 2);
      out.put(type, 2);
      out.put(type === 5 ? 1 : words.length, 4);
      if (places[i] >= 0) out.put(places[i], 4);
      else {
        const start = out.length;
        for (const w of words) out.put(w, unit[type]);
        while (out.length < start + 4) out.byte(0);
      }
    });
    link = out.length;
    out.put(0, 4);
    if (out.length > SCI_BYTES) sciFail("TIFF exceeds byte limit");
  }
  return out.done();
}

// ---- Parquet -------------------------------------------------------------------------
// Thrift compact values: {b}, {n}, {d}, {x} bytes, {l} list, {s} struct fields.
class PqReader {
  constructor(data, at) { this.data = data; this.at = at; this.nodes = 0; }
  byte() { return this.at < this.data.length ? this.data[this.at++] : sciFail("truncated Parquet metadata"); }
  varint() {
    let v = 0n;
    for (let shift = 0n; shift < 70n; shift += 7n) {
      const b = this.byte();
      if (shift === 63n && b > 1) sciFail("Parquet varint overflow");
      v |= BigInt(b & 0x7f) << shift;
      if (!(b & 0x80)) return v;
    }
    return sciFail("Parquet varint overflow");
  }
  zigzag() { const v = this.varint(); return BigInt.asIntN(64, v >> 1n ^ -(v & 1n)); }
  node() { if (++this.nodes > SCI_ELEMENTS) sciFail("Parquet metadata has too many values"); }
  value(kind, depth) {
    if (depth > 32) sciFail("Parquet metadata nesting limit exceeded");
    this.node();
    switch (kind) {
      case 1: return { b: true };
      case 2: return { b: false };
      case 3: return { n: BigInt(this.byte() << 24 >> 24) };
      case 4: case 5: case 6: return { n: this.zigzag() };
      case 7:
        if (this.at + 8 > this.data.length) sciFail("truncated Parquet metadata");
        this.at += 8;
        return { d: true };
      case 8: {
        const n = Number(this.varint()), x = sciSlice(this.data, this.at, n, "truncated Parquet metadata");
        this.at += n;
        return { x };
      }
      case 9: case 10: {
        const head = this.byte();
        let n = head >> 4;
        if (n === 15) n = Number(this.varint());
        if (n > SCI_ELEMENTS || n > this.data.length - this.at) sciFail("Parquet metadata list too long");
        const l = [];
        for (let i = 0; i < n; i++) l.push(this.element(head & 15, depth + 1));
        return { l };
      }
      case 11: {
        const n = Number(this.varint()), l = [];
        if (n > SCI_ELEMENTS || n > this.data.length - this.at) sciFail("Parquet metadata map too long");
        const kinds = n > 0 ? this.byte() : 0;
        for (let i = 0; i < n; i++) l.push({ l: [this.element(kinds >> 4, depth + 1), this.element(kinds & 15, depth + 1)] });
        return { l };
      }
      case 12: return this.structure(depth + 1);
      default: return sciFail("invalid Parquet metadata type");
    }
  }
  element(kind, depth) {
    if (kind !== 1 && kind !== 2) return this.value(kind, depth);
    this.node();
    return { b: this.byte() === 1 };
  }
  structure(depth) {
    const s = [];
    for (let last = 0; ;) {
      const head = this.byte();
      if (head === 0) return { s };
      const id = head >> 4 ? last + (head >> 4) : Number(this.zigzag());
      if (id < -32768 || id > 32767) sciFail("invalid Parquet field id");
      last = id;
      s.push([id, this.value(head & 15, depth)]);
      if (s.length > 4096) sciFail("Parquet metadata struct too large");
    }
  }
}
function pqField(t, id) { return t.s?.find(([i]) => i === id)?.[1]; }
function pqInt(t, id) { return pqField(t, id)?.n; }
function pqNeed(t, id, what) { return pqInt(t, id) ?? sciFail("Parquet metadata is missing " + what); }
function pqText(t, id) { const x = pqField(t, id)?.x; return x && sciLossy(x); }
function pqList(t, id) { return pqField(t, id)?.l ?? []; }
function pqSize(n, message) { return n < 0n ? sciFail(message) : Number(n); }
class PqWriter {
  constructor() { this.out = new SciOut(false); this.last = []; }
  varint(v) { for (v = BigInt.asUintN(64, BigInt(v)); v >= 0x80n; v >>= 7n) this.out.byte(Number(v & 0x7fn) | 0x80); this.out.byte(Number(v)); }
  zigzag(v) { v = BigInt(v); this.varint(v << 1n ^ v >> 63n); }
  head(id, kind) {
    const delta = id - this.last[this.last.length - 1];
    this.last[this.last.length - 1] = id;
    if (delta >= 1 && delta <= 15) this.out.byte(delta << 4 | kind);
    else { this.out.byte(kind); this.zigzag(id); }
  }
  begin() { this.last.push(0); }
  end() { this.out.byte(0); this.last.pop(); }
  i32(id, v) { this.head(id, 5); this.zigzag(v); }
  i64(id, v) { this.head(id, 6); this.zigzag(v); }
  bin(id, v) { this.head(id, 8); this.varint(v.length); this.out.raw(v); }
  structure(id) { this.head(id, 12); this.begin(); }
  list(id, elem, n) { this.head(id, 9); if (n < 15) this.out.byte(n << 4 | elem); else { this.out.byte(0xf0 | elem); this.varint(n); } }
}
function pqHybrid(data, width, count) {
  if (width > 32) sciFail("invalid Parquet bit width");
  const r = new PqReader(data, 0), out = [], bytes = Math.ceil(width / 8);
  while (out.length < count) {
    const head = r.varint(), size = Number(head >> 1n);
    if (head & 1n) {
      if (size * 8 > SCI_ELEMENTS * 8) sciFail("invalid Parquet bit-packed run");
      const s = sciSlice(data, r.at, size * width, "truncated Parquet bit-packed run");
      r.at += size * width;
      for (let i = 0; i < size * 8 && out.length < count; i++) {
        let v = 0;
        for (let b = 0, bit = i * width; b < width; b++, bit++) v |= (s[bit >> 3] >> bit % 8 & 1) << b;
        out.push(v >>> 0);
      }
    } else {
      if (size === 0) sciFail("invalid Parquet RLE run");
      const s = sciSlice(data, r.at, bytes, "truncated Parquet RLE run");
      r.at += bytes;
      let v = 0;
      for (let i = 0; i < bytes; i++) v |= s[i] << 8 * i;
      v >>>= 0;
      if (width < 32 && v >>> width !== 0) sciFail("Parquet RLE value exceeds bit width");
      for (let k = Math.min(size, count - out.length); k > 0; k--) out.push(v);
    }
  }
  return out;
}
function pqEncodeHybrid(values, width) {
  const w = new PqWriter(), bytes = Math.ceil(width / 8);
  let pending = [];
  const flush = () => {
    if (!pending.length) return;
    const groups = Math.ceil(pending.length / 8), packed = new Uint8Array(groups * width);
    w.varint(groups * 2 + 1);
    pending.forEach((v, k) => {
      for (let b = 0, bit = k * width; b < width; b++, bit++) if (v >>> b & 1) packed[bit >> 3] |= 1 << bit % 8;
    });
    w.out.raw(packed);
    pending = [];
  };
  for (let i = 0; i < values.length;) {
    let run = 1;
    while (i + run < values.length && values[i + run] === values[i]) run++;
    if (run >= 8 && pending.length % 8 === 0) {
      flush();
      w.varint(run * 2);
      w.out.put(values[i], bytes);
      i += run;
    } else pending.push(values[i++]);
  }
  flush();
  return w.out.done();
}
function pqSnappy(data, limit) {
  const r = new PqReader(data, 0), length = Number(r.varint());
  if (length > Math.min(limit, SCI_DECODED)) sciFail("decompressed data exceeds limit");
  const out = new Uint8Array(length);
  let n = 0;
  while (r.at < data.length) {
    const tag = r.byte(), kind = tag & 3;
    if (kind === 0) {
      let size = tag >> 2;
      if (size >= 60) {
        const s = sciSlice(data, r.at, size - 59, "truncated snappy literal");
        r.at += s.length;
        size = s.reduceRight((a, b) => a * 256 + b, 0);
      }
      const s = sciSlice(data, r.at, size + 1, "truncated snappy literal");
      r.at += s.length;
      if (n + s.length > length) sciFail("snappy output exceeds declared length");
      out.set(s, n);
      n += s.length;
      continue;
    }
    let size = (tag >> 2) + 1, offset;
    if (kind === 1) { size = (tag >> 2 & 7) + 4; offset = tag >> 5 << 8 | r.byte(); } else {
      const s = sciSlice(data, r.at, kind === 2 ? 2 : 4, "truncated snappy copy");
      r.at += s.length;
      offset = s.reduceRight((a, b) => a * 256 + b, 0);
    }
    if (offset === 0 || offset > n) sciFail("invalid snappy copy offset");
    if (n + size > length) sciFail("snappy output exceeds declared length");
    for (let k = 0; k < size; k++, n++) out[n] = out[n - offset];
  }
  return n === length ? out : sciFail("snappy output length mismatch");
}
function pqDecompress(data, codec, size, decoded) {
  if (size > SCI_DECODED) sciFail("Parquet page exceeds decoded size limit");
  decoded.charge(size, "Parquet pages");
  let out = data;
  switch (codec) {
    case 0n: break;
    case 1n: out = pqSnappy(data, size); break;
    case 2n: out = sciInflate(data, true, size); break;
    case 3n: sciFail("Parquet LZO compression is unsupported");
    case 4n: sciFail("Parquet BROTLI compression is unsupported");
    case 5n: case 7n: sciFail("Parquet LZ4 compression is unsupported");
    case 6n: sciFail("Parquet ZSTD compression is unsupported");
    default: sciFail("unknown Parquet compression codec");
  }
  return out.length === size ? out : sciFail("Parquet page size mismatch");
}
const pqTypes = { 0: ["BOOLEAN", "Bool", false], 1: ["INT32", "Int", 0n], 2: ["INT64", "Int", 0n], 4: ["FLOAT", "F64", 0], 5: ["DOUBLE", "F64", 0], 6: ["BYTE_ARRAY", "String", ""] };
function pqPlain(data, type, count) {
  const view = new DataView(data.buffer, data.byteOffset, data.length), out = [];
  let at = 0;
  const take = n => { if (at + n > data.length) sciFail("truncated Parquet values"); at += n; return at - n; };
  for (let i = 0; i < count; i++) {
    if (type === 0) {
      if (i >> 3 >= data.length) sciFail("truncated Parquet values");
      out.push((data[i >> 3] >> i % 8 & 1) === 1);
    } else if (type === 1) out.push(BigInt(view.getInt32(take(4), true)));
    else if (type === 2) out.push(view.getBigInt64(take(8), true));
    else if (type === 4) out.push(view.getFloat32(take(4), true));
    else if (type === 5) out.push(view.getFloat64(take(8), true));
    else {
      const n = view.getUint32(take(4), true), start = take(n);
      out.push({ size: n, text: sciUtf8(data.subarray(start, at), "Parquet BYTE_ARRAY value is not UTF-8") });
    }
  }
  return out;
}
function pqLogical(e, type) {
  const fields = pqField(e, 10)?.s;
  if (fields?.length) return { 1: "STRING", 4: "ENUM", 5: "DECIMAL", 6: "DATE", 7: "TIME", 8: "TIMESTAMP", 10: "INTEGER", 12: "JSON", 14: "UUID" }[fields[0][0]] ?? "OTHER";
  const old = Number(pqInt(e, 6) ?? -1n);
  if (old >= 11 && old <= 18) return "INTEGER";
  return { 0: "STRING", 5: "DECIMAL", 6: "DATE", 7: "TIME", 8: "TIME", 9: "TIMESTAMP", 10: "TIMESTAMP", 19: "JSON" }[old] ?? (type === 6 ? "BYTES" : "");
}
function pqChunk(file, meta, col, rows, decoded) {
  const codec = pqNeed(meta, 4, "codec"), count = pqSize(pqNeed(meta, 5, "num_values"), "invalid Parquet value count");
  if (count !== rows) sciFail("repeated Parquet columns are unsupported");
  const dataAt = pqNeed(meta, 9, "data_page_offset"), first = pqInt(meta, 11);
  const from = first !== undefined && first > 0n && first < dataAt ? first : dataAt;
  const size = pqNeed(meta, 7, "total_compressed_size"), start = pqSize(from, "invalid Parquet offset");
  if (size < 0n || start + Number(size) > Math.max(0, file.length - 8)) sciFail("Parquet column chunk out of bounds");
  const end = start + Number(size), r = new PqReader(file.subarray(0, end), start);
  let dictionary = null, seen = 0;
  const levelsOf = (page, message) => {
    const at = page.length < 4 ? sciFail(message) : new DataView(page.buffer, page.byteOffset).getUint32(0, true);
    return [sciSlice(page, 4, at, message), page.subarray(4 + at)];
  };
  while (seen < count) {
    if (r.at >= end) sciFail("truncated Parquet column chunk");
    const header = r.structure(0), kind = pqNeed(header, 1, "page type");
    const rawSize = pqSize(pqNeed(header, 2, "uncompressed_page_size"), "invalid Parquet page size");
    const compSize = pqSize(pqNeed(header, 3, "compressed_page_size"), "invalid Parquet page size");
    const body = sciSlice(file.subarray(0, end), r.at, compSize, "Parquet page out of bounds");
    r.at += compSize;
    if (kind === 2n) {
      const h = pqField(header, 7) ?? sciFail("missing Parquet dictionary header");
      const n = pqSize(pqNeed(h, 1, "dictionary size"), "invalid Parquet dictionary");
      if (n > SCI_ELEMENTS) sciFail("Parquet dictionary exceeds element limit");
      if (dictionary) sciFail("more than one Parquet dictionary page in a column chunk");
      if (![0n, 2n].includes(pqInt(h, 2) ?? 0n)) sciFail("unsupported Parquet dictionary encoding");
      dictionary = pqPlain(pqDecompress(body, codec, rawSize, decoded), col.type, n);
    } else if (kind === 0n || kind === 3n) {
      const v2 = kind === 3n, h = pqField(header, v2 ? 8 : 5) ?? sciFail("missing Parquet data page header");
      const n = pqSize(pqNeed(h, 1, "page value count"), "invalid Parquet page");
      if (n > count - seen) sciFail("Parquet page holds more values than the column");
      if (n === 0) sciFail("empty Parquet data page");
      const encoding = Number(pqNeed(h, v2 ? 4 : 2, "page encoding"));
      let levels = new Uint8Array(0), values;
      if (v2) {
        const dl = pqSize(pqNeed(h, 5, "definition level length"), "invalid Parquet page"), rl = pqSize(pqNeed(h, 6, "repetition level length"), "invalid Parquet page");
        if (rl !== 0) sciFail("repeated Parquet columns are unsupported");
        levels = sciSlice(body, 0, dl, "truncated Parquet page");
        values = body.subarray(dl);
        if (pqField(h, 7)?.b ?? true) {
          if (rawSize < dl) sciFail("invalid Parquet page size");
          values = pqDecompress(values, codec, rawSize - dl, decoded);
        } else decoded.charge(values.length, "Parquet pages");
      } else {
        values = pqDecompress(body, codec, rawSize, decoded);
        if (col.optional) [levels, values] = levelsOf(values, "truncated Parquet levels");
      }
      const defined = col.optional ? pqHybrid(levels, 1, n).map(v => v === 1) : new Array(n).fill(true);
      const present = defined.filter(Boolean).length;
      let cells = [];
      if (present === 0) ;
      else if (encoding === 0) cells = pqPlain(values, col.type, present);
      else if (encoding === 2 || encoding === 8) {
        const dict = dictionary ?? sciFail("Parquet dictionary page missing");
        const width = values.length ? values[0] : sciFail("truncated Parquet indices");
        cells = pqHybrid(values.subarray(1), width, present).map(i => {
          const cell = i < dict.length ? dict[i] : sciFail("Parquet dictionary index out of range");
          if (col.type === 6) decoded.charge(cell.size, "Parquet dictionary strings");
          return cell;
        });
      } else if (encoding === 3 && col.type === 0) cells = pqHybrid(levelsOf(values, "truncated Parquet values")[0], 1, present).map(v => v === 1);
      else if (encoding >= 5 && encoding <= 7) sciFail("Parquet DELTA encodings are unsupported");
      else if (encoding === 9) sciFail("Parquet BYTE_STREAM_SPLIT encoding is unsupported");
      else sciFail("unsupported Parquet encoding");
      let k = 0;
      for (const d of defined) {
        col.valid.push(d);
        if (d && k >= cells.length) sciFail("Parquet page is missing values");
        col.cells.push(!d ? pqTypes[col.type][2] : col.type === 6 ? cells[k++].text : cells[k++]);
      }
      seen += n;
    } else if (kind !== 1n) sciFail("unknown Parquet page type");
  }
}
function pqDecode(file) {
  const n = file.length, magic = at => file[at] === 80 && file[at + 1] === 65 && file[at + 2] === 82 && file[at + 3] === 49;
  if (n < 12 || !magic(0) || !magic(n - 4)) sciFail("not a Parquet file");
  const length = new DataView(file.buffer, file.byteOffset).getUint32(n - 8, true);
  if (length === 0 || length > n - 12) sciFail("invalid Parquet footer length");
  const meta = new PqReader(file.subarray(n - 8 - length, n - 8), 0).structure(0);
  const rows = pqSize(pqNeed(meta, 3, "num_rows"), "invalid Parquet row count"), schema = pqList(meta, 2);
  if (schema.length === 0) sciFail("empty Parquet schema");
  const leaves = schema.slice(1);
  if ((pqInt(schema[0], 5) ?? 0n) !== BigInt(leaves.length) || leaves.length > 1024) sciFail("nested Parquet schemas are unsupported");
  if (rows * Math.max(leaves.length, 1) > SCI_ELEMENTS) sciFail("Parquet table exceeds element limit");
  const columns = leaves.map(e => {
    if ((pqInt(e, 5) ?? 0n) !== 0n) sciFail("nested Parquet schemas are unsupported");
    const type = Number(pqNeed(e, 1, "column type"));
    if (type === 3) sciFail("Parquet INT96 columns are unsupported");
    if (type === 7) sciFail("Parquet FIXED_LEN_BYTE_ARRAY columns are unsupported");
    if (!Object.hasOwn(pqTypes, type)) sciFail("invalid Parquet physical type");
    const rep = pqInt(e, 3) ?? 0n;
    if (rep === 2n) sciFail("repeated Parquet columns are unsupported");
    return { name: pqText(e, 4) ?? sciFail("Parquet column without a name"), type, optional: rep === 1n, logical: pqLogical(e, type), valid: [], cells: [] };
  });
  let total = 0;
  const decoded = sciBudget(SCI_DECODED);
  for (const g of pqList(meta, 4)) {
    const groupRows = pqSize(pqNeed(g, 3, "row group size"), "invalid Parquet row group");
    if ((total += groupRows) > rows) sciFail("Parquet row groups exceed num_rows");
    const chunks = pqList(g, 1);
    if (chunks.length !== columns.length) sciFail("Parquet row group column count mismatch");
    chunks.forEach((chunk, i) => {
      if (pqText(chunk, 1) !== undefined) sciFail("external Parquet column chunks are unsupported");
      pqChunk(file, pqField(chunk, 3) ?? sciFail("missing Parquet column metadata"), columns[i], groupRows, decoded);
    });
  }
  if (total !== rows) sciFail("Parquet row groups do not cover num_rows");
  const metadata = pqList(meta, 5).map(kv => sciTuple(pqText(kv, 1) ?? "", pqText(kv, 2) ?? ""));
  return sciTuple(BigInt(rows), columns.map(c => {
    const [physical, kind] = pqTypes[c.type], only = k => k === kind ? c.cells : [];
    return sciTuple(c.name, kind, physical, c.logical, c.optional, c.valid, only("Int"), only("F64"), only("String"), only("Bool"));
  }), metadata, pqText(meta, 6) ?? "");
}
function pqPlainBytes(cells, type) {
  const out = new SciOut(false);
  if (type === 0) {
    const bits = new Uint8Array(Math.ceil(cells.length / 8));
    cells.forEach((b, i) => { if (b) bits[i >> 3] |= 1 << i % 8; });
    return bits;
  }
  if (type !== 6) {
    const bytes = new Uint8Array(8 * cells.length), view = new DataView(bytes.buffer);
    cells.forEach((v, i) => type === 2 ? view.setBigInt64(8 * i, v, true) : view.setFloat64(8 * i, v, true));
    return bytes;
  }
  for (const text of cells) { const raw = sciEncode(text); out.put(raw.length, 4); out.raw(raw); }
  return out.done();
}
function pqPageHeader(kind, raw, comp, values, encoding) {
  const w = new PqWriter();
  w.begin();
  w.i32(1, kind); w.i32(2, raw); w.i32(3, comp);
  w.structure(kind === 2 ? 7 : 5);
  w.i32(1, values); w.i32(2, encoding);
  if (kind !== 2) { w.i32(3, 3); w.i32(4, 3); }
  w.end();
  w.end();
  return w.out.done();
}
function pqEncode(columns, compression, dictionary, metadata) {
  const codec = compression === "none" ? 0 : compression === "gzip" ? 2 : sciFail("Parquet compression must be none or gzip");
  if (columns.length === 0 || columns.length > 1024) sciFail("expected 1..1024 Parquet columns");
  const outs = [];
  let rows = null;
  for (const { fields: f } of columns) {
    const name = f[0];
    if (name === "" || sciEncode(name).length > 256) sciFail("invalid Parquet column name");
    if (outs.some(o => o.name === name)) sciFail("duplicate Parquet column: " + name);
    const valid = sciItems(f[3]), at = { Int: [2, 4], F64: [5, 5], String: [6, 6], Bool: [0, 7] }[f[1]] ?? sciFail("unsupported Parquet column kind " + f[1]);
    const cells = sciItems(f[at[1]]);
    if (valid.length !== cells.length) sciFail("validity length mismatch in column " + name);
    if (!f[2] && valid.some(v => !v)) sciFail("null in required Parquet column " + name);
    rows ??= cells.length;
    if (rows !== cells.length) sciFail("Parquet column length mismatch: " + name);
    outs.push({ name, type: at[0], optional: f[2], valid, cells });
  }
  if (rows * outs.length > SCI_ELEMENTS) sciFail("Parquet table exceeds element limit");
  const file = new SciOut(false), magic = [80, 65, 82, 49], squeeze = page => codec === 2 ? compGzip(page) : page;
  file.raw(magic);
  for (const o of outs) {
    o.start = file.length;
    o.raw = 0;
    const present = o.cells.filter((_, i) => o.valid[i]), page = new SciOut(false);
    if (o.optional) {
      const levels = pqEncodeHybrid(o.valid.map(Number), 1);
      page.put(levels.length, 4);
      page.raw(levels);
    }
    const put = (kind, raw, values, encoding) => {
      const comp = squeeze(raw), head = pqPageHeader(kind, raw.length, comp.length, values, encoding), at = file.length;
      o.raw += head.length + raw.length;
      file.raw(head);
      file.raw(comp);
      return at;
    };
    o.encoding = 0;
    if (dictionary && o.type !== 0) {
      const unique = [], index = new Map(), word = new DataView(new ArrayBuffer(8));
      const ids = present.map(c => {
        let key = c;
        if (o.type === 5) { word.setFloat64(0, c); key = word.getBigInt64(0); }
        let id = index.get(key);
        if (id === undefined) { index.set(key, id = unique.length); unique.push(c); }
        return id;
      });
      o.dict = put(2, pqPlainBytes(unique, o.type), unique.length, 0);
      const width = Math.max(1, 32 - Math.clz32(Math.max(0, unique.length - 1)));
      page.byte(width);
      page.raw(pqEncodeHybrid(ids, width));
      o.encoding = 8;
    } else page.raw(pqPlainBytes(present, o.type));
    o.data = put(0, page.done(), rows, o.encoding);
    if (file.length > SCI_BYTES) sciFail("Parquet file exceeds byte limit");
    o.total = file.length - o.start;
  }
  const w = new PqWriter();
  w.begin();
  w.i32(1, 1);
  w.list(2, 12, outs.length + 1);
  w.begin();
  w.bin(4, sciEncode("schema"));
  w.i32(5, outs.length);
  w.end();
  for (const o of outs) {
    w.begin();
    w.i32(1, o.type); w.i32(3, o.optional ? 1 : 0); w.bin(4, sciEncode(o.name));
    if (o.type === 6) { w.i32(6, 0); w.structure(10); w.structure(1); w.end(); w.end(); }
    w.end();
  }
  w.i64(3, rows);
  w.list(4, 12, 1);
  w.begin();
  w.list(1, 12, outs.length);
  for (const o of outs) {
    w.begin();
    w.i64(2, o.start);
    w.structure(3);
    w.i32(1, o.type);
    const encodings = o.encoding === 8 ? [0, 3, 8] : [0, 3], name = sciEncode(o.name);
    w.list(2, 5, encodings.length);
    for (const e of encodings) w.zigzag(e);
    w.list(3, 8, 1);
    w.varint(name.length);
    w.out.raw(name);
    w.i32(4, codec);
    w.i64(5, rows); w.i64(6, o.raw); w.i64(7, o.total); w.i64(9, o.data);
    if (o.dict !== undefined) w.i64(11, o.dict);
    w.end();
    w.end();
  }
  w.i64(2, outs.reduce((sum, o) => sum + o.total, 0));
  w.i64(3, rows);
  w.end();
  if (metadata.length) {
    w.list(5, 12, metadata.length);
    for (const { fields: [k, v] } of metadata) { w.begin(); w.bin(1, sciEncode(k)); w.bin(2, sciEncode(v)); w.end(); }
  }
  w.bin(6, sciEncode("shiki std.parquet"));
  w.end();
  file.raw(w.out.done());
  file.put(w.out.length, 4);
  file.raw(magic);
  return file.length > SCI_BYTES ? sciFail("Parquet file exceeds byte limit") : file.done();
}

function scienceRun(op, a) {
  switch (op) {
    case "SciFormat.tiff_decode": return tifDecode(sciBytes(a[0]), a[1], false);
    case "SciFormat.tiff_decode_raw": return tifDecode(sciBytes(a[0]), a[1], true);
    case "SciFormat.tiff_encode": case "SciFormat.tiff_encode_strips": return tifEncode(a[0], a[1], a[2], false);
    case "SciFormat.tiff_encode_raw": return tifEncode(a[0], a[1], a[2], true);
    case "SciFormat.parquet_decode": return pqDecode(sciBytes(a[0]));
    case "SciFormat.parquet_encode": return pqEncode(a[0], a[1], a[2], a[3]);
    case "SciFormat.netcdf_decode": return cdfDecode(sciBytes(a[0]));
    case "SciFormat.netcdf_encode": return cdfEncode(a[0], a[1], a[2], a[3]);
    case "SciFormat.unpack": { const t = sciDtype(a[1]); return sciUnpackFloats(t, sciBytes(a[0])); }
    case "SciFormat.unpack_int": { const t = sciDtype(a[1]); return sciUnpackInts(t, sciBytes(a[0])); }
    case "SciFormat.pack": { const t = sciDtype(a[1]); return sciPackFloats(t, sciItems(a[0])); }
    case "SciFormat.pack_int": { const t = sciDtype(a[1]); return sciPackInts(t, sciItems(a[0])); }
  }
  throw new Error("unknown science primitive " + op);
}
function scienceOp(op, args) {
  try { return variant("Ok", [scienceRun(op, args)]); } catch (e) {
    if (e instanceof SciError) return variant("Err", [e.message]);
    throw e;
  }
}

export { SCI_BYTES, SCI_DECODED, SCI_ELEMENTS, SciCursor, SciError, sciBytes, sciFail, sciTuple, sciUnpackFloats, sciUnpackInts, sciUtf8, scienceOp };
import { CompressError, compGunzipMember, compGzip, compReadBytes, compUnzlib, compZlib } from "../javascript/compress.mjs";
import { record, variant } from "./values.mjs";
