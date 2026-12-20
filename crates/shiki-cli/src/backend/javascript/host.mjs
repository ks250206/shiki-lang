// Hosts grant rights for one invocation only. Importing a module never
// inspects process.argv and no capability is stored on an exported function.
async function cliHost() {
  if (typeof process === "undefined") return {};
  const argv = process.argv.slice(2);
  const options = {};
  if (argv[0] === "--policy") {
    const file = argv[1];
    if (!file) throw new TypeError("missing policy file");
    const fs = await import("node:fs/promises");
    const path = await import("node:path");
    const policy = JSON.parse(utf8(await fs.readFile(file)));
    if (!policy || typeof policy !== "object" || Array.isArray(policy)) throw new TypeError("invalid policy");
    for (const [key, value] of Object.entries(policy)) {
      if (key === "read_root" || key === "create_root" || key === "modify_root") {
        options[key] = path.resolve(path.dirname(file), value);
      } else if (key === "files") {
        if (!value || typeof value !== "object" || Array.isArray(value)) throw new TypeError("invalid files policy");
        options.files = { ...value, root: path.resolve(path.dirname(file), value.root) };
      } else if (key === "timeout_ms") {
        // Same range as the interpreter's policy (ADR 0136).
        if (!Number.isInteger(value) || value < 1 || value > 600000) throw new TypeError("expected a limit in 1..=600000");
        options.timeout_ms = value;
      } else if (key === "network" || key === "file_limit") options[key] = value;
      else throw new TypeError("unsupported JS policy field: " + key);
    }
    argv.splice(0, 2);
  }
  if (argv.length && argv.shift() !== "--") throw new TypeError("expected -- before arguments");
  options.args = argv;
  return options;
}

// No DNS names, abbreviated IPv4, octal components, credentials or protocol
// selection. Normalize equivalent IPv6 spellings and default port 80.
function httpOrigin(address) {
  if (typeof address !== "string") return;
  const match = /^((?:[0-9]{1,3}\.){3}[0-9]{1,3}|\[[\da-f:]+\]):([1-9][0-9]{0,4})$/iu.exec(address);
  if (!match || Number(match[2]) > 65535) return;
  if (match[1][0] !== "[" && match[1].split(".").some(x => Number(x) > 255 || String(Number(x)) !== x))
    return;
  try { return new URL("http://" + address).origin; } catch { return; }
}

