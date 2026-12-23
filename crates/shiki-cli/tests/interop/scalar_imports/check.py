"""ADR 0364, #675. Call every scalar import of a component in Wasmtime.

The first part is a Component Model host. The second part calls the core
module inside the component, because only a core host can return values that a
component host cannot express, such as a surrogate or the bool 2."""
import math
import struct
import sys

import wasmtime
from wasmtime import Engine, Module, Store, Trap, WasmtimeError
from wasmtime.component import Component, Linker

engine = Engine()
data = open(sys.argv[1], "rb").read()
component = Component(engine, data)

# The encoder keeps only the interfaces and functions with a caller.
APP = "acme:app/%s@1.0.0"
names = set(component.type.imports(engine))
world = {"echo-f32", "echo-f64", "echo-bool", "echo-char", "tick", "seed", "every", "sixteen", "wit-types"}
assert names == world | {APP % "unsigned", APP % "signed", APP % "rates", "tools",
                         "acme:clock/now@1.0.0", "acme:clock/now@2.0.0"}, names

seen = []
answers = []


class HostError(Exception):
    pass


def host(*args):
    """Record the arguments, and return the next answer."""
    seen.append(args[1:])
    answer = answers.pop(0)
    return answer(*args) if callable(answer) else answer


def start():
    linker = Linker(engine)
    with linker.root() as root:
        for name in sorted(world):
            root.add_func(name, host)
        for name, functions in (
            (APP % "unsigned", ("echo-u8", "echo-u16", "echo-u32", "echo-u64")),
            (APP % "signed", ("echo-s8", "echo-s16", "echo-s32", "echo-s64")),
            (APP % "rates", ("half",)),
            ("tools", ("flip",)),
            ("acme:clock/now@1.0.0", ("now",)),
            ("acme:clock/now@2.0.0", ("now",)),
        ):
            with root.add_instance(name) as instance:
                for function in functions:
                    instance.add_func(function, host)
    store = Store(engine)
    return store, linker.instantiate(store, component)


store, instance = start()


def call(path, *args):
    index = None
    for name in path.split("#"):
        index = instance.get_export_index(store, name, index)
        assert index is not None, path
    function = instance.get_func(store, index)
    value = function(store, *args)
    function.post_return(store)
    return value


def bits(x):
    return struct.pack("<d", x) if isinstance(x, float) else x


def check(path, args, results, expected):
    """`args` reach the host unchanged, and `results` come back."""
    seen.clear()
    answers[:] = results
    got = call(path, *args)
    assert bits(got) == bits(expected), (path, args, got)
    assert not answers, path


def refused(function, *args):
    try:
        function(*args)
    except (Trap, WasmtimeError, HostError) as error:
        return str(error)
    raise AssertionError(f"expected a trap for {args}")


scalars = {
    **{APP % "unsigned" + f"#echo-u{n}": [0, 1, 2 ** (n - 1) - 1, 2 ** (n - 1), 2**n - 1] for n in (8, 16, 32, 64)},
    **{APP % "signed" + f"#echo-s{n}": [0, 1, -1, 2 ** (n - 1) - 1, -(2 ** (n - 1))] for n in (8, 16, 32, 64)},
    "echo-f32": [0.0, -0.0, 1.5, math.inf, -math.inf, 2.0**-149, (2 - 2.0**-23) * 2.0**127],
    "echo-f64": [0.0, -0.0, 0.1, math.inf, -math.inf, 5e-324, sys.float_info.max],
    "echo-bool": [False, True],
    "echo-char": ["\0", "a", "\x7f", "\ud7ff", "\ue000", "\uffff", "\U00010000", "🫖", "\U0010ffff"],
}
for path, values in scalars.items():
    # Each value crosses in both directions, never beside itself.
    for i, value in enumerate(values):
        answer = values[i - 1]
        check(path, [value], [answer], answer)
        assert bits(seen[0][0]) == bits(value), (path, value, seen)
for path in ("echo-f32", "echo-f64"):
    seen.clear()
    answers[:] = [math.nan]
    assert math.isnan(call(path, math.nan)) and math.isnan(seen[0][0])

DRIVER = APP % "driver" + "#"
high = (255, 2**16 - 1, 2**32 - 1, 2**64 - 1, -128, -(2**15), -(2**31), -(2**63), -0.5, -0.0, True, "\U0010ffff")
low = (0, 0, 0, 0, 127, 2**15 - 1, 2**31 - 1, 2**63 - 1, 1.5, 1e300, False, "\0")
for args in (high, low):
    check(DRIVER + "every", args, [args is high], args is high)
    assert seen == [args], seen
