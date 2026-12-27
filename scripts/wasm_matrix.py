"""The Wasm target matrix of Phase 15 (#636, ADR 0363): manifest, checks and summary.

    python3 scripts/wasm_matrix.py check              # manifest against the tree
    python3 scripts/wasm_matrix.py run --cli SHIKI    # measure (see wasm_matrix_run.py)
    python3 scripts/wasm_matrix.py check --report     # also the committed measurements
    python3 scripts/wasm_matrix.py summary            # rewrite the Markdown summary

Only the standard library is used. A check lists every problem it finds and exits with 1.
"""

import argparse
import collections
import hashlib
import itertools
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MATRIX = Path("tests/wasm-matrix")
MANIFEST = MATRIX / "manifest.json"
REQUIRED_PIN = MATRIX / "required-entries.json"
REQUIRED_PASS = MATRIX / "required-pass-v0.14.json"
REPORT = MATRIX / "baseline/report.json"
SUMMARY = MATRIX / "baseline/summary.md"
CLASSES = MATRIX / "classes.json"
STD = Path("crates/shiki-syntax/std")
# Editing either makes every earlier observation stale.
HARNESS = ["scripts/wasm_matrix.py", "scripts/wasm_matrix_run.py"]

# Every .shiki file below these directories is an input or a module of one.
CORPUS = ["examples", "tests"]

COMMAND_TARGETS = ["wasm-gc", "wasm", "wasip2:cli"]
TARGETS = [*COMMAND_TARGETS, "wasip2:http"]
# The form of an input decides its targets. Nothing else may drop one.
MODE_TARGETS = {"command": COMMAND_TARGETS, "http": ["wasip2:http"], "prove": ["prove"]}

CATEGORIES = ["required_ok", "required_runtime_error", "expected_compile_error",
              "intentional_unsupported", "proof_only"]
STD_CLASSES = ["public", "internal", "proof_only"]
UNSUPPORTED_FIELDS = ["target", "operation", "reason", "adr", "expected_diagnostic", "owner",
                      "review_condition"]
UNSUPPORTED_KINDS = ["impossible", "out_of_scope"]

LISTENERS = ["Http.listen", "Http.serve_once", "WebSocket.accept"]
CONNECTIONS = ["Ai.embed", "Http.connect", "Http.get", "Http3.request", "Tcp.connect", "Tcp.exchange",
               "WebRtc.loopback", "WebSocket.connect"]
DATABASES = ["EventStore.load", "Sql.query_int", "Sql.transaction"]
# Every (target, operation, kind, ADR) that ADR 0363 lets be unsupported. An operation joins this list
# only by amending the ADR, so that a gap cannot be renamed into a decision.
ALLOWED_UNSUPPORTED = {
    *(("wasm", op, "impossible", "0337") for op in LISTENERS + CONNECTIONS),
    *(("wasip2:cli", op, "out_of_scope", "0337") for op in LISTENERS),
    *(("wasm-gc", op, "out_of_scope", "0363") for op in LISTENERS),
    *((target, op, "out_of_scope", "0363") for target in COMMAND_TARGETS for op in DATABASES),
    *((target, 'extern "C"', "out_of_scope", "0350") for target in COMMAND_TARGETS),
    ("wasm-gc", "Cli.args", "out_of_scope", "0457"),
    ("wasip2:http", "FileSystem", "impossible", "0337"),
}
WASI_GRANTS = {"files", "read_root", "create_root", "modify_root", "write_root", "environment", "env",
               "clock", "random", "file_limit", "timeout_ms", "system", "network", "dns", "udp", "http",
               "https_hosts", "stream_limit", "idle_timeout_ms", "receive_limit", "max_bytes", "max_connections"}
GRANTS = WASI_GRANTS | {"listen", "processes", "sqlite", "webrtc"}

# Minimum required denominators pinned by ADR 0363 / ADR 0373 (#653).
# Detecting denominator shrinkage prevents quietly deleting required inputs or
# reclassifying gaps out of the required set.
DENOMINATOR_FLOORS = {
    "wasm-gc": {"required_ok": 485, "required_runtime_error": 18},
    "wasm": {"required_ok": 475, "required_runtime_error": 16},
    "wasip2:cli": {"required_ok": 485, "required_runtime_error": 18},
    "wasip2:http": {"required_ok": 5, "required_runtime_error": 0},
}

# An entry is "pass" or one of these. Each is unmet and stays in its denominator.
UNMET = {
    "gap": "no direct artifact: the compiler refused the program",
    "legacy_fallback": "the compiler turned to the bundled interpreter, whether or not it published one",
    "host_generated": "direct, but the host generated it and not Stage 2",
    "mismatch": "output, status, diagnostic or position differs from the expectation",
    "invalid_artifact": "the artifact is not what its target or its record says, or the engine rejected it",
    "not_stage2": "the compiler had no Stage 2, or Stage 0 gave the answer",
    "timeout": "the time limit was reached",
    "env_error": "a tool, peer or trace was unavailable",
}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def load(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))


def input_id(item):
    return item["path"] + ("#" + item["variant"] if item.get("variant") else "")


def entry_id(item, target):
    return f"{input_id(item)}@{target}"


# --- Sources ---------------------------------------------------------------------------------------


def strip_source(text):
    """Blank comments and the text of string and character literals. An interpolation is kept."""
    out, i, n = [], 0, len(text)
    while i < n:
        c = text[i]
        if text.startswith("//", i):
            end = text.find("\n", i)
            i = n if end < 0 else end
        elif c == '"':
            out.append('"')
            i += 1
            while i < n and text[i] != '"':
                if text[i] == "\\":
                    i += 2
                elif text[i] == "{" and (m := re.match(r"\{([^{}\"\\\n]+)\}", text[i:])):
                    out.append(" " + m[1] + " ")
                    i += m.end()
                else:
                    i += 1
            out.append('"')
            i += 1
        elif c == "'" and (m := re.match(r"'(\\u\{[0-9a-fA-F]+\}|\\.|[^'\\\n])'", text[i:])):
            out.append("' '")
            i += m.end()
        else:
            out.append(c)
            i += 1
    return "".join(out)


IMPORT = re.compile(r"^[ \t]*import[ \t]+(std(?:\.\w+)+)(?:\.\{([^}]*)\})?(?:[ \t]+as[ \t]+(\w+))?[ \t]*$",
                    re.M)


def functions(code):
    """(name, body) of each function. The text before the first one is not a body."""
    found = list(re.finditer(r"\bfn\s+(\w+)", code))
    for i, m in enumerate(found):
        yield m[1], code[m.end():found[i + 1].start() if i + 1 < len(found) else len(code)]


def reachable(code, entries=("main", "handle")):
    """The bodies reachable by name from the entry points. An approximation that errs towards
    keeping a function: any mention of its name counts as a call."""
    bodies = collections.defaultdict(list)
    for name, body in functions(code):
        bodies[name].append(body)
    seen, todo = set(), [e for e in entries if e in bodies]
    while todo:
        name = todo.pop()
        if name in seen:
            continue
        seen.add(name)
        words = set(re.findall(r"\w+", " ".join(bodies[name])))
        todo += [w for w in words if w in bodies and w not in seen]
    return "\n".join(body for name in sorted(seen) for body in bodies[name])


def calls_operation(text, module, operation):
    """Whether a program calls `operation` of `module` from its entry point. An import, a comment,
    a string or a function nobody calls is not a use."""
    code = strip_source(text)
    body = reachable(code)
    for m in IMPORT.finditer(code):
        if m[1] != module:
            continue
        name = re.escape(m[3] or module.rsplit(".", 1)[1])
        op = re.escape(operation)
        if m[2] is None:
            if re.search(rf"\b{name}\.{op}\s*(\[[^\]]*\]\s*)?\(", body):
                return True
        else:
            for part in m[2].split(","):
                words = part.split()
                if words and words[0] == operation and re.search(
                        rf"(?<![\w.]){re.escape(words[-1])}\s*(\[[^\]]*\]\s*)?\(", body):
                    return True
    return False


def is_operation(text, name):
    """A public function of a module, or a constructor of one of its public enums."""
    if re.search(rf"^pub (async )?fn {re.escape(name)}\b", text, re.M):
        return True
    return any(re.search(rf"^\s*{re.escape(name)}\s*[(,{{]", m[1], re.M)
               for m in re.finditer(r"^pub enum [^{]*\{(.*?)^\}", text, re.M | re.S))


def std_modules(root):
    base = root / STD
    if not base.is_dir():
        return {}
    return {"std." + p.relative_to(base).with_suffix("").as_posix().replace("/", "."): p
            for p in base.rglob("*.shiki")}


def corpus_files(root):
    return {p.relative_to(root).as_posix() for d in CORPUS for p in (root / d).rglob("*.shiki")}


# --- Manifest --------------------------------------------------------------------------------------


def category(item, target):
    return "intentional_unsupported" if target in item.get("unsupported", {}) else item["category"]


def entries(manifest):
    """Every (input, target, form, grants) of the matrix."""
    for item in manifest["inputs"]:
        for target in MODE_TARGETS[item["mode"]]:
            yield {"id": entry_id(item, target), "input": item["path"], "variant": item.get("variant"),
                   "target": target, "mode": item["mode"], "grants": item.get("grants", {}),
                   "category": category(item, target), "item": item,
                   "unsupported": item.get("unsupported", {}).get(target)}


