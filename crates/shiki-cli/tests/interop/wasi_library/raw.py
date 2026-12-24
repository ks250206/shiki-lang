"""ADR 0364, #680. A Core host in place of the WASI adapter. Only it can see
the linear memory during a call: the frame of each operation, byte 120, and
whether the guest keeps anything where the adapter writes."""
import struct
import sys

import wasmtime
from wasmtime import Engine, Module, Store, Trap, WasmtimeError

data = open(sys.argv[1], "rb").read()
PAGES, CURSOR, STATE, SCRATCH, FLOOR, ARENA, PAGE = 120, 128, 132, 136, 140, 256, 65536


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
names = [(i.module, i.name) for i in module.imports]
assert not any(m.startswith("wasi:") for m, _ in names), names
assert not {"proc_exit", "environ_get", "args_get"} & {n for _, n in names}, names


class Guest:
    def __init__(self, files=(), hook=None):
        self.files = dict(files)
        self.open = {}
        self.hook = hook
        self.calls = []
        self.highest = 0
        self.store = Store(engine)
        linker = wasmtime.Linker(engine)
        for item in module.imports:
            linker.define_func(item.module, item.name, item.type, self.host(item.module, item.name), access_caller=True)
        self.exports = linker.instantiate(self.store, module).exports(self.store)
        self.memory = self.exports["memory"]
        self.context = self.store

    def host(self, module, name):
        operation = getattr(self, name.replace("shiki_", ""), None)

        def answer(caller, *args):
            outer, self.context = self.context, caller
            try:
                self.calls.append(name)
                if self.hook:
                    self.hook(self, name)
                if module != "wasi_snapshot_preview1":
                    # A typed import. No scratch frame is open.
                    assert self.word(STATE) == 2 and self.word(SCRATCH) == 0, name
                    return operation(*args)
                self.enter(name)
                assert operation, f"unexpected adapter call {name}{args}"
                return operation(*args)
            finally:
                self.context = outer

        return answer

    def enter(self, name):
        base, cursor, pages = self.word(SCRATCH), self.word(CURSOR), self.word(PAGES)
        assert self.word(STATE) == 1, name
        assert base >= ARENA and base % 16 == 0 and base + 64 <= cursor, (name, base, cursor)
        # M6. The page before the cursor is covered, and the word never falls.
        assert (cursor - 1) // PAGE <= pages and pages >= self.highest, (name, cursor, pages)
        assert pages < self.size(), (name, pages)
        self.highest = pages
        # The real adapter starts after that page, and its memory stays.
        end = (pages + 1) * PAGE
        if self.size() < pages + 3:
            self.memory.grow(self.context, pages + 3 - self.size())
        self.write(end, b"\xaa" * (2 * PAGE))

    def own(self, at, size):
        """A pointer of the guest is in its frame, or a control word."""
        base, cursor = self.word(SCRATCH), self.word(CURSOR)
        assert base <= at and at + size <= cursor or at + size <= 128, (at, size, base, cursor)
        return at

    def __call__(self, name, *args):
        return self.exports[name](self.context, *args)

    def read(self, at, size):
        return bytes(self.memory.read(self.context, at, at + size))

    def write(self, at, data):
        self.memory.write(self.context, data, at)

    def word(self, at):
        return struct.unpack("<I", self.read(at, 4))[0]

    def size(self):
        return self.memory.size(self.context)

    def put(self, data, align=1):
        at = self("cabi_realloc", 0, 0, align, len(data))
        self.write(at, data)
        return at

    def text(self, text):
        data = text.encode()
        return self.put(data), len(data)

    def texts(self, texts):
        return self.put(b"".join(struct.pack("<II", *self.text(t)) for t in texts), 4), len(texts)

    def view(self, at):
        start, size = struct.unpack("<II", self.read(at, 8))
        return self.read(start, size).decode()

    def views(self, at):
        start, count = struct.unpack("<II", self.read(at, 8))
        return [self.view(start + 8 * i) for i in range(count)]

    def rows(self, at):
        start, count = struct.unpack("<II", self.read(at, 8))
        return [self.views(start + 8 * i) for i in range(count)]

    def idle(self):
        state = [self.word(at) for at in (CURSOR, STATE, SCRATCH, FLOOR)]
        assert state == [ARENA, 0, 0, 0], state

    def result(self, name, *args, ok=None):
        """Call an export that gives result<T, string>."""
        ret = self(name, *args)
        payload = ret + (8 if name in LONG else 4)
        if self.read(ret, 1) == b"\1":
            out = "error: " + self.view(payload)
        else:
            out = ok(payload) if ok else None
        self("cabi_post_" + name, ret)
        self.idle()
        assert not self.open, (name, self.open)
        return out

    # The adapter.
    def wall_clock(self, _, out):
        self.write(self.own(out, 8), struct.pack("<q", 1_700_000_000_123_456_789))
        return 0

    def monotonic_clock(self, _, out):
        self.write(self.own(out, 8), struct.pack("<q", len(self.calls)))
        return 0

    def random_get(self, at, size):
        self.write(self.own(at, size), bytes([7]) * size)
        return 0

    def path_open(self, root, _lookup, at, size, flags, rights, _inherit, _mode, out):
        path = self.read(self.own(at, size), size).decode()
        assert root in (3, 4, 5), root
        if path in (".", "") or path.endswith("/"):
            return 44
        if flags & 1:
            self.files.setdefault(path, b"")
        if path not in self.files:
            return 44
        fd = 16 + len(self.calls)
        self.open[fd] = path
        self.write(self.own(out, 4), struct.pack("<I", fd))
        return 0

    def fd_filestat_get(self, fd, out):
        stat = struct.pack("<QQB7xQQQQQ", 0, 0, 4, 1, len(self.files[self.open[fd]]), 0, 0, 0)
        self.write(self.own(out, len(stat)), stat)
        return 0

    def path_filestat_get(self, _root, _lookup, at, size, out):
        path = self.read(self.own(at, size), size).decode()
        folder = path == "."
        if path not in self.files and not folder:
            return 44
        length = 0 if folder else len(self.files[path])
        self.write(self.own(out, 64), struct.pack("<QQB7xQQQQQ", 0, 0, 3 if folder else 4, 1, length, 0, 0, 0))
        return 0

    def vector(self, vec):
        self.own(vec, 8)
        at, size = struct.unpack("<II", self.read(vec, 8))
        return self.own(at, size), size

    def fd_pread(self, fd, vec, _count, offset, out):
        at, size = self.vector(vec)
        # Short reads are allowed.
        chunk = self.files[self.open[fd]][offset : offset + min(size, 5000)]
        self.write(at, chunk)
        self.write(self.own(out, 4), struct.pack("<I", len(chunk)))
        return 0

    def fd_pwrite(self, fd, vec, _count, offset, out):
        at, size = self.vector(vec)
        size = min(size, 5000)
        old = self.files[self.open[fd]].ljust(offset, b"\0")
        self.files[self.open[fd]] = old[:offset] + self.read(at, size) + old[offset + size :]
        self.write(self.own(out, 4), struct.pack("<I", size))
        return 0

    def path_rename(self, _root, at, size, _to, name, length):
        path = self.read(self.own(at, size), size).decode()
        self.files[self.read(self.own(name, length), length).decode()] = self.files.pop(path)
        return 0

    def fd_sync(self, _fd):
        return 0

    def fd_close(self, fd):
        del self.open[fd]
        return 0

    # The typed import.
    def join(self, parts, count, sep, size, ret):
        parts = [self.view(parts + 8 * i) for i in range(count)]
        text = self.read(sep, size).decode().join(parts)
        self.write(ret, struct.pack("<II", *self.text(text)))


