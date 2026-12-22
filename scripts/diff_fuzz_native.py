"""Compare generated programs on the interpreter and Native Core, and shrink what differs (#663).

A program is a list of `let` and `println` statements over typed expression trees: checked integer
arithmetic with values next to the 64-bit limits, division and indexing that may trap, ASCII and
multi-byte strings, Array, Map, Set and Option, closures, and `match` with guards. Program I of seed S
is always the same text, so `--seed S --index I` reproduces it.

Both targets must end normally, with exit status 0 or a runtime diagnostic, and agree on stdout, the
exit status and the diagnostic code. A timeout, a crash or an internal compiler error on either side is
a failure even if both sides have it. A program that Native Core refuses as unsupported (see `UNSUPPORTED`) is
counted with its reason, but the run fails when too few programs were compared (--min-compared).

A failure is reduced automatically: first ddmin over the statements, then smaller trees inside each
statement, always keeping the same failure (see `signature`). Programs that differ only in the position
of the diagnostic are reduced and reported too. They fail with --strict-positions (#656 B).

  python3 scripts/diff_fuzz_native.py --seed 663 --count 100 --json target/fuzz.json
"""
import argparse
import json
import random
import re
import tempfile
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, replace
from pathlib import Path

from native_measure import ROOT, file_digest, metadata
from test_practical_apps import (EXE, add_tool_arguments, clean_env, crashed, execute, native_route, rejection,
                                 tool_paths, write_text)

HEADER = """enum Item { Num(Int), Word(String), Nothing }
fn id(x: Int) -> Int { x }
fn none() -> Option[Int] { None }
fn no_ints() -> Array[Int] { [] }
fn no_map() -> Map[String, Int] { Map.new() }
fn no_set() -> Set[Int] { Set.new() }
"""
MAX = 2**63 - 1
INTS = (0, 1, -1, 2, 3, 7, 10, -13, 63, 255, 1000003, 2**31, -(2**31), 2**62, MAX, -MAX, -MAX - 1)
WORDS = ("", "a", "abc", "Hello, world", " x ", "42", "-7", "é", "ÀÉ", "式😀é", "日本語", "ß", "a,b,,c", "e\u0301")
TYPES = ("Int", "Bool", "String", "Ints", "Option", "Map", "Set", "Item")
SURFACE = {"Int": "Int", "Bool": "Bool", "String": "String", "Ints": "Array[Int]", "Option": "Option[Int]",
           "Map": "Map[String, Int]", "Set": "Set[Int]", "Item": "Item"}


@dataclass(frozen=True)
class Node:
    """`template` holds the text with one NUL per child. `binds[i]` lists the names, with types, that
    child i may use in addition to those in scope around the node."""
    type: str
    template: str
    children: tuple = ()
    binds: tuple = ()
    variable: str = None

    def text(self):
        parts = self.template.split("\0")
        out = parts[0]
        for child, part in zip(self.children, parts[1:]):
            out += child.text() + part
        return out

    def bound(self, i):
        return frozenset(self.binds[i]) if i < len(self.binds) else frozenset()

    def free(self):
        names = frozenset([self.variable]) if self.variable else frozenset()
        for i, child in enumerate(self.children):
            names |= child.free() - self.bound(i)
        return names

    def size(self):
        return 1 + sum(c.size() for c in self.children)


def node(type_, template, *children, binds=()):
    """`{}` is a child; `[[` and `]]` are literal braces, which Shiki also writes around it."""
    template = template.replace("{}", "\0").replace("[[", "{").replace("]]", "}")
    return Node(type_, template, children, tuple(binds))


def quoted(s):
    return json.dumps(s, ensure_ascii=False)


SMALLEST = {
    "Int": node("Int", "0"), "Bool": node("Bool", "true"), "String": node("String", '""'),
    "Ints": node("Ints", "no_ints()"), "Option": node("Option", "none()"), "Map": node("Map", "no_map()"),
    "Set": node("Set", "no_set()"), "Item": node("Item", "Nothing"),
}


@dataclass(frozen=True)
class Statement:
    expr: Node
    name: str = None        # `let name = expr`, or `println(expr)` when absent

    def text(self):
        if self.name:
            return f"  let {self.name}: {SURFACE[self.expr.type]} = {self.expr.text()}"
        return f"  println({self.expr.text()})"


