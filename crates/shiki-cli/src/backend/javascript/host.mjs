async function withHost(options, run) {
  return runHost(validateHost(options), run);
}

const fileSystemRequirement = "FileSystem requires Node.js on Linux with /proc/self/fd";

function fileBase(dir) {
  if (dir.fd < 0) throw new Error(fileSystemRequirement);
  return "/proc/self/fd/" + dir.fd;
}

// ADR 0451. An open but unlinked directory can still be stat'ed through
// procfs. Its missing children must not be mistaken for ordinary absence.
async function validFileDirectory(fs, dir, checkDeletion = false) {
  try {
    const actual = await dir.stat({ bigint: true });
    const viaProc = await fs.stat(fileBase(dir), { bigint: true });
    if (actual.nlink === 0n || actual.dev !== viaProc.dev || actual.ino !== viaProc.ino) return false;
    // Shared filesystems can retain a positive link count after rmdir.
    // Treat an ambiguous procfs deletion marker as an error. Never use
    // the returned text for a lookup or expose it in a diagnostic.
    return !checkDeletion || !(await fs.readlink(fileBase(dir))).endsWith(" (deleted)");
  } catch {
    return false;
  }
}

async function runHost({ host, roots }, run, cli = false) {
  host.command = cli;
  const opened = [];
  const refuse = () => {
    if (cli) fail("0:0:0", "SHK-B002", fileSystemRequirement);
    throw Object.assign(new Error(fileSystemRequirement), { code: "SHK-B002" });
  };
  try {
    if (roots.length) {
      if (typeof process === "undefined" || process.platform !== "linux") refuse();
      host.fs = await import("node:fs/promises");
      host.pendingFiles = new Set();
      const c = host.fs.constants;
      for (const [key, path] of roots) {
        if (host.unified && opened.length) {
          host[key] = opened[0];
          continue;
        }
        const dir = await host.fs.open(path, c.O_RDONLY | c.O_DIRECTORY);
        opened.push(dir);
        if (!await validFileDirectory(host.fs, dir)) refuse();
        host[key] = dir;
      }
    }
    return await run({ ...root(), host });
  } finally {
    // A pending pathname lookup still refers to the numeric root fd.
    while (host.pendingFiles?.size) await Promise.allSettled(host.pendingFiles);
    await Promise.all(opened.map(dir => dir.close()));
  }
}

function hostRandom(host, op, count, span) {
  if (!host?.random) throw new Error("permission denied: " + op);
  if (op === "Uuid.v4") count = 16n;
  if (count < 0n || count > 65536n) throw new Error("expected a random byte count of 0..65536");
  const bytes = new Uint8Array(Number(count));
  try { globalThis.crypto.getRandomValues(bytes); }
  catch { throw new Error("OS entropy unavailable"); }
  if (op === "Random.bytes") return byteArray(bytes, span);
  bytes[6] = (bytes[6] & 15) | 64;
  bytes[8] = (bytes[8] & 63) | 128;
  const hex = Array.from(bytes, b => b.toString(16).padStart(2, "0")).join("");
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
}

function hostEnvironment(host, op, key, span) {
  const names = host?.environment;
  if (!names?.size || (op === "Env.get" && !names.has(key))) throw new Error("permission denied: " + op);
  const env = globalThis.process?.env;
  if (!env) throw new Error("environment unavailable");
  // Read only granted own properties, including for names like "constructor".
  const read = name => Object.hasOwn(env, name) ? env[name] : undefined;
  const encoder = new TextEncoder();
  if (op === "Env.get") {
    const value = read(key);
    if (value === undefined) return variant("None", [], span);
    if (encoder.encode(value).length > 65536) throw new Error("environment value exceeds 64 KiB");
    return variant("Some", [value], span);
  }
  let remaining = 65536;
  const entries = [];
  for (const name of [...names].sort(compare)) {
    const value = read(name);
    if (value === undefined) continue;
    remaining -= encoder.encode(name).length + encoder.encode(value).length;
    if (remaining < 0) throw new Error("environment list exceeds 64 KiB");
    entries.push(variant("@tuple", [name, value], span));
  }
  return array(entries, span);
}