def operation_referenced(operation, item, manifest, root):
    """Whether `item` (including its driver, package modules, and imported std modules) actually
    references the claimed unsupported `operation` (ADR 0373)."""
    paths = [root / item["path"]]
    if item.get("driver"):
        paths.append(root / item["driver"])
    for mod in (manifest or {}).get("modules", []):
        if mod.get("of") == item["path"]:
            paths.append(root / mod["path"])
    raw_texts = [p.read_text("utf-8") for p in paths if p.is_file()]
    if not raw_texts:
        return False
    std_map = std_modules(root)
    seen_std = set()
    todo = [m[1] for text in raw_texts for m in IMPORT.finditer(strip_source(text))]
    while todo:
        mod_name = todo.pop()
        if mod_name in seen_std or mod_name not in std_map:
            continue
        seen_std.add(mod_name)
        mod_text = std_map[mod_name].read_text("utf-8")
        raw_texts.append(mod_text)
        todo.extend(m[1] for m in IMPORT.finditer(strip_source(mod_text)))
    raw = "\n".join(raw_texts)
    code = strip_source(raw)
    if operation == 'extern "C"':
        no_comments = re.sub(r"//[^\n]*", "", raw)
        return re.search(r'\bextern\s+"C"(?=\s|$)', no_comments) is not None
    if "." in operation:
        return re.search(rf"(?<!\w){re.escape(operation)}(?!\w)", code) is not None
    return re.search(rf"\b{re.escape(operation)}\b", code) is not None


def check_unsupported(name, target, record, root, item=None, manifest=None):
    missing = [k for k in UNSUPPORTED_FIELDS if not str(record.get(k) or "").strip()]
    if missing:
        yield f"{name}: intentional_unsupported on {target} lacks {', '.join(missing)}"
        return
    if record["target"] != target:
        yield f"{name}: intentional_unsupported names target {record['target']!r}, not {target!r}"
    if record.get("kind") not in UNSUPPORTED_KINDS:
        yield f"{name}: intentional_unsupported on {target} needs a kind of {UNSUPPORTED_KINDS}"
    if not re.fullmatch(r"\d{4}", str(record["adr"])) or not list(
            (root / "specification").glob(f"{record['adr']}-*.md")):
        yield f"{name}: intentional_unsupported on {target} names no ADR: {record['adr']!r}"
    if not re.fullmatch(r"#\d+", record["owner"]):
        yield f"{name}: intentional_unsupported on {target} needs an issue as its owner"
    if (record["target"], record["operation"], record.get("kind"), str(record["adr"])) not in ALLOWED_UNSUPPORTED:
        yield (f"{name}: ADR 0363 does not allow {record['operation']!r} to be {record.get('kind')} on "
               f"{target} under ADR {record['adr']}")
    if re.search(r"未実装|not (yet )?implemented|unimplemented|todo", record["reason"], re.I):
        yield f"{name}: a missing implementation on {target} is a gap, not intentional_unsupported"
    if item is not None and not operation_referenced(record["operation"], item, manifest, root):
        yield (f"{name}: intentional_unsupported on {target} claims {record['operation']!r}, "
               "which is not referenced by the input or its imports")


def check_std(manifest, root):
    modules, rows = std_modules(root), manifest["std"]
    names = [r["module"] for r in rows]
    for name, n in collections.Counter(names).items():
        if n > 1:
            yield f"{name}: duplicate standard module"
    for name in sorted(modules.keys() - set(names)):
        yield f"{name}: unclassified standard module"
    for name in sorted(set(names) - modules.keys()):
        yield f"{name}: standard module does not exist"
    commands = {input_id(i): i for i in manifest["inputs"]}
    for row in rows:
        name = row["module"]
        if row.get("class") not in STD_CLASSES:
            yield f"{name}: unknown standard module class {row.get('class')!r}"
        if name not in modules:
            continue
        if row.get("class") != "public":
            if not row.get("reason"):
                yield f"{name}: a module that is not public needs a reason"
            continue
        item, op = commands.get(row.get("input")), row.get("operation") or ""
        if item is None or item["category"] not in ("required_ok", "required_runtime_error"):
            yield f"{name}: public module without an executed input"
            continue
        if all(target in item.get("unsupported", {}) for target in MODE_TARGETS[item["mode"]]):
            yield f"{name}: {row['input']} is unsupported on every target, so it never runs {op}"
            continue
        if item.get("args"):
            yield f"{name}: {row['input']} chooses what it runs by its arguments, so it does not show that it runs {op}"
            continue
        if not op or not is_operation(modules[name].read_text("utf-8"), op):
            yield f"{name}: {op!r} is not a public operation of the module"
        elif not calls_operation((root / item["path"]).read_text("utf-8"), name, op):
            yield f"{name}: {row['input']} does not call {op} (an import alone is not a use)"


def build_required_pin(manifest):
    """Canonical pinned table of every required entry's identity, category, mode, and grants (ADR 0373)."""
    pinned = {}
    for entry in entries(manifest):
        if entry["category"] in ("required_ok", "required_runtime_error"):
            pinned[entry["id"]] = {
                "category": entry["category"],
                "mode": entry["mode"],
                "grants": entry["grants"],
            }
    return {"schemaVersion": 1, "adr": "0373", "entries": dict(sorted(pinned.items()))}


def check_denominators(manifest, floors=DENOMINATOR_FLOORS, root=ROOT, pin=None):
    """Detect denominator shrinkage, required-entry swaps/reclassification, grant weakening,
    and verify every allowed unsupported rule links to a real ADR (ADR 0373)."""
    problems = []
    counts = collections.defaultdict(collections.Counter)
    by_id = {}
    for entry in entries(manifest):
        counts[entry["target"]][entry["category"]] += 1
        by_id[entry["id"]] = entry
    for target, minimums in floors.items():
        for kind, floor in minimums.items():
            actual = counts[target][kind]
            if actual < floor:
                problems.append(
                    f"denominator shrinkage on {target}: {kind} has {actual} entries, below floor {floor}"
                )
    for target, op, kind, adr in sorted(ALLOWED_UNSUPPORTED):
        if not re.fullmatch(r"\d{4}", str(adr)) or not list((root / "specification").glob(f"{adr}-*.md")):
            problems.append(
                f"ALLOWED_UNSUPPORTED ({target}, {op}, {kind}) references missing ADR {adr!r}"
            )
    if pin is None:
        pin_path = root / REQUIRED_PIN
        if pin_path.is_file():
            pin = load(pin_path)
        elif root == ROOT:
            problems.append(f"missing pinned required-entry table {REQUIRED_PIN}")
    if pin is not None:
        pin_adr = str(pin.get("adr") or "")
        if not re.fullmatch(r"\d{4}", pin_adr) or not list((root / "specification").glob(f"{pin_adr}-*.md")):
            problems.append(f"required-entries pin references missing ADR {pin_adr!r}")
        for eid, expected in sorted((pin.get("entries") or {}).items()):
            actual = by_id.get(eid)
            if actual is None:
                problems.append(f"pinned required entry removed: {eid} (was {expected['category']})")
                continue
            if actual["category"] != expected["category"]:
                problems.append(
                    f"pinned required entry reclassified: {eid} changed from "
                    f"{expected['category']!r} to {actual['category']!r}"
                )
            if actual["mode"] != expected["mode"]:
                problems.append(
                    f"pinned required entry form changed: {eid} changed mode from "
                    f"{expected['mode']!r} to {actual['mode']!r}"
                )
            if actual["grants"] != expected["grants"]:
                problems.append(
                    f"pinned required entry grants changed: {eid} grants altered from "
                    f"{expected['grants']!r} to {actual['grants']!r}"
                )
    return problems


def check_no_fallback(report):
    """Enforce zero automatic fallback to the bundled interpreter across all targets (ADR 0373)."""
    problems = []
    for (target, kind), stats in sorted(fallbacks(report).items()):
        problems.append(
            f"automatic fallback detected on {target} ({kind}): "
            f"{stats['attempts']} attempts ({stats['bundles']} bundles, {stats['failed']} failed)"
        )
    return problems


def check_manifest(manifest, root=ROOT):
    problems = []
    add = problems.append
    files, seen = corpus_files(root), collections.Counter()
    for item in manifest["inputs"]:
        name = input_id(item)
        seen[name] += 1
        if item["path"] not in files:
            add(f"{name}: input does not exist in the corpus")
            continue
        if item.get("category") not in CATEGORIES:
            add(f"{name}: unclassified input (category {item.get('category')!r})")
            continue
        if item.get("mode") not in MODE_TARGETS:
            add(f"{name}: unknown mode {item.get('mode')!r}")
            continue
        if (item["mode"] == "prove") != (item["category"] == "proof_only"):
            add(f"{name}: proof_only and the prove mode belong together")
        if "targets" in item:
            add(f"{name}: targets follow from the mode and cannot be narrowed")
        if unknown := sorted(item.get("grants", {}).keys() - GRANTS):
            add(f"{name}: unknown grants {unknown}")
        for path in item.get("files", {}).values():
            if not (root / path).is_file():
                add(f"{name}: missing fixture {path}")
        if item.get("driver") and not (root / item["driver"]).is_file():
            add(f"{name}: missing driver {item['driver']}")
        text = (root / item["path"]).read_text("utf-8")
        if item.get("driver"):
            text += (root / item["driver"]).read_text("utf-8")
        code = strip_source(text)
        has_main = bool(re.search(r"\bfn\s+main\s*\(", code))
        if item["category"] in ("required_ok", "required_runtime_error"):
            if item["mode"] == "command" and not has_main:
                add(f"{name}: a command needs a main function")
            if item["mode"] == "http" and (has_main or not re.search(r"\bpub (async )?fn handle\b", code)):
                add(f"{name}: an HTTP proxy needs a public handle and no main")
            if item["mode"] == "http" and not item.get("requests"):
                add(f"{name}: an HTTP proxy needs requests")
        if item["category"] == "proof_only" and has_main:
            add(f"{name}: a program with main is not proof_only")
        if item["category"] == "required_runtime_error" and not item.get("diagnostic"):
            add(f"{name}: a runtime error needs its diagnostic code")
        if item["category"] == "expected_compile_error" and not item.get("diagnostic"):
            add(f"{name}: a compile error needs its diagnostic code")
        if item["category"] == "intentional_unsupported":
            add(f"{name}: record intentional_unsupported per target, with the required category")
        for target, record in item.get("unsupported", {}).items():
            if target not in MODE_TARGETS[item["mode"]]:
                add(f"{name}: intentional_unsupported for an unrelated target {target!r}")
            problems.extend(check_unsupported(name, target, record, root, item=item, manifest=manifest))
    owners = {i["path"] for i in manifest["inputs"]}
    for part in manifest["modules"]:
        seen[part["path"]] += 1
        if part["path"] not in files:
            add(f"{part['path']}: module does not exist in the corpus")
        if part.get("of") not in owners:
            add(f"{part['path']}: module of an unknown input {part.get('of')!r}")
        elif part["path"] in files and re.search(
                r"\bfn\s+main\s*\(", strip_source((root / part["path"]).read_text("utf-8"))):
            add(f"{part['path']}: a program with main is an input, not a module")
    for name, n in seen.items():
        if n > 1:
            add(f"{name}: duplicate entry")
    known = owners | {m["path"] for m in manifest["modules"]}
    problems += [f"{p}: unclassified input (not in the manifest)" for p in sorted(files - known)]
    problems += check_std(manifest, root)
    return problems


