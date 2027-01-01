"""Measure every entry of the Wasm target matrix (#636). See wasm_matrix.py.

One process runs at a time. Finished entries are kept in results.jsonl under the work directory,
so an interrupted run resumes. An entry is measured again if its input, the compiler, a tool, a limit
or this harness changed.
"""

import contextlib
import http.client
import http.server
import json
import os
import re
import shutil
import signal
import socketserver
import struct
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

import wasm_matrix as matrix

ROOT = matrix.ROOT
BUILD_LIMIT, RUN_LIMIT, NODE_STACK = 180, 60, 256
BUILD_FLAGS = ["--pipeline", "auto", "--no-cache", "--format", "json"]
# Proxies have no command environment. Keep the same engine stack for serve.
WASMTIME_SERVE = ["-C", "cache=n", "-W",
                  "gc=y,function-references=y,exceptions=y,max-wasm-stack=268435456"]
WASMTIME = [*WASMTIME_SERVE, "--env=SHIKI_WASM_STACK=268435456"]
WASMGC_HOST = ROOT / "crates/shiki-cli/src/backend/wasmgc/host.mjs"
# The bundled runner exports the address of the program it interprets (backend/bundle.rs).
RUNNER_MARKERS = [b"SHIKI_BUNDLE"]
VISIBLE = {"HOME": "/matrix", "SHIKI_MATRIX_VISIBLE": "matrix value", "SHIKI_MODE": "matrix"}
# A pipe can take only a part of the text, or none of it for now (backend/wasmgc.js has the same loop).
WRITE_ALL = """const writeAll = (fd, text) => {
    const buf = Buffer.from(text, "utf8");
    const wait = new Int32Array(new SharedArrayBuffer(4));
    for (let off = 0; off < buf.length; ) {
      try {
        off += fs.writeSync(fd, buf, off, buf.length - off);
      } catch (e) {
        if (e.code !== "EAGAIN") throw e;
        Atomics.wait(wait, 0, 0, 1);
      }
    }
  };"""
# The way `shiki run --target wasm-gc` starts its host (backend/wasmgc.js).
NODE_RUNNER = """import { Worker, isMainThread, workerData } from "node:worker_threads";
if (isMainThread) {
  new Worker(new URL(import.meta.url), { workerData: process.argv.slice(2), resourceLimits: { stackSizeMb: %d } })
    .on("error", e => { console.error(e); process.exitCode = 1; })
    .on("exit", code => { process.exitCode ||= code; });
} else {
  const fs = await import("node:fs");
  const [host, path, report, clock, entropy] = workerData;
  %s
  const { run } = await import(host);
  const result = await run(fs.readFileSync(path), {
    permissions: { async: true, clock: true, entropy: true },
    denyClockReads: clock !== "allow", denyEntropyReads: entropy !== "allow",
    jsStringBuiltins: "auto", allowJsStringPolyfill: true,
    stdout: text => writeAll(1, text), stderr: text => writeAll(2, text),
  });
  if (!result.ok) { fs.writeFileSync(report, JSON.stringify(result.trap)); process.exitCode = 1; }
}
"""


def execution_environment():
    """Use the same snapshot for interpreter grants and Wasmtime value markers."""
    return {**{k: v for k, v in os.environ.items() if not k.startswith("SHIKI_")}, **VISIBLE}


def execute(args, *, cwd, limit, stdin=b"", env=None):
    """Run a command in its own process group, so a timeout leaves nothing behind."""
    full = execution_environment()
    full.update(env or {})
    start = time.monotonic()
    try:
        p = subprocess.Popen([str(a) for a in args], cwd=cwd, env=full, stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True)
    except OSError as e:
        return {"exit": None, "error": str(e), "stdout": b"", "stderr": b"", "ms": 0}
    timeout = False
    try:
        out, err = p.communicate(stdin, timeout=limit)
    except subprocess.TimeoutExpired:
        timeout = True
        os.killpg(p.pid, signal.SIGKILL)
        out, err = p.communicate()
    row = {"exit": p.returncode, "stdout": out, "stderr": err,
           "ms": round((time.monotonic() - start) * 1000)}
    if timeout:
        row["timeout"] = True
    return row


def cleaned(data, stage):
    """Output without the directories of this machine, so that what is compared is what is kept."""
    for path, name in ((f"{stage.dir}/", ""), (f"{ROOT}/", ""), (str(Path.home()), "~")):
        data = data.replace(path.encode(), name.encode())
    return data


def source_file(name, stage):
    """The file of a diagnostic, relative to the program. WASI artifacts keep only that part."""
    if not name:
        return None
    for base in (stage.source.parent, stage.dir):
        with contextlib.suppress(ValueError):
            return Path(name).relative_to(base).as_posix()
    return cleaned(name.encode(), stage).decode()


