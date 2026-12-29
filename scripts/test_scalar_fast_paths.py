#!/usr/bin/env python3
"""Run with a built CLI and SHIKI_STAGE2_BIN. Repeat --target to limit the backends."""

import argparse
import math
import operator
import os
import random
import struct
import subprocess
import tempfile
from fractions import Fraction
from pathlib import Path


def endpoint(value, upper):
    """Round an exact rational to the tight enclosing binary64 endpoint."""
    try:
        rounded = float(value)
    except OverflowError:
        return None
    if (upper and rounded < value) or (not upper and rounded > value):
        rounded = math.nextafter(rounded, math.inf if upper else -math.inf)
    if not math.isfinite(rounded):
        return None
    return str(struct.unpack(">Q", struct.pack(">d", rounded))[0])


def intervals():
    pairs = [
        (0.0, 0.0), (-0.0, 0.1), (-3.0, -0.5), (-1.0, 1.0), (1.0, 3.0),
        (0.1, 0.1), (5e-324, 1e-310), (-5e-324, 5e-324),
        (1e308, 1.7976931348623157e308), (-1e60, 1e-60),
    ]
    rng = random.Random(1001)
    for _ in range(14):
        pairs.append(sorted(math.ldexp(rng.uniform(-1, 1), rng.randint(-192, 192)) for _ in range(2)))
    expected = ["non-finite interval endpoint"] * 2 + ["reversed interval"]
    for a in pairs:
        for b in pairs:
            for op in (operator.add, operator.sub, operator.mul, operator.truediv):
                if op is operator.truediv and b[0] <= 0 <= b[1]:
                    expected.append("divisor interval contains zero")
                    continue
                values = [op(Fraction(x), Fraction(y)) for x in a for y in b]
                bounds = endpoint(min(values), False), endpoint(max(values), True)
                expected.extend(["interval has no finite enclosure"] if None in bounds else bounds)
    source = """import std.exact
fn show(r: Result[exact.Interval, String]) effects { Console } {
  match r {
    Ok(x) => { println(x.lower().to_bits()); println(x.upper().to_bits()) },
    Err(e) => println(e),
  }
}
fn main() effects { Console } {
  show(exact.interval(0.0 / 0.0, 1.0))
  show(exact.interval(1.0, 1.0 / 0.0))
  show(exact.interval(2.0, 1.0))
  let inputs = [INPUTS]
  for (x, y) in inputs {
    let a = exact.interval(x, y).unwrap()
    for (u, v) in inputs {
      let b = exact.interval(u, v).unwrap()
      show(a.add(b))
      show(a.sub(b))
      show(a.mul(b))
      show(a.div(b))
    }
  }
}
"""
    return source.replace("INPUTS", ", ".join(f"({x}, {y})" for x, y in pairs)), expected


SCALARS = """import std.control
@bitfield(U16, msb0)
struct High { @bits(4) mode: U8, @bits(3) channel: U32 }
@bitfield(U16, lsb0)
struct Low { @bits(4) mode: U8, @bits(3) channel: U32 }
affine newtype Distance = F64
linear newtype Token = F64
fn step(t: Token) -> Token { Token(t.value() + 1.0) }
fn checked(x: Int) -> Result[Int, String] { if x < 0 { Err("neg") } else { Ok(2 * x) } }
fn pair(x: Int) -> Result[Int, String] { Ok(checked(x)? + checked(3)?) }
fn main() effects { Console } {
  let n = I32.MIN
  println((n >> 31, I32.MAX << 1, n ^ I32.MAX, (-2147483649).to_i32(), 2147483648.to_i32()))
  println((High.from_bits(0xa600).unwrap().channel, Low.from_bits(58).unwrap().mode))
  println((High.from_bits(1).is_err(), Low.from_bits(256).is_err()))
  let saved = pair(1)
  println([saved, pair(-1), saved])
  let xs = [Quantity[F64, Meter](2.0)]
  let x = xs[0]
  let read = fn() { x.to(Meter) }
  println((x + x, x == xs[0], read(), step(Token(2.0)).value(), Distance(2.5).value()))
  let p = control.pid(control.pid_config(1.0, 0.1, 0.2, -10.0, 10.0).unwrap())
  let (u, q) = p.step(2.0, 1.0, 1.0).unwrap()
  println((u, p.prev_measurement, q.prev_measurement, p.step(1.0, 0.0, 0.0).is_err()))
  let k = control.kalman_1d(0.0, 1.0, 0.01, 0.1).unwrap()
  println((k.predict(1.0 / 0.0).is_err(), k.update(0.0 / 0.0).is_err()))
}
"""
SPARSE = """import std.sparse
fn main() effects { Console } {
  let matrix = sparse.coo(2, 2, [0, 1, 1], [0, 0, 1], [-1.5, 2.0, 3.0]).unwrap()
  println(sparse.mul(matrix, [2.0, -1.0]).unwrap())
}
"""
DISPATCH = """trait Shape { fn area(self: Self) -> Int }
struct Circle { r: Int }
struct Rect { w: Int, h: Int }
impl Shape for Circle { fn area(self: Self) -> Int { 3 * self.r * self.r } }
impl Shape for Rect { fn area(self: Self) -> Int { self.w * self.h } }
enum Value { A(Int), B(Int, Int) }
enum Payload { Named(String), Empty }
fn main() effects { Console } {
  let mut xs: Array[dyn Shape] = [Circle { r: 3 }, Rect { w: 7, h: 4 }]
  let saved = xs
  let next: dyn Shape = Circle { r: 1 }
  xs = xs.push(next)
  println((xs[2].area(), saved[0].area(), saved[1].area()))
  let vs = [Value.A(7), Value.B(3, 2)]
  for i in 0..<vs.len() { println(match vs[i] { Value.A(n) => n, Value.B(a, b) => a * b }) }
  let old = [Payload.Named("hello"), Payload.Empty]
  println((old.push(Payload.Named("world")), old))
}
"""


