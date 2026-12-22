"""Measure every entry of the Wasm target matrix (#636). See wasm_matrix.py.

One process runs at a time. Finished entries are kept in results.jsonl under the work directory,
so an interrupted run resumes. An entry is measured again if its input or the compiler changed.
"""

import contextlib
import hashlib
import http.client
import http.server
import json
import os
import re
import shutil
import signal
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

import wasm_matrix as matrix

ROOT = matrix.ROOT
BUILD_LIMIT, RUN_LIMIT = 180, 60
WASI_GRANTS = {"files", "read_root", "create_root", "modify_root", "environment", "clock", "random",
               "network", "dns", "udp", "http"}
WASMTIME = ["-C", "cache=n", "-W",
            "gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608"]
WASMGC_HOST = ROOT / "crates/shiki-cli/src/backend/wasmgc/host.mjs"
# The bundled runner exports the address of the program it interprets (backend/bundle.rs).
RUNNER_MARKERS = [b"SHIKI_BUNDLE"]
VISIBLE = {"SHIKI_MATRIX_VISIBLE": "matrix value", "SHIKI_MODE": "matrix"}
# The way `shiki run --target wasm-gc` starts its host (backend/wasmgc.js).
NODE_RUNNER = """import { Worker, isMainThread, workerData } from "node:worker_threads";
if (isMainThread) {
  new Worker(new URL(import.meta.url), { workerData: process.argv.slice(2), resourceLimits: { stackSizeMb: 256 } })
    .on("error", e => { console.error(e); process.exitCode = 1; })
    .on("exit", code => { process.exitCode ||= code; });
} else {
  const fs = await import("node:fs");
  const [host, path, report] = workerData;
  const { run } = await import(host);
  const result = await run(fs.readFileSync(path), {
    jsStringBuiltins: "auto", allowJsStringPolyfill: true,
    stdout: text => fs.writeSync(1, text), stderr: text => fs.writeSync(2, text),
  });
  if (!result.ok) { fs.writeFileSync(report, JSON.stringify(result.trap)); process.exitCode = 1; }
}
"""


def execute(args, *, cwd, limit, stdin=b"", env=None):
    """Run a command in its own process group, so a timeout leaves nothing behind."""
    full = {k: v for k, v in os.environ.items() if not k.startswith("SHIKI_")}
    full.update(VISIBLE, **(env or {}))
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


def source_text(span):
    """What a span covers, to see whether a refusal points at the operation."""
    try:
        return Path(span["file"]).read_bytes()[span["startByte"]:span["endByte"]].decode("utf-8")[:120]
    except (KeyError, TypeError, OSError, ValueError):
        return ""


def diagnostic(stderr):
    """The last JSON diagnostic of a program or a compiler, reduced to what is compared."""
    for line in reversed(stderr.decode("utf-8", "replace").splitlines()):
        try:
            d = json.loads(line)
        except ValueError:
            continue
        if isinstance(d, dict) and "code" in d:
            span = d.get("span") or {}
            found = {"code": d["code"], "message": d.get("message"), "file": Path(span.get("file") or "").name,
                     "startByte": span.get("startByte"), "endByte": span.get("endByte"), "text": source_text(span)}
            return found
    return None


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
            text = self.source.read_text("utf-8") + "\n" + (root / item["driver"]).read_text("utf-8")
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
        known = {k: v for k, v in item.get("grants", {}).items() if k in WASI_GRANTS}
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

    def flags(self):
        return ["--policy", self.policy] if self.policy else []


def wasi_grants(grants, base):
    """The Wasmtime arguments for a policy (ADR 0312 and 0335)."""
    roots = {k: grants.get(f"{k}_root") for k in ("read", "create", "modify")}
    if "files" in grants:
        roots.update({k: grants["files"]["root"] for k in grants["files"]["allow"]})
    args, fd = [], 3
    for name, path in roots.items():
        if path is not None:
            args += [f"--dir={(base / path).resolve()}::/{name}", f"--env=SHIKI_WASI_{name.upper()}={fd}"]
            fd += 1
    for key in grants.get("environment", []):
        args.append(f"--env=SHIKI_VALUE_{key}=" + ("1" + VISIBLE[key] if key in VISIBLE else "0"))
    args += [f"--env=SHIKI_WASI_{k.upper()}=1" for k in ("clock", "random") if grants.get(k)]
    return args