def located(code, message, name, start, end, stage):
    """What is compared of a diagnostic, and the source text it points at."""
    text = None
    if name == stage.source.name and isinstance(start, int) and isinstance(end, int):
        text = matrix.span_text(stage.source.read_text("utf-8"), start, end)
    return {"code": code, "message": message, "file": name, "startByte": start, "endByte": end, "text": text}


def split_diagnostic(stderr, stage):
    """The last JSON diagnostic, and every other line of the stream."""
    lines = stderr.decode("utf-8", "replace").splitlines(keepends=True)
    for i in reversed(range(len(lines))):
        try:
            d = json.loads(lines[i])
        except ValueError:
            continue
        if isinstance(d, dict) and "code" in d:
            span = d.get("span") or {}
            return located(d["code"], cleaned((d.get("message") or "").encode(), stage).decode(),
                           source_file(span.get("file"), stage), span.get("startByte"), span.get("endByte"),
                           stage), "".join(lines[:i] + lines[i + 1:]).encode()
    return None, stderr


# --- Peers -----------------------------------------------------------------------------------------


class Hello(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        found = self.path in ("/hello", "/items?n=2", "/")
        body = b"hello" if found else b"missing"
        self.send_response(200 if found else 404)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


class Echo(socketserver.BaseRequestHandler):
    def handle(self):
        data = b""
        while part := self.request.recv(4096):
            data += part
        self.request.sendall(b"echo " + data)


@contextlib.contextmanager
def peers(rows):
    servers = []
    try:
        for row in rows:
            kind = {"http": http.server.ThreadingHTTPServer, "tcp": socketserver.ThreadingTCPServer}[row["kind"]]
            kind.allow_reuse_address = True
            server = kind(("127.0.0.1", row["port"]), {"http": Hello, "tcp": Echo}[row["kind"]])
            server.daemon_threads = True
            threading.Thread(target=server.serve_forever, daemon=True).start()
            servers.append(server)
        yield
    finally:
        for server in servers:
            server.shutdown()
            server.server_close()


# --- One input ---------------------------------------------------------------------------------------


class Stage:
    """A fresh directory for one execution: grants, fixtures and, with a driver, the source."""

    def __init__(self, item, work, root=ROOT):
        self.item = item
        self.dir = Path(tempfile.mkdtemp(dir=work))
        (self.dir / "data").mkdir()
        self.source = root / item["path"]
        if item.get("driver"):
            text = matrix.source_of(item, root)
            self.source = self.dir / self.source.name
            self.source.write_text(text, encoding="utf-8")
        for name, path in item.get("files", {}).items():
            target = self.dir / "data" / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(root / path, target)
        self.policy = None
        if item.get("grants"):
            self.policy = self.dir / "policy.json"
            self.policy.write_text(json.dumps(item["grants"]), encoding="utf-8")
        # The WASI policy (ADR 0335) refuses keys it does not know before it looks at the program.
        known = {k: v for k, v in item.get("grants", {}).items() if k in matrix.WASI_GRANTS}
        self.wasi_policy = None
        if known:
            self.wasi_policy = self.dir / "wasi-policy.json"
            self.wasi_policy.write_text(json.dumps(known), encoding="utf-8")
        self.stdin = item.get("stdin", "").encode()
        self.args = item.get("args", [])

    def __enter__(self):
        return self

    def __exit__(self, *_):
        shutil.rmtree(self.dir, ignore_errors=True)

    def files(self):
        """The granted directory after an execution: writing a file is part of the behaviour."""
        data = self.dir / "data"
        return {p.relative_to(data).as_posix(): "directory" if p.is_dir() else matrix.digest(p.read_bytes())
                for p in sorted(data.rglob("*"))}

    def flags(self):
        return ["--policy", self.policy] if self.policy else []


def wasi_grants(grants, base):
    """Mirror wasi_policy::snapshot for commands. P2 builds validate and embed destinations."""
    def field(name, alias, default=None):
        if name in grants and alias in grants:
            raise ValueError(f"duplicate policy field {name}")
        return grants.get(name, grants.get(alias, default))

    roots = dict(read=grants.get("read_root"), create=grants.get("create_root"),
                 modify=field("modify_root", "write_root"))
    args, env = [], {}
    if any(type(grants.get(k, False)) is not bool for k in ("clock", "random")):
        raise ValueError("clock and random must be booleans")
    if (files := grants.get("files")) is not None:
        if (not isinstance(files, dict) or not isinstance(files.get("allow"), list) or not files["allow"]
                or not isinstance(files.get("root"), str) or any(path is not None for path in roots.values())
                or files.keys() - {"allow", "root", "temp"}):
            raise ValueError("invalid files policy")
        for name in files["allow"]:
            if not isinstance(name, str) or name not in roots or roots[name] is not None:
                raise ValueError(f"invalid or repeated permission {name}")
            roots[name] = files["root"]
        args.append("--env=SHIKI_WASI_UNIFIED=1")
        if (area := files.get("temp")) is not None:
            if not isinstance(area, str):
                raise ValueError("invalid files.temp")
            parts = area.split("/")
            if not area or area.startswith("/") or ".." in parts or any(c in area for c in "\\:\0"):
                raise ValueError("invalid files.temp")
            args.append("--env=SHIKI_WASI_TEMP=" + "/".join(p for p in parts if p not in ("", ".")))
    for key, setting, maximum in (("file_limit", "FILE_LIMIT", 64 << 20), ("timeout_ms", "TIMEOUT", 600_000)):
        if (value := grants.get(key)) is not None:
            if type(value) is not int or not 1 <= value <= maximum:
                raise ValueError(f"invalid {key}")
            args.append(f"--env=SHIKI_WASI_{setting}={value}")
    if grants.get("system", []) != []:
        if grants["system"] != ["platform"]:
            raise ValueError("WASI supports only the platform system fact")
        args.append("--env=SHIKI_WASI_PLATFORM=1")
    fd = 3
    for name, path in roots.items():
        if path is not None:
            if not isinstance(path, str) or "\0" in path:
                raise ValueError(f"invalid {name} root")
            host = (base / path).resolve()
            if not path or not host.is_dir() or "::" in str(host) or str(host).endswith(":"):
                raise ValueError(f"invalid {name} directory")
            args += [f"--dir={host}::/{name}", f"--env=SHIKI_WASI_{name.upper()}={fd}"]
            fd += 1
    snapshot = execution_environment()
    names = field("environment", "env", [])
    if not isinstance(names, list) or not all(isinstance(k, str) for k in names):
        raise ValueError("invalid environment list")
    for key in sorted(set(names)):
        if not key or "=" in key or "\0" in key:
            raise ValueError("invalid environment name")
        name = f"SHIKI_VALUE_{key}"
        value = snapshot.get(key)
        try:
            suffix = "=0" if value is None else "=2" if len(value.encode()) > 65536 else ""
        except UnicodeEncodeError:
            suffix = "=3"
        if not suffix:
            env[name] = "1" + value
        args.append(f"--env={name}{suffix}")
    args += [f"--env=SHIKI_WASI_{k.upper()}=1" for k in ("clock", "random") if grants.get(k)]
    return args, env


def wasi_interfaces(artifact, grants):
    """What the host must offer for the component to start. The guest still checks each address, so
    a program without a grant must be refused by its own code (ADR 0337)."""
    data = artifact.read_bytes()
    args = ["-S", "http"] if b"wasi:http/" in data else []
    if b"wasi:sockets/" in data and (grants.get("network") or grants.get("udp")):
        args += ["-S", "inherit-network"]
    if b"wasi:sockets/ip-name-lookup" in data and grants.get("dns"):
        args += ["-S", "allow-ip-name-lookup"]
    return args


def masked(item, data):
    """Replace what differs between two correct runs, such as the current time."""
    text = data.decode("utf-8", "replace")
    for pattern, name in item.get("mask", []):
        text = re.sub(pattern, name, text)
    return text.encode() if item.get("mask") else data


def kept(row, stage, limit=matrix.STREAM_LIMIT):
    """What a report keeps of one execution: also what stood beside a diagnostic, and the files."""
    diag, rest = split_diagnostic(row["stderr"], stage)
    out = {"exit": row["exit"], "ms": row["ms"], "diagnostic": diag, "files": stage.files()}
    out.update({k: row[k] for k in ("timeout", "error") if row.get(k)})
    for name, data in (("stdout", row["stdout"]), ("stderr", rest)):
        data = masked(stage.item, cleaned(data, stage))
        try:
            data.decode("utf-8")
        except UnicodeDecodeError:
            # A killed process can end inside a character. Anything else is not comparable, so it cannot pass.
            data = data.decode("utf-8", "replace").encode()
            if not row.get("timeout"):
                out["error"] = f"{name} is not UTF-8"
        out.update(matrix.stream(name, data, limit))
    return out


def failed(why, stage):
    """The record of what could not be started."""
    return kept({"exit": None, "error": why, "stdout": b"", "stderr": b"", "ms": 0}, stage)


HTTP_REFERENCE = """import std.http
import handler

{fn} call(req: http.Request) -> Result[http.Response, String]{effects} {{
  {call}
}}

async fn main() -> Result[Unit, String] effects {{ Async, Console{extra} }} {{
{requests}
  Ok(())
}}
"""


def http_reference(item, stage, cli):
    """Call the handler from a command on the interpreter: there is no proxy to compare with."""
    text = stage.source.read_text("utf-8")
    head = re.search(r"pub (async )?fn handle\([^)]*\)\s*->\s*(Result)?[^{]*?(effects \{([^}]*)\})?\s*\{", text)
    is_async, result, extra = bool(head[1]), bool(head[2]), head[4] or ""
    call = ("await " if is_async else "") + "handler.handle(req)"
    others = [e.strip() for e in extra.split(",") if e.strip() not in ("", "Async")]
    lines = []
    for r in item["requests"]:
        body = list(r.get("body", "").encode())
        headers = ", ".join(f"({json.dumps(k)}, {json.dumps(v)})" for k, v in r.get("headers", {}).items())
        lines.append(f'  match {"await " if is_async else ""}call(http.Request {{ method: {json.dumps(r["method"])}, '
                     f'path: {json.dumps(r["path"])}, headers: [{headers}], body: {body} }}) {{\n'
                     "    Ok(r) => println(Json.encode((r.status, r.headers, r.body))?),\n"
                     '    Err(_) => println("[500,[],[]]"),\n  }')
    (stage.dir / "handler.shiki").write_text(text, encoding="utf-8")
    main = stage.dir / "main.shiki"
    main.write_text(HTTP_REFERENCE.format(
        fn="async fn" if is_async else "fn", effects=" effects {" + extra + "}" if extra.strip() else "",
        call=call if result else f"Ok({call})", extra="".join(", " + e for e in others),
        requests="\n".join(lines)), encoding="utf-8")
    return execute([cli, "run", main, "--format", "json", *stage.flags()], cwd=stage.dir, limit=RUN_LIMIT)


def standalone_check(stage2, stage):
    """Stage 2 alone. `execute` passes on no SHIKI_ variable, so there is no SHIKI_STAGE2_HANDOFF: the compiler
    has no parent that could take the program over (compiler_host.rs)."""
    return execute([stage2, "check", stage.source, "--format", "json"], cwd=stage.dir, limit=RUN_LIMIT)


def reference(item, cli, stage2, work):
    """The interpreter's behaviour. For a program that must not compile, the checker's."""
    with Stage(item, work) as stage:
        try:
            with peers(item.get("peers", [])):
                if item["mode"] == "http":
                    row = http_reference(item, stage, cli)
                elif item["mode"] == "prove":
                    row = execute([cli, "prove", stage.source, "--format", "json"], cwd=stage.dir, limit=BUILD_LIMIT)
                elif item["category"] == "expected_compile_error":
                    # Stage 0 defines the language. Stage 2 is what is measured. `shiki check` and `shiki build` can
                    # hand a program over to Stage 0 without saying so, but the standalone Stage 2 cannot.
                    row = execute([cli, "check", stage.source, "--frontend", "stage0", "--format", "json"],
                                  cwd=stage.dir, limit=RUN_LIMIT)
                    own = kept(standalone_check(stage2, stage), stage)
                else:
                    row = execute([cli, "run", stage.source, "--format", "json", *stage.flags(),
                                   *(["--stdin"] if "stdin" in item else []), *(["--", *stage.args] if stage.args else [])],
                                  cwd=stage.dir, limit=BUILD_LIMIT, stdin=stage.stdin)
        except OSError as e:
            row = {"exit": None, "error": f"peer: {e}", "stdout": b"", "stderr": b"", "ms": 0}
        # A proof is judged by its whole answer.
        out = kept(row, stage, matrix.PROOF_LIMIT if item["mode"] == "prove" else matrix.STREAM_LIMIT)
        if item["category"] == "expected_compile_error" and "error" not in out:
            out["stage2"] = {**own, "executableSha256": matrix.digest(stage2.read_bytes())}
        if item["mode"] == "prove" and b"not found on PATH" in row["stdout"]:
            out["error"] = "the solver is not installed"
        golden = (ROOT / item["path"]).with_suffix(".stdout")
        if golden.exists() and golden.read_bytes() != row["stdout"]:
            out["error"] = "the interpreter differs from the recorded .stdout"
        out["inputSha256"] = matrix.input_digest(item)
        return out


def probe(want, item, cli, work):
    """How often the interpreter ran the operation that stands for a standard module."""
    with Stage(item, work) as stage:
        try:
            with peers(item.get("peers", [])):
                row = execute([cli, "profile", stage.source, *stage.flags()], cwd=stage.dir, limit=RUN_LIMIT)
        except OSError as e:
            row = {"exit": None, "error": f"peer: {e}", "stdout": b"", "stderr": b""}
        out = {"module": want["module"], "input": want["input"], "operation": want["operation"],
               "inputSha256": matrix.input_digest(item), "exit": row["exit"], "calls": 0, "function": None,
               "file": None, "startByte": None, "refused": None}
        refused = re.search(rf"permission denied: (\w+\.{re.escape(want['operation'])});", row["stderr"].decode("utf-8", "replace"))
        if "stdin" in item and refused:
            # `profile` cannot grant standard input. The program is stopped at this very operation, so it got there.
            out.update(calls=1, refused=refused[1])
            return out
        try:
            functions = json.loads(row["stdout"].decode("utf-8").splitlines()[-1])["functions"]
        except (ValueError, IndexError, KeyError, TypeError):
            out["error"] = row.get("error") or cleaned(row["stderr"], stage).decode("utf-8", "replace")[:200] or "no profile"
            return out
        # Of a program with a driver, only the directory differs: it was written to the stage.
        here, listed = f"{stage.source.parent}/", f"{Path(item['path']).parent.as_posix()}/"
        for f in functions:
            f["file"] = (f.get("file") or "").replace(here, listed, 1)
        found = [f for f in functions if matrix.is_module_function(want, item, f["name"], f["file"], f.get("startByte"))]
        if found:
            out.update(calls=sum(f["calls"] for f in found), **{k: found[0][k] for k in ("file", "startByte")},
                       function=found[0]["name"])
        return out


def artifact_format(data):
    """What a file is by its first eight bytes, whatever its name or its route record says."""
    return {b"\0asm\x01\0\0\0": "module", b"\0asm\x0d\0\x01\0": "component"}.get(data[:8], "unknown" if data else "empty")


def build(item, target, stage, cli):
    output, trace = stage.dir / "out.wasm", stage.dir / "route.jsonl"
    flags = ["--policy", stage.wasi_policy] if stage.wasi_policy and target.startswith("wasip2") else []
    row = execute([cli, "build", stage.source, "--target", target.split(":")[0], *BUILD_FLAGS, "-o", output, *flags],
                  cwd=stage.dir, limit=BUILD_LIMIT, env={"SHIKI_PIPELINE_TRACE": str(trace)})
    out = {k: v for k, v in kept(row, stage).items() if not k.startswith("stdout") and k != "files"}
    lines = trace.read_text("utf-8").splitlines() if trace.exists() else []
    if len(lines) > 1:
        out["error"] = f"{len(lines)} route records"
    route = json.loads(cleaned(lines[0].encode(), stage)) if len(lines) == 1 else None
    if route:
        route = {k: route.get(k) for k in ("command", "target", "requestedPipeline", "actualRoute", "reason", "frontend",
                                          "stage2", "feature", "line", "column", "events")}
    out.update(route=route, published=output.exists(), sha256=None, publishedBytes=None, format=None, entryPoint=None,
               bundled=None)
    if output.exists():  # An empty file is a published file.
        data = output.read_bytes()
        exports = [name for name in matrix.ENTRY_POINTS.values() if name.encode() + b"@" in data]
        out.update(sha256=matrix.digest(data), publishedBytes=output.stat().st_size, format=artifact_format(data),
                   entryPoint=", ".join(exports) or None, bundled=any(m in data for m in RUNNER_MARKERS))
    return out, output


def run_wasmgc(item, stage, artifact):
    runner, report = stage.dir / "run.mjs", stage.dir / "trap.json"
    runner.write_text(NODE_RUNNER % (NODE_STACK, WRITE_ALL), encoding="utf-8")
    # Match the CLI default only when no policy was supplied.
    clock = stage.policy is None or item["grants"].get("clock") is True
    entropy = item.get("grants", {}).get("random") is True
    row = execute(["node", runner, WASMGC_HOST.as_uri(), artifact, report, "allow" if clock else "deny",
                   "allow" if entropy else "deny"],
                  cwd=stage.dir, limit=RUN_LIMIT, stdin=stage.stdin)
    out = kept(row, stage)
    if report.exists() and (sites := json.loads(report.read_text("utf-8"))):
        # Files are numbered in the order the compiler read them. The program is the first.
        _, file, start, end, code, message = sites[0]
        # Standalone modules report the guest error. Render the same policy
        # hint as the CLI does for both the interpreter and WasmGC (main.rs).
        if message.startswith(("permission denied: Clock.", "permission denied: Random.", "permission denied: Uuid.")):
            message += "; grant it with --policy FILE"
        out["diagnostic"] = located(code, message, stage.source.name if file == 0 else f"file {file}", start, end, stage)
    return out


def run_wasi(item, stage, artifact):
    grants = item.get("grants", {})
    with artifact.open("rb") as binary:
        component = artifact_format(binary.read(8)) == "component"
    if not component and (
            any(grants.get(k) for k in ("network", "dns", "udp", "http", "https_hosts"))
            or any(k in grants for k in ("stream_limit", "idle_timeout_ms", "receive_limit", "max_bytes", "max_connections"))):
        return failed("network requires --target wasip2", stage)
    try:
        args, env = wasi_grants(grants, stage.dir)
    except ValueError as e:
        return failed(str(e), stage)
    services = ["-S", "cli-exit-with-code=y", *wasi_interfaces(artifact, grants)] if component else []
    return kept(execute(
        ["wasmtime", "run", *WASMTIME, "--env=SHIKI_DIAGNOSTIC_FORMAT=json",
         *services, *args, artifact, *stage.args],
        cwd=stage.dir, limit=RUN_LIMIT, stdin=stage.stdin, env=env), stage)


def run_http(item, stage, artifact):
    grants = item.get("grants", {})
    interfaces = wasi_interfaces(artifact, grants)
    extra = ["-S", "cli" if "inherit-network" in interfaces else "cli=n", *interfaces]
    log = stage.dir / "serve.log"
    lines, start = [], time.monotonic()
    with log.open("wb") as sink:
        try:
            p = subprocess.Popen(["wasmtime", "serve", "--addr", "127.0.0.1:0", *WASMTIME_SERVE, *extra, str(artifact)],
                                 cwd=stage.dir, stdout=sink, stderr=sink, start_new_session=True)
        except OSError as e:
            return failed(str(e), stage)
    out = {"exit": 0}
    try:
        address = None
        while address is None and time.monotonic() - start < RUN_LIMIT and p.poll() is None:
            m = re.search(r"Serving HTTP on http://([\d.:]+)", log.read_text("utf-8", "replace"))
            address = m and m[1]
            time.sleep(0.02)
        if address is None:
            code, text = p.poll(), log.read_bytes()
            state = {"timeout": True} if code is None else {} if text else {"error": "the server did not start"}
            return kept({"exit": code, "ms": 0, "stdout": b"", "stderr": text, **state}, stage)
        for r in item["requests"]:
            conn = http.client.HTTPConnection(address, timeout=RUN_LIMIT)
            conn.request(r["method"], r["path"], body=r.get("body", "").encode() or None, headers=r.get("headers", {}))
            res = conn.getresponse()
            body = res.read()
            hidden = {"date", "content-length", "transfer-encoding", "connection"}
            headers = [[k, v] for k, v in res.getheaders() if k.lower() not in hidden]
            lines.append(json.dumps([res.status, headers, list(body)], separators=(",", ":"), ensure_ascii=False))
            conn.close()
    except TimeoutError:
        out["timeout"] = True
    except (OSError, http.client.HTTPException) as e:
        out["error"] = f"request failed: {e!r}"
    finally:
        with contextlib.suppress(ProcessLookupError):
            os.killpg(p.pid, signal.SIGKILL)
        p.wait()
    # The first line of the log is the address. The rest is what the guest or the server complained about.
    text = re.sub(rb"(?m)^Serving HTTP on .*\n?", b"", log.read_bytes())
    data = ("\n".join(lines) + "\n").encode() if lines else b""
    return kept({**out, "ms": round((time.monotonic() - start) * 1000), "stdout": data, "stderr": text}, stage)


# --- Driver --------------------------------------------------------------------------------------------


def measure(entry, cli, work):
    item, raw = entry["item"], {}
    if item["mode"] == "prove":
        return raw
    with Stage(item, work) as stage:
        raw["build"], artifact = build(item, entry["target"], stage, cli)
        made = raw["build"]
        if entry["category"] in ("required_ok", "required_runtime_error") and made["published"] \
                and not made["bundled"] and matrix.route_status(made["route"]) is None:
            try:
                with peers(item.get("peers", [])):
                    raw["run"] = {"wasm-gc": lambda: run_wasmgc(item, stage, artifact),
                                  "wasip2:http": lambda: run_http(item, stage, artifact)}.get(
                        entry["target"], lambda: run_wasi(item, stage, artifact))()
            except OSError as e:
                raw["run"] = failed(f"peer: {e}", stage)
    return raw


def tool(*args):
    try:
        return subprocess.check_output(args, text=True, stderr=subprocess.STDOUT).splitlines()[0].strip()
    except (OSError, subprocess.CalledProcessError, IndexError):
        return None


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def embedded_section(program_object, cli):
    """The constant data of the Stage 2 object, and whether the compiler contains it byte for byte. The linker
    relocates code but not this section, so it ties the compiler to the object that was linked into it."""
    data = program_object.read_bytes()
    if data[:6] != b"\x7fELF\x02\x01":
        raise ValueError(f"{program_object}: not a 64-bit little-endian ELF object")
    table, (size, count, names) = struct.unpack_from("<Q", data, 0x28)[0], struct.unpack_from("<HHH", data, 0x3A)
    headers = [struct.unpack_from("<IIQQQQ", data, table + i * size) for i in range(count)]
    strings = headers[names][4]
    for name, _, _, _, offset, length in headers:
        if data[strings + name:].split(b"\0", 1)[0] == b".rodata":
            part = data[offset:offset + length]
            return {"name": ".rodata", "bytes": length, "sha256": matrix.digest(part)}, part in cli.read_bytes()
    raise ValueError(f"{program_object}: no .rodata section")


def assemble(manifest, rows, refs, probes, meta, rules, shard=None):
    results = []
    for entry in matrix.entries(manifest):
        row = rows.get(entry["id"])
        if row is None:
            continue  # check_report names each missing measurement.
        ref = refs[matrix.input_id(entry["item"])]["reference"]
        status, reason, compare = matrix.evaluate(entry, row["raw"], ref, matrix.source_of(entry["item"]))
        out = {"id": entry["id"], "input": entry["input"], "variant": entry["variant"], "target": entry["target"], "mode": entry["mode"],
               "category": entry["category"], "grants": entry["grants"], "status": status, "reason": reason,
               "class": None if status == "pass" else matrix.classify(reason, rules), "comparison": compare,
               "inputSha256": row["inputSha256"], "build": row["raw"].get("build"), "run": row["raw"].get("run")}
        results.append(out)
    used = {r["class"] for r in results if r["class"]}
    classes = {r["id"]: {k: r[k] for k in ("title", "owner", "reproduction")} for r in rules if r["id"] in used}
    out = {"schemaVersion": 1, "environment": meta, "classes": classes,
           "probes": [probes[r["module"]]["probe"] for r in manifest["std"] if r["module"] in probes],
           "references": {k: v["reference"] for k, v in sorted(refs.items())}, "results": results}
    if shard is not None:
        out["shard"] = {"index": shard[0], "total": shard[1]}
    return out


def write_report(report, path):
    """One line per result, so that a later change has a readable diff."""
    def line(value):
        return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    header = ['{"schemaVersion":1,']
    if "shard" in report:
        header.append(f'"shard":{line(report["shard"])},')
    parts = [*header, f'"environment":{json.dumps(report["environment"], indent=1, sort_keys=True)},',
             '"classes":{', ",\n".join(f"{json.dumps(k)}:{line(v)}" for k, v in sorted(report["classes"].items())),
             '},"probes":[', ",\n".join(line(p) for p in report["probes"]),
             '],"references":{', ",\n".join(f"{json.dumps(k)}:{line(v)}" for k, v in report["references"].items()),
             '},"results":[', ",\n".join(line(r) for r in report["results"]), "]}"]
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\n".join(parts) + "\n", encoding="utf-8")


def conditions(cli_sha, stage2_shas, tools):
    """Everything besides the input that an observation depends on."""
    return {"cli": cli_sha, "stage2": stage2_shas, "tools": tools, "limits": {"build": BUILD_LIMIT, "run": RUN_LIMIT},
            "flags": {"wasmtime": WASMTIME, "wasmtimeServe": WASMTIME_SERVE,
                      "node": [f"Worker resourceLimits.stackSizeMb={NODE_STACK}"],
                      "build": BUILD_FLAGS},
            "harness": matrix.harness_digests(), "host": matrix.digest(WASMGC_HOST.read_bytes())}


def resume_key(setting, sha):
    return matrix.digest(json.dumps([setting, sha], sort_keys=True).encode())


def main(args, manifest):
    cli = args.cli.resolve()
    if git("status", "--porcelain", "--", "compiler", "crates"):
        print("compiler/ or crates/ has uncommitted changes: the report could not name what it measured",
              file=sys.stderr)
        return 2
    args.work.mkdir(parents=True, exist_ok=True)
    scratch = args.work / "tmp"
    shutil.rmtree(scratch, ignore_errors=True)
    scratch.mkdir()
    stage2_object, stage2_exe = args.stage2_object.resolve(), args.stage2_executable.resolve()
    section, embedded = embedded_section(stage2_object, cli)
    if not embedded:
        print(f"{cli} does not contain {stage2_object}", file=sys.stderr)
        return 2
    if not embedded_section(stage2_object, stage2_exe)[1]:
        print(f"{stage2_exe} does not contain {stage2_object}", file=sys.stderr)
        return 2
    # The host services of the standalone compiler lie beside it.
    bridge = next(p for p in sorted(stage2_exe.parent.iterdir()) if re.search(r"shiki_compiler\.(so|dylib|dll)$", p.name))
    stage2_shas = {"programObjectSha256": matrix.digest(stage2_object.read_bytes()),
                   "standaloneExecutableSha256": matrix.digest(stage2_exe.read_bytes()),
                   "standaloneBridgeSha256": matrix.digest(bridge.read_bytes())}
    cli_sha = matrix.digest(cli.read_bytes())
    tools = [tool("node", "--version"), tool("wasmtime", "--version"), tool("z3", "--version")]
    setting = conditions(cli_sha, stage2_shas, tools)
    log = args.work / "results.jsonl"
    rows, refs, probes = {}, {}, {}
    if log.exists():
        for text in log.read_text("utf-8").splitlines():
            row = json.loads(text)
            (refs if "reference" in row else probes if "probe" in row else rows)[row["id"]] = row
    start, done, total = time.monotonic(), 0, 0
    shard = matrix.parse_shard(args.shard) if getattr(args, "shard", None) else None
    all_entries = list(matrix.entries(manifest))
    selected_entries = matrix.shard_slice(all_entries, shard) if shard else all_entries
    todo = [e for e in selected_entries if not args.only or re.search(args.only, e["id"])]
    public_probes = [w for w in manifest["std"] if w["class"] == "public"]
    selected_probes = matrix.shard_slice(public_probes, shard) if shard else public_probes

    def current(row, key):
        return row is not None and row["key"] == key

    with log.open("a", encoding="utf-8") as sink:
        def save(table, row):
            table[row["id"]] = row
            sink.write(json.dumps(row, ensure_ascii=False) + "\n")
            sink.flush()

        items = {matrix.input_id(i): i for i in manifest["inputs"]}
        for want in selected_probes:
            if args.only and not re.search(args.only, want["module"]):
                continue
            total, item = total + 1, items[want["input"]]
            key = resume_key(setting, matrix.input_digest(item) + want["operation"])
            if not current(probes.get(want["module"]), key):
                save(probes, {"id": want["module"], "key": key, "probe": probe(want, item, cli, scratch)})
                found = probes[want["module"]]["probe"]
                print(f"{want['module']}: {found['calls']} calls of {want['operation']}", flush=True)
            done += 1
        for entry in todo:
            total += 1
            item, name = entry["item"], matrix.input_id(entry["item"])
            sha = matrix.input_digest(item)
            key = resume_key(setting, sha)
            if current(rows.get(entry["id"]), key) and current(refs.get(name), key):
                done += 1
                continue
            if args.budget and time.monotonic() - start > args.budget:
                continue
            if not current(refs.get(name), key):
                save(refs, {"id": name, "key": key, "reference": reference(item, cli, stage2_exe, scratch)})
            save(rows, {"id": entry["id"], "key": key, "inputSha256": sha, "raw": measure(entry, cli, scratch)})
            done += 1
            status, reason, _ = matrix.evaluate(entry, rows[entry["id"]]["raw"], refs[name]["reference"],
                                                matrix.source_of(item))
            print(f"{entry['id']}: {status}" + (f" ({reason})" if reason else ""), flush=True)
    print(f"{done}/{total} entries measured in {time.monotonic() - start:.0f} s", file=sys.stderr)
    if done < total or args.only:
        return 0 if args.only and done == total else 3
    if shard:
        todo_ids = {e["id"] for e in todo}
        todo_ref_ids = {matrix.input_id(e["item"]) for e in todo}
        todo_probe_mods = {w["module"] for w in selected_probes}
        rows = {k: v for k, v in rows.items() if k in todo_ids}
        refs = {k: v for k, v in refs.items() if k in todo_ref_ids}
        probes = {k: v for k, v in probes.items() if k in todo_probe_mods}
    modes = {r["raw"]["build"]["route"]["stage2"] for r in rows.values()
             if r["raw"].get("build") and r["raw"]["build"].get("route")}
    meta = {"baseSha": args.base_sha, "mergedSha": args.merged_sha, "measuredSha": git("rev-parse", "HEAD"),
            "compilerTree": {d: git("rev-parse", f"HEAD:{d}") for d in ("compiler", "crates")},
            "cliSha256": cli_sha, "harnessSha256": setting["harness"],
            "stage2": {"mode": modes.pop() if len(modes) == 1 else sorted(map(str, modes)),
                       "programObjectEmbedded": embedded, "embeddedSection": section,
                       "standaloneContainsObject": True, **stage2_shas},
            "node": tools[0], "wasmtime": tools[1], "z3": tools[2], "flags": setting["flags"],
            "limitsSeconds": setting["limits"],
            "platform": tool("uname", "-srm")}
    rules = matrix.load(ROOT / matrix.CLASSES)
    dest = getattr(args, "report_out", None) or (
        args.work / f"shard-{shard[0]}-of-{shard[1]}.json" if shard else ROOT / matrix.REPORT
    )
    write_report(assemble(manifest, rows, refs, probes, meta, rules, shard=shard), dest)
    print(f"wrote {dest}", file=sys.stderr)
    return 0
