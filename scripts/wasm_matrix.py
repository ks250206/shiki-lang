"""The Wasm target matrix of Phase 15 (#636, ADR 0353): manifest, checks and summary.

    python3 scripts/wasm_matrix.py check              # manifest against the tree
    python3 scripts/wasm_matrix.py run --cli SHIKI    # measure (see wasm_matrix_run.py)
    python3 scripts/wasm_matrix.py check --report     # also the committed measurements
    python3 scripts/wasm_matrix.py summary            # rewrite the Markdown summary

Only the standard library is used. A check lists every problem it finds and exits with 1.
"""

import argparse
import collections
import hashlib
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MATRIX = Path("tests/wasm-matrix")
MANIFEST = MATRIX / "manifest.json"
REPORT = MATRIX / "baseline/report.json"
SUMMARY = MATRIX / "baseline/summary.md"
STD = Path("crates/shiki-syntax/std")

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
GRANTS = {"files", "read_root", "create_root", "modify_root", "environment", "clock", "random",
          "network", "dns", "udp", "http", "listen", "processes", "sqlite", "webrtc", "system"}

# An entry is "pass" or one of these. Each is unmet and stays in its denominator.
UNMET = {
    "gap": "no direct artifact: the compiler refused the program",
    "legacy_fallback": "the bundled interpreter was published instead",
    "host_generated": "direct, but the host generated it and not Stage 2",
    "mismatch": "output, status, diagnostic or position differs from the expectation",
    "invalid_artifact": "the engine rejected the artifact",
    "not_stage2": "the compiler had no Stage 2, or its frontend was not used",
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


def check_unsupported(name, target, record, root):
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
    if re.search(r"未実装|not (yet )?implemented|unimplemented|todo", record["reason"], re.I):
        yield f"{name}: a missing implementation on {target} is a gap, not intentional_unsupported"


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
        if not op or not is_operation(modules[name].read_text("utf-8"), op):
            yield f"{name}: {op!r} is not a public operation of the module"
        elif not calls_operation((root / item["path"]).read_text("utf-8"), name, op):
            yield f"{name}: {row['input']} does not call {op} (an import alone is not a use)"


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
            problems.extend(check_unsupported(name, target, record, root))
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


def check_result(entry, row):
    """Problems of one measurement: a pass must carry the evidence for it."""
    name, status = entry["id"], row.get("status")
    if status != "pass" and status not in UNMET:
        yield f"{name}: unknown status {status!r}"
        return
    if row.get("category") != entry["category"]:
        yield f"{name}: measured as {row.get('category')!r}, the manifest says {entry['category']!r}"
    if status != "pass":
        if not row.get("reason"):
            yield f"{name}: {status} without a reason"
        if not row.get("class"):
            yield f"{name}: {status} without a failure class"
        return
    build, compare = row.get("build") or {}, row.get("comparison") or {}
    if entry["category"] in ("required_ok", "required_runtime_error"):
        if (why := route_status(build.get("route"))) is not None:
            yield f"{name}: passes without direct Stage 2 output ({why})"
        if build.get("bundled") is not False:
            yield f"{name}: passes although its artifact holds, or was not searched for, the interpreter"
        if not build.get("sha256"):
            yield f"{name}: passes without an artifact"
        if not (compare.get("stdout") and compare.get("exit") and compare.get("diagnostic")):
            yield f"{name}: passes without a matching comparison"
    elif entry["category"] != "proof_only":
        if build.get("sha256") or build.get("exit") in (0, None):
            yield f"{name}: passes although a build succeeded or left an artifact"
        if not compare.get("diagnostic"):
            yield f"{name}: passes without a matching diagnostic"


def check_report(manifest, report, root=ROOT):
    problems = []
    wanted = {e["id"]: e for e in entries(manifest)}
    rows = collections.Counter(r["id"] for r in report["results"])
    problems += [f"{i}: measured {n} times" for i, n in rows.items() if n > 1]
    problems += [f"{i}: missing measurement" for i in wanted if i not in rows]
    problems += [f"{i}: measurement of an unknown entry" for i in rows if i not in wanted]
    for row in report["results"]:
        if row["id"] in wanted:
            entry = wanted[row["id"]]
            problems += check_result(entry, row)
            if row.get("inputSha256") != input_digest(entry["item"], root):
                problems.append(f"{row['id']}: the input changed after the measurement")
    meta = report.get("environment", {})
    for key in ["baseSha", "mergedSha", "measuredSha", "cliSha256", "node", "wasmtime", "flags"]:
        if not meta.get(key):
            problems.append(f"report: environment lacks {key}")
    if meta.get("stage2") not in ("embedded", "external"):
        problems.append("report: not measured with a Stage 2 compiler")
    used = {r["class"] for r in report["results"] if r.get("class")}
    classes = report.get("classes", {})
    for name in sorted(used):
        info = classes.get(name)
        if info is None:
            problems.append(f"class {name}: no description")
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


def summary(report):
    env, table = report["environment"], tally(report)
    out = ["# Wasm target matrix: baseline", "",
           "Generated by `python3 scripts/wasm_matrix.py summary` from `report.json`. Do not edit.", "",
           "| Item | Value |", "| :--- | :--- |",
           f"| Base commit | `{env['baseSha']}` |",
           f"| Commit with #635 | `{env['mergedSha']}` |",
           f"| Compiler sources measured | `{env['measuredSha']}` |",
           f"| Stage 2 | {env['stage2']} (`{env['stage2Sha256'][:16]}`) |",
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
    broken = unusable_references(report)
    if broken:
        out += ["", "## Inputs without a usable reference", "",
                "The interpreter could not run these here. They cannot pass until it can.", "",
                "| Input | Reason |", "| :--- | :--- |"]
        out += [f"| {name} | {reason} |" for name, reason in broken]
    return "\n".join(out) + "\n"


def unusable_references(report):
    """Required inputs whose expected result was not observed, and why."""
    found = {}
    for row in report["results"]:
        name = row["id"].rsplit("@", 1)[0]
        ref = report.get("references", {}).get(name)
        if ref is None or row["category"] not in ("required_ok", "required_runtime_error"):
            continue
        diag = ref.get("diagnostic") or {}
        if ref.get("timeout"):
            found[name] = "time limit"
        elif ref.get("error"):
            found[name] = ref["error"]
        elif (ref["exit"] == 0) != (row["category"] == "required_ok"):
            found[name] = f"{diag.get('code')}: {diag.get('message')}"
    return sorted(found.items())


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    check = sub.add_parser("check", help="validate the manifest and, with --report, the measurements")
    check.add_argument("--report", action="store_true")
    check.add_argument("--strict", action="store_true", help="also fail while an entry is unmet")
    sub.add_parser("summary", help="rewrite the Markdown summary from the report")
    run = sub.add_parser("run", help="measure every entry")
    run.add_argument("--cli", required=True, type=Path)
    run.add_argument("--work", type=Path, default=ROOT / "target/wasm-matrix")
    run.add_argument("--base-sha", required=True)
    run.add_argument("--merged-sha", required=True)
    run.add_argument("--stage2-sha256", required=True, help="digest of the bootstrapped program.o")
    run.add_argument("--only", help="regular expression over entry ids. Writes no report")
    run.add_argument("--budget", type=float, help="stop after this many seconds. A later run resumes")
    args = parser.parse_args(argv)
    manifest = load(ROOT / MANIFEST)
    problems = check_manifest(manifest)
    if args.command == "run" and not problems:
        import wasm_matrix_run
        return wasm_matrix_run.main(args, manifest)
    if args.command == "summary" or getattr(args, "report", False) or getattr(args, "strict", False):
        report = load(ROOT / REPORT)
        problems += check_report(manifest, report)
        text = summary(report) if not problems else None
        if args.command == "summary" and text:
            (ROOT / SUMMARY).write_text(text, encoding="utf-8")
        elif text and text != (ROOT / SUMMARY).read_text("utf-8"):
            problems.append("summary: out of date, run `scripts/wasm_matrix.py summary`")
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
