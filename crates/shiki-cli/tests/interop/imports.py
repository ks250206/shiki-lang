# ADR 0364, #669. The Component Model host lowers and lifts every shape that
# crosses an import. It also allocates through the exported cabi_realloc.
import wasmtime
from wasmtime import Engine, FuncType, Module, Store, Trap, ValType, WasmtimeError
from wasmtime.component import Component, Linker, Record, Variant

engine = Engine()
component = Component.from_file(engine, "imports.component.wasm")
notes = []
seen = []
joins = []


def entry(key, marks, weight):
    row = Record()
    row.key, row.marks, row.weight = key, marks, weight
    return row


def swap(_store, e):
    seen.append((e.key, e.marks, e.weight))
    return entry(e.key[::-1], [e.key, *e.marks], None if e.weight is None else -e.weight)


def echo(_store, r):
    seen.append(r)
    return r


def join(_store, xs, sep):
    joins.append(None)
    return sep.join(xs)


def fresh(now=lambda _: -(2**63), get=lambda _, key: f"[{key}]"):
    linker = Linker(engine)
    with linker.root() as root:
        root.add_func("now", now)
        root.add_func("note", lambda _, s: notes.append(s))
        root.add_func("join", join)
        root.add_func("swap", swap)
        for name in ("pick", "accept", "dive"):
            root.add_func(name, echo)
        root.add_func("mix", lambda _, *xs: xs == (True, "🫖", -7, 1.5, 2**64 - 1))
        root.add_func("wide", lambda _, *xs: "".join(xs))
        with root.add_instance("ops") as ops:
            ops.add_func("get", get)
    store = Store(engine)
    return store, linker.instantiate(store, component)


store, instance = fresh()


def call(name, *args):
    function = instance.get_func(store, name)
    value = function(store, *args)
    function.post_return(store)
    return value


def check(expected, name, *args):
    got = call(name, *args)
    assert got == expected, (name, args, got)


def refused(function, *args):
    try:
        function(*args)
    except (Trap, WasmtimeError) as error:
        return str(error)
    raise AssertionError("expected a trap")


check(-(2**63), "clock")
check(None, "note", "日本🫖")
assert notes == ["日本🫖"], notes
outer = ["日本", "", "x" * 300]
line = "-".join(outer)
for n in (1, 3, 10_000):
    joins.clear()
    check([*outer, line, f"[{line}]"], "relay", outer, n)
    assert len(joins) == n, len(joins)
got = call("swap", entry("abc", ["m", "🫖"], 2**62))
assert (got.key, got.marks, got.weight) == ("abccbaabc", ["cba", "abc", "m", "🫖"], -(2**62))
assert seen == [("abc", ["m", "🫖"], 2**62), ("cba", ["abc", "m", "🫖"], -(2**62))]
got = call("swap", entry("", [], None))
assert (got.key, got.marks, got.weight) == ("", ["", ""], None)
# Each case places a different type in the same joined flat slots.
for name, r in (
    ("pick", Variant("missing")),
    ("pick", Variant("pair", (-(2**63), "ok"))),
    ("pick", Variant("voltage", -7.25)),
    ("pick", Variant("current", -12.5)),
    ("pick", Variant("unicode", "🫖")),
    ("pick", Variant("signal", True)),
    ("pick", Variant("small", -128)),
    # A nested discriminant shares its slot with a 64-bit case.
    ("accept", Variant("nested", 7)),
    ("accept", Variant("nested", 2**32 - 1)),
    ("accept", Variant("nested", None)),
    ("accept", Variant("large", -(2**63))),
    ("dive", Variant("shade", Variant("light"))),
    ("dive", Variant("shade", Variant("dark"))),
    ("dive", Variant("outcome", 2**32 - 1)),
    ("dive", Variant("outcome", "🫖")),
    ("dive", Variant("ratio", -1.5)),
    ("dive", Variant("ratio", None)),
    ("dive", Variant("large", -7.25)),
):
    check(r, name, r)
    passed = seen.pop()
    assert passed == r, (r, passed)
got = call("pick", Variant("found", entry("k", ["a", "b"], -5))).payload
assert (got.key, got.marks, got.weight) == ("k", ["a", "b"], -5)
check(True, "mix", True, "🫖", -7, 1.5, 2**64 - 1)
check(False, "mix", True, "🫖", 7, 1.5, 2**64 - 1)
check("abcdefghia", "wide", *"abcdefghi")
check("[k][k!][>k]", "values", "k")
check("[[k]]kk", "both", "k")
check(-(2**63), "fail", 1)

# After any trap the host never enters the instance again. This includes its
# cabi_realloc, which the Core guest leaves open after a trap in an import:
# `twice` needs it to pass its argument, and does not reach the guest.
poisoned = "cannot enter component instance"
message = refused(call, "fail", 0)
assert poisoned not in message, message
for name, args in (("fail", (1,)), ("clock", ()), ("twice", ("x",))):
    message = refused(call, name, *args)
    assert poisoned in message, message


def broken(*_):
    entered.append(True)
    raise Trap("host import trap")


entered = []
for name, args in (("clock", ()), ("values", ("k",))):
    store, instance = fresh(now=broken, get=broken)
    check("xx", "twice", "x")
    entered.clear()
    message = refused(call, name, *args)
    assert "host import trap" in message and poisoned not in message, message
    for later, values in (("twice", ("x",)), ("clock", ()), (name, args)):
        message = refused(call, later, *values)
        assert poisoned in message, message
    assert len(entered) == 1, entered
# A new instance is not affected.
store, instance = fresh()
check("xx", "twice", "x")


# A refused memory.grow must not free the block that was to be resized. Only
# an import can catch this trap and go on, and only a store can limit memory.
def shrunk(caller):
    allocate = caller.get("cabi_realloc")
    first = allocate(caller, 0, 0, 1, 8)
    message = refused(allocate, caller, first, 8, 1, 2**24)
    second = allocate(caller, 0, 0, 1, 8)
    refusals.append((first, second, message))
    return 5


refusals = []
module = Module.from_file(engine, "imports.wasm")
linker = wasmtime.Linker(engine)
linker.define_func("$root", "now", FuncType([], [ValType.i64()]), shrunk, access_caller=True)
for item in module.imports:
    if item.name != "now":
        linker.define_func(item.module, item.name, item.type, lambda *_: None)
store = Store(engine)
store.set_limits(memory_size=2**22)
core = linker.instantiate(store, module).exports(store)
got = core["clock"](store)
assert got == 5, got
((first, second, message),) = refusals
assert "unreachable" in message, message
assert second >= first + 8, (first, second)