def native_loop(cli, directory):
    path = Path(directory) / "loop.shiki"
    binary = path.with_suffix("")
    path.write_text("""import std.control
@bitfield(U16, lsb0)
struct Reg { @bits(4) mode: U8, @bits(3) channel: U32 }
fn checked(x: Int) -> Result[Int, String] { if x < 0 { Err("neg") } else { Ok(x) } }
fn pair(x: Int) -> Result[Int, String] { Ok(checked(x)? + checked(1)?) }
fn main() effects { Console } {
  let mut p = control.pid(control.pid_config(0.2, 0.1, 0.05, -1.0, 1.0).unwrap())
  let mut k = control.kalman_1d(0.0, 1.0, 0.01, 0.1).unwrap()
  for i in 0..<1000 {
    let r = Reg.from_bits((i & 127).to_u16().unwrap()).unwrap()
    let z = pair(r.mode.to_int().unwrap()).unwrap_or(0)
    let (output, next) = p.step(1.0, k.state, 0.01).unwrap()
    p = next
    k = k.predict(output * 0.01).unwrap().update(z.to_f64()).unwrap()
  }
  println(k.state.is_finite())
}
""")
    subprocess.run([cli, "build", path, "--target", "native", "--release", "-o", binary], check=True)
    run = subprocess.run([binary], env=dict(os.environ, SHIKI_NATIVE_COUNTS="full"),
                         text=True, capture_output=True, check=True)
    fields = run.stderr.split()
    if run.stdout != "true\n" or "alloc_count=0" not in fields or "retain_count=0" not in fields:
        raise AssertionError((run.stdout, run.stderr))
    print("native allocation counts passed")


def traps(cli, directory, targets):
    # An error in a devirtualized method retains the implementation's site.
    path = Path(directory) / "trap.shiki"
    for expr, diagnostic in [
        ("I32.MAX + 1", "SHK-R001"), ("I32.MIN - 1", "SHK-R001"),
        ("I32.MIN * 2", "SHK-R001"), ("I32.MAX >> 32", "SHK-R001"),
        ("I32.MAX << -1", "SHK-R001"), ("I32.MAX / 0", "SHK-R002"),
        ("2147483648.to_i32().unwrap()", "SHK-R003"), ("I32.MIN / -1", "SHK-R001"),
        (None, "SHK-R002"),
    ]:
        if expr is None:
            source = DISPATCH.replace("self.w * self.h", "self.w / (self.h - 4)")
            site = ":5:52"
        else:
            source = "fn main() effects { Console } {\n  println(" + expr + ")\n}\n"
            site = ":2:11"
        path.write_text(source)
        for target in targets:
            result = subprocess.run([cli, "run", path, "--target", target], capture_output=True, text=True)
            if result.returncode == 0 or f"{site}: error[{diagnostic}]" not in result.stderr:
                raise AssertionError(f"{expr} {target}: {result.stderr}")
    print("trap locations passed")


def ownership(cli, directory):
    path = Path(directory) / "ownership.shiki"
    for kind in ("linear", "affine"):
        for twice in (True, False):
            use = "println((x.value(), x.value()))" if twice else "println(0)"
            path.write_text(f"{kind} newtype Handle = F64\nfn main() effects {{ Console }} {{\n"
                            f"  let x = Handle(1.0)\n  {use}\n}}\n")
            result = subprocess.run([cli, "check", path], capture_output=True, text=True)
            rejected = twice or kind == "linear"
            if bool(result.returncode) != rejected or (rejected and "SHK-T013" not in result.stderr):
                raise AssertionError(f"{kind} {use}: {result.stderr}")
    print("ownership passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", default="target/release/shiki")
    parser.add_argument("--target", action="append")
    args = parser.parse_args()
    cases = {
        "intervals": intervals(),
        "scalars": (SCALARS, [
            "(-1, -2, -1, None, None)", "(3, 10)", "(true, true)",
            '[Ok(8), Err("neg"), Ok(8)]', "(4 Meter, true, 2, 3, 2.5)",
            "(1.1, None, Some(1), true)", "(true, true)",
        ]),
        "sparse": (SPARSE, ["[-3, 1]"]),
        "dispatch": (DISPATCH, [
            "(3, 27, 28)", "7", "6", '([Named("hello"), Empty, Named("world")], [Named("hello"), Empty])',
        ]),
    }
    targets = args.target or ["interpreter", "native", "wasm-gc", "wasm", "js"]
    with tempfile.TemporaryDirectory() as directory:
        for name, (source, expected) in cases.items():
            path = Path(directory) / f"{name}.shiki"
            path.write_text(source)
            for target in targets:
                result = subprocess.run(
                    [args.cli, "run", path, "--target", target], check=True,
                    stdout=subprocess.PIPE, text=True,
                )
                actual = result.stdout.splitlines()
                for i, (got, want) in enumerate(zip(actual, expected, strict=True)):
                    if got != want:
                        raise AssertionError(f"{name} {target} line {i+1}: {got!r} != {want!r}")
                print(f"{name} {target} passed")
        if "native" in targets:
            native_loop(args.cli, directory)
        traps(args.cli, directory, targets)
        ownership(args.cli, directory)


if __name__ == "__main__":
    main()