# --- Measurements -----------------------------------------------------------------------------------


def route_status(route):
    """None if Stage 2 Core generated and published the artifact, else why it did not count."""
    if route is None:
        return "env_error"
    if route.get("stage2") not in ("embedded", "external") or route.get("frontend") != "stage2":
        return "not_stage2"
    events = route.get("events") or []
    outputs = [e for e in events if e["event"] == "output"]
    if route.get("actualRoute") in ("legacy", "legacy_fallback") or any(
            e["event"] == "fallback" for e in events) or any(
            e.get("artifact") != "direct" for e in outputs):
        return "legacy_fallback"
    if route.get("actualRoute") != "core":
        return "gap"
    if len(outputs) != 1:
        return "env_error"
    return None if outputs[0].get("by") == "stage2" else "host_generated"


SHA256 = re.compile(r"[0-9a-f]{64}")


def is_sha256(value):
    return isinstance(value, str) and SHA256.fullmatch(value) is not None


def first_rejection(route):
    """The event that first said why the program was not generated."""
    return next((e for e in (route or {}).get("events") or [] if isinstance(e.get("feature"), str)), None)


def fell_back(route):
    return bool(route) and (route.get("actualRoute") in ("legacy", "legacy_fallback") or any(
        e["event"] == "fallback" for e in route.get("events") or []))


def record_problem(entry, route):
    """Why a route record does not describe this build, or None."""
    want = entry["target"].split(":")[0]
    if route.get("requestedPipeline") != "auto":
        return f"the route record is of --pipeline {route.get('requestedPipeline')}"
    if route.get("command") != "build" or route.get("target") != want:
        return f"the route record is of {route.get('command')} --target {route.get('target')}, not build --target {want}"
    return None


# What a published file must be, independently of what the compiler recorded about it.
FORMATS = {"wasm-gc": "module", "wasm": "module", "wasip2:cli": "component", "wasip2:http": "component"}
WORLDS = {"wasip2:cli": "command", "wasip2:http": "proxy"}
ENTRY_POINTS = {"wasip2:cli": "wasi:cli/run", "wasip2:http": "wasi:http/incoming-handler"}


def is_size(value):
    return type(value) is int and value > 0


def publication_problem(made):
    """Why the published file and the output of the route record contradict each other, or None. This holds for
    every build, whatever it was expected to do and whatever became of it."""
    published, size = made.get("published"), made.get("publishedBytes")
    if made.get("route") is None:
        return "a file was published without a route record" if published else None
    recorded = [e.get("bytes") for e in made["route"].get("events") or [] if e["event"] == "output"]
    if not published:
        if recorded or size is not None:
            return f"nothing was published, but its size is {size} and the route record says {recorded}"
        return None
    if len(recorded) != 1:
        return f"a file was published, but the route record has {len(recorded)} outputs"
    if not is_size(size) or not is_size(recorded[0]):
        return f"sizes are positive numbers, not {size!r} and {recorded}"
    return None if recorded == [size] else f"the file has {size} bytes, the route record says {recorded}"


def artifact_problem(entry, made):
    """Why the published file is not the direct artifact of this target, or None."""
    target, events = entry["target"], made["route"].get("events") or []
    if made.get("format") != FORMATS[target]:
        return f"a {made.get('format')} was published where {target} needs a {FORMATS[target]}"
    if not is_sha256(made.get("sha256")):
        return "the file has no digest"
    adapters = [(e.get("adapter"), e.get("by")) for e in events if e["event"] == "adapter_attached"]
    if any(a != ("wasi_snapshot_preview1", "stage2") for a in adapters):
        return f"an unknown adapter: {adapters}"
    worlds = [e.get("world") for e in events if e["event"] == "adapter_attached"]
    if worlds != ([WORLDS[target]] if target in WORLDS else []):
        return f"the adapter's world is {worlds}, not {WORLDS.get(target)}"
    if made.get("entryPoint") != ENTRY_POINTS.get(target):
        return f"the file exports {made.get('entryPoint')}, not {ENTRY_POINTS.get(target)}"
    return None


def same_diagnostic(got, want, message=True):
    """Code, source file and position, and the message. A missing file is a difference."""
    if got is None or want is None:
        return got is want
    return all(got.get(k) == want.get(k)
               for k in ("code", "file", "startByte", "endByte", *(["message"] if message else [])))


def names_operation(operation, text):
    """Whether a message is about an operation."""
    word = "extern" if operation.startswith("extern") else operation
    return re.search(rf"(?<!\w){re.escape(word)}(?!\w)", text or "") is not None


def points_at_operation(operation, diag, source):
    """Whether a diagnostic's position is the use of an operation. An effect has no call: its use is the
    signature that declares it, so the name of that function is its position (ADR 0363)."""
    start, end = diag.get("startByte"), diag.get("endByte")
    if type(start) is not int or type(end) is not int or not 0 <= start < end:
        return False
    data = source.encode()
    text = data[start:end].decode("utf-8", "replace")
    # ADR 0457 locates the unavailable argument source at the authored typed call.
    if operation == "Cli.args" and names_operation("std.cli.parse", diag.get("message")):
        return any(m[1] == "std.cli" and not m[2] and re.fullmatch(
            re.escape(m[3] or "cli") + r"\.parse\s*\(\s*\)", text) for m in IMPORT.finditer(strip_source(source)))
    if operation.startswith("extern"):
        return "extern" in text or re.search(rf'extern\s+"C"\s+fn\s+{re.escape(text)}\b', source) is not None
    if "." in operation:
        return re.search(rf"(?<![a-z0-9]){re.escape(operation.rsplit('.', 1)[1])}(?![a-z0-9])", text) is not None
    if operation in text:
        return True
    signature = re.match(r"[^{]*effects\s*\{([^}]*)\}", data[end:].decode("utf-8", "replace"))
    return (data[:start].decode("utf-8", "replace").rstrip().endswith("fn") and signature is not None
            and operation in re.findall(r"\w+", signature[1]))


def reference_problem(item, ref):
    """Why the expected behaviour of an input is unknown, or None."""
    if not ref:
        return "no reference"
    if ref.get("timeout"):
        return "time limit"
    if ref.get("error") or ref.get("exit") is None:
        return ref.get("error") or "no exit status"
    said = "\n".join([ref.get("stdout") or "", ref.get("stderr") or "", (ref.get("diagnostic") or {}).get("message") or ""])
    if m := re.search(r"requires a CLI built with [-\w ]+", said):
        return "the interpreter lacks a feature: " + m[0].strip()
    diag = ref.get("diagnostic") or {}
    if diag and not (isinstance(diag.get("file"), str) and diag["file"] and isinstance(diag.get("startByte"), int)
                     and isinstance(diag.get("endByte"), int)):
        return "a diagnostic without a source position"
    code = diag.get("code")
    shown = f"{code}: {(ref.get('diagnostic') or {}).get('message')}" if code else f"status {ref['exit']}"
    if item["category"] == "required_ok" and ref["exit"] != 0:
        return shown
    if item["category"] in ("required_runtime_error", "expected_compile_error") and (
            ref["exit"] == 0 or code != item["diagnostic"]):
        return f"{shown}, not {item['diagnostic']}"
    return None


def evaluate_proof(item, ref):
    """From the solver's whole answer, which the reference keeps."""
    if (why := reference_problem(item, ref)) is not None:
        return ("timeout" if ref.get("timeout") else "env_error"), f"prove: {why}", None
    want = item.get("proof", "verified")
    try:
        answer = json.loads(ref["stdout"])
    except ValueError:
        answer = {}
    states = {f.get("status") for f in answer.get("functions") or []}
    theorems = {f.get("status") for f in answer.get("theorems") or []}
    if want == "verified":
        ok = (ref["exit"] == 0 and answer.get("status") == "verified" and states | theorems != set()
              and states <= {"proven"} and theorems <= {"kernel_checked", "proven"})
    else:
        ok = ref["exit"] == 1 and answer.get("status") == "unverified" and want in states
    return ("pass" if ok else "mismatch"), (None if ok else
                                            f"prove: not {want}, exit {ref['exit']}, {answer.get('status')}"), {"proof": ok}


