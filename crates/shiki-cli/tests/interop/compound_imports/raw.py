"""ADR 0364, #677. A Core host answers the imports of the module inside the
component. Only such a host can break the Canonical ABI, so the checks of the
guest are the only ones, and only it can see the linear memory."""
import struct
import sys

import wasmtime
from wasmtime import Engine, Module, Store, Trap, WasmtimeError

data = open(sys.argv[1], "rb").read()
CURSOR, STATE, FLOOR, ARENA, PAGE = 128, 132, 140, 256, 65536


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


class Guest:
    """`answers` maps the name of an import to a function of this object and
    the Core arguments."""

    def __init__(self, **answers):
        self.answers = answers
        self.store = Store(engine)
        linker = wasmtime.Linker(engine)
        for item in module.imports:
            linker.define_func(item.module, item.name, item.type, self.host(item.name), access_caller=True)
        self.exports = linker.instantiate(self.store, module).exports(self.store)
        self.memory = self.exports["memory"]
        self.context = self.store

    def host(self, name):
        def answer(caller, *args):
            outer, self.context = self.context, caller
            try:
                # Everything that the guest gave is below the floor.
                assert self.word(STATE) == 2 and self.word(FLOOR) == self.word(CURSOR), name
                return self.answers[name.replace("-", "_")](self, *args)
            finally:
                self.context = outer
        return answer

    def __call__(self, name, *args):
        return self.exports[name](self.context, *args)

    def read(self, at, size):
        return bytes(self.memory.read(self.context, at, at + size))

    def write(self, at, data):
        self.memory.write(self.context, data, at)

    def word(self, at):
        return struct.unpack("<I", self.read(at, 4))[0]

    def pages(self):
        return self.memory.size(self.context)

    def put(self, data, align=1):
        at = self("cabi_realloc", 0, 0, align, len(data))
        self.write(at, data)
        return at

    def slice(self, data, count, align=1):
        return struct.pack("<II", self.put(data, align), count)

    def text(self, text):
        data = text.encode()
        return self.slice(data, len(data))

    def texts(self, texts):
        return self.slice(b"".join(self.text(t) for t in texts), len(texts), 4)

    def view(self, at):
        start, size = struct.unpack("<II", self.read(at, 8))
        return self.read(start, size)

    def idle(self):
        state = [self.word(at) for at in (CURSOR, STATE, FLOOR)]
        assert state == [ARENA, 0, 0], state


def refused(function, *args):
    try:
        function(*args)
    except (Trap, WasmtimeError) as error:
        # The guest refused it, not the bounds check of the engine.
        assert "unreachable" in str(error), error
        return
    raise AssertionError(f"expected a trap for {args}")


def indirect(build):
    """The import writes its result to the pointer that the guest appends."""
    return lambda guest, *args: guest.write(args[-1], build(guest))


def words(*xs):
    return struct.pack(f"<{len(xs)}I", *xs)


def raw(data, count, align=1):
    return indirect(lambda g: g.slice(data, count, align))


def at(pointer, count):
    return indirect(lambda g: words(pointer, count))


def last(offset, count, size=0):
    """A slice relative to the end of memory."""
    return indirect(lambda g: words(g.pages() * PAGE + offset, count))


def shape(tag, payload=b""):
    return indirect(lambda g: struct.pack("<B7x", tag) + payload.ljust(16, b"\0"))


def pair(tag, payload):
    return indirect(lambda g: bytes([tag, payload]))


point = struct.pack("<iid", -1, 0, 0.5)
good = [
    ("text", raw("日本🫖".encode(), 10), 3),
    ("text", at(0, 0), 0),
    # An empty slice can point to the end of memory, but not beyond it.
    ("text", last(0, 0), 0),
    ("words", indirect(lambda g: g.texts(["a", "", "🫖"])), 2),
    ("numbers", raw(words(1, 2, 3), 3, 4), 6),
    ("longs", raw(bytes(16), 2, 8), 2),
    ("chars", raw(words(0xD7FF, 0xE000, 0x10FFFF), 3, 4), 3),
    # The Canonical ABI reads every byte except 0 as true.
    ("bools", raw(bytes([0, 1, 2, 128, 255]), 5), 101111),
    ("shape", shape(0), 0),
    ("shape", shape(1, point + b"\0"), 100),
    ("shape", shape(7, b"\2"), 301),
    ("shape", shape(7, b"\0"), 300),
    ("shape", shape(8, b"\2"), 402),
    ("point", indirect(lambda g: point + b"\x80"), 1),
    ("color", lambda g: 2, 2),
    # Unknown bits are not in the set.
    ("small", lambda g: -1, 3),
    ("small", lambda g: 0xF8, 0),
    ("smalls", raw(bytes([0xFF, 0xF9, 0xF8]), 3), 310),
    ("colors", raw(bytes([0, 1, 2]), 3), 3),
    ("maybe", pair(0, 9), 200),
    ("maybe", pair(1, 9), 9),
    ("outcome", pair(0, 9), 9),
    ("outcome", pair(1, 9), 109),
]
bad = [
    # UTF-8: a stray byte, an overlong form, a surrogate, a cut sequence and
    # a value above U+10FFFF.
    *(("text", raw(b, len(b))) for b in (b"a\x80", b"\xc0\x80", b"\xed\xa0\x80", b"\xf0\x9f\xab", b"\xf4\x90\x80\x80")),
    ("words", indirect(lambda g: g.slice(g.text("ok") + g.slice(b"\xff", 1), 2, 4))),
    # Ranges: beyond memory, wrapping around, and more than an array can have.
    ("text", last(-1, 2)), ("text", last(1, 0)), ("text", at(0xFFFFFFFF, 2)), ("text", at(ARENA, 0xFFFFFFFF)),
    ("numbers", last(-4, 2)), ("numbers", at(ARENA, 0x40000001)), ("numbers", at(0xFFFFFFFC, 2)),
    ("longs", at(ARENA, 0x20000000)), ("words", last(-8, 2)), ("words", indirect(lambda g: g.slice(words(0xFFFFFFF0, 32), 1, 4))),
    # Alignment, also of an empty list.
    ("numbers", at(ARENA + 2, 1)), ("longs", at(ARENA + 4, 1)), ("words", at(ARENA + 1, 1)), ("numbers", at(ARENA + 1, 0)),
    ("chars", raw(words(0xD800), 1, 4)), ("chars", raw(words(97, 0x110000), 2, 4)),
    # Discriminants, in memory and in a flat result.
    ("shape", shape(9)), ("shape", shape(255)), ("shape", shape(8, b"\3")), ("colors", raw(bytes([0, 3]), 2)),
    ("color", lambda g: 3), ("color", lambda g: -1), ("color", lambda g: 256),
    ("maybe", pair(2, 0)), ("outcome", pair(2, 0)), ("outcome", pair(255, 0)),
]
IMPORTS = {"outcome": "give_result"}
for name, answer, expected in good:
    guest = Guest(**{IMPORTS.get(name, "give_" + name): answer})
    for _ in range(2):
        got = guest(name)
        assert got == expected, (name, got, expected)
        guest.idle()