check(DRIVER + "sixteen", [255], [-7], -7)
assert seen == [(255, *range(1, 16))], seen
check(DRIVER + "nothing", [], [None, None], None)
assert seen == [(), ()], seen
check(DRIVER + "seed", [], [2**64 - 1], 2**64 - 1)
check(DRIVER + "both", [], [7, -8], 6992)
check(DRIVER + "inline", [5], [-6], -6)
assert seen == [(5,)], seen
check(DRIVER + "safe", [], [], True)

# ADR 0364, section 3. A refined type is checked in both directions.
check(DRIVER + "halved", [100], [50], 50)
check(DRIVER + "halved", [101], [], 255)
check(DRIVER + "capped", [], [100], 100)
for path, args in (("halved", [100]), ("capped", [])):
    answers[:] = [101]
    refused(call, DRIVER + path, *args)
    refused(call, DRIVER + "safe")
    store, instance = start()

# A host that calls the same instance again gets an error, and an error of an
# import that the host does not handle ends the instance.
errors = []


def again(*_):
    errors.append(refused(call, DRIVER + "safe"))
    raise HostError


answers[:] = [again]
refused(call, DRIVER + "seed")
assert len(errors) == 1 and "trap" in errors[0], errors
refused(call, DRIVER + "safe")


def failed(*_):
    raise HostError


store, instance = start()
answers[:] = [failed]
refused(call, DRIVER + "seed")
refused(call, DRIVER + "safe")


def leb(at):
    value = shift = 0
    while True:
        byte = data[at]
        at += 1
        value |= (byte & 127) << shift
        shift += 7
        if byte < 128:
            return value, at


def core_module():
    """Section 1 of a component is a core module. The first one is the program."""
    at = 8
    while at < len(data):
        kind = data[at]
        size, at = leb(at + 1)
        if kind == 1:
            return data[at : at + size]
        at += size
    raise AssertionError("no core module")


config = wasmtime.Config()
config.wasm_gc = config.wasm_function_references = True
engine = Engine(config)
module = Module(engine, core_module())
assert {i.module for i in module.imports} == {"$root", *(names - world)}, [i.module for i in module.imports]
returned = None


def core():
    linker = wasmtime.Linker(engine)
    for item in module.imports:
        linker.define_func(item.module, item.name, item.type, lambda *_: returned() if callable(returned) else returned)
    store = Store(engine)
    instance = linker.instantiate(store, module)
    return lambda name, *args: instance.exports(store)[name](store, *args)


SIGNED, UNSIGNED = APP % "signed" + "#", APP % "unsigned" + "#"
invoke = core()
for name, given, expected in (
    # Canonical ABI: every value except 0 is true. The program sees only 0 and 1.
    ("echo-bool", 0, 0), ("echo-bool", 1, 1), ("echo-bool", 2, 1), ("echo-bool", 256, 1), ("echo-bool", -(2**31), 1),
    # Only the low bits of a narrow integer count.
    (UNSIGNED + "echo-u8", 0x1FF, 255), (UNSIGNED + "echo-u8", -1, 255), (UNSIGNED + "echo-u8", 0x100, 0),
    (UNSIGNED + "echo-u16", -1, 65535), (UNSIGNED + "echo-u16", 0x12345, 0x2345),
    (SIGNED + "echo-s8", 0x80, -128), (SIGNED + "echo-s8", 0x17F, 127),
    (SIGNED + "echo-s16", 0x8000, -32768), (SIGNED + "echo-s16", 0x17FFF, 32767),
    ("echo-char", 0xD7FF, 0xD7FF), ("echo-char", 0xE000, 0xE000), ("echo-char", 0x10FFFF, 0x10FFFF),
):
    returned = given
    assert invoke(name, 0) == expected, (name, given)
for given in (0xD800, 0xDBFF, 0xDC00, 0xDFFF, 0x110000, -1):
    returned = given
    invoke = core()
    refused(invoke, "echo-char", 97)
    # The state word keeps the instance closed.
    returned = 97
    refused(invoke, "echo-char", 97)
# The module refuses a second entry by itself, and the first call can go on.
invoke = core()


def nested():
    refused(invoke, "echo-bool", 1)
    return 1


returned = nested
assert invoke("echo-bool", 1) == 1
print("ok")
