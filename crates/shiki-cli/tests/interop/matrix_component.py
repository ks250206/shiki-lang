from wasmtime import Engine, Store
from wasmtime.component import Component, Linker

engine = Engine()
store = Store(engine)
component = Component.from_file(engine, "matrix.component.wasm")
instance = Linker(engine).instantiate(store, component)

def call(name, x):
    fn = instance.get_func(store, name)
    value = fn(store, x)
    fn.post_return(store)
    return value

u = (1 << 64) - 1
for x in [(-128, -32768, -2**31, -2**63, (0, 2**63), 0, 0, 0, 0, (0, 0)),
          (127, 32767, 2**31-1, 2**63-1, (u, 2**63-1), 255, 65535, 2**32-1, u, (u, u))]:
    assert call("widths", x) == x
assert call("halves", (1.00048828125, 1.00390625)) == (1.0, 1.0)
