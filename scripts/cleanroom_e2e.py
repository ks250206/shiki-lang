"""Exercise the shipped CLI outside the checkout. See ADR 0315."""
import argparse
import hashlib
import io
import json
import os
import re
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import threading
import time
import zipfile

ROOT = Path(__file__).resolve().parents[1]
RUST = ("cargo", "rustc", "rustup")
WINDOWS = os.name == "nt"
EXE = "shiki.exe" if WINDOWS else "shiki"
TOOLS = ("clang", "clang++", "node", "wasmtime", "cl", "lld-link", "cmd", "powershell") if WINDOWS else """
         cc gcc clang clang++ as ld ar codesign xcrun node wasmtime sh env uname rm cp mkdir
         dsymutil strip install_name_tool ranlib lipo bash""".split()
WASI = """
const { WASI } = require('node:wasi');
const wasi = new WASI({version:'preview1', args:['app.wasm'], env:{}});
const mod = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
process.exitCode = wasi.start(new WebAssembly.Instance(mod, wasi.getImportObject()));
"""
GC = "new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]))"
PROVIDERS = """ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
fd7adb152c05ef80dccf50a1fa4c05d5a3ec6da95575fc312ae7c5d091836351
true
true
true
42
x#y#
true
true
137
1577836800000
2020-01-01T00:00:00Z
99999999999999999999
1.25
"""
TYPED = '''{"sample":42}
42
42
42
42
2024-02-29 00:00
true
'''


def require(ok, message):
    if not ok:
        raise ValueError(message)


def rust_free(directory):
    return not any((directory / (name + suffix)).exists()
                   for name in RUST for suffix in ("", ".exe", ".cmd", ".bat", ".com"))


def environment(work):
    # Keep SDK discovery, never inherit SHIKI_*, Rust overrides or user caches.
    env = {k: v for k, v in os.environ.items() if k.upper() in {
        "SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT", "PROGRAMFILES", "PROGRAMFILES(X86)",
        "PROGRAMDATA", "INCLUDE", "LIB", "LIBPATH", "VCTOOLSINSTALLDIR", "VSINSTALLDIR",
        "WINDOWSSDKDIR", "WINDOWSSDKVERSION", "SDKROOT", "DEVELOPER_DIR", "MACOSX_DEPLOYMENT_TARGET",
    }}
    env.update({k: str(work) for k in ("HOME", "USERPROFILE", "TMPDIR", "TEMP", "TMP",
                                      "LOCALAPPDATA", "APPDATA", "XDG_CACHE_HOME")})
    env.update(SHIKI_CACHE_DIR=str(work / "cache"), RUSTC="/nonexistent/rustc", CARGO="/nonexistent/cargo",
               RUSTUP_HOME="/nonexistent/rustup", CARGO_HOME="/nonexistent/cargo",
               CARGO_NET_OFFLINE="true", SHIKI_OFFLINE="1", LANG="C.UTF-8")
    for key in ("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"):
        env[key] = env[key.lower()] = "" if key == "NO_PROXY" else "http://127.0.0.1:1"
    private = work / "bin"
    private.mkdir()
    paths = [private]
    for name in TOOLS:
        tool = shutil.which(name + (".exe" if WINDOWS else ""))
        if not tool:
            continue
        src = Path(tool).absolute()
        if name == "node" and src.resolve().stem in {"vp", "volta", "asdf", "mise"}:
            # Version-manager proxies may download Node into the empty HOME.
            src = next((p for d in os.get_exec_path() if (p := Path(d) / src.name).is_file()
                        and p.resolve().stem == "node"), src)
        if WINDOWS:
            # Keep DLLs and the LLVM resource directory beside the original tool.
            if rust_free(src.parent):
                if src.parent not in paths:
                    paths.append(src.parent)
            else:
                shutil.copy2(src, private / src.name)
        else:
            (private / name).symlink_to(src)
    env["PATH"] = os.pathsep.join(map(str, paths))
    require(all(rust_free(p) for p in paths), "Rust on cleanroom PATH")
    for name in RUST:
        require(shutil.which(name, path=env["PATH"]) is None, f"found {name}")
    return env


