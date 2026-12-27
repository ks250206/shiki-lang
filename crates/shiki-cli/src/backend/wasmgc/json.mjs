// Portable RFC 8259 JSON parser & string quoter for WasmGC (ADR 0290).
// Zero Node-only APIs: uses only standard ES2020+ primitives.
// Matches `standard/serde.rs` limits (16 MiB, 1,048,576 values, depth 64)
// and exact UTF-8 byte-offset error diagnostics.

const JSON_MAX_BYTES = 16 << 20;
const JSON_MAX_VALUES = 1 << 20;
const JSON_MAX_DEPTH = 64;

function jsonUtf8Length(s, start = 0, end = s.length) {
  let bytes = 0;
  for (let i = start; i < end; i++) {
    const c = s.charCodeAt(i);
    if (c < 0x80) bytes += 1;
    else if (c < 0x800) bytes += 2;
    else if (c >= 0xd800 && c <= 0xdbff && i + 1 < end) {
      const next = s.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        i += 1;
      } else {
        bytes += 3;
      }
    } else bytes += 3;
  }
  return bytes;
}

export class JsonValueError extends Error {}

export class JsonTapeReader {
  constructor(text) {
    this.text = text;
    this.remaining = JSON_MAX_VALUES;
  }
  fail(message) { throw new JsonValueError(message); }
  space(i) {
    const t = this.text;
    while (i < t.length) {
      const c = t.charCodeAt(i);
      if (c !== 32 && c !== 9 && c !== 10 && c !== 13) break;
      i++;
    }
    return i;
  }
  digit(i) { const c = this.text.charCodeAt(i); return c >= 48 && c <= 57; }
  digits(i) { while (this.digit(i)) i++; return i; }
  literal(i, word, node) {
    if (this.text.startsWith(word, i)) return [node, i + word.length];
    this.fail("invalid literal");
  }
  value(start, depth) {
    if (depth > JSON_MAX_DEPTH) this.fail("JSON nesting limit exceeded");
    const i = this.space(start);
    if (i >= this.text.length) this.fail("unexpected end of JSON input");
    if (this.remaining === 0) this.fail("too many values");
    this.remaining--;
    const c = this.text[i];
    if (c === "n") return this.literal(i, "null", { k: 0 });
    if (c === "t") return this.literal(i, "true", { k: 1, v: 1n });
    if (c === "f") return this.literal(i, "false", { k: 1, v: 0n });
    if (c === '"') {
      const [s, next] = this.string(i);
      return [{ k: 4, v: s }, next];
    }
    if (c === "[") return this.list(i, depth);
    if (c === "{") return this.object(i, depth);
    if (c === "-" || this.digit(i)) return this.number(i);
    this.fail("unexpected character in JSON input");
  }
  list(i, depth) {
    let cur = this.space(i + 1);
    const items = [];
    if (this.text[cur] !== "]") {
      for (;;) {
        const [item, next] = this.value(cur, depth + 1);
        items.push(item);
        cur = this.space(next);
        if (cur >= this.text.length) this.fail("unterminated JSON array");
        if (this.text[cur] === "]") break;
        if (this.text[cur] !== ",") this.fail("expected ',' or ']' in JSON array");
        cur++;
      }
    }
    return [{ k: 5, v: items }, cur + 1];
  }
  object(i, depth) {
    let cur = this.space(i + 1);
    const entries = [];
    if (this.text[cur] !== "}") {
      for (;;) {
        const [key, afterKey] = this.string(this.space(cur));
        cur = this.space(afterKey);
        if (this.text[cur] !== ":") this.fail("expected ':' after object key");
        const [val, next] = this.value(cur + 1, depth + 1);
        entries.push([key, val]);
        cur = this.space(next);
        if (cur >= this.text.length) this.fail("unterminated JSON object");
        if (this.text[cur] === "}") break;
        if (this.text[cur] !== ",") this.fail("expected ',' or '}' in JSON object");
        cur++;
      }
      this.checkKeys(entries, depth);
    }
    return [{ k: 6, v: entries }, cur + 1];
  }
  checkKeys(entries) {
    const seen = new Set();
    for (const [key] of entries) {
      if (seen.has(key)) this.fail("duplicate JSON object key: " + key);
      seen.add(key);
    }
  }
  number(i) {
    const t = this.text;
    let end = i;
    if (t[end] === "-") {
      end++;
      if (!this.digit(end)) this.fail("invalid JSON number");
    }
    if (t[end] === "0") {
      end++;
      if (this.digit(end)) this.fail("leading zero in JSON number");
    } else {
      end = this.digits(end);
    }
    let isFloat = false;
    if (t[end] === ".") {
      isFloat = true;
      end++;
      if (!this.digit(end)) this.fail("invalid fractional JSON number");
      end = this.digits(end);
    }
    if (t[end] === "e" || t[end] === "E") {
      isFloat = true;
      end++;
      if (t[end] === "+" || t[end] === "-") end++;
      if (!this.digit(end)) this.fail("invalid exponent in JSON number");
      end = this.digits(end);
    }
    const token = t.slice(i, end);
    if (!isFloat) {
      const n = BigInt(token);
      if (n >= -(1n << 63n) && n < (1n << 63n)) return [{ k: 2, v: n }, end];
    }
    const f = Number(token);
    if (!Number.isFinite(f)) this.fail("invalid JSON number");
    return [{ k: 3, v: f }, end];
  }
  string(start) {
    const t = this.text;
    if (t[start] !== '"') this.fail("expected opening quote");
    let i = start + 1, plain = true;
    while (i < t.length) {
      const c = t.charCodeAt(i);
      if (c === 34) return [plain ? t.slice(start + 1, i) : this.unescape(start + 1, i), i + 1];
      if (c === 92) {
        plain = false;
        i += 2;
        continue;
      }
      if (c < 32) plain = false;
      i++;
    }
    this.fail("unterminated JSON string");
  }
  unescape(from, to) {
    const t = this.text;
    const fail = (at, message) => {
      throw new JsonValueError("JSON byte " + jsonUtf8Length(t, 0, at) + ": " + message);
    };
    let i = from, out = "";
    const next = () => {
      if (i >= to) return [undefined, to + 1];
      const cp = t.codePointAt(i);
      i += cp > 0xffff ? 2 : 1;
      return [cp, i];
    };
    const hex = () => {
      let n = 0;
      for (let k = 0; k < 4; k++) {
        const [cp, at] = next();
        const d = cp === undefined ? -1 : "0123456789abcdef".indexOf(String.fromCodePoint(cp).toLowerCase());
        if (d < 0 || cp > 0x7f) fail(at, "invalid unicode escape");
        n = n * 16 + d;
      }
      return n;
    };
    while (i < to) {
      const [cp, at] = next();
      if (cp === 92) {
        const [e, end] = next();
        const simple = { 34: '"', 92: "\\", 47: "/", 98: "\b", 102: "\f", 110: "\n", 114: "\r", 116: "\t" }[e];
        if (simple !== undefined) {
          out += simple;
          continue;
        }
        if (e !== 117) fail(end, "invalid string escape");
        let n = hex();
        if (n >= 0xd800 && n <= 0xdbff) {
          for (const expected of [92, 117]) {
            if (i >= to) fail(to, "missing low surrogate");
            if (t.charCodeAt(i) !== expected) fail(i, "missing low surrogate");
            i++;
          }
          const low = hex();
          if (low < 0xdc00 || low > 0xdfff) fail(i, "invalid low surrogate");
          n = 0x10000 + (n - 0xd800) * 1024 + (low - 0xdc00);
        } else if (n >= 0xdc00 && n <= 0xdfff) {
          fail(i, "invalid unicode scalar");
        }
        out += String.fromCodePoint(n);
      } else if (cp < 32) {
        fail(at, "unescaped control character");
      } else {
        out += String.fromCodePoint(cp);
      }
    }
    return out;
  }
}