for i, (name, answer) in enumerate(bad):
    guest = Guest(**{IMPORTS.get(name, "give_" + name): answer})
    refused(guest, name)
    # The state word keeps the instance closed.
    refused(guest, "safe")


# A memory of 4 GiB, where the end of a slice can be 2^32. That is 0 as an i32,
# so a text there would look empty to the UTF-8 check. The allocator never
# returns such a block. The byte below it, and lists, need no exception.
END = 1 << 32


def full(name, answer, *tail):
    guest = Guest(**{"give_" + name: answer})
    guest.memory.grow(guest.context, 65536 - guest.pages())
    assert guest.pages() == 65536
    for address, data in tail:
        guest.write(address, data)
    return guest


assert full("text", at(END - 2, 1), (END - 2, b"a"))("text") == 1
assert full("text", at(END - 4, 3), (END - 4, "日".encode()))("text") == 1
assert full("numbers", at(END - 8, 2), (END - 8, words(3, 4)))("numbers") == 7
for name, answer, tail in [
    ("text", at(END - 1, 1), (END - 1, b"\xff")),
    ("text", at(END - 2, 2), (END - 2, b"a\xff")),
    ("text", at(END - 3, 3), (END - 3, b"\xed\xa0\x80")),
    ("text", at(END - 1, 1), (END - 1, b"a")),
    ("text", at(END - 2, 1), (END - 2, b"\xff")),
    ("text", at(END - 1, 2), (END - 1, b"a")),
    ("words", indirect(lambda g: g.slice(words(END - 1, 1), 1, 4)), (END - 1, b"\xff")),
]:
    guest = full(name, answer, tail)
    refused(guest, name)
    refused(guest, "safe")
# The same holds for the parameters of an export.
guest = full("text", at(0, 0), (END - 1, b"\xff"))
refused(guest, "wide", END - 1, 1)


# The host cannot enter an export, and cannot resize what the guest owns.
def nested(guest, ret):
    refused(guest, "safe")
    refused(guest, "text")
    refused(guest, "cabi_realloc", ret, 8, 4, 16)
    # Its own blocks can grow, and move.
    first = guest.put(b"ab")
    second = guest("cabi_realloc", first, 2, 1, 3)
    other = guest.put(b"zz")
    moved = guest("cabi_realloc", second, 3, 1, 100)
    assert moved > other and guest.read(moved, 2) == b"ab"
    guest.write(ret, words(moved, 2))


guest = Guest(give_text=nested)
assert guest("text") == 2
guest.idle()


# M3 and M4. The memory of 30,000 calls is that of the first round, and the
# argument of the export and its result are intact.
def cheap(name):
    def answer(guest, *args):
        sizes.append((guest.pages(), guest.word(CURSOR)))
        if name == "take":
            text = guest.read(args[0], args[1])[-50:] + b"x"
            guest.write(args[-1], guest.slice(text, len(text)))
        elif name == "echo_words":
            assert args[1] == len(keep)
            rows = [guest.view(args[0] + 8 * i).decode() for i in range(args[1])]
            assert rows == keep
            guest.write(args[-1], guest.texts(rows))
        else:
            assert args[3] == 1, args
            label = guest.read(args[0], args[1])
            rows = guest.read(args[2], 24)
            guest.write(args[-1], guest.slice(label, len(label)) + guest.slice(rows, 1, 8) + bytes(32))
    return answer


sizes = []
keep = ["日本", "", "k" * 3_000]
guest = Guest(take=cheap("take"), echo_words=cheap("echo_words"), echo_line=cheap("echo_line"))
data = struct.unpack("<II", guest.texts(keep))
result = guest("stress", 10_000, *data)
assert len(sizes) == 30_000
# The label has its final length after 50 rounds.
assert len({pages for pages, _ in sizes[3:]}) == 1, {pages for pages, _ in sizes}
assert len(set(sizes[300:])) == 3, set(sizes[300:])
start, count = struct.unpack("<II", guest.read(result, 8))
rows = [guest.view(start + 8 * i).decode() for i in range(count)]
assert rows == [*keep, "x" * 51, ",".join(keep)]
guest("cabi_post_stress", result)
guest.idle()
print("ok")
