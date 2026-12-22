"""Independent derivation of every expected stdout in tests/apps (#663).

Each function recomputes one app from its problem statement with Python's own
integers, fractions, zlib, datetime, csv and re. Nothing here runs Shiki, so an
interpreter bug cannot leak into an expectation.

  python3 tests/apps/oracle.py            compare with the committed .stdout files
  python3 tests/apps/oracle.py --write    regenerate them after an intended change
"""
import argparse
import base64
import calendar
import csv
import datetime as dt
import heapq
import io
import itertools
import json
import math
import re
import statistics
import zlib
from collections import Counter, defaultdict
from decimal import Decimal
from fractions import Fraction
from functools import lru_cache
from pathlib import Path

HERE = Path(__file__).resolve().parent


def num(x):
    """Shiki prints a finite F64 as its shortest round-trip decimal, never with an exponent."""
    if x == 0:
        return "-0" if math.copysign(1, x) < 0 else "0"
    text = format(Decimal(repr(float(x))), "f")
    return text.rstrip("0").rstrip(".") if "." in text else text


def quote(s):
    return json.dumps(s, ensure_ascii=False)


def show(v):
    """Display of nested values: strings are quoted, tuples keep parentheses."""
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, str):
        return quote(v)
    if isinstance(v, float):
        return num(v)
    if isinstance(v, tuple):
        return "(" + ", ".join(map(show, v)) + ")"
    if isinstance(v, list):
        return "[" + ", ".join(map(show, v)) + "]"
    return str(v)


class Raw:
    """Text already in display form."""
    def __init__(self, text):
        self.text = text

    def __str__(self):
        return self.text


class Tag:
    def __init__(self, tag, *fields):
        self.tag, self.fields = tag, fields

    def __str__(self):
        return self.tag + ("(" + ", ".join(map(show, self.fields)) + ")" if self.fields else "")


def Some(v):
    return Tag("Some", v)


def trunc_div(a, b):
    q = abs(a) // abs(b)
    return q if (a < 0) == (b < 0) else -q


# --- The ten programs from the issue --------------------------------------------------------------

