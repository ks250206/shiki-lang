"""ADR 0364, #677. A Component Model host exchanges every compound type."""
import sys

from wasmtime import Engine, Store, Trap, WasmtimeError
from wasmtime.component import Component, FuncType, Linker, Record, Variant

engine = Engine()
component = Component.from_file(engine, sys.argv[1])
API = "acme:compound/api@1.0.0"
imports = {name: item.ty for name, item in component.type.imports(engine).items()}
root_names = [name for name, ty in imports.items() if isinstance(ty, FuncType)]
seen, answers = [], []


class HostError(Exception):
    pass


def host(_store, *args):
    seen.append(args)
    answer = answers.pop(0)
    return answer(*args) if callable(answer) else answer


def start(given=host):
    linker = Linker(engine)
    with linker.root() as root:
        for name in root_names:
            root.add_func(name, given)
        with root.add_instance(API) as api:
            for name, item in imports[API].exports(engine).items():
                if isinstance(item.ty, FuncType):
                    api.add_func(name, given)
    store = Store(engine)
    return store, linker.instantiate(store, component)


store, instance = start()


def call(name, *args):
    function = instance.get_func(store, name)
    assert function is not None, name
    value = function(store, *args)
    function.post_return(store)
    return value


def refused(function, *args):
    try:
        function(*args)
    except (Trap, WasmtimeError, HostError) as error:
        return str(error)
    raise AssertionError(f"expected a trap for {args}")


def record(**fields):
    out = Record()
    for name, value in fields.items():
        setattr(out, name, value)
    return out


def plain(value):
    if isinstance(value, Record):
        return {k: plain(v) for k, v in vars(value).items()}
    if isinstance(value, Variant):
        return value.tag, plain(value.payload)
    if isinstance(value, (list, tuple)):
        return [plain(v) for v in value]
    return value


def same(actual, expected, what):
    assert plain(actual) == plain(expected), (what, plain(actual), plain(expected))


texts = ["", "a", "日本🫖", "x" * 70_000]
points = [record(x=-(2**31), y=-0.5, on=True), record(x=2**31 - 1, y=1e300, on=False)]
lines = [record(label="", points=[], next=None), record(label="線", points=points * 3, next=points[0])]
# Python passes the bare payload of a variant whose cases have distinct types.
shapes = [Variant("empty"), Variant("dot", points[0]), Variant("tag", "🫖"), Variant("half", -1.5),
          Variant("many", [0, 65535]), Variant("pair", (-(2**63), "ok")), Variant("maybe", 2**64 - 1),
          Variant("maybe", None), Variant("sign", True), Variant("sign", False), Variant("color", "blue")]


def labels(n):
    return [set(), {f"l{i}" for i in range(n)}, {"l0"}, {f"l{n - 1}"}, {f"l{i}" for i in range(0, n, 3)}]


def every(n):
    return record(first=n, text=texts[n % 4], second=2**16 - 1, shape=shapes[n % len(shapes)], third=255 - n,
                  set={"a", "c"} if n % 2 else {"b"}, big=2**64 - 1 - n, rows=lines[: n % 3],
                  outcome=texts[:2] if n % 2 else shapes[(n * 7) % len(shapes)],
                  last=(n % 2 == 0, "🫖", 0.25))


values = {
    "text": texts,
    "words": [[], texts, [""]],
    "bytes": [b"", bytes(range(256))],
    "floats": [[], [0.5, -1e300]],
    "bools": [[], [True, False, True]],
    "chars": [["\0", "\ud7ff", "\ue000", "\U0010ffff"], []],
    "grid": [[], [[], ["a"], texts]],
    "point": points,
    "single": [record(only=-(2**15)), record(only=2**15 - 1)],
    "line": lines,
    "lines": [[], lines * 2],
    "shape": shapes,
    "shapes": [[], shapes],
    "only": ["one"],
    "color": ["red", "green", "blue"],
    "e256": ["c0", "c128", "c255"],
    "e257": ["c0", "c255", "c256"],
    "e257s": [[f"c{i}" for i in range(257)], []],
    "f8": labels(8),
    "f9": labels(9),
    "f32s": [labels(17), []],
    "full": labels(32),
    "maybe": [None, "", "🫖"],
    "maybe-point": [None, *points],
    "maybe-list": [None, [], [1, 2**32 - 1]],
    "outcome": [Variant("ok", "x"), Variant("err", "blue"), Variant("ok", "")],
    "ok-only": [2**32 - 1, None],
    "err-only": [None, "why"],
    "bare": [Variant("ok"), Variant("err")],
    "nested": [texts, *shapes],
    "pair": [(255, "x"), (0, "")],
    "twelve": [(255, 65535, 2**32 - 1, 2**64 - 1, -128, -(2**15), -(2**31), -(2**63), -0.5, 1e300, True, "🫖"),
               (0, 0, 0, 0, 127, 1, 2, 3, 1.5, -2.5, False, "\0")],
    "every": [every(n) for n in range(12)],
}



