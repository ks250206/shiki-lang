"""Round trips of flags and enums in Wasmtime: flags.py COMPONENT flags|enums."""
import sys

from wasmtime import Engine, Store
from wasmtime.component import Component, Linker, Record, Variant

engine = Engine()
component = Component.from_file(engine, sys.argv[1])
store = Store(engine)
instance = Linker(engine).instantiate(store, component)


def call(name, *args):
    function = instance.get_func(store, name)
    assert function is not None, name
    result = function(store, *args)
    function.post_return(store)
    return result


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


def same(actual, expected):
    assert plain(actual) == plain(expected), f"{plain(actual)} != {plain(expected)}"


# Python passes the bare payload of a variant whose cases have distinct types.
def nested(value, items, variant):
    return record(
        rec=record(before=255, item=value, after=254), items=items, opt=value,
        res=value, var=variant, tup=(253, value))


def flags():
    for n in (1, 8, 9, 16, 17, 32):
        every = {f"l{i}" for i in range(n)}
        some = [set(), every, {"l0"}, {f"l{n - 1}"}, {f"l{i}" for i in range(0, n, 3)}]
        for s in some:
            rest = every - s
            same(call(f"flip{n}", s), rest)
            same(call(f"opt{n}", s), Variant("ok", rest))
            same(call(f"var{n}", s), rest)
            # A set iterates in declaration order.
            same(call(f"order{n}", s), [{f"l{i}"} for i in range(n) if f"l{i}" in s])
            for value in (nested(s, some, s), nested(s, [], 1.5), nested(rest, [s], None)):
                same(call(f"echo{n}", value), value)
        same(call(f"opt{n}", None), Variant("err", every))
        same(call(f"var{n}", -1.5), -1.5)
        same(call(f"var{n}", None), None)
        same(call(f"size{n}", some), sum(map(len, some)))


def enums():
    for n in (1, 256, 257):
        every = [f"c{i}" for i in range(n)]
        same(call(f"items{n}", every), every)
        for c in {every[0], every[n // 2], every[-1]}:
            same(call(f"id{n}", c), c)
            same(call(f"var{n}e", c), c)
            for value in (nested(c, every, c), nested(c, [c], 1.5)):
                same(call(f"echo{n}e", value), value)


{"flags": flags, "enums": enums}[sys.argv[2]]()