def unpack(path, work, target, revision=None):
    version = json.loads((ROOT / "capabilities.json").read_bytes())["version"]
    with zipfile.ZipFile(path) as archive:
        prefix = path.stem + "/"
        manifest = json.loads(archive.read(prefix + "manifest.json"))
        require(manifest["version"] == version, "wrong release")
        require(not target or manifest["target"] == target, "wrong target")
        require(not revision or manifest.get("revision") == revision, "wrong revision")
        files = manifest["files"]
        require(sorted(archive.namelist()) == sorted(prefix + f for f in [*files, "manifest.json"]),
                "unexpected ZIP contents")
        for name, digest in files.items():
            require("\\" not in name and ":" not in name and
                    all(p not in ("", ".", "..") for p in name.split("/")), "unsafe ZIP member")
            require(hashlib.sha256(archive.read(prefix + name)).hexdigest() == digest, name)
        archive.extractall(work)
        cli = work / path.stem / EXE
        require(archive.getinfo(prefix + EXE).external_attr >> 16 & 0o111, "missing execute bit")
        cli.chmod(0o755)
    return cli, version


def frame(message):
    body = json.dumps(dict(jsonrpc="2.0", **message)).encode()
    return f"Content-Length: {len(body)}\r\n\r\n".encode() + body


LSP_URI = "untitled:cleanroom.shiki"


def read_lsp(stream):
    header = stream.readline()
    require(header.lower().startswith(b"content-length:"), "missing LSP frame")
    size = int(header.split(b":", 1)[1])
    require(size > 0 and stream.readline() == b"\r\n", "invalid LSP header")
    data = stream.read(size)
    require(len(data) == size, "invalid LSP frame")
    return json.loads(data)


def verify_lsp(data):
    stream = io.BytesIO(data)
    replies = []
    while stream.tell() < len(data):
        replies.append(read_lsp(stream))
    verify_lsp_replies(replies)


def verify_lsp_replies(replies):
    results = {}
    published = False
    for msg in replies:
        if "result" in msg:
            results[msg["id"]] = msg["result"]
        if msg.get("method") == "textDocument/publishDiagnostics":
            params = msg["params"]
            require(params["uri"] == LSP_URI and params["version"] == 1
                    and any(d["code"] == "SHK-T001" for d in params["diagnostics"]),
                    f"unexpected LSP diagnostics: {params}")
            published = True
    caps = results[1]["capabilities"]
    for name in ("hover", "definition", "completion", "documentFormatting"):
        require(caps.get(name + "Provider") not in (None, False), name)
    require(published, "missing LSP diagnostics")
    require(results[2] is None, "shutdown failed")