def evaluate_compile_error(item, made, ref):
    if (why := reference_problem(item, ref)) is not None:
        return "env_error", f"check: {why}", None
    own, diag, want = ref.get("stage2") or {}, made.get("diagnostic"), ref["diagnostic"]
    if not is_sha256(own.get("executableSha256")):
        return "env_error", "check: no answer of the standalone Stage 2", None
    if own.get("timeout") or own.get("error") or own.get("exit") != (1 if own.get("diagnostic") else 0):
        return "env_error", f"check: Stage 2 gave no answer (exit {own.get('exit')})", None
    same = same_diagnostic(diag, want)
    compare = {"diagnostic": same, "exit": made["exit"] == ref["exit"], "published": not made["published"]}
    if fell_back(made.get("route")):
        return "legacy_fallback", "compile error: the compiler turned to the bundled interpreter", compare
    if made["published"] or diag is None:
        return "mismatch", f"compile error: {item['diagnostic']} was not reported", compare
    if diag["code"] != want["code"]:
        return "mismatch", f"compile error: {diag['code']} for {want['code']}", compare
    if not same:
        part = "message" if same_diagnostic(diag, want, message=False) else "position"
        return "mismatch", f"compile error: the {part} of {diag['code']} differs", compare
    if not compare["exit"]:
        return "mismatch", f"compile error: exit {made['exit']} for {ref['exit']}", compare
    # Inside `shiki`, Stage 2 hands a program over to Stage 0, both when it accepts it and at several of its
    # own errors, and leaves no route record. The standalone Stage 2 has nobody to hand it to.
    if not same_diagnostic(own.get("diagnostic"), diag):
        said = f"says {own['diagnostic']['code']}: {own['diagnostic']['message']}" if own.get("diagnostic") else "accepts it"
        return "not_stage2", f"compile error: Stage 2 {said}, and Stage 0 reported {diag['code']}", compare
    return "pass", None, compare


def evaluate_refusal(entry, made, source):
    """An intended refusal is Stage 2's own answer about that operation, at its position."""
    rule, route, diag = entry["unsupported"], made.get("route"), made.get("diagnostic") or {}
    operation, no = rule["operation"], {"diagnostic": False}
    if route is None:
        return "env_error", "intended refusal: no route record", no
    if (why := record_problem(entry, route)) is not None:
        return "env_error", f"intended refusal: {why}", no
    if fell_back(route) or made.get("bundled"):
        return "legacy_fallback", "intended refusal: " + (
            "the bundled interpreter was published" if made["published"] else "given only after a fallback attempt"), no
    if route.get("stage2") not in ("embedded", "external") or route.get("frontend") != "stage2":
        return "not_stage2", "intended refusal: not given by Stage 2", no
    if made["published"] or made["exit"] == 0 or route.get("actualRoute") != "unsupported" or any(
            e["event"] == "output" for e in route.get("events") or []):
        return "mismatch", "intended refusal: an artifact was published", no
    first = first_rejection(route)
    if first is None or first.get("event") != "stage2_rejected" or first.get("by") != "stage2" or not names_operation(operation, first["feature"]):
        return "mismatch", f"intended refusal: stopped before the operation: {(first or {}).get('feature')}"[:220], no
    if diag.get("code") != rule["expected_diagnostic"]:
        return "mismatch", f"intended refusal: {diag.get('code')} for {rule['expected_diagnostic']}", no
    if made["exit"] != 1:
        return "mismatch", f"intended refusal: exit {made['exit']}", no
    if not names_operation(operation, diag.get("message")):
        return "mismatch", "intended refusal: the message does not name the operation", no
    if diag.get("file") != Path(entry["input"]).name:
        return "mismatch", f"intended refusal: the position is in {diag.get('file')}, not in the program", no
    span = first.get("span") or {}
    if (first.get("code"), Path(span.get("file") or "").name, span.get("startByte"), span.get("endByte"),
            route.get("feature")) != (*(diag.get(k) for k in ("code", "file", "startByte", "endByte")), first["feature"]):
        return "mismatch", "intended refusal: the diagnostic is not that of the route record", no
    if not points_at_operation(operation, diag, source):
        return "mismatch", "intended refusal: the position is not the operation", no
    return "pass", None, {"diagnostic": True}


def evaluate(entry, raw, ref, source=""):
    """(status, reason, comparison) from what was observed, and from nothing else. `run` stores the
    result and `check --report` computes it again."""
    item, kind = entry["item"], entry["category"]
    if kind == "proof_only":
        return evaluate_proof(item, ref)
    made, ran = raw.get("build"), raw.get("run")
    if made is None:
        return "env_error", "the entry was not built", None
    if made.get("timeout"):
        return "timeout", "build: time limit", None
    if made.get("error") or made.get("exit") is None:
        return "env_error", f"build: {made.get('error')}", None
    if made.get("route") is not None and (why := publication_problem(made)) is not None:
        return "invalid_artifact", f"artifact: {why}", None
    if kind == "expected_compile_error":
        return evaluate_compile_error(item, made, ref)
    if kind == "intentional_unsupported":
        return evaluate_refusal(entry, made, source)
    # Required programs. The route comes first: matching output never hides a fallback.
    route, diag = made.get("route"), made.get("diagnostic")
    shown = diag and f"{diag['code']}: {diag['message']}"
    if route is None and made["exit"] != 0 and diag and not made["published"]:
        return "gap", shown, None
    state = route_status(route)
    if made.get("bundled") and state != "not_stage2":
        state = "legacy_fallback"
    if state is not None:
        first = first_rejection(route)
        return state, first["feature"] if first else shown or f"route: {state}", None
    if (why := record_problem(entry, route)) is not None:
        return "env_error", why, None
    if made["exit"] != 0 or not made["published"]:
        return "gap", shown or "build failed after its route was recorded", None
    if (why := artifact_problem(entry, made)) is not None:
        return "invalid_artifact", f"artifact: {why}", None
    if diag is not None:
        return "env_error", f"build: {shown}, beside an artifact", None
    if made.get("bundled") is not False:
        return "env_error", "the artifact was not searched for the interpreter", None
    if (why := reference_problem(item, ref)) is not None:
        return "env_error", f"reference: {why}", None
    if ran is None:
        return "env_error", "the artifact was not executed", None
    if ran.get("timeout"):
        return "timeout", "run: time limit", None
    if ran.get("error") or ran.get("exit") is None:
        return "env_error", f"run: {ran.get('error')}", None
    stderr = ran.get("stderr") or ""
    if re.search(r"failed to (compile|parse)|CompileError|invalid (wasm|component)|LinkError|unknown import"
                 r"|matching implementation was not found|failed to instantiate", stderr):
        return "invalid_artifact", "engine: " + engine_error(stderr), None
    got, want = ran.get("diagnostic"), ref.get("diagnostic")
    compare = {"stdout": same_stream("stdout", ran, ref), "stderr": same_stream("stderr", ran, ref),
               "exit": ran["exit"] == ref["exit"], "diagnostic": same_diagnostic(got, want),
               "files": ran.get("files") is not None and ran["files"] == ref.get("files")}
    if all(compare.values()):
        return "pass", None, compare
    if not compare["exit"] and got is None and stderr:
        why = "engine trap: " + engine_error(stderr)
    elif not compare["exit"]:
        why = f"exit {ran['exit']} for {ref['exit']}, " + (f"{got['code']}: {got['message']}" if got else "no diagnostic")
    elif not compare["stdout"]:
        why = "stdout differs" + first_difference(ran.get("stdout") or "", ref.get("stdout") or "")
    elif not compare["diagnostic"]:
        part = ("code" if not (got and want) or got["code"] != want["code"] else
                "file" if got.get("file") != want.get("file") else
                "message" if same_diagnostic(got, want, message=False) else "position")
        why = f"diagnostic {part} differs"
        if part == "message":
            why += f": {got['message'][:80]!r} for {want['message'][:80]!r}"
    elif not compare["files"]:
        why = "the files it left differ"
    else:
        why = "stderr differs"
    return "mismatch", "run: " + why, compare


def same_stream(name, got, want):
    """Digest, size and kept text. The text is a prefix, so none of them stands for another."""
    keys = [name, *(name + k for k in STREAM_FIELDS)]
    return is_sha256(got.get(name + "Sha256")) and all(k in got and got[k] == want.get(k) for k in keys)


def first_difference(got, want):
    """The first line that differs. It tells one cause of wrong output from another, so that a new one is
    not counted under a known one."""
    for a, b in itertools.zip_longest(got.splitlines(), want.splitlines()):
        if a != b:
            return f": {a if a is None else a[:80]!r} for {b if b is None else b[:80]!r}"
    return ""


def engine_error(text):
    lines = [s.strip() for s in text.splitlines() if s.strip()]
    for line in lines:
        if re.search(r"wasm trap|Error:|CompileError|unknown import|not found|exhausted", line):
            return line[:200]
    return lines[0][:200] if lines else "no message"


# The text of an output that a report keeps, in characters.
STREAM_LIMIT, PROOF_LIMIT = 600, 1_000_000
STREAM_FIELDS = ("Bytes", "Sha256", "Truncated")


def stream(name, data, limit=STREAM_LIMIT):
    """An output as a report keeps it. `data` is valid UTF-8."""
    text = data.decode("utf-8")
    return {name: text[:limit], f"{name}Bytes": len(data), f"{name}Sha256": digest(data),
            f"{name}Truncated": len(text) > limit}