def wasi_interfaces(artifact, grants):
    """What the host must offer for the component to start. The guest still checks each address, so
    a program without a grant must be refused by its own code (ADR 0337)."""
    data = artifact.read_bytes()
    args = ["-S", "http"] if b"wasi:http/" in data else []
    if b"wasi:sockets/" in data and grants.get("network", grants.get("udp")):
        args += ["-S", "inherit-network"]
    if b"wasi:sockets/ip-name-lookup" in data and grants.get("dns"):
        args += ["-S", "allow-ip-name-lookup"]
    return args


def text_of(data, limit=600):
    text = data.decode("utf-8", "replace")
    return text if len(text) <= limit else text[:limit] + "…"


def masked(item, data):
    """Replace what differs between two correct runs, such as the current time."""
    text = data.decode("utf-8", "replace")
    for pattern, name in item.get("mask", []):
        text = re.sub(pattern, name, text)
    return text.encode() if item.get("mask") else data


def kept(row, item=None):
    """What a report keeps of one execution."""
    row = {**row, "stdout": masked(item or {}, row["stdout"])}
    out = {"exit": row["exit"], "ms": row["ms"], "stdoutSha256": matrix.digest(row["stdout"]),
           "stdout": text_of(row["stdout"]), "diagnostic": diagnostic(row["stderr"])}
    if out["diagnostic"] is None and row["stderr"]:
        out["stderr"] = text_of(row["stderr"])
    out.update({k: row[k] for k in ("timeout", "error") if row.get(k)})
    return out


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


def reference(item, cli, work):
    """The interpreter's behaviour. For a program that must not compile, the checker's."""
    with Stage(item, work) as stage:
        try:
            with peers(item.get("peers", [])):
                if item["mode"] == "http":
                    row = http_reference(item, stage, cli)
                elif item["mode"] == "prove":
                    row = execute([cli, "prove", stage.source, "--format", "json"], cwd=stage.dir, limit=BUILD_LIMIT)
                elif item["category"] == "expected_compile_error":
                    # Stage 0 defines the language. Stage 2 is what is measured.
                    row = execute([cli, "check", stage.source, "--frontend", "stage0", "--format", "json"], cwd=stage.dir, limit=RUN_LIMIT)
                else:
                    row = execute([cli, "run", stage.source, "--format", "json", *stage.flags(),
                                   *(["--stdin"] if "stdin" in item else []), *(["--", *stage.args] if stage.args else [])],
                                  cwd=stage.dir, limit=RUN_LIMIT, stdin=stage.stdin)
        except OSError as e:
            row = {"exit": None, "error": f"peer: {e}", "stdout": b"", "stderr": b"", "ms": 0}
        out = kept(row, item)
        if item["mode"] == "prove" and b"not found on PATH" in row["stdout"]:
            out["error"] = "the solver is not installed"
        golden = (ROOT / item["path"]).with_suffix(".stdout")
        if golden.exists() and golden.read_bytes() != row["stdout"]:
            out["error"] = "the interpreter differs from the recorded .stdout"
        return out


def build(item, target, stage, cli):
    output, trace = stage.dir / "out.wasm", stage.dir / "route.jsonl"
    flags = ["--policy", stage.wasi_policy] if stage.wasi_policy and target.startswith("wasip2") else []
    row = execute([cli, "build", stage.source, "--target", target.split(":")[0], "--pipeline", "auto",
                   "--no-cache", "--format", "json", "-o", output, *flags],
                  cwd=stage.dir, limit=BUILD_LIMIT, env={"SHIKI_PIPELINE_TRACE": str(trace)})
    out = kept(row)
    del out["stdout"], out["stdoutSha256"]
    lines = trace.read_text("utf-8").splitlines() if trace.exists() else []
    if len(lines) > 1:
        out["error"] = f"{len(lines)} route records"
    route = json.loads(lines[0]) if len(lines) == 1 else None
    if route:
        route = {k: route.get(k) for k in ("requestedPipeline", "actualRoute", "reason", "frontend", "stage2",
                                          "feature", "line", "column", "events")}
    data = output.read_bytes() if output.exists() else None
    out.update(route=route, sha256=matrix.digest(data) if data else None, bytes=len(data) if data else None,
               bundled=any(m in data for m in RUNNER_MARKERS) if data else None)
    return out, output