assert set(values) == {n[2:] for n in component.type.exports(engine) if n.startswith("w-")}
for name, items in values.items():
    for prefix in "iw":
        # Each value crosses in both directions, never beside itself.
        for i, value in enumerate(items):
            seen.clear()
            answers[:] = [items[i - 1]]
            got = call(f"{prefix}-{name}", value)
            same(seen, [(value,)], name)
            same(got, items[i - 1], name)

seen.clear()
answers[:] = ["結果"]
same(call("wide", "日"), "結果日", "wide")
same(seen, [("日", "b", "", "d", "e", "f", "g", "h", "日")], "wide")
seen.clear()
answers[:] = ["blue"]
same(call("eight", "x"), "blue", "eight")
same(seen, [("x", "b", "c", "d", "e", "f", "", "x")], "eight")
seen.clear()
answers[:] = [-(2**63)]
same(call("seventeen", 255), -(2**63), "seventeen")
same(seen, [(255, -2, 3, 4, 5, 0.5, 7, -8.25, 9, True, 11, "🫖", 13, -14, 15, 16, 255)], "seventeen")
for n in range(6):
    seen.clear()
    answers[:] = [None]
    same(call("many", every(n)), every(n), "many")
    row = record(x=-1, y=2.5, on=True)
    same(seen, [(every(n), record(label="row", points=[row, row], next=None), row)], "many")

# Section 3. A refinement holds at every depth, and a violation is a trap.
span = record(low=3, high=10)


def report(parts, area, name):
    return record(parts=bytes(parts), area=area, name=name)


for name, args, answer, expected in (
    ("share", [100], 0, 0),
    ("shares", [], bytes([100, 1]), 101),
    ("shares", [], b"", 0),
    ("reports", [], [report([1, 100], span, "a"), report([], None, "b")], "a:2+7;b:;"),
    ("reports", [], (99, "why"), "why99"),
):
    answers[:] = [answer]
    same(call(name, *args), expected, name)
for name, args, answer in (
    ("share", [1], 101),
    ("shares", [], bytes([100, 101])),
    ("reports", [], [report([1], span, "a"), report([101], None, "b")]),
    ("reports", [], [report([1], record(low=4, high=3), "a")]),
    ("reports", [], [report([1], None, "")]),
    ("reports", [], (101, "why")),
):
    answers[:] = [answer]
    message = refused(call, name, *args)
    assert "unreachable" in message, message
    refused(call, "safe")
    store, instance = start()

# A call back into the instance fails, and an error of the host ends it.
errors = []


def again(*_):
    errors.append(refused(call, "safe"))
    raise HostError


answers[:] = [again]
refused(call, "i-every", every(1))
assert len(errors) == 1, errors
refused(call, "safe")
store, instance = start()

# Ten thousand rounds of three compound calls inside one export. Nothing of
# the arguments of the export changes.
rounds = 0


def cheap(_store, *args):
    global rounds
    rounds += 1
    if len(args) == 2:
        assert args[1] == keep
        return args[0][-50:] + "x"
    return args[0]


store, instance = start(cheap)
keep = ["日本", "", "k" * 300]
got = call("stress", 10_000, keep)
assert rounds == 30_000, rounds
assert got == [*keep, "x" * 51, ",".join(keep)], got
print("ok")