async function withHost(options, run) {
  if (!options || typeof options !== "object" || Array.isArray(options)) throw new TypeError("invalid host options");
  const host = { args: [], network: new Set(), file_limit: 4194304 };
  const roots = [];
  for (const [key, value] of Object.entries(options)) {
    switch (key) {
      case "args": host.args = fromJS(["array", "String"], value); break;
      case "file_limit":
        if (!Number.isInteger(value) || value < 1 || value > 67108864)
          throw new TypeError("expected a limit in 1..=67108864");
        host.file_limit = value;
        break;
      case "timeout_ms":
        // Same range as the interpreter's policy (ADR 0136).
        if (!Number.isInteger(value) || value < 1 || value > 600000)
          throw new TypeError("expected a limit in 1..=600000");
        host.timeout_ms = value;
        break;
      case "network":
        for (const addr of fromJS(["array", "String"], value)) {
          const origin = httpOrigin(addr);
          if (!origin) throw new TypeError("expected numeric IP:port");
          host.network.add(origin);
        }
        break;
      case "read_root": case "create_root": case "modify_root":
        roots.push([key, fromJS("String", value)]);
        break;
      case "files": {
        // ADR 0068: one root shared by every allowed operation.
        // Accept optional `temp` so policies shared with interpreter/native work (#324).
        if (!value || typeof value !== "object" || Array.isArray(value) ||
            Object.keys(value).some(k => k !== "root" && k !== "allow" && k !== "temp"))
          throw new TypeError("expected files: { root, allow, temp? }");
        if (value.temp !== undefined && value.temp !== null) {
          const temp = fromJS("String", value.temp);
          if (!temp || temp[0] === "/" || /[\\:\0]/u.test(temp) || temp.split("/").includes(".."))
            throw new TypeError("expected files.temp to be a relative path inside the granted directory");
        }
        const allow = fromJS(["array", "String"], value.allow);
        if (!allow.length) throw new TypeError("files.allow must name at least one permission");
        if (new Set(allow).size !== allow.length) throw new TypeError("duplicate file permission");
        for (const name of allow)
          if (!["read", "create", "modify"].includes(name)) throw new TypeError("unknown file permission: " + name);
        host.unified = { root: fromJS("String", value.root), allow };
        break;
      }
      default: throw new TypeError("invalid host option: " + key);
    }
  }
  if (host.unified && roots.length)
    throw new TypeError("files cannot be combined with read_root, create_root or modify_root");
  if (host.unified)
    for (const [name, key] of [["read", "read_root"], ["create", "create_root"], ["modify", "modify_root"]])
      if (host.unified.allow.includes(name)) roots.push([key, host.unified.root]);
  const opened = [];
  try {
    if (roots.length) {
      if (typeof process === "undefined" || process.platform !== "linux")
        throw new Error("FileSystem requires Node.js on Linux with /proc/self/fd");
      host.fs = await import("node:fs/promises");
      const c = host.fs.constants;
      for (const [key, path] of roots) {
        const dir = await host.fs.open(path, c.O_RDONLY | c.O_DIRECTORY);
        opened.push(dir);
        host[key] = dir;
      }
    }
    return await run({ ...root(), host });
  } finally {
    await Promise.all(opened.map(dir => dir.close()));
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
  const bytes = new Uint8Array(65536);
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
async function fileOp(host, op, raw, value, span) {
  if (op === "Fs.replace_text" || op === "Fs.replace_bytes") return replaceFile(host, op, raw, value);
  const read = op === "Fs.read_text" || op === "Fs.read_bytes" || op === "Fs.list";
  let dir = read ? host?.read_root : host?.create_root;
  if (!dir) throw new Error("permission denied: " + op);
  const names = raw.split("/");
  if (!raw || raw[0] === "/" || /[\\:\0]/u.test(raw) || names.includes(".."))
    throw new Error("expected a relative path inside the granted directory");
  const trailingSlash = raw.endsWith("/");
  if (trailingSlash && !read && op !== "Fs.create_dir")
    throw new Error("is a directory: " + raw);
  const parts = names.filter(x => x && x !== ".");
  const leaf = op === "Fs.list" ? undefined : parts.pop();
  if (!leaf && op !== "Fs.list")
    throw new Error(op === "Fs.create_dir" ? "file already exists: " + raw : "expected a regular file");
  const { fs } = host, c = fs.constants;
  const base = () => "/proc/self/fd/" + dir.fd;
  const opened = [];
  try {
    for (const part of parts) {
      dir = await fs.open(base() + "/" + part, c.O_RDONLY | c.O_DIRECTORY | c.O_NOFOLLOW);
      opened.push(dir);
    }
    if (op === "Fs.list") {
      const items = [];
      for await (const entry of await fs.opendir(base(), { encoding: "buffer" })) {
        if (items.length >= 16384) throw new Error("directory exceeds 16384 entries");
        items.push(utf8(entry.name));
      }
      return array(items.sort(compare), span);
    }
    const path = base() + "/" + leaf;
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
    const file = await fs.open(path, c.O_WRONLY | c.O_CREAT | c.O_EXCL | c.O_NOFOLLOW);
    opened.push(file);
    await file.writeFile(bytes);
  } finally {
    await Promise.all(opened.map(file => file.close()));
  }
}

// Fs.replace_*: write a sibling temporary file and rename it over the
// target, keeping its permissions (host/files.rs `replace`).
let replaceSerial = 0;
async function replaceFile(host, op, raw, value) {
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
  const base = () => "/proc/self/fd/" + dir.fd;
  const opened = [];
  try {
    let mode, path;
    try {
      for (const part of parts) {
        dir = await fs.open(base() + "/" + part, c.O_RDONLY | c.O_DIRECTORY | c.O_NOFOLLOW);
        opened.push(dir);
      }
      path = base() + "/" + leaf;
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
      temporary = base() + "/." + leaf + "." + process.pid + "-" + replaceSerial++ + ".shiki-tmp";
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
async function hostTask(op, span, ctx, ...args) {
  check(ctx, span);
  if (ctx.operations?.has(op)) return substituteHost(ctx, op, span, args);
  // As the interpreter without a grant: a JS policy has no `random` field,
  // and an ungranted address is denied like Http.get. Only a granted
  // request lacks a JavaScript client.
  if (op === "Uuid.v4" || op === "Random.bytes") return variant("Err", ["permission denied: " + op], span);
  if (op === "Http.request") {
    const origin = httpOrigin(args[0]);
    if (!origin || !ctx.host?.network?.has(origin)) return variant("Err", ["permission denied: " + op], span);
    fail(span, "SHK-B001", op + " requires a handler on the js target");
  }
  let value;
  try {
    // A deadline or a winning sibling aborts the request (ADR 0172).
    if (op === "Http.get") value = await interruptible(ctx, signal => httpGet(ctx.host, args[0], args[1], signal));
    else if (op === "Cli.args") value = ctx.host?.args ?? array([], span);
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
    } else value = await fileOp(ctx.host, op, args[0], args[1], span);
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