def run_wasmgc(item, stage, artifact):
    runner, report = stage.dir / "run.mjs", stage.dir / "trap.json"
    runner.write_text(NODE_RUNNER, encoding="utf-8")
    row = execute(["node", runner, WASMGC_HOST.as_uri(), artifact, report], cwd=stage.dir, limit=RUN_LIMIT,
                  stdin=stage.stdin)
    out = kept(row, item)
    if report.exists() and (sites := json.loads(report.read_text("utf-8"))):
        _, _, start, end, code, message = sites[0]
        out["diagnostic"] = {"code": code, "message": message, "file": None, "startByte": start, "endByte": end}
    return out


def run_wasi(item, stage, artifact):
    return kept(execute(
        ["wasmtime", "run", *WASMTIME, "--env=SHIKI_DIAGNOSTIC_FORMAT=json",
         *wasi_grants(item.get("grants", {}), stage.dir), *wasi_interfaces(artifact, item.get("grants", {})), artifact, *stage.args],
        cwd=stage.dir, limit=RUN_LIMIT, stdin=stage.stdin), item)


def run_http(item, stage, artifact):
    grants = item.get("grants", {})
    extra = ["-S", "cli,inherit-network"] if grants.get("network") else ["-S", "cli=n"]
    log = stage.dir / "serve.log"
    lines, start = [], time.monotonic()
    with log.open("wb") as sink:
        try:
            p = subprocess.Popen(["wasmtime", "serve", "--addr", "127.0.0.1:0", *WASMTIME, *extra, str(artifact)],
                                 cwd=stage.dir, stdout=sink, stderr=sink, start_new_session=True)
        except OSError as e:
            return {"exit": None, "error": str(e), "ms": 0}
    out = {"exit": 0}
    try:
        address = None
        while address is None and time.monotonic() - start < RUN_LIMIT and p.poll() is None:
            m = re.search(r"Serving HTTP on http://([\d.:]+)", log.read_text("utf-8", "replace"))
            address = m and m[1]
            time.sleep(0.02)
        if address is None:
            out.update(exit=p.poll(), stderr=text_of(log.read_bytes()), stdout="", stdoutSha256=matrix.digest(b""))
            out["timeout" if p.poll() is None else "error"] = True if p.poll() is None else "the server did not start"
            return out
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
    data = ("\n".join(lines) + "\n").encode() if lines else b""
    out.update(ms=round((time.monotonic() - start) * 1000), stdout=text_of(data), stdoutSha256=matrix.digest(data),
               diagnostic=None)
    return out


# --- Evaluation --------------------------------------------------------------------------------------


def same_diagnostic(got, want, message=True):
    if got is None or want is None:
        return got is want
    if got.get("file") and want.get("file") and got["file"] != want["file"]:
        return False
    return all(got.get(k) == want.get(k) for k in ("code", "startByte", "endByte", *(["message"] if message else [])))


