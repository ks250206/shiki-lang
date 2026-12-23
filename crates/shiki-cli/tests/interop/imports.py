# ADR 0364, #669. The Component Model host lowers and lifts every shape that
# crosses an import. It also allocates through the exported cabi_realloc.
from wasmtime import Engine, Store, Trap, WasmtimeError
from wasmtime.component import Component, Linker, Record, Variant

engine = Engine()
component = Component.from_file(engine, "imports.component.wasm")
notes = []
seen = []


def entry(key, marks, weight):
    row = Record()
    row.key, row.marks, row.weight = key, marks, weight
    return row


def swap(_store, e):
    seen.append((e.key, e.marks, e.weight))
    return entry(e.key[::-1], [e.key, *e.marks], None if e.weight is None else -e.weight)


def pick(_store, r):
    seen.append(r)
    return r


def fresh():
    linker = Linker(engine)
    with linker.root() as root:
        root.add_func("now", lambda _: -(2**63))
        root.add_func("note", lambda _, s: notes.append(s))
        root.add_func("join", lambda _, xs, sep: sep.join(xs))
        root.add_func("swap", swap)
        root.add_func("pick", pick)
        root.add_func("mix", lambda _, *xs: xs == (True, "🫖", -7, 1.5, 2**64 - 1))
        root.add_func("wide", lambda _, *xs: "".join(xs))
        with root.add_instance("ops") as ops:
            ops.add_func("get", lambda _, key: f"[{key}]")
    store = Store(engine)
    return store, linker.instantiate(store, component)


store, instance = fresh()


def call(name, *args):
    function = instance.get_func(store, name)
    value = function(store, *args)
    function.post_return(store)
    return value


assert call("clock") == -(2**63)
call("note", "日本🫖")
assert notes == ["日本🫖"]
outer = ["日本", "", "x" * 300]
line = "-".join(outer)
for n in (1, 3, 10_000):
    assert call("relay", outer, n) == [*outer, line, f"[{line}]"]
got = call("swap", entry("abc", ["m", "🫖"], 2**62))
assert (got.key, got.marks, got.weight) == ("abccbaabc", ["cba", "abc", "m", "🫖"], -(2**62))
assert seen == [("abc", ["m", "🫖"], 2**62), ("cba", ["abc", "m", "🫖"], -(2**62))]
got = call("swap", entry("", [], None))
assert (got.key, got.marks, got.weight) == ("", ["", ""], None)
# Each case places a different type in the same joined flat slots.
for r in (
    Variant("missing"),
    Variant("pair", (-(2**63), "ok")),
    Variant("voltage", -7.25),
    Variant("current", -12.5),
    Variant("unicode", "🫖"),
    Variant("signal", True),
    Variant("small", -128),
):
    assert call("pick", r) == r, r
    assert seen.pop() == r, r
got = call("pick", Variant("found", entry("k", ["a", "b"], -5))).payload
assert (got.key, got.marks, got.weight) == ("k", ["a", "b"], -5)
assert call("mix", True, "🫖", -7, 1.5, 2**64 - 1) is True
assert call("mix", True, "🫖", 7, 1.5, 2**64 - 1) is False
assert call("wide", *"abcdefghi") == "abcdefghia"
assert call("values", "k") == "[k][k!][>k]"
assert call("both", "k") == "[[k]]kk"
assert call("fail", 1) == -(2**63)
try:
    call("fail", 0)
except (Trap, WasmtimeError):
    pass
else:
    raise AssertionError("expected a guest trap")
