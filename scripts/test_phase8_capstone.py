"""Cross-feature smoke tests for a packaged, embedded Stage 2 shiki."""

import json
import os
import re
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TARGETS = ("interpreter", "native", "wasm", "js")
COMMON = """trait Base { fn base(self: Self) -> Int }
trait Sub: Base { fn sub(self: Self) -> Int }
struct Calc { t: Int }
impl Base for Calc { fn base(self: Self) -> Int { self.t } }
impl Sub for Calc { fn sub(self: Self) -> Int { self.t + 1 } }
impl Calc {
  fn add(self: Calc, x: Int, y: Int = 4) -> Int { self.t + x + y }
}
fn label(x: Int, prefix: String = "v") -> String { f"{prefix}={x}" }
"""
BODY = """  let c = Calc { t: 2 }
  let s: dyn Sub = c
  let b: dyn Base = s
  let n = c.add(x: 3)
  println(label(x: n + b.base()))
"""
HOST = {
    "watch": "let w = (await Watch.new(10)).unwrap()\n  assert (await Watch.get(w)).unwrap() == 10",
    "broadcast": "let bus = (await Broadcast.new[Int](4)).unwrap()\n  let _ = await Broadcast.close(bus)",
    "simd": """let v = Simd.splat[Int, 4](2)
  let xs = [0.0, 1.0, 2.0, 3.0]
  let a = Simd.load[F64, 4](xs, 0)
  let z = Simd.from_array[F64, 4](xs).unwrap()
  let i = Simd.iota[F64, 4]()
  assert a == z && z == i
  assert v.reduce_add() == 8
  let copies = Array.filled[Simd[Int, 4]](2, v)
  assert copies[1].reduce_add() == 8""",
}
COMBINED = (
    COMMON
    + """async fn main() effects { Async, Console } {
  let w = (await Watch.new(10)).unwrap()
  let mut xs = [(await Watch.get(w)).unwrap()]
  xs .= push(Simd.splat[Int, 4](2).reduce_add())
  let ys = xs.par_map(fn(x: Int) { x + 1 })
  assert dbg!(ys[1]) == 9
"""
    + BODY
    + "}\n"
)
C1 = """fn take_pair(a: Int, b: Int) -> Int { a + b }
fn main() {
  let _ = take_pair(unknown_param: 1, b: 2)
  let wrong: Int = true
}
"""
C2 = """fn bad_par(xs: Array[Int]) effects { State } {
  let cell = Cell.new(1)
  let _ = xs.par_map(fn(x) { let c = cell; x })
}
fn bad_simd() { let _ = Simd.splat[Int, 3](42) }
async fn bad_watch() effects { Async } {
  let a = (await Watch.new(1)).unwrap()
  let b = (await Watch.new(2)).unwrap()
  let _ = a == b
}
"""
JWT = (
    "import std.jwt\nimport std.bytes\n"
    + COMMON
    + """fn main() effects { Console } {
  let key = Array.filled(32, 7)
  let token = jwt.sign_hs256(key, jwt.empty_claims()).unwrap()
  assert jwt.verify_hs256(key, token, jwt.verify_options(0).unwrap()).is_ok()
  assert bytes.base64([255]).unwrap() == "/w=="
  assert bytes.from_base64("/w==").unwrap() == [255]
  assert bytes.base64url([255]).unwrap() == "_w"
  assert bytes.from_base64url("_w").unwrap() == [255]
  assert bytes.to_latin1(bytes.from_latin1([128, 255]).unwrap()).unwrap() == [128, 255]
  assert bytes.f32_from_le(bytes.f32_to_le(1.5).unwrap()).unwrap() == 1.5
  assert bytes.f64_from_be(bytes.f64_to_be(-1.25).unwrap()).unwrap() == -1.25
"""
    + BODY
    + "}\n"
)