def evaluate(entry, raw, ref):
    """(status, reason, comparison) from what was observed. Pure, so the negative tests can call it."""
    item, kind = entry["item"], entry["category"]
    made, ran = raw.get("build"), raw.get("run")
    if kind == "proof_only":
        if ref.get("timeout"):
            return "timeout", "prove: time limit", None
        if ref.get("error"):
            return "env_error", ref["error"], None
        code = (ref.get("diagnostic") or {}).get("code")
        want = item.get("proof", "verified")
        ok = (ref["exit"] == 0) == (want == "verified") and f'"status":"{want}"' in ref["stdout"]
        return ("pass" if ok else "mismatch"), (None if ok else f"prove: not {want}, status {ref['exit']}, {code}"), {"proof": ok}
    if made is None:
        return "env_error", "the entry was not built", None
    if made.get("timeout"):
        return "timeout", "build: time limit", None
    if made.get("error"):
        return "env_error", f"build: {made['error']}", None
    route, diag = made.get("route"), made.get("diagnostic")
    if kind == "expected_compile_error":
        if ref.get("timeout") or ref.get("error"):
            return "env_error", f"check: {ref.get('error') or 'time limit'}", None
        if (ref.get("diagnostic") or {}).get("code") != item["diagnostic"]:
            return "env_error", "check: unexpected reference diagnostic", None
        if diag is None and made["exit"] == 0:
            return "mismatch", f"compile error: {item['diagnostic']} was not reported", {"diagnostic": False}
        same = same_diagnostic(diag, ref.get("diagnostic")) and bool(diag) and diag["code"] == item["diagnostic"]
        clean = made["exit"] != 0 and not made.get("sha256")
        why = None if same and clean else "compile error: " + (
            "the build left an artifact" if made.get("sha256") else
            f"{diag and diag['code']} for {item['diagnostic']}" if not diag or diag["code"] != item["diagnostic"] else
            f"the position of {diag['code']} differs" if not same_diagnostic(diag, ref["diagnostic"], message=False) else
            f"the message of {diag['code']} differs")
        return ("pass" if why is None else "mismatch"), why, {"diagnostic": same}
    if kind == "intentional_unsupported":
        want, operation = (entry["unsupported"][k] for k in ("expected_diagnostic", "operation"))
        located = bool(diag) and (diag.get("endByte") or 0) > (diag.get("startByte") or 0)
        text = f"{diag['code']}: {diag['message']}" if diag else ""
        named = any(name in f"{text} {(diag or {}).get('text')}".replace('"', "")
                    for name in operation.replace('"', "").split(", "))
        if made["exit"] != 0 and not made.get("sha256") and located and want in text and named:
            return "pass", None, {"diagnostic": True}
        if made.get("sha256"):
            state = matrix.route_status(route)
            return ("legacy_fallback" if made.get("bundled") or state == "legacy_fallback" else "mismatch",
                    "intended refusal: an artifact was published", {"diagnostic": False})
        return "mismatch", "intended refusal: " + (
            f"got {text[:160]!r}" if want not in text else "no source position" if not located else
            f"stopped before the operation: {diag['message'][:160]}"), {"diagnostic": False}
    # Required programs. The route comes first: matching output never hides a fallback.
    first = first_rejection(route)
    if route is None and made["exit"] not in (0, None) and diag:
        return "gap", f"{diag['code']}: {diag['message']}", None
    state = matrix.route_status(route)
    if state is None and made.get("bundled"):
        state = "legacy_fallback"
    if state is not None:
        return state, first or (diag and f"{diag['code']}: {diag['message']}") or f"route: {state}", None
    if made["exit"] != 0 or not made.get("sha256"):
        return "gap", first or "build failed after its route was recorded", None
    if ref.get("timeout"):
        return "env_error", "reference: time limit", None
    if ref.get("error") or ref.get("exit") is None:
        return "env_error", f"reference: {ref.get('error')}", None
    want_ok = kind == "required_ok"
    if (ref["exit"] == 0) != want_ok or (not want_ok and (ref.get("diagnostic") or {}).get("code") != item["diagnostic"]):
        return "env_error", "reference: unexpected interpreter result", None
    if ran is None:
        return "env_error", "the artifact was not executed", None
    if ran.get("timeout"):
        return "timeout", "run: time limit", None
    if ran.get("exit") is None and ran.get("error"):
        return "env_error", f"run: {ran['error']}", None
    stderr = ran.get("stderr", "")
    if re.search(r"failed to (compile|parse)|CompileError|invalid (wasm|component)|LinkError|unknown import"
                 r"|matching implementation was not found|failed to instantiate", stderr):
        return "invalid_artifact", "engine: " + engine_error(stderr), None
    compare = {"stdout": ran["stdoutSha256"] == ref["stdoutSha256"],
               "exit": (ran["exit"] == 0) == (ref["exit"] == 0),
               "diagnostic": same_diagnostic(ran.get("diagnostic"), ref.get("diagnostic"))}
    if all(compare.values()) and not (want_ok and stderr):
        return "pass", None, compare
    got = ran.get("diagnostic")
    if not compare["exit"] and got is None and stderr:
        why = "engine trap: " + engine_error(stderr)
    elif not compare["exit"]:
        why = f"exit {ran['exit']}, " + (f"{got['code']}: {got['message']}" if got else "no diagnostic")
    elif not compare["stdout"]:
        why = "stdout differs"
    elif not compare["diagnostic"]:
        want = ref.get("diagnostic")
        part = ("code" if not (got and want) or got["code"] != want["code"] else
                "message" if same_diagnostic(got, want, message=False) else "position")
        why = f"diagnostic {part} differs"
        if part == "message":
            why += f": {got['message'][:80]!r} for {want['message'][:80]!r}"
    else:
        why = "stderr differs"
    return "mismatch", "run: " + why, compare


