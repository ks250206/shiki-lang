"""Call every export of a WIT-first component in Wasmtime."""
import sys

from wasmtime import Engine, Store, Trap, WasmtimeError
from wasmtime.component import Component, Linker, Record

engine = Engine()
component = Component.from_file(engine, sys.argv[1])
# The interfaces that only have types are instances without functions.
linker = Linker(engine)
for name in component.type.imports(engine):
    assert name in ("acme:app/types@1.0.0", "acme:geo/units@2.0.0"), name
    with linker.root() as root:
        root.add_instance(name).close()


def start():
    store = Store(engine)
    return store, linker.instantiate(store, component)


store, instance = start()


def find(path):
    index = None
    for name in path.split("#"):
        index = instance.get_export_index(store, name, index)
        assert index is not None, path
    return instance.get_func(store, index)


def call(path, *args):
    function = find(path)
    result = function(store, *args)
    function.post_return(store)
    return result


def trap(path, *args):
    global store, instance
    try:
        call(path, *args)
    except (Trap, WasmtimeError):
        # The instance cannot be entered again.
        store, instance = start()
    else:
        raise AssertionError(f"{path}{args} did not trap")


def record(**fields):
    out = Record()
    for name, value in fields.items():
        setattr(out, name, value)
    return out


def fields(value):
    return dict(vars(value))


def entry(key, count=1, delta=0, scores=()):
    return record(key=key, count=count, delta=delta, scores=list(scores))


store_api = "acme:app/store@1.0.0"
assert call(store_api + "#get", "") is None
assert fields(call(store_api + "#get", "k")) == dict(key="k", count=4000000000, delta=-7, scores=[0.5, -2.0])
items = [entry("a", 3), entry("b", 2**32 - 10)]
assert call(store_api + "#put", items[:1], "low") == 3, call(store_api + "#put", items[:1], "low")
assert call(store_api + "#put", items, "low") == 2**32 - 7
assert call(store_api + "#put", items[:1], "mid-range") == 103
error = call(store_api + "#put", items, "high")
assert error == "too high: a", error
trap(store_api + "#put", items, "mid-range")
# The Python API passes the payload of a variant if the types are distinct.
for shape, text in [
    (None, "dot"),
    (1.5, "circle 1.5"),
    ((2.5, 65535), "box 2.5 65535"),
    (entry("n", 1, -128, [1.0, 2.0, 3.0]), "named n -128 3"),
]:
    assert call(store_api + "#describe", shape) == text, text
wide = [entry("x" * n, n, -n, [float(n)] * n) for n in (1, 4, 3, 2)]
assert fields(call(store_api + "#longest", *wide)) == fields(wide[1])

assert call("ops#add", 200, 55) == 255
trap("ops#add", 200, 56)
assert call("ops#widen", -(2**15), 5, 2**64 - 1) == (-(2**15), -1, 2**64 - 1)
# The Python API returns the payload of `result<s64>`, and None for its error.
parsed = call("ops#parse", "-12")
assert type(parsed) is int and parsed == -12, parsed
error = call("ops#parse", "twelve")
assert error is None, error

# Two versions of one interface with different records.
assert call("acme:geo/area@1.0.0#measure", record(width=3.0, height=4.0)) == 12.0
assert call("acme:geo/area@2.0.0#measure", record(width=3.0, depth=9, height=4.5)) == -1.5

assert call("total", [1, 2, -(2**63) + 4]) == -(2**63) + 7
assert fields(call("birthday", record(name="Ann", age=41))) == dict(name="Ann", age=42)
assert call("older", 149, 1) == 150
renamed = call("rename", entry("key", 7, -1, [0.25]), "new-")
assert fields(renamed) == dict(key="new-key", count=7, delta=-1, scores=[0.25])

# WIT cannot express a refinement. A value that fails it traps before the
# body runs, also deep inside a record.
trap("older", 150, 1)
trap("birthday", record(name="", age=1))
trap("birthday", record(name="Ann", age=150))
# The new value is checked too.
trap("birthday", record(name="Ann", age=149))
for _ in range(1000):
    assert call(store_api + "#get", "again").key == "again"
print("ok")
