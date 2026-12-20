"""Differential checks at the canonical boundary, with arbitrary-precision integers."""
import math
import os
from pathlib import Path
import random
import subprocess
import sys

from wasmtime import Engine, Store, Trap, WasmtimeError
from wasmtime.component import Component, Linker

widths = ["U8", "I8", "U16", "I16", "U32", "I32", "U64", "I64", "U128", "I128"]
floats = {"F16": 10, "BF16": 7, "F32": 23}
ops = dict(add="+", sub="-", mul="*", div="/", rem="%", shl="<<", shr=">>",
           band="&", bor="|", bxor="^")
source = """
@derive(Eq, Ord)
struct Wrap { k: U64 }
@derive(Eq, Ord)
enum Kind { A(U64), B }
pub fn structural(a: U64, b: U64) -> Bool {
  let x = Wrap { k: a }
  let y = Wrap { k: b }
  let u = Kind.A(a)
  let v = Kind.A(b)
  (a, 0) < (b, 0) && (b, 0) >= (a, 0) &&
    x < y && x <= y && y > x && y >= x && u < v && u <= v && v > u && v >= u
}
pub fn constants() -> (U64, I128, U128) {
  (9223372036854775807u64 + 1u64, I128.MIN + 1i128, U128.MAX - 1u128)
}
pub fn is_zero(a: U64) -> Bool { match a { 0 => true, _ => false } }
pub fn is_one(a: U128) -> Bool { match a { 1u128 => true, _ => false } }
pub fn label(a: U64) -> String { a.to_string() }
pub fn message(a: U64) -> String { f"value={a}" }
pub fn small(a: U8, b: U8) -> U8 { (a + b) - 200u8 }
pub fn update(a: U8, b: U8) -> U8 {
  let mut x = a
  x += b
  x - b
}
pub fn array_lt(a: Array[U64], b: Array[U64]) -> Array[Bool] { a < b }
pub fn broadcast(a: Array[U64], b: U64) -> Array[U64] { a + b }
pub fn order(a: Array[Array[U64]]) -> Array[Array[U64]] {
  a.sort_by_key(fn(x: Array[U64]) { x })
}
"""
for t in widths:
    suffix = t.lower()
    for name, op in ops.items():
        source += f"pub fn {name}_{suffix}(a: {t}, b: {t}) -> {t} {{ a {op} b }}\n"
    source += f"""
pub fn invert_{suffix}(a: {t}) -> {t} {{ ~a }}
pub fn mid_{suffix}(a: {t}, b: {t}) -> {t} {{ (a + b) - b }}
pub fn cmp_{suffix}(a: {t}, b: {t}) -> (Bool, Bool, Bool, Bool, Bool, Bool) {{
  (a == b, a != b, a < b, a <= b, a > b, a >= b)
}}
"""
    if t.startswith("I"):
        source += f"pub fn neg_{suffix}(a: {t}) -> {t} {{ -a }}\n"
        source += f"pub fn divmid_{suffix}(a: {t}, b: {t}) -> {t} {{ (a / b) - 1{suffix} }}\n"
        source += f"pub fn negmid_{suffix}(a: {t}) -> {t} {{ -a - 1{suffix} }}\n"
    if t in ("U64", "U128", "I128"):
        for name, ty in [("map", f"Map[{t}, String]"), ("set", f"Set[{t}]")]:
            source += f"pub fn {name}_{suffix}(a: {ty}) -> {ty} {{ a }}\n"
for t in floats:
    suffix = t.lower()
    source += f"""
pub fn chain_{suffix}(a: {t}, b: {t}, c: {t}, d: {t}) -> {t} {{ a + b + c + d }}
pub fn rounded_{suffix}(a: F64) -> {t} {{ a.to_{suffix}() }}
pub fn calc_{suffix}(a: {t}, b: {t}) -> (F64, F64, F64, F64, F64, F64) {{
  ((a + b).to_f64(), (a - b).to_f64(), (a * b).to_f64(),
   (a / b).to_f64(), (a % b).to_f64(), (-a).to_f64())
}}
"""
Path("numbers.shiki").write_text(source)
engine = Engine()
mask = 2**64 - 1