def engine_error(text):
    lines = [s.strip() for s in text.splitlines() if s.strip()]
    for line in lines:
        if re.search(r"wasm trap|Error:|CompileError|unknown import|not found|exhausted", line):
            return line[:200]
    return lines[0][:200] if lines else "no message"


def first_rejection(route):
    for event in (route or {}).get("events") or []:
        if isinstance(event.get("feature"), str):
            return event["feature"]
    return (route or {}).get("feature")


# --- Driver --------------------------------------------------------------------------------------------


def measure(entry, cli, work):
    item, raw = entry["item"], {}
    if item["mode"] == "prove":
        return raw
    with Stage(item, work) as stage:
        raw["build"], artifact = build(item, entry["target"], stage, cli)
        made = raw["build"]
        if entry["category"] in ("required_ok", "required_runtime_error") and made.get("sha256") \
                and not made["bundled"] and matrix.route_status(made["route"]) is None:
            try:
                with peers(item.get("peers", [])):
                    raw["run"] = {"wasm-gc": lambda: run_wasmgc(item, stage, artifact),
                                  "wasip2:http": lambda: run_http(item, stage, artifact)}.get(
                        entry["target"], lambda: run_wasi(item, stage, artifact))()
            except OSError as e:
                raw["run"] = {"exit": None, "error": f"peer: {e}"}
    return raw


def tool(*args):
    try:
        return subprocess.check_output(args, text=True, stderr=subprocess.STDOUT).splitlines()[0].strip()
    except (OSError, subprocess.CalledProcessError, IndexError):
        return None


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def classify(reason, rules):
    for rule in rules:
        if re.search(rule["pattern"], reason):
            return rule["id"]
    return "unassigned"


def portable(value, work):
    """A record without the directories of the machine that measured it."""
    text = json.dumps(value, ensure_ascii=False)
    text = re.sub(re.escape(str(work)) + r"/tmp/\w+/", "", text)
    return json.loads(text.replace(f"{ROOT}/", "").replace(str(Path.home()), "~"))


def assemble(manifest, rows, refs, meta, rules):
    results = []
    for entry in matrix.entries(manifest):
        row = rows.get(entry["id"])
        if row is None:
            continue  # check_report names each missing measurement.
        ref = refs[matrix.input_id(entry["item"])]["reference"]
        status, reason, compare = evaluate(entry, row["raw"], ref)
        made = dict(row["raw"].get("build") or {})
        out = {"id": entry["id"], "input": entry["input"], "target": entry["target"], "mode": entry["mode"],
               "category": entry["category"], "grants": entry["grants"], "status": status, "reason": reason,
               "class": None if status == "pass" else classify(reason, rules), "comparison": compare,
               "inputSha256": row["inputSha256"], "build": made or None, "run": row["raw"].get("run")}
        results.append(out)
    used = {r["class"] for r in results if r["class"]}
    classes = {r["id"]: {k: r[k] for k in ("title", "owner", "reproduction")} for r in rules if r["id"] in used}
    return {"schemaVersion": 1, "environment": meta, "classes": classes,
            "references": {k: v["reference"] for k, v in sorted(refs.items())}, "results": results}