# Exercise the same sources through both the CLI and unsaved LSP snapshots.
MODEL = """module model
pub struct Watch { pub t: Int }
impl Watch {
  pub fn new(t: Int) -> Watch { Watch { t } }
  pub fn get(self: Watch) -> Int { self.t }
}
pub struct Broadcast { pub n: Int }
impl Broadcast {
  pub fn new(n: Int) -> Broadcast { Broadcast { n } }
  fn subscribe(n: Int) -> Int { n }
}
pub struct Simd { pub v: Int }
impl Simd { pub fn new(v: Int) -> Simd { Simd { v } } }
pub struct BroadcastReceiver { pub n: Int }
impl BroadcastReceiver {
  pub fn new(n: Int) -> BroadcastReceiver { BroadcastReceiver { n } }
}
pub struct Parallel { pub n: Int }
impl Parallel { pub fn map(n: Int) -> Int { n } }
pub struct Soa { pub n: Int }
impl Soa { pub fn new(n: Int) -> Soa { Soa { n } } }
"""
DEP = """module dep
pub fn label(x: Int, prefix: String = "v") -> String { f"{prefix}={x}" }
"""
IMPORT_CASES = [
    ("selected Watch", "import model.{Watch}", 'f"w={Watch.new(7).get()}"', "w=7"),
    ("qualified Watch", "import model", 'f"w={model.Watch.new(7).get()}"', "w=7"),
    (
        "selected Broadcast",
        "import model.{Broadcast}",
        'f"b={Broadcast.new(9).n}"',
        "b=9",
    ),
    ("selected Simd", "import model.{Simd}", 'f"s={Simd.new(5).v}"', "s=5"),
    (
        "named argument with imported Watch",
        'import model.{Watch}\nfn show(x: Int, prefix: String = "w") -> String { prefix + "=" + x.to_string() }',
        "show(x: Watch.new(7).get())",
        "w=7",
    ),
    (
        "escaped quote in field",
        "import dep",
        r'f"out={dep.label(x: 1, prefix: "a\"b")}"',
        'out=a"b=1',
    ),
    ("multiline field", "import dep", 'f"out={\n  dep.label(x: 2)\n}"', "out=v=2"),
    (
        "quote char in field",
        "import dep",
        '''f"q={'"'} {dep.label(x: 3)}"''',
        'q=" v=3',
    ),
    (
        "selected BroadcastReceiver, Parallel and Soa",
        "import model.{BroadcastReceiver, Parallel, Soa}",
        'f"{BroadcastReceiver.new(1).n} {Parallel.map(2)} {Soa.new(3).n}"',
        "1 2 3",
    ),
    (
        "qualified static calls",
        "import model as m",
        'f"{m.Broadcast.new(1).n} {m.Simd.new(2).v} {m.Soa.new(3).n}"',
        "1 2 3",
    ),
]


def import_cases():
    for name, header, expr, expected in IMPORT_CASES:
        source = header + "\nfn main() effects { Console } { println(" + expr + ") }\n"
        yield name, source, expected


def audit():
    std = ROOT / "crates/shiki-syntax/std"
    for provider in (ROOT / "crates/shiki-cli/src/providers").glob("*.shiki"):
        if provider.stem == "wire":
            continue

        def names(path):
            return set(
                re.findall(
                    r"pub (?:async )?(?:fn|struct|enum|type|const) (\w+)",
                    path.read_text(),
                )
            )

        missing = names(std / provider.name) - names(provider)
        if provider.stem == "bytes":
            assert not missing, missing
        for module in std.glob("*.shiki"):
            text = module.read_text()
            for alias in re.findall(
                r"import std\." + provider.stem + r"\b(?: as (\w+))?", text
            ):
                refs = set(
                    re.findall(r"\b" + (alias or provider.stem) + r"\.(\w+)", text)
                )
                assert not refs & missing, (module, provider, refs & missing)