def render(statements):
    return HEADER + "fn main() effects { Console } {\n" + "\n".join(s.text() for s in statements) + "\n}\n"


class Generator:
    def __init__(self, rng):
        self.rng = rng
        self.serial = 0

    def fresh(self, prefix):
        self.serial += 1
        return f"{prefix}{self.serial}"

    def literal(self, type_):
        r = self.rng
        if type_ == "Int":
            value = r.choice(INTS) if r.random() < 0.6 else r.randint(-20, 20)
            # An opaque call half of the time, so that constant folding cannot see the operand.
            text = f"({value})" if value < 0 else str(value)
            return node("Int", f"id({value})" if r.random() < 0.5 else text)
        if type_ == "Bool":
            return node("Bool", r.choice(["true", "false"]))
        if type_ == "String":
            return node("String", quoted(r.choice(WORDS)))
        if type_ == "Ints":
            return node("Ints", "[" + ", ".join(str(r.randint(-9, 9)) for _ in range(r.randint(1, 5))) + "]")
        return SMALLEST[type_]

    def expr(self, type_, depth, scope):
        r = self.rng
        names = [n for n, t in scope if t == type_]
        if names and r.random() < 0.3:
            name = r.choice(names)
            return Node(type_, name, variable=name)
        if depth <= 0 or r.random() < 0.1:
            return self.literal(type_)
        e = lambda t: self.expr(t, depth - 1, scope)
        if r.random() < 0.12:
            return node(type_, "(if {} [[ {} ]] else [[ {} ]])", e("Bool"), e(type_), e(type_))
        if r.random() < 0.15:
            return self.match(type_, depth, scope)
        return getattr(self, type_.lower())(e, depth, scope)

    def match(self, type_, depth, scope):
        inner = lambda *new: self.expr(type_, depth - 1, scope + tuple(new))
        x = self.fresh("x")
        if self.rng.random() < 0.5:
            return node(type_, f"(match {{}} [[ Some({x}) => {{}}, None => {{}} ]])",
                        self.expr("Option", depth - 1, scope), inner((x, "Int")), inner(), binds=((), (x,), ()))
        w = self.fresh("w")
        limit = self.rng.randint(-5, 5)
        return node(type_, f"(match {{}} [[ Num({x}) if {x} > {limit} => {{}}, Num(_) => {{}}, "
                    f"Word({w}) => {{}}, Nothing => {{}} ]])",
                    self.expr("Item", depth - 1, scope), inner((x, "Int")), inner(), inner((w, "String")), inner(),
                    binds=((), (x,), (), (w,), ()))

    def closure(self, type_, result, depth, scope, template, *children):
        """A one-argument closure over an Int: `$` is its parameter, and its body is the last child."""
        x = self.fresh("x")
        body = self.expr(result, min(depth - 1, 1), scope + ((x, "Int"),))
        return node(type_, template.replace("$", x), *children, body, binds=(*(() for _ in children), (x,)))

    def int(self, e, depth, scope):
        r = self.rng
        kind = r.randrange(14)
        if kind < 5:
            return node("Int", "({} %s {})" % r.choice("+-*/%"), e("Int"), e("Int"))
        if kind == 5:
            return node("Int", "({} %s {})" % r.choice("&|^"), e("Int"), e("Int"))
        if kind == 6:
            return node("Int", "{}.%s({})" % r.choice(["wrapping_add", "wrapping_mul", "wrapping_sub"]), e("Int"), e("Int"))
        if kind == 7:
            return node("Int", "{}.%s({}).unwrap_or({})" % r.choice(["checked_add", "checked_mul", "checked_sub"]),
                        e("Int"), e("Int"), e("Int"))
        if kind == 8:
            return node("Int", "{}.%s()" % r.choice(["len", "byte_len"]), e("String"))
        if kind == 9:
            return node("Int", "{}[{}]", e("Ints"), node("Int", str(r.randint(-1, 4))))
        if kind == 10:
            return node("Int", "{}.iter().fold({}, fn(a: Int, b: Int) [[ a %s b ]])" % r.choice("+-*"),
                        e("Ints"), e("Int"))
        if kind == 11:
            return node("Int", "{}.get({}).unwrap_or({})", e("Map"), e("String"), e("Int"))
        if kind == 12:
            return node("Int", "{}.len()", e(r.choice(["Ints", "Set", "Map"])))
        return node("Int", "(-{})", e("Int"))

    def bool(self, e, depth, scope):
        r = self.rng
        kind = r.randrange(7)
        if kind < 3:
            t = r.choice(["Int", "Int", "String"])
            return node("Bool", "({} %s {})" % r.choice(["==", "!=", "<", "<=", ">", ">="]), e(t), e(t))
        if kind == 3:
            return node("Bool", "({} %s {})" % r.choice(["&&", "||"]), e("Bool"), e("Bool"))
        if kind == 4:
            return node("Bool", "{}.%s({})" % r.choice(["contains", "starts_with", "ends_with"]), e("String"), e("String"))
        if kind == 5:
            return node("Bool", "{}.contains({})", e(r.choice(["Ints", "Set"])), e("Int"))
        return node("Bool", "(!{})", e("Bool")) if r.random() < 0.5 else node("Bool", "{}.is_some()", e("Option"))

    def string(self, e, depth, scope):
        r = self.rng
        kind = r.randrange(9)
        if kind < 2:
            return node("String", "({} + {})", e("String"), e("String"))
        if kind == 2:
            return node("String", "{}.%s()" % r.choice(["to_upper", "to_lower", "trim", "reverse"]), e("String"))
        if kind == 3:
            a = r.randint(0, 2)
            return node("String", "{}[%d..<%d]" % (a, a + r.randint(0, 2)), e("String"))
        if kind == 4:
            return node("String", "{}.to_string()", e(r.choice(["Int", "Bool"])))
        if kind == 5:
            return node("String", "{}.replace({}, {})", e("String"), node("String", quoted(r.choice(["a", "é", "l", ","]))), e("String"))
        if kind == 6:
            return node("String", "{}.repeat(%d)" % r.randint(0, 3), e("String"))
        if kind == 7:
            return node("String", "{}.split({}).join({})", e("String"), node("String", quoted(r.choice([",", "l", "語"]))), e("String"))
        return node("String", 'f"<[[{}]]|[[{}]]>"', self.plain(scope), self.plain(scope))

    def plain(self, scope):
        """An Int operand without quotes or braces, for use inside an f-string."""
        names = [n for n, t in scope if t == "Int"]
        if names:
            name = self.rng.choice(names)
            return Node("Int", name, variable=name)
        return node("Int", str(self.rng.randint(0, 99)))

    def ints(self, e, depth, scope):
        r = self.rng
        kind = r.randrange(8)
        if kind == 0:
            return node("Ints", "[{}, {}]", e("Int"), e("Int"))
        if kind == 1:
            return node("Ints", "{}.push({})", e("Ints"), e("Int"))
        if kind == 2:
            return node("Ints", "{}.concat({})", e("Ints"), e("Ints"))
        if kind == 3:
            return node("Ints", "{}.%s()" % r.choice(["sorted", "reverse"]), e("Ints"))
        if kind == 4:
            return node("Ints", "{}.%s(%d)" % (r.choice(["take", "skip"]), r.randint(0, 4)), e("Ints"))
        if kind == 5:
            return self.closure("Ints", "Int", depth, scope, "{}.iter().map(fn($: Int) -> Int [[ {} ]]).collect()", e("Ints"))
        if kind == 6:
            return self.closure("Ints", "Bool", depth, scope, "{}.iter().filter(fn($: Int) -> Bool [[ {} ]]).collect()", e("Ints"))
        return self.closure("Ints", "Int", depth, scope, "Array.from_fn(%d, fn($: Int) -> Int [[ {} ]])" % r.randint(0, 5))

    def option(self, e, depth, scope):
        r = self.rng
        kind = r.randrange(6)
        if kind == 0:
            return node("Option", "Some({})", e("Int"))
        if kind == 1:
            return node("Option", "{}.get({})", e("Ints"), e("Int"))
        if kind == 2:
            return node("Option", "{}.to_int()", e("String"))
        if kind == 3:
            return node("Option", "{}.get({})", e("Map"), e("String"))
        if kind == 4:
            return node("Option", "{}.%s()" % r.choice(["first", "last"]), e("Ints"))
        return self.closure("Option", "Int", depth, scope, "{}.map(fn($: Int) -> Int [[ {} ]])", e("Option"))

    def map(self, e, depth, scope):
        if self.rng.random() < 0.75:
            return node("Map", "{}.insert({}, {})", e("Map"), e("String"), e("Int"))
        return node("Map", "{}.remove({})", e("Map"), e("String"))

    def set(self, e, depth, scope):
        if self.rng.random() < 0.8:
            return node("Set", "{}.insert({})", e("Set"), e("Int"))
        return node("Set", "{}.remove({})", e("Set"), e("Int"))

    def item(self, e, depth, scope):
        return node("Item", "Num({})", e("Int")) if self.rng.random() < 0.5 else node("Item", "Word({})", e("String"))

    def program(self, length=8, depth=4):
        statements, scope = [], ()
        for _ in range(length):
            if self.rng.random() < 0.35:
                type_ = self.rng.choice(TYPES)
                name = self.fresh("v")
                statements.append(Statement(self.expr(type_, depth, scope), name))
                scope += ((name, type_),)
            else:
                # Item has no Display, so it is only observed through match.
                statements.append(Statement(self.expr(self.rng.choice(TYPES[:-1]), depth, scope)))
        if all(s.name for s in statements):
            statements.append(Statement(self.expr("Int", depth, scope)))
        return statements


