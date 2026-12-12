"""Run reading.wasm as a Component Model library via Wasmtime."""
from wasmtime import Engine, Store
from wasmtime.component import Component, Linker

engine = Engine()
store = Store(engine)
component = Component.from_file(engine, "reading.wasm")
instance = Linker(engine).instantiate(store, component)


def call(name, *args):
    function = instance.get_func(store, name)
    value = function(store, *args)
    function.post_return(store)
    return value


# Python Wasmtime can distinguish the two result cases by their payload types.
assert call("reading", 1, [1.25, 2.5]) == 2.5
assert call("reading", 2, [1.25, 2.5]) == "outside sample range"
assert call("fallback", None, 42) == 42
assert call("fallback", 0, 42) == 0
assert call("readings", [1, -1, 0], [1.25, 2.5]) == [2.5, None, 1.25]
assert call("readings", [], []) == []
print(call("reading", 0, [1.25, 2.5]))
