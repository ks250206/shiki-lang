// `Json.parse_value`, the reader behind std.serde.parse_json (ADR 0221),
// with the messages and limits of standard/serde.rs. Error positions are
// UTF-8 byte offsets of the document.
const JSON_VALUE_BYTES = 16 << 20;
const JSON_VALUE_COUNT = 1 << 20;
const JSON_VALUE_DEPTH = 64;
class JsonValueError extends Error {}
function serdeParseJson(text, span, prefix = "std::serde::") {
  try {
    if (text.length > JSON_VALUE_BYTES / 3 && textSize(text) > JSON_VALUE_BYTES) {
      throw new JsonValueError("JSON input exceeds 16 MiB");
    }
    const reader = new JsonValueReader(text, span, prefix);
    const [value, next] = reader.value(0, 0);
    if (reader.space(next) !== text.length) throw new JsonValueError("trailing characters after JSON value");
    return variant("Ok", [value], span);
  } catch (e) {
    if (e instanceof JsonValueError) return variant("Err", [e.message], span);
    throw e;
  }
}
class JsonValueReader {
  constructor(text, span, prefix) {
    this.prefix = prefix;
    this.text = text;
    this.span = span;
    this.remaining = JSON_VALUE_COUNT;
  }
  fail(message) { throw new JsonValueError(message); }
  make(name, fields) { return variant(this.prefix + name, fields, this.span); }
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
  literal(i, word, value) {
    if (this.text.startsWith(word, i)) return [value, i + word.length];
    this.fail("invalid literal");
  }
  value(start, depth) {
    if (depth > JSON_VALUE_DEPTH) this.fail("JSON nesting limit exceeded");
    const i = this.space(start);
    if (i >= this.text.length) this.fail("unexpected end of JSON input");
    if (this.remaining === 0) this.fail("too many values");
    this.remaining--;
    const c = this.text[i];
    if (c === "n") return this.literal(i, "null", this.make("Null", []));
    if (c === "t") return this.literal(i, "true", this.make("Bool", [true]));
    if (c === "f") return this.literal(i, "false", this.make("Bool", [false]));
    if (c === "\"") {
      const [s, next] = this.string(i);
      return [this.make("Text", [s]), next];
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
    return [this.make("List", [array(items, this.span)]), cur + 1];
  }
  object(i, depth) {
    let cur = this.space(i + 1);
    const keys = [], values = [];
    if (this.text[cur] !== "}") {
      for (;;) {
        const [key, afterKey] = this.string(this.space(cur));
        cur = this.space(afterKey);
        if (this.text[cur] !== ":") this.fail("expected ':' after object key");
        const [value, next] = this.value(cur + 1, depth + 1);
        keys.push(key);
        values.push(value);
        cur = this.space(next);
        if (cur >= this.text.length) this.fail("unterminated JSON object");
        if (this.text[cur] === "}") break;
        if (this.text[cur] !== ",") this.fail("expected ',' or '}' in JSON object");
        cur++;
      }
      // The first key, in document order, that repeats an earlier one.
      const seen = new Set();
      for (const key of keys) {
        if (seen.has(key)) this.fail("duplicate JSON object key: " + key);
        seen.add(key);
      }
    }
    const entries = keys.map((key, k) => variant("@tuple", [key, values[k]], this.span));
    return [this.make("Object", [array(entries, this.span)]), cur + 1];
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
    let float = false;
    if (t[end] === ".") {
      float = true;
      end++;
      if (!this.digit(end)) this.fail("invalid fractional JSON number");
      end = this.digits(end);
    }
    if (t[end] === "e" || t[end] === "E") {
      float = true;
      end++;
      if (t[end] === "+" || t[end] === "-") end++;
      if (!this.digit(end)) this.fail("invalid exponent in JSON number");
      end = this.digits(end);
    }
    const token = t.slice(i, end);
    // An integer beyond Int reads as a Float, as before.
    if (!float) {
      const n = BigInt(token);
      if (n >= -(1n << 63n) && n < (1n << 63n)) return [this.make("Int", [n]), end];
    }
    const f = Number(token);
    if (!Number.isFinite(f)) this.fail("invalid JSON number");
    return [this.make("Float", [f]), end];
  }
  // The closing quote is found first, so an unterminated string is
  // reported before an invalid escape in it.
  string(start) {
    const t = this.text;
    if (t[start] !== "\"") this.fail("expected opening quote");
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
  // The messages of the typed codec, at the byte after the character that
  // ends the escape; past the body, the closing quote ends it.
  unescape(from, to) {
    const t = this.text;
    const fail = (at, message) => {
      throw new JsonValueError("JSON byte " + textSize(t.slice(0, at)) + ": " + message);
    };
    let i = from, out = "";
    // The next character and the index after it.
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
        const simple = { 34: "\"", 92: "\\", 47: "/", 98: "\b", 102: "\f", 110: "\n", 114: "\r", 116: "\t" }[e];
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