def generate(seed, index):
    return Generator(random.Random(f"shiki-663:{seed}:{index}")).program()


# --- Shrinking ------------------------------------------------------------------------------------

def ddmin(items, fails):
    """Zeller's delta debugging: a subset that still fails and from which no single item can go."""
    parts = 2
    while len(items) >= 2:
        size = max(1, len(items) // parts)
        chunks = [items[i:i + size] for i in range(0, len(items), size)]
        for i in range(len(chunks)):
            rest = [x for j, chunk in enumerate(chunks) if j != i for x in chunk]
            if rest and fails(rest):
                items, parts = rest, max(parts - 1, 2)
                break
        else:
            if size == 1:
                break
            parts = min(len(items), parts * 2)
    return items


def places(root, scope=frozenset()):
    """Every node with its path and the names usable at that place, outermost first."""
    stack = [((), root, scope)]
    while stack:
        path, current, names = stack.pop(0)
        yield path, current, names
        for i, child in enumerate(current.children):
            stack.append((path + (i,), child, names | current.bound(i)))


def substitute(root, path, new):
    if not path:
        return new
    i, rest = path[0], path[1:]
    children = root.children[:i] + (substitute(root.children[i], rest, new),) + root.children[i + 1:]
    return replace(root, children=children)


def smaller_literals(current):
    text = current.template
    if current.type == "Int" and (m := re.fullmatch(r"(id)?\(?(-?\d+)\)?", text)):
        value = int(m[2])
        for v in dict.fromkeys([0, 1, -1, 2, int(value / 2), value - (value > 0) + (value < 0)]):
            if abs(v) < abs(value):
                yield replace(current, template=f"({v})" if v < 0 else str(v))
        if m[1]:
            yield replace(current, template=f"({value})" if value < 0 else str(value))
    if current.type == "String" and text.startswith('"'):
        value = json.loads(text)
        for v in dict.fromkeys([value[:len(value) // 2], value[len(value) // 2:], value[1:], value[:-1]]):
            if len(v) < len(value):
                yield replace(current, template=quoted(v))


def reductions(root, scope):
    """Smaller trees of the same type, with the largest savings first."""
    for path, current, names in places(root, scope):
        # Hoist a descendant whose variables are still in scope, then try the smallest value.
        options = [n for _, n, _ in places(current) if n is not current and n.type == current.type and n.free() <= names]
        if current.children or current.variable:
            options.append(SMALLEST[current.type])
        options += smaller_literals(current)
        for new in sorted(options, key=Node.size):
            if new != current:
                yield substitute(root, path, new)


def smaller_statements(statement, scope):
    """Print a part of the expression, of any printable type, then keep the statement and reduce it."""
    parts = [n for _, n, _ in places(statement.expr) if n.type != "Item" and n.free() <= scope]
    for part in sorted(parts, key=Node.size):
        new = Statement(part)
        if new != statement:
            yield new
    for expr in reductions(statement.expr, scope):
        yield replace(statement, expr=expr)


def shrink(statements, fails, budget=300):
    """Reduce a failing program. `fails` must be true for `statements`, and is asked at most `budget`
    times; every accepted step still fails, so stopping early leaves a valid reproduction."""
    asked, seen = 0, {}

    def check(candidate):
        nonlocal asked
        key = render(candidate)
        if key not in seen:
            if asked >= budget:
                return False
            asked += 1
            seen[key] = bool(fails(candidate))
        return seen[key]

    if not check(statements):
        raise ValueError("the program to shrink does not fail")
    changed = True
    while changed and asked < budget:
        before = render(statements)
        statements = ddmin(list(statements), check)
        for i in range(len(statements)):
            progress = True
            while progress:
                progress = False
                scope = frozenset(s.name for s in statements[:i] if s.name)
                for new in smaller_statements(statements[i], scope):
                    candidate = [*statements[:i], new, *statements[i + 1:]]
                    if check(candidate):
                        statements, progress = candidate, True
                        break
        changed = render(statements) != before
    return statements, asked


# --- Comparison -----------------------------------------------------------------------------------

@dataclass
class Result:
    """What a program did on one target. Only `ran` and `rejected` are normal."""
    kind: str               # ran, rejected, timeout, crashed, internal, invalid, route_mismatch
    code: int = None
    stdout: bytes = b""
    diagnostic: str = None
    position: str = None
    detail: str = None


# The refusals of Stage 2 lowering (compiler/lower.shiki, shapes.shiki) that name a language feature or a
# library function. SHK-B001 alone is no evidence: the verifier (#656 A), the Core decoder and the object
# emitter use it for compiler bugs too. Any text that is not listed here fails the run, so a new refusal
# has to be read once before it is allowed.
NAME = r"@?\w+(?:\.\w+)*(?:\[[\w.,\[\]() ]+\])?"
UNSUPPORTED = re.compile(
    rf"unsupported Core (?:(?:method|prelude|call|binding|effect|type|field) {NAME}"
    r"|expression|constructor|pattern|iterator|record|format specifier|function modifier"
    r"|\*\*|\.\.[<=]?"                                                    # Operators
    r"|[A-Z]\w*(?:\.[A-Z]\w*)?(?:\[[\w.,\[\]() ]+\])?)")                  # Types: U8, Deque[Int], T.Output


def observed_run(outcome):
    text = outcome.stderr.decode(errors="replace")
    if outcome.timed_out:
        return Result("timeout", detail="timeout")
    if outcome.code == 0 and not text:
        return Result("ran", 0, outcome.stdout)
    found = re.match(r"[^\n]*?:(\d+:\d+): error\[(SHK-R\d+)\]: [^\n]*\n\Z", text)
    if outcome.code == 1 and found:
        return Result("ran", 1, outcome.stdout, found[2], found[1], text[:300])
    # A signal, a panic, or any other ending that the language does not define.
    cause = f"signal {-outcome.code}" if outcome.code < 0 else f"exit {outcome.code}"
    return Result("crashed", outcome.code, outcome.stdout, detail=f"{cause}: {text[:300]}")


def refused_build(built):
    if built.timed_out:
        return Result("timeout", detail="build timeout")
    if crashed(built.code):
        return Result("crashed", built.code, detail=f"compiler ended with {built.code}")
    row = rejection(built)
    # `check` accepted the program, so any other code is a disagreement inside the compiler.
    unsupported = (row["diagnosticCode"] == "SHK-B001" and UNSUPPORTED.fullmatch(row["message"])
                   and len(built.stderr.splitlines()) == 1)
    return Result("rejected" if unsupported else "internal", built.code, diagnostic=row["diagnosticCode"],
                  detail=row["reason"])


def difference(interpreter, native):
    """The kind of failure, or None. Position differences are not included."""
    for name, result in (("interpreter", interpreter), ("native", native)):
        if result.kind not in ("ran", "rejected") or name == "interpreter" and result.kind != "ran":
            return f"{name} {result.kind}"
    if native.kind == "rejected":
        return None
    for name in ("stdout", "code", "diagnostic"):
        if getattr(interpreter, name) != getattr(native, name):
            return {"code": "exit"}.get(name, name)
    return None


def moved(interpreter, native):
    return interpreter.kind == native.kind == "ran" and interpreter.position != native.position


def token_class(token):
    if token is None:
        return "nothing"
    if re.fullmatch(r"-?\d+", token):
        return "int"
    if token in ("true", "false"):
        return "bool"
    return "word" if token[0].isalnum() else "text"


def differing_tokens(a, b):
    """The classes of the first tokens that differ, such as ('int', 'int') for a wrong number. They stay
    the same when the shrinker takes the wrong element out of an array."""
    x, y = (re.findall(r"-?\d+|\w+|\s+|[^\w\s]", t.decode(errors="replace")) for t in (a, b))
    for i in range(max(len(x), len(y))):
        p, q = (t[i] if i < len(t) else None for t in (x, y))
        if p != q:
            return token_class(p), token_class(q)
    return None


def signature(interpreter, native):
    """What must stay the same while a program is reduced, so that the result shows the same failure and
    not another one met on the way. None if nothing is wrong."""
    kind = difference(interpreter, native)
    if kind is None:
        return ("position", interpreter.diagnostic) if moved(interpreter, native) else None
    for name, result in (("interpreter", interpreter), ("native", native)):
        if kind == f"{name} {result.kind}":
            return kind, result.code, result.diagnostic, re.sub(r"\d+", "0", result.detail or "")
    ends = (interpreter.code, interpreter.diagnostic, native.code, native.diagnostic)
    return (kind, *ends, differing_tokens(interpreter.stdout, native.stdout))


def may_have(interpreter, wanted):
    """False if no native result could complete `wanted`. Most reductions lose the trap, and the
    interpreter shows that without the native build, which takes most of the time."""
    kind = wanted[0]
    if interpreter.kind != "ran":
        return kind == f"interpreter {interpreter.kind}"
    if kind == "position":
        return interpreter.diagnostic == wanted[1]
    return kind.startswith("native ") or (interpreter.code, interpreter.diagnostic) == wanted[1:3]


class Targets:
    """Runs a source. Returns the interpreter's result and a function that gives native's."""
    def __init__(self, cli, stage2, timeout=10):
        self.cli, self.stage2, self.timeout = cli, stage2, timeout

    def workspace(self, tmp, source):
        work = Path(tmp).resolve()
        write_text(work / "case.shiki", source)
        return work, clean_env(SHIKI_STAGE2_BIN=str(self.stage2), SHIKI_CACHE_DIR=str(work / "cache"),
                               SHIKI_BUILD_CACHE=str(work / "cache"))

    def __call__(self, source):
        with tempfile.TemporaryDirectory() as tmp:
            work, env = self.workspace(tmp, source)
            checked = execute([self.cli, "check", "case.shiki"], work, 60, env)
            if checked.code or checked.timed_out:
                bad = Result("invalid", checked.code, detail=checked.stderr.decode(errors="replace")[:500])
                return bad, lambda: bad
            interpreter = observed_run(execute([self.cli, "run", "case.shiki", "--target", "interpreter"], work,
                                               self.timeout, env))
            return interpreter, lambda: self.native(source)

    def native(self, source):
        with tempfile.TemporaryDirectory() as tmp:
            work, env = self.workspace(tmp, source)
            trace, exe = work / "trace.jsonl", work / f"case{EXE}"
            built = execute([self.cli, "build", "case.shiki", "--target", "native", "--pipeline", "core", "--release",
                             "-o", exe.name], work, 60, {**env, "SHIKI_PIPELINE_TRACE": str(trace)})
            if built.timed_out or built.code or not exe.is_file():
                return refused_build(built)
            _, problem = native_route(trace, exe)
            if problem:
                return Result("route_mismatch", detail=problem)
            return observed_run(execute([exe], work, self.timeout, clean_env()))


def brief(result):
    return {k: v.decode(errors="replace")[:1000] if isinstance(v, bytes) else v
            for k, v in vars(result).items() if v not in (None, b"")}


def examine(seed, index, evaluate, budget):
    statements = generate(seed, index)

    def both(program):
        interpreter, native = evaluate(render(program))
        return interpreter, native()

    def same_failure(program):
        interpreter, native = evaluate(render(program))
        return may_have(interpreter, wanted) and signature(interpreter, native()) == wanted

    interpreter, native = both(statements)
    row = {"index": index, "interpreter": interpreter.kind, "native": native.kind}
    if interpreter.kind == "invalid":
        return dict(row, status="invalid", detail=interpreter.detail, source=render(statements))
    wanted = signature(interpreter, native)
    if wanted is None:
        if native.kind == "rejected":
            return dict(row, status="rejected", reason=native.detail)
        return dict(row, status="match", diagnostic=interpreter.diagnostic)
    small, asked = shrink(statements, same_failure, budget)
    interpreter, native = both(small)
    status = "position" if wanted[0] == "position" else "mismatch"
    return dict(row, status=status, difference=wanted[0], diagnostic=interpreter.diagnostic,
                source=render(statements), shrunk=render(small), shrinkRuns=asked,
                nodes=[sum(s.expr.size() for s in p) for p in (statements, small)],
                interpreterResult=brief(interpreter), nativeResult=brief(native))


def failures(rows, min_compared, strict_positions=False):
    """Reasons to fail the whole run."""
    counts = Counter(r["status"] for r in rows)
    out = [f"{counts[s]} programs: {s}" for s in ("mismatch", "invalid", *["position"] * strict_positions) if counts[s]]
    compared = sum(r["interpreter"] == r["native"] == "ran" for r in rows)
    if compared < min_compared * len(rows):
        out.append(f"only {compared} of {len(rows)} programs ran on both targets, below {min_compared:.0%}")
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    add_tool_arguments(parser)
    parser.add_argument("--seed", type=int, default=663)
    parser.add_argument("--count", type=int, default=50)
    parser.add_argument("--index", type=int, help="only this program")
    parser.add_argument("--print", action="store_true", help="print the source instead of running it")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--budget", type=int, default=300, help="most evaluations per shrink")
    parser.add_argument("--min-compared", type=float, default=0.9,
                        help="fail when a smaller part of the programs ran on both targets")
    parser.add_argument("--strict-positions", action="store_true", help="fail on different diagnostic positions")
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    indexes = [args.index] if args.index is not None else range(args.count)
    if args.print:
        for i in indexes:
            print(f"// seed {args.seed}, index {i}\n{render(generate(args.seed, i))}")
        return
    cli, stage2 = tool_paths(parser, args)
    evaluate = Targets(cli, stage2)
    with ThreadPoolExecutor(args.jobs) as pool:
        rows = list(pool.map(lambda i: examine(args.seed, i, evaluate, args.budget), indexes))
    problems = failures(rows, args.min_compared, args.strict_positions)
    report = {"schemaVersion": 2, "seed": args.seed, "count": len(rows),
              "summary": dict(Counter(r["status"] for r in rows)),
              "compared": sum(r["interpreter"] == r["native"] == "ran" for r in rows),
              "minCompared": args.min_compared, "problems": problems,
              "host": {**metadata(cli.parent.name), "cliSha256": file_digest(cli), "stage2Sha256": file_digest(stage2)},
              "diagnostics": dict(Counter(r["diagnostic"] or "none" for r in rows if r["interpreter"] == r["native"] == "ran")),
              "rejections": dict(Counter(r["reason"] for r in rows if r["status"] == "rejected")),
              "programs": rows}
    if args.json:
        args.json.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(json.dumps({k: v for k, v in report.items() if k not in ("programs", "host")}, indent=2, ensure_ascii=False))
    for r in rows:
        if r["status"] in ("mismatch", "position", "invalid"):
            print(f"--- {r['status']} seed={args.seed} index={r['index']} {r.get('difference', r.get('detail'))}\n"
                  f"{r.get('shrunk', r['source'])}")
            if r["status"] != "invalid":
                print("interpreter:", r["interpreterResult"], "\nnative:     ", r["nativeResult"])
    if problems:
        raise SystemExit("\n".join(problems))


if __name__ == "__main__":
    main()
