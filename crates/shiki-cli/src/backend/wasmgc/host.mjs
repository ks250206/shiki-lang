// Portable browser & edge WasmGC host runtime (ADR 0283, ADR 0288, ADR 0290).
// Zero Node-only APIs: uses only Web Standard `TextEncoder`, `TextDecoder`,
// `DataView`, `Uint8Array`, `WebAssembly`, and optional `globalThis.crypto`.
// Works identically in browsers, Cloudflare Workers, Deno, Bun, and Node.js 24+.

import {
  fmPow, fmAtan2, fmHypot, fmSin, fmCos, fmTan, fmAsin, fmAcos, fmAtan,
  fmExp, fmLog, fmLog10, fmLog2, fmSinh, fmCosh, fmTanh, fmCbrt,
} from "../javascript/fmath.mjs";
import { createJsonHost } from "./json.mjs";
import { createRegexHost } from "./regex.mjs";
import { createCryptoHost } from "./crypto.mjs";

const UTF8_ENC = new TextEncoder();
// `ignoreBOM: true` ensures leading U+FEFF is preserved verbatim across UTF-8 bridge.
const UTF8_DEC = new TextDecoder("utf-8", { fatal: false, ignoreBOM: true });

export class WasmGcHostError extends Error {
  constructor(code, message, cause) {
    super(message, cause !== undefined ? { cause } : undefined);
    this.name = "WasmGcHostError";
    this.code = code;
  }
}

let cachedJsStringSupport = null;

/** Probe whether this WebAssembly engine supports `{ builtins: ["js-string"] }`. */
export function supportsJsStringBuiltins() {
  if (cachedJsStringSupport !== null) return cachedJsStringSupport;
  try {
    // Minimal valid module importing `wasm:js-string.length : (externref) -> i32`.
    const probe = new Uint8Array([
      0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
      0x01, 0x06, 0x01, 0x60, 0x01, 0x6f, 0x01, 0x7f,
      0x02, 0x19, 0x01,
      0x0e, 0x77, 0x61, 0x73, 0x6d, 0x3a, 0x6a, 0x73, 0x2d, 0x73, 0x74, 0x72, 0x69, 0x6e, 0x67,
      0x06, 0x6c, 0x65, 0x6e, 0x67, 0x74, 0x68,
      0x00, 0x00,
    ]);
    const mod = new WebAssembly.Module(probe, { builtins: ["js-string"] });
    cachedJsStringSupport = !WebAssembly.Module.imports(mod).some(i => i.module === "wasm:js-string");
  } catch {
    cachedJsStringSupport = false;
  }
  return cachedJsStringSupport;
}

/** Inspect a compiled `WebAssembly.Module` to report its required capabilities. */
export function requiredCapabilities(module) {
  const imports = WebAssembly.Module.imports(module);
  const exports = WebAssembly.Module.exports(module);
  const modules = new Set(imports.map(i => i.module));
  const hostNames = new Set(imports.filter(i => i.module === "shiki:host").map(i => i.name));
  const exportNames = new Set(exports.map(e => e.name));
  // When compiled with `{ builtins: ["js-string"] }`, the engine consumes the
  // `wasm:js-string` import at compile time; `__shiki_u16_get` / `__shiki_u16_set`
  // exports still identify a module emitted for `wasm:js-string` interop.
  const jsStringBuiltins = modules.has("wasm:js-string")
    || exportNames.has("__shiki_u16_get")
    || exportNames.has("__shiki_u16_set");
  return {
    imports,
    capabilities: {
      json: modules.has("shiki:json"),
      regex: modules.has("shiki:regex"),
      crypto: modules.has("shiki:crypto"),
      math: hostNames.has("math"),
      jsStringBuiltins,
    },
  };
}

/** Build the portable JS fallback polyfill for `wasm:js-string` when native
 * `{ builtins: ["js-string"] }` is unavailable or disabled. Uses the module's
 * exported `__shiki_u16_get` / `__shiki_u16_set` array accessors after link. */
