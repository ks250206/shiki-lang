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


def check_backends(cli, work):
    source = work / "oracle.shiki"
    program, expected = oracle()
    source.write_bytes(program)
    results = {}
    for target in TARGETS:
        out = run(cli, "run", source, "--target", target)
        require(out.stdout == expected and not out.stderr, f"oracle mismatch on {target}")
        results[target] = digest(out.stdout)

    for expr, code in [("Int.MAX + 1", "SHK-R001"), ("1 / 0", "SHK-R002")]:
        prefix = '\ufefffn main() effects { Console } {\r\n  println("式")\r\n  println('
        source.write_bytes((prefix + expr + ")\r\n}\r\n").encode())
        for target in TARGETS:
            out = run(cli, "run", source, "--target", target, "--format=json", status=1)
            d = json.loads(out.stderr)
            require(out.stdout == "式\n".encode(), f"{target}: effect order")
            require(d["schemaVersion"] == 1 and d["code"] == code and d["severity"] == "error"
                    and d["suggestedFixes"] == [] and d["message"], f"{target}: {d}")
            require(d["span"] == {"file": str(source), "startByte": len(prefix.encode()),
                                  "endByte": len((prefix + expr).encode())}, f"{target}: {d}")
    return {"seed": SEED, "valuesPerTarget": len(expected.splitlines()),
            "programSha256": digest(program), "expectedSha256": digest(expected),
            "observedSha256": results, "trapChecks": 2 * len(TARGETS)}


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
    targets = [*TARGETS, "js"]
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
    parser.add_argument("--previous", type=Path, required=True)
    parser.add_argument("--development", type=Path, required=True)
    args = parser.parse_args()
    cli = args.cli.resolve()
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