def lsp(command, path):
    # Never let a missing notification stall the gate.
    with command("lsp", "--stdio") as proc:
        timeout = threading.Timer(45, proc.kill)
        timeout.start()

        def send(method, params, **fields):
            data = json.dumps(
                dict(jsonrpc="2.0", method=method, params=params, **fields)
            ).encode()
            proc.stdin.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
            proc.stdin.flush()

        def receive():
            line = proc.stdout.readline()
            assert line.startswith(b"Content-Length:"), line
            size = int(line.split(b":")[1])
            assert proc.stdout.readline() == b"\r\n"
            return json.loads(proc.stdout.read(size))

        try:
            send("initialize", {"capabilities": {}}, id=1)
            assert "result" in receive()
            send("initialized", {})
            uri = path.as_uri()
            broken = COMBINED.replace("c.add(x: 3)", "c.add(unknown_param: 3)")
            sources = [COMBINED, C1, COMBINED, C2, broken]
            sources.extend(source for _, source, _ in import_cases())
            sources.append(COMBINED)
            for version, source in enumerate(sources, 1):
                doc = {"uri": uri, "version": version}
                if version == 1:
                    send(
                        "textDocument/didOpen",
                        {"textDocument": dict(doc, text=source, languageId="shiki")},
                    )
                else:
                    send(
                        "textDocument/didChange",
                        {"textDocument": doc, "contentChanges": [{"text": source}]},
                    )
                result = receive()["params"]
                assert result["uri"] == uri and result["version"] == version, result
                errors = [d for d in result["diagnostics"] if d["severity"] == 1]
                codes = {d["code"] for d in errors}
                if source == C1:
                    assert codes == {"SHK-T001", "SHK-T002"}, errors
                    d = next(d for d in errors if "unknown_param" in d["message"])
                    assert d["range"]["start"] == {"line": 2, "character": 20}, d
                elif source == broken:
                    assert codes == {"SHK-T002"}, errors
                    d = next(d for d in errors if "unknown_param" in d["message"])
                    start = source.index("unknown_param")
                    assert d["range"]["start"] == {
                        "line": source[:start].count("\n"),
                        "character": len(source[:start].rsplit("\n", 1)[1]),
                    }, d
                elif source == C2:
                    assert codes == {"SHK-T001", "SHK-T002", "SHK-T007"}, errors
                else:
                    assert not errors, (source, errors)
            # Unsaved imports must override the disk snapshot. Changing the
            # parameter on the declaration invalidates the caller's cache.
            dep = path.with_name("live.shiki")
            dep.write_text(
                "module live\npub fn value(on_disk: Int) -> Int { on_disk }\n"
            )
            default = "module live\npub fn value(x: Int, y: Int = 2) -> Int { x + y }\n"
            send(
                "textDocument/didOpen",
                {
                    "textDocument": {
                        "uri": dep.as_uri(),
                        "version": 1,
                        "languageId": "shiki",
                        "text": default,
                    }
                },
            )

            def published():
                pair = [receive()["params"] for _ in range(2)]
                assert {item["uri"] for item in pair} == {uri, dep.as_uri()}, pair
                return {
                    item["uri"]: [d for d in item["diagnostics"] if d["severity"] == 1]
                    for item in pair
                }

            assert not any(published().values())
            caller = "import live\nfn main() { assert live.value(x: 1) == 3 }\n"
            send(
                "textDocument/didChange",
                {
                    "textDocument": {"uri": uri, "version": len(sources) + 1},
                    "contentChanges": [{"text": caller}],
                },
            )
            assert not any(published().values())
            send(
                "textDocument/didChange",
                {
                    "textDocument": {"uri": dep.as_uri(), "version": 2},
                    "contentChanges": [{"text": default.replace("x", "other")}],
                },
            )
            errors = published()
            assert not errors[dep.as_uri()] and any(
                d["code"] == "SHK-T002" and "unknown parameter 'x'" in d["message"]
                for d in errors[uri]
            ), errors
            send("shutdown", None, id=2)
            assert receive()["id"] == 2
            send("exit", None)
            assert proc.wait(timeout=5) == 0
        finally:
            timeout.cancel()
            if proc.poll() is None:
                proc.kill()


