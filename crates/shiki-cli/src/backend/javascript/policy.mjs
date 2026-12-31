// Hosts grant rights for one invocation only. Importing a module never
// inspects process.argv and no capability is stored on an exported function.
async function cliHost() {
  try { return validateHost(await readCliHost()); }
  catch (e) { fail("0:0:0", "SHK-I005", e.message); }
}

async function readCliHost() {
  if (typeof process === "undefined") return {};
  const argv = process.argv.slice(2);
  const options = {};
  if (argv[0] === "--policy") {
    const file = argv[1];
    if (!file) throw new TypeError("missing policy file");
    const fs = await import("node:fs/promises");
    const path = await import("node:path");
    const policy = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(await fs.readFile(file)));
    if (!policy || typeof policy !== "object" || Array.isArray(policy)) throw new TypeError("invalid policy");
    for (const [key, value] of Object.entries(policy)) {
      if (optionalPolicyField(key, value)) continue;
      if (key === "read_root" || key === "create_root" || key === "modify_root") {
        options[key] = path.resolve(path.dirname(file), value);
      } else if (key === "files") {
        if (!value || typeof value !== "object" || Array.isArray(value)) throw new TypeError("invalid files policy");
        options.files = { ...value, root: path.resolve(path.dirname(file), value.root) };
      } else if (["network", "file_limit", "timeout_ms", "body_limit", "receive_limit",
                  "random", "clock", "environment"].includes(key)) {
        options[key] = value;
      } else unusedPolicy(key, value);
    }
    argv.splice(0, 2);
  }
  if (argv.length && argv.shift() !== "--") throw new TypeError("expected -- before arguments");
  options.args = argv;
  return options;
}

// ADR 0448. Only grants for unavailable capabilities may be ignored.
// Never silently discard a limit, a denial, or a misspelled field.
function unusedPolicy(key, value) {
  switch (key) {
    case "stream_limit": case "idle_timeout_ms": case "http_max_connections":
    case "http_max_h2_streams": case "http_max_handlers": case "http_response_timeout_ms":
      throw new TypeError("unsupported JS policy restriction: " + key);
    case "serial_ports": case "system": case "signals": case "http3": case "webrtc":
    case "udp": case "dns": case "listen": case "http_clients": case "tcp_listen":
    case "https_hosts": case "tls": case "smtp": case "tls_listen": case "ai": case "ai_embed":
    case "ai_rerank": case "ai_stream": case "ai_tools": case "processes":
    case "spawns": case "starts": case "sqlite": case "event_store": case "database":
    case "databases": case "c_abs": case "c_functions": case "wit": case "wit_modules":
      if (value === false || value == null)
        throw new TypeError("unsupported JS policy denial: " + key);
      writeError("warning: ignoring unsupported JS policy grant: " + key + "\n");
      return;
    default: throw new TypeError("unknown JS policy field: " + key);
  }
}

function optionalPolicyField(key, value) {
  return value === null && ["clock", "body_limit", "files", "read_root", "create_root", "modify_root"].includes(key);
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

function validateHost(options) {
  if (!options || typeof options !== "object" || Array.isArray(options)) throw new TypeError("invalid host options");
  const host = { args: [], network: new Set(), file_limit: 4194304 };
  const roots = [];
  for (const [key, value] of Object.entries(options)) {
    if (optionalPolicyField(key, value)) continue;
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
      case "clock": case "random":
        host[key] = fromJS("Bool", value);
        break;
      case "environment":
        host.environment = new Set(fromJS(["array", "String"], value));
        for (const name of host.environment)
          if (!name || /[=\0]/u.test(name)) throw new TypeError("invalid environment variable name");
        break;
      case "receive_limit": case "body_limit": {
        const max = key === "receive_limit" ? 524288 : 1048576;
        if (!Number.isInteger(value) || value < 1 || value > max)
          throw new TypeError("expected a limit in 1..=" + max);
        host[key] = value;
        break;
      }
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
      default: unusedPolicy(key, value);
    }
  }
  if (host.unified && roots.length)
    throw new TypeError("files cannot be combined with read_root, create_root or modify_root");
  if (host.unified)
    for (const [name, key] of [["read", "read_root"], ["create", "create_root"], ["modify", "modify_root"]])
      if (host.unified.allow.includes(name)) roots.push([key, host.unified.root]);
  return { host, roots };
}
