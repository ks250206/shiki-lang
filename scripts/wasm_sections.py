"""Split a core Wasm module or a component into named byte counts.

The counts of one file always add up to its size. Section headers count as part
of their section. A malformed file raises ValueError.
"""

CORE = {1: "type", 2: "import", 3: "function", 4: "table", 5: "memory", 6: "global",
        7: "export", 8: "start", 9: "element", 10: "code", 11: "data", 12: "data_count",
        13: "tag"}
COMPONENT = {1: "core_module", 2: "core_instance", 3: "core_type", 4: "component", 5: "instance",
             6: "alias", 7: "type", 8: "canon", 9: "start", 10: "import", 11: "export", 12: "value"}
MODULE_HEADER = b"\0asm\x01\0\0\0"
COMPONENT_HEADER = b"\0asm\x0d\0\x01\0"


def leb(data, at, end):
    value = shift = 0
    while True:
        if at >= end:
            raise ValueError("truncated Wasm integer")
        byte = data[at]
        at += 1
        # The fifth byte holds the last four bits of a u32 and ends it.
        if shift == 28 and byte & 0xf0:
            raise ValueError("Wasm integer exceeds 32 bits")
        value |= (byte & 0x7f) << shift
        if byte < 0x80:
            return value, at
        shift += 7


def text(data, at, end):
    size, at = leb(data, at, end)
    if size > end - at:
        raise ValueError("truncated Wasm name")
    return data[at:at + size].decode("utf-8"), at + size


def sections(data, names):
    """Yield (name, whole size, payload)."""
    at = 8
    while at < len(data):
        start, kind = at, data[at]
        size, at = leb(data, at + 1, len(data))
        if size > len(data) - at:
            raise ValueError(f"truncated Wasm section {kind}")
        payload = data[at:at + size]
        at += size
        if kind == 0:
            name = "custom." + text(payload, 0, size)[0]
        elif kind in names:
            name = names[kind]
        else:
            raise ValueError(f"unknown Wasm section {kind}")
        yield name, at - start, payload


def exports(data):
    """Export names of a core module."""
    found = []
    for name, _, payload in sections(data, CORE):
        if name == "export":
            count, at = leb(payload, 0, len(payload))
            for _ in range(count):
                item, at = text(payload, at, len(payload))
                found.append(item)
                at = leb(payload, at + 1, len(payload))[1]
    return found


def split_module(data):
    if data[:8] != MODULE_HEADER:
        raise ValueError("not a core Wasm module")
    parts = {"header": 8}
    for name, size, _ in sections(data, CORE):
        parts[name] = parts.get(name, 0) + size
    return parts


def modules(data):
    """Core modules of a file with their roles, in file order.

    wit-component writes the program first. The table that breaks the import
    cycle exports `$imports`, and the module that fills it has no code. What
    remains is the Preview 1 adapter.
    """
    if data[:8] == MODULE_HEADER:
        return [("main", data)]
    if data[:8] != COMPONENT_HEADER:
        raise ValueError("neither a Wasm module nor a component")
    found = []
    for name, _, payload in sections(data, COMPONENT):
        if name == "core_module":
            glue = "$imports" in exports(payload) or "code" not in split_module(payload)
            found.append(("main" if not found else "glue" if glue else "adapter", payload))
    if not found:
        raise ValueError("no core module in the component")
    return found


def breakdown(data):
    """Return ("module" or "component", {part: bytes}).

    A module has its sections. A component has the sections of its main module
    as `main.*`, the Preview 1 `adapter`, the `glue` modules that
    wit-component adds, and its own sections as `component.*`.
    """
    if data[:8] == MODULE_HEADER:
        kind, parts = "module", split_module(data)
    else:
        kind, parts = "component", {"component.header": 8}

        def add(key, size):
            parts[key] = parts.get(key, 0) + size

        roles = iter(modules(data))
        for name, size, payload in sections(data, COMPONENT):
            if name == "core_module":
                role = next(roles)[0]
                add("component.framing", size - len(payload))
                if role == "main":
                    for key, value in split_module(payload).items():
                        add("main." + key, value)
                else:
                    split_module(payload)
                    add(role, len(payload))
            else:
                add("component." + name, size)
    if sum(parts.values()) != len(data):
        raise ValueError("Wasm sections do not add up to the file size")
    return kind, parts