// Http.request accepts a numeric socket address and an origin-form path.
// The Host header never participates in connection or policy selection.
async function httpRequest(host, [address, method, path, headers, body], cancel, span) {
  const origin = httpOrigin(address);
  if (!origin || !host?.network.has(origin)) throw new Error("permission denied: Http.request");
  if (!path.startsWith("/") || path.length > 65536 || /[^!-~]|#/u.test(path))
    throw new Error("expected an origin-form HTTP target");
  if (!["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"].includes(method))
    throw new Error("unsupported HTTP method");
  const limit = host.body_limit ?? 65536;
  if (body.length > limit) throw new Error("HTTP body exceeds " + limit + " bytes");
  const data = Uint8Array.from(body, b => {
    if (b < 0n || b > 255n) throw new Error("expected bytes in 0..255");
    return Number(b);
  });
  if (headers.length > 100) throw new Error("too many HTTP headers");
  if (!globalThis.process?.versions?.node) throw new Error("Http.request requires Node.js");
  const wire = [];
  let size = 0, hasHost = false;
  for (const { fields: [key, value] } of headers) {
    size += Buffer.byteLength(key) + Buffer.byteLength(value) + 4;
    if (size > 65536) throw new Error("HTTP headers exceed 64 KiB");
    const name = key.toLowerCase();
    if (name === "host") {
      if (hasHost) throw new Error("duplicate Host header");
      if (!value || Buffer.byteLength(value) > 1024 || /[\x00-\x20\x7f]/u.test(value))
        throw new Error("invalid Host header");
      hasHost = true;
    }
    if (["content-length", "transfer-encoding", "connection", "proxy-connection",
         "upgrade", "keep-alive", "te", "trailer", "expect"].includes(name))
      throw new Error("reserved HTTP header");
    // Node's raw HTTP header strings represent wire bytes as Latin-1.
    wire.push(key, Buffer.from(value).toString("latin1"));
  }
  if (!hasHost) wire.push("Host", address);
  if (data.length || ["POST", "PUT", "PATCH"].includes(method)) wire.push("Content-Length", String(data.length));
  const http = await import("node:http");
  const signal = abortable(AbortSignal.timeout(host.timeout_ms ?? 10000), cancel);
  try {
    const response = await new Promise((resolve, reject) => {
      const req = http.request(origin, {
        method, path, headers: wire, agent: false, signal, maxHeaderSize: 65536
      }, resolve);
      // Inspect the complete header list rather than a truncated prefix.
      req.maxHeadersCount = 0;
      req.on("upgrade", (_, socket) => {
        socket.destroy();
        reject(new Error("invalid HTTP response status or body"));
      });
      req.on("error", reject);
      req.end(data);
    });
    const bytes = new Uint8Array(host.receive_limit ?? 65536);
    let used = 0;
    for await (const chunk of response) {
      if (used + chunk.length > bytes.length) throw new Error("invalid or oversized HTTP response");
      bytes.set(chunk, used);
      used += chunk.length;
    }
    const status = response.statusCode;
    if (status < 200 || status > 599 || (used && [204, 205, 304].includes(status)))
      throw new Error("invalid HTTP response status or body");
    const raw = response.rawHeaders, pairs = [];
    if (raw.length > 200) throw new Error("oversized HTTP headers");
    size = 0;
    for (let i = 0; i < raw.length; i += 2) {
      size += raw[i].length + raw[i + 1].length + 4;
      if (size > 65536) throw new Error("oversized HTTP headers");
      pairs.push(variant("@tuple", [raw[i].toLowerCase(), utf8(Buffer.from(raw[i + 1], "latin1"))], span));
    }
    return variant("@tuple", [BigInt(status), array(pairs, span), byteArray(bytes.subarray(0, used), span)], span);
  } catch (e) {
    if (signal.aborted) throw new Error("timeout or cancellation");
    throw e;
  }
}

async function httpGet(host, address, path, cancel) {
  const origin = httpOrigin(address);
  if (!origin || !host?.network.has(origin)) throw new Error("permission denied: Http.get");
  if (new TextEncoder().encode(path).length > 65536) throw new Error("input exceeds 64 KiB");
  if (!path.startsWith("/") || path.startsWith("//") || /[\\#\u0000-\u0020\u007f]/u.test(path))
    throw new Error("expected absolute path");
  const url = new URL(origin + path);
  if (url.origin !== origin || url.username || url.password) throw new Error("permission denied: Http.get");
  const response = await fetch(url, {
    redirect: "manual", credentials: "omit", referrerPolicy: "no-referrer", signal: abortable(AbortSignal.timeout(host.timeout_ms ?? 10000), cancel)
  });
  if (!response.ok) {
    await response.body?.cancel();
    throw new Error("HTTP " + response.status);
  }
  if (!response.body) return "";
  const bytes = new Uint8Array(host.receive_limit ?? 65536);
  let used = 0;
  const reader = response.body.getReader();
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) return utf8(bytes.subarray(0, used));
      if (used + value.length > bytes.length) throw new Error("invalid or oversized HTTP body");
      bytes.set(value, used);
      used += value.length;
    }
  } finally {
    await reader.cancel().catch(() => {});
  }
}