def app_01():
    paths = ["/", "/login", "/api/items", "/api/items/42", "/static/app.js"]
    seed, errors, times = 12345, 0, defaultdict(list)
    for _ in range(20000):
        seed = (seed * 1103515245 + 12345) % 2**31
        errors += seed % 17 == 0
        times[paths[seed // 65536 % 5]].append(seed // 1024 % 900)
    out = []
    for path, ms in sorted(times.items(), key=lambda kv: (-len(kv[1]), kv[0])):
        ms.sort()
        p50, p95 = (ms[(len(ms) - 1) * p // 100] for p in (50, 95))
        out.append(f"{path} n={len(ms)} p50={p50} p95={p95} max={max(ms)}")
    # The two appended lines have 2 columns, and a non-numeric status.
    return out + [f"errors={errors}", "line 20001: bad column count: 2", "line 20002: bad status: abc"]


def app_02():
    # Python's own parser gives the value; // is replaced by truncating division.
    import ast

    def value(node):
        if isinstance(node, ast.Constant):
            return node.value
        if isinstance(node, ast.UnaryOp):
            return -value(node.operand)
        a, b = value(node.left), value(node.right)
        if isinstance(node.op, (ast.Div, ast.Mod)) and b == 0:
            raise ZeroDivisionError
        return {ast.Add: lambda: a + b, ast.Sub: lambda: a - b, ast.Mult: lambda: a * b,
                ast.Div: lambda: trunc_div(a, b), ast.Mod: lambda: a - b * trunc_div(a, b)}[type(node.op)]()

    errors = {"2 * (3 + 4": Tag("Parse", "expected )"), "7 $ 2": Tag("Lex", 2, Raw("'$'")),
              "1 2": Tag("Parse", "trailing input"), "": Tag("Parse", "unexpected end")}
    out = []
    for s in ["1 + 2 * 3", "(1 + 2) * 3", "-(4 - 10) * 7 % 5", "2 * (3 + 4", "8 / (4 - 4)", "7 $ 2",
              "1 2", "", "-7 / 2", "-7 % 3"]:
        if s in errors:
            bad = errors[s]
            result = f"Err({bad})"
        else:
            try:
                result = f"Ok({value(ast.parse(s, mode='eval').body)})"
            except ZeroDivisionError:
                result = "Err(DivZero)"
        out.append(f"({quote(s)}, {result})")
    return out + ["Ok(1)"]


def app_03():
    stock = {"A1": dict(sku="A1", qty=10, price=2.5, tags=["電池", "x"], note=None),
             "B2": dict(sku="B2", qty=3, price=0.1, tags=[], note='q"uote\n')}
    out = []
    for order in ({"A1": 4, "B2": 3}, {"A1": 7}, {"ZZ": 1}):
        new, total, problem = {k: dict(v) for k, v in stock.items()}, 0.0, None
        for sku, qty in order.items():
            if sku not in new:
                problem = "unknown sku " + sku
            elif new[sku]["qty"] < qty:
                problem = f"short {sku}: want {qty}, have {new[sku]['qty']}"
            if problem:
                break
            new[sku]["qty"] -= qty
            total += new[sku]["price"] * qty
        if problem:
            out.append("reject " + problem)
        else:
            stock = new
            out.append("ok total=" + num(total))
    # Byte offsets counted by hand in the input: the closing brace of the line object, and end of input.
    missing, cut = '{"id":4,"lines":[{"sku":"A1"}]}', '{"id":5'
    out.append(f"reject bad json: JSON byte {missing.index('}') + 1}: lines: missing field qty")
    out.append(f"reject bad json: JSON byte {len(cut)}: expected ','")
    for sku, item in sorted(stock.items()):
        out.append(sku + " " + json.dumps(item, sort_keys=True, ensure_ascii=False, separators=(",", ":")))
    return out


def app_04():
    n = 60
    cost = [[1 + (r * 7 + c * 13 + r * c) % 9 for c in range(n)] for r in range(n)]
    # Bellman-Ford style relaxation instead of the app's heap.
    best = [[math.inf] * n for _ in range(n)]
    best[0][0], changed = cost[0][0], True
    while changed:
        changed = False
        for r, c in itertools.product(range(n), repeat=2):
            for a, b in ((r - 1, c), (r + 1, c), (r, c - 1), (r, c + 1)):
                if 0 <= a < n and 0 <= b < n and best[a][b] + cost[r][c] < best[r][c]:
                    best[r][c], changed = best[a][b] + cost[r][c], True
    # A glider moves by (1, 1) every 4 generations, so 40 generations shift it by (10, 10).
    glider = sorted((r + 10, c + 10) for r, c in [(0, 1), (1, 2), (2, 0), (2, 1), (2, 2)])
    return [str(best[-1][-1]), show(glider)]


def app_05():
    books, log, results = {"alice": 100, "bob": 5}, [], []
    for src, to, amount in (("alice", "bob", 30), ("bob", "carol", 50), ("bob", "carol", 35)):
        if books.get(src, 0) < amount:
            log.append(f"denied {src}->{to} {amount}")
            results.append(f'Err("insufficient funds: {src}")')
        else:
            books[src] -= amount
            books[to] = books.get(to, 0) + amount
            log.append(f"moved {src}->{to} {amount}")
            results.append("Ok(())")
    return ["[" + ", ".join(results) + "]",
            "Map{" + ", ".join(f"{quote(k)}: {v}" for k, v in books.items()) + "}", *log]


def app_06():
    bad = [i for i in range(1, 13) if i % 5 == 0]
    return [f"id {i} failed" for i in bad] + [str(12 * 13 * 25 // 6 - sum(i * i for i in bad))]


def solve(a, b):
    n = len(b)
    rows = [[Fraction(v) for v in row] + [Fraction(y)] for row, y in zip(a, b)]
    for k in range(n):
        pivot = next((i for i in range(k, n) if rows[i][k]), None)
        if pivot is None:
            return None
        rows[k], rows[pivot] = rows[pivot], rows[k]
        rows[k] = [v / rows[k][k] for v in rows[k]]
        for i in range(n):
            if i != k:
                rows[i] = [x - rows[i][k] * y for x, y in zip(rows[i], rows[k])]
    return [row[-1] for row in rows]


def app_07():
    exact = solve([[0, 2, 1], [1, -2, -3], [-1, 1, 2]], [-8, 0, 3])
    assert solve([[1, 2], [2, 4]], [1, 2]) is None
    ys = [Fraction(3, 2) - 2 * Fraction(i, 10) + Fraction(i, 10) ** 2 / 4 for i in range(50)]
    mean, sd = statistics.mean(ys), math.sqrt(statistics.variance(ys))
    # The fitted data is exactly quadratic, so the coefficients are the generating ones.
    return [f"Some([{', '.join(map(str, exact))}])", "None", "1.500000", "-2.000000", "0.250000",
            f"mean={float(mean):.4f} sd={sd:.4f}",
            "(" + ", ".join(map(num, (0.1 + 0.2, 1e21, 1e-7, 1 / 3, -0.0))) + ")"]


def app_08():
    import html

    def inline(s):
        parts = re.split("(`[^`]*`)", s)
        return "".join(f"<code>{html.escape(p[1:-1], quote=False)}</code>" if p.startswith("`") else
                       re.sub(r"\*\*(.*?)\*\*", r"<b>\1</b>", html.escape(p, quote=False)) for p in parts)

    return ["<h1>" + inline("式 **Shiki**") + "</h1>", "<p>" + inline("Hello `a < b && c` & 😀") + "</p>",
            "<ul>", "<li>" + inline("one") + "</li>", "<li>" + inline("**二**") + "</li>", "</ul>",
            "<h2>End</h2>", "<pre>", html.escape("<raw> **x**"), "</pre>",
            show((len("式😀é"), len("式😀é".encode()), "Straße".upper(), "ÀÉ".lower()))]


def app_09():
    n = 100000
    return [f"Ok([{n * (n + 1) * (2 * n + 1) // 6}])", 'Err("stack underflow at 0")', 'Err("step limit")',
            'Err("pc out of range: 9")']


def app_10():
    primes = [p for p in range(2, 40) if all(p % d for d in range(2, p))]
    groups = defaultdict(list)
    for w in ["apple", "avocado", "bean", "cherry", "corn"]:
        groups[w[0]].append(w)
    return ["rect " + num(2.0 * 3.5), "shape " + num(3.0 * 2.0 * 2.0), "ccc", "bb", "a",
            show([f"{x + 1}!" for x in (1, 2, 3)]),
            "Map{" + ", ".join(f"'{k}': {show(v)}" for k, v in groups.items()) + "}",
            show([p * p for p in primes if p % 4 == 1])]


# --- Additional domains ---------------------------------------------------------------------------

def app_11():
    text = (HERE / "fixtures/settings.conf").read_bytes().decode()
    values, errors, replaced = {}, [], 0
    for i, line in enumerate(text.replace("\r\n", "\n").removesuffix("\n").split("\n"), 1):
        line = line.strip()
        if not line or line[0] == "#":
            continue
        key, eq, value = line.partition("=")
        if not eq or not key.strip():
            errors.append(f"skip line {i}: {line}")
            continue
        replaced += key.strip() in values
        values[key.strip()] = value.strip()
    out = "".join(f"{k}={v}\n" for k, v in sorted(values.items()))
    return [*errors, f"keys={len(values)} replaced={replaced}", '("timeout", Some(150))',
            *out.splitlines(), f"bytes={len(out.encode())} chars={len(out)}",
            'Err("file already exists: out.conf")', 'Err("file not found: missing.conf")']


def app_12():
    text = ["2026-01-31 [INFO] login ada.l@example.org in 120ms",
            "2026-02-01 [WARN] 連絡先 090-1234-5678 / 03-1111-2222, 80ms",
            "2026-02-28 [INFO] mail bob@test.jp -> eve@mail.com took 1500ms",
            "[ERROR] user@ @host a@b 7ms; id=2026-1-1 12msec"]
    out = []
    for line in text:
        line = re.sub(r"([a-z0-9.]+)@[a-z0-9]+\.[a-z]+", r"<\1@hidden>", line)
        line = re.sub(r"(\d{4})-(\d\d)-(\d\d)", r"\3/\2/\1", line)
        out.append(re.sub(r"(0\d{1,2})-(\d{4})-(\d{4})", lambda m: "*" * len(m[1] + m[2]) + "-" + m[3], line))
    ms = [int(n) for n in re.findall(r"\b(\d+)ms\b", "\n".join(text))]
    levels = Counter(re.search(r"\[([A-Z]+)\]", line)[1] for line in text)
    return [*out, f"requests={len(ms)} sum={sum(ms)} max={max(ms)}", show(sorted(levels.items())),
            show(re.split(r"\s*[,;]\s*", "a , b;c;;d")), "true"]


def app_13():
    sales = list(csv.DictReader(io.StringIO(
        "region,item,qty\n東,A,3\n西,B,4\n東,B,5\n北,C,7\n西,A,\n西,C,1\n東,A,2\n北,X,9\n")))
    price = {"A": 120, "B": 80, "C": 200}
    qty, revenue = {}, Counter()
    for row in sales:
        if row["item"] in price:
            present = qty.setdefault(row["region"], [])
            if row["qty"]:
                present.append(int(row["qty"]))
                revenue[row["region"]] += int(row["qty"]) * price[row["item"]]
    ordered = revenue.most_common()
    return [*(f"{k}={v}" for k, v in ordered), f"total={sum(revenue.values())}",
            *(f"{sum(q) / len(q):.3f}" for q in qty.values()), f"measured={sum(map(len, qty.values()))}",
            "region,revenue", *(f"{k},{v}" for k, v in ordered), "rejected short row", "rejected type"]


def app_14():
    out, paid, rest = [], dt.date(2024, 6, 10), 100000
    for i in range(7):
        month = 1 + i
        due = dt.date(2024, month, min(31, calendar.monthrange(2024, month)[1]))
        while due.isoweekday() > 5:
            due += dt.timedelta(1)
        amount = rest if i == 6 else 100000 // 7
        rest -= amount
        fee = max(0, amount * (paid - due).days * 146 // 365000)
        out.append(f"{due} w{due.isoweekday()} {amount} fee={fee}")
    t = dt.datetime(2024, 12, 31, 20, 30, tzinfo=dt.timezone.utc)
    gap = dt.timedelta(hours=5, minutes=45)
    return [*out, show([y for y in (1900, 2000, 2023, 2024, 2100) if calendar.isleap(y)]),
            str((dt.date(2100, 3, 1) - dt.date(2000, 2, 28)).days), "true", t.strftime("%Y-%m-%dT%H:%M:%SZ"),
            str((t + dt.timedelta(hours=9)).date()), str(gap // dt.timedelta(milliseconds=1)),
            str((t + gap).date())]


def app_15():
    f, a, b = math.factorial(50), 0, 1
    for _ in range(300):
        a, b = b, a + b
    secret = pow(65, 17, 3233)
    h = {n: sum(Fraction(1, i) for i in range(1, n + 1)) for n in (4, 20)}
    scaled = round(h[20] * 10**12)  # Fraction rounds half to even
    return [str(f), str(sum(map(int, str(f)))), str(a), show((str(secret), str(pow(secret, 2753, 3233)))),
            str(pow(3, 1000003, 2**127 - 1)), str(math.gcd(math.factorial(20), 10**18 + 7 * 10**9)),
            show((str(h[4]), str(h[20]))), f"{scaled // 10**12}.{scaled % 10**12:012d}",
            f"(None, Some({-2**63}))", show((str(trunc_div(-7, 2)), str(-7 - 2 * trunc_div(-7, 2)))),
            "true", "true"]


def app_16():
    f4 = lambda xs: " ".join(f"{float(x):.4f}" for x in xs)
    a = [[2, 1, -1], [-3, -1, 2], [-2, 1, 2]]
    det = sum(p * a[0][i] * a[1][j] * a[2][k] for p, i, j, k in
              [(1, 0, 1, 2), (1, 1, 2, 0), (1, 2, 0, 1), (-1, 2, 1, 0), (-1, 1, 0, 2), (-1, 0, 2, 1)])
    points = [(0, 1), (1, 3), (2, 4), (3, 4)]
    fit = solve([[4, sum(x for x, _ in points)], [sum(x for x, _ in points), sum(x * x for x, _ in points)]],
                [sum(y for _, y in points), sum(x * y for x, y in points)])
    scale = 10**12
    low, high = 2 * scale, 3 * scale
    while high - low > 1:
        mid = (low + high) // 2
        low, high = (mid, high) if mid**3 - 2 * mid * scale**2 - 5 * scale**3 < 0 else (low, mid)
    # Vertices of x + y <= 4, x + 3y <= 6, x <= 3, x >= 0, y >= 0.
    lines = [(1, 1, 4), (1, 3, 6), (1, 0, 3), (1, 0, 0), (0, 1, 0)]
    corners = [solve([p[:2], q[:2]], [p[2], q[2]]) for p, q in itertools.combinations(lines, 2)]
    value, x, y = max((3 * c[0] + 2 * c[1], *c) for c in corners if c and min(c) >= 0
                      and c[0] + c[1] <= 4 and c[0] + 3 * c[1] <= 6 and c[0] <= 3)
    return [f4(solve(a, [8, -11, -3])), "true", f"{det:.4f}", f4([2, 0]), f4([1, math.sqrt(3 - 1)]),
            f4(solve([[4, 2], [2, 3]], [10, 8])), "true", f4(fit), f"{low / scale:.6f}",
            show(("1.000", "1.000")), show((f4([x, y]), f"{float(value):.4f}"))]


def app_17():
    out = []

    def reserve(name, price, budget):
        out.append("open " + name)
        try:
            if price > budget:
                raise ValueError("too expensive: " + name)
            out.append("keep " + name)
            return budget - price
        except ValueError:
            out.append("release " + name)
            raise
        finally:
            out.append("close " + name)

    def book(left):
        try:
            for name, price in (("A1", 40), ("B7", 35)):
                try:
                    left = reserve(name, price, left)
                finally:
                    out.append(f"left {left}")
            return f"Ok({left})"
        except ValueError as e:
            out.append("rollback booking")
            return f'Err("{e}")'

    def payment(name, completes):
        out.extend(["paid " + name] if completes else ["void " + name])
        out.append("disconnect " + name)

    for budget in (100, 60):
        out.append(book(budget))
    payment("fast", True)
    out.append('Ok("fast")')
    payment("slow", False)
    out.append('Err("slow: timeout")')
    # select prints in task order: the loser (task 0) is cancelled, the winner is task 1.
    payment("card", False)
    payment("cash", True)
    out.append('(1, Ok("cash"))')
    return out


def app_18():
    dead = [i for i in range(6000) if i % 70 == 0]
    retried = [i for i in range(6000) if i % 10 == 0 and i % 70]
    values = [i * i % 1009 for i in range(6000) if i % 70]
    return [f"done={len(values)} retried={len(retried)} dead={len(dead)}",
            f"sum={sum(values)} largest={max(values)}", "(Ok(true), Ok(None))"]


def app_19():
    varint = lambda v: (lambda z: [z >> s & 127 | (128 if z >> s + 7 else 0)
                                   for s in range(0, max(z.bit_length(), 1), 7)])(v * 2 if v >= 0 else -2 * v - 1)
    data = bytes((i * i + 7 * i) % 251 for i in range(4096))
    values = [0, -1, 1, 150, -300, 1000000007, -4611686018427387904]
    packed = [b for v in values for b in varint(v)]
    return [f"{zlib.crc32(b'123456789'):x}", f"{zlib.crc32(data):x}",
            *(show((base64.b64encode(t.encode()).decode(), True)) for t in ("", "f", "fo", "foo", "Shiki+/2026")),
            'Err("bad character at 2")', show((len(packed), zlib.crc32(bytes(packed)))), show(varint(150)),
            show(values), 'Err("truncated at 2")']


def app_20():
    docs = ["The cat, the Dog & the CAT.", "A cat sat; été 四季", "Dog days: a dog-eared cat? No dog!",
            "nothing here"]
    words = lambda s: re.findall(r"[^\W\d_]+", s.lower())
    counts = [Counter(words(d)) for d in docs]
    out = [str(len(set().union(*counts)))]
    for query in ["cat dog", "ÉTÉ 四季", "the the", "bird"]:
        score = Counter()
        for w in words(query):
            having = [i for i, c in enumerate(counts) if c[w]]
            for i in having:
                score[i] += counts[i][w] * 100 // len(having)
        out.append(show((query, sorted(score.items(), key=lambda kv: (-kv[1], kv[0])))))

    def common(a, b):
        @lru_cache(None)
        def go(i, j):
            if i == len(a) or j == len(b):
                return 0
            return go(i + 1, j + 1) + 1 if a[i] == b[j] else max(go(i + 1, j), go(i, j + 1))
        return go(0, 0)

    assert common("abcd", "axcde") == 3
    old = tuple(f"row {i % 17}" for i in range(120))
    new = tuple(f"new {i}" if i % 5 == 0 else f"row {i % 17}" for i in range(120))
    kept = common(old, new)
    return [*out, "  a", "- b", "+ x", "  c", "  d", "+ e", show((kept, 240 - kept))]


# --- Curated examples/, derived from their data ---------------------------------------------------

def ex_generator():
    return [show([n * n for n in range(1, 6)]), "Some(1)", "done"]


def ex_iterators():
    xs = [12, 18, 24]  # "reading" is skipped, "missing" does not parse, END stops the scan
    return [show(xs), f"Some({next(x for x in xs if x >= 15)})", f"Some({sum(xs)})", 'Err("invalid reading: missing")']


def ex_queues():
    d = [1, 2, 3]
    m = {1: "a", 2: "b", 3: "c"}
    heap = [4, 1, 4, 2]
    heapq.heapify(heap)
    # pop_back returns (last, rest), and the example prints the rest.
    return [show((d[0], d[1:])), "Deque" + show(d[:-1]), show(sorted(heap)), "Some(0)", "water",
            show([(k, v) for k, v in m.items() if 1 <= k < 3]), 'Some((1, "a"))', "Some(3)", show([1, 2, 3])]


def ex_dijkstra():
    edges, best = [[(1, 7), (2, 2)], [(3, 1)], [(1, 2), (3, 9)], [], []], [0] + [math.inf] * 4
    for _ in edges:
        for i, row in enumerate(edges):
            for j, cost in row:
                best[j] = min(best[j], best[i] + cost)
    return [show([-1 if b == math.inf else b for b in best])]


def ex_dyn_shapes():
    return ['("円", 3)', '("長方形", 6)', "9"]


def ex_collections():
    return ["Some(2)", "2", str(sum(range(1, 6)))]


def ex_readings():
    # 30, 10, 20 for x, y, z; y is below 20 and skipped.
    return ['(0, "x", Some(30))', '(2, "z", Some(20))', "(10, 30)"]


def ex_exact():
    third = Fraction("19.95") / 3
    return [f'Ok("{2**128} 0.333333 {float(third):.2f}")']


def ex_text():
    return [f"Some({12 + 20 + 10})", "None", "None"]


def ex_effects():
    # twice(step, 40) logs 40 and then 41, and returns 42.
    return ["step 40", "step 41", "42"]


def ex_typed_channels():
    return ["北", "21"]


def ex_dataframe():
    # The fourth row is filtered out and the missing 山 value is not averaged.
    return [f"[{Some('海')}, {Some('山')}]",
            f"[Some({num((12 + 18) / 2)}), None]"]


def ex_battery():
    # Trapezoids: 1 A * 4 V for 1800 s each side of the sign change, then 900 s at 1 A and 3.75 V mean.
    charge, discharge = Fraction(1800, 3600) / 2, Fraction(1800, 3600) / 2 + Fraction(900, 3600)
    return [show([float(charge), float(discharge)]),
            show([float(charge * 4), float(charge * 4 + Fraction(900, 3600) * Fraction(15, 4))])]


CASES = {name[4:]: fn for name, fn in list(globals().items()) if name.startswith("app_")}
EXAMPLES = {name[3:]: fn for name, fn in list(globals().items()) if name.startswith("ex_")}


def expectations():
    """{case id: expected stdout text}. App numbers map to the file that starts with them."""
    out = {}
    for number, fn in CASES.items():
        source, = HERE.glob(f"{number}_*.shiki")
        out[source.stem] = "\n".join(fn()) + "\n"
    for name, fn in EXAMPLES.items():
        out["examples/" + name.replace("typed_channels", "typed-channels")] = "\n".join(fn()) + "\n"
    # A usage error is found before any output. --strict only changes the exit status.
    out["11_files_usage"] = ""
    out["11_files_strict"] = out["11_files"]
    return out


def stdout_path(case):
    return HERE / "expected" / (case.removeprefix("examples/") + ".stdout") if case.startswith("examples/") \
        else HERE / f"{case}.stdout"


def mismatches():
    return [case for case, text in expectations().items()
            if not stdout_path(case).is_file() or stdout_path(case).read_bytes() != text.encode()]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true")
    if parser.parse_args().write:
        for case, text in expectations().items():
            stdout_path(case).parent.mkdir(exist_ok=True)
            stdout_path(case).write_bytes(text.encode())
    if bad := mismatches():
        raise SystemExit("expected stdout differs from the independent derivation: " + ", ".join(bad))
    print(f"{len(expectations())} expectations match their independent derivation")


if __name__ == "__main__":
    main()