def watch(command, path):
    path.write_text(
        "import dep\nfn main() effects { Console } { println(dep.label(x: 1)) }\n"
    )
    dep = path.with_name("dep.shiki")

    def update(prefix):
        dep.write_text(
            'module dep\npub fn label(x: Int, prefix: String = "'
            + prefix
            + '") -> String { f"{prefix}={x}" }\n'
        )

    update("one")
    with command("run", "--watch", path.name) as proc:
        timeout = threading.Timer(30, proc.kill)
        timeout.start()
        try:
            assert proc.stdout.readline().strip() == b"one=1"
            update("two")
            assert proc.stdout.readline().strip() == b"two=1"
        finally:
            timeout.cancel()
            proc.kill()


def suite(binary, root):
    env = dict(os.environ, RUSTC="/nonexistent/rustc", CARGO="/nonexistent/cargo")
    env.pop("SHIKI_STAGE2_BIN", None)
    env.pop("SHIKI_FRONTEND", None)
    path = root / "main.shiki"

    def command(*args):
        return subprocess.Popen(
            [binary, *args],
            cwd=root,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
        )

    def run(*args, errors=()):
        result = subprocess.run(
            [binary, *args],
            cwd=root,
            env=env,
            timeout=90,
            check=False,
            capture_output=True,
            text=True,
        )
        assert result.returncode == (1 if errors else 0), (args, result)
        if errors:
            assert set(re.findall(r"SHK-\w\d{3}", result.stderr)) == set(errors), result
            return result.stderr
        return result.stdout

    def matrix(name, source, expected, targets=TARGETS, flags=()):
        print(name, flush=True)
        path.write_text(source)
        run("check", path.name, *flags)
        for target in targets:
            output = run("run", path.name, "--target", target, *flags)
            assert output.strip() == expected, (target, output)
        assert path.read_text() == source

    abi = json.loads(run("abi", "--format=json"))
    assert abi["primaryPipeline"] == "stage2", abi
    print("embedded", abi["compilerVersion"])
    for name, feature in HOST.items():
        main = (
            "async fn main() effects { Async, Console }"
            if name != "simd"
            else "fn main() effects { Console }"
        )
        matrix(name, COMMON + main + " {\n  " + feature + "\n" + BODY + "}\n", "v=11")
    (root / "lanes.shiki").write_text("""module lanes
pub fn sum(v: Simd[F64, 4], offset: F64 = 1.0) -> F64 { v.reduce_add() + offset }
""")
    matrix(
        "imported SIMD",
        """import lanes
fn main() effects { Console } {
  let n = lanes.sum(v: Simd.splat[F64, 4](2.0))
  println(f"sum={n}")
}
""",
        "sum=9",
    )
    matrix(
        "data",
        """import std.data as d
fn main() -> Result[Unit, String] effects { Console } {
  let s = d.nullable("v", [Some(10), None, Some(20)])
  let df = d.frame([d.Ints(s)])?
  println(f"rows={df.rows}")
  Ok(())
}
""",
        "rows=3",
    )
    (root / "colors.shiki").write_text(
        "module colors\npub enum Color { Red(Int), Blue }\n"
    )
    matrix(
        "selected variant",
        """import colors.{Red}
fn main() effects { Console } {
  let v = Red(8)
  println(match v { Red(n) => n, _ => 0 })
}
""",
        "8",
    )
    matrix("JWT and bytes", JWT, "v=11", TARGETS[:3])
    for name in ["Watch", "Broadcast", "BroadcastReceiver"]:
        for flags in [("--frontend", "stage0"), ()]:
            matrix(
                name + str(flags),
                """struct Watch { t: Int }
impl Watch {
  fn new(t: Int) -> Watch { Watch { t } }
  fn get(self: Watch) -> Int { self.t }
}
fn main() effects { Console } { println(Watch.new(7).get()) }
""".replace("Watch", name),
                "7",
                ["interpreter"],
                flags,
            )
            matrix(
                "generic " + name,
                """struct Watch[T] { v: T }
fn main() effects { Console } {
  let x: Watch[Int] = Watch { v: 6 }
  println(x.v)
}
""".replace("Watch", name),
                "6",
                ["interpreter"],
                flags,
            )
    (root / "model.shiki").write_text("""module model
pub struct Watch { pub t: Int }
impl Watch {
  pub fn new(t: Int) -> Watch { Watch { t } }
  pub fn get(self: Watch) -> Int { self.t }
}
""")
    for flags in [("--frontend", "stage0"), ()]:
        matrix(
            "imported Watch + builtin Broadcast",
            """import model.{Watch}
async fn main() effects { Async, Console } {
  let bus = (await Broadcast.new[Int](4)).unwrap()
  let _ = await Broadcast.close(bus)
  println(Watch.new(4).get())
}
""",
            "4",
            ["interpreter"],
            flags,
        )
        matrix(
            "user Broadcast + builtin Watch",
            """struct Broadcast[T] { v: T }
async fn main() effects { Async, Console } {
  let x: Broadcast[Int] = Broadcast { v: 6 }
  let w = (await Watch.new(x.v)).unwrap()
  println((await Watch.get(w)).unwrap())
}
""",
            "6",
            ["interpreter"],
            flags,
        )
    (root / "model.shiki").write_text(MODEL)
    (root / "dep.shiki").write_text(DEP)
    for name, source, expected in import_cases():
        matrix(name, source, expected)
        run("check", "--all", path.name)
        assert run("run", path.name).strip() == expected, name
    for header, owner in [
        ("model.{Broadcast}", "Broadcast"),
        ("model as m", "m.Broadcast"),
    ]:
        path.write_text(
            f'import {header}\nfn main() {{ let _ = f"{{{owner}.subscribe(1)}}" }}\n'
        )
        run("check", path.name, errors=["SHK-N004"])
    matrix(
        "calendar and CRC providers",
        """import std.hash
import std.time
fn main() effects { Console } {
  let d = time.from_ymd(1970, 1, 1).unwrap()
  assert time.weekday(d).unwrap() == 4
  let t = time.from_millis(-1).unwrap()
  let parts = time.parts_in_zone(t, "UTC").unwrap()
  assert parts.year == 1969 && parts.month == 12 && parts.millis == 999
  let next = time.add(t, time.Duration { millis: 2 }).unwrap()
  assert next.millis == 1
  let crc = hash.crc32([49, 50, 51, 52, 53, 54, 55, 56, 57]).unwrap()
  println(f"crc={crc}")
}
""",
        "crc=3421780262",
        TARGETS[:3],
    )
    print("diagnostics", flush=True)
    path.write_text(C1)
    assert "unknown_param" in run(
        "check", "--all", path.name, errors=["SHK-T002", "SHK-T001"]
    )
    path.write_text(C2)
    run("check", "--all", path.name, errors=["SHK-T007", "SHK-T002", "SHK-T001"])
    path.write_text(COMBINED)
    run("check", "--all", path.name)
    for cmd in ["lint", "doc", "debug", "profile", "fuzz"]:
        print(cmd, flush=True)
        run(cmd, path.name, *(["--iterations", "2"] if cmd == "fuzz" else []))
    arrays = json.loads(
        run("bench", "--suite", "arrays", "--iterations", "1", "--format", "json")
    )
    assert arrays["suite"] == "arrays" and len(arrays["cases"]) == 5
    run("lint", "--fix", path.name)
    assert path.read_text() == COMBINED
    path.write_text(COMBINED + '\n@test fn valid() { assert label(x: 1) == "v=1" }\n')
    run("test", path.name)
    print("LSP", flush=True)
    path.write_text("fn on_disk() { broken }\n")
    lsp(command, path)
    print("watch", flush=True)
    watch(command, path)
    print("passed", flush=True)


if __name__ == "__main__":
    audit()
    with tempfile.TemporaryDirectory() as directory:
        suite(
            Path(
                sys.argv[1] if len(sys.argv) > 1 else ROOT / "target/release/shiki"
            ).resolve(),
            Path(directory),
        )