// The policy timeout, ended early by a cancelled task scope.
function abortable(timeout, cancel) {
  if (cancel === undefined) return timeout;
  if (AbortSignal.any) return AbortSignal.any([timeout, cancel]);
  const controller = new AbortController();
  for (const signal of [timeout, cancel]) {
    if (signal.aborted) controller.abort();
    else signal.addEventListener("abort", () => controller.abort(), { once: true });
  }
  return controller.signal;
}

// Resolve each guest component through a pinned directory descriptor. Never
// perform a check followed by a second lookup through a mutable ancestor.
async function fileOp(ctx, op, raw, value, span) {
  const { host } = ctx;
  if (op === "Fs.replace_text" || op === "Fs.replace_bytes") return replaceFile(ctx, op, raw, value);
  const exists = op === "Fs.exists";
  const read = exists || op === "Fs.read_text" || op === "Fs.read_bytes" || op === "Fs.list";
  let dir = read ? host?.read_root : host?.create_root;
  if (!dir) throw new Error("permission denied: " + op);
  const names = raw.split("/");
  if (!raw || raw[0] === "/" || /[\\:\0]/u.test(raw) || names.includes(".."))
    throw new Error("expected a relative path inside the granted directory");
  const trailingSlash = raw.endsWith("/");
  if (trailingSlash && !read && op !== "Fs.create_dir")
    throw new Error("is a directory: " + raw);
  const parts = names.filter(x => x && x !== ".");
  const directory = op === "Fs.list" || (exists && (trailingSlash || raw.endsWith("/.")));
  const leaf = directory ? undefined : parts.pop();
  if (!leaf && !directory && !exists)
    throw new Error(op === "Fs.create_dir" ? "file already exists: " + raw : "expected a regular file");
  const { fs } = host, c = fs.constants;
  const opened = [];
  // Rejections above are immediate. A write in the root may still fail
  // byte validation before its first asynchronous operation.
  if (parts.length || read || op === "Fs.create_dir") passTurn(ctx);
  try {
    for (const part of parts) {
      dir = await fs.open(fileBase(dir) + "/" + part, c.O_RDONLY | c.O_DIRECTORY | c.O_NOFOLLOW);
      opened.push(dir);
    }
    if (exists) {
      // A bare final link is itself an entry, even when dangling. A
      // directory suffix instead requires a no-follow directory open.
      if (leaf) await fs.lstat(fileBase(dir) + "/" + leaf);
      else if (!parts.length && !await validFileDirectory(fs, dir, true)) throw new Error(fileSystemRequirement);
      return true;
    }
    if (op === "Fs.list") {
      const items = [];
      for await (const entry of await fs.opendir(fileBase(dir), { encoding: "buffer" })) {
        if (items.length >= 16384) throw new Error("directory exceeds 16384 entries");
        items.push(utf8(entry.name));
      }
      return array(items.sort(compare), span);
    }
    const path = fileBase(dir) + "/" + leaf;
    if (op === "Fs.create_dir") return await fs.mkdir(path);
    const text = op.endsWith("_text");
    const limit = text ? host.file_limit : Math.min(host.file_limit, byteLimit);
    const tooLarge = () => new Error(!text ? "byte limit exceeded" :
      limit === 4194304 ? "text exceeds 4 MiB" : "text exceeds " + limit + " bytes");
    if (read) {
      if (trailingSlash) {
        const stat = await fs.lstat(path);
        throw new Error(stat.isDirectory() ? "expected a regular file" : "not a directory: " + raw);
      }
      const file = await fs.open(path, c.O_RDONLY | c.O_NOFOLLOW | c.O_NONBLOCK);
      opened.push(file);
      const stat = await file.stat();
      if (!stat.isFile()) throw new Error("expected a regular file");
      if (stat.size > limit) throw tooLarge();
      const bytes = new Uint8Array(limit + 1);
      let size = 0;
      while (size <= limit) {
        const { bytesRead } = await file.read(bytes, size, bytes.length - size);
        if (!bytesRead) return text ? utf8(bytes.subarray(0, size)) : byteArray(bytes.subarray(0, size), span);
        size += bytesRead;
      }
      throw tooLarge();
    }
    const bytes = text ? new TextEncoder().encode(value) : checkedBytes(value);
    if (bytes.length > limit) throw tooLarge();
    if (!parts.length) passTurn(ctx);
    const file = await fs.open(path, c.O_WRONLY | c.O_CREAT | c.O_EXCL | c.O_NOFOLLOW);
    opened.push(file);
    await file.writeFile(bytes);
  } catch (e) {
    if (!exists || e.code !== "ENOENT") throw e;
    if (!await validFileDirectory(fs, dir, true)) throw new Error(fileSystemRequirement);
    return false;
  } finally {
    await Promise.all(opened.map(file => file.close()));
  }
}