def check_lsp(cli, work, env):
    messages = [
        dict(id=1, method="initialize", params={"capabilities": {}}),
        dict(method="initialized", params={}),
        dict(method="textDocument/didOpen", params=dict(textDocument=dict(
            uri=LSP_URI, languageId="shiki", version=1, text="fn main() { let x: Int = true }"))),
    ]
    # Keep stdin open until the packaged worker has actually answered.
    with subprocess.Popen([cli, "lsp", "--stdio"], cwd=work, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        watchdog = threading.Timer(30, child.kill)
        watchdog.start()
        try:
            child.stdin.write(b"".join(map(frame, messages)))
            child.stdin.flush()
            replies = []
            while True:
                msg = read_lsp(child.stdout)
                replies.append(msg)
                require(msg.get("method") != "window/logMessage", f"LSP worker failed: {msg}")
                if msg.get("method") == "textDocument/publishDiagnostics":
                    break
            child.stdin.write(frame(dict(id=2, method="shutdown")) + frame(dict(method="exit")))
            child.stdin.close()
            replies.append(read_lsp(child.stdout))
            require(child.wait() == 0, "LSP failed")
            verify_lsp_replies(replies)
        finally:
            watchdog.cancel()
            if child.poll() is None:
                child.kill()


def verify_calendar_dispatch(work, cli, run):
    source = work / "calendar.shiki"
    source.write_text(
        'import std.time\nfn main() effects { Console } { println(time.parse("2020-01-01T00:00:00Z").unwrap().millis) }\n',
        encoding="utf-8")
    artifacts = work / "calendar-artifacts"
    run(cli, "build", source, "--target", "native", "--save-temps", artifacts,
        "-o", work / "calendar.exe")
    runtime = (artifacts / "runtime.c").read_text(encoding="utf-8")
    domains = set(re.findall(r"shiki_provider_v1_packet_(\w+)", runtime))
    require(domains == {"calendar"}, f"unexpected std.time provider dispatch: {sorted(domains)}")


def verify_package_tests(work, cli, run):
    dep = work / "pkg-dep"
    (dep / "src").mkdir(parents=True)
    (dep / "tests").mkdir(parents=True)
    (dep / "shiki.toml").write_text(
        '[package]\nname = "pkg-dep"\nversion = "0.1.0"\nedition = "2026"\n\n[dependencies]\n',
        encoding="utf-8")
    (dep / "src" / "helper.shiki").write_text(
        "pub fn bias() -> Int { 7 }\n", encoding="utf-8")
    (dep / "src" / "lib.shiki").write_text(
        "import helper\n\npub fn add_bias(n: Int) -> Int { n + helper.bias() }\n", encoding="utf-8")
    (dep / "tests" / "ignored.shiki").write_text(
        "@test fn must_not_run() { assert false }\n", encoding="utf-8")

    pkg = work / "pkg-e2e"
    (pkg / "src").mkdir(parents=True)
    (pkg / "tests" / "a").mkdir(parents=True)
    (pkg / "tests" / "nested").mkdir(parents=True)
    (pkg / "shiki.toml").write_text(
        '[package]\nname = "pkg-e2e"\nversion = "0.1.0"\nedition = "2026"\n\n[dependencies]\npkg_dep = { path = "../pkg-dep" }\n',
        encoding="utf-8")
    (pkg / "src" / "helper.shiki").write_text(
        "pub fn bias() -> Int { 100 }\n", encoding="utf-8")
    (pkg / "src" / "lib.shiki").write_text(
        "pub fn double(n: Int) -> Int { n * 2 }\n\n@test fn doubles() { assert double(21) == 42 }\n",
        encoding="utf-8")
    (pkg / "tests" / "a" / "b.shiki").write_text(
        "import pkg_e2e\n\n@test fn nested_first() { assert pkg_e2e.double(1) == 2 }\n",
        encoding="utf-8")
    (pkg / "tests" / "a.shiki").write_text(
        "import pkg_e2e\n\n@test fn flat_second() { assert pkg_e2e.double(2) == 4 }\n",
        encoding="utf-8")
    (pkg / "tests" / "integ.shiki").write_text(
        "import pkg_e2e\nimport pkg_e2e.helper as h\nimport pkg_dep\n\n@test fn doubles_twice() { assert pkg_e2e.double(pkg_e2e.double(2)) + h.bias() + pkg_dep.add_bias(3) == 118 }\n",
        encoding="utf-8")
    (pkg / "tests" / "lib.shiki").write_text(
        "import pkg_e2e\n\n@test fn root_case() { assert pkg_e2e.double(5) == 10 }\n",
        encoding="utf-8")
    deep = pkg / "tests" / "nested" / "deep.shiki"
    valid_deep = "import pkg_e2e as p\n\n@test fn deep_ok() { assert p.double(3) == 6 }\n"
    deep.write_text(valid_deep, encoding="utf-8")
    run(cli, "check", pkg)
    expected = [
        "lib.doubles",
        "tests.a.b.nested_first",
        "tests.a.flat_second",
        "tests.integ.doubles_twice",
        "tests.root_case",
        "tests.nested.deep.deep_ok",
    ]
    direct = json.loads(run(cli, "test", pkg, "--format=json").stdout)
    require(direct["passed"] == 6 and [t["name"] for t in direct["tests"]] == expected,
            f"unexpected cleanroom package test summary: {direct}")
    junit = json.loads(run(cli, "test", pkg, "--junit", pkg / "report.xml", "--format=json").stdout)
    require(junit["passed"] == 6 and [t["name"] for t in junit["tests"]] == expected,
            f"unexpected cleanroom junit package test summary: {junit}")
    # Direct failure must populate the failed-test record for immediate `--failed`.
    deep.write_text("import pkg_e2e as p\n\n@test fn deep_ok() { assert p.double(3) == 7 }\n",
                    encoding="utf-8")
    fail_lines = [json.loads(line) for line in run(cli, "test", pkg, "--format=json", fails=True).stdout.splitlines() if line]
    require(fail_lines[-1]["failed"] == 1 and fail_lines[-1]["failures"] == ["tests.nested.deep.deep_ok"],
            f"unexpected direct failure summary: {fail_lines}")
    rerun_lines = [json.loads(line) for line in run(cli, "test", pkg, "--failed", "--format=json", fails=True).stdout.splitlines() if line]
    require(rerun_lines[-1]["failed"] == 1 and rerun_lines[-1]["skipped"] == 5 and rerun_lines[-1]["failures"] == ["tests.nested.deep.deep_ok"],
            f"unexpected --failed rerun summary: {rerun_lines}")
    deep.write_text(valid_deep, encoding="utf-8")
    run(cli, "test", pkg, "--format=json")
    cleared = json.loads(run(cli, "test", pkg, "--failed", "--format=json").stdout)
    require(cleared["passed"] == 0 and cleared["skipped"] == 6,
            f"expected cleared --failed record: {cleared}")
    deep.write_text('fn bad() -> Int { "nope" }\n', encoding="utf-8")
    require(b"SHK-T001" in run(cli, "check", pkg, fails=True).stderr,
            "cleanroom shiki check did not catch type error in tests/")


def gpu_result(result, expected, disabled=False):
    if result.returncode == 0:
        require(not disabled, "GPU ran despite disabled adapter")
        require(result.stdout.replace(b"\r\n", b"\n") == expected, f"GPU output: {result.stdout!r}")
        return True
    require(result.returncode == 1 and not result.stdout,
            f"GPU execution failed: {result.returncode} {result.stdout!r} {result.stderr!r}")
    diagnostic = json.loads(result.stderr)
    message = diagnostic.get("message", "")
    require(diagnostic.get("code") == "SHK-B002" and message.startswith("no compatible WebGPU adapter:")
            and (not disabled or message.endswith(": disabled")), f"unexpected GPU error: {diagnostic}")
    return False


def verify_gpu(work, cli, env):
    # Use the packaged gradient example to cover matmul, elementwise,
    # reductions and both reverse products in the same device session.
    source = work / "model.shiki"
    shutil.copyfile(cli.parent / "examples/tensor_grad.shiki", source)
    binary = work / ("gpu model.exe" if WINDOWS else "gpu model")

    def call(*args, disabled=False):
        settings = dict(env, SHIKI_DISABLE_GPU_ADAPTER="1") if disabled else env
        return subprocess.run(args, cwd=work, env=settings, capture_output=True, timeout=180)

    cpu = call(cli, "run", source, "--target", "interpreter")
    expected = cpu.stdout.replace(b"\r\n", b"\n")
    require(cpu.returncode == 0 and expected.startswith(b"112.75\n"), f"GPU reference: {cpu}")
    built = call(cli, "build", source, "--target", "gpu", "-o", binary, disabled=True)
    require(built.returncode == 0 and binary.is_file(), f"offline GPU build: {built}")
    with binary.open("rb") as f:
        magic = f.read(4)
    require(magic in (b"\x7fELF", b"\xcf\xfa\xed\xfe") or magic.startswith(b"MZ"),
            f"not a native GPU executable: {magic}")
    available = gpu_result(call(cli, "run", source, "--target", "gpu", "--format", "json"), expected)
    source.unlink()
    gpu_result(call(binary, "--format=json", disabled=True), expected, disabled=True)
    actual = gpu_result(call(binary, "--format=json"), expected)
    require(actual == available, "CLI and standalone adapter availability differ")
    if actual:
        science = call(cli, "science", "--target", "gpu", "--format", "json")
        require(science.returncode == 0, f"GPU science: {science}")
        report = json.loads(science.stdout)
        require(report["passed"] and report["backend"] == "gpu", f"GPU science: {report}")
        print(f"GPU native {magic.hex()} on {report['device']}: CPU match, forced SHK-B002", flush=True)
    else:
        require(os.environ.get("SHIKI_REQUIRE_GPU") != "1", "GPU adapter required")
        print("GPU native: adapter unavailable, verified SHK-B002", flush=True)


def unlink_after_exit(path, attempts=5, delay=0.2):
    """Remove an executable that has just exited. On Windows, a virus scan can
    keep the file open for a moment (WinError 32), so try again a few times."""
    for left in reversed(range(attempts)):
        try:
            path.unlink(missing_ok=True)
            return
        except PermissionError:
            if not WINDOWS or not left:
                raise
            time.sleep(delay)


def verify_offline_isolation(env, node, work=None):
    """When SHIKI_OFFLINE_VERIFY=1, assert outbound non-loopback TCP fails for Python, Node, and dynamic binaries."""
    if os.environ.get("SHIKI_OFFLINE_VERIFY") != "1":
        return
    try:
        sock = socket.create_connection(("1.1.1.1", 443), timeout=2.0)
    except OSError:
        pass
    else:
        sock.close()
        raise ValueError("offline isolation breach: Python opened an outbound connection to 1.1.1.1:443")

    probe = (
        "const net = require('node:net');"
        "const s = net.connect({host:'1.1.1.1', port:443});"
        "const t = setTimeout(() => { s.destroy(); process.exit(2); }, 2000);"
        "s.on('connect', () => { clearTimeout(t); s.destroy(); process.exit(0); });"
        "s.on('error', () => { clearTimeout(t); process.exit(3); });"
    )
    result = subprocess.run([node, "-e", probe], env=env, capture_output=True, timeout=10)
    require(result.returncode != 0, "offline isolation breach: Node opened an outbound connection to 1.1.1.1:443")

    if work is not None:
        dynamic_probe = Path(work) / ("dynamic-offline-probe.exe" if WINDOWS else "dynamic-offline-probe")
        shutil.copy2(Path(node).resolve(), dynamic_probe)
        try:
            dynamic_probe.chmod(0o755)
            dyn_result = subprocess.run([dynamic_probe, "-e", probe], env=env, capture_output=True, timeout=10)
            require(
                dyn_result.returncode != 0,
                "offline isolation breach: dynamically created executable opened an outbound connection to 1.1.1.1:443",
            )
        finally:
            unlink_after_exit(dynamic_probe)


def exercise(work, cli, version, revision=None):
    env = environment(work)

    def run(*args, stdin=b"", fails=False):
        result = subprocess.run(args, cwd=work, env=env, input=stdin, capture_output=True, timeout=180)
        require((result.returncode != 0) == fails,
                f"{args} exited {result.returncode}: {result.stdout!r} {result.stderr!r}")
        return result

    def expect(expected, *args):
        actual = run(*args).stdout.decode().replace("\r\n", "\n")
        require(actual == expected, f"{args}: expected {expected!r}, got {actual!r}")

    expect(f"shiki {version}\n", cli, "--version")
    abi = json.loads(run(cli, "abi").stdout)
    manifest = json.loads((cli.parent / "manifest.json").read_bytes())
    require(abi["primaryPipeline"] == "stage2" and abi["targets"]["native"] == manifest["target"],
            "wrong embedded compiler")
    expected_revision = revision or manifest.get("revision")
    version_meta = json.loads(run(cli, "--version", "--json").stdout)
    require(
        version_meta["version"] == version
        and version_meta["stage2Embedded"] is True
        and version_meta["primaryPipeline"] == "stage2"
        and version_meta["target"] == manifest["target"]
        and (not expected_revision or version_meta["commit"] == expected_revision),
        f"wrong version metadata: {version_meta}",
    )
    verbose_text = run(cli, "--version", "--verbose").stdout.decode().replace("\r\n", "\n")
    require(
        verbose_text.startswith(f"shiki {version}\n")
        and "stage2-embedded: true\n" in verbose_text
        and "primary-pipeline: stage2\n" in verbose_text,
        f"wrong verbose version: {verbose_text!r}",
    )
    doctor = json.loads(run(cli, "doctor", "--format=json").stdout)
    require(
        doctor["version"] == version
        and doctor["stage2Embedded"] is True
        and doctor["primaryPipeline"] == "stage2"
        and not doctor.get("warnings"),
        f"unexpected doctor output: {doctor}",
    )
    wasmtime_row = next((t for t in doctor["environment"] if t["name"] == "wasmtime"), None)
    require(wasmtime_row is not None and wasmtime_row["status"] == "found",
            f"expected Wasmtime >= 51 in cleanroom: {wasmtime_row}")
    inventory = json.loads((cli.parent / "dependencies.json").read_bytes())
    notices = (cli.parent / "THIRD-PARTY.txt").read_text(encoding="utf-8")
    for name in ("providers", "host_providers", "gpu"):
        archive = f"shiki_{name}.lib" if WINDOWS else f"libshiki_{name}.a"
        path = cli.parent / "lib" / "shiki" / manifest["target"] / archive
        with path.open("rb") as f:
            require(f.read(8) == b"!<arch>\n", f"invalid archive: {path}")
    require({"ruzstd", "wgpu", "wgpu-hal", "naga"} <= {dep["name"] for dep in inventory},
            "missing compression or GPU dependency")
    for dep in inventory:
        label = f"=== {dep['name']} {dep['version']} ("
        require(label in notices, f"missing notice for {label}")
    sample = work / "main.shiki"
    source = "fn main() effects { Console } { println(40 + 2) }"
    sample.write_text(source, encoding="utf-8")
    run(cli, "check", sample)
    bad = work / "invalid.shiki"
    bad.write_text("fn main() { let x: Int = true }", encoding="utf-8")
    require(b"SHK-T001" in run(cli, "check", bad, fails=True).stderr, "wrong diagnostic")
    run(cli, "fmt", sample)
    require(sample.read_text(encoding="utf-8") != source, "formatter did not edit source")
    run(cli, "fmt", "--check", sample)
    suite = work / "suite.shiki"
    suite.write_text("@test fn works() { assert true }\n@bench fn add() { assert 1 + 1 == 2 }\n", encoding="utf-8")
    summary = json.loads(run(cli, "test", suite, "--format=json").stdout)
    require(summary["passed"] >= 1, summary)
    verify_package_tests(work, cli, run)
    report = json.loads(run(cli, "bench", suite, "--iterations", "10", "--format=json").stdout)
    require(any(b["name"] == "add" and b["samples"] > 0 for b in report["benchmarks"]), report)
    check_lsp(cli, work, env)

    node = shutil.which("node", path=env["PATH"])
    wasmtime = shutil.which("wasmtime", path=env["PATH"])
    require(node and wasmtime, "Node 24+ and Wasmtime are required for shiki run")
    verify_offline_isolation(env, node, work)
    expect("Hello, Shiki!\n", cli, "run", cli.parent / "examples/hello.shiki")
    expect("42\n", cli, "run", sample, "--target", "jit")
    policy = work / "policy.json"
    policy.write_text(json.dumps(dict(read_root=".", environment=["SHIKI_MODE"], clock=True)), encoding="utf-8")
    env["SHIKI_MODE"] = "offline"
    guest = work / "args.shiki"
    guest.write_text("""async fn main() -> Result[Unit, String] effects { Async, Console, FileSystem, Clock, Environment } {
  println(await Cli.args()?)
  println(await Env.get("SHIKI_MODE")?)
  println(await Clock.now_millis()? > 0)
  println(await Fs.exists("policy.json")?)
  Ok(())
}
""", encoding="utf-8")
    flags = [guest, "--target", "wasm", "--policy", policy]
    run(cli, "build", *flags, "-o", work / "args.wasm")
    expect("[\"alpha\", \"beta\"]\nSome(\"offline\")\ntrue\ntrue\n", cli, "run", *flags, "--", "alpha", "beta")
    (work / "helper.shiki").write_text(
        'module helper\nimport std.regex\npub fn matches() -> Bool { regex.is_match("^a", "abc").unwrap() }\n',
        encoding="utf-8")
    indirect = work / "indirect.shiki"
    indirect.write_text("import helper\nfn main() effects { Console } { println(helper.matches()) }\n",
                        encoding="utf-8")
    expect("true\n", cli, "run", indirect, "--target", "wasm")
    expect("true\n", cli, "run", indirect, "--target", "wasip2")
    library = work / "library.shiki"
    library.write_text("pub fn twice(x: U64) -> U64 { x + x }\n", encoding="utf-8")
    component = work / "library.component.wasm"
    run(cli, "build", library, "--target", "component", "-o", component)
    require(component.read_bytes().startswith(b"\0asm\x0d\0\x01\0"), "expected typed component")
    verify_calendar_dispatch(work, cli, run)
    verify_gpu(work, cli, env)
    outputs = {"native": "app.exe" if WINDOWS else "app", "wasm": "app.wasm", "wasip2": "app.p2.wasm",
               "wasm-gc": "app_gc.wasm", "js": "app.mjs"}
    for name, expected in [("main", "42\n"), ("providers", PROVIDERS), ("typed", TYPED)]:
        path = work / (name + ".shiki")
        if name != "main":
            shutil.copyfile(ROOT / "scripts/cleanroom" / path.name, path)
        for target in outputs if name == "main" else ("native", "wasm"):
            print(name, target, flush=True)
            out = work / (name + "-" + outputs[target])
            run(cli, "build", path, "--target", target, "-o", out)
            if target == "native":
                expect(expected, out)
            elif target in ("wasm", "wasip2"):
                if target == "wasm":
                    expect(expected, node, "-e", WASI, out)
                expect(expected, wasmtime, "run", "-C", "cache=n", "-W",
                       "gc=y,function-references=y,exceptions=y,max-wasm-stack=8388608", out)
            elif target == "js":
                expect(expected, node, out)
            else:
                run(node, "-e", GC, out)
            expect(expected, cli, "run", path, "--target", target)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--zip", type=Path, required=True)
    parser.add_argument("--target")
    parser.add_argument("--revision", help="require manifest.json and CLI commit to match this SHA")
    parser.add_argument("--work-dir", type=Path,
                        help="optional pre-created empty cleanroom directory outside the checkout")
    args = parser.parse_args()
    if args.work_dir:
        work = args.work_dir.resolve()
        require(not work.is_relative_to(ROOT), "temporary directory inside checkout")
        work.mkdir(parents=True, exist_ok=True)
        require(not any(work.iterdir()), f"cleanroom work directory is not empty: {work}")
        exercise(work, *unpack(args.zip, work, args.target, args.revision), revision=args.revision)
    else:
        base = Path(tempfile.gettempdir()).resolve()
        if base.is_relative_to(ROOT):
            base = ROOT.parent
        with tempfile.TemporaryDirectory(prefix="shiki offline ", dir=base, ignore_cleanup_errors=True) as tmp:
            work = Path(tmp).resolve()
            require(not work.is_relative_to(ROOT), "temporary directory inside checkout")
            exercise(work, *unpack(args.zip, work, args.target, args.revision), revision=args.revision)
    print("Cleanroom passed")


if __name__ == "__main__":
    main()