function jsonQuoteString(text) {
  if (text.length > JSON_MAX_BYTES / 3 && jsonUtf8Length(text) > JSON_MAX_BYTES) return "";
  const quoted = '"' + text.replace(/["\\\0-\x1f]/gu, c =>
    c === '"' ? '\\"' : c === "\\" ? "\\\\" : c === "\n" ? "\\n" : c === "\r" ? "\\r" : c === "\t" ? "\\t"
      : "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0")) + '"';
  if (quoted.length > JSON_MAX_BYTES / 3 && jsonUtf8Length(quoted) > JSON_MAX_BYTES) return "";
  return quoted;
}

export function createJsonHost(bridge) {
  let tags = [], ints = [], floats = [], strs = [];
  let ti = 0, ii = 0, fi = 0, si = 0;
  let errorText = "";

  function flatten(node) {
    tags.push(node.k);
    if (node.k === 1 || node.k === 2) ints.push(node.v);
    else if (node.k === 3) floats.push(node.v);
    else if (node.k === 4) strs.push(node.v);
    else if (node.k === 5) {
      ints.push(BigInt(node.v.length));
      for (const item of node.v) flatten(item);
    } else if (node.k === 6) {
      ints.push(BigInt(node.v.length));
      for (const [k, v] of node.v) {
        strs.push(k);
        flatten(v);
      }
    }
  }

  return {
    parse(text) {
      const input = bridge.useJsStrings ? text : bridge.capture();
      tags = []; ints = []; floats = []; strs = [];
      ti = 0; ii = 0; fi = 0; si = 0; errorText = "";
      try {
        if (input.length > JSON_MAX_BYTES / 3 && jsonUtf8Length(input) > JSON_MAX_BYTES) {
          throw new JsonValueError("JSON input exceeds 16 MiB");
        }
        const reader = new JsonTapeReader(input);
        const [root, next] = reader.value(0, 0);
        if (reader.space(next) !== input.length) {
          throw new JsonValueError("trailing characters after JSON value");
        }
        flatten(root);
        return 0;
      } catch (e) {
        if (e instanceof JsonValueError) {
          errorText = e.message;
          return 1;
        }
        throw e;
      }
    },
    quote(text) {
      const input = bridge.useJsStrings ? text : bridge.capture();
      const out = jsonQuoteString(input);
      if (bridge.useJsStrings) return out;
      bridge.stage(out);
      return out.length > 0 ? 1 : 0;
    },
    next_tag() { return tags[ti++]; },
    next_int() { return ints[ii++]; },
    next_f64() { return floats[fi++]; },
    next_str() {
      const s = strs[si++];
      if (bridge.useJsStrings) return s;
      bridge.stage(s);
    },
    error() {
      if (bridge.useJsStrings) return errorText;
      bridge.stage(errorText);
    },
  };
}