def stream_problem(name, row, limit=STREAM_LIMIT):
    """Why the text, size and digest of an output do not belong together, or None."""
    text, size, sha, cut = (row.get(k) for k in (name, *(name + k for k in STREAM_FIELDS)))
    if not isinstance(text, str) or type(size) is not int or not is_sha256(sha) or type(cut) is not bool:
        return "needs its text, size, digest and whether it was truncated"
    kept = text.encode("utf-8", "surrogatepass")
    if not cut:
        if len(kept) != size:
            return f"has {len(kept)} bytes, not {size}"
        return None if digest(kept) == sha else "does not have its digest"
    if len(text) != limit:
        return f"is truncated at {len(text)} characters, not {limit}"
    return None if size > len(kept) else f"is truncated, yet the whole has {size} bytes"


def classify(reason, rules):
    return next((rule["id"] for rule in rules if re.search(rule["pattern"], reason)), "unassigned")


# --- Checking a report -------------------------------------------------------------------------------


def digests(value, path=""):
    """Every digest of a record, with its place."""
    if isinstance(value, dict):
        for key, v in value.items():
            if v is not None and (key == "sha256" or key.endswith("Sha256")):
                yield f"{path}.{key}", v
            elif key == "files" and isinstance(v, dict):
                yield from ((f"{path}.files.{n}", d) for n, d in v.items() if d != "directory")
            else:
                yield from digests(v, f"{path}.{key}")


NULL = type(None)
STREAM = {"": (str,), "Bytes": (int,), "Sha256": (str,), "Truncated": (bool,)}
DIAGNOSTIC = {"code": (str,), "message": (str, NULL), "file": (str, NULL), "startByte": (int, NULL),
              "endByte": (int, NULL), "text": (str, NULL)}
ROUTE = {"command": (str,), "target": (str,), "requestedPipeline": (str,), "actualRoute": (str,), "frontend": (str,),
         "stage2": (str,), "reason": (str, NULL), "feature": (str, NULL), "line": (int, NULL), "column": (int, NULL),
         "events": (list,)}
ROUTE_VALUES = {"command": ("build",), "target": ("wasm", "wasm-gc", "wasip2"), "requestedPipeline": ("auto",),
                "actualRoute": ("core", "legacy", "legacy_fallback", "unsupported"), "frontend": ("stage0", "stage2"),
                "stage2": ("embedded", "external", "absent")}
SIDES, WHY = ("stage2", "host"), {"code": re.compile(r"SHK-[A-Z]\d{3}"), "feature": re.compile(r"(?s).+")}
PHASE = {"phase": ("requirement", "check", "generate", "link", "bundle", "unknown")}
# The fields of each event (compiler_host/route.rs and its callers), each with its values, its pattern or its type.
EVENTS = {
    "stage2_rejected": {"by": ("stage2",), **WHY, **PHASE}, "host_rejected": {"by": ("host",), **WHY, **PHASE},
    "validator_rejected": {"by": SIDES, **WHY}, "large_function": {"by": ("host",), **WHY},
    "handoff": {"by": ("stage2",), "from": ("stage2",), "to": ("host",)},
    "fallback": {"by": ("host",), "to": ("bundled_runner",), "permittedBy": ("auto",)},
    "provider_linked": {"by": SIDES},
    "adapter_attached": {"by": SIDES, "adapter": ("wasi_snapshot_preview1",), "world": ("command", "proxy")},
    "output": {"by": SIDES, "artifact": ("direct", "bundled_runner"), "bytes": int}}
# Where a rejection happened. All of it is known, or none.
SITE = ("span", "line", "column")
SITED = {"stage2_rejected", "host_rejected", "large_function"}
RUN = {"exit": (int, NULL), "ms": (int,), "diagnostic": (dict, NULL), "files": (dict,),
       **{f"stdout{k}": v for k, v in STREAM.items()}, **{f"stderr{k}": v for k, v in STREAM.items()}}
ARTIFACT = {"sha256": (str, NULL), "publishedBytes": (int, NULL), "format": (str, NULL), "entryPoint": (str, NULL),
            "bundled": (bool, NULL)}
BUILD = {**{k: v for k, v in RUN.items() if k != "files" and not k.startswith("stdout")}, **ARTIFACT,
         "published": (bool,), "route": (dict, NULL)}
OPTIONAL = {"timeout": (bool,), "error": (str,), "inputSha256": (str,), "executableSha256": (str,), "stage2": (dict,)}
ROW = {"id": (str,), "input": (str,), "variant": (str, NULL), "target": (str,), "mode": (str,), "category": (str,),
       "grants": (dict,), "status": (str,), "reason": (str, NULL), "class": (str, NULL), "comparison": (dict, NULL),
       "inputSha256": (str,), "build": (dict, NULL), "run": (dict, NULL)}


PROBE = {"module": (str,), "input": (str,), "operation": (str,), "inputSha256": (str,), "exit": (int, NULL),
         "calls": (int,), "function": (str, NULL), "file": (str, NULL), "startByte": (int, NULL), "refused": (str, NULL)}


def shape_problems(value, shape, where, optional=None):
    """Fields that are missing, unknown or of another type. An absent field must not compare equal to another
    absent field, and `True` is not the number 1."""
    if type(value) is not dict:
        yield f"{where} is not a record"
        return
    known = {**shape, **(optional or {})}
    for key in sorted(shape.keys() - value.keys()):
        yield f"{where} lacks {key}"
    for key, v in value.items():
        if key not in known:
            yield f"{where} has an unknown field {key}"
        elif type(v) not in known[key]:
            yield f"{where}.{key} is {v!r}"


def position_problem(start, end):
    """A negative offset would count from the end of the source."""
    if start is None and end is None:
        return None
    ok = type(start) is int and type(end) is int and 0 <= start <= end
    return None if ok else f"has the position {start!r} to {end!r}"


def event_problems(where, event):
    """An event has exactly the fields of its kind."""
    kind = event.get("event") if type(event) is dict else None
    if type(kind) is not str or kind not in EVENTS:
        yield f"{where} is an unknown event {event!r}"
        return
    where, fields = f"{where} ({kind})", EVENTS[kind]
    site = [k for k in SITE if k in event] if kind in SITED else []
    for key in sorted(fields.keys() - event.keys()):
        yield f"{where} lacks {key}"
    for key, value in event.items():
        if key == "event" or key in site:
            continue
        rule = fields.get(key)
        if rule is None:
            yield f"{where} has an unknown field {key}"
        elif not (is_size(value) if rule is int else type(value) is str and (
                value in rule if type(rule) is tuple else rule.fullmatch(value) is not None)):
            yield f"{where}.{key} is {value!r}"
    if not site or len(site) == len(SITE) and all(event[k] is None for k in SITE):
        return
    if len(site) != len(SITE):
        yield f"{where} has only {', '.join(site)} of its position"
        return
    broken = list(shape_problems(event["span"], {"file": (str,), "startByte": (int,), "endByte": (int,)}, f"{where}.span"))
    yield from broken
    if not broken and (why := position_problem(event["span"]["startByte"], event["span"]["endByte"])) is not None:
        yield f"{where}.span {why}"
    for key in ("line", "column"):
        if not is_size(event[key]):
            yield f"{where}.{key} is {event[key]!r}"


def route_problems(where, route):
    """The shape of a route record, and what its parts say about each other."""
    broken = list(shape_problems(route, ROUTE, where))
    if not broken:
        broken = [f"{where}.{k} is {route[k]!r}" for k, allowed in ROUTE_VALUES.items() if route[k] not in allowed]
        for i, event in enumerate(route["events"]):
            broken += event_problems(f"{where}.events[{i}]", event)
    if broken:
        yield from broken
        return
    names, final = [e["event"] for e in route["events"]], route["actualRoute"]
    if ("fallback" in names) != (final == "legacy_fallback"):
        yield f"{where} is {final}, with {names.count('fallback')} fallback events"
    artifacts = [e["artifact"] for e in route["events"] if e["event"] == "output"]
    if any(a != {"core": "direct"}.get(final, "bundled_runner") for a in artifacts) or final == "unsupported" and artifacts:
        yield f"{where} is {final}, with the output {artifacts}"
    first = first_rejection(route) or {}
    for key in ("feature", "line", "column"):
        if route[key] != first.get(key):
            yield f"{where}.{key} is {route[key]!r}, its first rejection says {first.get(key)!r}"


def record_problems(where, record, shape):
    """The shape of one execution, with its diagnostic and its route."""
    found = list(shape_problems(record, shape, where, OPTIONAL))
    if found:
        yield from found
        return
    if record["ms"] < 0:
        yield f"{where}.ms is {record['ms']}"
    if record["diagnostic"] is not None:
        found = list(shape_problems(record["diagnostic"], DIAGNOSTIC, f"{where}.diagnostic"))
        yield from found
        if not found and (why := position_problem(*(record["diagnostic"][k] for k in ("startByte", "endByte")))):
            yield f"{where}.diagnostic {why}"
    if shape is not BUILD:
        return
    if record["format"] not in (None, "module", "component", "empty", "unknown"):
        yield f"{where}.format is {record['format']!r}"
    if any(e not in ENTRY_POINTS.values() for e in (record["entryPoint"] or "wasi:cli/run").split(", ")):
        yield f"{where}.entryPoint is {record['entryPoint']!r}"
    left = {k for k in ARTIFACT if record[k] is not None}
    if not record["published"] and left:
        yield f"{where} published nothing, but has {', '.join(sorted(left))}"
    if record["published"] and (gone := ARTIFACT.keys() - left - {"entryPoint"}):
        yield f"{where} published a file without {', '.join(sorted(gone))}"
    if record["route"] is not None:
        found = list(route_problems(f"{where}.route", record["route"]))
        yield from found
        if found:
            return
    if (why := publication_problem(record)) is not None:
        yield f"{where}: {why}"
    elif record["published"]:
        artifact = next(e["artifact"] for e in record["route"]["events"] if e["event"] == "output")
        if record["bundled"] != (artifact == "bundled_runner"):
            yield f"{where}: the route record says {artifact}, and bundled is {record['bundled']}"


