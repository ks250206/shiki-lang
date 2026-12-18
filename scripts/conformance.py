"""Black-box Edition 2026 checks. Uses only subprocesses and Python's standard library."""

import argparse
import cmath
import hashlib
import json
import math
import os
import platform
import random
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SEED = 2026
TARGETS = ["interpreter", "native", "wasm"]
ALL_TARGETS = [*TARGETS, "js"]
MIN, MAX = -(2**63), 2**63 - 1


def require(ok, detail):
    if not ok:
        raise RuntimeError(detail)


def run(*args, status=0):
    result = subprocess.run(args, capture_output=True, timeout=90)
    require(result.returncode == status,
            f"{args} returned {result.returncode}, expected {status}\n{result.stderr.decode(errors='replace')}")
    return result


def digest(data):
    return hashlib.sha256(data).hexdigest()


def oracle():
    """Python integers have no width limit. Convert out-of-range results to None."""
    rng = random.Random(SEED)
    pairs = [(MIN, -1), (MIN, 0), (MAX, 1), (MAX, -1), (0, 0), (-5, 2), (5, -2)]
    pairs.extend((rng.randint(MIN, MAX), rng.randint(-8, 8)) for _ in range(33))
    lines, expected = [], []
    for x, y in pairs:
        # Shiki division truncates towards zero. Avoid using a float quotient.
        q = (abs(x) // abs(y)) * (-1 if x * y < 0 else 1) if y else None
        r = x - q * y if q is not None and q != MAX + 1 else None
        for name, value in zip(["add", "sub", "mul", "div", "rem"], [x+y, x-y, x*y, q, r]):
            lines.append(f"  println(({x}).checked_{name}({y}))")
            expected.append(f"Some({value})" if value is not None and MIN <= value <= MAX else "None")
    for text in ["", "式", "🍎", "e\u0301", "👩‍💻", "a🧪日本語"]:
        literal = json.dumps(text, ensure_ascii=False)
        lines.extend([f"  println({literal}.len())", f"  println({literal}.byte_len())"])
        expected.extend([str(len(text)), str(len(text.encode()))])
        for i in [-1, 0, len(text)-1, len(text)]:
            lines.append(f"  println({literal}.get({i}))")
            expected.append(f"Some('{text[i]}')" if 0 <= i < len(text) else "None")
    # Compare independent Python iteration, including empty and singleton slices.
    def opt(x):
        return "None" if x is None else f"Some({x})"

    for size in [0, 1, 4, 9, 16]:
        values = [rng.randint(-8, 8) for _ in range(size)]
        name = f"xs{size}"
        lines.append(f"  let {name}: Array[Int] = {values}")
        pos = next((i for i, x in enumerate(values) if x > 0), None)
        for call, result in [
            ("first()", opt(values[0] if values else None)),
            ("last()", opt(values[-1] if values else None)),
            ("skip(1).take(4).count()", len(values[1:5])),
            ("any(fn(x: Int) { x > 0 })", str(any(x > 0 for x in values)).lower()),
            ("all(fn(x: Int) { x > 0 })", str(all(x > 0 for x in values)).lower()),
            ("find(fn(x: Int) { x > 0 })", opt(values[pos] if pos is not None else None)),
            ("position(fn(x: Int) { x > 0 })", opt(pos)),
            ("reduce(fn(a: Int, b: Int) { a + b })", opt(sum(values) if values else None)),
            ("skip_while(fn(x: Int) { x <= 0 }).collect()", values[pos:] if pos is not None else []),
            ("take_while(fn(x: Int) { x <= 0 }).collect()", values[:pos]),
        ]:
            lines.append(f"  println({name}.iter().{call})")
            expected.append(str(result))
    program = "fn main() effects { Console } {\n" + "\n".join(lines) + "\n}\n"
    return program.encode(), ("\n".join(expected) + "\n").encode()


def utf8_span(text, needle, context=None):
    if context is not None:
        require(text.count(context) == 1, f"expected unique span context {context!r}")
        require(context.count(needle) == 1, f"expected unique span target {needle!r} in {context!r}")
        start = text.index(context) + context.index(needle)
    else:
        require(text.count(needle) == 1, f"expected unique span target {needle!r}")
        start = text.index(needle)
    start_byte = len(text[:start].encode("utf-8"))
    end_byte = start_byte + len(needle.encode("utf-8"))
    return start_byte, end_byte


def check_js_module_main(cli, source, work, name, expected_stdout, expected_trap=None):
    """Build a JS ESM artifact and verify bare import is silent while explicit main() matches."""
    module_path = work / f"{name}.mjs"
    run(cli, "build", source, "--target", "js", "-o", module_path)
    module_uri = module_path.resolve().as_uri()
    bare = run("node", "--input-type=module", "-e", f"await import({module_uri!r});")
    require(not bare.stdout and not bare.stderr,
            f"js module {name}: bare import must not execute main ({bare.stdout!r}, {bare.stderr!r})")
    if expected_trap is None:
        called = run(
            "node", "--input-type=module", "-e",
            f"const mod = await import({module_uri!r}); await mod.main();",
        )
        require(called.stdout == expected_stdout and not called.stderr,
                f"js module {name}: explicit main() output mismatch")
        return digest(called.stdout)
    code, start_byte, end_byte = expected_trap
    runner = (
        f"const mod = await import({module_uri!r});"
        "try { await mod.main(); } catch (e) {"
        "  process.stderr.write(JSON.stringify({ code: e?.code, span: e?.span, message: e?.message }) + '\\n');"
        "  process.exitCode = 1;"
        "}"
    )
    called = run("node", "--input-type=module", "-e", runner, status=1)
    require(called.stdout == expected_stdout,
            f"js module {name}: effect order before trap ({called.stdout!r} != {expected_stdout!r})")
    info = json.loads(called.stderr)
    require(info["code"] == code and info["span"] == f"0:{start_byte}:{end_byte}" and info["message"],
            f"js module {name}: diagnostic mismatch {info}")
    return info


def check_differential_pass(cli, source, name, text, expected_stdout):
    source.write_bytes(text.encode("utf-8"))
    for target in ALL_TARGETS:
        out = run(cli, "run", source, "--target", target)
        require(out.stdout == expected_stdout and not out.stderr,
                f"{name} on {target}: stdout={out.stdout!r}, stderr={out.stderr!r}")
    return {"name": name, "status": 0, "targets": list(ALL_TARGETS)}


def check_differential_trap(cli, source, name, text, needle, code, expected_stdout, context=None):
    source.write_bytes(text.encode("utf-8"))
    start_byte, end_byte = utf8_span(text, needle, context=context)
    expected_span = {"file": str(source), "startByte": start_byte, "endByte": end_byte}
    ref_diag = None
    for target in ALL_TARGETS:
        out = run(cli, "run", source, "--target", target, "--format=json", status=1)
        d = json.loads(out.stderr)
        require(out.stdout == expected_stdout,
                f"{name} on {target}: effect order ({out.stdout!r} != {expected_stdout!r})")
        require(d["schemaVersion"] == 1 and d["code"] == code and d["severity"] == "error"
                and d["suggestedFixes"] == [] and d["message"], f"{name} on {target}: {d}")
        require(d["span"] == expected_span, f"{name} on {target}: {d} != {expected_span}")
        if ref_diag is None:
            ref_diag = d
        else:
            require(d == ref_diag, f"{name} on {target}: diagnostic differs from interpreter ({d} != {ref_diag})")
    return {"name": name, "status": 1, "code": code, "targets": list(ALL_TARGETS)}


def check_backends(cli, work):
    source = work / "oracle.shiki"
    program, expected = oracle()
    source.write_bytes(program)
    results = {}
    for target in ALL_TARGETS:
        out = run(cli, "run", source, "--target", target)
        require(out.stdout == expected and not out.stderr, f"oracle mismatch on {target}")
        results[target] = digest(out.stdout)
    js_oracle_sha = check_js_module_main(cli, source, work, "oracle", expected)

    diff_cases = []
    # 1. BOM, CRLF, same-line Japanese + emoji UTF-8 spans with SHK-R001 and SHK-R002.
    r001_text = '\ufefffn main() effects { Console } {\r\n  println("式🍎"); println(Int.MAX + 1)\r\n}\r\n'
    diff_cases.append(check_differential_trap(
        cli, source, "bom-crlf-utf8-r001", r001_text, "Int.MAX + 1", "SHK-R001", "式🍎\n".encode("utf-8"),
    ))
    r001_start, r001_end = utf8_span(r001_text, "Int.MAX + 1")
    check_js_module_main(
        cli, source, work, "bom-crlf-utf8-r001", "式🍎\n".encode("utf-8"),
        expected_trap=("SHK-R001", r001_start, r001_end),
    )

    r002_div_text = '\ufefffn main() effects { Console } {\r\n  println("式")\r\n  println(1 / 0)\r\n}\r\n'
    diff_cases.append(check_differential_trap(
        cli, source, "bom-crlf-utf8-r002-div", r002_div_text, "1 / 0", "SHK-R002", "式\n".encode("utf-8"),
    ))

    r002_rem_text = '\ufefffn main() effects { Console } {\r\n  println("式🍎")\r\n  println(1 % 0)\r\n}\r\n'
    diff_cases.append(check_differential_trap(
        cli, source, "bom-crlf-utf8-r002-rem", r002_rem_text, "1 % 0", "SHK-R002", "式🍎\n".encode("utf-8"),
    ))

    # 2. Short-circuit evaluation (&&, ||, ??, if/else): effect order and skipped traps.
    short_circuit_pass_text = (
        '\ufefffn step(label: String, v: Bool) -> Bool effects { Console } {\r\n'
        '  println(label)\r\n'
        '  v\r\n'
        '}\r\n'
        'fn opt_step(label: String, v: Option[Int]) -> Option[Int] effects { Console } {\r\n'
        '  println(label)\r\n'
        '  v\r\n'
        '}\r\n'
        'fn trap_bool() -> Bool effects { Console } {\r\n'
        '  println("boom_bool")\r\n'
        '  1 / 0 == 0\r\n'
        '}\r\n'
        'fn trap_int() -> Int effects { Console } {\r\n'
        '  println("boom_int")\r\n'
        '  Int.MAX + 1\r\n'
        '}\r\n'
        'fn main() effects { Console } {\r\n'
        '  println(step("式a1", false) && trap_bool())\r\n'
        '  println(step("式a2", true) && step("式a3", true))\r\n'
        '  println(step("式o1", true) || trap_bool())\r\n'
        '  println(step("式o2", false) || step("式o3", false))\r\n'
        '  println(opt_step("式c1", Some(7)) ?? trap_int())\r\n'
        '  println(opt_step("式c2", None) ?? { println("式c3"); 9 })\r\n'
        '  println(if step("式i1", true) { println("式i2"); 1 } else { trap_int() })\r\n'
        '  println(if step("式i3", false) { trap_int() } else { println("式i4"); 2 })\r\n'
        '}\r\n'
    )
    short_circuit_pass_stdout = (
        "式a1\nfalse\n式a2\n式a3\ntrue\n式o1\ntrue\n式o2\n式o3\nfalse\n"
        "式c1\n7\n式c2\n式c3\n9\n式i1\n式i2\n1\n式i3\n式i4\n2\n"
    ).encode("utf-8")
    diff_cases.append(check_differential_pass(
        cli, source, "short-circuit-pass", short_circuit_pass_text, short_circuit_pass_stdout,
    ))

    short_circuit_trap_text = (
        '\ufefffn step(label: String, v: Bool) -> Bool effects { Console } {\r\n'
        '  println(label)\r\n'
        '  v\r\n'
        '}\r\n'
        'fn main() effects { Console } {\r\n'
        '  let _ = step("式左", true) && (1 / 0 == 0)\r\n'
        '}\r\n'
    )
    diff_cases.append(check_differential_trap(
        cli, source, "short-circuit-rhs-trap", short_circuit_trap_text, "1 / 0", "SHK-R002", "式左\n".encode("utf-8"),
    ))

    # 3. Contract violations (requires / ensures) with caller/callee defer & errdefer ordering.
    contract_requires_text = (
        '\ufefffn positive(x: Int) -> Int effects { Console }\r\n'
        '  requires x > 0\r\n'
        '{\r\n'
        '  println("body")\r\n'
        '  x\r\n'
        '}\r\n'
        'fn main() effects { Console } {\r\n'
        '  defer { println("caller_defer") }\r\n'
        '  errdefer { println("caller_errdefer") }\r\n'
        '  println("式前")\r\n'
        '  println(positive(0))\r\n'
        '}\r\n'
    )
    diff_cases.append(check_differential_trap(
        cli, source, "contract-requires", contract_requires_text, "x > 0", "SHK-R004",
        "式前\ncaller_errdefer\ncaller_defer\n".encode("utf-8"),
    ))

    contract_ensures_text = (
        '\ufefffn bad(x: Int) -> Int effects { Console }\r\n'
        '  requires x >= 0\r\n'
        '  ensures result > x\r\n'
        '{\r\n'
        '  defer { println("defer:式") }\r\n'
        '  errdefer { println("errdefer:式") }\r\n'
        '  println("body:式")\r\n'
        '  x\r\n'
        '}\r\n'
        'fn main() effects { Console } {\r\n'
        '  println("before:式")\r\n'
        '  println(bad(1))\r\n'
        '}\r\n'
    )
    diff_cases.append(check_differential_trap(
        cli, source, "contract-ensures", contract_ensures_text, "result > x", "SHK-R004",
        "before:式\nbody:式\ndefer:式\n".encode("utf-8"),
    ))

    # 4. Async Task cancellation (Task.timeout, Task.select, Task.join sibling cancellation)
    # with Channel synchronization for deterministic LIFO errdefer/defer effect ordering.
    cancel_pass_text = (
        '\ufeffasync fn spin_timeout(label: String) -> Int effects { Async, Console } {\r\n'
        '  defer { println(format("defer:{}", label)) }\r\n'
        '  errdefer { println(format("errdefer:{}", label)) }\r\n'
        '  println(format("start:{}", label))\r\n'
        '  while true {}\r\n'
        '  0\r\n'
        '}\r\n'
        'async fn spin_clean(label: String, ready: Channel[Int]) -> Int effects { Async, Console } {\r\n'
        '  defer { println(format("defer:{}", label)) }\r\n'
        '  errdefer { println(format("errdefer:{}", label)) }\r\n'
        '  println(format("start:{}", label))\r\n'
        '  let _ = await Channel.send(ready, 1)\r\n'
        '  while true {}\r\n'
        '  0\r\n'
        '}\r\n'
        'async fn win_after_ready(label: String, ready: Channel[Int]) -> Int effects { Async, Console } {\r\n'
        '  defer { println(format("defer:{}", label)) }\r\n'
        '  errdefer { println(format("errdefer:{}", label)) }\r\n'
        '  let _ = await Channel.recv(ready)\r\n'
        '  println(format("done:{}", label))\r\n'
        '  42\r\n'
        '}\r\n'
        'async fn main() -> Result[Unit, String] effects { Async, Console } {\r\n'
        '  println(await Task.timeout(30, spin_timeout("式1")))\r\n'
        '  let q = (await Channel.new[Int](1))?\r\n'
        '  println(await Task.select(spin_clean("式2", q), win_after_ready("式3", q)))\r\n'
        '  Ok(())\r\n'
        '}\r\n'
    )
    cancel_pass_stdout = (
        'start:式1\nerrdefer:式1\ndefer:式1\nErr("timeout")\n'
        'start:式2\nerrdefer:式2\ndefer:式2\ndone:式3\ndefer:式3\n(1, 42)\n'
    ).encode("utf-8")
    diff_cases.append(check_differential_pass(
        cli, source, "cancellation-timeout-select", cancel_pass_text, cancel_pass_stdout,
    ))

    cancel_join_trap_text = (
        '\ufeffasync fn waiter(ready: Channel[Int]) -> Int effects { Async, Console } {\r\n'
        '  defer { println("defer:waiter") }\r\n'
        '  errdefer { println("errdefer:waiter") }\r\n'
        '  println("start:式waiter")\r\n'
        '  let _ = await Channel.send(ready, 1)\r\n'
        '  while true {}\r\n'
        '  0\r\n'
        '}\r\n'
        'async fn failer(ready: Channel[Int]) -> Int effects { Async, Console } {\r\n'
        '  defer { println("defer:failer") }\r\n'
        '  errdefer { println("errdefer:failer") }\r\n'
        '  let _ = await Channel.recv(ready)\r\n'
        '  println("boom:式failer")\r\n'
        '  1 / 0\r\n'
        '}\r\n'
        'async fn main() -> Result[Unit, String] effects { Async, Console } {\r\n'
        '  let q = (await Channel.new[Int](1))?\r\n'
        '  let _ = await Task.join(waiter(q), failer(q))\r\n'
        '  Ok(())\r\n'
        '}\r\n'
    )
    cancel_join_trap_stdout = (
        "start:式waiter\nerrdefer:waiter\ndefer:waiter\n"
        "boom:式failer\nerrdefer:failer\ndefer:failer\n"
    ).encode("utf-8")
    diff_cases.append(check_differential_trap(
        cli, source, "cancellation-join-trap", cancel_join_trap_text, "1 / 0", "SHK-R002",
        cancel_join_trap_stdout,
    ))

    # 5. Call depth limit (SHK-R005): CALL_DEPTH_LIMIT = 10,000 across all 4 CLI targets
    # (interpreter, native, WASI wasm, and js worker; ADR 0117, 0153, 0177).
    depth_ok_text = (
        '\ufefffn count(n: Int) -> Int {\r\n'
        '  if n == 0 { 0 } else { 1 + count(n - 1) }\r\n'
        '}\r\n'
        'fn main() effects { Console } {\r\n'
        '  println(count(9990))\r\n'
        '}\r\n'
    )
    diff_cases.append(check_differential_pass(
        cli, source, "call-depth-below-limit", depth_ok_text, b"9990\n",
    ))

    depth_trap_text = (
        '\ufefffn dive(n: Int) -> Int effects { Console } {\r\n'
        '  if n == 0 { println("式深") }\r\n'
        '  1 + dive(n + 1)\r\n'
        '}\r\n'
        'fn main() effects { Console } {\r\n'
        '  println(dive(0))\r\n'
        '}\r\n'
    )
    diff_cases.append(check_differential_trap(
        cli, source, "call-depth-r005", depth_trap_text, "dive", "SHK-R005",
        "式深\n".encode("utf-8"), context="fn dive(",
    ))

    trapping_cases = sum(1 for c in diff_cases if c["status"] != 0)
    passing_cases = len(diff_cases) - trapping_cases
    return {
        "seed": SEED,
        "targets": list(ALL_TARGETS),
        "valuesPerTarget": len(expected.splitlines()),
        "programSha256": digest(program),
        "expectedSha256": digest(expected),
        "observedSha256": results,
        "trapChecks": trapping_cases * len(ALL_TARGETS),
        "jsModuleRunner": {
            "oracleSha256": js_oracle_sha,
            "bareImportSilent": True,
            "trapChecks": 1,
        },
        "differentialChecks": {
            "passingCases": passing_cases,
            "trappingCases": trapping_cases,
            "totalRuns": len(diff_cases) * len(ALL_TARGETS),
            "cases": diff_cases,
        },
    }


def scalar_text(cli, work):
    """Exercise the portable scalar and text extensions, including JavaScript."""
    source = work / "scalar-text.shiki"
    source.write_text(r'''fn main() effects { Console } {
  println([(-2.7).floor(), (-2.7).ceil(), (-2.7).trunc(), (-0.5).round(), 0.5.round()])
  println([(-2.7).to_int(), Int.MAX.to_f64().to_int(), (1.0 / 0.0).to_int()])
  println([(-2).pow(63), (-2).abs(), (-2).min(3), (-2).max(3)])
  println([2.0.powi(-3), 9.0.pow(0.5), (-0.0).signum(), 4.0.hypot(3.0)])
  let nan = (-1.0).sqrt()
  println([nan.min(2.0), 1.0.max(nan), 3.0.clamp(0.0, 2.0)])
  assert !nan.to_int().is_some() && !nan.signum().is_finite()
  assert (1.0.atan2(-1.0) - F64.PI * 0.75).abs() < 1.0e-14
  assert (1.0.atan().tan() - 1.0).abs() < 1.0e-14
  assert (0.5.asin() + 0.5.acos() - F64.PI / 2.0).abs() < 1.0e-14
  assert (1.0.sinh() + 1.0.cosh() - F64.E).abs() < 1.0e-14
  assert 100.0.log10() == 2.0 && 8.0.log2() == 3.0
  println("🍎式ABC".substring(1, 4))
  println("🍎式ABC".find("A"))
  println("🍎式".chars().collect())
  println("🍎式".chars().rev().collect())
  assert "a🚀".chars().map(fn(c: Char) { assert c != 'a'; c }).rev().first() == Some('🚀')
  println([3, 5].iter().max().map(fn(v: Int) { v.min(4) ** 2 }).unwrap())
  println("　a  b　".split_whitespace())
  println("Straße".to_upper() + "É".to_lower())
  println("🍎式".replace("", "|"))
  println("a".repeat(2).pad_start(4, '🍎').pad_end(6, "式"))
  println("".substring(0, 0))
  println(format("{{v = {:8.2e}}} {}", 0.0125, true))
  println([3.125.format("5.2"), 9.99.format(".1E"), 5.0e-324.format(".3e")])
  let (_, captured) = Console.capture(fn() effects { Console } { eprintln("inside") })
  print(captured)
  eprintln("注意")
}
''', encoding="utf-8")
    expected = """[-3, -2, -2, -1, 1]
[Some(-2), None, None]
[-9223372036854775808, 2, -2, 3]
[0.125, 3, -1, 5]
[2, 1, 2]
Some("式AB")
Some(2)
['🍎', '式']
['式', '🍎']
16
["a", "b"]
STRASSEé
|🍎|式|
🍎🍎aa式式
Some("")
{v =  1.25e-2} true
[Some(" 3.12"), Some("1.0E1"), Some("4.941e-324")]
inside
""".encode()
    targets = ALL_TARGETS
    observed = {}
    for target in targets:
        result = run(cli, "run", source, "--target", target)
        require(result.stdout == expected and result.stderr == "注意\n".encode(),
                f"scalar/text output on {target}: {result.stdout!r}, {result.stderr!r}")
        observed[target] = digest(result.stdout)
    source.write_text('fn main() effects { Console } { eprintln("before"); println(Int.MIN.abs()) }')
    for target in targets:
        result = run(cli, "run", source, "--target", target, "--format=json", status=1)
        line, _, diagnostic = result.stderr.partition(b"\n")
        require(not result.stdout and line == b"before" and json.loads(diagnostic)["code"] == "SHK-R001",
                f"stderr before checked overflow on {target}: {result.stderr!r}")
    return {"expectedSha256": digest(expected), "observedSha256": observed,
            "stderrAndTrapChecks": len(targets)}


def fourier(cli, work):
    """Compare both directions to the definition, independent of butterfly order."""
    samples = [complex((i * 17) % 11 - 5, (i * 7) % 13 - 6) for i in range(32)]
    n = len(samples)
    values = ", ".join(f"Complex({z.real}, {z.imag})" for z in samples)
    lines = ["fn main() effects { Console } {", f"  let xs = [{values}]"]
    expected = []
    for method, sign, scale in [("fft", -1, 1), ("ifft", 1, 1 / n)]:
        lines.extend([f"  match xs.{method}() {{",
                      "    Ok(ys) => for y in ys { println(y.real()); println(y.imag()) },",
                      "    Err(e) => println(e),", "  }"])
        for k in range(n):
            expected.append(scale * sum(z * cmath.exp(sign * 2j * cmath.pi * k * j / n)
                                        for j, z in enumerate(samples)))
    source = work / "fourier.shiki"
    source.write_text("\n".join(lines + ["}"]), encoding="utf-8")
    errors = {}
    tolerance = 1e-10
    for target in TARGETS:
        result = run(cli, "run", source, "--target", target)
        parts = [float(x) for x in result.stdout.splitlines()]
        require(len(parts) == 2 * len(expected) and not result.stderr, f"FFT output on {target}")
        differences = [abs(complex(re, im) - z)
                       for re, im, z in zip(parts[::2], parts[1::2], expected)]
        require(all(x <= tolerance for x in differences), f"FFT mismatch on {target}")
        errors[target] = max(differences)
    return {"valuesPerTarget": len(expected), "tolerance": tolerance, "maxAbsoluteError": errors}


def linear_systems(cli, work):
    """Compare square solves to known solutions and tall systems to a closed-form fit."""
    source = work / "linear.shiki"
    lines = ["fn main() effects { Console } {"]
    expected = []
    rng = random.Random(SEED)

    def emit(matrix, rhs, method):
        lines.extend([f"  match {matrix}.{method}({rhs}) {{",
                      "    Ok(xs) => for x in xs.data() { println(x) },",
                      "    Err(e) => println(e),", "  }"])

    for _ in range(4):
        # Two right-hand sides. The largest column is not the first.
        a = [[0, 5, 1], [1, 0, 2], [1, 2, 0]]
        x = [rng.randint(-15, 15) for _ in range(6)]
        b = [float(sum(v * x[2 * k + j] for k, v in enumerate(row)))
             for row in a for j in range(2)]
        emit("Tensor[F64,3,3](" + str([float(v) for row in a for v in row]) + ")",
             f"Tensor[F64,3,2]({b})", "solve")
        expected.extend(x)
        # The abscissas sum to zero. Slope and intercept are independent.
        xs = [-3, -2, -1, 0, 1, 2, 3]
        ys = [float(rng.randint(-20, 20)) for _ in xs]
        rows = [value for t in xs for value in (float(t), 1.0)]
        emit(f"Tensor[F64,7,2]({rows})", f"Tensor[F64,7]({ys})", "least_squares")
        expected.extend([sum(x * y for x, y in zip(xs, ys)) / sum(x * x for x in xs),
                         sum(ys) / len(xs)])
    source.write_text("\n".join(lines + ["}"]) + "\n", encoding="utf-8")
    tolerance, errors = 1e-11, {}
    for target in TARGETS:
        result = run(cli, "run", source, "--target", target)
        actual = [float(x) for x in result.stdout.splitlines()]
        require(len(actual) == len(expected) and not result.stderr, f"linear output on {target}")
        diff = [abs(x - y) for x, y in zip(actual, expected)]
        require(all(e <= tolerance for e in diff), f"linear error on {target}: {diff}")
        errors[target] = max(diff)
    return {"valuesPerTarget": len(expected), "tolerance": tolerance, "maxAbsoluteError": errors}


def gradients(cli, work):
    """Check shared subexpressions against a closed form and centered differences."""
    source = work / "gradients.shiki"
    lines = ["fn loss(p: Array[F64]) -> F64 {",
             "  let z = p[0] * p[1]",
             "  z * z + z.sin() + p[0].exp() / p[1] + p[2].ln()", "}",
             "fn main() effects { Console } {"]
    analytic, numeric = [], []
    for i in range(12):
        a, b, c = i / 6 - 1, (i + 4) / 8, (i + 1) / 4
        lines.extend([f"  match [{a}, {b}, {c}].value_and_grad(loss) {{",
                      "    Ok(r) => { println(r.0); for v in r.1 { println(v) } },",
                      "    Err(e) => println(e),", "  }"])

        def f(x, y, z):
            return (x * y) ** 2 + math.sin(x * y) + math.exp(x) / y + math.log(z)

        d = 2 * a * b + math.cos(a * b)
        analytic.extend([f(a, b, c), b * d + math.exp(a) / b,
                         a * d - math.exp(a) / b ** 2, 1 / c])
        numeric.append(f(a, b, c))
        for j in range(3):
            plus, minus = [a, b, c], [a, b, c]
            plus[j] += 1e-5
            minus[j] -= 1e-5
            numeric.append((f(*plus) - f(*minus)) / 2e-5)

        # Also check H @ (2, -1, 1) using an analytic Hessian and the
        # centered difference of an independently evaluated gradient.
        lines.extend([f"  match [{a}, {b}, {c}].hvp(loss, [2.0,-1.0,1.0]) {{",
                      "    Ok(row) => for v in row { println(v) },",
                      "    Err(e) => println(e),", "  }"])
        curvature = 2 - math.sin(a*b)
        xx = b*b*curvature + math.exp(a)/b
        xy = d + a*b*curvature - math.exp(a)/b**2
        yy = a*a*curvature + 2*math.exp(a)/b**3
        analytic.extend([2*xx - xy, 2*xy - yy, -1/c**2])

        def g(h):
            x, y, z = a + 2*h, b - h, c + h
            t = 2*x*y + math.cos(x*y)
            return y*t + math.exp(x)/y, x*t - math.exp(x)/y**2, 1/z

        numeric.extend((u-v)/2e-6 for u, v in zip(g(1e-6), g(-1e-6)))
    source.write_text("\n".join(lines + ["}"]) + "\n", encoding="utf-8")
    tolerance, errors = 1e-11, {}
    for target in TARGETS:
        result = run(cli, "run", source, "--target", target)
        values = [float(x) for x in result.stdout.splitlines()]
        require(len(values) == len(analytic) and not result.stderr, f"gradient output on {target}")
        diff = [abs(x - y) for x, y in zip(values, analytic)]
        require(all(e <= tolerance for e in diff), f"analytic gradient mismatch on {target}")
        require(all(abs(x - y) < 1e-7 for x, y in zip(values, numeric)),
                f"finite difference mismatch on {target}")
        errors[target] = max(diff)
    return {"valuesPerTarget": len(analytic), "tolerance": tolerance, "maxAbsoluteError": errors}


def migrate(cli, previous, work, expected):
    """Use a real older CLI to generate the lock, registry and both build records."""
    version = run(previous, "--version").stdout.decode().strip()
    require(version == f"shiki {expected}", version)
    work.mkdir()
    app, store, lib = work / "app", work / "store", work / "numbers"
    run(previous, "new", app)
    run(previous, "new", lib, "--lib")
    run(previous, "publish", lib, "--registry", store)
    with (app / "shiki.toml").open("a", encoding="utf-8") as manifest:
        manifest.write('numbers = "^0.1"\n')
    (app / "src/main.shiki").write_text(
        'import numbers\nfn main() effects { Console } { println(numbers.double(21)) }\n',
        encoding="utf-8")
    run(previous, "lock", app, "--registry", store)
    lock = (app / "shiki.lock").read_bytes()
    store.rename(work / "unavailable")
    for tool in [previous, cli]:
        require(run(tool, "run", app, "--offline").stdout == b"42\n", "offline execution")
    require((app / "shiki.lock").read_bytes() == lock, "lock was rewritten")
    artifacts = {}
    for target in ["native", "wasm"]:
        binary, record = work / target, work / (target + ".json")
        metadata = run(previous, "build", app, "--offline", "--target", target,
                       "-o", binary, "--format=json").stdout
        record.write_bytes(metadata)
        info = json.loads(metadata)
        require(info["sha256"] == digest(binary.read_bytes()) and info["abiVersion"] == 3, info)
        verify = [cli, "abi", binary, "--metadata", record]
        run(*verify, status=1)
        require(json.loads(run(*verify, "--compatible").stdout) == info, target)
        for key, value in [("abiVersion", 4), ("target", "unknown"), ("features", ["experimental"]),
                           ("compilerVersion", "2.0.0"), ("compilerVersion", "1.0.0-unknown")]:
            record.write_text(json.dumps({**info, key: value}), encoding="utf-8")
            run(*verify, "--compatible", status=1)
        record.write_bytes(metadata)
        with binary.open("ab") as f:
            f.write(b"\0")
        run(*verify, "--compatible", status=1)
        artifacts[target] = info["sha256"]
    return {"previous": version, "lockSha256": digest(lock), "artifacts": artifacts}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--previous", type=Path)
    parser.add_argument("--development", type=Path)
    parser.add_argument("--backends-only", action="store_true",
                        help="Run only the 4-target differential backend oracle and diagnostic suite.")
    args = parser.parse_args()
    cli = args.cli.resolve()
    if args.backends_only:
        with tempfile.TemporaryDirectory() as tmp:
            checks = check_backends(cli, Path(tmp))
        print(json.dumps({"schemaVersion": 1, "status": "passed", "oracle": checks}, indent=2, sort_keys=True))
        return
    if args.previous is None or args.development is None:
        parser.error("--previous and --development are required unless --backends-only is set")
    snapshot = ROOT / "specification/edition-2026.json"
    comparison = json.loads(run(cli, "compat", "--against", snapshot).stdout)
    require(comparison["compatible"] and comparison["edition"] == "2026", comparison)
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        checks = check_backends(cli, work)
        text_math = scalar_text(cli, work)
        fft = fourier(cli, work)
        linear = linear_systems(cli, work)
        grad = gradients(cli, work)
        migration = migrate(cli, args.previous.resolve(), work / "v09", "0.9.0-dev")
        development = args.development.resolve()
        old_snapshot = work / "development.json"
        old_snapshot.write_bytes(run(development, "compat").stdout)
        legacy = json.loads(run(cli, "compat", "--against", old_snapshot).stdout)
        require(legacy["compatible"] and legacy["edition"] == comparison["edition"]
                and legacy["methodsChecked"] == len(json.loads(old_snapshot.read_bytes())["methods"]),
                "development snapshot mismatch")
        dev_migration = migrate(cli, development, work / "dev", "1.0.0-dev")
    report = {
        "schemaVersion": 1, "status": "passed", "kind": "black-box",
        "revision": os.environ.get("GITHUB_SHA"), "runId": os.environ.get("GITHUB_RUN_ID"),
        "compiler": run(cli, "--version").stdout.decode().strip(), "cliSha256": digest(cli.read_bytes()),
        "platform": platform.platform(), "python": platform.python_version(),
        "rustc": run("rustc", "--version").stdout.decode().strip(),
        "node": run("node", "--version").stdout.decode().strip(),
        "compatibility": comparison, "oracle": checks, "scalarText": text_math, "fourier": fft,
        "gradients": grad, "linearSystems": linear, "migration": migration,
        "developmentMigration": dev_migration, "developmentCompatibility": legacy,
    }
    print(json.dumps(report, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