def write_report(report, path):
    """One line per result, so that a later change has a readable diff."""
    def line(value):
        return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    parts = ['{"schemaVersion":1,', f'"environment":{json.dumps(report["environment"], indent=1, sort_keys=True)},',
             '"classes":{', ",\n".join(f"{json.dumps(k)}:{line(v)}" for k, v in sorted(report["classes"].items())),
             '},"references":{', ",\n".join(f"{json.dumps(k)}:{line(v)}" for k, v in report["references"].items()),
             '},"results":[', ",\n".join(line(r) for r in report["results"]), "]}"]
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\n".join(parts) + "\n", encoding="utf-8")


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
    cli_sha = hashlib.sha256(cli.read_bytes()).hexdigest()
    tools = [tool("node", "--version"), tool("wasmtime", "--version"), tool("z3", "--version")]
    log = args.work / "results.jsonl"
    rows, refs = {}, {}
    if log.exists():
        for text in log.read_text("utf-8").splitlines():
            row = json.loads(text)
            (refs if "reference" in row else rows)[row["id"]] = row
    start, done, total = time.monotonic(), 0, 0
    todo = [e for e in matrix.entries(manifest) if not args.only or re.search(args.only, e["id"])]

    def current(row, key):
        return row is not None and row["key"] == key

    with log.open("a", encoding="utf-8") as sink:
        def save(table, row):
            table[row["id"]] = row
            sink.write(json.dumps(row, ensure_ascii=False) + "\n")
            sink.flush()

        for entry in todo:
            total += 1
            item, name = entry["item"], matrix.input_id(entry["item"])
            sha = matrix.input_digest(item)
            key = matrix.digest(json.dumps([cli_sha, tools, sha]).encode())
            if current(rows.get(entry["id"]), key) and current(refs.get(name), key):
                done += 1
                continue
            if args.budget and time.monotonic() - start > args.budget:
                continue
            if not current(refs.get(name), key):
                save(refs, {"id": name, "key": key, "reference": reference(item, cli, scratch)})
            save(rows, {"id": entry["id"], "key": key, "inputSha256": sha, "raw": measure(entry, cli, scratch)})
            done += 1
            status, reason, _ = evaluate(entry, rows[entry["id"]]["raw"], refs[name]["reference"])
            print(f"{entry['id']}: {status}" + (f" ({reason})" if reason else ""), flush=True)
    print(f"{done}/{total} entries measured in {time.monotonic() - start:.0f} s", file=sys.stderr)
    if done < total or args.only:
        return 0 if args.only and done == total else 3
    traces = [r["raw"]["build"].get("route") for r in rows.values() if r["raw"].get("build")]
    meta = {"baseSha": args.base_sha, "mergedSha": args.merged_sha, "measuredSha": git("rev-parse", "HEAD"),
            "compilerTree": {d: git("rev-parse", f"HEAD:{d}") for d in ("compiler", "crates")},
            "cliSha256": cli_sha, "stage2Sha256": args.stage2_sha256,
            "stage2": next((t["stage2"] for t in traces if t), None),
            "node": tools[0], "wasmtime": tools[1], "z3": tools[2],
            "flags": {"wasmtime": WASMTIME, "node": ["Worker resourceLimits.stackSizeMb=256"],
                      "build": ["--pipeline", "auto", "--no-cache", "--format", "json"]},
            "limitsSeconds": {"build": BUILD_LIMIT, "run": RUN_LIMIT},
            "platform": tool("uname", "-srm")}
    rules = matrix.load(ROOT / matrix.MATRIX / "classes.json")
    write_report(portable(assemble(manifest, rows, refs, meta, rules), args.work.resolve()), ROOT / matrix.REPORT)
    print(f"wrote {matrix.REPORT}", file=sys.stderr)
    return 0