def check_evidence(name, value, source, source_name, limit=STREAM_LIMIT):
    """Records that contradict themselves or the source they talk about. Of a build only stderr is kept."""
    broken = [p for part, row in value.items() if row is not None
              for p in record_problems(part, row, BUILD if part == "build" else RUN)]
    if broken:
        yield from (f"{name}: {p}" for p in broken)
        return
    for path, found in digests(value):
        if not is_sha256(found):
            yield f"{name}: {path.lstrip('.')} is not a SHA-256 digest: {found!r}"
    for part, row in value.items():
        if not isinstance(row, dict):
            continue
        for kind in ("stderr",) if part == "build" else ("stdout", "stderr"):
            if (why := stream_problem(kind, row, limit)) is not None:
                yield f"{name}: {part} {kind} {why}"
        diag = row.get("diagnostic") or {}
        if diag.get("file") == source_name and isinstance(diag.get("startByte"), int):
            if diag.get("text") != span_text(source, diag["startByte"], diag["endByte"]):
                yield f"{name}: the {part} diagnostic does not quote its source"


def check_result(entry, row, ref, source, rules):
    """Problems of one measurement. Its verdict is computed again from the recorded evidence."""
    name, status = entry["id"], row.get("status")
    if broken := list(shape_problems(row, ROW, "the row")):
        yield from (f"{name}: {p}" for p in broken)
        return
    if status != "pass" and status not in UNMET:
        yield f"{name}: unknown status {status!r}"
        return
    for key in ("input", "variant", "target", "mode", "category", "grants"):
        if row.get(key) != entry[key]:
            yield f"{name}: measured with {key} {row.get(key)!r}, the manifest says {entry[key]!r}"
    raw = {"build": row.get("build"), "run": row.get("run")}
    yield from check_evidence(name, raw, source, Path(entry["input"]).name)
    if row["build"] is not None and type(row["build"].get("route")) is dict and (
            why := record_problem(entry, row["build"]["route"])) is not None:
        yield f"{name}: {why}"
    if row["run"] is not None and (row["build"] is None or not row["build"].get("published")):
        yield f"{name}: ran without a published artifact"
    try:
        want = evaluate(entry, raw, ref, source)
    except (KeyError, TypeError, AttributeError, ValueError) as e:
        yield f"{name}: incomplete evidence ({type(e).__name__}: {e})"
        return
    if want != (status, row.get("reason"), row.get("comparison")):
        yield f"{name}: recorded as {status} ({row.get('reason')}), the evidence says {want[0]} ({want[1]})"
    if status == "pass":
        return
    if not row.get("reason"):
        yield f"{name}: {status} without a reason"
    if not row.get("class"):
        yield f"{name}: {status} without a failure class"
    elif rules is not None and row["class"] != classify(row.get("reason") or "", rules):
        yield f"{name}: class {row['class']} does not follow from its reason"


def module_file(module):
    return "std/" + module.removeprefix("std.").replace(".", "/") + ".shiki"


def is_module_function(want, item, name, file, start, root=ROOT):
    """Whether a profiled function is the operation of a standard module, or, for a constructor, a method of its
    type. The interpreter names a library file as if it lay beside the program. A program can have such a name
    too, so the position must also be that of the function in the library itself."""
    module, operation = want["module"], want["operation"]
    beside = Path(item["path"]).parent / module_file(module)
    if file != beside.as_posix() or file == item["path"] or (root / beside).exists():
        return False
    source = std_modules(root)[module].read_bytes()
    if type(start) is not int or not 0 <= start < len(source):
        return False  # A negative offset would count from the end.
    before, after = source[:start].decode("utf-8", "replace"), source[start:].decode("utf-8", "replace")
    declared = re.match(r"\w+", after)
    if declared is None or not re.search(r"\bfn\s+$", before):
        return False
    if operation[0].isupper():
        owners = re.findall(r"^impl(?:\[[^\n]*?\])?\s+(\w+)", before, re.M)
        return name == declared[0] and owners[-1:] == [operation]
    qualified = module.replace(".", "::") + "::" + operation
    return declared[0] == operation and re.fullmatch(re.escape(qualified) + r"(\W.*)?", name) is not None


def probe_problem(want, item, probe, root=ROOT):
    """Why a record does not show that the operation of a standard module ran, or None."""
    operation, seen = want["operation"], [probe.get(k) for k in ("function", "file", "startByte")]
    if "error" in probe:
        return f"the probe failed: {probe['error']}"
    if probe.get("refused") is None:
        if type(probe.get("exit")) is not int or probe["exit"] != 0:
            return f"the profiled program ended with {probe.get('exit')!r}"
        if is_module_function(want, item, probe.get("function") or "", probe.get("file"), probe.get("startByte"), root):
            return None
        return f"{probe.get('function')} in {probe.get('file')} is not {operation} of the module"
    # Stopped at a host operation. Only the module calls it, so the module was reached.
    host = probe["refused"]
    if any(v is not None for v in seen) or probe.get("calls") != 1:
        return f"a refusal of {host} cannot also be {probe.get('calls')} profiled calls of {seen[0]}"
    if type(probe.get("exit")) is not int or probe["exit"] == 0:
        return f"a refusal of {host} cannot end with {probe.get('exit')!r}"
    body = dict(functions(strip_source(std_modules(root)[want["module"]].read_text("utf-8")))).get(operation, "")
    called = re.findall(r"(?<![\w.])[A-Z]\w*\.\w+(?=\s*\()", body)
    if "stdin" in item and host in called and not names_operation(host, source_of(item, root)):
        return None
    return f"a refusal of {host} does not show that {operation} ran"


def check_probes(manifest, report, root):
    """Each public standard module was observed to run the operation of its probe."""
    items = {input_id(i): i for i in manifest["inputs"]}
    rows = collections.defaultdict(list)
    for probe in report.get("probes") or []:
        if broken := list(shape_problems(probe, PROBE, "a probe", {"error": (str,)})):
            yield from broken
            continue
        rows[probe.get("module")].append(probe)
    for want in manifest["std"]:
        if want.get("class") != "public" or want.get("input") not in items:
            continue
        name, found = want["module"], rows.pop(want["module"], [])
        if len(found) != 1:
            yield f"{name}: {len(found)} records of its probe"
            continue
        probe = found[0]
        if (probe.get("input"), probe.get("operation")) != (want["input"], want["operation"]):
            yield f"{name}: the record is of another probe"
        elif probe.get("inputSha256") != input_digest(items[want["input"]], root):
            yield f"{name}: the probe changed after the measurement"
        elif type(probe.get("calls")) is not int or probe["calls"] < 1:
            yield f"{name}: {want['input']} never ran {want['operation']}"
        elif (why := probe_problem(want, items[want["input"]], probe, root)) is not None:
            yield f"{name}: {why}"
    for name in rows:
        yield f"{name}: probe of a module that is not public"


def check_environment(report, root):
    meta = report.get("environment", {})
    for key in ["baseSha", "mergedSha", "measuredSha", "cliSha256", "node", "wasmtime", "flags"]:
        if not meta.get(key):
            yield f"report: environment lacks {key}"
    stage2 = meta.get("stage2") or {}
    if stage2.get("mode") != "embedded" or stage2.get("programObjectEmbedded") is not True:
        yield "report: not measured with a verified embedded Stage 2"
    if stage2.get("standaloneContainsObject") is not True:
        yield "report: the standalone Stage 2 was not shown to contain the same object"
    for key in ("programObjectSha256", "standaloneExecutableSha256", "standaloneBridgeSha256"):
        if not is_sha256(stage2.get(key)):
            yield f"report: Stage 2 lacks {key}"
    if stage2.get("programObjectSha256") == stage2.get("standaloneExecutableSha256"):
        yield "report: the Stage 2 object and executable are different files, with different digests"
    if not is_sha256(meta.get("cliSha256")):
        yield "report: cliSha256 is not a SHA-256 digest"
    if meta.get("harnessSha256") != harness_digests(root):
        yield "report: the harness changed after the measurement"