def reset():
    global store, instance
    store = Store(engine)
    instance = Linker(engine).instantiate(store, component)


def call(name, *args):
    f = instance.get_func(store, name)
    assert f is not None, name
    value = f(store, *args)
    f.post_return(store)
    return value


def trap(name, *args):
    try:
        call(name, *args)
    except (Trap, WasmtimeError) as error:
        assert "wasm trap" in str(error), (name, args, error)
        # A failed canonical call poisons the instance.
        reset()
    else:
        raise AssertionError((name, args, "expected trap"))


def integers(t):
    bits = int(t[1:])
    signed = t.startswith("I")
    lo = -(1 << (bits - 1)) if signed else 0
    hi = lo + (1 << bits) - 1

    def wire(x):
        return (x & mask, (x >> 64) & mask) if bits == 128 else x

    def wrap(x):
        return (x - lo) % (1 << bits) + lo

    def check(name, expected, *args):
        fn = name + "-" + t.lower()
        values = [wire(x) for x in args]
        if expected is None or not lo <= expected <= hi:
            trap(fn, *values)
        else:
            result = call(fn, *values)
            assert result == wire(expected), (fn, args, result, wire(expected))

    check("mid", None, hi, 1)
    check("add", hi + 1, hi, 1)
    check("sub", lo - 1, lo, 1)
    check("mul", hi * 2, hi, 2)
    check("mul", None, 1 << (bits // 2), 1 << (bits // 2))
    check("div", None, 1, 0)
    check("rem", None, 1, 0)
    if signed:
        check("neg", None, lo)
        check("negmid", None, lo)
        check("divmid", None, lo, -1)
        check("neg", -hi, hi)
        for name in ("div", "rem", "mul"):
            check(name, None, lo, -1)
        check("mul", lo, lo, 1)
        check("mul", lo, lo // 2, 2)
    else:
        check("add", hi // 2 + 1, hi // 2, 1)
        check("mul", 1 << (bits - 1), 1 << (bits - 1), 1)
        check("mul", 3 << (bits - 2), 1 << (bits - 2), 3)

    for a in (lo, hi, 0, wrap(200)):
        check("invert", wrap(~a), a)
        for n in sorted({0, 1, bits - 1, bits, 63, 64, 65, hi, lo}):
            check("shl", wrap(a << n) if 0 <= n < bits else None, a, n)
            check("shr", a >> n if 0 <= n < bits else None, a, n)

    rng = random.Random(bits)
    cases = [(hi, 2), (hi, hi), (lo, hi), (1, hi), (0, 1), (lo, 3)]
    if bits == 128:
        cases.extend([(mask, 1), (mask + 1, mask), (hi, mask + 2), (mask, mask)])
        for n in (1, 31, 63, 64, 65, 97, 126):
            check("mul", (2**n - 1) * (2**(127 - n) - 1), 2**n - 1, 2**(127 - n) - 1)
            if not signed:
                check("mul", None, 2**n, 2**(128 - n))
    for _ in range(12):
        cases.append((rng.randint(lo, hi), rng.randint(lo, hi) or 1))
    for a, b in cases:
        check("add", a + b, a, b)
        check("sub", a - b, a, b)
        check("mul", a * b, a, b)
        q = (abs(a) // abs(b)) * (-1 if (a < 0) != (b < 0) else 1)
        check("div", q, a, b)
        check("rem", a - q * b, a, b)
        check("band", a & b, a, b)
        check("bor", a | b, a, b)
        check("bxor", a ^ b, a, b)
        cmp = call("cmp-" + t.lower(), wire(a), wire(b))
        assert cmp == (a == b, a != b, a < b, a <= b, a > b, a >= b), (t, a, b, cmp)

    if t in ("U64", "U128", "I128"):
        keys = sorted({lo, 0, 1, hi, hi // 2, hi // 2 + 1, mask, 1 << 63})
        items = [(wire(k), str(k)) for k in keys]
        assert call("map-" + t.lower(), items[::-1]) == items
        values = [key for key, _ in items]
        assert call("set-" + t.lower(), values[::-1] + [wire(1)]) == values


def floating(t, fraction):
    name = t.lower()
    ulp = 2.0**-fraction
    delta = ulp / 4
    assert call("chain-" + name, 1., delta, delta, delta) == 1.
    # Observe intermediate values before the export can round them.
    result = call("calc-" + name, 1. + ulp, 1. + 2 * ulp)
    assert result == (2. + 4 * ulp, -ulp, 1. + 3 * ulp, 1. - ulp, 1. + ulp, -1. - ulp), (name, result)
    assert call("calc-" + name, -7., 2.)[4] == -1.
    assert math.isnan(call("calc-" + name, 1., 0.)[4])
    assert math.copysign(1., call("calc-" + name, 0., 2.)[5]) < 0

    def rounded(x):
        return call("rounded-" + name, x)

    # Either side of a midpoint. Demoting through f32 first would
    # produce the tie for both neighbors when testing F16 and BF16.
    tie = 1. + ulp / 2
    assert rounded(tie) == 1.
    assert rounded(math.nextafter(tie, 2.)) == 1. + ulp
    assert rounded(math.nextafter(-tie, -2.)) == -1. - ulp
    assert rounded(1. + 1.5 * ulp) == 1. + 2 * ulp
    unit = 2.0**((-14 if t == "F16" else -126) - fraction)
    assert rounded(unit / 2) == 0.
    assert rounded(math.nextafter(unit / 2, 1.)) == unit
    assert rounded(1.5 * unit) == 2 * unit
    assert rounded(2.**(16 if t == "F16" else 128)) == math.inf
    assert math.isnan(rounded(math.nan))
    # Probe both midpoint parities across the full normal exponent range.
    limit = 15 if t == "F16" else 127
    for exp in range(1 - limit, limit + 1):
        base = 2.**exp
        step = base * ulp
        for n in (0, 1):
            tie = base + (n + .5) * step
            assert rounded(tie) == base + (n + n % 2) * step
            assert rounded(math.nextafter(tie, 0.)) == base + n * step
            assert rounded(math.nextafter(tie, math.inf)) == base + (n + 1) * step


env = dict(os.environ, RUSTC="/nonexistent/rustc", CARGO="/nonexistent/cargo")
for flags in ([], ["--frontend", "stage0"]):
    # Unsigned negation is a type error, even when the operand could be zero.
    for ty in widths:
        if ty.startswith("U"):
            Path("minus.shiki").write_text(f"pub fn negate(a: {ty}) -> {ty} {{ -a }}")
            proc = subprocess.run([sys.argv[1], "build", "minus.shiki", "--target", "component", *flags],
                                  env=env, capture_output=True, text=True)
            assert proc.returncode and "SHK-T001" in proc.stderr, (ty, proc)
    subprocess.run([sys.argv[1], "build", "numbers.shiki", "--target", "component", *flags],
                   env=env, check=True)
    component = Component.from_file(engine, "numbers.component.wasm")
    assert not component.type.imports(engine)
    reset()
    for ty in widths:
        integers(ty)
    for ty, places in floats.items():
        floating(ty, places)
    trap("small", 200, 100)
    trap("update", 200, 100)
    assert call("structural", 1, mask)
    assert not call("structural", mask, 1)
    assert call("constants") == (2**63, (1, 2**63), (mask - 1, mask))
    assert call("is-zero", 0) and not call("is-zero", 2**63)
    assert call("is-one", (1, 0)) and not call("is-one", (1, 1))
    assert call("broadcast", [1, 2**63 - 1], 1) == [2, 2**63]
    trap("broadcast", [mask], 1)
    assert call("label", mask) == str(mask)
    assert call("message", mask) == "value=" + str(mask)
    assert call("array-lt", [1, mask], [mask, 1]) == [True, False]
    trap("array-lt", [1], [])
    assert call("order", [[mask], [1, mask], [1]]) == [[1], [1, mask], [mask]]
