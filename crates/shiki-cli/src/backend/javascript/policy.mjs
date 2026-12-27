// Hosts grant rights for one invocation only. Importing a module never
// inspects process.argv and no capability is stored on an exported function.
async function cliHost() {
  try { return await readCliHost(); }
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
    case "tls": case "smtp": case "tls_listen": case "ai": case "ai_embed":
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