def check_report(manifest, report, root=ROOT):
    problems = []
    if unnamed := [r for r in report["results"] if type(r) is not dict or type(r.get("id")) is not str]:
        return [f"{len(unnamed)} measurements without an id"]
    wanted = {e["id"]: e for e in entries(manifest)}
    rows = collections.Counter(r["id"] for r in report["results"])
    problems += [f"{i}: measured {n} times" for i, n in rows.items() if n > 1]
    problems += [f"{i}: missing measurement" for i in wanted if i not in rows]
    problems += [f"{i}: measurement of an unknown entry" for i in rows if i not in wanted]
    rules = load(root / CLASSES) if (root / CLASSES).is_file() else None
    refs, sources = report.get("references") or {}, {}
    standalone = ((report.get("environment") or {}).get("stage2") or {}).get("standaloneExecutableSha256")
    for item in manifest["inputs"]:
        name = input_id(item)
        sources[name], ref = source_of(item, root), refs.get(name)
        if ref is None:
            problems.append(f"{name}: missing reference")
            continue
        if type(ref) is not dict or type(ref.get("stage2", {})) is not dict:
            problems.append(f"{name}: the reference is not a record")
            refs = {**refs, name: {}}
            continue
        if ref.get("inputSha256") != input_digest(item, root):
            problems.append(f"{name}: the reference is of another input")
        parts = {"reference": ref}
        if item["category"] == "expected_compile_error":
            own = parts["stage2"] = ref.get("stage2") or {}
            if own.get("executableSha256") != standalone:
                problems.append(f"{name}: not checked by the recorded standalone Stage 2")
        limit = PROOF_LIMIT if item["mode"] == "prove" else STREAM_LIMIT
        problems += check_evidence(name, parts, sources[name], Path(item["path"]).name, limit)
        golden = (root / item["path"]).with_suffix(".stdout")
        if golden.is_file() and not ref.get("error") and digest(golden.read_bytes()) != ref.get("stdoutSha256"):
            problems.append(f"{name}: the reference differs from the recorded .stdout")
    problems += [f"{name}: reference of an unknown input" for name in refs if name not in sources]
    for row in report["results"]:
        if row["id"] in wanted:
            entry = wanted[row["id"]]
            name = input_id(entry["item"])
            problems += check_result(entry, row, refs.get(name) or {}, sources[name], rules)
            if row.get("inputSha256") != input_digest(entry["item"], root):
                problems.append(f"{row['id']}: the input changed after the measurement")
    problems += check_probes(manifest, report, root)
    problems += check_environment(report, root)
    # check_result has named each class that is not a string.
    used = {r["class"] for r in report["results"] if r.get("class") and type(r["class"]) is str}
    classes = report.get("classes")
    classes = classes if type(classes) is dict else {}
    for name in sorted(used):
        info = classes.get(name)
        if info is None:
            problems.append(f"class {name}: no description")
            continue
        if broken := list(shape_problems(info, {k: (str,) for k in ("title", "owner", "reproduction")}, "description")):
            problems += [f"class {name}: {p}" for p in broken]
            continue
        if not re.fullmatch(r"#\d+|draft:[\w-]+", info.get("owner") or ""):
            problems.append(f"class {name}: no owning issue")
        repro = info.get("reproduction")
        if repro not in {i["input"] for i in wanted.values()}:
            problems.append(f"class {name}: no reproduction in the matrix")
        elif not any(r.get("class") == name and wanted[r["id"]]["input"] == repro
                     for r in report["results"] if r["id"] in wanted):
            problems.append(f"class {name}: {repro} does not reproduce it")
    return problems


def harness_digests(root=ROOT):
    return {p: digest((root / p).read_bytes()) for p in HARNESS if (root / p).is_file()}


def source_of(item, root=ROOT):
    """The program that is compiled: a library input runs through the driver appended to it."""
    text = (root / item["path"]).read_text("utf-8")
    return text + "\n" + (root / item["driver"]).read_text("utf-8") if item.get("driver") else text


def span_text(source, start, end):
    return source.encode()[start:end].decode("utf-8", "replace")[:120]

def input_digest(item, root=ROOT):
    """The source, its package, its fixtures and the way it is run."""
    h = hashlib.sha256(json.dumps(item, sort_keys=True, ensure_ascii=False).encode())
    path = root / item["path"]
    package = sorted(path.parent.rglob("*.shiki")) if path.parent.parent.name == "examples" else [path]
    extra = [*item.get("files", {}).values(), *([item["driver"]] if item.get("driver") else [])]
    for p in [*package, *(root / f for f in sorted(extra))]:
        h.update(p.relative_to(root).as_posix().encode() + b"\0" + p.read_bytes() + b"\0")
    return h.hexdigest()


# --- Summary ---------------------------------------------------------------------------------------


def tally(report):
    table = {}
    for row in report["results"]:
        per = table.setdefault(row["target"], {}).setdefault(row["category"], collections.Counter())
        per["total"] += 1
        per[row["status"]] += 1
    return table


def percent(part, whole):
    return f"{100 * part / whole:.1f}%" if whole else "n/a"


def summary(manifest, report):
    env, table = report["environment"], tally(report)
    stage2 = env["stage2"]
    out = ["# Wasm target matrix: baseline", "",
           "Generated by `python3 scripts/wasm_matrix.py summary` from `report.json`. Do not edit.", "",
           "| Item | Value |", "| :--- | :--- |",
           f"| Base commit | `{env['baseSha']}` |",
           f"| Merged commit | `{env['mergedSha']}` |",
           f"| Compiler sources measured | `{env['measuredSha']}` |",
           f"| Stage 2 in the compiler | {stage2['mode']}: `program.o` `{stage2['programObjectSha256']}` |",
           f"| Standalone Stage 2 executable, only for `check` | `{stage2['standaloneExecutableSha256']}` |",
           f"| Compiler (`shiki`) | `{env['cliSha256']}` |",
           f"| Node.js | {env['node']} |", f"| Wasmtime | {env['wasmtime']} |",
           f"| Wasmtime flags | `{' '.join(env['flags']['wasmtime'])}` |", "",
           "## Direct generation of required programs", "",
           "The denominator is every `required_ok` entry. Gaps, timeouts and environment failures stay in it.", "",
           "| Target | Pass | Total | Rate | " + " | ".join(UNMET) + " |",
           "| :--- | ---: | ---: | ---: |" + " ---: |" * len(UNMET)]
    for target in TARGETS:
        row = table.get(target, {}).get("required_ok", {})
        n, ok = row.get("total", 0), row.get("pass", 0)
        out.append(f"| `{target}` | {ok} | {n} | {percent(ok, n)} | "
                   + " | ".join(str(row.get(k, 0)) for k in UNMET) + " |")
    out += ["", "`gaps/` holds small programs written to reproduce failures. Without them:", "",
            "| Target | Pass | Total | Rate |", "| :--- | ---: | ---: | ---: |"]
    for target in TARGETS:
        rows = [r for r in report["results"] if r["target"] == target and r["category"] == "required_ok"
                and not r["input"].startswith(f"{MATRIX}/gaps/")]
        ok = sum(r["status"] == "pass" for r in rows)
        out.append(f"| `{target}` | {ok} | {len(rows)} | {percent(ok, len(rows))} |")
    out += ["", "## Other categories", "", "Counted separately, as pass / total.", "",
            "| Target | " + " | ".join(CATEGORIES[1:]) + " |", "| :--- |" + " ---: |" * 4]
    for target in [*TARGETS, "prove"]:
        cells = [table.get(target, {}).get(c, {}) for c in CATEGORIES[1:]]
        out.append(f"| `{target}` | " + " | ".join(
            f"{c.get('pass', 0)} / {c['total']}" if c else "–" for c in cells) + " |")
    attempts = fallbacks(report)
    out += ["", "## Fallback to the bundled interpreter", "",
            "An attempt is a build that turned from Stage 2 to the bundled interpreter. It is unmet either way:",
            "the interpreter was published in place of a direct artifact, or the attempt failed and nothing was.", "",
            "| Target | Category | Attempts | Bundles published | Failed attempts |",
            "| :--- | :--- | ---: | ---: | ---: |"]
    out += [f"| `{target}` | {kind} | {n['attempts']} | {n['bundles']} | {n['failed']} |"
            for (target, kind), n in sorted(attempts.items())]
    whole = sum(attempts.values(), collections.Counter())
    out.append(f"| Total | | {whole['attempts']} | {whole['bundles']} | {whole['failed']} |")
    groups = collections.defaultdict(collections.Counter)
    for row in report["results"]:
        if row.get("class"):
            groups[row["class"]][row["target"]] += 1
    out += ["", "## Unmet entries by failure class", "",
            "An entry is counted once, under the first reason that stopped it. Fixing one can reveal another.", "",
            "| Owner | Class | " + " | ".join(f"`{t}`" for t in TARGETS) + " | Reproduction |",
            "| :--- | :--- |" + " ---: |" * len(TARGETS) + " :--- |"]
    order = sorted(groups, key=lambda c: (report["classes"][c]["owner"], -sum(groups[c].values()), c))
    for name in order:
        info = report["classes"][name]
        out.append(f"| {info['owner']} | {info['title']} | "
                   + " | ".join(str(groups[name][t]) for t in TARGETS)
                   + f" | [{Path(info['reproduction']).name}](../../../{info['reproduction']}) |")
    owners = collections.defaultdict(collections.Counter)
    for name, counts in groups.items():
        owners[report["classes"][name]["owner"]].update(counts)
    out += ["", "## Unmet entries by owner", "",
            "| Owner | " + " | ".join(f"`{t}`" for t in TARGETS) + " | Total |",
            "| :--- |" + " ---: |" * (len(TARGETS) + 1)]
    for owner in sorted(owners):
        out.append(f"| {owner} | " + " | ".join(str(owners[owner][t]) for t in TARGETS)
                   + f" | {sum(owners[owner].values())} |")
    broken = unusable_references(manifest, report)
    if broken:
        out += ["", "## Inputs without a usable reference", "",
                "The interpreter could not run these here. They cannot pass until it can.", "",
                "| Input | Reason |", "| :--- | :--- |"]
        out += [f"| {name} | {reason} |" for name, reason in broken]
    return "\n".join(out) + "\n"


def unusable_references(manifest, report):
    """Inputs whose expected behaviour was not observed, and why."""
    refs = report.get("references") or {}
    return sorted((input_id(i), why) for i in manifest["inputs"]
                  if (why := reference_problem(i, refs.get(input_id(i)))) is not None)


def fallbacks(report):
    """Per target and category: entries whose compiler turned to the bundled interpreter, and what came of it."""
    found = collections.defaultdict(collections.Counter)
    for row in report["results"]:
        made = row.get("build") or {}
        if fell_back(made.get("route")) or made.get("bundled"):
            key = (row["target"], row["category"])
            found[key].update(attempts=1, bundles=int(bool(made.get("published"))),
                              failed=int(not made.get("published")))
    return found


def parse_shard(spec):
    """Parse a 1-based shard spec `K/N` into `(K, N)`."""
    m = re.fullmatch(r"([1-9]\d*)/([1-9]\d*)", str(spec or "").strip())
    if not m:
        raise ValueError(f"invalid shard {spec!r}; expected K/N with 1 <= K <= N")
    index, total = int(m[1]), int(m[2])
    if index > total:
        raise ValueError(f"invalid shard {spec!r}; shard index exceeds total")
    return index, total