// Fs.replace_*: write a sibling temporary file and rename it over the
// target, keeping its permissions (host/files.rs `replace`).
let replaceSerial = 0;
async function replaceFile(ctx, op, raw, value) {
  const { host } = ctx;
  const names = raw.split("/");
  if (!raw || raw[0] === "/" || /[\\:\0]/u.test(raw) || names.includes(".."))
    throw new Error("expected a relative path inside the granted directory");
  if (raw.endsWith("/")) throw new Error("is a directory: " + raw);
  const text = op === "Fs.replace_text";
  const bytes = text ? new TextEncoder().encode(value) : checkedBytes(value);
  let dir = host?.modify_root;
  if (!dir) throw new Error("permission denied: " + op);
  const parts = names.filter(x => x && x !== ".");
  const leaf = parts.pop();
  if (!leaf) throw new Error("cannot modify the granted root");
  const limit = text ? host.file_limit : Math.min(host.file_limit, byteLimit);
  if (bytes.length > limit)
    throw new Error(!text ? "byte limit exceeded" : limit === 4194304 ? "text exceeds 4 MiB" : "text exceeds " + limit + " bytes");
  const { fs } = host, c = fs.constants;
  const opened = [];
  passTurn(ctx);
  try {
    let mode, path;
    try {
      for (const part of parts) {
        dir = await fs.open(fileBase(dir) + "/" + part, c.O_RDONLY | c.O_DIRECTORY | c.O_NOFOLLOW);
        opened.push(dir);
      }
      path = fileBase(dir) + "/" + leaf;
      const stat = await fs.lstat(path);
      if (!stat.isFile()) throw new Error("expected a regular file");
      mode = stat.mode & 0o7777;
    } catch (e) {
      // Creating through replace needs both grants on the same root.
      if (e.code !== "ENOENT") throw e;
      if (!host.unified?.allow.includes("create")) throw new Error("permission denied: " + op);
      if (path === undefined) throw e;
    }
    let temporary, file;
    for (let attempt = 0; ; attempt++) {
      temporary = fileBase(dir) + "/." + leaf + "." + process.pid + "-" + replaceSerial++ + ".shiki-tmp";
      try {
        file = await fs.open(temporary, c.O_WRONLY | c.O_CREAT | c.O_EXCL | c.O_NOFOLLOW, 0o666);
        break;
      } catch (e) {
        if (e.code !== "EEXIST" || attempt >= 16) throw e;
      }
    }
    // Only the file created above is removed on failure.
    try {
      try {
        if (mode !== undefined) await file.chmod(mode);
        await file.writeFile(bytes);
        await file.sync();
      } finally {
        await file.close();
      }
      await fs.rename(temporary, path);
    } catch (e) {
      await fs.unlink(temporary).catch(() => {});
      throw e;
    }
  } finally {
    await Promise.all(opened.map(file => file.close()));
  }
}

// Copy the operation map per task, including the clock identity. Parallel
// jobs inherit their parent's bindings without changing sibling scopes.
async function handleHost(ctx, span, job, bindings) {
  const operations = new Map(ctx.operations ?? []);
  for (const [op, handler] of bindings)
    operations.set(op, { handler, outer: operations.get(op) });
  return runJob({ ...ctx, operations }, job, span);
}

function substituteHost(ctx, op, span, args) {
  const err = message => variant("Err", [message], span);
  if (op === "Random.bytes" && (args[0] < 0n || args[0] > 65536n))
    return err("expected a random byte count of 0..65536");
  const result = perform(ctx, op, span, args);
  if (result.tag === "Ok") {
    if (op === "Task.sleep" && args[0] > 0n) advanceClock(ctx, args[0]);
    if (op === "Random.bytes" || op === "Fs.read_bytes") {
      const bytes = result.fields[0];
      if (bytes.length > 524288) return err("byte limit exceeded");
      if (bytes.some(b => b < 0n || b > 255n)) return err("byte outside 0..255");
      if (op === "Random.bytes" && BigInt(bytes.length) !== args[0])
        return err("random byte count mismatch");
    }
  }
  check(ctx, span);
  return result;
}