LONG = {"now", "tick", "copy", "measure"}


def refused(function, *args):
    try:
        function(*args)
    except (Trap, WasmtimeError) as error:
        assert "unreachable" in str(error), error
        return
    raise AssertionError(f"expected a trap for {args}")


def number(guest):
    return lambda at: struct.unpack("<q", guest.read(at, 8))[0]


mixed = ("join", "") in [(n, "") for _, n in names]
source = ("日本🫖 line\n" * 9000).encode()
guest = Guest({"a.txt": source, "t.csv": "日;1；'it''s'\n；''\n".encode()})
large = ["é" * 40000, "", "b" * 70001]
for turn in range(4):
    # The size of the texts and of the scratch data changes with the turn, so
    # frames move across pages that an earlier call used.
    parts = [p[: len(p) >> turn] for p in large]
    n = [65536 // 3, 1, 9999, 0][turn]
    got = guest.result("big", *guest.texts(parts), n, ok=guest.views)
    assert got == [p + ";" for p in parts], turn
    assert guest.result("now", ok=number(guest)) == 1_700_000_000_123
    assert guest.result("tick", ok=number(guest)) == len(guest.calls)
    assert guest.result("copy", *guest.text("a.txt"), *guest.text(f"c{turn}"), ok=number(guest)) == len(source)
    assert guest.files[f"c{turn}"] == source
    assert guest.result("read", *guest.text("a.txt"), ok=guest.view) == source.decode()
    assert guest.result("read", *guest.text("missing"), ok=guest.view) == "error: file not found: missing"
    lines = source.decode().split("\n")
    assert guest.result("measure", *guest.text("a.txt"), ok=number(guest)) == sum(map(len, lines))
    # An open file is written and closed when the export returns.
    assert guest.result("create", *guest.text("w"), *guest.texts(parts), 0) is None
    assert guest.files["w"].decode() == "".join(parts)
    guest.files.pop("w")
    assert guest.result("replace", *guest.text("r"), *guest.text(parts[0]), 0) is None
    assert guest.files["r"].decode() == parts[0]
    rows = guest.result("csv", *guest.text("t.csv"), ord("；"), ord("'"), ok=guest.rows)
    assert rows == [["日;1", "it's"], ["none", ""]], rows
    if mixed:
        joined = "-".join(parts)
        got = guest.result("mix", *guest.texts(parts), *guest.text("c0"), ok=guest.views)
        assert got[:2] == [joined, f"{joined}+{joined}"], turn
        assert got[2] == f"{joined}+{joined}={source.decode()}", turn
    ret = guest("plain", *guest.text("é"))
    assert guest.view(ret) == "é?"
    guest("cabi_post_plain", ret)
    guest.idle()
    # Memory settles, so nothing grows without a bound.
    if turn == 0:
        settled = guest.word(PAGES)
assert guest.word(PAGES) == settled, (guest.word(PAGES), settled)

# Many calls of the same size use the same pages.
guest = Guest({"a.txt": source[:8995]})
for turn in range(2000):
    got = guest.result("big", *guest.texts(["é" * 5000, "b"]), 3000, ok=guest.views)
    assert got == ["é" * 5000 + ";", "b;"], turn
    assert guest.result("now", ok=number(guest)) == 1_700_000_000_123
    if turn % 20 == 0:
        assert guest.result("read", *guest.text("a.txt"), ok=guest.view) == source[:8995].decode()
        guest.calls.clear()
    if turn == 0:
        settled = guest.size(), guest.word(PAGES)
    assert (guest.size(), guest.word(PAGES)) == settled, turn


# A trap inside the adapter poisons the instance and leaves the frame open.
def fail(guest, name):
    if name == "random_get":
        raise RuntimeError("adapter")


guest = Guest(hook=fail)
try:
    guest("roll", 3)
    raise AssertionError("expected a trap")
except RuntimeError:
    pass
assert guest.word(STATE) == 1 and guest.word(SCRATCH) != 0
for call in (("roll", 3), ("tick",), ("plain", 0, 0), ("cabi_realloc", 0, 0, 1, 8)):
    refused(guest, *call)


# The adapter cannot enter an export or allocate in the arena of the guest.
def reenter(guest, name):
    if name == "random_get":
        before = guest.word(CURSOR)
        refused(guest, "tick")
        refused(guest, "cabi_realloc", 0, 0, 1, 8)
        assert guest.word(CURSOR) == before


guest = Guest(hook=reenter)
assert guest.result("roll", 2, ok=lambda at: guest.word(at + 4)) == 4
print("ok")