def shard_slice(items, shard):
    """Deterministically select items belonging to 1-based shard `(index, total)`."""
    index, total = shard
    return [item for i, item in enumerate(items) if i % total == index - 1]


def combine_shards(manifest, shard_reports, root=ROOT):
    """Merge sharded run reports, verifying full 1..N coverage and matching build environments."""
    problems = []
    if not shard_reports:
        return None, ["combine: no shard reports provided"]
    totals = set()
    seen_indices = set()
    base_env = None
    probes_by_mod = {}
    refs_by_id = {}
    results_by_id = {}
    for i, part in enumerate(shard_reports):
        shard = part.get("shard")
        if not isinstance(shard, dict) or type(shard.get("index")) is not int or type(shard.get("total")) is not int:
            problems.append(f"combine: shard report #{i + 1} lacks valid shard metadata")
            continue
        idx, total = shard["index"], shard["total"]
        if not 1 <= idx <= total:
            problems.append(f"combine: shard report #{i + 1} has invalid shard {idx}/{total}")
            continue
        totals.add(total)
        if idx in seen_indices:
            problems.append(f"combine: duplicate shard {idx}/{total}")
        seen_indices.add(idx)
        env = part.get("environment")
        if base_env is None:
            base_env = env
        elif env != base_env:
            problems.append(f"combine: shard {idx}/{total} environment differs from shard 1")
        for p in part.get("probes") or []:
            mod = p.get("module")
            if mod in probes_by_mod:
                problems.append(f"combine: duplicate probe for {mod}")
            probes_by_mod[mod] = p
        for ref_id, ref in (part.get("references") or {}).items():
            if ref_id in refs_by_id and refs_by_id[ref_id] != ref:
                # Multiple shards can execute the same input on different targets; keep identical reference.
                if ref.get("inputSha256") != refs_by_id[ref_id].get("inputSha256") or ref.get("exit") != refs_by_id[ref_id].get("exit"):
                    problems.append(f"combine: conflicting reference for {ref_id} across shards")
            refs_by_id.setdefault(ref_id, ref)
        for row in part.get("results") or []:
            rid = row.get("id")
            if rid in results_by_id:
                problems.append(f"combine: duplicate result {rid}")
            results_by_id[rid] = row
    if len(totals) > 1:
        problems.append(f"combine: mismatched shard totals {sorted(totals)}")
    elif len(totals) == 1:
        total = next(iter(totals))
        missing = sorted(set(range(1, total + 1)) - seen_indices)
        if missing:
            problems.append(f"combine: missing shards {missing} of {total}")
    rules = load(root / CLASSES) if (root / CLASSES).is_file() else []
    ordered_results = [results_by_id[e["id"]] for e in entries(manifest) if e["id"] in results_by_id]
    ordered_results += [row for rid, row in sorted(results_by_id.items()) if rid not in {e["id"] for e in entries(manifest)}]
    ordered_probes = [probes_by_mod[r["module"]] for r in manifest["std"] if r["module"] in probes_by_mod]
    used = {r.get("class") for r in ordered_results if r.get("class")}
    classes = {r["id"]: {k: r[k] for k in ("title", "owner", "reproduction")} for r in rules if r["id"] in used}
    combined = {
        "schemaVersion": 1,
        "environment": base_env or {},
        "classes": classes,
        "probes": ordered_probes,
        "references": dict(sorted(refs_by_id.items())),
        "results": ordered_results,
    }
    problems += check_report(manifest, combined, root)
    return combined, problems


def check_regressions(report, baseline):
    """Fail if any entry that passed in `baseline` regressed out of `pass`."""
    problems = []
    baseline_pass = {
        row["id"] for row in baseline.get("results") or [] if row.get("status") == "pass"
    }
    current = {row["id"]: row for row in report.get("results") or []}
    for eid in sorted(baseline_pass):
        row = current.get(eid)
        if row is None:
            problems.append(f"regression: baseline passing entry missing: {eid}")
        elif row.get("status") != "pass":
            problems.append(
                f"regression: {eid} was 'pass' in baseline, now {row.get('status')!r} "
                f"({row.get('reason')})"
            )
    return problems


def check_required_pass(report, required):
    """Wave commitments are independent of which rows passed in the baseline."""
    if not isinstance(required, list) or not required or not all(isinstance(k, str) and k for k in required):
        return ["required-pass: expected a nonempty list of entry IDs"]
    current = {r["id"]: r for r in report["results"]}
    problems = []
    for key, count in collections.Counter(required).items():
        if count != 1:
            problems.append(f"required-pass: duplicate {key}")
        row = current.get(key)
        if row is None:
            problems.append(f"required-pass: missing {key}")
        elif row["category"] not in ("required_ok", "required_runtime_error"):
            problems.append(f"required-pass: {key} is not a required program")
        elif row["status"] != "pass":
            problems.append(f"required-pass: {key}: {row['status']} ({row.get('reason')})")
    return problems


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    check = sub.add_parser("check", help="validate the manifest and, with --report, the measurements")
    check.add_argument("--report", nargs="?", type=Path, const=ROOT / REPORT, metavar="PATH",
                       help="also check the measurements, of the baseline unless a path is given")
    check.add_argument("--strict", action="store_true", help="also fail while an entry is unmet")
    check.add_argument("--no-fallback", action="store_true",
                       help="also fail if any build attempted automatic wasip1 interpreter fallback (ADR 0373)")
    check.add_argument("--no-regressions", action="store_true", help="preserve passing entries from --baseline")
    check.add_argument("--baseline", type=Path, default=ROOT / REPORT, help="comparison report for --no-regressions")
    check.add_argument("--required-pass", type=Path, nargs="?", const=ROOT / REQUIRED_PASS,
                       help="require listed entries to pass (default list for v0.14)")
    sub.add_parser("summary", help="rewrite the Markdown summary from the report")
    run = sub.add_parser("run", help="measure every entry")
    run.add_argument("--cli", required=True, type=Path)
    run.add_argument("--work", type=Path, default=ROOT / "target/wasm-matrix")
    run.add_argument("--base-sha", required=True)
    run.add_argument("--merged-sha", required=True)
    run.add_argument("--stage2-object", type=Path, default=ROOT / "target/selfhost-bootstrap/stage2/program.o",
                     help="the Stage 2 object linked into the compiler")
    run.add_argument("--stage2-executable", type=Path, default=ROOT / "target/selfhost-bootstrap/standalone/stage2",
                     help="the standalone Stage 2, which checks the programs that must not compile")
    run.add_argument("--only", help="regular expression over entry ids. Writes no report")
    run.add_argument("--shard", help="run only shard K/N (1-based) and write a shard report")
    run.add_argument("--report-out", type=Path, help="destination JSON path for the written report or shard")
    run.add_argument("--budget", type=float, help="stop after this many seconds. A later run resumes")
    combine = sub.add_parser("combine", help="merge shard reports and validate the combined matrix")
    combine.add_argument("shards", nargs="+", type=Path, help="shard JSON files produced by `run --shard`")
    combine.add_argument("--out", type=Path, help="optional path to write the merged report JSON")
    combine.add_argument("--strict", action="store_true", help="also fail while an entry is unmet")
    combine.add_argument("--no-fallback", action="store_true",
                         help="also fail if any build attempted automatic wasip1 interpreter fallback (ADR 0373)")
    args = parser.parse_args(argv)
    manifest = load(ROOT / MANIFEST)
    problems = check_manifest(manifest)
    problems += check_denominators(manifest)
    if args.command == "run" and not problems:
        import wasm_matrix_run
        return wasm_matrix_run.main(args, manifest)
    if args.command == "combine" and not problems:
        import wasm_matrix_run
        shard_reports = [load(p) for p in args.shards]
        report, combine_problems = combine_shards(manifest, shard_reports, ROOT)
        problems += combine_problems
        if args.out and report is not None:
            wasm_matrix_run.write_report(report, args.out)
        if report is not None and (args.strict or args.no_fallback):
            problems += check_no_fallback(report)
        if report is not None and args.strict:
            problems += [f"{r['id']}: {r['status']}" for r in report["results"] if r["status"] != "pass"]
    if args.command == "summary" or getattr(args, "report", False) or (
            args.command == "check" and (args.strict or args.no_fallback or args.no_regressions or args.required_pass)):
        report_path = getattr(args, "report", None) or ROOT / REPORT
        report = load(report_path)
        problems += check_report(manifest, report)
        if not problems and args.command == "check" and args.no_regressions:
            problems += check_regressions(report, load(args.baseline))
        if not problems and args.command == "check" and args.required_pass:
            problems += check_required_pass(report, load(args.required_pass))
        text = summary(manifest, report) if not problems else None
        if args.command == "summary" and text:
            (ROOT / SUMMARY).write_text(text, encoding="utf-8")
        elif text and report_path.resolve() == (ROOT / REPORT).resolve() and text != (ROOT / SUMMARY).read_text("utf-8"):
            problems.append("summary: out of date, run `scripts/wasm_matrix.py summary`")
        if getattr(args, "strict", False) or getattr(args, "no_fallback", False):
            problems += check_no_fallback(report)
        if getattr(args, "strict", False):
            problems += [f"{r['id']}: {r['status']}" for r in report["results"] if r["status"] != "pass"]
    for problem in problems:
        print(problem, file=sys.stderr)
    counts = collections.Counter(e["target"] for e in entries(manifest)) if not problems else {}
    print(json.dumps({"problems": len(problems), "inputs": len(manifest["inputs"]),
                      "modules": len(manifest["std"]), "entries": counts}))
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