let hostMonotonicStart;
// Both command launchers run in a worker sharing fd 0. Read only on demand
// and retain the unused suffix of a chunk for the next call.
async function cliLine(host, span) {
  if (!host.command) throw new Error("permission denied: Cli.read_line");
  const { readSync } = await import("node:fs");
  const chunks = [];
  let bytes = host.stdin ?? Buffer.alloc(0);
  for (;;) {
    const end = bytes.indexOf(10);
    if (end >= 0) {
      chunks.push(bytes.subarray(0, end));
      host.stdin = bytes.subarray(end + 1);
      break;
    }
    chunks.push(bytes);
    const next = Buffer.alloc(8192);
    const size = readSync(0, next, 0, next.length, null);
    bytes = next.subarray(0, size);
    if (!size) {
      host.stdin = bytes;
      if (chunks.every(c => c.length === 0)) return variant("None", [], span);
      break;
    }
  }
  const line = utf8(Buffer.concat(chunks));
  return variant("Some", [line.endsWith("\r") ? line.slice(0, -1) : line], span);
}
async function hostTask(op, span, ctx, ...args) {
  check(ctx, span);
  if (ctx.operations?.has(op)) return substituteHost(ctx, op, span, args);
  if (op === "Cli.exit") {
    if (args[0] < 0n || args[0] > 255n) fail(span, "SHK-R011", "exit code must be 0..255");
    throw new CliExit(Number(args[0]));
  }
  let value;
  try {
    // A deadline or a winning sibling aborts the request (ADR 0172).
    if (op === "Http.request") value = await interruptible(ctx, signal => httpRequest(ctx.host, args, signal, span));
    else if (op === "Random.bytes" || op === "Uuid.v4") value = hostRandom(ctx.host, op, args[0], span);
    else if (op === "Env.get" || op === "Env.list") value = hostEnvironment(ctx.host, op, args[0], span);
    else if (op.startsWith("Clock.") && ctx.host?.clock === false) throw new Error("permission denied: " + op);
    else if (op === "Http.get") value = await interruptible(ctx, signal => httpGet(ctx.host, args[0], args[1], signal));
    else if (op === "Cli.args") value = ctx.host?.args ?? array([], span);
    else if (op === "Cli.stderr") { (ctx.error ?? writeError)(args[0] + "\n"); value = undefined; }
    else if (op === "Cli.read_line") value = await cliLine(ctx.host, span);
    else if (op === "Cli.is_terminal") {
      if (args[0] === "shiki:cli:diagnostic-json") value = ctx.host?.command && process.env.SHIKI_DIAGNOSTIC_FORMAT === "json";
      else if (args[0] === "stdout" || args[0] === "stderr") value = !!(ctx.host?.command && (await import("node:tty")).isatty(args[0] === "stdout" ? 1 : 2));
      else throw new Error("expected stdout or stderr");
    }
    else if (op === "Clock.now_millis") value = BigInt(Date.now());
    // Nanoseconds since the first reading, as the interpreter counts them.
    else if (op === "Clock.monotonic_nanos") {
      // The origin is taken before the reading, so the first one is >= 0.
      hostMonotonicStart ??= clock();
      value = BigInt(Math.floor((clock() - hostMonotonicStart) * 1e6));
    }
    else if (op === "Task.sleep") {
      if (args[0] < 0n) throw new Error("negative duration");
      const limit = Math.max(10000, ctx.host?.timeout_ms ?? 10000);
      if (args[0] > BigInt(limit)) {
        throw new Error(limit % 1000 === 0
          ? `duration exceeds ${limit / 1000} seconds; raise timeout_ms in the policy`
          : `duration exceeds ${limit} ms; raise timeout_ms in the policy`);
      }
      // A cancelled scope ends the sleep early (ADR 0172).
      if (await wait(ctx, clock() + Number(args[0]))) throw new Error("timeout or cancellation");
    } else {
      const pending = ctx.host?.pendingFiles;
      const operation = fileOp(ctx, op, args[0], args[1], span);
      pending?.add(operation);
      try { value = await operation; }
      finally { pending?.delete(operation); }
    }
  } catch (e) {
    // Do not leak host paths or file descriptor names in guest-visible errors;
    // name the path the program passed, as the interpreter does.
    const known = { ENOENT: "file not found", EACCES: "permission denied", EPERM: "permission denied",
      EEXIST: "file already exists", EISDIR: "is a directory", ENOTDIR: "not a directory", ENOTEMPTY: "directory not empty" };
    if (e.code && op.startsWith("Fs.") && typeof args[0] === "string")
      return variant("Err", [(known[e.code] ?? String(e.code)) + ": " + args[0]], span);
    return variant("Err", [e.code ? String(e.code) : e.message], span);
  }
  return variant("Ok", [value], span);
}