function createJsStringPolyfill(getExports) {
  const CHUNK = 8192;
  return {
    fromCharCodeArray(arr, start, end) {
      const get = getExports().__shiki_u16_get;
      let out = "";
      for (let i = start; i < end; i += CHUNK) {
        const stop = Math.min(i + CHUNK, end);
        const codes = new Array(stop - i);
        for (let k = i; k < stop; k++) codes[k - i] = get(arr, k);
        out += String.fromCharCode(...codes);
      }
      return out;
    },
    intoCharCodeArray(str, arr, start) {
      const set = getExports().__shiki_u16_set;
      const n = str.length;
      for (let i = 0; i < n; i++) set(arr, start + i, str.charCodeAt(i));
      return n;
    },
    length(str) { return str.length; },
  };
}

/** Create the portable capability-gated host imports for a WasmGC module. */
export function createHost(options = {}) {
  const writeOut = options.stdout ?? (() => {});
  const writeErr = options.stderr ?? (() => {});
  const permissions = {
    json: true,
    regex: true,
    crypto: true,
    ...(options.permissions ?? {}),
  };

  let boundModule = null;
  let boundExports = null;
  const stack = [];
  let pending = false;
  let trapReport = null;
  let computed = null;
  let bytes = [];
  let output = "";
  const marks = [];
  let taken = new Uint8Array(0);
  let useJsStrings = options.useJsStrings ?? true;

  function flush() {
    if (bytes.length === 0) return "";
    const chunk = UTF8_DEC.decode(Uint8Array.from(bytes));
    bytes = [];
    return chunk;
  }
  function quote(s, q = '"') {
    const escapes = { "\n": "\\n", "\r": "\\r", "\t": "\\t", "\0": "\\0", "\\": "\\\\", [q]: "\\" + q };
    return q + s.replace(/["'\\\p{Cc}]/gu, c =>
      escapes[c] ?? (c === '"' || c === "'" ? c : "\\u{" + c.codePointAt(0).toString(16) + "}")) + q;
  }
  function captured() {
    output += flush();
    const start = marks.pop();
    const text = output.slice(start);
    output = output.slice(0, start);
    return text;
  }

  // Rust's `{}`, `{:e}` and `{:.n}` of an f64 (ADR 0288).
  const view = new DataView(new ArrayBuffer(8));
  // The shortest digits that read back as x != 0 (finite). When two of that
  // length are equally close, ECMAScript picks the even last digit and Rust
  // the larger one, as `shortest` of the JavaScript runtime.
  function digits(x) {
    x = Math.abs(x);
    const [m, e] = x.toExponential().split("e");
    const d = m.replace(".", "");
    const last = Number(d.at(-1));
    if (last === 9) return [d, Number(e)];
    const up = d.slice(0, -1) + (last + 1);
    if (Number(up[0] + "." + up.slice(1) + "e" + e) !== x) return [d, Number(e)];
    // x = mant * 2^exp exactly; the tie is x = (2 * d + 1) * 10^k / 2.
    const [, mant, exp] = exact(x);
    const k = Number(e) - (d.length - 1);
    let left = 2n * mant, right = 2n * BigInt(d) + 1n;
    if (exp >= 0) left <<= BigInt(exp); else right <<= BigInt(-exp);
    if (k >= 0) right *= 10n ** BigInt(k); else left *= 10n ** BigInt(-k);
    return [left === right ? up : d, Number(e)];
  }
  function special(x) {
    if (Number.isNaN(x)) return "NaN";
    if (x === Infinity) return "inf";
    if (x === -Infinity) return "-inf";
  }
  function display(x) {
    const s = special(x);
    if (s) return s;
    const sign = x < 0 || Object.is(x, -0) ? "-" : "";
    if (x === 0) return sign + "0";
    const [d, e] = digits(x);
    if (e < 0) return sign + "0." + "0".repeat(-e - 1) + d;
    if (d.length <= e + 1) return sign + d + "0".repeat(e + 1 - d.length);
    return sign + d.slice(0, e + 1) + "." + d.slice(e + 1);
  }
  function exponent(x) {
    const s = special(x);
    if (s) return s;
    const sign = x < 0 || Object.is(x, -0) ? "-" : "";
    if (x === 0) return sign + "0e0";
    const [d, e] = digits(x);
    return sign + d[0] + (d.length > 1 ? "." + d.slice(1) : "") + "e" + e;
  }
  function exact(x) {
    view.setFloat64(0, x);
    const bits = view.getBigUint64(0);
    const exp = Number((bits >> 52n) & 0x7ffn);
    const frac = bits & ((1n << 52n) - 1n);
    return [bits >> 63n ? "-" : "", exp ? frac | (1n << 52n) : frac, exp ? exp - 1075 : -1074];
  }
  function divide(num, den) {
    const q = num / den, r = num % den;
    return 2n * r > den || (2n * r === den && q % 2n === 1n) ? q + 1n : q;
  }
  function exponentFixed(x, n) {
    const s = special(x);
    if (s) return s;
    const [sign, m, e] = exact(x);
    let big = 0n, k = 0;
    if (m !== 0n) {
      k = Number(Math.abs(x).toExponential().split("e")[1]);
      for (;;) {
        const shift = n - k;
        let num = m, den = 1n;
        if (e >= 0) num <<= BigInt(e); else den <<= BigInt(-e);
        if (shift >= 0) num *= 10n ** BigInt(shift); else den *= 10n ** BigInt(-shift);
        big = divide(num, den);
        if (big >= 10n ** BigInt(n + 1)) k += 1;
        else if (big < 10n ** BigInt(n)) k -= 1;
        else break;
      }
    }
    const t = big.toString().padStart(n + 1, "0");
    return sign + t[0] + (n > 0 ? "." + t.slice(1) : "") + "e" + k;
  }
  function magnitude(x) {
    const a = Math.abs(x);
    return x !== 0 && Number.isFinite(x) && !(a >= 1e-6 && a < 1e9) ? exponent(x) : display(x);
  }
  function fixed(x, n) {
    const s = special(x);
    if (s) return s;
    const [sign, m, e] = exact(x);
    let q = m * 10n ** BigInt(n);
    if (e >= 0) q <<= BigInt(e);
    else {
      const d = 1n << BigInt(-e);
      const r = q % d;
      q /= d;
      if (2n * r > d || (2n * r === d && q % 2n === 1n)) q += 1n;
    }
    let t = q.toString().padStart(n + 1, "0");
    if (n > 0) t = t.slice(0, -n) + "." + t.slice(-n);
    return sign + t;
  }
  function parseF64(text) {
    if (!/^[+-]?(inf|infinity|nan|(\d+\.?\d*|\.\d+)(e[+-]?\d+)?)$/i.test(text)) return null;
    const t = text.replace(/^([+-]?)inf(inity)?$/i, "$1Infinity").replace(/^[+-]?nan$/i, "NaN");
    return Number(t);
  }
  const properties = {
    64: /\p{White_Space}/u, 65: /\p{Alphabetic}/u, 66: /\p{N}/u,
    67: /[\p{Alphabetic}\p{N}]/u, 68: /\p{Uppercase}/u, 69: /\p{Lowercase}/u,
  };
  const mathOps = [
    (a, b) => a % b, (a, b) => fmPow(a, b), (a, b) => fmAtan2(a, b), (a, b) => fmHypot(a, b),
    fmSin, fmCos, fmTan, fmAsin, fmAcos, fmAtan, fmExp, fmLog, fmLog10, fmLog2,
    fmSinh, fmCosh, fmTanh, fmCbrt,
  ];

  // Shared bridge object used by json/regex/crypto host boundaries.
  const bridge = {
    get useJsStrings() { return useJsStrings; },
    capture: captured,
    stage(text) {
      marks.push(output.length);
      output += text;
    },
  };

  const shikiHost = {
    frame(id) {
      if (id >= 0) stack.push(id);
      else if (id === -1) stack.pop();
      else if (id <= -3) stack.length = -3 - id;
      return stack.length;
    },
    print(op, type, value) {
      if (type === 3) { bytes.push(Number(value)); return; }
      const chunk = flush();
      output += type === 4 && op ? quote(chunk) : chunk;
      if (type < 3) output += type === 0 ? String(value) : type === 1 ? String(!!value) : "()";
      if (type === 5) {
        const text = output + (op ? "\n" : "");
        output = "";
        if (op === 2) writeErr(text); else writeOut(text);
      }
      if (type === 7) {
        view.setBigInt64(0, value);
        const x = view.getFloat64(0);
        output += op === 0 ? display(x) : op === 1 ? exponent(x) : op === 32 ? magnitude(x)
          : op >= 64 ? exponentFixed(x, op - 64) : fixed(x, op - 2);
      }
      if (type === 8) {
        const c = String.fromCodePoint(Number(value));
        output += op ? quote(c, "'") : c;
      }
      if (type === 9) marks.push(output.length);
      if (type === 11) computed = captured();
      if (type === 10) {
        const start = marks[marks.length - 1];
        const text = output.slice(start);
        output = output.slice(0, start) + (op ? text.toLowerCase() : text.toUpperCase());
      }
    },
    print_str(op, str) {
      output += flush();
      output += op ? quote(str) : str;
    },
    math(op, a, b) {
      if (op < 32) return mathOps[op](a, b);
      if (op === 32 || op === 33) {
        const x = parseF64(captured());
        return op === 32 ? (x ?? NaN) : Number(x !== null);
      }
      return Number(properties[op].test(String.fromCodePoint(a)));
    },
    take(i) {
      if (i >= 0) return taken[i];
      taken = UTF8_ENC.encode(captured());
      return taken.length;
    },
    take_str() {
      return captured();
    },
    trap(id, a, b, length) {
      if (pending) return;
      pending = true;
      const [data] = WebAssembly.Module.customSections(boundModule, "shiki.sites");
      const sites = JSON.parse(UTF8_DEC.decode(new Uint8Array(data)));
      const callers = stack.slice().reverse().map(i => sites[i]);
      const site = id === -1
        ? [...callers.shift().slice(0, 4), "SHK-R005", "call depth limit exceeded"]
        : sites[id];
      if (computed !== null && id >= 0) {
        site[4] = computed.slice(0, 8);
        site[5] = computed.slice(9);
      } else if (site[4] === "SHK-R007") {
        const what = site[5] === "view" ? "view " + a + "..<" + b : "index " + a;
        site[5] = what + " out of bounds for length " + length;
      }
      trapReport = [site, ...callers];
    },
  };

  const imports = { "shiki:host": shikiHost };
  if (permissions.json) imports["shiki:json"] = createJsonHost(bridge);
  if (permissions.regex) imports["shiki:regex"] = createRegexHost(bridge);
  if (permissions.crypto) imports["shiki:crypto"] = createCryptoHost(bridge);

  return {
    imports,
    permissions,
    setUseJsStrings(v) { useJsStrings = v; },
    bind(module, instance) {
      boundModule = module;
      boundExports = instance.exports;
    },
    polyfillImports() {
      return createJsStringPolyfill(() => boundExports);
    },
    get pending() { return pending; },
    get trapReport() { return trapReport; },
  };
}

/** Instantiate a Shiki WasmGC `.wasm` binary with capability enforcement and
 * automatic `wasm:js-string` built-in detection / fallback. */
export async function instantiate(source, options = {}) {
  const mode = options.jsStringBuiltins ?? "auto";
  const allowPolyfill = options.allowJsStringPolyfill ?? true;

  let module;
  if (source instanceof WebAssembly.Module) {
    module = source;
  } else if (mode === "off") {
    try {
      module = await WebAssembly.compile(source);
    } catch (e) {
      throw new WasmGcHostError("SHK-B002", "failed to compile WasmGC module: " + e.message, e);
    }
  } else if (mode === "on") {
    try {
      module = await WebAssembly.compile(source, { builtins: ["js-string"] });
    } catch (e) {
      throw new WasmGcHostError("SHK-B002", "host runtime does not support wasm:js-string builtins: " + e.message, e);
    }
  } else {
    try {
      module = await WebAssembly.compile(source, { builtins: ["js-string"] });
    } catch {
      try {
        module = await WebAssembly.compile(source);
      } catch (e) {
        throw new WasmGcHostError("SHK-B002", "failed to compile WasmGC module: " + e.message, e);
      }
    }
  }

  const { imports: moduleImports, capabilities } = requiredCapabilities(module);
  const remainingJsString = moduleImports.filter(i => i.module === "wasm:js-string");
  const needsJsStringImport = remainingJsString.length > 0;

  if (mode === "on" && (needsJsStringImport || !supportsJsStringBuiltins())) {
    throw new WasmGcHostError("SHK-B002", "host runtime does not support wasm:js-string builtins");
  }

  const host = createHost({ ...options, useJsStrings: capabilities.jsStringBuiltins });

  // Enforce explicit host capability permissions before linking.
  for (const [cap, ns] of [["json", "shiki:json"], ["regex", "shiki:regex"], ["crypto", "shiki:crypto"]]) {
    if (capabilities[cap] && !host.permissions[cap]) {
      throw new WasmGcHostError("SHK-B002", `WasmGC module requires denied host capability '${ns}'`);
    }
  }

  // Inspect post-compile `WebAssembly.Module.imports(module)`: if any
  // `wasm:js-string` import remains (whether because `jsStringBuiltins: "off"`,
  // a pre-compiled `WebAssembly.Module`, or a runtime that silently ignored
  // `{ builtins: ["js-string"] }`), automatically supply the portable JS
  // polyfill unless the caller supplied a custom `imports["wasm:js-string"]`.
  const customImports = options.imports ?? {};
  const importObj = { ...host.imports, ...customImports };
  if (needsJsStringImport && !importObj["wasm:js-string"]) {
    if (!allowPolyfill) {
      throw new WasmGcHostError("SHK-B002", "WasmGC module requires wasm:js-string builtins (fallback polyfill disabled)");
    }
    const exported = new Set(WebAssembly.Module.exports(module).map(e => e.name));
    const needsGet = remainingJsString.some(i => i.name === "fromCharCodeArray");
    const needsSet = remainingJsString.some(i => i.name === "intoCharCodeArray");
    if ((needsGet && !exported.has("__shiki_u16_get")) || (needsSet && !exported.has("__shiki_u16_set"))) {
      throw new WasmGcHostError("SHK-B002", "WasmGC module requires native wasm:js-string builtins (missing fallback accessors)");
    }
    importObj["wasm:js-string"] = host.polyfillImports();
  }

  let instance;
  try {
    instance = await WebAssembly.instantiate(module, importObj);
  } catch (e) {
    throw new WasmGcHostError("SHK-B002", "failed to instantiate WasmGC module: " + e.message, e);
  }
  host.bind(module, instance);
  return {
    module,
    instance,
    host,
    capabilities,
    jsStringMode: capabilities.jsStringBuiltins
      ? (needsJsStringImport ? "polyfill" : "native")
      : "utf8-bridge",
  };
}

/** Instantiate and execute `main()`, returning `{ ok, trap, capabilities, jsStringMode }`. */
export async function run(source, options = {}) {
  const loaded = await instantiate(source, options);
  try {
    loaded.instance.exports.main();
    return {
      ok: true,
      trap: null,
      capabilities: loaded.capabilities,
      jsStringMode: loaded.jsStringMode,
    };
  } catch (e) {
    if (loaded.host.pending && e instanceof WebAssembly.Exception) {
      return {
        ok: false,
        trap: loaded.host.trapReport,
        capabilities: loaded.capabilities,
        jsStringMode: loaded.jsStringMode,
      };
    }
    throw e;
  }
}
